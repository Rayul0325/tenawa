//! Typed views of what the engine says. Every view keeps the engine's raw
//! JSON next to it, and every word (states, statuses, reasons) is kept as the
//! engine sent it: nothing is translated or renamed, unknown words included.

use crate::error::EngineError;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::BTreeMap;
use std::ops::Deref;

/// A typed view (`T`, through `Deref`) together with the engine's raw JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct Typed<T> {
    view: T,
    raw: Value,
}

impl<T: DeserializeOwned> Typed<T> {
    /// Read the typed view out of the engine's JSON, keeping the JSON.
    pub fn from_raw(raw: Value) -> Result<Typed<T>, EngineError> {
        let view = T::deserialize(&raw)
            .map_err(|error| EngineError::Protocol(format!("unexpected shape: {error}")))?;
        Ok(Typed { view, raw })
    }
}

impl<T> Typed<T> {
    /// The engine's JSON, unchanged.
    pub fn raw(&self) -> &Value {
        &self.raw
    }

    /// The engine's JSON, unchanged.
    pub fn into_raw(self) -> Value {
        self.raw
    }
}

impl<T> Deref for Typed<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.view
    }
}

/// Whether an address names a terminal of this computer's engine. Terminals
/// on other computers the engine knows are addressed `machine/t7`.
pub fn is_local_address(address: &str) -> bool {
    !address.contains('/')
}

/// One terminal record.
pub type Terminal = Typed<TerminalFacts>;
/// The engine's answer to `hello`.
pub type Hello = Typed<HelloFacts>;
/// The engine's answer to `terminal.read`.
pub type Screen = Typed<ScreenFacts>;
/// The engine's answer to `terminal.send`.
pub type Sent = Typed<SentFacts>;
/// The engine's answer to `terminal.keys`.
pub type Pressed = Typed<PressedFacts>;
/// The engine's answer to `terminal.interrupt`.
pub type Interrupted = Typed<InterruptedFacts>;
/// The engine's answer to `terminal.wait`.
pub type Waited = Typed<WaitedFacts>;
/// The engine's answer to `terminal.rm`.
pub type Removed = Typed<RemovedFacts>;

/// The facts of one terminal. Words are the engine's own.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TerminalFacts {
    /// `t7`: this terminal forever on this engine.
    pub address: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub title: String,
    /// The folder it was started in.
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub argv: Vec<String>,
    /// Free-form labels.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub parent: Option<String>,
    /// `live` or `finished` (kept as sent).
    #[serde(default)]
    pub state: String,
    /// What the program itself reported, or `None` if it never said.
    #[serde(default)]
    pub status: Option<Status>,
    /// When the status last changed, in milliseconds since the epoch.
    #[serde(default)]
    pub status_ms: Option<u64>,
    /// Goes up each time the status leaves `working`.
    #[serde(default)]
    pub turn: u64,
    /// Whether the program ever reported a status.
    #[serde(default)]
    pub reported: bool,
    /// What runs in it right now, or `None`.
    #[serde(default)]
    pub foreground: Option<Foreground>,
    #[serde(default)]
    pub keep: bool,
    #[serde(default)]
    pub exit_code: Option<i64>,
    #[serde(default)]
    pub signal: Option<i64>,
    /// Why its program ended or is pending (kept as sent).
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub pid: Option<u64>,
    #[serde(default)]
    pub cols: u32,
    #[serde(default)]
    pub rows: u32,
    #[serde(default)]
    pub created_ms: Option<u64>,
    #[serde(default)]
    pub finished_ms: Option<u64>,
}

impl TerminalFacts {
    /// The engine says its program is running (`state` is `live`).
    pub fn is_live(&self) -> bool {
        self.state == "live"
    }

    /// The engine says its program has ended (`state` is `finished`).
    pub fn is_finished(&self) -> bool {
        self.state == "finished"
    }

    /// Whether this terminal lives on this computer's engine.
    pub fn is_local(&self) -> bool {
        is_local_address(&self.address)
    }
}

/// What a program reported about itself. Words are the program's own.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Status {
    /// `idle`, `working`, `done`, `blocked`, `error`, or any other word.
    pub state: String,
    /// `permission`, `question` or `auth` (or any other word), when blocked.
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub msg: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub progress: Option<u64>,
    #[serde(default)]
    pub app: Option<String>,
}

