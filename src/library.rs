//! The books a person can see, and which of them a query names.
//!
//! Kavita has no call that lists books with their authors and language, only one per series. So each
//! person's books are kept here after their first search. The series list is read afresh on every
//! search, so a new book, or a library taken from the person, shows at once.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{stream, StreamExt};
use icu_normalizer::DecomposingNormalizerBorrowed;
use tokio::sync::OwnedMutexGuard;

use crate::config::Identity;
use crate::kavita::{Chapter, Kavita, KavitaError, Series, Stamp};

/// An author or a language corrected in Kavita leaves the series' stamp as it was, so a series is read
/// again after this long whatever its stamp says.
pub const KEPT: Duration = Duration::from_secs(6 * 60 * 60);

/// Kavita often runs on a small box: a first search reads every series, a few at a time.
const READS_AT_ONCE: usize = 4;

/// A few series Kavita cannot read are skipped and told; more than this is Kavita itself failing.
const MAX_UNREADABLE: usize = 20;

struct Kept {
    stamp: Stamp,
    read: Instant,
    chapters: Vec<Chapter>,
}

type Shelf = HashMap<u32, Kept>;

/// Per person, never shared: Kavita decides what each of them sees. The inner lock is held while a
/// shelf is filled, so two searches at once read the library once.
#[derive(Default)]
pub struct Shelves {
    by_person: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Shelf>>>>,
}

/// A person's shelf, held while one search reads it.
pub struct Contents {
    shelf: OwnedMutexGuard<Shelf>,
    /// One error per series Kavita answered for but could not give.
    pub unreadable: Vec<KavitaError>,
}

impl Contents {
    #[must_use]
    pub fn chapters(&self, series_id: u32) -> &[Chapter] {
        self.shelf.get(&series_id).map_or(&[], |k| &k.chapters)
    }
}

impl Shelves {
    /// The books of `series`, reading from Kavita only those that are new, changed or kept too long.
    ///
    /// # Errors
    /// Kavita is not answering, rejects the key, or fails on too many series.
    pub async fn read(
        &self,
        kavita: &Kavita,
        who: &Identity,
        series: &[Series],
        now: Instant,
    ) -> Result<Contents, KavitaError> {
        let shelf = Arc::clone(
            self.by_person
                .lock()
                .expect("shelves lock")
                .entry(who.profile.clone())
                .or_default(),
        );
        let mut shelf = shelf.lock_owned().await;
        let listed: HashMap<u32, &Stamp> = series.iter().map(|s| (s.id, &s.stamp)).collect();
        shelf.retain(|id, k| {
            listed.get(id) == Some(&&k.stamp) && now.saturating_duration_since(k.read) < KEPT
        });
        let missing: Vec<(u32, Stamp)> = series
            .iter()
            .filter(|s| !shelf.contains_key(&s.id))
            .map(|s| (s.id, s.stamp.clone()))
            .collect();
        let mut reads =
            stream::iter(missing)
                .map(|(id, stamp)| async move {
                    (id, stamp, kavita.chapters(&who.kavita_key, id).await)
                })
                .buffer_unordered(READS_AT_ONCE);
        let mut unreadable = Vec::new();
        while let Some((id, stamp, read)) = reads.next().await {
            match read {
                Ok(chapters) => {
                    let kept = Kept {
                        stamp,
                        read: now,
                        chapters,
                    };
                    shelf.insert(id, kept);
                }
                Err(e @ (KavitaError::Refused(_) | KavitaError::Http5xx))
                    if unreadable.len() < MAX_UNREADABLE =>
                {
                    unreadable.push(e);
                }
                Err(e) => return Err(e),
            }
        }
        if shelf.is_empty() {
            if let Some(e) = unreadable.pop() {
                return Err(e);
            }
        }
        Ok(Contents { shelf, unreadable })
    }
}

/// Lower case, without accents, ligatures opened: how a person types a title, whatever the file says.
fn fold(s: &str) -> String {
    let lower = s
        .to_lowercase()
        .replace('œ', "oe")
        .replace('æ', "ae")
        .replace('ß', "ss")
        .replace('ø', "o")
        .replace('ł', "l");
    DecomposingNormalizerBorrowed::new_nfkd()
        .normalize(&lower)
        .chars()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect()
}

fn split(folded: &str) -> impl Iterator<Item = &str> {
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
}

/// The words of some names. An apostrophe both splits and joins, so "Death's End" is found by
/// "Death's" and by "Deaths", and "L'équateur" by "équateur" alone.
fn words<'a>(names: impl IntoIterator<Item = &'a str>) -> HashSet<String> {
    let mut out = HashSet::new();
    for name in names {
        let folded = fold(name);
        out.extend(split(&folded).map(String::from));
        let joined = folded.replace(['\'', '’', 'ʼ'], "");
        out.extend(split(&joined).map(String::from));
    }
    out
}

/// How a book answers a query, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fit {
    /// Every word is in the title or the series.
    Title,
    /// Every word is in the title, the series or the authors.
    Author,
    /// Every word begins one of theirs.
    Prefix,
    /// The query is somewhere inside the title or the series: worth showing only when nothing fits better.
    Inside,
}

pub struct Query {
    words: Vec<String>,
}

impl Query {
    #[must_use]
    pub fn new(text: &str) -> Self {
        Self {
            words: split(&fold(text)).map(String::from).collect(),
        }
    }

