//! `look`: one session's row, the bottom of its screen and its token.

use super::{MAX_ID_CHARS, row_object};
use crate::screen::read_screen_for;
use crate::{BoxFuture, Call, Finished, Input, InputSpec, Kind, Tool};
use serde_json::{Value, json};
use tenawa_core::ToolResult;

/// How many lines are shown when the caller names no number.
const DEFAULT_LINES: u32 = 80;
/// The most lines a caller may ask for.
const MAX_LINES: u32 = 400;

pub(crate) struct Look;

impl Tool for Look {
    fn name(&self) -> &'static str {
        "look"
    }

    fn about(&self) -> &'static str {
        "Show one session: its row, the bottom lines of its screen and a screen_token. Looking does not mark the session as seen."
    }

    fn input(&self) -> InputSpec {
        InputSpec::new()
            .required("id", Kind::text(MAX_ID_CHARS), "The session: its id, `<host>/<id>`, or its name.")
            .optional(
                "lines",
                Kind::integer(1, MAX_LINES as i64),
                "How many lines from the bottom (default 80). More than the screen holds reaches into the history above it.",
            )
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let lines =
                input.integer("lines").and_then(|lines| u32::try_from(lines).ok()).unwrap_or(DEFAULT_LINES);
            let found = call.session(input.required_text("id")?, Finished::NotFound).await?;
            if !found.here {
                return call.forward(&found.row.host, json!({"id": found.row.id, "lines": lines})).await;
            }
            let key = call.screen_key()?;
            let screen = read_screen_for(call, &key, &found.row.id, lines).await?;
            let mut result = row_object(&found.row);
            result.insert("screen".to_string(), json!(screen.text));
            result.insert("screen_token".to_string(), json!(screen.token));
            Ok(Value::Object(result))
        })
    }
}