/// The program in the foreground of a terminal.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Foreground {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub argv: Vec<String>,
    /// Its working folder now.
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub pid: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct HelloFacts {
    /// The engine's version.
    pub version: String,
    #[serde(default)]
    pub generation: u64,
    /// Every function the engine offers.
    #[serde(default)]
    pub methods: Vec<String>,
    #[serde(default)]
    pub features: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ScreenFacts {
    pub text: String,
    /// False when part of what was asked for may be missing.
    #[serde(default)]
    pub complete: bool,
    /// `screen`, `history` or `stitched` (kept as sent).
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SentFacts {
    /// The turn when the text went in.
    #[serde(default)]
    pub turn: u64,
    /// The program's status word when the text went in.
    #[serde(default)]
    pub status: Option<String>,
    /// Whether it started working; `None` when nobody can tell.
    #[serde(default)]
    pub started: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PressedFacts {
    #[serde(default)]
    pub turn: u64,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct InterruptedFacts {
    /// `stopped`, `exited`, `still_working` or `unknown` (kept as sent).
    pub outcome: String,
    /// The key that was pressed.
    #[serde(default)]
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct WaitedFacts {
    #[serde(default)]
    pub terminal: String,
    /// False on a timeout: a check-in, the program is still running.
    #[serde(default)]
    pub ended: bool,
    /// `status`, `exit`, `output`, `timeout`, ... (kept as sent).
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub turn: u64,
    #[serde(default)]
    pub exit_code: Option<i64>,
    #[serde(default)]
    pub signal: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RemovedFacts {
    /// The address that was removed.
    pub removed: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_terminal_keeps_the_engine_json_and_its_words() {
        let raw = json!({
            "address": "t7", "name": "review", "title": "vim", "cwd": "/w", "argv": ["claude"],
            "labels": {"tenawa.origin": "opened"}, "parent": "t3", "state": "live",
            "status": {"state": "blocked", "kind": "permission", "msg": "Allow?", "progress": 40, "app": "x"},
            "status_ms": 1700000000000u64, "turn": 4, "reported": true,
            "foreground": {"name": "node", "argv": ["node", "x.js"], "cwd": "/w/sub", "pid": 42},
            "keep": true, "exit_code": null, "signal": null, "reason": null, "pid": 41,
            "cols": 200, "rows": 120, "created_ms": 1u64, "finished_ms": null,
            "something_new": {"the engine": "grew"}
        });
        let terminal = Terminal::from_raw(raw.clone()).unwrap();
        assert_eq!(terminal.address, "t7");
        assert_eq!(terminal.name.as_deref(), Some("review"));
        assert_eq!(terminal.labels.get("tenawa.origin").map(String::as_str), Some("opened"));
        assert!(terminal.is_live() && !terminal.is_finished() && terminal.is_local());
        let status = terminal.status.as_ref().unwrap();
        assert_eq!((status.state.as_str(), status.kind.as_deref()), ("blocked", Some("permission")));
        assert_eq!(status.progress, Some(40));
        assert_eq!(terminal.turn, 4);
        assert_eq!(terminal.foreground.as_ref().unwrap().cwd, "/w/sub");
        assert_eq!((terminal.cols, terminal.rows), (200, 120));
        // The raw JSON is still there, fields this crate does not know included.
        assert_eq!(terminal.raw(), &raw);
        assert_eq!(terminal.into_raw(), raw);
    }

    #[test]
    fn unknown_words_pass_through_unchanged() {
        let terminal = Terminal::from_raw(json!({
            "address": "t1", "state": "hibernating",
            "status": {"state": "pondering", "kind": "riddle"}, "reason": "moon_phase"
        }))
        .unwrap();
        assert_eq!(terminal.state, "hibernating");
        assert!(!terminal.is_live() && !terminal.is_finished());
        let status = terminal.status.as_ref().unwrap();
        assert_eq!((status.state.as_str(), status.kind.as_deref()), ("pondering", Some("riddle")));
        assert_eq!(terminal.reason.as_deref(), Some("moon_phase"));
    }

    #[test]
    fn a_sparse_record_and_a_broken_one() {
        let terminal =
            Terminal::from_raw(json!({"address": "t2", "state": "finished", "exit_code": 3})).unwrap();
        assert!(terminal.is_finished());
        assert_eq!(terminal.exit_code, Some(3));
        assert_eq!(terminal.status, None);
        assert!(matches!(Terminal::from_raw(json!({"state": "live"})), Err(EngineError::Protocol(_))));
    }

    #[test]
    fn local_and_remote_addresses() {
        assert!(is_local_address("t7"));
        assert!(is_local_address("review"));
        assert!(!is_local_address("studio/t7"));
    }
}
