//! Every sentence a person reads, from `locales/<code>.json` (see `locale`), one language per message.
//! Titles and names passed in are already `clean`ed by the caller. `admin` is the person to turn to
//! when Kavita needs fixing (`KAVITA_MCP_ADMIN_NAME`); unset, the sentences name the role instead.

use std::time::Duration;

use crate::config::Language;
use crate::kavita::{Format, KavitaError};

/// "Tell X." with the configured name, or the role when none is set: two keys, because the two forms
/// are worded differently in each language.
fn tell(l: Language, admin: Option<&str>) -> String {
    match admin {
        Some(a) => l.render("admin_named", &[("admin", a)]),
        None => l.text("admin_unnamed").into(),
    }
}

/// A sentence that ends by telling the person whom to turn to.
fn with_tell(l: Language, key: &str, admin: Option<&str>) -> String {
    l.render(key, &[("tell", &tell(l, admin))])
}

/// Untrusted text from Kavita's file metadata: no control characters, bounded length.
#[must_use]
pub fn clean(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect()
}

/// MiB with one decimal, ".0" dropped; the decimal mark and the unit follow the language.
#[must_use]
pub fn size(l: Language, bytes: u64) -> String {
    let tenths = (bytes * 10 + 524_288) / 1_048_576;
    let n = if tenths.is_multiple_of(10) {
        format!("{}", tenths / 10)
    } else {
        format!("{}{}{}", tenths / 10, l.text("decimal_mark"), tenths % 10)
    };
    l.render("size", &[("n", &n)])
}

pub fn nothing_found(l: Language, query: &str) -> String {
    l.render("nothing_found", &[("query", query)])
}

/// `n` books asked for by a handle this person does not have.
pub fn unknown_handle(l: Language, n: usize) -> String {
    l.render(&l.plural("unknown_handle", n), &[("n", &n.to_string())])
}

/// Names in the language's quotation marks: "A", "B" and "C".
fn listed(l: Language, names: &[&str]) -> String {
    let quoted: Vec<String> = names
        .iter()
        .map(|n| l.render("quoted", &[("name", n)]))
        .collect();
    match quoted.split_last() {
        Some((end, start)) if !start.is_empty() => {
            l.render("list_and", &[("first", &start.join(", ")), ("last", end)])
        }
        _ => quoted.join(", "),
    }
}

pub fn no_kindle(l: Language, admin: Option<&str>) -> String {
    match admin {
        Some(a) => l.render("no_kindle_named", &[("admin", a)]),
        None => l.text("no_kindle_unnamed").into(),
    }
}

pub fn which_kindle(l: Language, names: &[&str]) -> String {
    l.render("which_kindle", &[("list", &listed(l, names))])
}

/// The format is named when a person would know its name.
pub fn bad_format(l: Language, title: &str, format: Format) -> String {
    match format {
        Format::Image | Format::Unknown => l.render("bad_format_unnamed", &[("title", title)]),
        Format::Archive | Format::Epub | Format::Pdf => l.render(
            "bad_format",
            &[("title", title), ("format", format.label())],
        ),
    }
}

pub fn too_large(l: Language, title: &str, bytes: u64, limit: u64) -> String {
    l.render(
        "too_large",
        &[
            ("title", title),
            ("size", &size(l, bytes)),
            ("limit", &size(l, limit)),
        ],
    )
}

pub fn email_off(l: Language, admin: Option<&str>) -> String {
    with_tell(l, "email_off", admin)
}

/// Whole minutes under an hour, never zero, then whole hours.
fn span(l: Language, d: Duration) -> String {
    let minutes = (d.as_secs() / 60).max(1);
    let (key, n) = match minutes {
        0..60 => ("minutes", minutes),
        _ => ("hours", minutes / 60),
    };
    l.render(key, &[("n", &n.to_string())])
}

/// One book of the confirmation. `sent_ago` is set when this would be one more copy: the person must see
/// that before accepting.
pub struct Line<'a> {
    pub title: &'a str,
    pub format: &'a str,
    pub bytes: u64,
    pub sent_ago: Option<Duration>,
}

