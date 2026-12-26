//! What was sent to which Kindle, so a repeat is not sent by accident: the model reads "try again" as
//! "send it all again" when a book is only slow to arrive. See [`Windows`] for the rule.
//!
//! A send is recorded before Kavita is called and forgotten only when it certainly did not go out.
//! So two calls racing for one book send it once, and a send that may have gone out counts as sent:
//! the person can still ask for another copy, but cannot take back a duplicate.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::metrics::{Metrics, STATE_FAILURES};

/// How long after a send a repeat is held back. Past `explicit` it is an ordinary send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Windows {
    /// No repeat at all, even asked for: the first copy is still on its way.
    pub cooldown: Duration,
    /// Until then, only a repeat the caller marks as one.
    pub explicit: Duration,
}

impl Default for Windows {
    fn default() -> Self {
        Self {
            cooldown: Duration::from_secs(5 * 60),
            explicit: Duration::from_secs(24 * 60 * 60),
        }
    }
}

/// Milliseconds since the epoch: a wall clock, because the record outlives the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct At(u64);

impl At {
    #[must_use]
    pub fn new(t: SystemTime) -> Self {
        let ms = t.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
        Self(u64::try_from(ms).unwrap_or(u64::MAX))
    }

    #[must_use]
    pub fn age(self, now: SystemTime) -> Duration {
        Duration::from_millis(Self::new(now).0.saturating_sub(self.0))
    }
}

/// One book for one Kindle. Kavita's device ids are unique across people, so no profile is needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Parcel {
    pub device: u32,
    pub chapter: u32,
}

/// A repeat that must not be sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refused {
    /// When the last copy was sent.
    pub at: At,
    /// How long until a repeat marked as one is accepted; zero when it already is.
    pub wait: Duration,
}

#[derive(Serialize, Deserialize)]
struct Record {
    #[serde(flatten)]
    parcel: Parcel,
    at: At,
}

/// The default keeps the record in memory only, so a restart forgets it.
#[derive(Default)]
pub struct Sent {
    windows: Windows,
    file: Option<PathBuf>,
    by_parcel: Mutex<HashMap<Parcel, At>>,
}

/// Written whole beside the file, synced, then renamed over it: a crash never leaves half a record.
fn write(file: &Path, map: &HashMap<Parcel, At>) -> std::io::Result<()> {
    let records: Vec<Record> = map
        .iter()
        .map(|(&parcel, &at)| Record { parcel, at })
        .collect();
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(".tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(&serde_json::to_vec(&records)?)?;
    f.sync_all()?;
    std::fs::rename(&tmp, file)
}

impl Sent {
    /// Memory only, so a restart forgets it.
    #[must_use]
    pub fn in_memory(windows: Windows) -> Self {
        Self {
            windows,
            ..Self::default()
        }
    }

    /// Reads the file, or starts it when there is none, and proves it can be written. A damaged file
    /// is logged, counted and started afresh: a repeat may slip through once, which is no reason to
    /// take the whole server down.
    ///
    /// # Errors
    /// The file cannot be read or written: a configuration fault.
    pub fn open(file: PathBuf, windows: Windows, metrics: &Metrics) -> std::io::Result<Self> {
        let records: Vec<Record> = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                metrics.inc(STATE_FAILURES, "sent_file");
                tracing::error!(error = %e, "the sent file is damaged: starting without past sends");
                Vec::new()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        let map = records.into_iter().map(|r| (r.parcel, r.at)).collect();
        write(&file, &map)?;
        Ok(Self {
            windows,
            file: Some(file),
            by_parcel: Mutex::new(map),
        })
    }

    fn refused(&self, at: At, now: SystemTime) -> Refused {
        Refused {
            at,
            wait: self.windows.cooldown.saturating_sub(at.age(now)),
        }
    }

    /// Whether this parcel may be sent now, `again` marking a repeat the person asked for. `Some` is
    /// the send it would repeat.
    ///
    /// # Errors
    /// It was sent too recently.
    pub fn check(
        &self,
        parcel: Parcel,
        again: bool,
        now: SystemTime,
    ) -> Result<Option<At>, Refused> {
        let mut map = self.by_parcel.lock().expect("sent lock");
        map.retain(|_, at| {
            // The clock was set back: a send dated in the future would hold its book until then.
            *at = (*at).min(At::new(now));
            at.age(now) < self.windows.explicit
        });
        let Some(at) = map.get(&parcel).copied() else {
            return Ok(None);
        };
        let refused = self.refused(at, now);
        if again && refused.wait.is_zero() {
            Ok(Some(at))
        } else {
            Err(refused)
        }
    }

    /// Records a send about to happen. `seen` is what [`Sent::check`] answered when the call began.
    ///
    /// # Errors
    /// Another call sent this parcel since then; nothing is recorded.
    pub fn claim(
        &self,
        parcel: Parcel,
        seen: Option<At>,
        now: SystemTime,
    ) -> Result<Claim<'_>, Refused> {
        let mut map = self.by_parcel.lock().expect("sent lock");
        let before = map.get(&parcel).copied();
        if let Some(at) = before.filter(|_| before != seen) {
            return Err(self.refused(at, now));
        }
        let at = At::new(now);
        map.insert(parcel, at);
        Ok(Claim {
            saved: self.save(&map),
            sent: self,
            parcel,
            at,
            before,
        })
    }

    fn save(&self, map: &HashMap<Parcel, At>) -> std::io::Result<()> {
        self.file.as_deref().map_or(Ok(()), |f| write(f, map))
    }
}

