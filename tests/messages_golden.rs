//! Every sentence a person can read, in every language, with and without an admin name, against a
//! checked-in golden file. It pins the wording byte for byte, so moving the sentences into locale files
//! (or any later refactor) must leave `tests/messages.golden` untouched.
//!
//! Languages are parsed from YAML, as the identities file does, so this file never names how the
//! code represents a language.

use std::time::Duration;

use kavita_mcp::config::Language;
use kavita_mcp::kavita::{Format, KavitaError};
use kavita_mcp::messages as m;

fn render(l: Language, admin: Option<&str>) -> Vec<String> {
    // A title holding braces must come out verbatim, never read as a placeholder.
    let odd = "{title} {admin}";
    let two = ["Kindle d'Alice", "Bob's Kindle"];
    let line = |title, format, bytes, sent_ago| m::Line {
        title,
        format,
        bytes,
        sent_ago,
    };
    let ago = Some(Duration::from_secs(780));
    let three = ["Emma", odd, "Candide"];
    vec![
        m::size(l, 0),
        m::size(l, 2_202_009),
        m::size(l, 26_214_400),
        m::size(l, 43_000_000),
        m::nothing_found(l, "Le Petit Prince"),
        m::nothing_found(l, odd),
        m::unknown_handle(l, 1),
        m::unknown_handle(l, 2),
        m::no_kindle(l, admin),
        m::which_kindle(l, &two),
        m::bad_format(l, "Watchmen", Format::Archive),
        m::bad_format(l, odd, Format::Unknown),
        m::too_large(l, "Les Misérables", 43_000_000, 26_214_400),
        m::email_off(l, admin),
        m::confirm(
            l,
            "Alice's Kindle",
            &[line("The Midnight Library", "EPUB", 2_202_009, None)],
        ),
        m::confirm(l, odd, &[line(odd, "PDF", 1_048_576, None)]),
        m::confirm(l, odd, &[line(odd, "PDF", 1_048_576, ago)]),
        m::confirm(
            l,
            odd,
            &[
                line("Emma", "EPUB", 2_202_009, None),
                line(odd, "PDF", 1_048_576, ago),
                line("Candide", "EPUB", 1_048_576, None),
            ],
        ),
        m::already_sent(l, odd, odd, Duration::from_secs(7200)),
        m::maybe_sent(l, &["Emma"]),
        m::maybe_sent(l, &three),
        m::not_delivered(l, &["Emma"], &m::send_refused(l, admin)),
        m::not_delivered(
            l,
            &three,
            &m::kavita_fault(l, admin, &KavitaError::Unreachable),
        ),
        m::not_tried(l, &["Emma"]),
        m::not_tried(l, &three),
        m::not_sent(l),
        m::no_answer(l),
        m::sent(l, &["Emma"]),
        m::sent(l, &["Emma", "Candide"]),
        m::sent(l, &three),
        m::kavita_fault(l, admin, &KavitaError::Unreachable),
        m::kavita_fault(l, admin, &KavitaError::KeyRejected),
        m::kavita_fault(l, admin, &KavitaError::Http5xx),
        m::kavita_fault(l, admin, &KavitaError::Refused("body".into())),
        m::send_refused(l, admin),
        m::no_elicitation(l),
    ]
}

fn all() -> String {
    let mut out = String::new();
    for code in ["en", "fr"] {
        let l: Language = serde_norway::from_str(code).unwrap();
        for admin in [None, Some("Bob")] {
            out.push_str(&format!("## {code} admin={admin:?}\n"));
            for line in render(l, admin) {
                out.push_str(&line);
                out.push('\n');
            }
        }
    }
    out
}

#[test]
fn every_sentence_matches_the_golden_file() {
    assert_eq!(all(), include_str!("messages.golden"));
}
