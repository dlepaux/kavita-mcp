//! Kavita as the calling person: their key on every request as `x-api-key`, never in a URL, where it
//! would land in a reverse proxy's access log.

use std::collections::HashSet;
use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::json;

#[derive(Debug)]
pub enum KavitaError {
    /// The request never got there.
    Unreachable,
    /// The request went out and no answer came back: whatever it asked for may have happened.
    Unanswered,
    Http5xx,
    KeyRejected,
    /// Any other non-2xx, or a body that does not decode. The text is for the log only, never shown.
    Refused(String),
}

impl KavitaError {
    /// Whether a send that ended so may have gone out all the same. A 5xx can come after the mail left:
    /// from a proxy that lost Kavita midway, or from Kavita failing in what it does after mailing.
    #[must_use]
    pub fn may_have_sent(&self) -> bool {
        match self {
            Self::Unanswered | Self::Http5xx => true,
            Self::Unreachable | Self::KeyRejected | Self::Refused(_) => false,
        }
    }

    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Unreachable | Self::Unanswered => "unreachable",
            Self::Http5xx => "http_5xx",
            Self::KeyRejected => "key_rejected",
            Self::Refused(_) => "kavita_refused",
        }
    }
}

const MAX_LOGGED_BODY: usize = 300;

fn for_log(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .take(MAX_LOGGED_BODY)
        .collect()
}

/// Kavita's `MangaFormat`. Numbers are its JSON form; names are accepted too, in case a version
/// switches to string enums.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Image,
    Archive,
    Unknown,
    Epub,
    Pdf,
}

impl Format {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Image => "images",
            Self::Archive => "CBZ",
            Self::Unknown => "unknown",
            Self::Epub => "EPUB",
            Self::Pdf => "PDF",
        }
    }

    #[must_use]
    pub fn kindle_ok(self) -> bool {
        matches!(self, Self::Epub | Self::Pdf)
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum NumOrName {
    Num(i64),
    Name(String),
}

impl<'de> Deserialize<'de> for Format {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match NumOrName::deserialize(d)? {
            NumOrName::Num(0) => Self::Image,
            NumOrName::Num(1) => Self::Archive,
            NumOrName::Num(3) => Self::Epub,
            NumOrName::Num(4) => Self::Pdf,
            NumOrName::Name(n) if n.eq_ignore_ascii_case("image") => Self::Image,
            NumOrName::Name(n) if n.eq_ignore_ascii_case("archive") => Self::Archive,
            NumOrName::Name(n) if n.eq_ignore_ascii_case("epub") => Self::Epub,
            NumOrName::Name(n) if n.eq_ignore_ascii_case("pdf") => Self::Pdf,
            _ => Self::Unknown,
        })
    }
}

/// `EmailDevicePlatform`: Custom 0, PocketBook 1, Kindle 2, Kobo 3.
fn platform<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    Ok(match NumOrName::deserialize(d)? {
        NumOrName::Num(n) => u8::try_from(n).unwrap_or(u8::MAX),
        NumOrName::Name(n) => match n.to_ascii_lowercase().as_str() {
            "custom" => 0,
            "pocketbook" => 1,
            "kindle" => 2,
            "kobo" => 3,
            _ => u8::MAX,
        },
    })
}

pub const KINDLE: u8 = 2;

/// A field Kavita may leave out or send as null. The whole library is read at once, so one odd book must
/// not make every search fail.
fn or_default<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Series {
    pub id: u32,
    #[serde(default, deserialize_with = "or_default")]
    pub name: String,
    #[serde(default, deserialize_with = "or_default")]
    pub original_name: String,
    #[serde(default, deserialize_with = "or_default")]
    pub localized_name: String,
    #[serde(default, deserialize_with = "or_default")]
    pub library_name: String,
    #[serde(flatten)]
    pub stamp: Stamp,
}