/// One question for all the books: a sentence for one, a list for several.
pub fn confirm(l: Language, device: &str, books: &[Line]) -> String {
    let [b] = books else {
        let list: Vec<String> = books.iter().map(|b| confirm_line(l, b)).collect();
        return l.render(
            "confirm_many",
            &[
                ("n", &books.len().to_string()),
                ("device", device),
                ("list", &list.join("\n")),
            ],
        );
    };
    let question = l.render(
        "confirm",
        &[
            ("title", b.title),
            ("format", b.format),
            ("size", &size(l, b.bytes)),
            ("device", device),
        ],
    );
    match b.sent_ago {
        None => question,
        Some(ago) => l.render(
            "confirm_again",
            &[("ago", &span(l, ago)), ("question", &question)],
        ),
    }
}

fn confirm_line(l: Language, b: &Line) -> String {
    let size = size(l, b.bytes);
    let mut args = vec![("title", b.title), ("format", b.format), ("size", &size)];
    let Some(ago) = b.sent_ago.map(|ago| span(l, ago)) else {
        return l.render("confirm_line", &args);
    };
    args.push(("ago", &ago));
    l.render("confirm_line_again", &args)
}

/// "Asked Kavita to send", not "sent": true too of a send that may not have left.
pub fn already_sent(l: Language, title: &str, device: &str, ago: Duration) -> String {
    l.render(
        "already_sent",
        &[("title", title), ("device", device), ("ago", &span(l, ago))],
    )
}

/// The send failed in a way that does not say whether the mail left ([`KavitaError::may_have_sent`]).
pub fn maybe_sent(l: Language, titles: &[&str]) -> String {
    let key = l.plural("maybe_sent", titles.len());
    l.render(&key, &[("books", &listed(l, titles))])
}

/// Kavita certainly did not send these; `why` is a whole sentence.
pub fn not_delivered(l: Language, titles: &[&str], why: &str) -> String {
    let books = listed(l, titles);
    l.render("not_delivered", &[("books", &books), ("why", why)])
}

/// Confirmed, but the call had no time left for these.
pub fn not_tried(l: Language, titles: &[&str]) -> String {
    l.render("not_tried", &[("books", &listed(l, titles))])
}

pub fn not_sent(l: Language) -> String {
    l.text("not_sent").into()
}

/// The person did not say no: the form went unanswered.
pub fn no_answer(l: Language) -> String {
    l.text("no_answer").into()
}

pub fn sent(l: Language, titles: &[&str]) -> String {
    let key = l.plural("sent", titles.len());
    l.render(&key, &[("books", &listed(l, titles))])
}

/// Never Kavita's own text: a 400's body is in the person's Kavita locale and is logged, not shown.
pub fn kavita_fault(l: Language, admin: Option<&str>, e: &KavitaError) -> String {
    match e {
        KavitaError::Unreachable | KavitaError::Unanswered => l.text("kavita_unreachable").into(),
        KavitaError::KeyRejected => with_tell(l, "kavita_key_rejected", admin),
        KavitaError::Http5xx | KavitaError::Refused(_) => with_tell(l, "kavita_problem", admin),
    }
}

/// The send itself failed on Kavita's side: only then is "refused to send it" true.
pub fn send_refused(l: Language, admin: Option<&str>) -> String {
    with_tell(l, "send_refused", admin)
}

