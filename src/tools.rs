//! The two tools as plain async functions over a `Kavita`, the counters, the handles and the caller's
//! identity. The rmcp layer (`http.rs`) only extracts the identity and the elicitation; the
//! confirmation is passed in as `ask`, so every path that must send nothing is testable without a client.
//!
//! `Ok` is text for the model; `Err` is text too, returned as a tool error. Both say what the call
//! came to, for the metrics.

use std::collections::BTreeMap;
use std::future::Future;
use std::time::{Instant, SystemTime};

use rmcp::schemars;
use serde::Deserialize;

use crate::call::Told;
use crate::config::{Identity, Language};
use crate::handles::{Book, Handles};
use crate::kavita::{Chapter, Format, Kavita, KavitaError, Series, KINDLE};
use crate::library::{self, Fit, Query, Shelves};
use crate::messages::{self, clean};
use crate::metrics::{
    Metrics, KAVITA_FAILURES, LANGUAGE_SKIPPED, REQUEST_FAILURES, SEARCH_SKIPPED, SEND_SKIPPED,
    SENT, STATE_FAILURES,
};
use crate::sent::{Claim, Parcel, Refused, Sent};

const MAX_TITLE: usize = 120;
const MAX_NAME: usize = 64;
const MAX_QUERY: usize = 100;
/// Long enough for every book of a prolific author on one page.
const PAGE: usize = 50;
const MAX_AUTHORS: usize = 4;

/// Counts the fault and words it for the person.
fn fault(metrics: &Metrics, who: &Identity, e: &KavitaError) -> String {
    metrics.inc(KAVITA_FAILURES, e.kind());
    tracing::warn!(profile = %who.profile, kind = e.kind(), detail = ?e, "Kavita call failed");
    messages::kavita_fault(who.language, who.admin.as_deref(), e)
}

fn failed(metrics: &Metrics, who: &Identity, e: &KavitaError) -> Told {
    Told::new("failed", fault(metrics, who, e))
}

/// The caller as they wrote this message: in the language the model names when this build has a
/// locale for it, else in the profile's. No code is the model's own fallback and is not counted; a
/// code this build lacks is, because the person then reads a language they did not write in.
fn writing_in(who: &Identity, code: Option<&str>, metrics: &Metrics) -> Identity {
    let mut who = who.clone();
    // Blank is the model leaving the argument empty, not naming a language: treated as absent.
    let Some(code) = code.map(str::trim).filter(|c| !c.is_empty()) else {
        return who;
    };
    // A region or script ("en-US", "fr_FR") does not change which locale fits.
    let primary = code.split(['-', '_']).next().unwrap_or(code);
    match Language::parse(&primary.to_ascii_lowercase()) {
        Some(lang) => who.language = lang,
        None => {
            metrics.inc(LANGUAGE_SKIPPED, "unsupported_language");
            tracing::info!(profile = %who.profile, code = %clean(code, 16), "no locale for the named language, using the profile's");
        }
    }
    who
}

/// One sendable unit per chapter. Several files: one format only if all agree, and their sizes add up,
/// as Kavita's own send does.
#[must_use]
pub fn book_of(series: &Series, ch: &Chapter) -> Book {
    let first = ch.files.first().map_or(Format::Unknown, |f| f.format);
    let format = if ch.files.iter().all(|f| f.format == first) {
        first
    } else {
        Format::Unknown
    };
    let name = clean(&series.name, MAX_TITLE);
    let title = match clean(&ch.title_name, MAX_TITLE) {
        t if !t.is_empty() => t,
        _ if ch.range.is_empty() || ch.range == "1" => name,
        _ => format!("{name} {}", clean(&ch.range, 16)),
    };
    Book {
        chapter_id: ch.id,
        title,
        format,
        bytes: ch.files.iter().map(|f| f.bytes).sum(),
        library: clean(&series.library_name, MAX_NAME),
    }
}