/// What Kavita changes on a series when a book in it is added, removed or replaced.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stamp {
    #[serde(default, deserialize_with = "or_default")]
    last_chapter_added_utc: String,
    #[serde(default, deserialize_with = "or_default")]
    pages: i64,
    #[serde(default, deserialize_with = "or_default")]
    word_count: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Person {
    #[serde(default, deserialize_with = "or_default")]
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileInfo {
    pub format: Format,
    pub bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chapter {
    pub id: u32,
    #[serde(default, deserialize_with = "or_default")]
    pub title_name: String,
    #[serde(default, deserialize_with = "or_default")]
    pub range: String,
    /// As the book file says it: usually a BCP 47 code, sometimes empty or not a code at all.
    #[serde(default, deserialize_with = "or_default")]
    pub language: String,
    #[serde(default, deserialize_with = "or_default")]
    pub writers: Vec<Person>,
    #[serde(default, deserialize_with = "or_default")]
    pub files: Vec<FileInfo>,
}

/// No email field: serde drops `emailAddress`, so it is never held, logged or returned.
#[derive(Debug, Clone, Deserialize)]
pub struct Device {
    pub id: u32,
    pub name: String,
    #[serde(deserialize_with = "platform")]
    pub platform: u8,
}

const SERIES_PER_PAGE: usize = 1000;
/// Bounds the paging loop, far above any real library.
const MAX_SERIES_PAGES: usize = 200;

fn decode<T: DeserializeOwned>(path: &str, text: &str) -> Result<T, KavitaError> {
    serde_json::from_str(text)
        .map_err(|e| KavitaError::Refused(format!("{path}: undecodable body: {e}")))
}

pub struct Kavita {
    http: reqwest::Client,
    base: String,
}

impl Kavita {
    #[must_use]
    pub fn new(base: &str, timeout: Duration) -> Self {
        Self {
            http: reqwest::Client::builder()
                .timeout(timeout)
                .build()
                .expect("static client config"),
            base: base.trim_end_matches('/').to_string(),
        }
    }

    async fn call(
        &self,
        key: &str,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<serde_json::Value>,
    ) -> Result<String, KavitaError> {
        let mut req = self
            .http
            .request(method, format!("{}{path}", self.base))
            .header("x-api-key", key)
            .query(query);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.map_err(|e| {
            if e.is_connect() || e.is_builder() {
                KavitaError::Unreachable
            } else {
                KavitaError::Unanswered
            }
        })?;
        let status = resp.status();
        let body = resp.text().await;
        if status.is_success() {
            return body.map_err(|_| KavitaError::Unanswered);
        }
        // Only for the log: the status alone says what happened, even when its body breaks off.
        let text = body.unwrap_or_default();
        match status {
            StatusCode::UNAUTHORIZED => Err(KavitaError::KeyRejected),
            // Kavita answers this when its own work was cancelled midway.
            StatusCode::REQUEST_TIMEOUT => Err(KavitaError::Unanswered),
            s if s.is_server_error() => Err(KavitaError::Http5xx),
            s => Err(KavitaError::Refused(format!("{s}: {}", for_log(&text)))),
        }
    }

    async fn get<T: DeserializeOwned>(
        &self,
        key: &str,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, KavitaError> {
        let text = self.call(key, Method::GET, path, query, None).await?;
        decode(path, &text)
    }

    /// Every series the person can see, by name. Kavita's own search is not used: it reads neither
    /// authors nor the titles of the books in a series, and stops at 15 results without saying so.
    ///
    /// # Errors
    /// See [`KavitaError`].
    pub async fn all_series(&self, key: &str) -> Result<Vec<Series>, KavitaError> {
        let path = "/api/Series/all-v2";
        let filter = json!({
            "id": 0,
            "name": "",
            // CollapseSeriesRelationships (34) is off: that display setting of the person's own account
            // would leave sequels and spin-offs out of the list.
            "statements": [{"field": 34, "comparison": 0, "value": "false"}],
            "combination": 1,
            "sortOptions": {"sortField": 1, "isAscending": true},
            "limitTo": 0
        });
        let (mut all, mut seen) = (Vec::new(), HashSet::new());
        for page in 1..=MAX_SERIES_PAGES {
            let query = [
                ("PageNumber", page.to_string()),
                ("PageSize", SERIES_PER_PAGE.to_string()),
            ];
            let text = self
                .call(key, Method::POST, path, &query, Some(filter.clone()))
                .await?;
            let before = all.len();
            let read: Vec<Series> = decode(path, &text)?;
            all.extend(read.into_iter().filter(|s| seen.insert(s.id)));
            // Not "a short page": Kavita may cap the page below the size asked for.
            if all.len() == before {
                return Ok(all);
            }
        }
        Err(KavitaError::Refused(format!(
            "{path}: still more series after {MAX_SERIES_PAGES} pages"
        )))
    }

    /// # Errors
    /// See [`KavitaError`].
    pub async fn chapters(&self, key: &str, series_id: u32) -> Result<Vec<Chapter>, KavitaError> {
        self.get(
            key,
            "/api/Search/chapters-by-series",
            &[("seriesId", series_id.to_string())],
        )
        .await
    }

    /// # Errors
    /// See [`KavitaError`].
    pub async fn devices(&self, key: &str) -> Result<Vec<Device>, KavitaError> {
        self.get(key, "/api/Device", &[]).await
    }

    /// # Errors
    /// See [`KavitaError`].
    pub async fn email_setup(&self, key: &str) -> Result<bool, KavitaError> {
        self.get(
            key,
            "/api/Settings/is-email-setup",
            &[("forDevice", "true".to_string())],
        )
        .await
    }

    /// One chapter, never a series.
    ///
    /// # Errors
    /// See [`KavitaError`].
    pub async fn send_to(
        &self,
        key: &str,
        device_id: u32,
        chapter_id: u32,
    ) -> Result<(), KavitaError> {
        let body = json!({"deviceId": device_id, "chapterIds": [chapter_id]});
        self.call(key, Method::POST, "/api/Device/send-to", &[], Some(body))
            .await
            .map(drop)
    }
}
