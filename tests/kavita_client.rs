//! The Kavita client against wiremock: the key travels only as `x-api-key`, and every status maps to
//! one of our error kinds.

use std::time::Duration;

use kavita_mcp::kavita::{Format, Kavita, KavitaError};
use serde_json::json;
use wiremock::matchers::{body_json, body_partial_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn kavita() -> (MockServer, Kavita) {
    let server = MockServer::start().await;
    let client = Kavita::new(&server.uri(), Duration::from_secs(5));
    (server, client)
}

#[tokio::test]
async fn every_request_carries_the_key_as_a_header_and_never_in_the_query() {
    let (server, k) = kavita().await;
    Mock::given(method("POST"))
        .and(path("/api/Series/all-v2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/Search/chapters-by-series"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/Device"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/Settings/is-email-setup"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(true)))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/Device/send-to"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;

    k.all_series("key-a").await.unwrap();
    k.chapters("key-a", 7).await.unwrap();
    k.devices("key-a").await.unwrap();
    k.email_setup("key-a").await.unwrap();
    k.send_to("key-a", 3, 10).await.unwrap();

    let got = server.received_requests().await.unwrap();
    assert_eq!(got.len(), 5);
    for r in got {
        assert_eq!(r.headers.get("x-api-key").unwrap(), "key-a", "{}", r.url);
        assert!(
            r.url
                .query_pairs()
                .all(|(k, _)| !k.eq_ignore_ascii_case("apikey")),
            "{}",
            r.url
        );
        assert!(!r.url.path().contains("key-a"), "{}", r.url);
    }
}

/// A page of series, by number, of a library Kavita gives two at a time whatever size is asked for.
async fn page(server: &MockServer, number: u32, series: serde_json::Value) {
    Mock::given(method("POST"))
        .and(path("/api/Series/all-v2"))
        .and(query_param("PageNumber", number.to_string()))
        .respond_with(ResponseTemplate::new(200).set_body_json(series))
        .mount(server)
        .await;
}

#[tokio::test]
async fn every_page_of_series_is_read_even_when_kavita_caps_the_page() {
    let (server, k) = kavita().await;
    let series = |id: u32| json!({"id": id, "name": format!("s{id}"), "libraryName": "Fiction"});
    page(&server, 1, json!([series(1), series(2)])).await;
    page(&server, 2, json!([series(3), series(4)])).await;
    page(&server, 3, json!([series(5)])).await;
    page(&server, 4, json!([])).await;
    let ids: Vec<u32> = k
        .all_series("key-a")
        .await
        .unwrap()
        .iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(ids, [1, 2, 3, 4, 5]);
}

#[tokio::test]
async fn the_persons_own_display_setting_cannot_shorten_the_list() {
    let (server, k) = kavita().await;
    Mock::given(method("POST"))
        .and(path("/api/Series/all-v2"))
        .and(body_partial_json(json!({
            "statements": [{"field": 34, "comparison": 0, "value": "false"}], "limitTo": 0
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .expect(1)
        .mount(&server)
        .await;
    k.all_series("key-a").await.unwrap();
}

#[tokio::test]
async fn a_null_in_one_book_does_not_fail_the_whole_library() {
    let (server, k) = kavita().await;
    page(
        &server,
        1,
        json!([{"id": 1, "name": "Dune", "localizedName": null, "libraryName": "Fiction", "wordCount": null}]),
    )
    .await;
    page(&server, 2, json!([])).await;
    Mock::given(method("GET"))
        .and(path("/api/Search/chapters-by-series"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": 10, "titleName": null, "language": null, "writers": null, "files": null}
        ])))
        .mount(&server)
        .await;
    assert_eq!(k.all_series("key-a").await.unwrap()[0].name, "Dune");
    let chapters = k.chapters("key-a", 1).await.unwrap();
    assert_eq!((chapters[0].id, chapters[0].language.as_str()), (10, ""));
}

#[tokio::test]
async fn chapters_parse_files_and_both_enum_forms() {
    let (server, k) = kavita().await;
    Mock::given(method("GET")).and(path("/api/Search/chapters-by-series")).and(query_param("seriesId", "7"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": 10, "titleName": "", "range": "1", "files": [{"format": 3, "bytes": 2_200_000}]},
            {"id": 11, "titleName": "Tome 2", "range": "2", "files": [{"format": "Pdf", "bytes": 5}]},
            {"id": 12, "titleName": "x", "range": "3", "files": [{"format": 9, "bytes": 5}]}
        ])))
        .mount(&server).await;
    let ch = k.chapters("key-a", 7).await.unwrap();
    assert_eq!(ch[0].files[0].format, Format::Epub);
    assert_eq!(ch[1].files[0].format, Format::Pdf);
    assert_eq!(ch[2].files[0].format, Format::Unknown);
}

#[tokio::test]
async fn devices_never_keep_the_email_and_accept_a_string_platform() {
    let (server, k) = kavita().await;
    Mock::given(method("GET"))
        .and(path("/api/Device"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": 3, "name": "Kindle d'Alice", "emailAddress": "secret@kindle.com", "platform": 2},
            {"id": 4, "name": "Kobo", "emailAddress": "k@x", "platform": "Kindle"}
        ])))
        .mount(&server)
        .await;
    let d = k.devices("key-a").await.unwrap();
    assert_eq!((d[0].id, d[0].platform), (3, 2));
    assert_eq!(d[1].platform, 2, "string enum form");
    assert!(!format!("{d:?}").contains("secret@kindle.com"));
}

#[tokio::test]
async fn send_to_posts_exactly_one_chapter() {
    let (server, k) = kavita().await;
    Mock::given(method("POST"))
        .and(path("/api/Device/send-to"))
        .and(body_json(json!({"deviceId": 3, "chapterIds": [10]})))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    k.send_to("key-a", 3, 10).await.unwrap();
}

#[tokio::test]
async fn statuses_map_to_error_kinds() {
    for (status, kind) in [
        (400, "kavita_refused"),
        (401, "key_rejected"),
        (403, "kavita_refused"),
        (404, "kavita_refused"),
        (500, "http_5xx"),
        (503, "http_5xx"),
    ] {
        let (server, k) = kavita().await;
        Mock::given(method("POST"))
            .and(path("/api/Device/send-to"))
            .respond_with(ResponseTemplate::new(status).set_body_string("send-to-size-limit"))
            .mount(&server)
            .await;
        assert_eq!(
            k.send_to("key-a", 3, 10).await.unwrap_err().kind(),
            kind,
            "status {status}"
        );
    }
}

#[tokio::test]
async fn an_undecodable_body_is_refused_not_a_panic() {
    let (server, k) = kavita().await;
    Mock::given(method("GET"))
        .and(path("/api/Device"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
        .mount(&server)
        .await;
    assert_eq!(
        k.devices("key-a").await.unwrap_err().kind(),
        "kavita_refused"
    );
}

#[tokio::test]
async fn no_answer_in_time_is_told_from_no_connection() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/Device"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(500))
                .set_body_json(json!([])),
        )
        .mount(&server)
        .await;
    let k = Kavita::new(&server.uri(), Duration::from_millis(100));
    assert!(matches!(
        k.devices("key-a").await,
        Err(KavitaError::Unanswered)
    ));
    let closed = Kavita::new("http://127.0.0.1:9", Duration::from_secs(1));
    assert!(matches!(
        closed.devices("key-a").await,
        Err(KavitaError::Unreachable)
    ));
}
