//! `keep_alive`: whether a captured session outlives its window.

use super::{handed_on, refusal, session_input};
use crate::input::invalid;
use crate::{BoxFuture, Call, Finished, Input, InputSpec, Kind, Tool};
use serde_json::json;
use std::collections::BTreeMap;
use tenawa_core::ToolResult;
use tenawa_core::engine::LABEL_KEPT;
use tenawa_engine::EngineExt;

/// The value of the label of a kept session.
const KEPT: &str = "true";
/// Setting a label to nothing removes it.
const REMOVE: &str = "";

pub(super) struct KeepAlive;

impl Tool for KeepAlive {
    fn name(&self) -> &'static str {
        "keep_alive"
    }

    fn about(&self) -> &'static str {
        "Keep a captured session when its terminal window goes away (`on: true`), or let it end with its window again (`on: false`). For a session that was not captured this changes nothing but the `kept` it shows."
    }

    fn input(&self) -> InputSpec {
        session_input().required("on", Kind::Flag, "true keeps the session, false ends the keeping.")
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let on = input.flag("on").ok_or_else(|| invalid("`on` is required."))?;
            let found = call.session(input.required_text("id")?, Finished::NotRunning).await?;
            if !found.here {
                return call.forward(&found.row.host, handed_on(&input, &found.row.id)).await;
            }
            let id = &found.row.id;
            let label =
                BTreeMap::from([(LABEL_KEPT.to_string(), if on { KEPT } else { REMOVE }.to_string())]);
            let labelled = call.engine().label(id, &label).await.map_err(|error| refusal(&error, id))?;
            // What the engine now holds, not what was asked for.
            let kept = labelled.labels.get(LABEL_KEPT).is_some_and(|value| value == KEPT);
            Ok(json!({"id": id, "kept": kept}))
        })
    }
}
