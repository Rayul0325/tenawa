//! The tools that send to a session: `say`, `press`, `stop_turn`,
//! `end_session`, and the two switches `mute` and `keep_alive`.
//!
//! # One line per session
//!
//! `say`, `press`, `stop_turn` and `end_session` for the same session are
//! handled one at a time in the order the calls arrived; sessions do not
//! wait for each other (the `line` module). When a call's own turn comes it
//! reads the session anew (state, turn number and, where a `screen_token` is
//! compared, the screen) and acts at once. Nothing is taken from before it
//! waited. So of two callers who looked at the same screen, the later one
//! finds another screen and is refused with `screen_changed`.
//!
//! The line belongs to the tools one call of [`tools`] returns. The service
//! has one set of tools, and so one line per session.
//!
//! # What is sent
//!
//! Exactly what the caller gave. The text of `say` is one argument of one
//! engine call (`terminal.send`: the engine pastes it and presses Enter); it
//! is not trimmed, wrapped, escaped or looked at. The keys of `press` go in
//! the given order in one engine call (`terminal.keys`); a key is pressed as
//! the key that was asked for or the call is refused, never as another key
//! (a capital letter goes as shift and its small letter). `stop_turn` is one
//! `terminal.interrupt` and nothing after it, whatever the engine saw.
//! `end_session` is `terminal.kill` (the engine's own order of ending a
//! program), then `terminal.rm`.
//!
//! # The seen mark
//!
//! After a successful `say`, `press` or `stop_turn` the session's engine
//! label `herdr.seen` is set to the turn number the session had right before
//! the sending. When the label cannot be written the call is still a
//! success, with `seen_marked: false`. Nothing else marks: not a refused or
//! failed call, not `end_session`, not the switches.
//!
//! # Other computers
//!
//! A session of another computer is handed to that computer with the call's
//! input as it is (only `id` becomes the session's `<host>/<address>`,
//! which that computer knows as its own). That computer lines the call up
//! with its own.
//!
//! # Time
//!
//! The engine holds a send back while a person is typing in that terminal
//! (up to 60 s after their last key), so the four tools of the line may take
//! 90 s (`LINE_TIME_LIMIT`). After `timeout` the engine may still do what
//! was asked.

mod end_session;
mod keep_alive;
mod line;
mod mute;
mod press;
mod say;
mod stop_turn;

use crate::first_question::apply;
use crate::read::MAX_ID_CHARS;
use crate::screen::{read_screen_for, visible_token};
use crate::{Call, Finished, Input, InputSpec, Kind, SharedTool, terminal_input};
use line::{Lines, Turn};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tenawa_core::engine::LABEL_SEEN;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_engine::{EngineError, EngineExt};
use tenawa_session::{Audience, HostContext, SessionEntry, SessionState, session_entry};
use tenawa_store::Mark;

/// How long `say`, `press`, `stop_turn` and `end_session` may take, the
/// wait in the session's line included.
pub(crate) const LINE_TIME_LIMIT: Duration = Duration::from_secs(90);

/// How many lines of the screen `screen_changed` carries: as many as `look`
/// shows when asked for no number, since it stands in for that `look`.
const CHANGED_SCREEN_LINES: u32 = 80;

/// The tools of this module. The four that stand in a session's line share
/// one set of lines.
pub fn tools() -> Vec<SharedTool> {
    let lines = Lines::new();
    vec![
        Arc::new(say::Say { lines: lines.clone() }),
        Arc::new(press::Press { lines: lines.clone() }),
        Arc::new(stop_turn::StopTurn { lines: lines.clone() }),
        Arc::new(mute::Mute),
        Arc::new(keep_alive::KeepAlive),
        Arc::new(end_session::EndSession { lines }),
    ]
}

/// An input that starts with the session `id`.
fn session_input() -> InputSpec {
    InputSpec::new().required(
        "id",
        Kind::text(MAX_ID_CHARS),
        "The session: its id, `<host>/<id>`, or its name.",
    )
}

/// The call's input for the computer the session lives on: as given, with
/// `id` as that computer knows the session.
fn handed_on(input: &Input, id: &str) -> Value {
    let mut input = input.to_json();
    input["id"] = json!(id);
    input
}

/// `not_running` for a session that has finished.
fn not_running(id: &str) -> ToolError {
    ToolError::new(ErrorCode::NotRunning, format!("\"{id}\" has finished; nothing runs there any more."))
}

/// What the engine's refusal of something asked for the session `id` is to
/// the caller. The session was found a moment ago: when the engine now says
/// that it has finished, or that it knows no such terminal (a finished
/// terminal that was removed since), it is `not_running`. Everything else is
/// passed up as the engine said it.
fn refusal(error: &EngineError, id: &str) -> ToolError {
    if error.is_finished() || error.is_not_found() { not_running(id) } else { error.to_tool_error() }
}

/// A session of this computer as it is right now.
struct Now {
    state: SessionState,
    turn: u64,
}

