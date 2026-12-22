//! The 27 fixed error codes and the error value every tool returns.
//!
//! The set is closed. A task that seems to need a new code stops and reports
//! instead of adding one.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fmt;

/// One of the 27 fixed error codes. Serialized as its snake_case word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    EngineDown,
    EngineTooOld,
    HostUnavailable,
    HostUnknown,
    MainUnreachable,
    NotFound,
    Ambiguous,
    NotRunning,
    InvalidInput,
    NeedsAnswer,
    ScreenChanged,
    FolderMissing,
    FolderExists,
    NotGit,
    UnknownAgent,
    UnknownFunction,
    Excluded,
    EngineError,
    Unsupported,
    LimitsUnavailable,
    SearchFailed,
    SlowDown,
    Timeout,
    Unauthorized,
    ForbiddenLevel,
    ServerUnreachable,
    Internal,
}

impl ErrorCode {
    /// Every code, in the order the product rules list them.
    pub const ALL: [ErrorCode; 27] = [
        ErrorCode::EngineDown,
        ErrorCode::EngineTooOld,
        ErrorCode::HostUnavailable,
        ErrorCode::HostUnknown,
        ErrorCode::MainUnreachable,
        ErrorCode::NotFound,
        ErrorCode::Ambiguous,
        ErrorCode::NotRunning,
        ErrorCode::InvalidInput,
        ErrorCode::NeedsAnswer,
        ErrorCode::ScreenChanged,
        ErrorCode::FolderMissing,
        ErrorCode::FolderExists,
        ErrorCode::NotGit,
        ErrorCode::UnknownAgent,
        ErrorCode::UnknownFunction,
        ErrorCode::Excluded,
        ErrorCode::EngineError,
        ErrorCode::Unsupported,
        ErrorCode::LimitsUnavailable,
        ErrorCode::SearchFailed,
        ErrorCode::SlowDown,
        ErrorCode::Timeout,
        ErrorCode::Unauthorized,
        ErrorCode::ForbiddenLevel,
        ErrorCode::ServerUnreachable,
        ErrorCode::Internal,
    ];

