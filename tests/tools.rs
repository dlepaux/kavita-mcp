//! The two tools as plain functions against a wiremock Kavita. No test reaches a
//! real Kavita: nothing here can send a book.

use std::time::{Duration, Instant, SystemTime};

use kavita_mcp::call::Told;
use kavita_mcp::config::{Identity, Language};
use kavita_mcp::handles::Handles;
use kavita_mcp::kavita::Kavita;
use kavita_mcp::library::Shelves;
use kavita_mcp::metrics::Metrics;
use kavita_mcp::send::{send_to_kindle, Answer, Post, SendArgs};
use kavita_mcp::sent::{Parcel, Sent, Windows};
use kavita_mcp::tools::{self, SearchArgs};
use serde_json::json;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const LIMIT: u64 = 26_214_400;

/// A client that would wait for ever.
fn no_hurry() -> Duration {
    Duration::MAX
}

fn who(profile: &str, language: Language, libraries: &[&str]) -> Identity {
    Identity {
        profile: profile.into(),
        token_sha256: [0; 32],
        language,
        libraries: libraries.iter().map(|s| s.to_string()).collect(),
        kavita_key: format!("key-{profile}"),
        admin: Some("Carol".into()),
        kindle: true,
    }
}

/// The same person, configured as having no Kindle.
fn without_kindle(me: Identity) -> Identity {
    Identity {
        kindle: false,
        ..me
    }
}

fn counter(m: &Metrics, name: &str, kind: &str) -> String {
    let prefix = format!("{name}{{kind=\"{kind}\"}} ");
    m.render()
        .lines()
        .find_map(|l| l.strip_prefix(&prefix).map(str::to_string))
        .unwrap()
}

/// Counting an outcome the tool does not declare panics here; in a release it would only start a
/// series late.
fn declared(tool: &str, outcome: &str) {
    Metrics::new().answered(tool, outcome, 0, std::time::Duration::ZERO);
}

/// The text of an answer that came to `outcome`, which is what the metrics count.
fn told(tool: &str, out: Result<Told, Told>, outcome: &str) -> String {
    let told = out.expect("an answer, not a tool error");
    assert_eq!(told.outcome, outcome, "{}", told.text);
    declared(tool, outcome);
    told.text
}

/// The text of a tool error that came to `outcome`.
fn refused(tool: &str, out: Result<Told, Told>, outcome: &str) -> String {
    let told = out.expect_err("a tool error");
    assert_eq!(told.outcome, outcome, "{}", told.text);
    declared(tool, outcome);
    told.text
}

/// One search by someone whose library was never read before.
async fn search_library(
    k: &Kavita,
    m: &Metrics,
    h: &Handles,
    me: &Identity,
    query: &str,
    language: Option<&str>,
    limit: u64,
) -> Result<Told, Told> {
    let args = SearchArgs {
        query: Some(query.into()),
        page: None,
        language: language.map(Into::into),
    };
    tools::search_library(k, m, h, &Shelves::default(), me, args, limit).await
}

/// The book lines of a search, without its summary.
fn books(out: &str) -> Vec<&str> {
    out.lines().filter(|l| l.starts_with("handle=")).collect()
}

/// Series 7 in Fiction (one EPUB chapter), series 8 in Comics (one CBZ chapter).
async fn library() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/Series/all-v2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": 7, "name": "Le Bleu des abysses", "libraryName": "Fiction"},
            {"id": 8, "name": "Atlas des abysses\u{7}", "libraryName": "Comics"}
        ])))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/Search/chapters-by-series"))
        .and(query_param("seriesId", "7"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": 10, "titleName": "", "range": "1", "files": [{"format": 3, "bytes": 2_202_009}]}
        ])))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/Search/chapters-by-series"))
        .and(query_param("seriesId", "8"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": 20, "titleName": "", "range": "1", "files": [{"format": 1, "bytes": 5_000_000}]}
        ])))
        .mount(&s)
        .await;
    s
}

#[tokio::test]
async fn search_lists_books_with_handles_and_no_ids() {
    let s = library().await;
    let (k, m, h) = (
        Kavita::new(&s.uri(), Duration::from_secs(5)),
        Metrics::new(),
        Handles::default(),
    );
    let me = who(
        "alice",
        Language::parse("fr").unwrap(),
        &["Fiction", "Comics"],
    );
    let out = told(
        "search_library",
        search_library(&k, &m, &h, &me, "abysses", None, LIMIT).await,
        "found",
    );
    let lines = books(&out);
    assert_eq!(lines.len(), 2, "{out}");
    assert!(
        lines[0].starts_with("handle=") && lines[0].contains("« Le Bleu des abysses »"),
        "{out}"
    );
    assert!(
        lines[0].contains("library: Fiction")
            && lines[0].contains("EPUB")
            && lines[0].contains("2,1 Mo")
    );
    assert!(
        lines[0].contains("kindle: yes") && lines[1].contains("kindle: no"),
        "{out}"
    );
    assert!(!out.contains("\u{7}"), "control character leaked");
    for id in ["=10", "=20", " 10 ", " 20 ", "seriesId", "chapter"] {
        assert!(!out.contains(id), "an id leaked ({id}): {out}");
    }
    let handle = &lines[0][7..13];
    assert_eq!(
        h.resolve("alice", handle, Instant::now())
            .unwrap()
            .chapter_id,
        10
    );
}