/// Read the session's state and turn number from the engine.
///
/// A session whose agent reports no status may ask its first question
/// before it does: then the state is what its screen tells
/// ([`crate::first_question`]). Which sessions are hidden is read first,
/// so that the screen of a hidden session is not read; when the marks cannot
/// be read nothing is read from any screen.
async fn read_now(call: &Call, id: &str) -> Result<Now, EngineError> {
    let terminal = call.engine().get(id).await?;
    let hidden = call.store().marked(Mark::Hidden).ok();
    let known_hidden = hidden.clone().unwrap_or_default();
    let marks = HostContext { host: call.host().to_string(), hidden: known_hidden, ..HostContext::default() };
    let agents = |program: &str, argv: &[String]| call.agents().agent_for(program, argv).map(str::to_string);
    Ok(match session_entry(&marks, &terminal_input(&terminal), &agents, Audience::Inside) {
        SessionEntry::Running(row) => {
            let mut rows = [*row];
            if hidden.is_some() {
                let told = call.context().this_computer().questions_told(&rows, false).await;
                apply(&mut rows, &told);
            }
            let [row] = rows;
            Now { state: row.state, turn: row.turn }
        }
        SessionEntry::Exited(_) | SessionEntry::Absent => {
            Now { state: SessionState::Exited, turn: terminal.turn }
        }
    })
}

/// A call whose turn has come for a session of this computer.
struct OwnTurn {
    /// The session's address.
    id: String,
    /// Its state, read when the turn came.
    state: SessionState,
    /// Its turn number, read when the turn came.
    turn: u64,
    /// Held until the call is through; dropping it lets the next call go.
    _turn: Turn,
}

/// Where a call of one of the four tools of the line ended up.
enum Entered {
    /// The session lives on another computer, which has answered.
    Elsewhere(Value),
    /// The session lives here, runs, and it is this call's turn.
    Here(OwnTurn),
}

/// Find the session of a call, hand the call over when it lives on another
/// computer, and otherwise wait for the call's turn in the session's line
/// and read the session then. A session that has finished by then is
/// `not_running`.
async fn enter(lines: &Arc<Lines>, call: &Call, input: &Input) -> ToolResult<Entered> {
    let arrival = lines.arrive();
    let found = call.session(input.required_text("id")?, Finished::NotRunning).await?;
    if !found.here {
        // It will stand in a line of that computer, not in one of these.
        drop(arrival);
        let answer = call.forward(&found.row.host, handed_on(input, &found.row.id)).await?;
        return Ok(Entered::Elsewhere(answer));
    }
    let id = found.row.id;
    let Some(turn) = arrival.join(&id).await else {
        return Err(ToolError::new(
            ErrorCode::Internal,
            format!("The line of \"{id}\" broke; nothing was sent."),
        ));
    };
    let now = read_now(call, &id).await.map_err(|error| refusal(&error, &id))?;
    if now.state == SessionState::Exited {
        return Err(not_running(&id));
    }
    Ok(Entered::Here(OwnTurn { id, state: now.state, turn: now.turn, _turn: turn }))
}

/// Refuse with `screen_changed`, carrying the screen as it is now and its
/// token, unless the visible screen of `id` still is the one `seen` names.
async fn screen_must_be(call: &Call, id: &str, seen: &str) -> ToolResult<()> {
    let key = call.screen_key()?;
    let now = visible_token(call.engine(), &key, id).await.map_err(|error| refusal(&error, id))?;
    if now == seen {
        return Ok(());
    }
    let screen =
        read_screen_for(call, &key, id, CHANGED_SCREEN_LINES).await.map_err(|error| refusal(&error, id))?;
    Err(ToolError::new(
        ErrorCode::ScreenChanged,
        format!(
            "The screen of \"{id}\" is not the one this `screen_token` names; nothing was sent. Read `screen`, decide again, and use the new `screen_token`."
        ),
    )
    .with("screen", screen.text)
    .with("screen_token", screen.token))
}

/// What follows a successful sending: the seen mark at the turn the session
/// had right before, then the state read again. Gives the fields every
/// sending tool answers with: `{ok, id, state_after, seen_marked}`.
async fn sent(call: &Call, id: &str, turn_before: u64) -> Map<String, Value> {
    let mark = BTreeMap::from([(LABEL_SEEN.to_string(), turn_before.to_string())]);
    let seen_marked = call.engine().label(id, &mark).await.is_ok();
    // The sending happened. Not being able to read the state after it is
    // not the call's failure: the caller must not send the same again.
    let state_after = read_now(call, id).await.map_or(Value::Null, |now| json!(now.state));

    let mut result = Map::new();
    result.insert("ok".to_string(), json!(true));
    result.insert("id".to_string(), json!(id));
    result.insert("state_after".to_string(), state_after);
    result.insert("seen_marked".to_string(), json!(seen_marked));
    result
}
