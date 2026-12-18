//! `mute`: switch one session's batched alerts off or on.

use super::{handed_on, session_input};
use crate::computers::store_failure;
use crate::input::invalid;
use crate::{BoxFuture, Call, Finished, Input, InputSpec, Kind, Tool};
use serde_json::json;
use tenawa_core::ToolResult;
use tenawa_session::qualified_id;
use tenawa_store::Mark;

pub(super) struct Mute;

impl Tool for Mute {
    fn name(&self) -> &'static str {
        "mute"
    }

    fn about(&self) -> &'static str {
        "Mute one session (`on: true`) or end its mute (`on: false`). A mute switches off only that session's batched alerts, and it ends with the session."
    }

    fn input(&self) -> InputSpec {
        session_input().required("on", Kind::Flag, "true mutes the session, false ends the mute.")
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let on = input.flag("on").ok_or_else(|| invalid("`on` is required."))?;
            let found = call.session(input.required_text("id")?, Finished::NotRunning).await?;
            if !found.here {
                return call.forward(&found.row.host, handed_on(&input, &found.row.id)).await;
            }
            // The mark lives in tenawa's own file, under the session's address.
            let id = &found.row.id;
            let store = call.store();
            if on {
                store.set_mark(Mark::Muted, id).map_err(|error| store_failure(&error))?;
            } else {
                // A mark may have been written under the full id as well.
                for spelling in [id.clone(), qualified_id(call.host(), id)] {
                    store.clear_mark(Mark::Muted, &spelling).map_err(|error| store_failure(&error))?;
                }
            }
            Ok(json!({"id": id, "muted": on}))
        })
    }
}
