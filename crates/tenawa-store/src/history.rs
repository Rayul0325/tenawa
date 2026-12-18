//! The call history: one line per tool call, from outside and inside alike.
//!
//! A line says when, who, which tool, which session and computer, how it
//! ended and how long it took. It has no field for sent text, screen text or
//! secrets, so none can be recorded.

use crate::Store;
use crate::error::Result;
use crate::fsio::{self, Appender};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tenawa_core::{CallerKind, ErrorCode};

pub(crate) const HISTORY_FILE: &str = "history.jsonl";

/// One recorded tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub at: DateTime<Utc>,
    /// The connection name, or `cli` / `stdio` (`<host>:cli` from a joined computer).
    pub caller: String,
    pub caller_kind: CallerKind,
    pub tool: String,
    /// The computer the call was aimed at, if any.
    #[serde(default)]
    pub host: Option<String>,
    /// The session the call was aimed at, if any.
    #[serde(default)]
    pub session: Option<String>,
    pub ok: bool,
    /// The error code when the call failed.
    #[serde(default)]
    pub error: Option<ErrorCode>,
    /// How long the call took, in milliseconds.
    pub ms: u64,
}

/// Which history lines to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryQuery {
    /// Only calls at or after this moment.
    pub since: Option<DateTime<Utc>>,
    /// At most this many lines.
    pub limit: usize,
    /// Only calls of this tool.
    pub tool: Option<String>,
    /// Only calls by this caller.
    pub caller: Option<String>,
}

impl HistoryQuery {
    /// The newest `limit` lines, unfiltered.
    pub fn newest(limit: usize) -> HistoryQuery {
        HistoryQuery { since: None, limit, tool: None, caller: None }
    }
}

