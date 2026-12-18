//! The state table: a session's state is what its program told the engine.

use crate::input::{Lifecycle, StatusInput};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// A session's state. On the wire it is the word itself.
///
/// [`SessionState::Other`] is an engine status word that is not in the table,
/// passed through unchanged. It never produces alerts and is never counted.
/// [`derive_state`] keeps such a word as `Other` even when it happens to spell
/// a tenawa word (`none`, `unknown`, `exited`); reading it back from JSON
/// cannot tell the two apart.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SessionState {
    Working,
    /// Waiting for a person's answer.
    Blocked,
    Error,
    /// Finished a turn that nobody has answered yet.
    Done,
    Idle,
    /// Reports no status, but the foreground program is a defined agent.
    Unknown,
    /// Reports no status and is not a defined agent (a bare shell included).
    None,
    /// Finished or gone. Never listed; nothing can be sent to it.
    Exited,
    /// An engine status word outside the table.
    Other(String),
}

impl SessionState {
    /// The wire word.
    pub fn as_str(&self) -> &str {
        match self {
            SessionState::Working => "working",
            SessionState::Blocked => "blocked",
            SessionState::Error => "error",
            SessionState::Done => "done",
            SessionState::Idle => "idle",
            SessionState::Unknown => "unknown",
            SessionState::None => "none",
            SessionState::Exited => "exited",
            SessionState::Other(word) => word,
        }
    }

    /// The state for a wire word (the reverse of [`SessionState::as_str`]).
    pub fn from_word(word: &str) -> SessionState {
        match word {
            "working" => SessionState::Working,
            "blocked" => SessionState::Blocked,
            "error" => SessionState::Error,
            "done" => SessionState::Done,
            "idle" => SessionState::Idle,
            "unknown" => SessionState::Unknown,
            "none" => SessionState::None,
            "exited" => SessionState::Exited,
            other => SessionState::Other(other.to_string()),
        }
    }

    /// Whether the session's program reports a status (any state but
    /// `unknown`, `none` and `exited`).
    pub fn is_reported(&self) -> bool {
        !matches!(self, SessionState::Unknown | SessionState::None | SessionState::Exited)
    }
}

impl fmt::Display for SessionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for SessionState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for SessionState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(|word| SessionState::from_word(&word))
    }
}

/// Why a `blocked` session waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitKind {
    Permission,
    Question,
    Auth,
}

impl WaitKind {
    pub fn as_str(self) -> &'static str {
        match self {
            WaitKind::Permission => "permission",
            WaitKind::Question => "question",
            WaitKind::Auth => "auth",
        }
    }

    /// The kind for an engine word; `None` for anything else (`none` included).
    pub fn parse(word: &str) -> Option<WaitKind> {
        match word {
            "permission" => Some(WaitKind::Permission),
            "question" => Some(WaitKind::Question),
            "auth" => Some(WaitKind::Auth),
            _ => None,
        }
    }
}

/// What the state table decides for one session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedState {
    pub state: SessionState,
    /// Present only when `state` is `blocked` and the program said why.
    pub wait_kind: Option<WaitKind>,
    /// `state` is `done`.
    pub unseen: bool,
}

/// The state table.
///
/// - `status`, `turn`: what the engine reports for the terminal.
/// - `seen`: the terminal's `herdr.seen` label, if any.
/// - `agent_program`: whether the foreground program is a defined agent.
pub fn derive_state(
    life: Lifecycle,
    status: Option<&StatusInput>,
    turn: u64,
    seen: Option<&str>,
    agent_program: bool,
) -> DerivedState {
    let state = match (life, status) {
        (Lifecycle::Finished, _) => SessionState::Exited,
        (Lifecycle::Live, None) if agent_program => SessionState::Unknown,
        (Lifecycle::Live, None) => SessionState::None,
        (Lifecycle::Live, Some(status)) => match status.state.as_str() {
            "working" => SessionState::Working,
            "blocked" => SessionState::Blocked,
            "error" => SessionState::Error,
            "idle" => SessionState::Idle,
            "done" if seen_matches_turn(seen, turn) => SessionState::Idle,
            "done" => SessionState::Done,
            word => SessionState::Other(word.to_string()),
        },
    };
    let wait_kind = match (&state, status) {
        (SessionState::Blocked, Some(status)) => status.kind.as_deref().and_then(WaitKind::parse),
        _ => None,
    };
    let unseen = state == SessionState::Done;
    DerivedState { state, wait_kind, unseen }
}

/// The "seen" comparison: whether the `herdr.seen` label names the current
/// turn. The label is text; it is compared as a number.
pub fn seen_matches_turn(seen: Option<&str>, turn: u64) -> bool {
    seen.and_then(|label| label.trim().parse::<u64>().ok()) == Some(turn)
}
