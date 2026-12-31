//! Several books in one send_to_kindle call, against a wiremock Kavita. The handles are minted here, as a
//! search would, so nothing but the send is exercised. No test reaches a real Kavita.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant, SystemTime};

use kavita_mcp::call::Told;
use kavita_mcp::config::{Identity, Language};
use kavita_mcp::handles::{Book, Handles};
use kavita_mcp::kavita::{Format, Kavita};
use kavita_mcp::metrics::Metrics;
use kavita_mcp::send::{send_to_kindle, Answer, Post, SendArgs};
use kavita_mcp::sent::{Parcel, Sent};
use serde_json::json;
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const MB: u64 = 1_048_576;
const LIMIT: u64 = 25 * MB;
const DEVICE: u32 = 3;
/// The longest one Kavita call may take here.
const TIMEOUT: Duration = Duration::from_secs(5);

/// One person, one Kindle, and how the call around them behaves.
struct Desk {
    s: MockServer,
    k: Kavita,
    m: Metrics,
    h: Handles,
    sent: Sent,
    who: Identity,
    answer: Answer,
    again: bool,
    /// The call is cancelled once this many books had their turn.
    cancelled_after: Option<usize>,
    /// What the client would still wait, read before the question and then before each send: popped from
    /// the end, then no limit.
    time_left: RefCell<Vec<Duration>>,
}

struct Run {
    out: Result<Told, Told>,
    asked: Option<String>,
    /// The chapters sent to Kavita, in order.
    sends: Vec<u64>,
}

impl Run {
    fn text(&self) -> &str {
        let (Ok(told) | Err(told)) = &self.out;
        &told.text
    }

    /// The person's part of the answer, after checking its outcome and whether it is a tool error.
    fn said(&self, outcome: &str) -> &str {
        let (Ok(told) | Err(told)) = &self.out;
        assert_eq!(told.outcome, outcome, "{}", told.text);
        let is_error = matches!(outcome, "failed" | "maybe_sent");
        assert_eq!(self.out.is_err(), is_error, "{outcome}");
        // An outcome the tool does not declare panics here.
        Metrics::new().answered("send_to_kindle", outcome, 0, Duration::ZERO);
        told.text
            .split_once("\n\nFor you, not to repeat: ")
            .map_or(told.text.as_str(), |(person, _)| person)
    }
}