/// The authors as the book file names them. A few at most: an anthology can name dozens.
fn authors(ch: &Chapter) -> String {
    let names: Vec<String> = ch
        .writers
        .iter()
        .map(|w| clean(&w.name, MAX_NAME))
        .filter(|n| !n.is_empty())
        .collect();
    match names.len() {
        0 => "unknown".into(),
        n if n > MAX_AUTHORS => format!(
            "{} and {} more",
            names[..MAX_AUTHORS].join(", "),
            n - MAX_AUTHORS
        ),
        _ => names.join(", "),
    }
}

fn language_of(ch: &Chapter) -> String {
    library::language(&ch.language).unwrap_or_else(|| "unknown".into())
}

/// One result line, without its handle. The `kindle` field is only for a person who has one: for
/// anyone else it reads as an offer to send, and the model makes it (HER-85).
fn book_line(who: &Identity, series: &Series, ch: &Chapter, b: &Book, limit: u64) -> String {
    let line = format!(
        "| « {} » | series: {} | author: {} | language: {} | library: {} | {} | {}",
        b.title,
        clean(&series.name, MAX_TITLE),
        authors(ch),
        language_of(ch),
        b.library,
        b.format.label(),
        messages::size(who.language, b.bytes),
    );
    if !who.kindle {
        return line;
    }
    let sendable = b.format.kindle_ok() && b.bytes < limit;
    format!("{line} | kindle: {}", if sendable { "yes" } else { "no" })
}

#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct SearchArgs {
    /// A title, a series or an author, as the person said it, and nothing else. Leave it out to list
    /// every book they have.
    #[serde(default)]
    pub query: Option<String>,
    /// Which page of the results, from 1. The answer says when there are more.
    #[serde(default)]
    pub page: Option<usize>,
    /// The ISO 639-1 code of the language the person wrote in, such as "en". It words the results and
    /// does not filter them.
    #[serde(default)]
    pub language: Option<String>,
}

/// The series in the person's configured libraries. Kavita already scopes its list to the person; the
/// configured grant is the second check, and a book only becomes sendable by surviving it (a handle is
/// minted in `search_library`, nowhere else).
///
/// A series outside the grant is ordinary, since Kavita may show a person more than their chat is given.
/// Two cases are not, and count: the query names it, or a granted library is not in the list while
/// others are, as when it was renamed in Kavita, which would hide all its books without a word.
fn granted(
    metrics: &Metrics,
    who: &Identity,
    query: Option<&Query>,
    all: Vec<Series>,
) -> Vec<Series> {
    let missing = who
        .libraries
        .iter()
        .find(|l| all.iter().all(|s| s.library_name != **l));
    let (granted, outside): (Vec<_>, Vec<_>) = all
        .into_iter()
        .partition(|s| who.libraries.contains(&s.library_name));
    for s in &outside {
        if query.is_some_and(|q| matches!(q.fit(s, None), Some(Fit::Title))) {
            metrics.inc(SEARCH_SKIPPED, "library_not_granted");
            tracing::warn!(profile = %who.profile, library = %clean(&s.library_name, MAX_NAME),
                           "search hit outside the configured grant: Kavita and the configuration disagree");
        }
    }
    if let (Some(library), false) = (missing, outside.is_empty()) {
        metrics.inc(SEARCH_SKIPPED, "library_not_granted");
        tracing::warn!(profile = %who.profile, library = %clean(library, MAX_NAME),
                       "a configured library has no series in Kavita, which lists others: was it renamed?");
    }
    granted
}

struct Hit<'a> {
    series: &'a Series,
    chapter: &'a Chapter,
    close: bool,
}

/// The books the query names, best first, else in Kavita's own order; every book when there is no query.
fn matching<'a>(
    query: Option<&Query>,
    series: &'a [Series],
    contents: &'a library::Contents,
) -> Vec<Hit<'a>> {
    let mut hits: Vec<(Fit, Hit)> = series
        .iter()
        .flat_map(|s| contents.chapters(s.id).iter().map(move |c| (s, c)))
        .filter_map(|(series, chapter)| {
            let fit = query.map_or(Some(Fit::Title), |q| q.fit(series, Some(chapter)))?;
            let close = fit == Fit::Close;
            Some((
                fit,
                Hit {
                    series,
                    chapter,
                    close,
                },
            ))
        })
        .collect();
    hits.sort_by_key(|(fit, _)| *fit);
    hits.into_iter().map(|(_, hit)| hit).collect()
}

