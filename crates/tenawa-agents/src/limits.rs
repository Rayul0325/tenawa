//! Reading an agent's account limits directly, without asking anybody.
//!
//! Only what can be read from files the agent itself leaves on this
//! computer is read: no sign-in data is opened, no provider is contacted and
//! no agent is started. A method that cannot be done that way reads nothing,
//! and the caller reports the agent's limits as unknown.
//!
//! | Method | What is read |
//! |---|---|
//! | [`LimitsMethod::Codex`] | The limits Codex CLI last wrote to its own conversation logs (the `rate_limits` of its `token_count` records). Needs a `[history]` with `format = "codex"` in the definition. |
//! | [`LimitsMethod::Claude`] | Nothing. Claude Code leaves no limits in its files; they are known only to its provider, behind the sign-in. |
//!
//! Which account the limits belong to is written only in the agent's
//! sign-in files, which tenawa never opens: no method names the account.

use crate::conversations::codex::{LimitsRecord, Window};
use crate::conversations::last_limits;
use crate::definition::{AgentDefinition, HistoryFormat, LimitsMethod};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Map, Value, json};
use std::path::Path;

/// The limits of one agent's account, as far as they could be read.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitsReading {
    /// The account the limits belong to, when the method can tell.
    pub account: Option<String>,
    /// The limits, as a JSON object whose shape depends on the method.
    ///
    /// [`LimitsMethod::Codex`]: `{recorded_at, plan_type?, primary?,
    /// secondary?}`, where a window is `{used_percent, window_minutes?,
    /// resets_at}`; times are RFC 3339 UTC. `recorded_at` is when Codex
    /// wrote the numbers: they are as old as the account's last Codex
    /// activity on this computer.
    pub limits: Value,
}

/// Read the account limits of `definition` by its `limits` method.
///
/// `home` is the home folder of the computer the agent runs on, `now` the
/// current time. `stop` is asked while files are read; `true` ends the
/// reading with `None`.
///
/// `None` means the limits could not be read: the definition names no
/// method, the method cannot be done without sign-in data (see the module
/// documentation), the agent left nothing to read, or what it left is out
/// of date (every limit window it names has started over since).
pub fn read_limits(
    definition: &AgentDefinition,
    home: &Path,
    now: DateTime<Utc>,
    stop: &dyn Fn() -> bool,
) -> Option<LimitsReading> {
    match definition.limits? {
        LimitsMethod::Claude => None,
        LimitsMethod::Codex => {
            if definition.history_format() != Some(HistoryFormat::Codex) {
                return None;
            }
            let dir = definition.history_dir(home)?;
            let (recorded_at, record) = last_limits(&dir, stop).ok().flatten()?;
            codex_reading(recorded_at, record, now)
        }
    }
}

/// The reading of one Codex record. A window that has started over since
/// the record was written says nothing about now and is left out; without
/// any window left there is no reading.
fn codex_reading(
    recorded_at: DateTime<Utc>,
    record: LimitsRecord,
    now: DateTime<Utc>,
) -> Option<LimitsReading> {
    let current = |window: Option<Window>| window.filter(|window| window.resets_at > now);
    let (primary, secondary) = (current(record.primary), current(record.secondary));
    if primary.is_none() && secondary.is_none() {
        return None;
    }
    let mut limits = Map::new();
    limits.insert("recorded_at".to_string(), json!(wire_time(recorded_at)));
    if let Some(plan) = record.plan_type {
        limits.insert("plan_type".to_string(), json!(plan));
    }
    for (name, window) in [("primary", primary), ("secondary", secondary)] {
        if let Some(window) = window {
            let mut fields = Map::new();
            fields.insert("used_percent".to_string(), json!(window.used_percent));
            if let Some(minutes) = window.window_minutes {
                fields.insert("window_minutes".to_string(), json!(minutes));
            }
            fields.insert("resets_at".to_string(), json!(wire_time(window.resets_at)));
            limits.insert(name.to_string(), Value::Object(fields));
        }
    }
    Some(LimitsReading { account: None, limits: Value::Object(limits) })
}

/// A time as it goes on the wire: RFC 3339 in UTC.
fn wire_time(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}