#[tokio::test]
async fn a_person_without_a_kindle_reads_no_kindle_field() {
    let s = library().await;
    let (k, m, h) = (
        Kavita::new(&s.uri(), Duration::from_secs(5)),
        Metrics::new(),
        Handles::default(),
    );
    let owner = who(
        "alice",
        Language::parse("fr").unwrap(),
        &["Fiction", "Comics"],
    );
    let with = told(
        "search_library",
        search_library(&k, &m, &h, &owner, "abysses", None, LIMIT).await,
        "found",
    );
    let without = told(
        "search_library",
        search_library(&k, &m, &h, &without_kindle(owner), "abysses", None, LIMIT).await,
        "found",
    );
    assert!(!without.to_lowercase().contains("kindle"), "{without}");
    // The line is the owner's line minus its last field: handles differ, the rest must not.
    let strip =
        |out: &str| -> Vec<String> { books(out).iter().map(|l| l[13..].to_string()).collect() };
    let expected: Vec<String> = strip(&with)
        .iter()
        .map(|l| l.rsplit_once(" | kindle: ").unwrap().0.to_string())
        .collect();
    assert_eq!(strip(&without), expected);
}

#[tokio::test]
async fn a_result_outside_the_configured_libraries_is_dropped_and_counted() {
    let s = library().await;
    let (k, m, h) = (
        Kavita::new(&s.uri(), Duration::from_secs(5)),
        Metrics::new(),
        Handles::default(),
    );
    let me = who("alice", Language::parse("fr").unwrap(), &["Fiction"]);
    let out = told(
        "search_library",
        search_library(&k, &m, &h, &me, "abysses", None, LIMIT).await,
        "found",
    );
    assert!(!out.contains("Atlas") && !out.contains("Comics"), "{out}");
    assert_eq!(
        counter(&m, "kavita_mcp_search_skipped_total", "library_not_granted"),
        "1"
    );
    // The dropped series' chapters were never even fetched.
    let asked: Vec<_> = s
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.url.to_string())
        .collect();
    assert!(!asked.iter().any(|u| u.contains("seriesId=8")), "{asked:?}");
}

#[tokio::test]
async fn no_hit_says_so_in_the_persons_language() {
    let s = library().await;
    let (k, m, h) = (
        Kavita::new(&s.uri(), Duration::from_secs(5)),
        Metrics::new(),
        Handles::default(),
    );
    // Every hit outside the grant: the person still gets a sentence, not an empty answer.
    let me = who("bob", Language::parse("en").unwrap(), &["Classics"]);
    let out = told(
        "search_library",
        search_library(&k, &m, &h, &me, "abysses", None, LIMIT).await,
        "not_found",
    );
    assert!(
        out.starts_with("I found nothing for \"abysses\" in your libraries."),
        "{out}"
    );
    assert!(out.contains("offer to request it"), "{out}");
}

#[tokio::test]
async fn a_multi_file_chapter_is_sendable_only_when_every_file_matches() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/Series/all-v2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": 9, "name": "Split", "libraryName": "Classics"}])))
        .mount(&s)
        .await;
    Mock::given(method("GET")).and(path("/api/Search/chapters-by-series"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": 30, "titleName": "Two PDFs", "files": [{"format": 4, "bytes": 1_048_576}, {"format": 4, "bytes": 1_048_576}]},
            {"id": 31, "titleName": "Mixed", "files": [{"format": 3, "bytes": 1}, {"format": 1, "bytes": 1}]}
        ]))).mount(&s).await;
    let (k, m, h) = (
        Kavita::new(&s.uri(), Duration::from_secs(5)),
        Metrics::new(),
        Handles::default(),
    );
    let out = told(
        "search_library",
        search_library(
            &k,
            &m,
            &h,
            &who("bob", Language::parse("en").unwrap(), &["Classics"]),
            "split",
            None,
            LIMIT,
        )
        .await,
        "found",
    );
    let lines = books(&out);
    assert!(
        lines[0].contains("PDF") && lines[0].contains("2 MB") && lines[0].contains("kindle: yes"),
        "{out}"
    );
    assert!(
        lines[1].contains("unknown") && lines[1].contains("kindle: no"),
        "{out}"
    );
}

#[tokio::test]
async fn a_kavita_fault_during_search_is_counted_and_worded() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/Series/all-v2"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&s)
        .await;
    let (k, m, h) = (
        Kavita::new(&s.uri(), Duration::from_secs(5)),
        Metrics::new(),
        Handles::default(),
    );
    let err = refused(
        "search_library",
        search_library(
            &k,
            &m,
            &h,
            &who("bob", Language::parse("en").unwrap(), &["Classics"]),
            "x",
            None,
            LIMIT,
        )
        .await,
        "failed",
    );
    assert_eq!(err, "Kavita didn't accept my access. Tell Carol.");
    assert_eq!(
        counter(&m, "kavita_mcp_kavita_failures_total", "key_rejected"),
        "1"
    );
}