fn count(n: usize) -> String {
    match n {
        1 => "1 book".into(),
        n => format!("{n} books"),
    }
}

/// How many books, in which languages: the answer to "how many French books do I have", and what tells
/// the model a page is not the whole list. The books that only come close are counted apart, or "how
/// many by Poe" would include a poetry handbook. In English, as text only the model reads.
fn summary(hits: &[Hit], page: usize, pages: usize) -> String {
    let close = hits.iter().filter(|h| h.close).count();
    let exact = hits.len() - close;
    let mut by_language: BTreeMap<String, usize> = BTreeMap::new();
    for h in hits.iter().filter(|h| !h.close || exact == 0) {
        *by_language.entry(language_of(h.chapter)).or_default() += 1;
    }
    let mut languages: Vec<_> = by_language.into_iter().collect();
    languages.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let languages: Vec<String> = languages.iter().map(|(l, n)| format!("{l}: {n}")).collect();
    let languages = languages.join(", ");
    let found = match (exact, close) {
        (0, _) => format!(
            "No book matches every word. {} only close to it, by language ({languages}).",
            count(close)
        ),
        (_, 0) => format!("{} found by language ({languages}).", count(exact)),
        _ => format!(
            "{} found by language ({languages}). {} more only close to it, listed last and marked: do \
             not count them.",
            count(exact),
            count(close)
        ),
    };
    let more = if page < pages {
        format!(" Call again with page: {} for the next ones.", page + 1)
    } else {
        String::new()
    };
    format!("{found} Page {page} of {pages}.{more}")
}

/// # Errors
/// A Kavita fault, counted, as the person's sentence.
pub async fn search_library(
    kavita: &Kavita,
    metrics: &Metrics,
    handles: &Handles,
    shelves: &Shelves,
    who: &Identity,
    args: SearchArgs,
    limit: u64,
) -> Result<Told, Told> {
    let who = &writing_in(who, args.language.as_deref(), metrics);
    let asked = clean(args.query.as_deref().unwrap_or("*").trim(), MAX_QUERY);
    // Blank, or a "*", is the model naming nothing: every book.
    let query = Query::new(&asked);
    let all = kavita
        .all_series(&who.kavita_key)
        .await
        .map_err(|e| failed(metrics, who, &e))?;
    let series = granted(metrics, who, query.as_ref(), all);
    let contents = shelves
        .read(kavita, who, &series, Instant::now())
        .await
        .map_err(|e| failed(metrics, who, &e))?;
    for e in &contents.unreadable {
        fault(metrics, who, e);
    }
    let incomplete = match contents.unreadable.len() {
        0 => String::new(),
        n => format!(
            "\n\nFor you, not to repeat: Kavita could not read {n} of their series, so books may be \
             missing here. Say so."
        ),
    };
    let hits = matching(query.as_ref(), &series, &contents);
    if hits.is_empty() {
        // The model's next step, in the result: Hermes does not pass a server's instructions to the
        // model (HER-64). In English, as text only the model reads.
        let text = format!(
            "{}\n\nFor you, not to repeat: this search reads titles, series and authors, in every \
             language. Try fewer words, the author alone, or a web search for the title in the other \
             languages it is sold in. If it is still not here, they do not have it: offer to request \
             it if you can.{incomplete}",
            messages::nothing_found(who.language, &asked)
        );
        return Ok(Told::new(
            if incomplete.is_empty() {
                "not_found"
            } else {
                "incomplete"
            },
            text,
        ));
    }
    let pages = hits.len().div_ceil(PAGE);
    // A page past the end is the last one, and the summary says which that is.
    let page = args.page.unwrap_or(1).clamp(1, pages);
    let now = Instant::now();
    let mut lines = vec![summary(&hits, page, pages)];
    for h in hits.iter().skip((page - 1) * PAGE).take(PAGE) {
        let b = book_of(h.series, h.chapter);
        let line = book_line(who, h.series, h.chapter, &b, limit);
        let handle = handles.mint(&who.profile, b, now);
        // Without an exact match the summary already says so of every line.
        let close = if h.close && !hits[0].close {
            " | only close"
        } else {
            ""
        };
        lines.push(format!("handle={handle} {line}{close}"));
    }
    let outcome = if !incomplete.is_empty() {
        "incomplete"
    } else if hits[0].close {
        "close"
    } else if page < pages {
        "found_more"
    } else {
        "found"
    };
    Ok(Told::new(outcome, lines.join("\n") + &incomplete))
}

