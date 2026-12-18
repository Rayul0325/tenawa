//! `say`: text and Enter into a session.

use super::line::Lines;
use super::{Entered, LINE_TIME_LIMIT, enter, refusal, screen_must_be, sent, session_input};
use crate::input::invalid;
use crate::{BoxFuture, Call, Input, InputSpec, Kind, Tool};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_engine::{EngineError, EngineExt, SendOptions};
use tenawa_session::SessionState;

/// The most characters one text may have.
const MAX_TEXT_CHARS: usize = 20_000;
/// The most characters a `screen_token` input may have (a token has 16).
pub(super) const MAX_TOKEN_CHARS: usize = 64;
/// The engine's word for refusing text to a program that waits for an answer.
const KIND_BLOCKED: &str = "blocked";

pub(super) struct Say {
    pub(super) lines: Arc<Lines>,
}

impl Tool for Say {
    fn name(&self) -> &'static str {
        "say"
    }

    fn about(&self) -> &'static str {
        "Send text to a session, followed by Enter. The text goes in exactly as given. A session that waits for an answer refuses it (needs_answer): answer its dialog with `press`, or repeat with `force: true` and the `screen_token` of the screen you saw. A `screen_token`, whenever given, must still be the screen's (screen_changed brings the screen as it is now)."
    }

    fn input(&self) -> InputSpec {
        session_input()
            .required("text", Kind::text(MAX_TEXT_CHARS), "The text, sent unchanged and followed by Enter.")
            .optional("force", Kind::Flag, "Send even though the session waits for an answer; then `screen_token` is required.")
            .optional(
                "screen_token",
                Kind::text(MAX_TOKEN_CHARS),
                "The token of the screen you saw (from `look` or `my_turn`). Nothing is sent when the screen is another one now.",
            )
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
            let text = input.required_text("text")?;
            let force = input.flag("force").unwrap_or(false);
            let seen = input.text("screen_token");
            let waits = own.state == SessionState::Blocked;

            // The rules, in their order; the first that applies is the answer.
            // (1, a finished session, was settled when the turn came.)
            if waits && !force {
                return Err(ToolError::new(
                    ErrorCode::NeedsAnswer,
                    format!(
                        "\"{}\" waits for an answer, and text would answer its dialog. Look at its screen; then answer with `press`, or repeat with `force: true` and that screen's `screen_token`.",
                        own.id
                    ),
                ));
            }
            if waits && seen.is_none() {
                return Err(invalid(
                    "`screen_token` is required with `force` for a session that waits for an answer: look at its screen first.",
                ));
            }
            if let Some(seen) = seen {
                screen_must_be(call, &own.id, seen).await?;
            }

            // Forced only when the session waits and its screen is the one
            // the caller saw. Should the session start to wait in this
            // very moment, the engine refuses, and that is `needs_answer`.
            let options = SendOptions { force: waits, ..SendOptions::default() };
            call.engine().send(&own.id, text, &options).await.map_err(|error| refused(&error, &own.id))?;
            Ok(Value::Object(sent(call, &own.id, own.turn).await))
        })
    }
}

/// What the engine's refusal of a send is to the caller.
fn refused(error: &EngineError, id: &str) -> ToolError {
    if error.kind() == Some(KIND_BLOCKED) {
        return ToolError::new(
            ErrorCode::NeedsAnswer,
            format!(
                "\"{id}\" started to wait for an answer just now; nothing was sent. Look at its screen first."
            ),
        );
    }
    refusal(error, id)
}