#[tokio::test]
async fn a_kavita_5xx_during_search_is_not_worded_as_a_refused_send() {
    let s = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/Series/all-v2"))
        .respond_with(ResponseTemplate::new(502))
        .mount(&s)
        .await;
    let (k, m, h) = (
        Kavita::new(&s.uri(), Duration::from_secs(5)),
        Metrics::new(),
        Handles::default(),
    );
    let err = refused(
        "search_library",
        search_library(
            &k,
            &m,
            &h,
            &who("bob", Language::parse("en").unwrap(), &["Classics"]),
            "x",
            None,
            LIMIT,
        )
        .await,
        "failed",
    );
    assert_eq!(err, "Kavita ran into a problem. Tell Carol.");
}

#[tokio::test]
async fn a_kavita_5xx_on_the_device_list_is_not_worded_as_a_refused_send() {
    let s = library().await;
    Mock::given(method("GET"))
        .and(path("/api/Device"))
        .respond_with(ResponseTemplate::new(502))
        .mount(&s)
        .await;
    let (m, h, me) = (
        Metrics::new(),
        Handles::default(),
        who("bob", Language::parse("en").unwrap(), &["Fiction"]),
    );
    let x = handle_for(
        &Kavita::new(&s.uri(), Duration::from_secs(5)),
        &m,
        &h,
        &me,
        "abysses",
    )
    .await;
    let r = send(&s, &me, x, None, Some(Answer::Accepted), &m, &h).await;
    assert_eq!(
        refused("send_to_kindle", r.out, "failed"),
        "Kavita ran into a problem. Tell Carol."
    );
    assert!(r.asked.is_empty());
}

/// A Kavita for one send: the given devices, email setup on or off, and a send-to that answers `status`.
async fn sendable(devices: serde_json::Value, email: bool, status: u16) -> MockServer {
    let s = library().await;
    Mock::given(method("GET"))
        .and(path("/api/Device"))
        .respond_with(ResponseTemplate::new(200).set_body_json(devices))
        .mount(&s)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/Settings/is-email-setup"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(email)))
        .mount(&s)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/Device/send-to"))
        .respond_with(
            ResponseTemplate::new(status).set_body_string("send-to-permission secret@kindle.com"),
        )
        .mount(&s)
        .await;
    s
}

fn one_kindle() -> serde_json::Value {
    json!([{"id": 3, "name": "Kindle d'Alice", "emailAddress": "secret@kindle.com", "platform": 2}])
}

async fn sends(s: &MockServer) -> Vec<serde_json::Value> {
    s.received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.url.path() == "/api/Device/send-to")
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect()
}

/// Searches as `me`, then returns the handle of the book whose line contains `title`.
async fn handle_for(k: &Kavita, m: &Metrics, h: &Handles, me: &Identity, title: &str) -> String {
    let out = told(
        "search_library",
        search_library(k, m, h, me, "", None, LIMIT).await,
        "found",
    );
    out.lines()
        .find(|l| l.contains(title))
        .map(|l| l[7..13].to_string())
        .unwrap()
}

struct Run {
    out: Result<Told, Told>,
    asked: Vec<String>,
}

async fn send(
    s: &MockServer,
    me: &Identity,
    handle: String,
    kindle: Option<&str>,
    answer: Option<Answer>,
    m: &Metrics,
    h: &Handles,
) -> Run {
    send_in(s, me, handle, kindle, None, answer, m, h).await
}

#[allow(clippy::too_many_arguments)]
async fn send_in(
    s: &MockServer,
    me: &Identity,
    handle: String,
    kindle: Option<&str>,
    language: Option<&str>,
    answer: Option<Answer>,
    m: &Metrics,
    h: &Handles,
) -> Run {
    let k = Kavita::new(&s.uri(), Duration::from_secs(5));
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = asked.clone();
    let args = SendArgs {
        handles: vec![handle],
        kindle: kindle.map(str::to_string),
        language: language.map(str::to_string),
        again: false,
    };
    let out = send_to_kindle(
        &Post {
            kavita: &k,
            metrics: m,
            handles: h,
            sent: &Sent::default(),
            limit: LIMIT,
        },
        me,
        args,
        answer.is_some(),
        |q: String| async move {
            log.lock().unwrap().push(q);
            answer.unwrap()
        },
        || false,
        no_hurry,
    )
    .await;
    let asked = asked.lock().unwrap().clone();
    Run { out, asked }
}

fn alice() -> Identity {
    who(
        "alice",
        Language::parse("fr").unwrap(),
        &["Fiction", "Comics"],
    )
}