/// The person's answer to the confirmation. `NoAnswer` is a timeout, a broken exchange, or a form closed
/// without a choice, which is also how a chat client reports its own timeout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Accepted,
    Declined,
    NoAnswer,
}

#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SendArgs {
    /// The handle search_library gave for the book. Never a number.
    pub handle: String,
    /// The Kindle's name, only when the person has several.
    #[serde(default)]
    pub kindle: Option<String>,
    /// The ISO 639-1 code of the language the person wrote in, such as "en". Replies use it.
    #[serde(default)]
    pub language: Option<String>,
    /// Sends another copy of a book sent recently. True only when this tool has already answered that
    /// the book was sent, and the person, told so, asked for another copy.
    #[serde(default)]
    pub again: bool,
}

fn skipped(metrics: &Metrics, kind: &'static str, text: String) -> Result<Told, Told> {
    metrics.inc(SEND_SKIPPED, kind);
    Ok(Told::new(kind, text))
}

/// The send itself. The claim is undone only when Kavita certainly did not send.
async fn deliver(
    kavita: &Kavita,
    metrics: &Metrics,
    who: &Identity,
    parcel: Parcel,
    claim: Claim<'_>,
) -> Result<(), Told> {
    let written = |r: &std::io::Result<()>| {
        if let Err(e) = r {
            metrics.inc(STATE_FAILURES, "sent_file");
            tracing::error!(error = %e, "the sent file was not written: a restart reads an old one");
        }
    };
    written(&claim.saved);
    let Err(e) = kavita
        .send_to(&who.kavita_key, parcel.device, parcel.chapter)
        .await
    else {
        return Ok(());
    };
    let text = fault(metrics, who, &e);
    if e.may_have_sent() {
        // The claim stays: trying again must not send a second copy.
        let text = format!(
            "{}\n\nFor you, not to repeat: do not call send_to_kindle again for this book now. Tell \
             them, and wait for them to say it did not arrive.",
            messages::maybe_sent(who.language)
        );
        return Err(Told::new("maybe_sent", text));
    }
    written(&claim.undo());
    let text = match e {
        KavitaError::Refused(_) => messages::send_refused(who.language, who.admin.as_deref()),
        _ => text,
    };
    Err(Told::new("failed", text))
}

