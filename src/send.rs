//! `send_to_kindle`: several books, one confirmation, one Kavita call per book. The confirmation is passed
//! in as `ask`, so every path that must send nothing is testable without a client.
//!
//! One call per book, because Kavita's answer to a call with several chapters does not say which failed.

use std::future::Future;
use std::time::{Duration, Instant, SystemTime};

use rmcp::schemars;
use serde::Deserialize;

use crate::call::Told;
use crate::config::{Identity, Language};
use crate::handles::{Book, Handles};
use crate::kavita::{Device, Format, Kavita, KavitaError, KINDLE};
use crate::messages::{self, clean};
use crate::metrics::{
    Metrics, KAVITA_FAILURES, REQUEST_FAILURES, SEND_SKIPPED, SENT, STATE_FAILURES,
};
use crate::sent::{At, Parcel, Refused, Sent};
use crate::tools::{failed, fault, writing_in, MAX_NAME};

/// What one confirmation can list and still be read.
const MAX_BOOKS: usize = 10;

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
    /// The handles search_library gave, one for each book the person asked for. Never numbers.
    #[schemars(length(min = 1, max = MAX_BOOKS))]
    pub handles: Vec<String>,
    /// The Kindle's name, only when the person has several.
    #[serde(default)]
    pub kindle: Option<String>,
    /// The ISO 639-1 code of the language the person wrote in, such as "en". Replies use it.
    #[serde(default)]
    pub language: Option<String>,
    /// Sends another copy of books sent recently. True only when this tool has already answered that
    /// the books were sent, and the person, told so, asked for another copy.
    #[serde(default)]
    pub again: bool,
}

/// What a send works with. `limit` is the size of the largest email, so of one book.
pub struct Post<'a> {
    pub kavita: &'a Kavita,
    pub metrics: &'a Metrics,
    pub handles: &'a Handles,
    pub sent: &'a Sent,
    pub limit: u64,
}

/// What became of one book.
enum Fate {
    Sent,
    MaybeSent,
    /// Kavita certainly did not send it. The person's sentence says why.
    Failed(String),
    /// Confirmed, but the call was out of time or cancelled before its turn.
    NotTried,
    Format(Format),
    TooLarge(u64),
    AlreadySent(Refused),
}

impl Fate {
    /// The call's outcome when this is the gravest fate in it.
    fn kind(&self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::MaybeSent => "maybe_sent",
            Self::Failed(_) => "failed",
            Self::NotTried => "not_tried",
            Self::AlreadySent(_) => "already_sent",
            Self::Format(_) => "format",
            Self::TooLarge(_) => "too_large",
        }
    }
}

type Fates = Vec<(String, Fate)>;

/// A book that passed every check. `last` is the send it would repeat.
struct Ready {
    book: Book,
    parcel: Parcel,
    last: Option<At>,
}

/// The books of one call, before the question.
struct Round {
    device: String,
    ready: Vec<Ready>,
    left_out: Fates,
}

/// An answer that ends the call early, itself `Ok` or `Err` for the model.
type Early = Result<Told, Told>;

fn skipped(metrics: &Metrics, kind: &'static str, books: usize, text: String) -> Early {
    for _ in 0..books {
        metrics.inc(SEND_SKIPPED, kind);
    }
    Ok(Told::new(kind, text))
}

/// Each book in one counter, once. A failed or doubtful send was counted as Kavita's fault.
fn count(metrics: &Metrics, fate: &Fate) {
    match fate {
        Fate::Sent => metrics.inc(SENT, "kindle"),
        Fate::MaybeSent | Fate::Failed(_) => {}
        skipped => metrics.inc(SEND_SKIPPED, skipped.kind()),
    }
}

/// The handles as given, each once.
fn distinct(handles: &[String]) -> Vec<&str> {
    let mut seen = Vec::new();
    for h in handles.iter().map(|h| h.trim()) {
        if !seen.contains(&h) {
            seen.push(h);
        }
    }
    seen
}

/// The books behind the handles, each once: two searches give one book two handles. One unknown handle
/// stops the call before the question. The model can search again by itself, and the person then confirms
/// all their books at once, instead of a list with a hole nobody can name.
fn known(post: &Post<'_>, who: &Identity, handles: &[&str]) -> Result<Vec<Book>, Early> {
    let now = Instant::now();
    let (mut books, mut unknown) = (Vec::<Book>::new(), Vec::new());
    for handle in handles {
        match post.handles.resolve(&who.profile, handle, now) {
            Some(b) if books.iter().any(|known| known.chapter_id == b.chapter_id) => {}
            Some(b) => books.push(b),
            None => unknown.push(clean(handle, 16)),
        }
    }
    if unknown.is_empty() {
        return Ok(books);
    }
    let text = format!(
        "{}\n\nFor you, not to repeat: nothing was sent, and they were not asked. These handles are not from \
         a recent search of theirs: {}. Call search_library for those books, then send_to_kindle once \
         with the handles of all the books they asked for.",
        messages::unknown_handle(who.language, unknown.len()),
        unknown.join(", ")
    );
    Err(skipped(post.metrics, "unknown_handle", unknown.len(), text))
}