/// A recorded send. Dropping it keeps the record.
pub struct Claim<'a> {
    /// Whether the file took the record. If not, it still holds until a restart.
    pub saved: std::io::Result<()>,
    sent: &'a Sent,
    parcel: Parcel,
    at: At,
    before: Option<At>,
}

impl Claim<'_> {
    /// Kavita answered that it did not send: puts back what was known before.
    ///
    /// # Errors
    /// The file could not be written; memory is right all the same.
    pub fn undo(self) -> std::io::Result<()> {
        let mut map = self.sent.by_parcel.lock().expect("sent lock");
        // An explicit repeat may have claimed the parcel meanwhile: that record is not ours to remove.
        if map.get(&self.parcel) == Some(&self.at) {
            match self.before {
                Some(at) => map.insert(self.parcel, at),
                None => map.remove(&self.parcel),
            };
        }
        self.sent.save(&map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOOK: Parcel = Parcel {
        device: 3,
        chapter: 10,
    };
    const OTHER_BOOK: Parcel = Parcel {
        device: 3,
        chapter: 11,
    };
    const OTHER_KINDLE: Parcel = Parcel {
        device: 4,
        chapter: 10,
    };

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_800_000_000 + secs)
    }

    fn temp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("kavita-mcp-sent-{name}-{}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    /// A record holding one send of `BOOK` at `at(0)`.
    fn sent_once() -> Sent {
        let s = Sent::default();
        s.claim(BOOK, None, at(0)).ok().unwrap();
        s
    }

    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;

    #[test]
    fn for_five_minutes_a_repeat_is_refused_even_asked_for() {
        let s = sent_once();
        for again in [false, true] {
            let refused = s.check(BOOK, again, at(5 * MINUTE - 1)).unwrap_err();
            assert_eq!(refused.at, At::new(at(0)));
            assert_eq!(refused.wait, Duration::from_secs(1), "again: {again}");
        }
    }

    #[test]
    fn from_five_minutes_to_a_day_only_a_marked_repeat_passes() {
        let s = sent_once();
        for secs in [5 * MINUTE, 24 * HOUR - 1] {
            let refused = s.check(BOOK, false, at(secs)).unwrap_err();
            assert_eq!(refused.wait, Duration::ZERO, "{secs} s");
            assert_eq!(s.check(BOOK, true, at(secs)), Ok(Some(At::new(at(0)))));
        }
    }

    #[test]
    fn after_a_day_it_is_an_ordinary_send() {
        assert_eq!(sent_once().check(BOOK, false, at(24 * HOUR)), Ok(None));
    }

    #[test]
    fn the_windows_are_the_configured_ones() {
        let s = Sent::in_memory(Windows {
            cooldown: Duration::from_secs(10),
            explicit: Duration::from_secs(20),
        });
        s.claim(BOOK, None, at(0)).ok().unwrap();
        assert!(s.check(BOOK, true, at(9)).is_err());
        assert!(s.check(BOOK, true, at(10)).is_ok());
        assert!(s.check(BOOK, false, at(19)).is_err());
        assert_eq!(s.check(BOOK, false, at(20)), Ok(None));
    }

    #[test]
    fn another_book_or_another_kindle_is_not_a_repeat() {
        let s = sent_once();
        assert_eq!(s.check(OTHER_BOOK, false, at(1)), Ok(None));
        assert_eq!(s.check(OTHER_KINDLE, false, at(1)), Ok(None));
    }

    #[test]
    fn of_two_calls_that_saw_the_same_state_only_one_claims() {
        let s = sent_once();
        let late = s.claim(BOOK, None, at(1)).err().unwrap();
        assert_eq!(late.at, At::new(at(0)));
        assert_eq!(late.wait, Duration::from_secs(5 * MINUTE - 1));
        // The same for two marked repeats of that send.
        let seen = s.check(BOOK, true, at(HOUR)).unwrap();
        assert!(s.claim(BOOK, seen, at(HOUR)).is_ok());
        let late = s.claim(BOOK, seen, at(HOUR + 1)).err().unwrap();
        assert_eq!(late.at, At::new(at(HOUR)));
    }

    #[test]
    fn undo_restores_what_was_known_before() {
        let s = Sent::default();
        s.claim(BOOK, None, at(0)).ok().unwrap().undo().unwrap();
        assert_eq!(s.check(BOOK, false, at(1)), Ok(None));

        let s = sent_once();
        let seen = s.check(BOOK, true, at(HOUR)).unwrap();
        s.claim(BOOK, seen, at(HOUR)).ok().unwrap().undo().unwrap();
        assert_eq!(s.check(BOOK, true, at(HOUR + 1)), Ok(Some(At::new(at(0)))));
    }

    #[test]
    fn undo_leaves_a_later_repeats_record_alone() {
        let s = Sent::default();
        let first = s.claim(BOOK, None, at(0)).ok().unwrap();
        let seen = s.check(BOOK, true, at(HOUR)).unwrap();
        s.claim(BOOK, seen, at(HOUR)).ok().unwrap();
        first.undo().unwrap();
        let refused = s.check(BOOK, false, at(HOUR + 1)).unwrap_err();
        assert_eq!(refused.at, At::new(at(HOUR)));
    }

    #[test]
    fn a_restart_remembers_a_send_and_forgets_an_undone_one() {
        let file = temp("restart");
        let s = Sent::open(file.clone(), Windows::default(), &Metrics::new()).unwrap();
        s.claim(BOOK, None, at(0)).ok().unwrap().saved.unwrap();
        let failed = s.claim(OTHER_BOOK, None, at(0)).ok().unwrap();
        failed.undo().unwrap();
        drop(s);
        let s = Sent::open(file, Windows::default(), &Metrics::new()).unwrap();
        assert_eq!(s.check(BOOK, false, at(1)).unwrap_err().at, At::new(at(0)));
        assert_eq!(s.check(OTHER_BOOK, false, at(1)), Ok(None));
    }

    #[test]
    fn a_damaged_file_is_counted_and_started_afresh() {
        let (file, m) = (temp("damaged"), Metrics::new());
        std::fs::write(&file, "").unwrap();
        let s = Sent::open(file, Windows::default(), &m).unwrap();
        assert_eq!(s.check(BOOK, false, at(0)), Ok(None));
        assert!(m
            .render()
            .contains("kavita_mcp_state_failures_total{kind=\"sent_file\"} 1"));
    }

    #[test]
    fn a_file_that_cannot_be_written_is_an_error() {
        let no_dir = temp("no-dir").join("sent.json");
        assert!(Sent::open(no_dir, Windows::default(), &Metrics::new()).is_err());
    }

    #[test]
    fn a_clock_set_back_does_not_hold_a_book_past_the_cooldown() {
        let s = Sent::default();
        s.claim(BOOK, None, at(24 * HOUR)).ok().unwrap();
        assert!(s.check(BOOK, true, at(0)).is_err());
        assert!(s.check(BOOK, true, at(5 * MINUTE)).is_ok());
    }
}