pub fn no_elicitation(l: Language) -> String {
    l.text("no_elicitation").into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kavita::{Format, KavitaError};

    fn fr() -> Language {
        Language::parse("fr").unwrap()
    }

    fn en() -> Language {
        Language::parse("en").unwrap()
    }

    /// Every sentence, rendered in both languages: none may be empty or identical across languages.
    fn all(l: Language, admin: Option<&str>) -> Vec<String> {
        let names = ["A", "B"];
        let line = |sent_ago| Line {
            title: "T",
            format: "EPUB",
            bytes: 2_200_000,
            sent_ago,
        };
        let (new, repeat) = (line(None), line(Some(Duration::ZERO)));
        vec![
            nothing_found(l, "q"),
            unknown_handle(l, 1),
            unknown_handle(l, 2),
            no_kindle(l, admin),
            which_kindle(l, &names),
            bad_format(l, "T", Format::Archive),
            bad_format(l, "T", Format::Unknown),
            too_large(l, "T", 43_000_000, 26_214_400),
            email_off(l, admin),
            confirm(l, "K", std::slice::from_ref(&new)),
            confirm(l, "K", std::slice::from_ref(&repeat)),
            confirm(l, "K", &[new, repeat]),
            already_sent(l, "T", "K", Duration::ZERO),
            maybe_sent(l, &["T"]),
            maybe_sent(l, &names),
            not_delivered(l, &names, "W"),
            not_tried(l, &names),
            not_sent(l),
            no_answer(l),
            sent(l, &["T"]),
            sent(l, &names),
            kavita_fault(l, admin, &KavitaError::Unreachable),
            kavita_fault(l, admin, &KavitaError::KeyRejected),
            kavita_fault(l, admin, &KavitaError::Http5xx),
            kavita_fault(l, admin, &KavitaError::Refused("x".into())),
            send_refused(l, admin),
            no_elicitation(l),
        ]
    }

    #[test]
    fn every_sentence_exists_in_both_languages() {
        for admin in [None, Some("Bob")] {
            for (fr, en) in all(fr(), admin).iter().zip(all(en(), admin).iter()) {
                assert!(!fr.is_empty() && !en.is_empty());
                assert_ne!(fr, en, "same text in fr and en: {en}");
            }
        }
    }

    #[test]
    fn sizes_follow_the_language() {
        assert_eq!(size(fr(), 2_202_009), "2,1 Mo");
        assert_eq!(size(en(), 2_202_009), "2.1 MB");
        assert_eq!(size(en(), 26_214_400), "25 MB");
    }

    #[test]
    fn a_span_is_in_minutes_then_hours_and_never_zero() {
        for (secs, said) in [
            (0, "1 min"),
            (13 * 60 + 59, "13 min"),
            (3599, "59 min"),
            (3600, "1 h"),
            (86_399, "23 h"),
        ] {
            assert_eq!(span(en(), Duration::from_secs(secs)), said, "{secs} s");
        }
    }

    #[test]
    fn the_sentences_are_verbatim() {
        assert_eq!(
            no_kindle(fr(), Some("Bob")),
            "Tu n'as pas de Kindle enregistrée dans Kavita. Bob peut en ajouter une."
        );
        assert_eq!(
            no_kindle(en(), Some("Bob")),
            "You don't have a Kindle set up in Kavita. Bob can add one."
        );
        assert_eq!(
            send_refused(en(), Some("Bob")),
            "Kavita refused the request. Tell Bob."
        );
        assert_eq!(
            send_refused(fr(), Some("Bob")),
            "Kavita a refusé la demande. Préviens Bob."
        );
    }

    #[test]
    fn a_refusal_never_echoes_kavitas_body() {
        let body = "send-to-size-limit secret@kindle.com";
        assert!(!kavita_fault(en(), None, &KavitaError::Refused(body.into())).contains("secret"));
    }

    #[test]
    fn without_an_admin_name_the_sentences_name_the_role() {
        assert_eq!(
            no_kindle(en(), None),
            "You don't have a Kindle set up in Kavita. Your Kavita admin can add one."
        );
        assert_eq!(
            no_kindle(fr(), None),
            "Tu n'as pas de Kindle enregistrée dans Kavita. L'admin de Kavita peut en ajouter une."
        );
        assert_eq!(
            email_off(en(), None),
            "Sending to a Kindle is switched off in Kavita right now. Tell your Kavita admin."
        );
        assert_eq!(
            kavita_fault(fr(), None, &KavitaError::Http5xx),
            "Kavita a rencontré un problème. Préviens l'admin de Kavita."
        );
    }

    #[test]
    fn clean_strips_controls_and_caps() {
        assert_eq!(clean("a\u{7}b\nc", 2), "ab");
    }
}