fn parse(lines: &[String]) -> Vec<HistoryEntry> {
    lines.iter().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

impl Store {
    /// Record one tool call.
    ///
    /// Unlike an alert, a history line is not forced to disk before this
    /// returns (every tool call would pay for it): a power loss can cost the
    /// last few lines, never the file.
    pub fn append_history(&self, entry: &HistoryEntry) -> Result<()> {
        let _lock = self.lock()?;
        let path = self.data_file(HISTORY_FILE);
        Appender::open(&path)?.push(&fsio::json_line(&path, entry)?, false)
    }

    /// The recorded calls that match `query`, newest first.
    pub fn history(&self, query: &HistoryQuery) -> Result<Vec<HistoryEntry>> {
        let mut entries = parse(&fsio::read_lines(&self.data_file(HISTORY_FILE))?);
        entries.reverse();
        // Stable: calls recorded at the same moment stay newest-written first.
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.at));
        Ok(entries
            .into_iter()
            .filter(|entry| query.since.is_none_or(|since| entry.at >= since))
            .filter(|entry| query.tool.as_ref().is_none_or(|tool| entry.tool == *tool))
            .filter(|entry| query.caller.as_ref().is_none_or(|caller| entry.caller == *caller))
            .take(query.limit)
            .collect())
    }

    /// Delete the calls older than `retention_days` days at `now`. Returns
    /// how many were deleted.
    pub fn prune_history(&self, now: DateTime<Utc>, retention_days: u32) -> Result<usize> {
        let _lock = self.lock()?;
        let path = self.data_file(HISTORY_FILE);
        let entries = parse(&fsio::read_lines(&path)?);
        let oldest_kept = fsio::days_before(now, retention_days);
        let mut text = String::new();
        let mut kept = 0;
        for entry in entries.iter().filter(|entry| entry.at >= oldest_kept) {
            text.push_str(&fsio::json_line(&path, entry)?);
            text.push('\n');
            kept += 1;
        }
        let deleted = entries.len() - kept;
        if deleted > 0 {
            fsio::write_atomic(&path, text.as_bytes())?;
        }
        Ok(deleted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Scratch, at, call};

    fn tools(entries: &[HistoryEntry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.tool.as_str()).collect()
    }

    #[test]
    fn a_line_has_exactly_the_recorded_fields() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let entry = HistoryEntry {
            at: at("2026-03-01T10:00:00Z"),
            caller: "studio:cli".to_string(),
            caller_kind: CallerKind::Cli,
            tool: "say".to_string(),
            host: Some("studio".to_string()),
            session: Some("s7".to_string()),
            ok: false,
            error: Some(ErrorCode::NeedsAnswer),
            ms: 42,
        };
        store.append_history(&entry).unwrap();
        assert_eq!(scratch.store().history(&HistoryQuery::newest(10)).unwrap(), std::slice::from_ref(&entry));

        let json = serde_json::to_value(&entry).unwrap();
        let mut fields: Vec<&str> = json.as_object().unwrap().keys().map(String::as_str).collect();
        fields.sort_unstable();
        assert_eq!(fields, ["at", "caller", "caller_kind", "error", "host", "ms", "ok", "session", "tool"]);
        assert_eq!(json["caller_kind"], "cli");
        assert_eq!(json["error"], "needs_answer");
        assert_eq!(json["at"], "2026-03-01T10:00:00Z");
    }

    #[test]
    fn history_is_newest_first_with_filters_and_a_limit() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.append_history(&call("2026-03-01T10:00:00Z", "bot", "overview")).unwrap();
        store.append_history(&call("2026-03-01T10:00:03Z", "cli", "say")).unwrap();
        // Written late: it started before the line above was recorded.
        store.append_history(&call("2026-03-01T10:00:02Z", "bot", "look")).unwrap();
        store.append_history(&call("2026-03-01T10:00:04Z", "bot", "say")).unwrap();

        let all = store.history(&HistoryQuery::newest(10)).unwrap();
        assert_eq!(tools(&all), ["say", "say", "look", "overview"]);
        assert_eq!(all[0].caller, "bot");

        assert_eq!(tools(&store.history(&HistoryQuery::newest(2)).unwrap()), ["say", "say"]);

        let by_tool = HistoryQuery { tool: Some("say".to_string()), ..HistoryQuery::newest(10) };
        assert_eq!(store.history(&by_tool).unwrap().len(), 2);

        let by_caller = HistoryQuery { caller: Some("bot".to_string()), ..HistoryQuery::newest(10) };
        assert_eq!(tools(&store.history(&by_caller).unwrap()), ["say", "look", "overview"]);

        let since = HistoryQuery { since: Some(at("2026-03-01T10:00:02Z")), ..HistoryQuery::newest(10) };
        assert_eq!(tools(&store.history(&since).unwrap()), ["say", "say", "look"]);

        let narrow = HistoryQuery {
            since: Some(at("2026-03-01T10:00:01Z")),
            limit: 1,
            tool: Some("say".to_string()),
            caller: Some("cli".to_string()),
        };
        let found = store.history(&narrow).unwrap();
        assert_eq!((found.len(), found[0].at), (1, at("2026-03-01T10:00:03Z")));
    }

    #[test]
    fn calls_older_than_the_retention_are_deleted() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.append_history(&call("2026-01-01T00:00:00Z", "bot", "old")).unwrap();
        store.append_history(&call("2026-01-31T11:59:59Z", "bot", "just-too-old")).unwrap();
        store.append_history(&call("2026-01-31T12:00:00Z", "bot", "exactly-30-days")).unwrap();
        store.append_history(&call("2026-03-01T00:00:00Z", "bot", "fresh")).unwrap();
        let now = at("2026-03-02T12:00:00Z");

        assert_eq!(store.prune_history(now, 30).unwrap(), 2);
        let left = scratch.store().history(&HistoryQuery::newest(10)).unwrap();
        assert_eq!(tools(&left), ["fresh", "exactly-30-days"]);
        assert_eq!(store.prune_history(now, 30).unwrap(), 0);

        store.append_history(&call("2026-03-02T12:00:01Z", "bot", "after")).unwrap();
        assert_eq!(store.history(&HistoryQuery::newest(10)).unwrap().len(), 3);
    }
}