    /// Whether the query names this book. Neither the order of the words matters, nor which author
    /// holds which one: "Liu Cixin" is also filed as "Cixin Liu", and Kavita splits "Liu, Cixin" into
    /// two people. Without a chapter, only the series is read.
    #[must_use]
    pub fn fit(&self, series: &Series, chapter: Option<&Chapter>) -> Option<Fit> {
        if self.words.is_empty() {
            return None;
        }
        let names = [
            series.name.as_str(),
            &series.original_name,
            &series.localized_name,
            chapter.map_or("", |c| &c.title_name),
        ];
        let title = words(names);
        if self.words.iter().all(|w| title.contains(w)) {
            return Some(Fit::Title);
        }
        let writers = chapter.map_or(&[][..], |c| &c.writers);
        let authors = words(writers.iter().map(|p| p.name.as_str()));
        let both = title.union(&authors);
        if self
            .words
            .iter()
            .all(|w| title.contains(w) || authors.contains(w))
        {
            return Some(Fit::Author);
        }
        if self
            .words
            .iter()
            .all(|w| both.clone().any(|x| x.starts_with(w.as_str())))
        {
            return Some(Fit::Prefix);
        }
        let joined = self.words.concat();
        names
            .iter()
            .any(|n| split(&fold(n)).collect::<String>().contains(&joined))
            .then_some(Fit::Inside)
    }
}

/// The language of a book as a bare code ("en-US" is "en"), or `None` when its file names none, or
/// something that is not a code.
#[must_use]
pub fn language(raw: &str) -> Option<String> {
    let primary = raw.trim().split(['-', '_']).next()?.to_ascii_lowercase();
    let is_code = matches!(primary.len(), 2 | 3) && primary.bytes().all(|b| b.is_ascii_lowercase());
    // "und" is ISO 639's own code for "undetermined".
    (is_code && primary != "und").then_some(primary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fit(query: &str, series: &str, title: &str, writers: &[&str]) -> Option<Fit> {
        let s: Series = serde_json::from_value(json!({"id": 1, "name": series})).unwrap();
        let people: Vec<_> = writers.iter().map(|w| json!({"name": w})).collect();
        let c: Chapter =
            serde_json::from_value(json!({"id": 1, "titleName": title, "writers": people}))
                .unwrap();
        Query::new(query).fit(&s, Some(&c))
    }

    #[test]
    fn an_author_is_found_under_every_spelling_kavita_files_them_by() {
        for writers in [
            &["Liu Cixin"][..],
            &["Cixin Liu"],
            &["Cixin Liu and Joel Martinsen"],
            // "Liu, Cixin" in the book file: Kavita makes two people of it.
            &["Cixin", "Liu"],
            &["LIU Cixin"],
        ] {
            for query in ["Liu Cixin", "cixin liu", "Liu, Cixin", "Cixin"] {
                assert_eq!(
                    fit(query, "Ball Lightning", "Ball Lightning", writers),
                    Some(Fit::Author),
                    "{query} against {writers:?}"
                );
            }
        }
        assert_eq!(fit("Ken Liu", "Devourer", "Devourer", &["Liu Cixin"]), None);
        assert_eq!(fit("egan", "Fates", "Fates", &["Megan Shade"]), None);
    }

    #[test]
    fn accents_apostrophes_and_case_do_not_hide_a_title() {
        for query in [
            "L'équateur d'Einstein",
            "l’equateur d’einstein",
            "equateur einstein",
            "Lequateur",
        ] {
            assert_eq!(
                fit(query, "L’équateur d’Einstein", "", &[]),
                Some(Fit::Title),
                "{query}"
            );
        }
        assert_eq!(fit("Deaths End", "Death's End", "", &[]), Some(Fit::Title));
        assert_eq!(fit("coeur", "Le Cœur", "", &[]), Some(Fit::Title));
    }

    #[test]
    fn a_book_is_found_by_its_own_title_and_by_title_and_author_together() {
        let dynasty = "The Dandelion Dynasty";
        let grace = "The Grace of Kings";
        assert_eq!(
            fit("Grace of Kings", dynasty, grace, &["Ken Liu"]),
            Some(Fit::Title)
        );
        assert_eq!(
            fit("ken liu grace", dynasty, grace, &["Ken Liu"]),
            Some(Fit::Author)
        );
    }

    #[test]
    fn the_start_of_a_word_and_the_middle_of_a_title_rank_below_whole_words() {
        assert_eq!(
            fit("abyss", "Le Bleu des abysses", "", &[]),
            Some(Fit::Prefix)
        );
        assert_eq!(fit("starwars", "Star Wars", "", &[]), Some(Fit::Inside));
        assert_eq!(fit("体", "三体", "", &[]), Some(Fit::Inside));
        assert!(Fit::Title < Fit::Author && Fit::Author < Fit::Prefix && Fit::Prefix < Fit::Inside);
    }

    #[test]
    fn a_query_with_no_word_in_it_names_nothing() {
        for query in ["", "?!", "«»"] {
            assert_eq!(fit(query, "Dune", "Dune", &[]), None, "{query}");
        }
    }

    #[test]
    fn a_language_is_a_bare_code_or_nothing() {
        for (raw, want) in [
            ("en", Some("en")),
            ("en-US", Some("en")),
            ("fr_FR", Some("fr")),
            (" FR ", Some("fr")),
            ("", None),
            ("nouvelles", None),
            ("und", None),
            ("e1", None),
        ] {
            assert_eq!(language(raw).as_deref(), want, "{raw}");
        }
    }
}
