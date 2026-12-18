//! `overview`: the sessions, which computers answered, and counts per state.

use super::{MAX_HOST_CHARS, MAX_QUERY_CHARS};
use crate::{BoxFuture, Call, Input, InputSpec, Kind, Tool};
use serde_json::json;
use tenawa_core::ToolResult;
use tenawa_session::{SessionRow, count_states, nfc};

/// The states a session in a list can be in (the keys of `counts`).
const STATES: &[&str] = &["working", "blocked", "error", "done", "idle", "unknown", "none"];
const SCOPE_AGENTS: &str = "agents";
const SCOPE_ALL: &str = "all";

pub(crate) struct Overview;

impl Tool for Overview {
    fn name(&self) -> &'static str {
        "overview"
    }

    fn about(&self) -> &'static str {
        "List the sessions with the state each one reports, say which computers answered, and count the sessions per state. When sessions are `blocked`, `my_turn` shows what each one asks."
    }

    fn input(&self) -> InputSpec {
        InputSpec::new()
            .optional("host", Kind::text(MAX_HOST_CHARS), "Only this computer. Left out: every computer.")
            .optional("state", Kind::Word(STATES), "Only sessions in this state.")
            .optional(
                "query",
                Kind::text(MAX_QUERY_CHARS),
                "Only sessions whose name, folder, title or program contains this text (case is ignored).",
            )
            .optional(
                "scope",
                Kind::Word(&[SCOPE_AGENTS, SCOPE_ALL]),
                "`agents` (the default): sessions running an agent. `all`: every session, plain terminals too.",
            )
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let view = call.sessions(input.text("host")).await?;
            let everything = input.text("scope") == Some(SCOPE_ALL);
            let state = input.text("state");
            let query = input.text("query").map(folded);
            let sessions: Vec<SessionRow> = view
                .rows()
                .into_iter()
                .filter(|row| everything || row.agent.is_some())
                .filter(|row| state.is_none_or(|state| row.state.as_str() == state))
                .filter(|row| query.as_deref().is_none_or(|query| mentions(row, query)))
                .collect();
            let counts = count_states(&sessions);
            Ok(json!({"hosts": view.hosts_json(), "sessions": sessions, "counts": counts}))
        })
    }
}

/// Text as it is compared: one normalization form (Korean reaches tenawa
/// composed and decomposed) and no case.
fn folded(text: &str) -> String {
    nfc(text).to_lowercase()
}

/// Whether the row's name, folder, title or program contains the (folded)
/// query.
fn mentions(row: &SessionRow, query: &str) -> bool {
    let name = row.name.as_deref().unwrap_or_default();
    [name, &row.folder, &row.title, &row.program].iter().any(|field| folded(field).contains(query))
}