impl Desk {
    async fn new(language: &str) -> Self {
        let s = MockServer::start().await;
        let devices = json!([{"id": DEVICE, "name": "Paperwhite", "platform": 2}]);
        for (at, body) in [
            ("/api/Device", devices),
            ("/api/Settings/is-email-setup", json!(true)),
        ] {
            Mock::given(method("GET"))
                .and(path(at))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&s)
                .await;
        }
        Mock::given(path("/api/Device/send-to"))
            .respond_with(ResponseTemplate::new(200))
            .with_priority(9)
            .mount(&s)
            .await;
        Self {
            k: Kavita::new(&s.uri(), TIMEOUT),
            s,
            m: Metrics::new(),
            h: Handles::default(),
            sent: Sent::default(),
            who: Identity {
                profile: "alice".into(),
                token_sha256: [0; 32],
                language: Language::parse(language).unwrap(),
                libraries: vec![],
                kavita_key: "key".into(),
                admin: Some("Carol".into()),
                kindle: true,
            },
            answer: Answer::Accepted,
            again: false,
            cancelled_after: None,
            time_left: RefCell::default(),
        }
    }

    /// Kavita answers `status` for this chapter.
    async fn answers(self, chapter: u32, status: u16) -> Self {
        Mock::given(path("/api/Device/send-to"))
            .and(body_partial_json(json!({"chapterIds": [chapter]})))
            .respond_with(ResponseTemplate::new(status))
            .mount(&self.s)
            .await;
        self
    }

    fn sent_before(self, chapter: u32, minutes: u64) -> Self {
        let then = SystemTime::now() - Duration::from_secs(60 * minutes);
        assert!(self.sent.claim(parcel(chapter), None, then).is_ok());
        self
    }

    fn handle(&self, chapter_id: u32, title: &str, format: Format, mb: u64) -> String {
        let book = Book {
            chapter_id,
            title: title.into(),
            format,
            bytes: mb * MB,
            library: "Books".into(),
        };
        self.h.mint(&self.who.profile, book, Instant::now())
    }

    fn epub(&self, chapter_id: u32, title: &str) -> String {
        self.handle(chapter_id, title, Format::Epub, 1)
    }

    /// Emma, Candide and Dracula, chapters 1 to 3.
    fn three(&self) -> Vec<String> {
        [(1, "Emma"), (2, "Candide"), (3, "Dracula")]
            .map(|(id, title)| self.epub(id, title))
            .into()
    }

    async fn sends(&self) -> Vec<u64> {
        let requests = self.s.received_requests().await.unwrap();
        requests
            .iter()
            .filter(|r| r.url.path() == "/api/Device/send-to")
            .map(|r| {
                let body: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
                assert_eq!(body["deviceId"], DEVICE);
                assert_eq!(body["chapterIds"].as_array().unwrap().len(), 1);
                body["chapterIds"][0].as_u64().unwrap()
            })
            .collect()
    }

    async fn send(&self, handles: Vec<String>) -> Run {
        let before = self.sends().await.len();
        let asked = Cell::new(None);
        let checks = Cell::new(0);
        let args = SendArgs {
            handles,
            kindle: None,
            language: None,
            again: self.again,
        };
        let post = Post {
            kavita: &self.k,
            metrics: &self.m,
            handles: &self.h,
            sent: &self.sent,
            limit: LIMIT,
        };
        let out = send_to_kindle(
            &post,
            &self.who,
            args,
            true,
            |q| {
                asked.set(Some(q));
                async { self.answer }
            },
            // Read once at the answer, then once before each book.
            || {
                let n = checks.replace(checks.get() + 1);
                self.cancelled_after.is_some_and(|after| n > after)
            },
            || self.time_left.borrow_mut().pop().unwrap_or(Duration::MAX),
        )
        .await;
        Run {
            out,
            asked: asked.into_inner(),
            sends: self.sends().await.split_off(before),
        }
    }

    /// Books sent, then books skipped as `kind`.
    fn counted(&self, kind: &str) -> (u32, u32) {
        let text = self.m.render();
        let read = |name: &str, kind: &str| {
            let prefix = format!("{name}{{kind=\"{kind}\"}} ");
            let n = text.lines().find_map(|l| l.strip_prefix(&prefix));
            n.unwrap().parse().unwrap()
        };
        (
            read("kavita_mcp_sent_total", "kindle"),
            read("kavita_mcp_send_skipped_total", kind),
        )
    }
}

fn parcel(chapter: u32) -> Parcel {
    Parcel {
        device: DEVICE,
        chapter,
    }
}

#[tokio::test]
async fn one_yes_sends_three_books_one_call_each() {
    let d = Desk::new("fr").await;
    let r = d.send(d.three()).await;
    assert_eq!(
        r.asked.as_deref(),
        Some(
            "Voici les 3 livres que je peux envoyer sur ta Kindle « Paperwhite » :\n\n\
             - « Emma » (EPUB, 1 Mo)\n- « Candide » (EPUB, 1 Mo)\n- « Dracula » (EPUB, 1 Mo)\n\n\
             Je les envoie ?"
        )
    );
    assert_eq!(
        r.said("sent"),
        "J'ai envoyé « Emma », « Candide » et « Dracula ». Ils arrivent sur ta Kindle d'ici quelques minutes."
    );
    assert_eq!(r.sends, [1, 2, 3]);
    assert_eq!(d.counted("declined"), (3, 0));
}

#[tokio::test]
async fn a_no_or_silence_sends_none_and_leaves_every_book_free_to_go() {
    let silence =
        "I didn't get an answer, so I haven't sent anything. Ask me again whenever you like.";
    for (answer, kind, said) in [
        (
            Answer::Declined,
            "declined",
            "OK, not sent. Tell me if you change your mind.",
        ),
        (Answer::NoAnswer, "unanswered", silence),
    ] {
        let mut d = Desk::new("en").await;
        d.answer = answer;
        let r = d.send(d.three()).await;
        assert_eq!(r.said(kind), said);
        assert!(r.sends.is_empty());
        assert_eq!(d.counted(kind), (0, 3));
        for chapter in 1..=3 {
            let free = d.sent.check(parcel(chapter), false, SystemTime::now());
            assert_eq!(free, Ok(None), "chapter {chapter} was claimed");
        }
    }
}