#[tokio::test]
async fn the_happy_path_asks_then_sends_exactly_one_chapter() {
    let s = sendable(one_kindle(), true, 200).await;
    let (m, h, me) = (Metrics::new(), Handles::default(), alice());
    let x = handle_for(
        &Kavita::new(&s.uri(), Duration::from_secs(5)),
        &m,
        &h,
        &me,
        "abysses",
    )
    .await;
    let r = send(&s, &me, x, None, Some(Answer::Accepted), &m, &h).await;
    assert_eq!(
        told("send_to_kindle", r.out, "sent"),
        "J'ai envoyé « Le Bleu des abysses ». Il arrive sur ta Kindle d'ici quelques minutes."
    );
    assert_eq!(
        r.asked,
        vec!["J'envoie « Le Bleu des abysses » (EPUB, 2,1 Mo) sur ta Kindle « Kindle d'Alice » ?"]
    );
    assert_eq!(
        sends(&s).await,
        vec![json!({"deviceId": 3, "chapterIds": [10]})]
    );
    assert_eq!(sent(&m), "1", "a send Kavita accepted is counted once");
}

fn sent(m: &Metrics) -> String {
    counter(m, "kavita_mcp_sent_total", "kindle")
}

// ---- the language the person wrote in ----

fn language_skipped(m: &Metrics) -> String {
    counter(
        m,
        "kavita_mcp_language_skipped_total",
        "unsupported_language",
    )
}

/// Searches as the French-profile person, then sends in `language`, answering `answer`.
async fn send_written_in(language: Option<&str>, answer: Answer) -> (Run, Metrics) {
    let s = sendable(one_kindle(), true, 200).await;
    let (m, h, me) = (Metrics::new(), Handles::default(), alice());
    let x = handle_for(
        &Kavita::new(&s.uri(), Duration::from_secs(5)),
        &m,
        &h,
        &me,
        "abysses",
    )
    .await;
    let r = send_in(&s, &me, x, None, language, Some(answer), &m, &h).await;
    (r, m)
}

// Someone on a French profile who writes in English is asked, and answered, in English.
#[tokio::test]
async fn an_english_writer_on_a_french_profile_is_asked_and_answered_in_english() {
    for code in ["en", " EN ", "en-US", "EN_gb"] {
        let (r, m) = send_written_in(Some(code), Answer::Accepted).await;
        assert_eq!(r.asked, vec!["Shall I send \"Le Bleu des abysses\" (EPUB, 2.1 MB) to your Kindle \"Kindle d'Alice\"?"], "{code:?}");
        assert_eq!(
            told("send_to_kindle", r.out, "sent"),
            "I sent \"Le Bleu des abysses\". It will be on your Kindle in a few minutes."
        );
        assert_eq!(language_skipped(&m), "0");
    }
    let (r, _) = send_written_in(Some("en"), Answer::Declined).await;
    assert_eq!(
        told("send_to_kindle", r.out, "declined"),
        "OK, not sent. Tell me if you change your mind."
    );
}

#[tokio::test]
async fn without_a_language_the_profile_s_is_used_and_not_counted() {
    // Blank is absent, and "fr_FR" is the profile's own language named with a region.
    for code in [None, Some(""), Some("  "), Some("fr_FR")] {
        let (r, m) = send_written_in(code, Answer::Declined).await;
        assert!(
            r.asked[0].starts_with("J'envoie « Le Bleu des abysses »"),
            "{code:?} {:?}",
            r.asked
        );
        assert_eq!(
            told("send_to_kindle", r.out, "declined"),
            "D'accord, je n'envoie rien. Dis-moi si tu changes d'avis."
        );
        assert_eq!(language_skipped(&m), "0", "{code:?}");
    }
}

#[tokio::test]
async fn a_language_without_a_locale_falls_back_to_the_profile_s_and_is_counted() {
    for code in ["de", "de-CH", "english", "-en"] {
        let (r, m) = send_written_in(Some(code), Answer::Declined).await;
        assert!(
            r.asked[0].starts_with("J'envoie « Le Bleu des abysses »"),
            "{code:?}"
        );
        assert_eq!(
            told("send_to_kindle", r.out, "declined"),
            "D'accord, je n'envoie rien. Dis-moi si tu changes d'avis."
        );
        assert_eq!(language_skipped(&m), "1", "{code:?}");
    }
}

#[tokio::test]
async fn search_words_what_the_person_reads_in_the_language_they_wrote_in() {
    let s = library().await;
    let (k, m, h) = (
        Kavita::new(&s.uri(), Duration::from_secs(5)),
        Metrics::new(),
        Handles::default(),
    );
    let me = alice();
    let out = told(
        "search_library",
        search_library(&k, &m, &h, &me, "abysses", Some("en"), LIMIT).await,
        "found",
    );
    assert!(books(&out)[0].contains("2.1 MB"), "{out}");
    // Nothing in the grant: the sentence the person reads follows the language too.
    let outside = who("alice", Language::parse("fr").unwrap(), &["Classics"]);
    let none = told(
        "search_library",
        search_library(&k, &m, &h, &outside, "abysses", Some("en"), LIMIT).await,
        "not_found",
    );
    assert!(
        none.starts_with("I found nothing for \"abysses\" in your libraries."),
        "{none}"
    );
    assert_eq!(language_skipped(&m), "0");
    let fallback = told(
        "search_library",
        search_library(&k, &m, &h, &outside, "abysses", Some("de"), LIMIT).await,
        "not_found",
    );
    assert!(fallback.starts_with("Je n"), "{fallback}");
    assert_eq!(language_skipped(&m), "1");
}

