//! What search_library lists against what Kavita holds: one test per way a book went missing (HER-123).
//! Kavita is a wiremock server; nothing here can send a book.

use std::time::{Duration, Instant};

use kavita_mcp::call::Told;
use kavita_mcp::config::{Identity, Language};
use kavita_mcp::handles::Handles;
use kavita_mcp::kavita::Kavita;
use kavita_mcp::library::{Shelves, KEPT};
use kavita_mcp::metrics::Metrics;
use kavita_mcp::tools::{search_library, SearchArgs};
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const CHAPTERS: &str = "/api/Search/chapters-by-series";

fn person(name: &str) -> Identity {
    Identity {
        profile: name.into(),
        token_sha256: [0; 32],
        language: Language::parse("en").unwrap(),
        libraries: vec!["Books".into(), "Livres".into()],
        kavita_key: format!("key-{name}"),
        admin: Some("Carol".into()),
        kindle: false,
    }
}

fn series(id: u32, name: &str, library: &str) -> Value {
    json!({"id": id, "name": name, "libraryName": library, "pages": 1})
}

fn chapter(id: u32, title: &str, language: &str, writers: &[&str]) -> Value {
    let writers: Vec<Value> = writers.iter().map(|w| json!({"name": w})).collect();
    json!({"id": id, "titleName": title, "language": language, "writers": writers,
           "files": [{"format": 3, "bytes": 1_048_576}]})
}

async fn list(s: &MockServer, all: &[Value]) {
    Mock::given(method("POST"))
        .and(path("/api/Series/all-v2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(all))
        .mount(s)
        .await;
}

async fn chapters(s: &MockServer, series: u32, answer: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(CHAPTERS))
        .and(query_param("seriesId", series.to_string()))
        .respond_with(answer)
        .mount(s)
        .await;
}

fn ok(chapters: &[Value]) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(chapters)
}

/// One person's chat with one server, its library read at most once.
struct Chat {
    kavita: Kavita,
    metrics: Metrics,
    handles: Handles,
    shelves: Shelves,
}

impl Chat {
    fn with(s: &MockServer) -> Self {
        Self {
            kavita: Kavita::new(&s.uri(), Duration::from_secs(5)),
            metrics: Metrics::new(),
            handles: Handles::default(),
            shelves: Shelves::default(),
        }
    }

    async fn ask(&self, query: Option<&str>, page: Option<usize>) -> Result<Told, Told> {
        self.ask_as("alice", query, page).await
    }

