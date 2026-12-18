//! The sessions of this computer that ended while they were hidden.
//!
//! A hidden mark goes when its session ends: there is no session left to
//! show again. It does not vanish, though. What was recorded about the
//! session while it lived (lines of the call history, alerts in the ledger,
//! the record the engine may still hold) outlives it, and none of that was
//! shown to an outside caller while the session was hidden. So the mark
//! **becomes** an entry here: which session, and when it ended (the moment
//! its mark was forgotten). Whoever judges what an outside caller may see
//! treats what was recorded about that session up to that moment exactly as
//! it did while the session was hidden.
//!
//! The address stays that session's until another session is made under it
//! (the engine's state was wiped and its addresses start anew). Until
//! then, whatever is still recorded about the address after the end is
//! about what the engine holds of the ended session (a call that was
//! answered "not running any more", say), and is kept out of sight like
//! the rest. The moment another session is made under the address is
//! written into the entry ([`Store::note_address_taken`]): what is
//! recorded from then on is about that other session, and the entry says
//! nothing about it ([`EndedHidden::covers`]).
//!
//! The only way an entry is made is [`Store::forget_ended_mark`], the one
//! operation that forgets the mark of an ended session.
//!
//! An entry is dropped ([`Store::prune_ended_hidden`]) when nothing about
//! its session can be shown any more. Its age is counted from the last
//! moment something it covers can have been recorded, never from the end
//! alone ([`EndedHidden::last_covering`]): a call is written down about an
//! address for as long as the engine holds something under it (a call
//! aimed at the record of the ended session is answered "not running any
//! more", and leaves a line that is kept for as long as any other). The
//! entry goes when that moment is longer ago than the ledger and the
//! history keep their entries (and a day more, see [`SLACK_DAYS`]). On a
//! computer that is joined to a main one, "as long as they are kept" is
//! the longest the main computer ever said ([`Store::note_main_keeps`]):
//! the ledger and the history outside callers read are the main
//! computer's.

use crate::error::Result;
use crate::marks::Mark;
use crate::{Store, fsio};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub(crate) const ENDED_HIDDEN_FILE: &str = "ended-hidden.json";

/// How many days longer than the ledger and the history keep their entries
/// an entry here is kept. What an entry keeps out of sight is deleted by a
/// round that runs once an hour, and for a session of a joined computer by
/// the round of another computer (the main one, which keeps the ledger and
/// the history outside callers read): the entry must still be there when
/// that round is late. The same round is what says that the engine still
/// holds something of a session ([`EndedHidden::held_at`]): what it says is
/// up to an hour old too.
const SLACK_DAYS: u32 = 1;

/// A session that ended while it was hidden.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndedHidden {
    /// The session's id as its hidden mark was kept: its address, or
    /// `<host>/<address>` with this computer's name.
    pub session: String,
    /// When it ended: the moment its hidden mark was forgotten.
    pub ended_at: DateTime<Utc>,
    /// When another session was made under its address, once that is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken_at: Option<DateTime<Utc>>,
    /// The last round of [`Store::prune_ended_hidden`] in which the engine
    /// still held something of the session (or could not be asked): until
    /// then a call could be aimed at what it held, and be written down.
    /// `None` when no round ever found anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_at: Option<DateTime<Utc>>,
}

impl EndedHidden {
    /// The entry of `session`, which ended hidden at `ended_at`: no other
    /// session is known under its address, and no round has looked yet.
    pub fn new(session: impl Into<String>, ended_at: DateTime<Utc>) -> EndedHidden {
        EndedHidden { session: session.into(), ended_at, taken_at: None, held_at: None }
    }

    /// The last moment something this entry covers can have been recorded:
    /// the session's end, the moment another session was made under its
    /// address, or the last round in which the engine still held something
    /// of it, whichever is the latest. The entry's age is counted from
    /// here.
    pub fn last_covering(&self) -> DateTime<Utc> {
        [self.taken_at, self.held_at].into_iter().flatten().fold(self.ended_at, DateTime::max)
    }

    /// Whether what was recorded at the moment `at` about this entry's
    /// address is about the session that ended hidden: it was recorded up
    /// to the session's end, or before another session was made under the
    /// address (as long as none is known, everything is).
    pub fn covers(&self, at: DateTime<Utc>) -> bool {
        at <= self.ended_at || self.taken_at.is_none_or(|taken| at < taken)
    }
}

