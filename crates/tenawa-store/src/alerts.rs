//! The alert ledger: an append-only file of every alert, numbered by `seq`.
//!
//! `seq` starts at 1 and goes up by exactly 1 per alert. It keeps going after
//! a restart and after old alerts were deleted: when deleting, the highest
//! number given so far is written down in the file, so a number is never
//! handed out twice even when the ledger becomes empty.

use crate::Store;
use crate::error::Result;
use crate::fsio::{self, Appender};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};

pub(crate) const ALERTS_FILE: &str = "alerts.jsonl";

/// "Recent" for a reader without a cursor: the last 24 hours.
const RECENT_SECONDS: i64 = 24 * 60 * 60;

/// What an alert is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    NeedsYou,
    Error,
    Done,
    Exited,
}

/// One alert in the ledger. It never carries screen text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alert {
    pub seq: u64,
    pub at: DateTime<Utc>,
    pub kind: AlertKind,
    #[serde(default)]
    pub wait_kind: Option<String>,
    /// The session id.
    pub id: String,
    pub host: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub msg: Option<String>,
    #[serde(default)]
    pub turn: Option<u64>,
    #[serde(default)]
    pub reminder: bool,
    #[serde(default)]
    pub after_restart: bool,
}

/// An alert about to enter the ledger: everything but its number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAlert {
    pub at: DateTime<Utc>,
    pub kind: AlertKind,
    pub wait_kind: Option<String>,
    pub id: String,
    pub host: String,
    pub name: Option<String>,
    pub title: Option<String>,
    pub msg: Option<String>,
    pub turn: Option<u64>,
    pub reminder: bool,
    pub after_restart: bool,
}

/// The line that remembers the highest number given before a deletion.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SeqMark {
    last_seq: u64,
}

/// What `recent_alerts` read: the alerts, and the highest `seq` of the same
/// read of the ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentAlerts {
    /// The newest alerts of the last 24 hours, oldest first.
    pub alerts: Vec<Alert>,
    /// The highest `seq` given so far (0 when there never was an alert).
    pub last_seq: u64,
}

struct Ledger {
    last_seq: u64,
    alerts: Vec<Alert>,
}

fn parse(lines: &[String]) -> Ledger {
    let mut ledger = Ledger { last_seq: 0, alerts: Vec::new() };
    for line in lines {
        if let Ok(alert) = serde_json::from_str::<Alert>(line) {
            ledger.last_seq = ledger.last_seq.max(alert.seq);
            ledger.alerts.push(alert);
        } else if let Ok(mark) = serde_json::from_str::<SeqMark>(line) {
            ledger.last_seq = ledger.last_seq.max(mark.last_seq);
        }
    }
    ledger
}

impl Store {
    fn read_alerts(&self) -> Result<Ledger> {
        Ok(parse(&fsio::read_lines(&self.data_file(ALERTS_FILE))?))
    }

    /// Add an alert to the ledger. Its `seq` is the last one plus exactly 1.
    /// The alert is on disk before this returns.
    pub fn append_alert(&self, new: NewAlert) -> Result<Alert> {
        let _lock = self.lock()?;
        let path = self.data_file(ALERTS_FILE);
        let mut appender = Appender::open(&path)?;
        let last_seq = parse(&appender.lines()?).last_seq;
        let alert = Alert {
            seq: last_seq + 1,
            at: new.at,
            kind: new.kind,
            wait_kind: new.wait_kind,
            id: new.id,
            host: new.host,
            name: new.name,
            title: new.title,
            msg: new.msg,
            turn: new.turn,
            reminder: new.reminder,
            after_restart: new.after_restart,
        };
        appender.push(&fsio::json_line(&path, &alert)?, true)?;
        Ok(alert)
    }

    /// The highest `seq` given so far (0 when there never was an alert).
    pub fn last_alert_seq(&self) -> Result<u64> {
        Ok(self.read_alerts()?.last_seq)
    }

    /// The alerts after `cursor` (a `seq`), oldest first, at most `limit`.
    pub fn alerts_after(&self, cursor: u64, limit: usize) -> Result<Vec<Alert>> {
        Ok(self.read_alerts()?.alerts.into_iter().filter(|alert| alert.seq > cursor).take(limit).collect())
    }