    async fn ask_as(
        &self,
        name: &str,
        query: Option<&str>,
        page: Option<usize>,
    ) -> Result<Told, Told> {
        let args = SearchArgs {
            query: query.map(Into::into),
            page,
            language: None,
        };
        let me = person(name);
        search_library(
            &self.kavita,
            &self.metrics,
            &self.handles,
            &self.shelves,
            &me,
            args,
            u64::MAX,
        )
        .await
    }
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

fn titles(out: &str) -> Vec<&str> {
    out.lines()
        .filter(|l| l.starts_with("handle="))
        .map(|l| l.split(['«', '»']).nth(1).unwrap().trim())
        .collect()
}

async fn reads(s: &MockServer) -> usize {
    let all = s.received_requests().await.unwrap();
    all.iter().filter(|r| r.url.path() == CHAPTERS).count()
}

/// Kavita as it files one author: four spellings, two libraries, a series named unlike its book.
async fn liu_cixin() -> MockServer {
    let s = MockServer::start().await;
    list(
        &s,
        &[
            series(1, "Ball Lightning", "Books"),
            series(2, "Hold Up The Sky", "Books"),
            series(3, "L’équateur d’Einstein", "Livres"),
            series(4, "Remembrance of Earth's Past", "Books"),
            series(5, "Supernova Era", "Books"),
            series(6, "Speaking Bones", "Books"),
        ],
    )
    .await;
    let books = [
        (1, "Ball Lightning", "en", &["Liu Cixin"][..]),
        (2, "Hold Up The Sky", "en", &["Cixin", "Liu"]),
        (3, "L’équateur d’Einstein", "fr-FR", &["Liu Cixin"]),
        (4, "The Three-Body Problem", "en-US", &["Cixin Liu"]),
        (5, "Supernova Era", "", &["Cixin Liu and Joel Martinsen"]),
        (6, "Speaking Bones", "en", &["Ken Liu"]),
    ];
    for (id, title, language, writers) in books {
        chapters(&s, id, ok(&[chapter(id * 10, title, language, writers)])).await;
    }
    s
}

#[tokio::test]
async fn an_author_lists_every_book_in_every_library_spelling_and_language() {
    let s = liu_cixin().await;
    let out = told(
        "search_library",
        Chat::with(&s).ask(Some("Liu Cixin"), None).await,
        "found",
    );
    assert_eq!(
        titles(&out),
        [
            "Ball Lightning",
            "Hold Up The Sky",
            "L’équateur d’Einstein",
            "The Three-Body Problem",
            "Supernova Era"
        ],
        "{out}"
    );
    assert!(
        out.starts_with("5 books found by language (en: 3, fr: 1, unknown: 1). Page 1 of 1.\n"),
        "{out}"
    );
    let french = out.lines().find(|l| l.contains("Einstein")).unwrap();
    assert!(
        french.contains("| author: Liu Cixin | language: fr | library: Livres |"),
        "{french}"
    );
    let unnamed = out.lines().find(|l| l.contains("Supernova")).unwrap();
    assert!(unnamed.contains("| language: unknown |"), "{unnamed}");
}

#[tokio::test]
async fn a_book_titled_unlike_its_series_is_found_by_its_title() {
    let s = liu_cixin().await;
    let out = told(
        "search_library",
        Chat::with(&s).ask(Some("three body problem"), None).await,
        "found",
    );
    assert_eq!(titles(&out), ["The Three-Body Problem"], "{out}");
}

/// 120 one-book series, all by one author, French one time in three.
async fn long_shelf() -> MockServer {
    let s = MockServer::start().await;
    let all: Vec<Value> = (1..=120)
        .map(|i| series(i, &format!("Tome {i}"), "Livres"))
        .collect();
    list(&s, &all).await;
    Mock::given(method("GET"))
        .and(path(CHAPTERS))
        .respond_with(|r: &wiremock::Request| {
            let id: u32 = r.url.query_pairs().next().unwrap().1.parse().unwrap();
            let language = if id.is_multiple_of(3) { "fr" } else { "en" };
            ok(&[chapter(id, &format!("Tome {id}"), language, &["A. Uteur"])])
        })
        .mount(&s)
        .await;
    s
}

#[tokio::test]
async fn the_pages_together_hold_every_book_once_and_each_says_what_is_left() {
    let s = long_shelf().await;
    let chat = Chat::with(&s);
    // The whole library, then an author with as many books: neither is cut short in silence.
    for query in [None, Some("uteur")] {
        let first = told("search_library", chat.ask(query, None).await, "found_more");
        let (mut seen, mut handles) = (Vec::new(), Vec::new());
        assert!(
            first.starts_with(
                "120 books found by language (en: 80, fr: 40). Page 1 of 3. Call again with page: 2"
            ),
            "{first}"
        );
        for page in 1..=3 {
            let out = told(
                "search_library",
                chat.ask(query, Some(page)).await,
                if page < 3 { "found_more" } else { "found" },
            );
            assert_eq!(out.contains("Call again"), page < 3, "{out}");
            seen.extend(titles(&out).into_iter().map(String::from));
            handles.extend(books_handles(&out));
        }
        let want: Vec<String> = (1..=120).map(|i| format!("Tome {i}")).collect();
        assert_eq!(seen, want);
        // A book on the first page can still be sent once the last page is read.
        let now = Instant::now();
        assert!(handles
            .iter()
            .all(|h| chat.handles.resolve("alice", h, now).is_some()));
    }
    assert_eq!(reads(&s).await, 120, "each series is read once");
}

fn books_handles(out: &str) -> Vec<String> {
    out.lines()
        .filter_map(|l| l.strip_prefix("handle="))
        .map(|l| l[..6].to_string())
        .collect()
}

#[tokio::test]
async fn a_page_past_the_end_is_the_last_one() {
    let s = long_shelf().await;
    let chat = Chat::with(&s);
    for (page, says, outcome) in [
        (9, "Page 3 of 3.", "found"),
        (0, "Page 1 of 3.", "found_more"),
    ] {
        let out = told("search_library", chat.ask(None, Some(page)).await, outcome);
        assert!(out.lines().next().unwrap().contains(says), "{out}");
    }
}

#[tokio::test]
async fn a_new_book_a_changed_series_and_a_lost_library_show_on_the_next_search() {
    let s = MockServer::start().await;
    let chat = Chat::with(&s);
    let before = Mock::given(method("POST"))
        .and(path("/api/Series/all-v2"))
        .respond_with(ok(&[
            series(1, "Dune", "Books"),
            series(2, "Emma", "Books"),
            series(3, "Zadig", "Livres"),
        ]))
        .mount_as_scoped(&s)
        .await;
    for (id, title) in [(1, "Dune"), (2, "Emma"), (3, "Zadig"), (4, "Persuasion")] {
        chapters(&s, id, ok(&[chapter(id, title, "en", &[])])).await;
    }
    let out = told("search_library", chat.ask(None, None).await, "found");
    assert_eq!(titles(&out), ["Dune", "Emma", "Zadig"]);
    drop(before);
    // Emma's file was replaced, Zadig's library is no longer Alice's, Persuasion is new.
    let mut emma = series(2, "Emma", "Books");
    emma["pages"] = json!(2);
    list(
        &s,
        &[
            series(1, "Dune", "Books"),
            emma,
            series(4, "Persuasion", "Books"),
        ],
    )
    .await;
    let out = told("search_library", chat.ask(None, None).await, "found");
    assert_eq!(titles(&out), ["Dune", "Emma", "Persuasion"]);
    assert_eq!(
        reads(&s).await,
        5,
        "only the new and the changed series are read again"
    );
}

#[tokio::test]
async fn a_series_kept_too_long_is_read_again() {
    let s = liu_cixin().await;
    let kavita = Kavita::new(&s.uri(), Duration::from_secs(5));
    let (shelves, me) = (Shelves::default(), person("alice"));
    let all = kavita.all_series("key-alice").await.unwrap();
    let start = Instant::now();
    for (after, want) in [
        (Duration::ZERO, 6),
        (KEPT - Duration::from_secs(1), 6),
        (KEPT, 12),
    ] {
        let read = shelves.read(&kavita, &me, &all, start + after).await;
        assert!(read.is_ok());
        assert_eq!(reads(&s).await, want, "after {after:?}");
    }
}

#[tokio::test]
async fn one_unreadable_series_is_told_and_counted_and_the_rest_is_listed() {
    let s = MockServer::start().await;
    list(
        &s,
        &[series(1, "Dune", "Books"), series(2, "Emma", "Books")],
    )
    .await;
    chapters(&s, 1, ok(&[chapter(1, "Dune", "en", &[])])).await;
    chapters(&s, 2, ResponseTemplate::new(500)).await;
    let chat = Chat::with(&s);
    let out = told("search_library", chat.ask(None, None).await, "incomplete");
    assert_eq!(titles(&out), ["Dune"]);
    assert!(
        out.contains("could not read 1 of their series") && out.contains("Say so"),
        "{out}"
    );
    let none = told(
        "search_library",
        chat.ask(Some("Emma"), None).await,
        "incomplete",
    );
    assert!(none.contains("could not read 1 of their series"), "{none}");
    assert!(chat
        .metrics
        .render()
        .contains("kavita_mcp_kavita_failures_total{kind=\"http_5xx\"} 2"));
}

#[tokio::test]
async fn a_kavita_failing_on_everything_is_a_fault_and_is_not_asked_for_every_series() {
    let s = MockServer::start().await;
    let all: Vec<Value> = (1..=200).map(|i| series(i, "x", "Books")).collect();
    list(&s, &all).await;
    Mock::given(method("GET"))
        .and(path(CHAPTERS))
        .respond_with(ResponseTemplate::new(502))
        .mount(&s)
        .await;
    let err = refused(
        "search_library",
        Chat::with(&s).ask(None, None).await,
        "failed",
    );
    assert_eq!(err, "Kavita ran into a problem. Tell Carol.");
    assert!(reads(&s).await < 40, "{}", reads(&s).await);
}

#[tokio::test]
async fn a_library_that_cannot_be_read_at_all_is_a_fault_and_never_an_empty_answer() {
    let s = MockServer::start().await;
    list(&s, &[series(1, "Dune", "Books")]).await;
    chapters(&s, 1, ResponseTemplate::new(502)).await;
    let err = refused(
        "search_library",
        Chat::with(&s).ask(Some("dune"), None).await,
        "failed",
    );
    assert_eq!(err, "Kavita ran into a problem. Tell Carol.");
}

#[tokio::test]
async fn a_library_outside_the_grant_is_counted_only_when_the_query_names_its_book() {
    let s = MockServer::start().await;
    list(
        &s,
        &[
            series(1, "Dune", "Books"),
            series(2, "Trading Systems", "Trading"),
            series(3, "Zadig", "Livres"),
        ],
    )
    .await;
    chapters(&s, 1, ok(&[chapter(1, "Dune", "en", &[])])).await;
    chapters(&s, 3, ok(&[chapter(3, "Zadig", "fr", &[])])).await;
    let chat = Chat::with(&s);
    let dropped =
        |n: u32| format!("kavita_mcp_search_skipped_total{{kind=\"library_not_granted\"}} {n}\n");
    for (query, want) in [(None, &["Dune", "Zadig"][..]), (Some("dune"), &["Dune"])] {
        let out = told("search_library", chat.ask(query, None).await, "found");
        assert_eq!(titles(&out), want);
    }
    assert!(chat.metrics.render().contains(&dropped(0)));
    let out = told(
        "search_library",
        chat.ask(Some("trading systems"), None).await,
        "not_found",
    );
    assert!(titles(&out).is_empty(), "{out}");
    assert!(chat.metrics.render().contains(&dropped(1)));
}

#[tokio::test]
async fn a_configured_library_that_kavita_no_longer_lists_is_counted() {
    let s = MockServer::start().await;
    // "Livres" was renamed: Alice's French books are gone from her list, whatever she asks.
    let renamed = [series(1, "Dune", "Books"), series(2, "Zadig", "Romans")];
    list(&s, &renamed).await;
    chapters(&s, 1, ok(&[chapter(1, "Dune", "en", &[])])).await;
    let chat = Chat::with(&s);
    told(
        "search_library",
        chat.ask(Some("Voltaire"), None).await,
        "not_found",
    );
    let counted = "kavita_mcp_search_skipped_total{kind=\"library_not_granted\"} 1\n";
    assert!(chat.metrics.render().contains(counted));
}

#[tokio::test]
async fn each_person_reads_kavita_as_themselves_and_only_their_own_shelf() {
    let s = MockServer::start().await;
    list(&s, &[series(1, "Dune", "Books")]).await;
    for (key, title) in [("key-alice", "Dune, Alice's"), ("key-bob", "Dune, Bob's")] {
        Mock::given(method("GET"))
            .and(path(CHAPTERS))
            .and(header("x-api-key", key))
            .respond_with(ok(&[chapter(1, title, "en", &[])]))
            .mount(&s)
            .await;
    }
    let chat = Chat::with(&s);
    for (name, title) in [("alice", "Dune, Alice's"), ("bob", "Dune, Bob's")] {
        let out = told(
            "search_library",
            chat.ask_as(name, None, None).await,
            "found",
        );
        assert_eq!(titles(&out), [title]);
    }
}

#[tokio::test]
async fn two_searches_at_once_read_the_library_once() {
    let s = liu_cixin().await;
    let chat = Chat::with(&s);
    let (a, b) = tokio::join!(chat.ask(Some("Liu"), None), chat.ask(None, None));
    assert!(a.is_ok() && b.is_ok());
    assert_eq!(reads(&s).await, 6);
}

#[tokio::test]
async fn the_best_matches_come_first_and_the_close_ones_are_counted_apart() {
    let s = MockServer::start().await;
    let books = [
        (1, "Poetry for Beginners", "fr", "John Smith"),
        (2, "The Raven", "en", "Edgar Allan Poe"),
        (3, "Poe: A Life", "en", "Kenneth Silverman"),
    ];
    let all: Vec<Value> = books.iter().map(|b| series(b.0, b.1, "Books")).collect();
    list(&s, &all).await;
    for (id, title, language, writer) in books {
        chapters(&s, id, ok(&[chapter(id, title, language, &[writer])])).await;
    }
    let chat = Chat::with(&s);
    let out = told("search_library", chat.ask(Some("Poe"), None).await, "found");
    assert_eq!(
        titles(&out),
        ["Poe: A Life", "The Raven", "Poetry for Beginners"]
    );
    assert!(
        out.starts_with("2 books found by language (en: 2). 1 book more only close to it"),
        "{out}"
    );
    let marked: Vec<bool> = out.lines().map(|l| l.ends_with("| only close")).collect();
    assert_eq!(marked, [false, false, false, true]);
    let near = told(
        "search_library",
        chat.ask(Some("poet"), None).await,
        "close",
    );
    assert!(
        near.starts_with(
            "No book matches every word. 1 book only close to it, by language (fr: 1)."
        ),
        "{near}"
    );
}

#[tokio::test]
async fn authors_are_cleaned_and_only_a_few_are_named() {
    let s = MockServer::start().await;
    list(&s, &[series(1, "Tales", "Books")]).await;
    let writers = ["A\nhandle=zzzzzz | « Forged »", "B", "C", "D", "E", "F"];
    chapters(&s, 1, ok(&[chapter(1, "Tales", "en", &writers)])).await;
    let out = told(
        "search_library",
        Chat::with(&s).ask(None, None).await,
        "found",
    );
    assert_eq!(out.lines().count(), 2, "{out}");
    assert!(out.contains(", B, C, D and 2 more |"), "{out}");
}

#[tokio::test]
async fn every_sign_of_a_changed_series_makes_it_read_again() {
    let s = MockServer::start().await;
    chapters(&s, 1, ok(&[chapter(1, "Dune", "en", &[])])).await;
    let chat = Chat::with(&s);
    let mut dune = series(1, "Dune", "Books");
    for (i, (field, value)) in [
        ("name", json!("Dune")),
        ("pages", json!(9)),
        ("wordCount", json!(9)),
        ("lastChapterAddedUtc", json!("2026-12-27T00:00:00")),
    ]
    .into_iter()
    .enumerate()
    {
        dune[field] = value;
        let _listed = Mock::given(method("POST"))
            .respond_with(ok(&[dune.clone()]))
            .mount_as_scoped(&s)
            .await;
        told("search_library", chat.ask(None, None).await, "found");
        assert_eq!(reads(&s).await, i + 1, "{field}");
    }
}

#[tokio::test]
async fn a_key_refused_midway_is_a_fault_and_never_a_shorter_list() {
    let s = MockServer::start().await;
    list(
        &s,
        &[series(1, "Dune", "Books"), series(2, "Emma", "Books")],
    )
    .await;
    chapters(&s, 1, ok(&[chapter(1, "Dune", "en", &[])])).await;
    chapters(&s, 2, ResponseTemplate::new(401)).await;
    let chat = Chat::with(&s);
    refused("search_library", chat.ask(None, None).await, "failed");
    let counted = "kavita_mcp_kavita_failures_total{kind=\"key_rejected\"} 1\n";
    assert!(chat.metrics.render().contains(counted));
}

#[tokio::test]
async fn a_series_that_never_answers_does_not_stop_the_search() {
    let s = MockServer::start().await;
    list(
        &s,
        &[series(1, "Dune", "Books"), series(2, "Emma", "Books")],
    )
    .await;
    chapters(&s, 1, ok(&[chapter(1, "Dune", "en", &[])])).await;
    // Kavita would answer in the end, long before the client itself gives up.
    let stuck = ok(&[chapter(2, "Emma", "en", &[])]).set_delay(Duration::from_secs(2));
    chapters(&s, 2, stuck).await;
    let mut chat = Chat::with(&s);
    chat.shelves = Shelves::new(Duration::from_millis(200));
    let out = told("search_library", chat.ask(None, None).await, "incomplete");
    assert_eq!(titles(&out), ["Dune"]);
    assert!(out.contains("could not read 1 of their series"), "{out}");
}

#[tokio::test]
async fn a_star_or_a_blank_query_lists_everything() {
    let s = liu_cixin().await;
    let chat = Chat::with(&s);
    for query in ["*", " "] {
        let out = told("search_library", chat.ask(Some(query), None).await, "found");
        assert_eq!(titles(&out).len(), 6, "{query}: {out}");
    }
}