/// Checks run in this order and every refusal before the final send sends nothing: the configured
/// Kindle flag, elicitation support, the handle, the Kindle in Kavita, the format, the size, a recent
/// send of the same book, Kavita's email setting, the confirmation, and a send made while it was asked.
///
/// # Errors
/// A Kavita fault, or email switched off, counted, as the person's sentence.
#[allow(clippy::too_many_arguments)]
pub async fn send_to_kindle<F, Fut>(
    kavita: &Kavita,
    metrics: &Metrics,
    handles: &Handles,
    sent: &Sent,
    who: &Identity,
    args: SendArgs,
    limit: u64,
    can_ask: bool,
    ask: F,
    cancelled: impl Fn() -> bool,
) -> Result<Told, Told>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Answer>,
{
    let who = &writing_in(who, args.language.as_deref(), metrics);
    let (l, admin) = (who.language, who.admin.as_deref());
    // The chat should not offer this tool to such a person; the server does not rely on it.
    if !who.kindle {
        tracing::info!(profile = %who.profile, "send_to_kindle refused: no Kindle configured");
        return skipped(metrics, "no_kindle", messages::no_kindle(l, admin));
    }
    if !can_ask {
        metrics.inc(REQUEST_FAILURES, "elicitation_unsupported");
        return Ok(Told::new("cannot_ask", messages::no_elicitation(l)));
    }
    let Some(book) = handles.resolve(&who.profile, args.handle.trim(), Instant::now()) else {
        return skipped(metrics, "unknown_handle", messages::unknown_handle(l));
    };
    let key = &who.kavita_key;
    let kindles: Vec<_> = kavita
        .devices(key)
        .await
        .map_err(|e| failed(metrics, who, &e))?
        .into_iter()
        .filter(|d| d.platform == KINDLE)
        .collect();
    let names: Vec<String> = kindles.iter().map(|d| clean(&d.name, MAX_NAME)).collect();
    let device = match (kindles.len(), args.kindle.as_deref()) {
        (0, _) => return skipped(metrics, "no_kindle", messages::no_kindle(l, admin)),
        (1, _) => &kindles[0],
        (_, Some(want)) => match kindles
            .iter()
            .zip(&names)
            .find(|(_, n)| n.eq_ignore_ascii_case(want.trim()))
        {
            Some((d, _)) => d,
            None => return Ok(Told::new("which_kindle", messages::which_kindle(l, &names))),
        },
        (_, None) => return Ok(Told::new("which_kindle", messages::which_kindle(l, &names))),
    };
    let device_name = clean(&device.name, MAX_NAME);
    if !book.format.kindle_ok() {
        return skipped(
            metrics,
            "format",
            messages::bad_format(l, &book.title, book.format.label()),
        );
    }
    if book.bytes >= limit {
        return skipped(
            metrics,
            "too_large",
            messages::too_large(l, &book.title, book.bytes, limit),
        );
    }
    let parcel = Parcel {
        device: device.id,
        chapter: book.chapter_id,
    };
    let now = SystemTime::now();
    let already_sent = |refused: Refused| {
        tracing::info!(profile = %who.profile, chapter = book.chapter_id, "send_to_kindle refused: sent recently");
        // The model's next step, in English, as search_library's empty result gives it.
        let from = match refused.wait.as_millis().div_ceil(60_000) {
            0 => String::new(),
            minutes => format!(", and not before {minutes} min from now"),
        };
        let text = format!(
            "{}\n\nFor you, not to repeat: this call sent nothing. Tell them so. Only if they then ask \
             for another copy{from}, call send_to_kindle with again: true.",
            // A fresh time: the form can have stayed open for minutes.
            messages::already_sent(l, &book.title, &device_name, refused.at.age(SystemTime::now()))
        );
        skipped(metrics, "already_sent", text)
    };
    let last = match sent.check(parcel, args.again, now) {
        Ok(last) => last,
        Err(refused) => return already_sent(refused),
    };
    if !kavita
        .email_setup(key)
        .await
        .map_err(|e| failed(metrics, who, &e))?
    {
        metrics.inc(KAVITA_FAILURES, "email_off");
        return Err(Told::new("failed", messages::email_off(l, admin)));
    }
    let question = messages::confirm(
        l,
        &book.title,
        book.format.label(),
        book.bytes,
        &device_name,
        last.map(|at| at.age(now)),
    );
    match ask(question).await {
        Answer::Accepted if !cancelled() => {}
        Answer::Declined => return skipped(metrics, "declined", messages::not_sent(l)),
        // No answer in time, or an accept that arrived after the call was abandoned.
        Answer::Accepted | Answer::NoAnswer => {
            return skipped(metrics, "unanswered", messages::no_answer(l))
        }
    }
    let claim = match sent.claim(parcel, last, SystemTime::now()) {
        Ok(claim) => claim,
        Err(refused) => return already_sent(refused),
    };
    deliver(kavita, metrics, who, parcel, claim).await?;
    // Only after Kavita answered 2xx: a refused or failed send was counted as a fault above.
    metrics.inc(SENT, "kindle");
    tracing::info!(profile = %who.profile, chapter = book.chapter_id, "sent to Kindle");
    Ok(Told::new("sent", messages::sent(l)))
}
