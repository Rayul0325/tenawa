//! What can go wrong when talking to the engine, and how it maps to the
//! tool-facing error codes.

use serde_json::Value;
use std::time::Duration;
use tenawa_core::engine::UPGRADE_HINT;
use tenawa_core::{ErrorCode, ToolError};

/// The engine's `data.kind` for "no such terminal".
pub const KIND_NOT_FOUND: &str = "not_found";
/// The engine's `data.kind` for "that terminal's program has ended".
pub const KIND_FINISHED: &str = "finished";

/// A refusal by the engine, exactly as it said it.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    /// JSON-RPC error code (`-32000` for engine refusals).
    pub code: i64,
    /// The engine's stable word for the refusal (`data.kind`), unchanged.
    pub kind: Option<String>,
    /// The engine's own reason, unchanged.
    pub message: String,
    /// The engine's hint (`data.hint`), unchanged.
    pub hint: Option<String>,
    /// The whole JSON-RPC `error` object as the engine sent it.
    pub raw: Value,
}

/// A failed conversation with the engine.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum EngineError {
    /// No engine, or its socket cannot be reached. Nothing was executed.
    #[error("cannot reach the engine: {reason}")]
    Down { reason: String },
    /// The engine answered but is older than tenawa supports.
    #[error("engine version {version} is older than the supported minimum {minimum}")]
    TooOld { version: String, minimum: String },
    /// The call was sent and no answer came in time. It may still have run.
    #[error("no answer to `{method}` within {limit:?}")]
    Timeout { method: String, limit: Duration },
    /// The engine refused the call.
    #[error("{}", .0.message)]
    Refused(Refusal),
    /// A typed call named a terminal on another computer the engine knows
    /// (`machine/t7`). Those are reachable only through the raw
    /// [`crate::Engine::call`].
    #[error("`{terminal}` is not a terminal of this computer")]
    NotLocal { terminal: String },
    /// A function that would stop or restart the engine. tenawa never calls
    /// those, whoever asks; nothing was sent.
    #[error("`{method}` stops or restarts the engine and is never called")]
    Excluded { method: String },
    /// The service serves only its own computer (decisions 0102 and 0116): this method is not one
    /// of those it sends, and nothing was sent.
    #[error("`{method}` is not sent by a service that serves only this computer")]
    NotSent { method: String },
    /// Input for an attach stream that is already over.
    #[error("the attach stream has ended")]
    StreamEnded,
    /// The engine sent something that is not the documented protocol.
    #[error("unexpected engine answer: {0}")]
    Protocol(String),
    /// Something that cannot work on this operating system yet. Nothing was done. (Nothing in this
    /// crate makes it any more: talking to the engine and starting it both work on Windows. The
    /// variant stays for the tool-facing mapping below.)
    #[error("{what} is not supported on Windows yet")]
    Unsupported { what: String },
}

impl EngineError {
    pub(crate) fn down(reason: impl Into<String>) -> EngineError {
        EngineError::Down { reason: reason.into() }
    }

    /// The engine's stable `data.kind` of a refusal, unchanged.
    pub fn kind(&self) -> Option<&str> {
        match self {
            EngineError::Refused(refusal) => refusal.kind.as_deref(),
            _ => None,
        }
    }

    /// The engine said the terminal does not exist.
    pub fn is_not_found(&self) -> bool {
        self.kind() == Some(KIND_NOT_FOUND)
    }

    /// The engine said the terminal's program has ended (callers map this to
    /// `not_running`).
    pub fn is_finished(&self) -> bool {
        self.kind() == Some(KIND_FINISHED)
    }

    /// The engine cannot be reached.
    pub fn is_down(&self) -> bool {
        matches!(self, EngineError::Down { .. })
    }

    /// The engine cannot be reached because Windows refused to open its pipe with access denied (and for no
    /// other reason): nothing is known about who started the engine. Only the pipe of Windows says this, so
    /// it is false on every other system.
    pub fn is_access_denied(&self) -> bool {
        matches!(self, EngineError::Down { reason } if crate::pipe_trust::is_access_denied_reason(reason))
    }

    /// The tool-facing error for this failure.
    ///
    /// `engine_down`, `engine_too_old`, `timeout`; the engine's "not found"
    /// (and a terminal that is not on this computer) becomes `not_found`; a
    /// function tenawa never calls is `excluded`, one a read-only service does not send is
    /// `unsupported`; any other refusal is
    /// `engine_error` carrying the engine's own reason.
    ///
    /// `engine_too_old` says how to upgrade in its message, so that every
    /// caller is told, whichever entrance it came through.
    pub fn to_tool_error(&self) -> ToolError {
        match self {
            EngineError::Down { .. } => {
                ToolError::new(ErrorCode::EngineDown, "The engine on this computer cannot be reached.")
            }
            EngineError::TooOld { version, minimum } => ToolError::new(
                ErrorCode::EngineTooOld,
                format!(
                    "The engine is version {version}; version {minimum} or newer is needed. {UPGRADE_HINT}"
                ),
            ),
            EngineError::Timeout { method, limit } => ToolError::new(
                ErrorCode::Timeout,
                format!(
                    "The engine did not answer `{method}` within {} s; the call may still have run.",
                    limit.as_secs_f64()
                ),
            ),
            EngineError::Refused(refusal) if self.is_not_found() => {
                ToolError::new(ErrorCode::NotFound, refusal.message.clone())
                    .with_engine_kind(refusal.kind.as_deref())
            }
            EngineError::Refused(refusal) => ToolError::new(ErrorCode::EngineError, refusal.message.clone())
                .with_engine_kind(refusal.kind.as_deref()),
            EngineError::NotLocal { .. } => ToolError::new(ErrorCode::NotFound, self.to_string()),
            EngineError::Excluded { .. } => ToolError::new(ErrorCode::Excluded, self.to_string()),
            EngineError::StreamEnded | EngineError::Protocol(_) => {
                ToolError::new(ErrorCode::EngineError, self.to_string())
            }
            EngineError::Unsupported { what } => ToolError::unsupported_on_windows(what),
            // The service only reads: what it does not send is `unsupported` there.
            EngineError::NotSent { .. } => ToolError::new(ErrorCode::Unsupported, self.to_string()),
        }
    }
}