#[test]
fn language_and_again_are_optional_in_the_arguments() {
    let args: SendArgs = serde_json::from_value(json!({"handles": ["abc123"]})).unwrap();
    assert_eq!(args.language, None);
    assert!(!args.again, "a repeat must be marked, never assumed");
    let args: SendArgs =
        serde_json::from_value(json!({"handles": ["abc123"], "language": "en"})).unwrap();
    assert_eq!(args.language.as_deref(), Some("en"));
}

#[tokio::test]
async fn an_accept_after_the_call_was_cancelled_sends_nothing() {
    let s = sendable(one_kindle(), true, 200).await;
    let (m, h, me) = (Metrics::new(), Handles::default(), alice());
    let k = Kavita::new(&s.uri(), Duration::from_secs(5));
    let x = handle_for(&k, &m, &h, &me, "abysses").await;
    let out = send_to_kindle(
        &Post {
            kavita: &k,
            metrics: &m,
            handles: &h,
            sent: &Sent::default(),
            limit: LIMIT,
        },
        &me,
        SendArgs {
            handles: vec![x],
            kindle: None,
            language: None,
            again: false,
        },
        true,
        |_| async { Answer::Accepted },
        || true,
        no_hurry,
    )
    .await;
    assert_eq!(
        told("send_to_kindle", out, "unanswered"),
        "Je n'ai pas eu de réponse, donc je n'ai rien envoyé. Redemande-moi quand tu veux."
    );
    assert!(sends(&s).await.is_empty());
}

#[tokio::test]
async fn another_persons_handle_or_a_chapter_id_is_refused_without_a_send() {
    let s = sendable(one_kindle(), true, 200).await;
    let (m, h) = (Metrics::new(), Handles::default());
    let x = handle_for(
        &Kavita::new(&s.uri(), Duration::from_secs(5)),
        &m,
        &h,
        &alice(),
        "abysses",
    )
    .await;
    let bob = who("bob", Language::parse("en").unwrap(), &["Fiction"]);
    for guess in [x, "10".to_string()] {
        let r = send(
            &s,
            &bob,
            guess.clone(),
            None,
            Some(Answer::Accepted),
            &m,
            &h,
        )
        .await;
        let said = told("send_to_kindle", r.out, "unknown_handle");
        assert!(
            said.starts_with(
                "I've lost track of a book you asked for. I need to look it up again.\n"
            ) && said.contains(&format!("theirs: {guess}. Call search_library")),
            "{said}"
        );
        assert!(r.asked.is_empty());
    }
    assert!(sends(&s).await.is_empty());
    assert_eq!(
        counter(&m, "kavita_mcp_send_skipped_total", "unknown_handle"),
        "2"
    );
}

#[tokio::test]
async fn no_kindle_is_answered_without_asking() {
    for devices in [
        json!([]),
        json!([{"id": 4, "name": "Kobo", "emailAddress": "k@x", "platform": 3}]),
    ] {
        let s = sendable(devices, true, 200).await;
        let (m, h, me) = (
            Metrics::new(),
            Handles::default(),
            who("bob", Language::parse("en").unwrap(), &["Fiction"]),
        );
        let x = handle_for(
            &Kavita::new(&s.uri(), Duration::from_secs(5)),
            &m,
            &h,
            &me,
            "abysses",
        )
        .await;
        let r = send(&s, &me, x, None, Some(Answer::Accepted), &m, &h).await;
        assert_eq!(
            told("send_to_kindle", r.out, "no_kindle"),
            "You don't have a Kindle set up in Kavita. Carol can add one."
        );
        assert!(r.asked.is_empty() && sends(&s).await.is_empty());
        assert_eq!(
            counter(&m, "kavita_mcp_send_skipped_total", "no_kindle"),
            "1"
        );
    }
}

#[tokio::test]
async fn a_person_without_a_kindle_is_refused_before_any_kavita_call() {
    let s = sendable(one_kindle(), true, 200).await;
    let (m, h) = (Metrics::new(), Handles::default());
    let owner = who("bob", Language::parse("en").unwrap(), &["Fiction"]);
    // A real handle, minted while Bob still had a Kindle, so only the flag can refuse it.
    let x = handle_for(
        &Kavita::new(&s.uri(), Duration::from_secs(5)),
        &m,
        &h,
        &owner,
        "abysses",
    )
    .await;
    s.reset().await;
    let r = send(
        &s,
        &without_kindle(owner),
        x,
        None,
        Some(Answer::Accepted),
        &m,
        &h,
    )
    .await;
    assert_eq!(
        told("send_to_kindle", r.out, "no_kindle"),
        "You don't have a Kindle set up in Kavita. Carol can add one."
    );
    assert!(r.asked.is_empty());
    let asked: Vec<_> = s
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.url.path().to_string())
        .collect();
    assert!(asked.is_empty(), "Kavita was called: {asked:?}");
    assert_eq!(
        counter(&m, "kavita_mcp_send_skipped_total", "no_kindle"),
        "1"
    );
}