    /// The newest `limit` alerts of the 24 hours before `now`, oldest first,
    /// together with the highest `seq` of the ledger as that same read saw
    /// it (so an alert written a moment later is after the number given,
    /// never before it and unseen).
    pub fn recent_alerts(&self, now: DateTime<Utc>, limit: usize) -> Result<RecentAlerts> {
        let since =
            now.checked_sub_signed(TimeDelta::seconds(RECENT_SECONDS)).unwrap_or(DateTime::<Utc>::MIN_UTC);
        let ledger = self.read_alerts()?;
        let mut alerts: Vec<Alert> = ledger.alerts.into_iter().filter(|alert| alert.at >= since).collect();
        alerts.drain(..alerts.len().saturating_sub(limit));
        Ok(RecentAlerts { alerts, last_seq: ledger.last_seq })
    }

    /// Delete the alerts older than `retention_days` days at `now`. Returns
    /// how many were deleted. Numbering continues where it was.
    pub fn prune_alerts(&self, now: DateTime<Utc>, retention_days: u32) -> Result<usize> {
        let _lock = self.lock()?;
        let path = self.data_file(ALERTS_FILE);
        let ledger = parse(&fsio::read_lines(&path)?);
        let oldest_kept = fsio::days_before(now, retention_days);
        let kept: Vec<&Alert> = ledger.alerts.iter().filter(|alert| alert.at >= oldest_kept).collect();
        let deleted = ledger.alerts.len() - kept.len();
        if deleted == 0 {
            return Ok(0);
        }
        let mut text = fsio::json_line(&path, &SeqMark { last_seq: ledger.last_seq })?;
        text.push('\n');
        for alert in kept {
            text.push_str(&fsio::json_line(&path, alert)?);
            text.push('\n');
        }
        fsio::write_atomic(&path, text.as_bytes())?;
        Ok(deleted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Scratch, alert, at};
    use std::fs;
    use std::io::Write;

    #[test]
    fn seq_starts_at_one_and_goes_up_by_one_across_reopens() {
        let scratch = Scratch::new();
        let first = scratch.store().append_alert(alert("2026-03-01T10:00:00Z", AlertKind::NeedsYou)).unwrap();
        let second = scratch.store().append_alert(alert("2026-03-01T10:00:05Z", AlertKind::Done)).unwrap();
        let third = scratch.store().append_alert(alert("2026-03-01T10:00:09Z", AlertKind::Error)).unwrap();
        assert_eq!([first.seq, second.seq, third.seq], [1, 2, 3]);
        assert_eq!(scratch.store().last_alert_seq().unwrap(), 3);
        assert_eq!(scratch.store().alerts_after(0, 10).unwrap(), [first, second, third]);
    }

    #[test]
    fn an_alert_keeps_every_field() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let new = NewAlert {
            at: at("2026-03-01T10:00:00Z"),
            kind: AlertKind::NeedsYou,
            wait_kind: Some("permission".to_string()),
            id: "s7".to_string(),
            host: "studio".to_string(),
            name: Some("api".to_string()),
            title: Some("claude".to_string()),
            msg: Some("wants to run a command".to_string()),
            turn: Some(4),
            reminder: true,
            after_restart: true,
        };
        let stored = store.append_alert(new).unwrap();
        assert_eq!(store.alerts_after(0, 1).unwrap(), std::slice::from_ref(&stored));

        let json = serde_json::to_value(&stored).unwrap();
        let mut fields: Vec<&str> = json.as_object().unwrap().keys().map(String::as_str).collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                "after_restart",
                "at",
                "host",
                "id",
                "kind",
                "msg",
                "name",
                "reminder",
                "seq",
                "title",
                "turn",
                "wait_kind"
            ]
        );
        assert_eq!(json["kind"], "needs_you");
        assert_eq!(json["seq"], 1);
        assert_eq!(json["at"], "2026-03-01T10:00:00Z");
    }

    #[test]
    fn reading_after_a_cursor_is_oldest_first_and_limited() {
        let scratch = Scratch::new();
        let store = scratch.store();
        for second in 0..6 {
            store.append_alert(alert(&format!("2026-03-01T10:00:0{second}Z"), AlertKind::Done)).unwrap();
        }
        let seqs = |alerts: Vec<Alert>| alerts.into_iter().map(|alert| alert.seq).collect::<Vec<_>>();
        assert_eq!(seqs(store.alerts_after(2, 3).unwrap()), [3, 4, 5]);
        assert_eq!(seqs(store.alerts_after(5, 3).unwrap()), [6]);
        assert_eq!(seqs(store.alerts_after(6, 3).unwrap()), Vec::<u64>::new());
    }

    #[test]
    fn recent_is_the_newest_of_the_last_24_hours_oldest_first() {
        let scratch = Scratch::new();
        let store = scratch.store();
        for time in [
            "2026-03-01T09:59:59Z", // just over 24 hours before now
            "2026-03-01T10:00:00Z", // exactly 24 hours before now
            "2026-03-01T18:00:00Z",
            "2026-03-02T09:00:00Z",
            "2026-03-02T09:30:00Z",
        ] {
            store.append_alert(alert(time, AlertKind::Error)).unwrap();
        }
        let now = at("2026-03-02T10:00:00Z");
        let seqs = |alerts: Vec<Alert>| alerts.into_iter().map(|alert| alert.seq).collect::<Vec<_>>();
        assert_eq!(seqs(store.recent_alerts(now, 50).unwrap().alerts), [2, 3, 4, 5]);
        assert_eq!(seqs(store.recent_alerts(now, 2).unwrap().alerts), [4, 5]);
    }

    #[test]
    fn alerts_older_than_the_retention_are_deleted_and_seq_continues() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.append_alert(alert("2026-01-01T00:00:00Z", AlertKind::Done)).unwrap();
        store.append_alert(alert("2026-01-31T11:59:59Z", AlertKind::Done)).unwrap();
        store.append_alert(alert("2026-01-31T12:00:00Z", AlertKind::Done)).unwrap(); // exactly 30 days
        store.append_alert(alert("2026-02-20T00:00:00Z", AlertKind::Done)).unwrap();
        let now = at("2026-03-02T12:00:00Z");

        assert_eq!(store.prune_alerts(now, 30).unwrap(), 2);
        let seqs = |alerts: Vec<Alert>| alerts.into_iter().map(|alert| alert.seq).collect::<Vec<_>>();
        assert_eq!(seqs(store.alerts_after(0, 10).unwrap()), [3, 4]);
        assert_eq!(store.prune_alerts(now, 30).unwrap(), 0, "nothing left to delete");

        let next = scratch.store().append_alert(alert("2026-03-02T12:00:01Z", AlertKind::Done)).unwrap();
        assert_eq!(next.seq, 5);
    }

    #[test]
    fn seq_continues_after_every_alert_was_deleted() {
        let scratch = Scratch::new();
        let store = scratch.store();
        for _ in 0..3 {
            store.append_alert(alert("2026-01-01T00:00:00Z", AlertKind::Exited)).unwrap();
        }
        assert_eq!(store.prune_alerts(at("2026-06-01T00:00:00Z"), 30).unwrap(), 3);
        assert_eq!(store.alerts_after(0, 10).unwrap(), []);
        assert_eq!(scratch.store().last_alert_seq().unwrap(), 3);

        let next = scratch.store().append_alert(alert("2026-06-01T00:00:01Z", AlertKind::Exited)).unwrap();
        assert_eq!(next.seq, 4, "a number is never handed out twice");
        // Deleting again keeps counting from the highest number, not from the mark.
        assert_eq!(store.prune_alerts(at("2026-09-01T00:00:00Z"), 30).unwrap(), 1);
        assert_eq!(
            scratch.store().append_alert(alert("2026-09-01T00:00:01Z", AlertKind::Exited)).unwrap().seq,
            5
        );
    }

    #[test]
    fn a_complete_line_without_its_newline_counts_as_torn() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let first = store.append_alert(alert("2026-03-01T10:00:00Z", AlertKind::Done)).unwrap();
        let path = store.data_dir().join(ALERTS_FILE);
        let line = serde_json::to_string(&Alert { seq: 2, ..first.clone() }).unwrap();
        fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(line.as_bytes()).unwrap();

        assert_eq!(store.alerts_after(0, 10).unwrap(), std::slice::from_ref(&first));
        let next = store.append_alert(alert("2026-03-01T10:00:05Z", AlertKind::Done)).unwrap();
        assert_eq!(next.seq, 2, "the alert nobody ever saw does not use up a number");
        assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 2);
    }
}
