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

/// One series takes well under a second. A stuck one must not hold the person's whole search.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

struct Kept {
    stamp: Stamp,
    read: Instant,
    chapters: Vec<Chapter>,
}

type Shelf = HashMap<u32, Kept>;

/// Per person, never shared: Kavita decides what each of them sees. The inner lock is held while a
/// shelf is filled, so two searches at once read the library once.
pub struct Shelves {
    read_timeout: Duration,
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

impl Default for Shelves {
    fn default() -> Self {
        Self::new(READ_TIMEOUT)
    }
}

impl Shelves {
    #[must_use]
    pub fn new(read_timeout: Duration) -> Self {
        Self {
            read_timeout,
            by_person: Mutex::default(),
        }
    }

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
        let mut reads = stream::iter(missing)
            .map(|(id, stamp)| async move {
                let read = kavita.chapters(&who.kavita_key, id);
                let read = tokio::time::timeout(self.read_timeout, read).await;
                (id, stamp, read.unwrap_or(Err(KavitaError::Unanswered)))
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
                Err(
                    e @ (KavitaError::Refused(_) | KavitaError::Http5xx | KavitaError::Unanswered),
                ) if unreadable.len() < MAX_UNREADABLE => {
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
        .replace('ł', "l")
        // Some book files escape their title twice, and Kavita shows it so.
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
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

fn is_initial(word: &str) -> bool {
    word.len() == 1 && word.as_bytes()[0].is_ascii_lowercase()
}

/// The words that are initials written together, "JRR" or "AC", lower case: two or three letters in
/// capitals, or without a vowel. A query all in capitals says nothing by them.
fn undotted_initials(text: &str) -> HashSet<String> {
    let capitals_tell = text.chars().any(char::is_lowercase);
    split(text)
        .filter(|w| (2..=3).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_alphabetic()))
        .filter(|w| {
            let capitals = w.bytes().all(|b| b.is_ascii_uppercase());
            (capitals_tell && capitals) || !w.to_ascii_lowercase().contains(VOWELS)
        })
        .map(str::to_ascii_lowercase)
        .collect()
}

/// The words in order, initials in a row made one: "J. R. R. Tolkien" and "JRR Tolkien" read the same.
fn join_initials<'a>(words: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut after_initial = false;
    for word in words {
        match out.last_mut() {
            Some(run) if after_initial && is_initial(word) => run.push_str(word),
            _ => out.push(word.into()),
        }
        after_initial = is_initial(word);
    }
    out
}

/// The two ways to write a name with an apostrophe: "O'Brien" is "o brien", or "obrien".
fn spellings(name: &str) -> [String; 2] {
    let split = fold(name);
    let joined = split.replace(['\'', '’', 'ʼ'], "");
    [split, joined]
}

/// Every word some names can be found by.
fn words<'a>(names: impl IntoIterator<Item = &'a str>) -> HashSet<String> {
    let mut out = HashSet::new();
    for spelling in names.into_iter().flat_map(spellings) {
        out.extend(split(&spelling).map(String::from));
        out.extend(join_initials(split(&spelling)));
    }
    // Added, not replaced: the "mr" of "M. R. James" is no mister.
    for (short, long) in [("dr", "doctor"), ("mr", "mister")] {
        if out.contains(short) {
            out.insert(long.into());
        } else if out.contains(long) {
            out.insert(short.into());
        }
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
    /// Only near it: an initial the book does not give, words that merely start the same, or the
    /// query found inside a longer word.
    Close,
}

const VOWELS: [char; 6] = ['a', 'e', 'i', 'o', 'u', 'y'];

/// Words that join two names in a query and that a book may write otherwise, or not at all.
const JOINING: [&str; 5] = ["and", "by", "de", "et", "par"];

/// One way to read the text of a query.
struct Reading {
    /// The words, initials in a row made one.
    exact: Vec<String>,
    /// The words without any initial, which a book may leave out or spell in full.
    loose: Vec<String>,
}

impl Reading {
    /// `initials` are the words of the text that `undotted_initials` found.
    fn new(text: &str, initials: &HashSet<String>) -> Self {
        let words: Vec<&str> = split(text).collect();
        // The first word joins nothing, it is part of a name: "De Gaulle", "By the Sea". Nor do the
        // initials of "Stevenson, DE", while "AND" is only a loud "and".
        let joins = |(i, w): (usize, &str)| {
            i > 0 && JOINING.contains(&w) && !(w.len() == 2 && w != "by" && initials.contains(w))
        };
        let mut exact = Vec::new();
        let mut from = 0;
        // Initials are joined between the joining words, never across one: "Malcolm X by A. Haley".
        for end in (0..=words.len()).filter(|&i| i == words.len() || joins((i, words[i]))) {
            exact.extend(join_initials(words[from..end].iter().copied()));
            from = end + 1;
        }
        let loose = words
            .iter()
            .enumerate()
            .filter(|&(i, w)| !joins((i, w)) && !is_initial(w) && !initials.contains(*w))
            .map(|(_, w)| (*w).into())
            .collect();
        Self { exact, loose }
    }
}

pub struct Query {
    readings: [Reading; 2],
}

impl Query {
    /// `None` when the text has no word in it, such as "*".
    #[must_use]
    pub fn new(text: &str) -> Option<Self> {
        let initials = undotted_initials(text);
        let readings = spellings(text).map(|s| Reading::new(&s, &initials));
        (!readings[0].exact.is_empty()).then_some(Self { readings })
    }

    /// Whether the query names this book. Neither the order of the words matters, nor which author
    /// holds which one: "Liu Cixin" is also filed as "Cixin Liu", and Kavita splits "Liu, Cixin" into
    /// two people. Without a chapter, only the series is read.
    #[must_use]
    pub fn fit(&self, series: &Series, chapter: Option<&Chapter>) -> Option<Fit> {
        let (title, range) = chapter.map_or(("", ""), |c| (&c.title_name, &c.range));
        let names = [
            series.name.as_str(),
            &series.original_name,
            &series.localized_name,
            title,
            // An untitled book is shown as its series and this number.
            if title.is_empty() { range } else { "" },
        ];
        let title = words(names);
        let every_word_in = |known: &HashSet<String>| {
            self.readings
                .iter()
                .any(|r| r.exact.iter().all(|w| known.contains(w)))
        };
        if every_word_in(&title) {
            return Some(Fit::Title);
        }
        let writers = chapter.map_or(&[][..], |c| &c.writers);
        let people = words(writers.iter().map(|p| p.name.as_str()));
        let mut all = people.clone();
        all.extend(title);
        if every_word_in(&all) {
            return Some(Fit::Author);
        }
        let starts = |w: &String| all.iter().any(|x| x.starts_with(w.as_str()));
        let close = self.readings.iter().any(|r| {
            let joined = r.exact.concat();
            r.exact.iter().all(starts)
                // Only a person has initials to leave out: "The BFG" is not near every "The".
                || (r.loose.iter().any(|w| people.contains(w)) && r.loose.iter().all(starts))
                || names
                    .iter()
                    .any(|n| split(&fold(n)).collect::<String>().contains(&joined))
        });
        close.then_some(Fit::Close)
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

    fn book(series: &str, title: &str, writers: &[&str]) -> (Series, Chapter) {
        let people: Vec<_> = writers.iter().map(|w| json!({"name": w})).collect();
        (
            serde_json::from_value(json!({"id": 1, "name": series})).unwrap(),
            serde_json::from_value(json!({"id": 1, "titleName": title, "writers": people}))
                .unwrap(),
        )
    }

    fn fit(query: &str, series: &str, title: &str, writers: &[&str]) -> Option<Fit> {
        let (s, c) = book(series, title, writers);
        Query::new(query).unwrap().fit(&s, Some(&c))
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
    fn initials_and_apostrophes_are_read_however_they_are_written() {
        for (query, writers) in [
            ("JRR Tolkien", &["J.R.R. Tolkien"][..]),
            ("J.R.R. Tolkien", &["JRR Tolkien"]),
            ("J. R. R. Tolkien", &["Tolkien, J.R.R."]),
            ("George RR Martin", &["George R. R. Martin"]),
            ("JK Rowling", &["J.K. Rowling"]),
            ("MR James", &["M. R. James"]),
            ("Philip Dick", &["Philip K. Dick"]),
            ("O'Brien", &["Tim OBrien"]),
            ("OBrien", &["Tim O'Brien"]),
            (
                "Terry Pratchett and Neil Gaiman",
                &["Terry Pratchett", "Neil Gaiman"],
            ),
            ("Dune by Frank Herbert", &["Frank Herbert"]),
            ("Dune BY Frank Herbert", &["Frank Herbert"]),
            ("Malcolm X by A. Haley", &["Malcolm X", "A. Haley"]),
            ("Stevenson, DE", &["D.E. Stevenson"]),
        ] {
            assert_eq!(
                fit(query, "Dune", "", writers),
                Some(Fit::Author),
                "{query} against {writers:?}"
            );
        }
        // Initials the book leaves out or spells in full are near, not the same: it could be someone else.
        for (query, writer) in [
            ("Philip K. Dick", "Philip Dick"),
            ("J.R.R. Tolkien", "John Ronald Reuel Tolkien"),
            ("J.K. Rowling", "Joanne K. Rowling"),
            ("George R.R. Martin", "George Martin"),
            // Not the joining words "de" and "et".
            ("D.E. Stevenson", "Robert Louis Stevenson"),
            ("E.T. Bell", "Eric Bell"),
            // Beside a word of the title.
            ("Ubik Philip K. Dick", "Philip Dick"),
            // The same without their dots.
            ("JRR Tolkien", "John Ronald Reuel Tolkien"),
            ("jrr tolkien", "John Ronald Reuel Tolkien"),
            ("George RR Martin", "George Martin"),
            ("AC Clarke", "Arthur Charles Clarke"),
            ("MR James", "Montague Rhodes James"),
            ("Stevenson, DE", "Robert Louis Stevenson"),
        ] {
            let got = fit(query, "Ubik", "", &[writer]);
            assert_eq!(got, Some(Fit::Close), "{query} against {writer}");
        }
        // Short words that are not initials still count, and initials alone are near nothing.
        for (query, writer) in [
            ("De Gaulle", "Yvonne Gaulle"),
            ("By Gaulle", "Yvonne Gaulle"),
            ("Ann Leckie", "John Leckie"),
            ("ANN LECKIE", "John Leckie"),
            ("J.K.", "Philip Dick"),
            ("JK", "Philip Dick"),
        ] {
            let got = fit(query, "Ubik", "", &[writer]);
            assert_eq!(got, None, "{query} against {writer}");
        }
    }

    #[test]
    fn a_title_is_found_however_its_file_escapes_or_joins_it() {
        for (query, title) in [
            ("Pride and Prejudice", "Pride &amp; Prejudice"),
            ("Old Mans War", "Old Man&apos;s War"),
            ("And", "And"),
            ("Dr Sleep", "Doctor Sleep"),
            ("Doctor Jekyll and Mister Hyde", "Dr. Jekyll and Mr. Hyde"),
            ("Pride AND Prejudice", "Pride &amp; Prejudice"),
        ] {
            assert_eq!(fit(query, title, "", &[]), Some(Fit::Title), "{query}");
        }
    }

    #[test]
    fn a_book_is_found_by_every_name_of_its_series_and_by_the_number_it_is_shown_with() {
        let s: Series = serde_json::from_value(json!({"id": 1, "name": "Attack on Titan",
            "originalName": "Shingeki no Kyojin", "localizedName": "L'Attaque des Titans"}))
        .unwrap();
        let c: Chapter = serde_json::from_value(json!({"id": 1, "range": "2"})).unwrap();
        for query in ["shingeki", "attaque titans", "Attack on Titan 2"] {
            let fit = Query::new(query).unwrap().fit(&s, Some(&c));
            assert_eq!(fit, Some(Fit::Title), "{query}");
        }
    }

    #[test]
    fn the_start_of_a_word_and_the_middle_of_a_title_are_only_close() {
        for (query, title) in [
            ("abyss", "Le Bleu des abysses"),
            ("starwars", "Star Wars"),
            ("体", "三体"),
        ] {
            assert_eq!(fit(query, title, "", &[]), Some(Fit::Close), "{query}");
        }
        assert!(Fit::Title < Fit::Author && Fit::Author < Fit::Close);
    }

    #[test]
    fn a_short_word_in_a_title_does_not_make_the_rest_of_it_enough() {
        for (query, title) in [
            ("The BFG", "The Grace of Kings"),
            ("Dr No", "North and South"),
            ("Plan B", "Planetfall"),
        ] {
            assert_eq!(fit(query, title, "", &["Ken Liu"]), None, "{query}");
        }
    }

    #[test]
    fn a_text_with_no_word_in_it_is_no_query() {
        for text in ["", "*", "?!", "«»"] {
            assert!(Query::new(text).is_none(), "{text}");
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