#[tokio::test]
async fn several_kindles_need_a_name_matched_case_insensitively() {
    let two = json!([{"id": 3, "name": "Kindle d'Alice", "emailAddress": "a@kindle.com", "platform": 2},
                     {"id": 5, "name": "Paperwhite", "emailAddress": "b@kindle.com", "platform": 2}]);
    let s = sendable(two, true, 200).await;
    let (m, h, me) = (Metrics::new(), Handles::default(), alice());
    let k = Kavita::new(&s.uri(), Duration::from_secs(5));
    let x = handle_for(&k, &m, &h, &me, "abysses").await;
    for kindle in [None, Some("Kobo")] {
        let r = send(&s, &me, x.clone(), kindle, Some(Answer::Accepted), &m, &h).await;
        let out = told("send_to_kindle", r.out, "which_kindle");
        assert!(
            out.contains("Paperwhite") && out.contains("Kindle d'Alice"),
            "{out}"
        );
        assert!(!out.contains("@"), "an email leaked: {out}");
        assert!(
            out.starts_with("Tu as plusieurs Kindle : « Kindle d'Alice » et « Paperwhite ». Laquelle veux-tu utiliser ?\n"),
            "what the model must do is no part of the person's sentence: {out}"
        );
        assert!(r.asked.is_empty());
    }
    assert!(sends(&s).await.is_empty());
    let r = send(
        &s,
        &me,
        x,
        Some("paperwhite"),
        Some(Answer::Accepted),
        &m,
        &h,
    )
    .await;
    told("send_to_kindle", r.out, "sent");
    assert_eq!(
        sends(&s).await,
        vec![json!({"deviceId": 5, "chapterIds": [10]})]
    );
}

#[tokio::test]
async fn a_cbz_is_refused_before_asking() {
    let s = sendable(one_kindle(), true, 200).await;
    let (m, h, me) = (Metrics::new(), Handles::default(), alice());
    let x = handle_for(
        &Kavita::new(&s.uri(), Duration::from_secs(5)),
        &m,
        &h,
        &me,
        "Atlas",
    )
    .await;
    let r = send(&s, &me, x, None, Some(Answer::Accepted), &m, &h).await;
    assert_eq!(
        told("send_to_kindle", r.out, "format"),
        "Je ne peux pas envoyer « Atlas des abysses » : c'est un fichier CBZ, et une Kindle ne prend que l'EPUB ou le PDF."
    );
    assert!(r.asked.is_empty() && sends(&s).await.is_empty());
    assert_eq!(counter(&m, "kavita_mcp_send_skipped_total", "format"), "1");
}

#[tokio::test]
async fn a_file_at_exactly_the_limit_is_refused() {
    let s = sendable(one_kindle(), true, 200).await;
    let (m, h, me) = (Metrics::new(), Handles::default(), alice());
    let k = Kavita::new(&s.uri(), Duration::from_secs(5));
    let x = handle_for(&k, &m, &h, &me, "abysses").await; // 2_202_009 bytes
    let out = send_to_kindle(
        &Post {
            kavita: &k,
            metrics: &m,
            handles: &h,
            sent: &Sent::default(),
            limit: 2_202_009,
        },
        &me,
        SendArgs {
            handles: vec![x],
            kindle: None,
            language: None,
            again: false,
        },
        true,
        |_| async { Answer::Accepted },
        || false,
        no_hurry,
    )
    .await;
    assert!(told("send_to_kindle", out, "too_large")
        .starts_with("Je ne peux pas envoyer « Le Bleu des abysses » : il fait 2,1 Mo"));
    assert!(sends(&s).await.is_empty());
    assert_eq!(
        counter(&m, "kavita_mcp_send_skipped_total", "too_large"),
        "1"
    );
}

#[tokio::test]
async fn email_off_is_refused_and_counted_as_a_fault() {
    let s = sendable(one_kindle(), false, 200).await;
    let (m, h, me) = (
        Metrics::new(),
        Handles::default(),
        who("bob", Language::parse("en").unwrap(), &["Fiction"]),
    );
    let x = handle_for(
        &Kavita::new(&s.uri(), Duration::from_secs(5)),
        &m,
        &h,
        &me,
        "abysses",
    )
    .await;
    let r = send(&s, &me, x, None, Some(Answer::Accepted), &m, &h).await;
    assert_eq!(
        refused("send_to_kindle", r.out, "failed"),
        "Sending to a Kindle is switched off in Kavita right now. Tell Carol."
    );
    assert!(r.asked.is_empty() && sends(&s).await.is_empty());
    assert_eq!(
        counter(&m, "kavita_mcp_kavita_failures_total", "email_off"),
        "1"
    );
}

