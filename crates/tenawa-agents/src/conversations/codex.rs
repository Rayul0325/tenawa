//! Codex CLI's conversation logs.
//!
//! One file per conversation, anywhere up to three folders below the log
//! folder (`<log folder>/<year>/<month>/<day>/rollout-<time>-<id>.jsonl`),
//! one JSON record per line; a file whose name ends in `.jsonl.zst` is the
//! same, zstd-compressed. Every record is `{timestamp, type, payload}`. The
//! records read here:
//!
//! - `type: "session_meta"`: `payload.id`, `payload.cwd`, `payload.timestamp`
//!   (when the conversation started);
//! - `type: "response_item"` with `payload.type: "message"` and
//!   `payload.role` `user` or `assistant`: the `text` of each item of
//!   `payload.content` (`input_text`, `output_text`) is what was said;
//!   `developer` messages, reasoning, tool calls and their output are not.
//!   Codex writes context of its own as `user` messages too: before the
//!   first prompt, one message whose items are the instruction files it
//!   read (`# AGENTS.md instructions`, then the files inside
//!   `<INSTRUCTIONS>`) and `<environment_context>`. `text::is_inserted`
//!   tells those from what a person typed;
//! - `type: "event_msg"` with `payload.type: "token_count"`:
//!   `payload.rate_limits`, the account limits as Codex saw them then.

use super::lenient;
use super::record::{Record, Speaker, parse_time};
use chrono::{DateTime, Utc};
use serde::Deserialize;

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type", default, deserialize_with = "lenient::text")]
    kind: Option<String>,
    #[serde(default, deserialize_with = "lenient::text")]
    timestamp: Option<String>,
    #[serde(default, deserialize_with = "lenient::object")]
    payload: Option<Payload>,
}

#[derive(Deserialize)]
struct Payload {
    #[serde(rename = "type", default, deserialize_with = "lenient::text")]
    kind: Option<String>,
    #[serde(default, deserialize_with = "lenient::text")]
    id: Option<String>,
    #[serde(default, deserialize_with = "lenient::text")]
    timestamp: Option<String>,
    #[serde(default, deserialize_with = "lenient::text")]
    cwd: Option<String>,
    #[serde(default, deserialize_with = "lenient::text")]
    role: Option<String>,
    #[serde(default, deserialize_with = "lenient::objects")]
    content: Vec<Item>,
    #[serde(default, deserialize_with = "lenient::object")]
    rate_limits: Option<RateLimits>,
}

#[derive(Deserialize)]
struct Item {
    #[serde(rename = "type", default, deserialize_with = "lenient::text")]
    kind: Option<String>,
    #[serde(default, deserialize_with = "lenient::text")]
    text: Option<String>,
}

#[derive(Deserialize)]
struct RateLimits {
    #[serde(default, deserialize_with = "lenient::text")]
    plan_type: Option<String>,
    #[serde(default, deserialize_with = "lenient::object")]
    primary: Option<RawWindow>,
    #[serde(default, deserialize_with = "lenient::object")]
    secondary: Option<RawWindow>,
}

#[derive(Deserialize)]
struct RawWindow {
    #[serde(default, deserialize_with = "lenient::number")]
    used_percent: Option<f64>,
    #[serde(default, deserialize_with = "lenient::number")]
    window_minutes: Option<f64>,
    #[serde(default, deserialize_with = "lenient::number")]
    resets_at: Option<f64>,
}

/// The account limits one `token_count` record holds.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LimitsRecord {
    pub(crate) plan_type: Option<String>,
    pub(crate) primary: Option<Window>,
    pub(crate) secondary: Option<Window>,
}

/// One limit window: how much of it is used and when it starts over.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Window {
    /// 0 to 100.
    pub(crate) used_percent: f64,
    pub(crate) window_minutes: Option<u64>,
    pub(crate) resets_at: DateTime<Utc>,
}

impl RawWindow {
    /// The window when it says how much is used and when it starts over
    /// (`resets_at` is seconds since 1970); otherwise nothing.
    fn checked(self) -> Option<Window> {
        let used_percent = self.used_percent.filter(|used| (0.0..=100.0).contains(used))?;
        let seconds = self.resets_at.filter(|seconds| seconds.is_finite() && *seconds >= 0.0)?;
        // Whole seconds; anything a date cannot hold is refused by chrono.
        #[allow(clippy::cast_possible_truncation)]
        let resets_at = DateTime::from_timestamp(seconds as i64, 0)?;
        // Whole minutes, up to a century of them.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let window_minutes = self
            .window_minutes
            .filter(|minutes| minutes.fract() == 0.0 && (1.0..=52_560_000.0).contains(minutes))
            .map(|minutes| minutes as u64);
        Some(Window { used_percent, window_minutes, resets_at })
    }
}

/// What one line of a Codex log says; `None` for a line that is no record.
pub(crate) fn interpret(line: &str) -> Option<Record> {
    let line: Line = serde_json::from_str(line).ok()?;
    let at = line.timestamp.as_deref().and_then(parse_time);
    let mut record = Record {
        at,
        started: None,
        session_id: None,
        folder: None,
        speaker: None,
        said: Vec::new(),
        limits: None,
    };
    let (Some(kind), Some(payload)) = (line.kind.as_deref(), line.payload) else { return Some(record) };
    match (kind, payload.kind.as_deref()) {
        ("session_meta", _) => {
            record.started = payload.timestamp.as_deref().and_then(parse_time);
            record.session_id = payload.id;
            record.folder = payload.cwd;
        }
        ("response_item", Some("message")) => {
            record.speaker = match payload.role.as_deref() {
                Some("user") => Some(Speaker::User),
                Some("assistant") => Some(Speaker::Agent),
                _ => None,
            };
            if record.speaker.is_some() {
                record.said = payload
                    .content
                    .into_iter()
                    .filter(|item| matches!(item.kind.as_deref(), Some("input_text" | "output_text")))
                    .filter_map(|item| item.text)
                    .collect();
            }
        }
        ("event_msg", Some("token_count")) => {
            record.limits = payload.rate_limits.map(|limits| LimitsRecord {
                plan_type: limits.plan_type,
                primary: limits.primary.and_then(RawWindow::checked),
                secondary: limits.secondary.and_then(RawWindow::checked),
            });
        }
        _ => {}
    }
    Some(record)
}
