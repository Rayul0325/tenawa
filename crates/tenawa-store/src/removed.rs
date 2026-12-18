//! The joined computers that were removed, and how far their entries go.
//!
//! The alert ledger and the call history name a computer by its name, and
//! a name can be given to another computer later. When a joined computer
//! is removed (its connection is revoked, or it leaves), the main computer
//! writes down here, for that name, the last `seq` of the ledger and the
//! time at that moment: every entry of that name up to there was the
//! removed computer's. Nobody can ask that computer any more whether a
//! session was hidden, so those entries are never shown to an outside
//! caller, and a computer that joins under the same name later has
//! nothing to say about them.
//!
//! Names compare without letter case. A note is dropped when it is older
//! than both the ledger and the history keep their entries: by then
//! nothing it speaks of is left.

use crate::error::Result;
use crate::{Store, fsio};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub(crate) const REMOVED_FILE: &str = "removed-computers.json";

/// One removed computer: its name as it was known, and where its entries end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovedComputer {
    pub host: String,
    /// The last `seq` of the alert ledger when it was removed.
    pub seq: u64,
    /// When it was removed.
    pub at: DateTime<Utc>,
}

#[derive(Default, Serialize, Deserialize)]
struct RemovedFile {
    #[serde(default)]
    computers: Vec<RemovedComputer>,
}

impl Store {
    /// Write down that the joined computer `host` was removed at `now`:
    /// every ledger entry so far and every history line until `now` that
    /// carries its name was this computer's. A note of the same name (in
    /// any letter case) is replaced, and notes older than the ledger and
    /// the history keep their entries are dropped.
    pub fn note_computer_removed(&self, host: &str, now: DateTime<Utc>) -> Result<()> {
        let seq = self.last_alert_seq()?;
        // Settings that cannot be read drop nothing.
        let keep_days = self
            .settings()
            .ok()
            .map(|settings| settings.alerts.retention_days.max(settings.history.retention_days));
        let oldest_kept = keep_days.map(|days| fsio::days_before(now, days));
        let name = host.to_lowercase();
        let _lock = self.lock()?;
        let path = self.data_file(REMOVED_FILE);
        let mut file: RemovedFile = fsio::read_json(&path)?;
        file.computers.retain(|removed| {
            removed.host.to_lowercase() != name && oldest_kept.is_none_or(|oldest| removed.at >= oldest)
        });
        file.computers.push(RemovedComputer { host: host.to_string(), seq, at: now });
        fsio::write_json(&path, &file)
    }

    /// The removed computers that are written down, oldest note first.
    pub fn removed_computers(&self) -> Result<Vec<RemovedComputer>> {
        let file: RemovedFile = fsio::read_json(&self.data_file(REMOVED_FILE))?;
        Ok(file.computers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Scratch, at};
    use crate::{AlertKind, NewAlert};

    fn alert(store: &Store, host: &str) -> u64 {
        let new = NewAlert {
            at: at("2026-03-01T10:00:00Z"),
            kind: AlertKind::NeedsYou,
            wait_kind: None,
            id: "t1".to_string(),
            host: host.to_string(),
            name: None,
            title: None,
            msg: None,
            turn: None,
            reminder: false,
            after_restart: false,
        };
        store.append_alert(new).unwrap().seq
    }

    #[test]
    fn a_removed_computer_is_written_down_with_where_its_entries_end() {
        let scratch = Scratch::new();
        let store = scratch.store();
        assert!(store.removed_computers().unwrap().is_empty());
        alert(&store, "mb");
        alert(&store, "mb");
        let first = at("2026-03-01T10:05:00Z");
        store.note_computer_removed("mb", first).unwrap();
        assert_eq!(
            store.removed_computers().unwrap(),
            [RemovedComputer { host: "mb".to_string(), seq: 2, at: first }]
        );
        // Another store on the same folders (the service started anew) reads the same.
        assert_eq!(scratch.store().removed_computers().unwrap().len(), 1);

        // The name again, typed differently: one note, the later one.
        alert(&store, "MB");
        let second = at("2026-03-02T10:00:00Z");
        store.note_computer_removed("MB", second).unwrap();
        store.note_computer_removed("air", second).unwrap();
        assert_eq!(
            store.removed_computers().unwrap(),
            [
                RemovedComputer { host: "MB".to_string(), seq: 3, at: second },
                RemovedComputer { host: "air".to_string(), seq: 3, at: second }
            ]
        );
    }

    #[test]
    fn a_note_older_than_the_ledger_and_the_history_keep_entries_is_dropped() {
        let scratch = Scratch::new();
        let store = scratch.store();
        // The ledger keeps 7 days, the history 20: a note lives 20.
        store
            .update_settings(|settings| {
                settings.alerts.retention_days = 7;
                settings.history.retention_days = 20;
            })
            .unwrap();
        store.note_computer_removed("old", at("2026-03-01T10:00:00Z")).unwrap();
        store.note_computer_removed("mb", at("2026-03-20T10:00:00Z")).unwrap();
        let names = |store: &Store| -> Vec<String> {
            store.removed_computers().unwrap().into_iter().map(|removed| removed.host).collect()
        };
        assert_eq!(names(&store), ["old", "mb"], "19 days: still kept");
        store.note_computer_removed("air", at("2026-03-22T10:00:00Z")).unwrap();
        assert_eq!(names(&store), ["mb", "air"], "21 days: dropped");
    }
}