/// The person's Kindle, or the one `want` names when they have several.
async fn kindle(
    post: &Post<'_>,
    who: &Identity,
    want: Option<&str>,
    books: usize,
) -> Result<Device, Early> {
    let l = who.language;
    let mut kindles: Vec<Device> = post
        .kavita
        .devices(&who.kavita_key)
        .await
        .map_err(|e| Err(failed(post.metrics, who, &e)))?
        .into_iter()
        .filter(|d| d.platform == KINDLE)
        .map(|d| Device {
            name: clean(&d.name, MAX_NAME),
            ..d
        })
        .collect();
    let chosen = match (kindles.len(), want) {
        (0, _) => {
            let text = messages::no_kindle(l, who.admin.as_deref());
            return Err(skipped(post.metrics, "no_kindle", books, text));
        }
        (1, _) => Some(0),
        (_, want) => want.and_then(|w| {
            kindles
                .iter()
                .position(|d| d.name.eq_ignore_ascii_case(w.trim()))
        }),
    };
    let Some(i) = chosen else {
        let names: Vec<&str> = kindles.iter().map(|d| d.name.as_str()).collect();
        let text = format!(
            "{}\n\nFor you, not to repeat: nothing was sent. Ask them, then call send_to_kindle again with \
             kindle set to the name they choose.",
            messages::which_kindle(l, &names)
        );
        return Err(Ok(Told::new("which_kindle", text)));
    };
    Ok(kindles.swap_remove(i))
}

/// Why this book cannot go, or what is needed to send it.
fn checked(post: &Post<'_>, device: u32, again: bool, book: Book) -> Result<Ready, (String, Fate)> {
    if !book.format.kindle_ok() {
        return Err((book.title, Fate::Format(book.format)));
    }
    if book.bytes >= post.limit {
        return Err((book.title, Fate::TooLarge(book.bytes)));
    }
    let parcel = Parcel {
        device,
        chapter: book.chapter_id,
    };
    match post.sent.check(parcel, again, SystemTime::now()) {
        Ok(last) => Ok(Ready { book, parcel, last }),
        Err(refused) => Err((book.title, Fate::AlreadySent(refused))),
    }
}

/// Every check that comes before the question, from the handles on.
async fn prepare(
    post: &Post<'_>,
    who: &Identity,
    args: &SendArgs,
    handles: &[&str],
) -> Result<Round, Early> {
    let books = known(post, who, handles)?;
    let device = kindle(post, who, args.kindle.as_deref(), books.len()).await?;
    let (mut ready, mut left_out) = (Vec::new(), Vec::new());
    for book in books {
        match checked(post, device.id, args.again, book) {
            Ok(r) => ready.push(r),
            Err(out) => left_out.push(out),
        }
    }
    if !ready.is_empty()
        && !post
            .kavita
            .email_setup(&who.kavita_key)
            .await
            .map_err(|e| Err(failed(post.metrics, who, &e)))?
    {
        post.metrics.inc(KAVITA_FAILURES, "email_off");
        let text = messages::email_off(who.language, who.admin.as_deref());
        return Err(Err(Told::new("failed", text)));
    }
    Ok(Round {
        device: device.name,
        ready,
        left_out,
    })
}

/// Why a book is left out, as the person reads it; `None` for the fates of a book that was not.
fn why_left_out(l: Language, device: &str, limit: u64, title: &str, fate: &Fate) -> Option<String> {
    match fate {
        Fate::Format(format) => Some(messages::bad_format(l, title, *format)),
        Fate::TooLarge(bytes) => Some(messages::too_large(l, title, *bytes, limit)),
        // A fresh time: the form can have stayed open for minutes.
        Fate::AlreadySent(refused) => {
            let ago = refused.at.age(SystemTime::now());
            Some(messages::already_sent(l, title, device, ago))
        }
        Fate::Sent | Fate::MaybeSent | Fate::Failed(_) | Fate::NotTried => None,
    }
}