impl From<EngineError> for ToolError {
    fn from(error: EngineError) -> ToolError {
        error.to_tool_error()
    }
}

/// Read a JSON-RPC `error` object into a [`Refusal`], keeping every word.
pub(crate) fn refusal_from(error: &Value) -> Refusal {
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_string);
    Refusal {
        code: error.get("code").and_then(Value::as_i64).unwrap_or_default(),
        kind: text(error.pointer("/data/kind")),
        message: text(error.get("message")).unwrap_or_default(),
        hint: text(error.pointer("/data/hint")),
        raw: error.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_down_error_that_says_access_was_denied_is_access_denied() {
        use crate::pipe_trust::{exact_pipe_denied_reason, no_pipe_usable_reason};
        assert!(EngineError::down(exact_pipe_denied_reason("p")).is_access_denied());
        assert!(EngineError::down(no_pipe_usable_reason("s", "", 0, 1)).is_access_denied());
        assert!(!EngineError::down("no pipe named `p` exists").is_access_denied());
        assert!(!EngineError::down(no_pipe_usable_reason("s", "x", 1, 0)).is_access_denied());
        // Another kind of error never is, whatever its words.
        let words = exact_pipe_denied_reason("p");
        assert!(!EngineError::Protocol(words.clone()).is_access_denied());
        assert!(!EngineError::Unsupported { what: words }.is_access_denied());
    }

    fn refused(kind: &str, message: &str) -> EngineError {
        EngineError::Refused(refusal_from(&json!({
            "code": -32000, "message": message, "data": {"kind": kind, "hint": "a hint"}
        })))
    }

    #[test]
    fn a_refusal_keeps_every_word_of_the_engine() {
        let raw = json!({"code": -32000, "message": "t1 is blocked (permission)",
            "data": {"kind": "blocked", "hint": "read its screen first"}});
        let refusal = refusal_from(&raw);
        assert_eq!(refusal.code, -32000);
        assert_eq!(refusal.kind.as_deref(), Some("blocked"));
        assert_eq!(refusal.message, "t1 is blocked (permission)");
        assert_eq!(refusal.hint.as_deref(), Some("read its screen first"));
        assert_eq!(refusal.raw, raw);
        assert_eq!(EngineError::Refused(refusal).kind(), Some("blocked"));
    }

    #[test]
    fn tool_codes() {
        let code = |error: &EngineError| error.to_tool_error().code;
        assert_eq!(code(&EngineError::down("no socket")), ErrorCode::EngineDown);
        assert_eq!(
            code(&EngineError::TooOld { version: "0.1.2".into(), minimum: "0.1.21".into() }),
            ErrorCode::EngineTooOld
        );
        assert_eq!(
            code(&EngineError::Timeout { method: "terminal.send".into(), limit: Duration::from_secs(2) }),
            ErrorCode::Timeout
        );
        assert_eq!(code(&EngineError::NotLocal { terminal: "box/t7".into() }), ErrorCode::NotFound);
        assert_eq!(code(&EngineError::Excluded { method: "server.stop".into() }), ErrorCode::Excluded);
        assert_eq!(code(&EngineError::Protocol("bad".into())), ErrorCode::EngineError);
        assert_eq!(
            code(&EngineError::Unsupported { what: "talking to the engine".into() }),
            ErrorCode::Unsupported
        );
    }

    #[test]
    fn an_engine_that_is_too_old_says_how_to_upgrade_once() {
        let too_old = EngineError::TooOld { version: "0.1.2".into(), minimum: "0.1.21".into() };
        assert_eq!(
            too_old.to_tool_error().message,
            "The engine is version 0.1.2; version 0.1.21 or newer is needed. Upgrade the engine with `hc update`."
        );
    }

    #[test]
    fn engine_not_found_becomes_not_found_with_the_engine_reason() {
        let error = refused("not_found", "no terminal \"t99\"");
        assert!(error.is_not_found());
        let tool = error.to_tool_error();
        assert_eq!(tool.code, ErrorCode::NotFound);
        assert_eq!(tool.message, "no terminal \"t99\"");
    }

    #[test]
    fn any_other_refusal_is_engine_error_with_the_engine_reason() {
        for kind in ["blocked", "status_mismatch", "live", "finished", "never_seen_before"] {
            let error = refused(kind, "the engine's own words");
            assert!(!error.is_not_found());
            let tool = error.to_tool_error();
            assert_eq!(tool.code, ErrorCode::EngineError, "{kind}");
            assert_eq!(tool.message, "the engine's own words");
            assert_eq!(error.kind(), Some(kind));
        }
    }

    #[test]
    fn a_finished_terminal_is_distinguishable() {
        assert!(refused("finished", "t1 has finished").is_finished());
        assert!(!refused("not_found", "no terminal").is_finished());
        assert!(!EngineError::down("x").is_finished());
    }
}
