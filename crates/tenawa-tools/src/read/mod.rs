//! The read tools: `overview`, `my_turn`, `look`, `whats_new`, `history`
//! and `engine_functions`.
//!
//! None of them changes anything: not in the engine (looking does not mark
//! a session as seen) and not in tenawa's files, apart from the history
//! line every call gets.

mod engine_functions;
mod history;
mod look;
mod my_turn;
mod overview;
mod waits;
mod whats_new;

use crate::SharedTool;
use serde_json::{Map, Value};
use std::sync::Arc;
use tenawa_session::SessionRow;

/// The longest host name an input may carry, in characters.
pub(crate) const MAX_HOST_CHARS: usize = 64;
/// The longest session id or name an input may carry, in characters.
pub(crate) const MAX_ID_CHARS: usize = 200;
/// The longest search text an input may carry, in characters.
pub(crate) const MAX_QUERY_CHARS: usize = 200;

/// The tools of this module.
pub fn tools() -> Vec<SharedTool> {
    vec![
        Arc::new(overview::Overview),
        Arc::new(my_turn::MyTurn::new()),
        Arc::new(look::Look),
        Arc::new(whats_new::WhatsNew),
        Arc::new(history::History),
        Arc::new(engine_functions::EngineFunctions),
    ]
}

/// A session row as a JSON object, to add `screen` and `screen_token` to.
/// A row holds only text, numbers and flags, so it always is an object.
pub(crate) fn row_object(row: &SessionRow) -> Map<String, Value> {
    match serde_json::to_value(row) {
        Ok(Value::Object(fields)) => fields,
        _ => Map::new(),
    }
}