#[tokio::test]
async fn kavitas_send_errors_map_to_kinds_and_never_echo_the_body() {
    for (status, kind) in [
        (400, "kavita_refused"),
        (401, "key_rejected"),
        (502, "http_5xx"),
    ] {
        let s = sendable(one_kindle(), true, status).await;
        let (m, h, me) = (
            Metrics::new(),
            Handles::default(),
            who("bob", Language::parse("en").unwrap(), &["Fiction"]),
        );
        let x = handle_for(
            &Kavita::new(&s.uri(), Duration::from_secs(5)),
            &m,
            &h,
            &me,
            "abysses",
        )
        .await;
        let r = send(&s, &me, x, None, Some(Answer::Accepted), &m, &h).await;
        let err = refused(
            "send_to_kindle",
            r.out,
            if status == 502 {
                "maybe_sent"
            } else {
                "failed"
            },
        );
        assert!(
            !err.contains("send-to-permission") && !err.contains("@"),
            "{err}"
        );
        let said = match status {
            400 => "I couldn't send \"Le Bleu des abysses\". Kavita refused the request. Tell Carol.",
            401 => "I couldn't send \"Le Bleu des abysses\". Kavita didn't accept my access. Tell Carol.",
            _ => "Something went wrong while sending \"Le Bleu des abysses\", so I can't tell whether it left.",
        };
        assert!(err.starts_with(said), "status {status}: {err}");
        assert_eq!(
            counter(&m, "kavita_mcp_kavita_failures_total", kind),
            "1",
            "status {status}"
        );
        assert_eq!(sent(&m), "0", "status {status}: Kavita did not accept it");
    }
}

#[tokio::test]
async fn without_elicitation_nothing_is_resolved_or_sent() {
    let s = sendable(one_kindle(), true, 200).await;
    let (m, h, me) = (
        Metrics::new(),
        Handles::default(),
        who("bob", Language::parse("en").unwrap(), &["Fiction"]),
    );
    let x = handle_for(
        &Kavita::new(&s.uri(), Duration::from_secs(5)),
        &m,
        &h,
        &me,
        "abysses",
    )
    .await;
    let r = send(&s, &me, x, None, None, &m, &h).await;
    assert_eq!(
        told("send_to_kindle", r.out, "cannot_ask"),
        "I can't ask you to confirm in this app, so I haven't sent anything."
    );
    assert_eq!(
        counter(
            &m,
            "kavita_mcp_request_failures_total",
            "elicitation_unsupported"
        ),
        "1"
    );
    let devices = s
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.url.path() == "/api/Device")
        .count();
    assert_eq!(devices, 0, "step 1 must stop before any Kavita call");
}

// ---- a repeat of a recent send ----

/// Alice's only sendable book, on her only Kindle.
const PARCEL: Parcel = Parcel {
    device: 3,
    chapter: 10,
};

/// Alice, a Kavita, and what was sent before: every call below is one more request for `PARCEL`.
struct Repeat {
    s: MockServer,
    k: Kavita,
    m: Metrics,
    h: Handles,
    sent: Sent,
    handle: String,
}

impl Repeat {
    async fn new(status: u16) -> Self {
        let s = sendable(one_kindle(), true, status).await;
        let k = Kavita::new(&s.uri(), Duration::from_secs(5));
        let (m, h) = (Metrics::new(), Handles::default());
        let handle = handle_for(&k, &m, &h, &alice(), "abysses").await;
        Self {
            s,
            k,
            m,
            h,
            sent: Sent::default(),
            handle,
        }
    }

    /// The same, with `PARCEL` sent `ago`.
    async fn sent_before(ago: Duration) -> Self {
        let r = Self::new(200).await;
        let then = SystemTime::now() - ago;
        assert!(r.sent.claim(PARCEL, None, then).is_ok());
        r
    }

    /// Asks for the book, accepting once `answer` is ready.
    async fn call(&self, again: bool, answer: impl std::future::Future<Output = ()>) -> Run {
        let asked = std::sync::Mutex::new(Vec::new());
        let args = SendArgs {
            handles: vec![self.handle.clone()],
            kindle: None,
            language: Some("en".into()),
            again,
        };
        let out = send_to_kindle(
            &Post {
                kavita: &self.k,
                metrics: &self.m,
                handles: &self.h,
                sent: &self.sent,
                limit: LIMIT,
            },
            &alice(),
            args,
            true,
            |q: String| {
                asked.lock().unwrap().push(q);
                async {
                    answer.await;
                    Answer::Accepted
                }
            },
            || false,
            no_hurry,
        )
        .await;
        Run {
            out,
            asked: asked.into_inner().unwrap(),
        }
    }

    async fn ask_for_it(&self, again: bool) -> Run {
        self.call(again, async {}).await
    }

    fn refused(&self) -> String {
        counter(&self.m, "kavita_mcp_send_skipped_total", "already_sent")
    }
}

const MINUTE: Duration = Duration::from_secs(60);