    /// The wire word for this code.
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::EngineDown => "engine_down",
            ErrorCode::EngineTooOld => "engine_too_old",
            ErrorCode::HostUnavailable => "host_unavailable",
            ErrorCode::HostUnknown => "host_unknown",
            ErrorCode::MainUnreachable => "main_unreachable",
            ErrorCode::NotFound => "not_found",
            ErrorCode::Ambiguous => "ambiguous",
            ErrorCode::NotRunning => "not_running",
            ErrorCode::InvalidInput => "invalid_input",
            ErrorCode::NeedsAnswer => "needs_answer",
            ErrorCode::ScreenChanged => "screen_changed",
            ErrorCode::FolderMissing => "folder_missing",
            ErrorCode::FolderExists => "folder_exists",
            ErrorCode::NotGit => "not_git",
            ErrorCode::UnknownAgent => "unknown_agent",
            ErrorCode::UnknownFunction => "unknown_function",
            ErrorCode::Excluded => "excluded",
            ErrorCode::EngineError => "engine_error",
            ErrorCode::Unsupported => "unsupported",
            ErrorCode::LimitsUnavailable => "limits_unavailable",
            ErrorCode::SearchFailed => "search_failed",
            ErrorCode::SlowDown => "slow_down",
            ErrorCode::Timeout => "timeout",
            ErrorCode::Unauthorized => "unauthorized",
            ErrorCode::ForbiddenLevel => "forbidden_level",
            ErrorCode::ServerUnreachable => "server_unreachable",
            ErrorCode::Internal => "internal",
        }
    }

    /// The code for a wire word, if it is one of the 27.
    pub fn parse(word: &str) -> Option<ErrorCode> {
        ErrorCode::ALL.into_iter().find(|code| code.as_str() == word)
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A failed tool call: `{error: <code>, message: <one sentence>, ...extra}`.
///
/// It also carries, for tenawa's own bookkeeping and never for a caller, the
/// engine's stable word for the refusal that caused it ([`ToolError::engine_kind`]).
/// That word is no part of the error's value: it is left out of
/// [`ToolError::to_json`], out of `extra`, and out of equality (two errors
/// that say the same to a caller are equal, whatever the engine said).
#[derive(Debug, Clone)]
pub struct ToolError {
    pub code: ErrorCode,
    /// One sentence for the caller. Never contains secrets or screen text.
    pub message: String,
    /// Extra fields some codes carry (`candidates`, `retry_after_s`, `screen`,
    /// `screen_token`, ...). Never uses the keys `error` or `message`.
    pub extra: Map<String, Value>,
    /// The engine's own word for the refusal (`data.kind`), as it said it and
    /// not yet checked. Not serialized: see [`ToolError::engine_kind`].
    engine_kind: Option<String>,
}

impl PartialEq for ToolError {
    fn eq(&self, other: &ToolError) -> bool {
        self.code == other.code && self.message == other.message && self.extra == other.extra
    }
}

impl ToolError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        ToolError { code, message: message.into(), extra: Map::new(), engine_kind: None }
    }

    /// Keep the engine's word for the refusal that caused this error. The
    /// word is only carried here, as tenawa's own note: it is never sent to a
    /// caller (not in [`ToolError::to_json`], not in `extra`) and is not
    /// read back by [`ToolError::from_json`]. Its use is to be written down
    /// in the call history after a shape check (see `tenawa-store`).
    #[must_use]
    pub fn with_engine_kind(mut self, word: Option<&str>) -> Self {
        self.engine_kind = word.map(str::to_string);
        self
    }

    /// The engine's word for the refusal that caused this error, if the error
    /// came from one and the engine gave a word. Unchecked text from outside
    /// tenawa: whoever stores it has to check its shape first.
    pub fn engine_kind(&self) -> Option<&str> {
        self.engine_kind.as_deref()
    }

    /// The failure of an operation that cannot work on Windows yet: the code
    /// `unsupported` and a sentence that says what, and that it is Windows.
    pub fn unsupported_on_windows(what: &str) -> Self {
        ToolError::new(ErrorCode::Unsupported, format!("{what} is not supported on Windows yet."))
    }

    /// Attach an extra field. The reserved keys `error` and `message` are ignored.
    #[must_use]
    pub fn with(mut self, key: &str, value: impl Into<Value>) -> Self {
        if key != "error" && key != "message" {
            self.extra.insert(key.to_string(), value.into());
        }
        self
    }

    /// The JSON object sent to callers.
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("error".to_string(), Value::String(self.code.as_str().to_string()));
        object.insert("message".to_string(), Value::String(self.message.clone()));
        for (key, value) in &self.extra {
            object.insert(key.clone(), value.clone());
        }
        Value::Object(object)
    }

    /// Read back an error object produced by [`ToolError::to_json`]
    /// (used where a result crosses a process or computer boundary).
    pub fn from_json(value: &Value) -> Option<ToolError> {
        let object = value.as_object()?;
        let code = ErrorCode::parse(object.get("error")?.as_str()?)?;
        let message = object.get("message").and_then(Value::as_str).unwrap_or_default().to_string();
        let extra = object
            .iter()
            .filter(|(key, _)| key.as_str() != "error" && key.as_str() != "message")
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        Some(ToolError { code, message, extra, engine_kind: None })
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ToolError {}

/// What every tool returns: a JSON object, or one of the 27 errors.
pub type ToolResult<T = Value> = Result<T, ToolError>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// The engine's word is tenawa's own note: no caller is sent it, it is not
    /// in `extra`, it is not read back from a wire object, and it is no part
    /// of what makes two errors equal.
    #[test]
    fn the_engine_word_is_carried_and_never_sent() {
        let error = ToolError::new(ErrorCode::EngineError, "the engine said no")
            .with_engine_kind(Some("status_mismatch"));
        assert_eq!(error.engine_kind(), Some("status_mismatch"));
        let json = error.to_json();
        assert_eq!(json, serde_json::json!({"error": "engine_error", "message": "the engine said no"}));
        assert!(!json.to_string().contains("status_mismatch"));
        assert!(error.extra.is_empty());
        let back = ToolError::from_json(&json).unwrap();
        assert_eq!(back.engine_kind(), None);
        assert_eq!(back, error, "the word takes no part in equality");
        assert_eq!(error.clone().with_engine_kind(None).engine_kind(), None);
    }

    /// An error object that comes back as JSON (from a joined computer, say) is read as what it
    /// says to a caller: whatever it carries under `kind`, or any other key, is not the engine's
    /// word, which only the conversion of an engine refusal on this computer sets.
    #[test]
    fn an_error_read_back_from_json_has_no_word_of_the_engine_whatever_it_carries() {
        for key in ["kind", "engine_kind", "data"] {
            let mut wire = serde_json::json!({"error": "engine_error", "message": "the engine said no"});
            wire[key] = serde_json::json!("blocked");
            let back = ToolError::from_json(&wire).unwrap();
            assert_eq!(back.engine_kind(), None, "{key}");
            assert_eq!(back.code, ErrorCode::EngineError);
        }
    }

    #[test]
    fn there_are_exactly_27_distinct_codes() {
        let words: HashSet<&str> = ErrorCode::ALL.iter().map(|c| c.as_str()).collect();
        assert_eq!(words.len(), 27);
    }

    #[test]
    fn words_round_trip_and_match_serde() {
        for code in ErrorCode::ALL {
            assert_eq!(ErrorCode::parse(code.as_str()), Some(code));
            assert_eq!(serde_json::to_value(code).unwrap(), Value::String(code.as_str().to_string()));
        }
        assert_eq!(ErrorCode::parse("nope"), None);
    }

    #[test]
    fn error_object_shape_and_round_trip() {
        let error = ToolError::new(ErrorCode::SlowDown, "Too many calls.")
            .with("retry_after_s", 12)
            .with("error", "ignored");
        let json = error.to_json();
        assert_eq!(json["error"], "slow_down");
        assert_eq!(json["message"], "Too many calls.");
        assert_eq!(json["retry_after_s"], 12);
        assert_eq!(ToolError::from_json(&json), Some(error));
    }
}