#[tokio::test]
async fn books_that_cannot_go_are_named_in_the_question_and_in_the_answer() {
    let d = Desk::new("en").await.sent_before(2, 13);
    let mut handles = d.three();
    handles.push(d.handle(4, "Watchmen", Format::Archive, 1));
    handles.push(d.handle(5, "Atlas", Format::Pdf, 25));
    let r = d.send(handles).await;
    let left_out = "I already asked Kavita to send \"Candide\" to your Kindle \"Paperwhite\" 13 min ago, so I'm not sending it again.\n\
                    I can't send \"Watchmen\": it's a CBZ file, and a Kindle only takes EPUB or PDF.\n\
                    I can't send \"Atlas\": it's 25 MB, and the limit is 25 MB.";
    assert_eq!(
        r.asked.as_deref().unwrap(),
        format!(
            "{left_out}\n\nHere are the 2 books I can send to your Kindle \"Paperwhite\":\n\n\
             - \"Emma\" (EPUB, 1 MB)\n- \"Dracula\" (EPUB, 1 MB)\n\nShall I send them?"
        )
    );
    assert_eq!(
        r.said("partial"),
        format!("I sent \"Emma\" and \"Dracula\". They will be on your Kindle in a few minutes.\n{left_out}")
    );
    assert!(r.text().contains("again: true"), "{}", r.text());
    assert_eq!(r.sends, [1, 3]);
    for kind in ["already_sent", "format", "too_large"] {
        assert_eq!(d.counted(kind), (2, 1), "{kind}");
    }
}

#[tokio::test]
async fn when_nothing_can_go_nothing_is_asked() {
    let d = Desk::new("en").await.sent_before(1, 13);
    let comic = d.handle(4, "Watchmen", Format::Archive, 1);
    let r = d.send(vec![d.epub(1, "Emma"), comic]).await;
    let said = r.said("already_sent");
    assert!(
        said.contains("\"Emma\"") && said.contains("\"Watchmen\""),
        "{said}"
    );
    assert_eq!((&r.asked, &r.sends), (&None, &vec![]));
}

#[tokio::test]
async fn a_copy_asked_for_is_marked_on_its_line() {
    let mut d = Desk::new("en").await.sent_before(1, 13);
    d.again = true;
    let r = d.send(vec![d.epub(1, "Emma"), d.epub(2, "Candide")]).await;
    let asked = r.asked.as_deref().unwrap();
    assert!(
        asked.contains(
            "- \"Emma\" (EPUB, 1 MB): another copy, since I already asked Kavita to send it 13 min ago\n\
             - \"Candide\" (EPUB, 1 MB)\n"
        ),
        "{asked}"
    );
    assert_eq!(r.sends, [1, 2]);
}

/// Kavita refuses one, loses its answer to another, and takes the third: each is told apart, and only the
/// refused one may be tried again at once.
#[tokio::test]
async fn a_failure_and_a_doubt_neither_hide_nor_stop_the_others() {
    let d = Desk::new("en").await.answers(1, 400).await;
    let d = d.answers(2, 502).await;
    let r = d.send(d.three()).await;
    assert_eq!(
        r.said("partial"),
        "I sent \"Dracula\". It will be on your Kindle in a few minutes.\n\
         Something went wrong while sending \"Candide\", so I can't tell whether it left. Check your Kindle in a few minutes.\n\
         I couldn't send \"Emma\". Kavita refused the request. Tell Carol."
    );
    let warned = "do not call send_to_kindle again now for a book that may have left";
    assert!(r.text().contains(warned), "{}", r.text());
    assert_eq!(r.sends, [1, 2, 3]);

    let retry = d.send(d.three()).await;
    assert_eq!(retry.sends, [1], "sent and doubtful books stay held back");
}

#[tokio::test]
async fn failures_for_one_reason_are_told_once() {
    let d = Desk::new("en").await.answers(1, 400).await;
    let d = d.answers(2, 400).await;
    let r = d.send(vec![d.epub(1, "Emma"), d.epub(2, "Candide")]).await;
    assert_eq!(
        r.said("failed"),
        "I couldn't send \"Emma\" and \"Candide\". Kavita refused the request. Tell Carol."
    );
}

#[tokio::test]
async fn a_book_given_twice_is_listed_and_sent_once() {
    let d = Desk::new("en").await;
    let emma = d.epub(1, "Emma");
    // The same handle again, and the handle a second search gave the same book.
    let thrice = vec![emma.clone(), format!(" {emma} "), d.epub(1, "Emma")];
    let r = d.send(thrice).await;
    assert_eq!(
        r.asked.as_deref(),
        Some("Shall I send \"Emma\" (EPUB, 1 MB) to your Kindle \"Paperwhite\"?")
    );
    r.said("sent");
    assert_eq!(r.sends, [1]);
    assert_eq!(d.counted("already_sent"), (1, 0));
}