/// What stays out and why, then the books that would go, then the one question.
fn question(l: Language, limit: u64, round: &Round) -> String {
    let now = SystemTime::now();
    let lines: Vec<messages::Line> = round
        .ready
        .iter()
        .map(|r| messages::Line {
            title: &r.book.title,
            format: r.book.format.label(),
            bytes: r.book.bytes,
            sent_ago: r.last.map(|at| at.age(now)),
        })
        .collect();
    let left_out: Vec<String> = round
        .left_out
        .iter()
        .filter_map(|(title, fate)| why_left_out(l, &round.device, limit, title, fate))
        .collect();
    let ask = messages::confirm(l, &round.device, &lines);
    if left_out.is_empty() {
        ask
    } else {
        format!("{}\n\n{ask}", left_out.join("\n"))
    }
}

/// The send itself, claimed just before it. The claim is undone only when Kavita certainly did not send.
async fn deliver(post: &Post<'_>, who: &Identity, ready: &Ready) -> Fate {
    let chapter = ready.parcel.chapter;
    let written = |r: &std::io::Result<()>| {
        if let Err(e) = r {
            post.metrics.inc(STATE_FAILURES, "sent_file");
            tracing::error!(error = %e, "the sent file was not written: a restart reads an old one");
        }
    };
    let claim = match post.sent.claim(ready.parcel, ready.last, SystemTime::now()) {
        Ok(claim) => claim,
        Err(refused) => return Fate::AlreadySent(refused),
    };
    written(&claim.saved);
    let Err(e) = post
        .kavita
        .send_to(&who.kavita_key, ready.parcel.device, chapter)
        .await
    else {
        tracing::info!(profile = %who.profile, chapter, "sent to Kindle");
        return Fate::Sent;
    };
    let text = fault(post.metrics, who, &e);
    if e.may_have_sent() {
        // The claim stays: trying again must not send a second copy.
        return Fate::MaybeSent;
    }
    written(&claim.undo());
    Fate::Failed(match e {
        KavitaError::Refused(_) => messages::send_refused(who.language, who.admin.as_deref()),
        _ => text,
    })
}

/// What the model must know and the person need not read, in English.
fn notes(fates: &Fates) -> Vec<String> {
    let mut notes = Vec::new();
    let any = |kind| fates.iter().any(|(_, f)| f.kind() == kind);
    if any("maybe_sent") {
        notes.push(
            "do not call send_to_kindle again now for a book that may have left. Tell them, and wait for \
             them to say it did not arrive."
                .into(),
        );
    }
    if any("not_tried") {
        notes.push(
            "the books there was no time for were not sent. If they ask for them, call send_to_kindle \
             with those handles alone."
                .into(),
        );
    }
    let wait = fates.iter().filter_map(|(_, f)| match f {
        Fate::AlreadySent(refused) => Some(refused.wait),
        _ => None,
    });
    if let Some(wait) = wait.max() {
        let from = match wait.as_millis().div_ceil(60_000) {
            0 => String::new(),
            minutes => format!(", and not before {minutes} min from now"),
        };
        notes.push(format!(
            "this call did not send again what was sent recently. Tell them so. Only if they then ask \
             for another copy{from}, call send_to_kindle with again: true and the handles of those books \
             alone."
        ));
    }
    notes
}

/// The call's one outcome: all sent, some, or the gravest of the reasons none was.
fn outcome(fates: &Fates) -> &'static str {
    const GRAVEST_FIRST: [&str; 6] = [
        "maybe_sent",
        "failed",
        "not_tried",
        "already_sent",
        "format",
        "too_large",
    ];
    let has = |kind: &str| fates.iter().any(|(_, f)| f.kind() == kind);
    match GRAVEST_FIRST.into_iter().find(|kind| has(kind)) {
        None => "sent",
        Some(_) if has("sent") => "partial",
        Some(kind) => kind,
    }
}

