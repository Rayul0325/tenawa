//! The hidden mark of a session, written where the session lives.

use serde_json::json;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_session::Audience;
use tenawa_store::{Mark, StoreError};
use tenawa_tools::ThisComputer;

/// Put the hidden mark on the session `id` names (an address,
/// `<host>/<address>` or a name) of the computer `this`, or take it off.
/// The session must be a running one of that computer; a finished one
/// needs no mark, its marks are forgotten. The mark goes into that
/// computer's own store and nowhere else.
///
/// The answer is `{id, host, name, hidden, changed}`.
pub async fn set_hidden(this: &ThisComputer, id: &str, hidden: bool) -> ToolResult {
    let sessions = this.sessions(Audience::Inside).await?;
    let row = sessions.find(id)?.clone();
    let store = this.store();
    let changed = if hidden {
        store.set_mark(Mark::Hidden, &row.id).map_err(store_failure)?
    } else {
        // The mark may have been written under either spelling of the id.
        let bare = store.clear_mark(Mark::Hidden, &row.id).map_err(store_failure)?;
        let qualified = store.clear_mark(Mark::Hidden, &row.qualified_id()).map_err(store_failure)?;
        bare || qualified
    };
    // The watcher of this computer is told at once, and looks: from now on
    // it knows nothing of a hidden session, whatever becomes of the
    // session or of its mark before the next regular look.
    this.note_hidden(&row.id, hidden);
    Ok(json!({"id": row.id, "host": row.host, "name": row.name, "hidden": hidden, "changed": changed}))
}

fn store_failure(error: StoreError) -> ToolError {
    ToolError::new(ErrorCode::Internal, format!("tenawa could not use its own files: {error}."))
}