/// What this computer's files say right now about which of its sessions an
/// outside caller must not be shown: the ones that carry the hidden mark,
/// and the ones that ended hidden.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HiddenNow {
    /// The ids of the sessions that carry the hidden mark.
    pub marked: BTreeSet<String>,
    /// The sessions that ended hidden, oldest entry first.
    pub ended: Vec<EndedHidden>,
}

#[derive(Default, Serialize, Deserialize)]
struct EndedFile {
    #[serde(default)]
    sessions: Vec<EndedHidden>,
    /// The longest time, in days, a main computer ever said that it keeps
    /// its ledger or its history ([`Store::note_main_keeps`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    main_keeps_days: Option<u32>,
}

#[cfg(test)]
thread_local! {
    /// Test hook: what happens between the two reads of [`Store::hidden_now`]
    /// on this thread, once.
    pub(crate) static BETWEEN_THE_READS: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

impl Store {
    /// The sessions that ended hidden, oldest entry first.
    pub fn ended_hidden(&self) -> Result<Vec<EndedHidden>> {
        let file: EndedFile = fsio::read_json(&self.data_file(ENDED_HIDDEN_FILE))?;
        Ok(file.sessions)
    }

    /// The hidden marks and the sessions that ended hidden, read so that a
    /// session whose mark is being forgotten at this moment is in one of
    /// the two: the marks are read first. ([`Store::forget_ended_mark`]
    /// writes the entry before it takes the mark off; read the other way
    /// round, a session could be missing from both.)
    pub fn hidden_now(&self) -> Result<HiddenNow> {
        let marked = self.marked(Mark::Hidden)?;
        #[cfg(test)]
        if let Some(meanwhile) = BETWEEN_THE_READS.take() {
            meanwhile();
        }
        let ended = self.ended_hidden()?;
        Ok(HiddenNow { marked, ended })
    }

    /// Write down that `session` ended hidden at `now`. An entry of the
    /// same id is replaced, and the later end stays: the address is that
    /// session's again, and no other session is known under it. Only call
    /// this while holding the lock.
    pub(crate) fn note_ended_hidden(&self, session: &str, now: DateTime<Utc>) -> Result<()> {
        let path = self.data_file(ENDED_HIDDEN_FILE);
        let mut file: EndedFile = fsio::read_json(&path)?;
        let before = file.sessions.iter().filter(|ended| ended.session == session);
        let ended_at = before.map(|ended| ended.ended_at).fold(now, DateTime::max);
        file.sessions.retain(|ended| ended.session != session);
        file.sessions.push(EndedHidden::new(session, ended_at));
        fsio::write_json(&path, &file)
    }

    /// Write down that another session was made at `at` under the address
    /// of `session` (the id as its entry carries it), which ended hidden.
    /// Returns whether that was news: an entry that already says when its
    /// address was taken keeps what it says, and a session without an
    /// entry gets none.
    pub fn note_address_taken(&self, session: &str, at: DateTime<Utc>) -> Result<bool> {
        let _lock = self.lock()?;
        let path = self.data_file(ENDED_HIDDEN_FILE);
        let mut file: EndedFile = fsio::read_json(&path)?;
        let open = |ended: &&mut EndedHidden| ended.session == session && ended.taken_at.is_none();
        let Some(ended) = file.sessions.iter_mut().find(open) else { return Ok(false) };
        ended.taken_at = Some(at);
        fsio::write_json(&path, &file)?;
        Ok(true)
    }

    /// Remember that the main computer this one is joined to keeps its
    /// ledger or its history `days` days: what the entries here keep out
    /// of sight is in the main computer's files, and is kept as long as
    /// that computer keeps them. Only the largest number ever said is
    /// remembered. Returns whether that was news.
    ///
    /// The main computer says its number with every question, and it is
    /// almost never news: then nothing is written and nobody is waited for
    /// (the file is read without the lock; a stored file is replaced
    /// whole, never changed in place).
    pub fn note_main_keeps(&self, days: u32) -> Result<bool> {
        let path = self.data_file(ENDED_HIDDEN_FILE);
        let known = |file: &EndedFile| file.main_keeps_days.is_some_and(|known| known >= days);
        if known(&fsio::read_json(&path)?) {
            return Ok(false);
        }
        let _lock = self.lock()?;
        // (Somebody may have written a larger number meanwhile.)
        let mut file: EndedFile = fsio::read_json(&path)?;
        if known(&file) {
            return Ok(false);
        }
        file.main_keeps_days = Some(days);
        fsio::write_json(&path, &file)?;
        Ok(true)
    }

    /// Write down that at `now` the engine still holds something of the
    /// sessions `held` (their ids as the entries carry them), and drop no
    /// entry. For whoever knows that just now and may not drop: a round
    /// that could not delete the old history, and whoever is about to
    /// remove what the engine holds (a call can have been aimed at it until
    /// that moment).
    pub fn note_held(&self, now: DateTime<Utc>, held: &BTreeSet<String>) -> Result<()> {
        let _lock = self.lock()?;
        let path = self.data_file(ENDED_HIDDEN_FILE);
        let mut file: EndedFile = fsio::read_json(&path)?;
        let before = file.sessions.clone();
        stamp_held(&mut file.sessions, now, held);
        if file.sessions != before {
            fsio::write_json(&path, &file)?;
        }
        Ok(())
    }

    /// One round over the entries: say which sessions the engine still
    /// holds something of, and drop the entries nothing can be shown of any
    /// more. Returns how many were dropped.
    ///
    /// `held` are the ids (as the entries carry them) of the sessions the
    /// engine still holds something of, or all of them when the engine
    /// could not be asked. Their entries are given `now` as the last moment
    /// that was so ([`EndedHidden::held_at`]), and stay.
    ///
    /// An entry goes when the last moment it can cover anything
    /// ([`EndedHidden::last_covering`]) is longer ago at `now` than the
    /// longest of the times the alert ledger and the call history keep
    /// their entries (this computer's own two, and what a main computer
    /// said: [`Store::note_main_keeps`]), and [`SLACK_DAYS`] more.
    /// Settings that cannot be read drop nothing.
    pub fn prune_ended_hidden(&self, now: DateTime<Utc>, held: &BTreeSet<String>) -> Result<usize> {
        let own = self.settings().ok();
        let own = own.map(|settings| settings.alerts.retention_days.max(settings.history.retention_days));
        let _lock = self.lock()?;
        let path = self.data_file(ENDED_HIDDEN_FILE);
        let mut file: EndedFile = fsio::read_json(&path)?;
        let before = file.sessions.clone();
        stamp_held(&mut file.sessions, now, held);
        if let Some(own) = own {
            let keep_days = own.max(file.main_keeps_days.unwrap_or(0));
            let oldest_kept = fsio::days_before(now, keep_days.saturating_add(SLACK_DAYS));
            file.sessions.retain(|ended| ended.last_covering() >= oldest_kept);
        }
        if file.sessions != before {
            fsio::write_json(&path, &file)?;
        }
        Ok(before.len() - file.sessions.len())
    }
}

/// Give the entries of the sessions `held` the moment `now` as the last
/// one at which the engine still held something of them
/// ([`EndedHidden::held_at`]). A clock that went back moves no moment back.
fn stamp_held(sessions: &mut [EndedHidden], now: DateTime<Utc>, held: &BTreeSet<String>) {
    for ended in sessions.iter_mut().filter(|ended| held.contains(&ended.session)) {
        ended.held_at = Some(ended.held_at.map_or(now, |earlier| earlier.max(now)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Scratch, at};

    fn ended(store: &Store) -> Vec<(String, DateTime<Utc>)> {
        store.ended_hidden().unwrap().into_iter().map(|ended| (ended.session, ended.ended_at)).collect()
    }

    fn ids(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    #[test]
    fn the_hidden_mark_of_an_ended_session_becomes_an_entry_with_the_moment_it_ended() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.set_mark(Mark::Hidden, "t5").unwrap();
        store.set_mark(Mark::Hidden, "box/t9").unwrap();
        assert!(ended(&store).is_empty(), "a hidden session that runs is no entry");

        let end = at("2026-03-01T10:00:00Z");
        assert!(store.forget_ended_mark(Mark::Hidden, "t5", end).unwrap());
        assert_eq!(store.marked(Mark::Hidden).unwrap(), ids(&["box/t9"]), "the mark itself goes");
        assert_eq!(ended(&store), [("t5".to_string(), end)]);
        // The id is kept the way the mark was spelled.
        let later = at("2026-03-01T10:05:00Z");
        assert!(store.forget_ended_mark(Mark::Hidden, "box/t9", later).unwrap());
        assert_eq!(ended(&store), [("t5".to_string(), end), ("box/t9".to_string(), later)]);
        // Another store on the same folders (the service started anew) reads the same.
        assert_eq!(ended(&scratch.store()).len(), 2);
        assert!(store.marked(Mark::Hidden).unwrap().is_empty());
    }

    #[test]
    fn the_mute_mark_of_an_ended_session_just_goes() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.set_mark(Mark::Muted, "t5").unwrap();
        assert!(store.forget_ended_mark(Mark::Muted, "t5", at("2026-03-01T10:00:00Z")).unwrap());
        assert!(store.marked(Mark::Muted).unwrap().is_empty());
        assert!(ended(&store).is_empty(), "only a hidden mark leaves an entry");
    }

    #[test]
    fn a_mark_that_is_not_there_leaves_no_entry() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.set_mark(Mark::Muted, "t5").unwrap();
        // Never hidden (only muted), or forgotten already by the other round.
        assert!(!store.forget_ended_mark(Mark::Hidden, "t5", at("2026-03-01T10:00:00Z")).unwrap());
        assert!(ended(&store).is_empty(), "a session that was not hidden when it ended is no entry");
        // Shown again by a person, and ended after that: no entry either.
        store.set_mark(Mark::Hidden, "t6").unwrap();
        assert!(store.clear_mark(Mark::Hidden, "t6").unwrap());
        assert!(!store.forget_ended_mark(Mark::Hidden, "t6", at("2026-03-01T10:00:00Z")).unwrap());
        assert!(ended(&store).is_empty());
    }

    #[test]
    fn an_address_that_ends_hidden_again_keeps_one_entry_with_the_later_end() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let (first, second) = (at("2026-03-01T10:00:00Z"), at("2026-03-05T10:00:00Z"));
        for end in [second, first] {
            store.set_mark(Mark::Hidden, "t5").unwrap();
            store.forget_ended_mark(Mark::Hidden, "t5", end).unwrap();
        }
        assert_eq!(ended(&store), [("t5".to_string(), second)], "a clock that went back shortens nothing");
    }

    #[test]
    fn an_entry_covers_what_was_recorded_until_another_session_is_made_under_its_address() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.set_mark(Mark::Hidden, "t5").unwrap();
        store.forget_ended_mark(Mark::Hidden, "t5", at("2026-03-01T10:00:00Z")).unwrap();
        let entry = |store: &Store| store.ended_hidden().unwrap().remove(0);
        // Nothing else is known under the address: all that is recorded
        // about it is this session's, also after its end (a call that was
        // answered "not running any more").
        for moment in ["2026-03-01T09:00:00Z", "2026-03-01T10:00:00Z", "2026-03-09T10:00:00Z"] {
            assert!(entry(&store).covers(at(moment)), "{moment}");
        }
        let on_disk = std::fs::read_to_string(store.data_dir().join(ENDED_HIDDEN_FILE)).unwrap();
        assert!(!on_disk.contains("taken_at"), "{on_disk}");

        // Another session was made under the address two days later.
        let taken = at("2026-03-03T10:00:00Z");
        assert!(store.note_address_taken("t5", taken).unwrap());
        assert_eq!(scratch.store().ended_hidden().unwrap()[0].taken_at, Some(taken));
        for (moment, covered) in [
            ("2026-03-01T10:00:00Z", true),
            ("2026-03-03T09:59:59Z", true),
            ("2026-03-03T10:00:00Z", false),
            ("2026-03-09T10:00:00Z", false),
        ] {
            assert_eq!(entry(&store).covers(at(moment)), covered, "{moment}");
        }
        // Said once: what is seen of that other session later changes nothing.
        assert!(!store.note_address_taken("t5", at("2026-03-04T10:00:00Z")).unwrap());
        assert_eq!(entry(&store).taken_at, Some(taken));
        // A session without an entry gets none.
        assert!(!store.note_address_taken("t6", taken).unwrap());
        assert_eq!(store.ended_hidden().unwrap().len(), 1);

        // A clock that put the other session before the end: up to the end
        // everything is still the hidden session's.
        let early = EndedHidden { taken_at: Some(at("2026-03-01T09:00:00Z")), ..entry(&store) };
        assert!(early.covers(at("2026-03-01T10:00:00Z")) && !early.covers(at("2026-03-01T10:00:01Z")));

        // The address ends hidden again: it is that session's from then on.
        store.set_mark(Mark::Hidden, "t5").unwrap();
        store.forget_ended_mark(Mark::Hidden, "t5", at("2026-03-05T10:00:00Z")).unwrap();
        assert_eq!((entry(&store).ended_at, entry(&store).taken_at), (at("2026-03-05T10:00:00Z"), None));
    }

    #[test]
    fn an_entry_written_before_it_could_say_when_its_address_was_taken_still_reads() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let path = store.data_dir().join(ENDED_HIDDEN_FILE);
        let text = "{\"sessions\": [{\"session\": \"t5\", \"ended_at\": \"2026-03-01T10:00:00Z\"}]}";
        std::fs::write(&path, text).unwrap();
        let ended = EndedHidden::new("t5", at("2026-03-01T10:00:00Z"));
        assert_eq!((ended.taken_at, ended.held_at), (None, None));
        assert_eq!(store.ended_hidden().unwrap(), [ended]);
        // And what a round writes of such an entry says no more than there is to say.
        assert_eq!(store.prune_ended_hidden(at("2026-03-02T10:00:00Z"), &BTreeSet::new()).unwrap(), 0);
        store.set_mark(Mark::Hidden, "t6").unwrap();
        store.forget_ended_mark(Mark::Hidden, "t6", at("2026-03-02T10:00:00Z")).unwrap();
        let on_disk = std::fs::read_to_string(&path).unwrap();
        for field in ["taken_at", "held_at", "main_keeps_days"] {
            assert!(!on_disk.contains(field), "{field}: {on_disk}");
        }
    }

    #[test]
    fn the_entry_is_on_disk_before_the_mark_goes() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.set_mark(Mark::Hidden, "t5").unwrap();
        // The process dies between the two files: after the first is replaced,
        // before the second is.
        fsio::CRASH_AT_WRITE.set(2);
        assert!(store.forget_ended_mark(Mark::Hidden, "t5", at("2026-03-01T10:00:00Z")).is_err());
        let now = scratch.store().hidden_now().unwrap();
        assert_eq!(now.marked, ids(&["t5"]), "hidden for as long as nothing says that it ended");
        assert_eq!(now.ended.len(), 1, "and never in neither of the two files");
        // The next round forgets the mark, and the entry carries that moment.
        let end = at("2026-03-01T10:00:30Z");
        assert!(store.forget_ended_mark(Mark::Hidden, "t5", end).unwrap());
        assert_eq!(
            (store.marked(Mark::Hidden).unwrap().len(), ended(&store)),
            (0, vec![("t5".to_string(), end)])
        );
    }

    #[test]
    fn a_session_whose_mark_is_forgotten_between_the_two_reads_is_in_one_of_them() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.set_mark(Mark::Hidden, "t5").unwrap();
        let other = scratch.store();
        BETWEEN_THE_READS.set(Some(Box::new(move || {
            other.forget_ended_mark(Mark::Hidden, "t5", at("2026-03-01T10:00:00Z")).unwrap();
        })));
        let now = store.hidden_now().unwrap();
        assert!(
            now.marked.contains("t5") || now.ended.iter().any(|ended| ended.session == "t5"),
            "the session is hidden or ended hidden, whenever its mark is forgotten: {now:?}"
        );
        assert!(store.marked(Mark::Hidden).unwrap().is_empty(), "the mark was forgotten meanwhile");
    }

    #[test]
    fn an_entry_is_dropped_when_it_is_older_than_the_ledger_and_the_history_keep_entries_and_a_day() {
        let scratch = Scratch::new();
        let store = scratch.store();
        // The ledger keeps 7 days, the history 20: an entry lives 20 days and one more.
        store
            .update_settings(|settings| {
                settings.alerts.retention_days = 7;
                settings.history.retention_days = 20;
            })
            .unwrap();
        for (session, end) in [("t1", "2026-03-01T09:59:59Z"), ("t2", "2026-03-01T10:00:00Z")] {
            store.set_mark(Mark::Hidden, session).unwrap();
            store.forget_ended_mark(Mark::Hidden, session, at(end)).unwrap();
        }
        let names = |store: &Store| -> Vec<String> {
            store.ended_hidden().unwrap().into_iter().map(|ended| ended.session).collect()
        };
        let nothing = BTreeSet::new();
        // 20 days after the first: neither is old enough.
        assert_eq!(store.prune_ended_hidden(at("2026-03-21T10:00:00Z"), &nothing).unwrap(), 0);
        assert_eq!(names(&store), ["t1", "t2"]);
        // 21 days to the second after the second: the first is one second older than that.
        assert_eq!(store.prune_ended_hidden(at("2026-03-22T10:00:00Z"), &nothing).unwrap(), 1);
        assert_eq!(names(&scratch.store()), ["t2"], "exactly 21 days old: still kept");
        assert_eq!(store.prune_ended_hidden(at("2026-03-22T10:00:00Z"), &nothing).unwrap(), 0);
        assert_eq!(store.prune_ended_hidden(at("2026-03-22T10:00:01Z"), &nothing).unwrap(), 1);
        assert!(names(&store).is_empty());
    }

    #[test]
    fn an_entry_is_aged_from_the_last_round_in_which_the_engine_still_held_something_of_its_session() {
        let scratch = Scratch::new();
        let store = scratch.store();
        for session in ["t1", "box/t2"] {
            store.set_mark(Mark::Hidden, session).unwrap();
            store.forget_ended_mark(Mark::Hidden, session, at("2026-03-01T10:00:00Z")).unwrap();
        }
        let held_at = |store: &Store, session: &str| {
            store.ended_hidden().unwrap().into_iter().find(|ended| ended.session == session).unwrap().held_at
        };
        // A round ten days on: the engine holds something of one of the two.
        let ten_days_on = at("2026-03-11T10:00:00Z");
        assert_eq!(store.prune_ended_hidden(ten_days_on, &ids(&["box/t2"])).unwrap(), 0);
        assert_eq!((held_at(&store, "t1"), held_at(&store, "box/t2")), (None, Some(ten_days_on)));
        // A clock that went back shortens nothing.
        assert_eq!(store.prune_ended_hidden(at("2026-03-05T10:00:00Z"), &ids(&["box/t2"])).unwrap(), 0);
        assert_eq!(held_at(&scratch.store(), "box/t2"), Some(ten_days_on));

        // A year on it still does: that entry stays however old, the other went long ago.
        let a_year_on = at("2027-03-01T10:00:00Z");
        assert_eq!(store.prune_ended_hidden(a_year_on, &ids(&["box/t2"])).unwrap(), 1);
        assert_eq!(ended(&store), [("box/t2".to_string(), at("2026-03-01T10:00:00Z"))]);
        assert_eq!(held_at(&store, "box/t2"), Some(a_year_on));
        // The engine holds nothing of it any more. A call may have been
        // aimed at what it held up to that last round, and its line is kept
        // 30 days: the entry is 30 days and one more old only then.
        let nothing = BTreeSet::new();
        for (now, dropped) in [
            ("2027-03-01T10:00:00Z", 0),
            ("2027-03-31T10:00:00Z", 0),
            ("2027-04-01T10:00:00Z", 0),
            ("2027-04-01T10:00:01Z", 1),
        ] {
            assert_eq!(store.prune_ended_hidden(at(now), &nothing).unwrap(), dropped, "{now}");
        }
        assert!(ended(&store).is_empty());
    }

    #[test]
    fn what_the_engine_still_holds_can_be_written_down_without_dropping_anything() {
        let scratch = Scratch::new();
        let store = scratch.store();
        for session in ["t1", "t2"] {
            store.set_mark(Mark::Hidden, session).unwrap();
            store.forget_ended_mark(Mark::Hidden, session, at("2026-03-01T10:00:00Z")).unwrap();
        }
        let held_at = |store: &Store| -> Vec<Option<DateTime<Utc>>> {
            store.ended_hidden().unwrap().into_iter().map(|ended| ended.held_at).collect()
        };
        // A year on: both are old enough to go, and neither goes here.
        let a_year_on = at("2027-03-01T10:00:00Z");
        store.note_held(a_year_on, &ids(&["t2", "t9"])).unwrap();
        assert_eq!(
            held_at(&scratch.store()),
            [None, Some(a_year_on)],
            "only the one that is held, and no new entry"
        );
        // A clock that went back moves nothing back.
        store.note_held(at("2026-06-01T10:00:00Z"), &ids(&["t2"])).unwrap();
        assert_eq!(held_at(&store), [None, Some(a_year_on)]);
        // The next round drops by what was written down.
        assert_eq!(store.prune_ended_hidden(a_year_on, &BTreeSet::new()).unwrap(), 1);
        assert_eq!(ended(&store), [("t2".to_string(), at("2026-03-01T10:00:00Z"))]);
    }

    #[test]
    fn an_entry_whose_address_was_taken_is_aged_from_that_moment() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.set_mark(Mark::Hidden, "t5").unwrap();
        store.forget_ended_mark(Mark::Hidden, "t5", at("2026-03-01T10:00:00Z")).unwrap();
        // Ten days after the end another session was made under the address:
        // up to then the entry covered whatever was recorded about it.
        assert!(store.note_address_taken("t5", at("2026-03-11T10:00:00Z")).unwrap());
        let entry = store.ended_hidden().unwrap().remove(0);
        assert_eq!(entry.last_covering(), at("2026-03-11T10:00:00Z"));
        let nothing = BTreeSet::new();
        for (now, dropped) in [
            // 31 days and a second after the end: by the end alone it would go.
            ("2026-04-01T10:00:01Z", 0),
            ("2026-04-11T10:00:00Z", 0),
            ("2026-04-11T10:00:01Z", 1),
        ] {
            assert_eq!(store.prune_ended_hidden(at(now), &nothing).unwrap(), dropped, "{now}");
        }
    }

    #[test]
    fn the_last_moment_an_entry_can_cover_is_the_latest_of_what_it_says() {
        let moment = |day: u32| at(&format!("2026-03-{day:02}T10:00:00Z"));
        let entry = EndedHidden::new("t5", moment(5));
        assert_eq!(entry.last_covering(), moment(5));
        let taken = EndedHidden { taken_at: Some(moment(9)), ..entry.clone() };
        assert_eq!(taken.last_covering(), moment(9));
        let held = EndedHidden { held_at: Some(moment(12)), ..taken.clone() };
        assert_eq!(held.last_covering(), moment(12));
        // Clocks that went back: never earlier than the end.
        let early = EndedHidden { taken_at: Some(moment(2)), held_at: Some(moment(3)), ..entry };
        assert_eq!(early.last_covering(), moment(5));
    }

    #[test]
    fn a_joined_computer_keeps_its_entries_for_as_long_as_the_main_computer_keeps_its_files() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.set_mark(Mark::Hidden, "t5").unwrap();
        store.forget_ended_mark(Mark::Hidden, "t5", at("2026-03-01T10:00:00Z")).unwrap();
        // The main computer keeps its history 90 days; this computer its own 30.
        assert!(store.note_main_keeps(90).unwrap());
        assert!(!store.note_main_keeps(90).unwrap(), "said already");
        // A main computer that keeps less says nothing new: the largest number stays.
        assert!(!scratch.store().note_main_keeps(7).unwrap());
        let nothing = BTreeSet::new();
        for (now, dropped) in [
            // 31 days and a second: by this computer's own settings it would go.
            ("2026-04-01T10:00:01Z", 0),
            // 90 days and one more.
            ("2026-05-31T10:00:00Z", 0),
            ("2026-05-31T10:00:01Z", 1),
        ] {
            assert_eq!(store.prune_ended_hidden(at(now), &nothing).unwrap(), dropped, "{now}");
        }
        // The number outlives the entries, and a later entry is kept by it too.
        store.set_mark(Mark::Hidden, "t6").unwrap();
        store.forget_ended_mark(Mark::Hidden, "t6", at("2026-06-01T10:00:00Z")).unwrap();
        assert_eq!(store.prune_ended_hidden(at("2026-08-30T10:00:00Z"), &nothing).unwrap(), 0);
        assert!(store.note_main_keeps(120).unwrap(), "a longer time is news");
        assert_eq!(store.prune_ended_hidden(at("2026-09-30T10:00:00Z"), &nothing).unwrap(), 0);
        assert_eq!(store.prune_ended_hidden(at("2026-09-30T10:00:01Z"), &nothing).unwrap(), 1);
    }

    /// The main computer says its number with every question it asks: an
    /// answer must not wait for whoever is changing the stored files.
    #[test]
    fn a_number_that_is_not_news_waits_for_nobody() {
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let scratch = Scratch::new();
        let store = scratch.store();
        assert!(store.note_main_keeps(90).unwrap());
        // Somebody is in the middle of a change to the stored files.
        let held = store.lock().unwrap();
        let (said, heard) = channel();
        let asked = store.clone();
        std::thread::spawn(move || {
            let _ = said.send((asked.note_main_keeps(90), asked.note_main_keeps(30)));
        });
        let answers = heard.recv_timeout(Duration::from_secs(10)).expect("the answer waits for the lock");
        assert!(matches!(answers, (Ok(false), Ok(false))), "{answers:?}");

        // A larger number is news, and waits its turn. Whoever holds the
        // lock writes a larger one still: when its turn comes the first is
        // not news any more, and does not replace it.
        let (said, heard) = channel();
        let asked = store.clone();
        std::thread::spawn(move || {
            let _ = said.send(asked.note_main_keeps(100));
        });
        assert!(heard.recv_timeout(Duration::from_millis(300)).is_err(), "news waits for the lock");
        let path = store.data_dir().join(ENDED_HIDDEN_FILE);
        let mut file: EndedFile = fsio::read_json(&path).unwrap();
        file.main_keeps_days = Some(120);
        fsio::write_json(&path, &file).unwrap();
        drop(held);
        let answer = heard.recv_timeout(Duration::from_secs(10)).expect("its turn comes");
        assert!(matches!(answer, Ok(false)), "{answer:?}");
        assert!(!store.note_main_keeps(120).unwrap(), "120 is what is remembered");
        assert!(store.note_main_keeps(121).unwrap());
    }

    #[test]
    fn a_main_computer_that_keeps_less_shortens_nothing() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.set_mark(Mark::Hidden, "t5").unwrap();
        store.forget_ended_mark(Mark::Hidden, "t5", at("2026-03-01T10:00:00Z")).unwrap();
        assert!(store.note_main_keeps(7).unwrap());
        // This computer's own 30 days and one more still hold.
        let nothing = BTreeSet::new();
        assert_eq!(store.prune_ended_hidden(at("2026-04-01T10:00:00Z"), &nothing).unwrap(), 0);
        assert_eq!(store.prune_ended_hidden(at("2026-04-01T10:00:01Z"), &nothing).unwrap(), 1);
    }

    #[test]
    fn what_several_threads_write_about_sessions_that_ended_hidden_is_never_lost() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let end = at("2026-03-01T10:00:00Z");
        let taken = at("2026-03-01T10:00:01Z");
        let workers: Vec<_> = (0..6u32)
            .map(|worker| {
                let store = store.clone();
                std::thread::spawn(move || {
                    for round in 0..6u32 {
                        let session = format!("w{worker}-{round}");
                        store.set_mark(Mark::Hidden, &session).unwrap();
                        assert!(store.forget_ended_mark(Mark::Hidden, &session, end).unwrap());
                        assert!(store.note_address_taken(&session, taken).unwrap());
                        let held = BTreeSet::from([session]);
                        // (An even worker stamps as the retention round does, an odd one as the session round.)
                        if worker % 2 == 0 {
                            store.prune_ended_hidden(end, &held).unwrap();
                        } else {
                            store.note_held(end, &held).unwrap();
                        }
                        store.note_main_keeps(100 + worker * 10 + round).unwrap();
                    }
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        let ended = store.ended_hidden().unwrap();
        assert_eq!(ended.len(), 36, "no entry is lost");
        let whole = |ended: &EndedHidden| ended.taken_at == Some(taken) && ended.held_at == Some(end);
        assert!(ended.iter().all(whole), "nothing an entry was told is lost: {ended:?}");
        assert!(store.marked(Mark::Hidden).unwrap().is_empty());
        // The largest number any of them said (155 days) is the one that counts.
        let nothing = BTreeSet::new();
        assert_eq!(store.prune_ended_hidden(at("2026-08-04T10:00:01Z"), &nothing).unwrap(), 0);
        assert_eq!(store.prune_ended_hidden(at("2026-08-04T10:00:02Z"), &nothing).unwrap(), 36);
    }

    #[test]
    fn settings_that_cannot_be_read_drop_no_entry() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.set_mark(Mark::Hidden, "t1").unwrap();
        store.forget_ended_mark(Mark::Hidden, "t1", at("2026-03-01T10:00:00Z")).unwrap();
        std::fs::write(store.settings_path(), "retention = \n").unwrap();
        assert_eq!(store.prune_ended_hidden(at("2027-03-01T10:00:00Z"), &BTreeSet::new()).unwrap(), 0);
        assert_eq!(ended(&store).len(), 1, "nobody knows how long the ledger and the history are kept");
        // What the engine still holds is written down all the same.
        let a_year_on = at("2027-03-01T10:00:00Z");
        assert_eq!(store.prune_ended_hidden(a_year_on, &ids(&["t1"])).unwrap(), 0);
        assert_eq!(store.ended_hidden().unwrap()[0].held_at, Some(a_year_on));
    }

    #[test]
    fn an_entries_file_with_a_mistake_is_reported_and_left_alone() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let path = store.data_dir().join(ENDED_HIDDEN_FILE);
        std::fs::write(&path, "{\"sessions\": [{\"session\": 5}]}").unwrap();
        assert!(matches!(store.hidden_now(), Err(crate::StoreError::Damaged { .. })));
        // The mark stays where nobody can write down that its session ended hidden.
        store.set_mark(Mark::Hidden, "t5").unwrap();
        assert!(store.forget_ended_mark(Mark::Hidden, "t5", at("2026-03-01T10:00:00Z")).is_err());
        assert_eq!(store.marked(Mark::Hidden).unwrap(), ids(&["t5"]));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"sessions\": [{\"session\": 5}]}");
    }
}