/// What became of every book: gone, doubtful, failed by reason, not tried, then left out.
fn report(l: Language, device: &str, limit: u64, fates: &Fates) -> Result<Told, Told> {
    let titles = |kind: &str| -> Vec<&str> {
        let of_kind = fates.iter().filter(|(_, f)| f.kind() == kind);
        of_kind.map(|(title, _)| title.as_str()).collect()
    };
    let mut said = Vec::new();
    let sent = titles("sent");
    if !sent.is_empty() {
        said.push(messages::sent(l, &sent));
    }
    let maybe = titles("maybe_sent");
    if !maybe.is_empty() {
        said.push(messages::maybe_sent(l, &maybe));
    }
    let mut failures: Vec<(&str, Vec<&str>)> = Vec::new();
    for (title, fate) in fates {
        let Fate::Failed(why) = fate else { continue };
        match failures.iter_mut().find(|(w, _)| w == why) {
            Some((_, books)) => books.push(title),
            None => failures.push((why, vec![title])),
        }
    }
    said.extend(
        failures
            .iter()
            .map(|(why, books)| messages::not_delivered(l, books, why)),
    );
    let not_tried = titles("not_tried");
    if !not_tried.is_empty() {
        said.push(messages::not_tried(l, &not_tried));
    }
    said.extend(
        fates
            .iter()
            .filter_map(|(title, fate)| why_left_out(l, device, limit, title, fate)),
    );
    let mut text = said.join("\n");
    let notes = notes(fates);
    if !notes.is_empty() {
        text = format!(
            "{text}\n\nFor you, not to repeat: {}",
            notes.join(" Also: ")
        );
    }
    match outcome(fates) {
        kind @ ("maybe_sent" | "failed") => Err(Told::new(kind, text)),
        kind => Ok(Told::new(kind, text)),
    }
}

/// The checks that need neither a handle nor Kavita.
fn refused_at_once(
    metrics: &Metrics,
    who: &Identity,
    can_ask: bool,
    books: usize,
) -> Option<Early> {
    // The chat should not offer this tool to such a person; the server does not rely on it.
    if !who.kindle {
        tracing::info!(profile = %who.profile, "send_to_kindle refused: no Kindle configured");
        let text = messages::no_kindle(who.language, who.admin.as_deref());
        return Some(skipped(metrics, "no_kindle", books, text));
    }
    if !can_ask {
        metrics.inc(REQUEST_FAILURES, "elicitation_unsupported");
        let text = messages::no_elicitation(who.language);
        return Some(Ok(Told::new("cannot_ask", text)));
    }
    // The schema says so too, but rmcp does not hold a call to it.
    if (1..=MAX_BOOKS).contains(&books) {
        return None;
    }
    let text = format!(
        "For you, not to repeat: nothing was sent, and they were not asked. send_to_kindle takes 1 to \
         {MAX_BOOKS} handles, one per book, and this call gave {books}. For more books, call it once \
         for each {MAX_BOOKS}."
    );
    Some(Ok(Told::new("bad_count", text)))
}

/// Checks run in this order and every refusal before the final send sends nothing: the configured
/// Kindle flag, elicitation support, how many books, the handles, the Kindle in Kavita, then per book the
/// format, the size and a recent send of it, then Kavita's email setting, the time for one more Kavita call
/// and the confirmation. After it,
/// per book: the call still running with time for one more Kavita call, and a send made while it was asked.
///
/// `time_left` is what the client will still wait; a call that outlives it reports to nobody.
///
/// # Errors
/// Nothing was sent, or perhaps something, for a Kavita fault or email switched off; counted, as the
/// person's sentence.
pub async fn send_to_kindle<F, Fut>(
    post: &Post<'_>,
    who: &Identity,
    args: SendArgs,
    can_ask: bool,
    ask: F,
    cancelled: impl Fn() -> bool,
    time_left: impl Fn() -> Duration,
) -> Result<Told, Told>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Answer>,
{
    let metrics = post.metrics;
    let who = &writing_in(who, args.language.as_deref(), metrics);
    let l = who.language;
    let handles = distinct(&args.handles);
    if let Some(early) = refused_at_once(metrics, who, can_ask, handles.len()) {
        return early;
    }
    let round = match prepare(post, who, &args, &handles).await {
        Ok(round) => round,
        Err(early) => return early,
    };
    for (_, fate) in &round.left_out {
        count(metrics, fate);
    }
    // Without time for even one send, a yes could not be kept, so it is not asked for.
    let in_time = time_left() >= post.kavita.timeout();
    if in_time && !round.ready.is_empty() {
        let books = round.ready.len();
        match ask(question(l, post.limit, &round)).await {
            Answer::Accepted if !cancelled() => {}
            Answer::Declined => return skipped(metrics, "declined", books, messages::not_sent(l)),
            // No answer in time, or an accept that arrived after the call was abandoned.
            Answer::Accepted | Answer::NoAnswer => {
                return skipped(metrics, "unanswered", books, messages::no_answer(l))
            }
        }
    }
    let mut fates = Vec::new();
    for ready in round.ready {
        let fate = if !in_time || cancelled() || time_left() < post.kavita.timeout() {
            Fate::NotTried
        } else {
            deliver(post, who, &ready).await
        };
        count(metrics, &fate);
        fates.push((ready.book.title, fate));
    }
    fates.extend(round.left_out);
    report(l, &round.device, post.limit, &fates)
}
