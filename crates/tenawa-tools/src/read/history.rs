//! `history`: the recorded tool calls of this computer, newest first.

use crate::computers::store_failure;
use crate::input::invalid;
use crate::{BoxFuture, Call, Input, InputSpec, Kind, Tool};
use serde_json::json;
use tenawa_core::ToolResult;
use tenawa_store::chrono::{DateTime, Utc};
use tenawa_store::{HistoryEntry, HistoryQuery};

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: i64 = 500;

pub(crate) struct History;

impl Tool for History {
    fn name(&self) -> &'static str {
        "history"
    }

    fn about(&self) -> &'static str {
        "Show the recorded tool calls, newest first: when, who, which tool, the session and computer it was aimed at, how it ended and, for the caller's own calls, how long it took (`ms` is null on any other call). A connection is not shown the calls that the command line or an agent on the computer made only to read."
    }

    fn input(&self) -> InputSpec {
        InputSpec::new()
            .optional(
                "since",
                Kind::text(40),
                "Only calls at or after this time (like 2026-03-01T10:00:00Z).",
            )
            .optional("limit", Kind::integer(1, MAX_LIMIT), "At most this many calls (default 50).")
            .optional("tool", Kind::text(64), "Only calls of this tool.")
            .optional(
                "caller",
                Kind::text(128),
                "Only calls by this caller (a connection's name, `cli`, `stdio`).",
            )
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let since = match input.text("since") {
                Some(text) => Some(
                    DateTime::parse_from_rfc3339(text)
                        .map(|time| time.with_timezone(&Utc))
                        .map_err(|_| invalid("`since` must be a time like 2026-03-01T10:00:00Z."))?,
                ),
                None => None,
            };
            let limit =
                input.integer("limit").and_then(|limit| usize::try_from(limit).ok()).unwrap_or(DEFAULT_LIMIT);
            // The limit is applied last: it counts the lines this caller may see.
            let query = HistoryQuery {
                since,
                limit: usize::MAX,
                tool: input.text("tool").map(str::to_string),
                caller: input.text("caller").map(str::to_string),
            };
            let mut entries = call.store().history(&query).map_err(|error| store_failure(&error))?;
            // A line aimed at a session that does not exist for this caller is not shown.
            let hidden = call.hidden().await?;
            entries.retain(|entry| !hidden.hides_line(entry));
            let caller = call.caller();
            if !caller.is_inside() {
                entries.retain(outside_may_see);
            }
            entries.truncate(limit);
            // The stored line is not touched: what an outside caller is told
            // about the duration of a call that is not its own is cut on the
            // way out.
            let entries: Vec<serde_json::Value> = entries
                .iter()
                .map(|entry| {
                    let own = entry.caller == caller.name() && entry.caller_kind == caller.kind();
                    let mut line = serde_json::to_value(entry).unwrap_or(serde_json::Value::Null);
                    if !caller.is_inside() && !own {
                        line["ms"] = serde_json::Value::Null;
                    }
                    line
                })
                .collect();
            Ok(json!({"count": entries.len(), "entries": entries}))
        })
    }
}

/// Whether a line may be shown to an outside caller at all. A line of an
/// inside caller (command line, stdio, a joined computer's) is shown only when
/// the tool table says its tool changes something when asked without an
/// action (`alert_targets` counts: its strictest row changes), and not when it
/// only reads: how long a read of every screen took, hidden ones included,
/// would tell an outside caller that something it cannot see is there. A name
/// the table does not know is not shown either.
fn outside_may_see(line: &HistoryEntry) -> bool {
    !line.caller_kind.is_inside()
        || tenawa_core::TOOLS
            .iter()
            .find(|spec| spec.name == line.tool)
            .is_some_and(|spec| spec.effect_for(None).is_change())
}
