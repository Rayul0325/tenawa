//! `end_session`: end a session's program and remove the session.

use super::line::Lines;
use super::{Entered, LINE_TIME_LIMIT, enter, refusal, session_input};
use crate::{BoxFuture, Call, Input, InputSpec, Tool};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_engine::EngineExt;

pub(super) struct EndSession {
    pub(super) lines: Arc<Lines>,
}

impl Tool for EndSession {
    fn name(&self) -> &'static str {
        "end_session"
    }

    fn about(&self) -> &'static str {
        "End a session: its program is ended the engine's way (hangup, then terminate, then kill) and the session is removed. `exit` says how the program ended."
    }

    fn input(&self) -> InputSpec {
        session_input()
    }

    fn time_limit(&self) -> Duration {
        LINE_TIME_LIMIT
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let own = match enter(&self.lines, call, &input).await? {
                Entered::Elsewhere(answer) => return Ok(answer),
                Entered::Here(own) => own,
            };
            let id = &own.id;
            let ended = call.engine().kill(id).await.map_err(|error| refusal(&error, id))?;
            if !ended.is_finished() {
                return Err(ToolError::new(
                    ErrorCode::EngineError,
                    format!("The engine was asked to end the program of \"{id}\", and it still runs."),
                ));
            }
            match call.engine().remove(id).await {
                Ok(_) => {}
                // Somebody else removed it in this moment: it is gone all the same.
                Err(error) if error.is_not_found() => {}
                Err(error) => {
                    let mut failure = error.to_tool_error();
                    failure.message = format!(
                        "The program of \"{id}\" has ended, but its session could not be removed: {}",
                        failure.message
                    );
                    return Err(failure);
                }
            }
            Ok(json!({
                "ok": true,
                "id": id,
                "exit": {"code": ended.exit_code, "signal": ended.signal, "reason": ended.reason}
            }))
        })
    }
}
