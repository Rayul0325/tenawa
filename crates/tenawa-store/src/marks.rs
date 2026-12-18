//! Marks on sessions of this computer: hidden and muted.
//!
//! They live in tenawa's own file, not in the engine, and a mark is forgotten
//! when its session ends: the service reads the marks before it asks the
//! engine which sessions there are, and forgets
//! ([`Store::forget_ended_mark`]) only those of the sessions that are not in
//! the engine's answer. A mark set after the engine answered is in no list
//! of that round and stays.
//!
//! The hidden mark of a session that ended does not vanish: it becomes an
//! entry of the sessions that ended hidden ([`crate::EndedHidden`]).
//! [`Store::clear_mark`] is for a mark a person takes off a session
//! (`unhide`, muting switched off): that leaves no entry.

use crate::error::Result;
use crate::{Store, fsio};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub(crate) const MARKS_FILE: &str = "marks.json";

/// The two marks a session can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mark {
    /// Hidden from outside callers.
    Hidden,
    /// Its batched alerts are switched off.
    Muted,
}

#[derive(Default, Serialize, Deserialize)]
struct MarksFile {
    #[serde(default)]
    hidden: BTreeSet<String>,
    #[serde(default)]
    muted: BTreeSet<String>,
}

impl MarksFile {
    fn set(&mut self, mark: Mark) -> &mut BTreeSet<String> {
        match mark {
            Mark::Hidden => &mut self.hidden,
            Mark::Muted => &mut self.muted,
        }
    }
}

impl Store {
    fn change_marks<T>(&self, change: impl FnOnce(&mut MarksFile) -> (T, bool)) -> Result<T> {
        let _lock = self.lock()?;
        let path = self.data_file(MARKS_FILE);
        let mut file: MarksFile = fsio::read_json(&path)?;
        let (result, changed) = change(&mut file);
        if changed {
            fsio::write_json(&path, &file)?;
        }
        Ok(result)
    }

    /// The ids of the sessions carrying `mark`.
    pub fn marked(&self, mark: Mark) -> Result<BTreeSet<String>> {
        let mut file: MarksFile = fsio::read_json(&self.data_file(MARKS_FILE))?;
        Ok(std::mem::take(file.set(mark)))
    }

    /// Put `mark` on a session. Returns whether it was newly set.
    pub fn set_mark(&self, mark: Mark, session: &str) -> Result<bool> {
        self.change_marks(|file| {
            let added = file.set(mark).insert(session.to_string());
            (added, added)
        })
    }

    /// Take `mark` off a session that goes on: a person shows it again, or
    /// switches its muting off. Returns whether it was set. The mark of a
    /// session that has ended is forgotten with
    /// [`Store::forget_ended_mark`], never with this.
    pub fn clear_mark(&self, mark: Mark, session: &str) -> Result<bool> {
        self.change_marks(|file| {
            let removed = file.set(mark).remove(session);
            (removed, removed)
        })
    }

    /// Forget `mark` of a session because the session has ended, at `now`.
    /// Returns whether the mark was set. This is the one operation every
    /// round that tidies up after ended sessions uses.
    ///
    /// A hidden mark does not vanish: it becomes an entry of the sessions
    /// that ended hidden ([`Store::ended_hidden`]), with `now` as the
    /// moment the session ended. A mark that is not set (the session was
    /// not hidden when it ended, or another round forgot the mark already)
    /// leaves no entry. A mute mark just goes.
    ///
    /// The entry is on disk before the mark goes: at every moment the
    /// session is hidden or ended hidden. When the entry cannot be written
    /// the mark stays.
    pub fn forget_ended_mark(&self, mark: Mark, session: &str, now: DateTime<Utc>) -> Result<bool> {
        let _lock = self.lock()?;
        let path = self.data_file(MARKS_FILE);
        let mut file: MarksFile = fsio::read_json(&path)?;
        if !file.set(mark).remove(session) {
            return Ok(false);
        }
        if mark == Mark::Hidden {
            self.note_ended_hidden(session, now)?;
        }
        fsio::write_json(&path, &file)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Scratch;

    fn ids(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    #[test]
    fn marks_are_set_cleared_and_listed_per_kind() {
        let scratch = Scratch::new();
        let store = scratch.store();
        assert!(store.marked(Mark::Hidden).unwrap().is_empty());

        assert!(store.set_mark(Mark::Hidden, "s1").unwrap());
        assert!(!store.set_mark(Mark::Hidden, "s1").unwrap(), "already set");
        assert!(store.set_mark(Mark::Hidden, "s2").unwrap());
        assert!(store.set_mark(Mark::Muted, "s2").unwrap());

        assert_eq!(scratch.store().marked(Mark::Hidden).unwrap(), ids(&["s1", "s2"]));
        assert_eq!(scratch.store().marked(Mark::Muted).unwrap(), ids(&["s2"]));

        assert!(store.clear_mark(Mark::Hidden, "s2").unwrap());
        assert!(!store.clear_mark(Mark::Hidden, "s2").unwrap(), "already clear");
        assert_eq!(store.marked(Mark::Hidden).unwrap(), ids(&["s1"]));
        assert_eq!(store.marked(Mark::Muted).unwrap(), ids(&["s2"]), "the other mark is untouched");
    }
}