#[tokio::test]
async fn a_book_just_sent_is_not_sent_again_even_when_asked_for() {
    let r = Repeat::new(200).await;
    told("send_to_kindle", r.ask_for_it(false).await.out, "sent");
    for again in [false, true] {
        let repeat = r.ask_for_it(again).await;
        let said = told("send_to_kindle", repeat.out, "already_sent");
        assert!(
            said.starts_with(
                "I already asked Kavita to send \"Le Bleu des abysses\" to your Kindle \"Kindle d'Alice\" 1 min ago, so I'm not sending it again.\n"
            ),
            "{said}"
        );
        assert!(said.contains("not before 5 min from now"), "{said}");
        assert!(repeat.asked.is_empty(), "asked about a book it won't send");
    }
    assert_eq!(sends(&r.s).await.len(), 1);
    assert_eq!((sent(&r.m), r.refused()), ("1".into(), "2".into()));
}

// The reported bug: "try again", some minutes later, made the model send every book a second time.
#[tokio::test]
async fn thirteen_minutes_later_a_repeat_is_refused_unless_it_is_marked() {
    let r = Repeat::sent_before(13 * MINUTE).await;
    let said = told(
        "send_to_kindle",
        r.ask_for_it(false).await.out,
        "already_sent",
    );
    assert!(said.contains("13 min ago"), "{said}");
    assert!(
        said.contains("for another copy, call send_to_kindle with again: true and the handles of those books alone"),
        "{said}"
    );
    assert!(sends(&r.s).await.is_empty());

    let marked = r.ask_for_it(true).await;
    assert_eq!(
        marked.asked,
        vec!["I already asked Kavita to send this book 13 min ago. This would be another copy. Shall I send \"Le Bleu des abysses\" (EPUB, 2.1 MB) to your Kindle \"Kindle d'Alice\"?"]
    );
    assert_eq!(
        told("send_to_kindle", marked.out, "sent"),
        "I sent \"Le Bleu des abysses\". It will be on your Kindle in a few minutes."
    );
    assert_eq!(sends(&r.s).await.len(), 1);
}

/// A client that gives up on a call and makes it again leaves two forms open; both get accepted.
#[tokio::test]
async fn two_calls_confirmed_together_send_one_copy() {
    let r = Repeat::new(200).await;
    let both_asked = tokio::sync::Barrier::new(2);
    let wait = || async {
        both_asked.wait().await;
    };
    let (a, b) = tokio::join!(r.call(false, wait()), r.call(false, wait()));
    assert_eq!((a.asked.len(), b.asked.len()), (1, 1));
    let mut said = [a, b].map(|r| r.out.unwrap().text);
    said.sort();
    assert!(
        said[0].starts_with("I already asked Kavita to send") && said[0].contains("1 min ago"),
        "{said:?}"
    );
    assert_eq!(
        said[1],
        "I sent \"Le Bleu des abysses\". It will be on your Kindle in a few minutes."
    );
    assert_eq!(sends(&r.s).await.len(), 1);
    assert_eq!((sent(&r.m), r.refused()), ("1".into(), "1".into()));
}

#[tokio::test]
async fn a_send_kavita_refused_can_be_tried_again_at_once() {
    let r = Repeat::new(400).await;
    for _ in 0..2 {
        let said = refused("send_to_kindle", r.ask_for_it(false).await.out, "failed");
        assert_eq!(
            said,
            "I couldn't send \"Le Bleu des abysses\". Kavita refused the request. Tell Carol."
        );
    }
    assert_eq!(sends(&r.s).await.len(), 2);
}

/// A timeout reaches the same code as the 408 (see `no_answer_in_time_is_told_from_no_connection`).
#[tokio::test]
async fn a_send_that_may_have_gone_out_counts_as_sent() {
    for status in [408, 500, 502, 504] {
        let r = Repeat::new(status).await;
        let said = refused(
            "send_to_kindle",
            r.ask_for_it(false).await.out,
            "maybe_sent",
        );
        assert!(
            said.starts_with("Something went wrong while sending \"Le Bleu des abysses\", so I can't tell whether it left. Check your Kindle in a few minutes.\n"),
            "{status}: {said}"
        );
        assert!(r.ask_for_it(false).await.asked.is_empty(), "{status}");
        assert_eq!(sends(&r.s).await.len(), 1, "{status}");
        assert_eq!((sent(&r.m), r.refused()), ("0".into(), "1".into()));
    }
}

#[tokio::test]
async fn a_sent_file_that_stops_being_writable_is_counted_and_the_book_still_goes() {
    let dir = std::env::temp_dir().join(format!("kavita-mcp-gone-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut r = Repeat::new(200).await;
    r.sent = Sent::open(dir.join("sent.json"), Windows::default(), &r.m).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    told("send_to_kindle", r.ask_for_it(false).await.out, "sent");
    assert_eq!(
        counter(&r.m, "kavita_mcp_state_failures_total", "sent_file"),
        "1"
    );
    assert!(r.ask_for_it(false).await.asked.is_empty(), "memory holds");
}