#[tokio::test]
async fn no_handle_or_more_than_ten_books_is_refused_and_ten_go() {
    let d = Desk::new("en").await;
    let books: Vec<String> = (1..=11)
        .map(|id| d.epub(id, &format!("Book {id}")))
        .collect();
    for (handles, gave) in [(vec![], "gave 0"), (books.clone(), "gave 11")] {
        let r = d.send(handles).await;
        let said = r.said("bad_count");
        assert!(
            said.contains("1 to 10 handles") && said.contains(gave),
            "{said}"
        );
        assert_eq!((&r.asked, &r.sends), (&None, &vec![]));
    }
    // Ten books, one of them twice.
    let mut ten = books[..10].to_vec();
    ten.push(books[0].clone());
    let r = d.send(ten).await;
    r.said("sent");
    assert_eq!(r.sends, (1..=10).collect::<Vec<u64>>());
}

#[tokio::test]
async fn one_unknown_handle_stops_the_call_so_the_person_confirms_once_for_all() {
    let d = Desk::new("en").await;
    let mut handles = d.three();
    handles.push("madeup".into());
    let r = d.send(handles).await;
    assert_eq!(
        r.said("unknown_handle"),
        "I've lost track of a book you asked for. I need to look it up again."
    );
    assert!(r.text().contains("theirs: madeup."), "{}", r.text());
    assert_eq!((&r.asked, &r.sends), (&None, &vec![]));
    assert_eq!(d.counted("unknown_handle"), (0, 1));
}

/// A send may take the whole timeout, so exactly that much left is enough and a moment less is not.
#[tokio::test]
async fn no_send_starts_that_could_outlast_the_client() {
    let d = Desk::new("en").await;
    let short = TIMEOUT - Duration::from_millis(1);
    d.time_left.replace(vec![short, short, TIMEOUT, TIMEOUT]);
    let r = d.send(d.three()).await;
    assert_eq!(
        r.said("partial"),
        "I sent \"Emma\". It will be on your Kindle in a few minutes.\n\
         I ran out of time before sending \"Candide\" and \"Dracula\". Ask me again and I'll take care of it."
    );
    let next = "call send_to_kindle with those handles alone";
    assert!(r.text().contains(next), "{}", r.text());
    assert_eq!(r.sends, [1]);
    assert_eq!(d.counted("not_tried"), (1, 2));
    // Not claimed: they can go at once.
    assert_eq!(d.send(d.three()).await.sends, [2, 3]);
}

/// The reads after the first give all the time there is: a book nobody was asked about must not go then.
#[tokio::test]
async fn no_question_is_asked_when_no_send_could_follow_a_yes() {
    let d = Desk::new("en").await;
    d.time_left
        .replace(vec![TIMEOUT - Duration::from_millis(1)]);
    let r = d.send(d.three()).await;
    assert_eq!(
        r.said("not_tried"),
        "I ran out of time before sending \"Emma\", \"Candide\" and \"Dracula\". Ask me again and I'll take care of it."
    );
    assert_eq!((&r.asked, &r.sends), (&None, &vec![]));
    assert_eq!(d.counted("not_tried"), (0, 3));
}

#[tokio::test]
async fn a_call_cancelled_midway_starts_no_further_send() {
    let mut d = Desk::new("en").await;
    d.cancelled_after = Some(1);
    let r = d.send(d.three()).await;
    r.said("partial");
    assert_eq!(r.sends, [1]);
    assert_eq!(d.counted("not_tried"), (1, 2));
}

/// Another call sent one of the books while this one's question was open.
#[tokio::test]
async fn a_book_sent_while_the_question_was_open_is_left_out() {
    let d = Desk::new("en").await;
    let post = Post {
        kavita: &d.k,
        metrics: &d.m,
        handles: &d.h,
        sent: &d.sent,
        limit: LIMIT,
    };
    let args = SendArgs {
        handles: d.three(),
        kindle: None,
        language: None,
        again: false,
    };
    let ask = |_| async {
        assert!(d.sent.claim(parcel(2), None, SystemTime::now()).is_ok());
        Answer::Accepted
    };
    let no_hurry = || Duration::MAX;
    let out = send_to_kindle(&post, &d.who, args, true, ask, || false, no_hurry).await;
    let told = out.unwrap();
    assert_eq!(told.outcome, "partial");
    let held = "I already asked Kavita to send \"Candide\"";
    assert!(told.contains(held), "{}", told.text);
    assert_eq!(d.sends().await, [1, 3]);
}
