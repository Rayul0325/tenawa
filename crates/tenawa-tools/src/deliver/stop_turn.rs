//! `stop_turn`: the engine's stop key, once.

use super::line::Lines;
use super::{Entered, LINE_TIME_LIMIT, enter, refusal, sent, session_input};
use crate::{BoxFuture, Call, Input, InputSpec, Tool};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tenawa_core::ToolResult;
use tenawa_engine::EngineExt;

pub(super) struct StopTurn {
    pub(super) lines: Arc<Lines>,
}

impl Tool for StopTurn {
    fn name(&self) -> &'static str {
        "stop_turn"
    }

    fn about(&self) -> &'static str {
        "Stop what a session is doing right now, without ending it: the engine presses its stop key once and `outcome` is the engine's word for what it then saw (such as stopped, exited, still_working, unknown). Nothing harder is tried."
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
            // Once, with the engine's own watching time, and whatever it saw is the answer.
            let stopped =
                call.engine().interrupt(&own.id, None).await.map_err(|error| refusal(&error, &own.id))?;
            let mut result = sent(call, &own.id, own.turn).await;
            result.insert("outcome".to_string(), json!(stopped.outcome));
            Ok(Value::Object(result))
        })
    }
}
