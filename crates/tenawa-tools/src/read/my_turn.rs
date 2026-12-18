//! `my_turn`: what needs the owner now, and, with `wait`, a call that is
//! kept open until something new needs the owner.
//!
//! # Keeping watch
//!
//! With `wait` the call asks for the sessions again every [`WATCH_EVERY`]
//! until a session waits for the owner that is not named in `after` (the
//! `mark` of an earlier answer), or the time is over, and then answers as an
//! ordinary call would: `woke` says which sessions ended the wait, `mark`
//! names what waits now. Both are made from ONE reading of the sessions (the
//! one that ended the wait, or, when the time is over, one made then), so
//! every waiting session that `mark` names and `after` did not is in `woke`:
//! nothing can be in a `mark` without having been told once. The rule of what
//! is new is [`tenawa_session::woke_by`].
//!
//! Which sessions are looked at does not depend on who calls. The rows the
//! rule is given are the rows an *outside* caller may see, also for an inside
//! caller (the answer itself is made for the caller's own eyes, as always):
//! a hidden session, and one that cannot be told about right now, ends
//! nobody's wait and is in neither `woke` nor `mark`: when a watch ends says
//! nothing about hidden sessions. That is all this promises. How long an
//! inside caller's call takes to build its answer is another matter: it reads
//! the screens of the waiting sessions that caller may see, hidden ones too,
//! and the duration is written to the history (`docs/tracking/findings.md`).
//!
//! A watch holds its call open for up to [`WAIT_MAX_S`] seconds. Outside
//! callers may hold only a few at once ([`super::waits`]). Time is
//! `tokio::time` only, so that a test can stop the clock.

use super::row_object;
use super::waits::{OpenWaits, Slot};
use crate::guard::SlowDown;
use crate::input::invalid;
use crate::screen::{ScreenView, read_screen_for};
use crate::sessions::SessionsView;
use crate::{BoxFuture, Call, Input, InputSpec, Kind, Tool};
use serde_json::{Map, Value, json};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_session::{Audience, MARK_MAX_CHARS, SessionRow, SessionState, WaitMark, woke_by};
use tenawa_store::chrono::{DateTime, TimeDelta, Utc};

/// How many lines of a waiting session's screen are shown.
const WAITING_LINES: u32 = 40;

/// The longest `wait`, in seconds. A call through a tunnel may be cut at
/// about 100 seconds, and an app that holds a call this long was seen to
/// wait for it.
pub(crate) const WAIT_MAX_S: i64 = 50;

/// How often a watch asks for the sessions again.
const WATCH_EVERY: Duration = Duration::from_secs(2);

/// What a call without `wait` may take: the limit every read tool has.
const NO_WAIT_LIMIT: Duration = Duration::from_secs(30);

/// What a call with `wait` may take beyond the wait itself: the limit of
/// the read tools. The answer after the wait is made within a little less,
/// so that the tool ends before its time limit does.
const AFTER_THE_WAIT: Duration = Duration::from_secs(30);

/// What the answer after the wait may take: the part of [`AFTER_THE_WAIT`]
/// that leaves room for the caller to get it. Its worst case is one reading
/// of the sessions (a joined computer that does not answer is given 10 s)
/// and the screens within [`SCREENS_BUDGET`].
const ANSWER_BUDGET: Duration = Duration::from_secs(25);

/// How long the screens of the waiting sessions may be read for, after a
/// wait. A screen that is not read by then is `null`, as one that cannot be
/// read is: the news that ended the wait is not lost for a slow computer.
const SCREENS_BUDGET: Duration = Duration::from_secs(10);

pub(crate) struct MyTurn {
    /// The watches that outside callers hold open.
    waits: Arc<OpenWaits>,
}

impl MyTurn {
    pub(crate) fn new() -> MyTurn {
        MyTurn { waits: Arc::new(OpenWaits::default()) }
    }

    /// A place for a watch of this call, when the caller must hold one: an
    /// outside caller's. `slow_down` when it holds as many as it may.
    fn place_for(&self, call: &Call, seconds: i64) -> ToolResult<Option<Slot>> {
        let caller = call.caller();
        if caller.is_inside() {
            return Ok(None);
        }
        let who = caller.connection_id().map_or_else(|| caller.guard_key(), |id| format!("id:{id}"));
        let now = call.now();
        let until = now + TimeDelta::seconds(seconds);
        self.waits.admit(&who, until, now).map(Some).map_err(slow_down)
    }
}

impl Tool for MyTurn {
    fn name(&self) -> &'static str {
        "my_turn"
    }

    fn about(&self) -> &'static str {
        "Show what needs the owner now: the sessions that wait for an answer or report an error (longest waiting first, each with the bottom of its screen and a screen_token), and the sessions whose finished turn nobody has answered yet. For a session that waits, the bottom of its screen shows what it asks and which choices it offers. To keep watch, give `wait` (seconds): the call then answers as soon as a session starts to wait that is not named in `after`, or when the time is over. The answer carries `mark` (the sessions that wait now) and `woke` (the sessions that ended the wait). When `woke` is empty, nothing new happened: call again with the same `wait` and the returned `mark` as `after` to keep watching."
    }

    fn input(&self) -> InputSpec {
        InputSpec::new()
            .optional(
                "wait",
                Kind::Integer { min: 1, max: WAIT_MAX_S },
                "Keep watch for this many seconds, 1 to 50: answer as soon as a session starts to wait for the owner, or when the time is over.",
            )
            .optional(
                "after",
                Kind::text(MARK_MAX_CHARS),
                "The `mark` of an earlier answer, unchanged: the sessions it names do not end the wait.",
            )
    }

    fn time_limit(&self) -> Duration {
        Duration::from_secs(WAIT_MAX_S.unsigned_abs()) + AFTER_THE_WAIT
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let after = match input.text("after") {
                Some(text) => Some(WaitMark::parse(text).ok_or_else(|| {
                    invalid("`after` must be the `mark` of an earlier answer of this tool, as it was given.")
                })?),
                None => None,
            };
            let Some(seconds) = input.integer("wait") else {
                // No watch: the answer of an ordinary call, within its limit.
                let ordinary = async { answer(call, &read(call).await?, None, None).await };
                return within(NO_WAIT_LIMIT, ordinary).await;
            };
            let _place = self.place_for(call, seconds)?;
            let wait = Duration::from_secs(seconds.unsigned_abs());
            let after = after.unwrap_or_default();

            let watched = tokio::time::timeout(wait, watch(call, &after)).await;
            let finish = async {
                let seen = match watched {
                    Ok(found) => found?,
                    // The time is over. What an ordinary call answers now:
                    // a session may have begun to wait since the last
                    // reading, and then it is in `woke` as it is in `mark`.
                    Err(_) => read(call).await?,
                };
                answer(call, &seen, Some(&after), Some(SCREENS_BUDGET)).await
            };
            match tokio::time::timeout(ANSWER_BUDGET, finish).await {
                Ok(done) => done,
                Err(_) => Err(timed_out(wait + ANSWER_BUDGET)),
            }
        })
    }
}

/// The sessions as the call sees them, and the rows the rule of what is
/// new is given.
struct Seen {
    /// For the eyes of the caller: what the answer is made of.
    view: SessionsView,
    /// For the eyes of an outside caller, whoever calls.
    judged: Vec<SessionRow>,
}

/// One reading of the sessions. As for any call, when no computer answers
/// that is the error.
async fn read(call: &Call) -> ToolResult<Seen> {
    if call.caller().is_inside() {
        // Both at once: a computer that is slow to answer is waited for once.
        let (view, judged) = tokio::join!(call.sessions(None), outside_rows(call));
        return Ok(Seen { view: view?, judged });
    }
    let view = call.sessions(None).await?;
    let judged = view.rows();
    Ok(Seen { view, judged })
}

/// The running sessions every computer that answers shows an outside
/// caller. A computer that cannot say what is hidden (it does not answer,
/// or its marks cannot be read) shows none: its sessions count as hidden.
async fn outside_rows(call: &Call) -> Vec<SessionRow> {
    let computers = call.context().computers();
    SessionsView::new(computers.sessions(Audience::Outside, None).await, computers.hosts()).rows()
}

/// Read the sessions until one waits that `after` does not name, and give
/// that reading. A reading that fails after the first changes nothing: the
/// watch goes on with what it saw last, and the time decides.
async fn watch(call: &Call, after: &WaitMark) -> ToolResult<Seen> {
    let mut seen = read(call).await?;
    loop {
        if !woke_by(&seen.judged, after).is_empty() {
            return Ok(seen);
        }
        tokio::time::sleep(WATCH_EVERY).await;
        if let Ok(next) = read(call).await {
            seen = next;
        }
    }
}

/// The answer: the waiting sessions with their screens, the finished ones,
/// `mark`, and, for a watch (`after` given), `woke`: the sessions of this one
/// reading that wait and that `after` does not name. With `screens_for` the
/// screens are read for that long at most.
async fn answer(
    call: &Call,
    seen: &Seen,
    after: Option<&WaitMark>,
    screens_for: Option<Duration>,
) -> ToolResult {
    let rows = seen.view.rows();

    let mut waiting: Vec<&SessionRow> =
        rows.iter().filter(|row| matches!(row.state, SessionState::Blocked | SessionState::Error)).collect();
    // Longest waiting first: nobody saw a session without a "since"
    // start to wait, so it comes before every known time. Ties keep
    // their order.
    waiting.sort_by_key(|row| waiting_since(row));
    // Every row first, without a screen; the screens are put in as they are read.
    let mut shown: Vec<Map<String, Value>> = waiting
        .iter()
        .map(|row| {
            let mut line = row_object(row);
            line.insert("screen".to_string(), Value::Null);
            line.insert("screen_token".to_string(), Value::Null);
            line
        })
        .collect();
    let reading = async {
        for (line, row) in shown.iter_mut().zip(&waiting) {
            let screen = screen_of(call, row).await;
            line.insert("screen".to_string(), json!(screen.as_ref().map(|screen| &screen.text)));
            line.insert("screen_token".to_string(), json!(screen.as_ref().map(|screen| &screen.token)));
        }
    };
    match screens_for {
        // What was not read in time stays `null`.
        Some(time) => drop(tokio::time::timeout(time, reading).await),
        None => reading.await,
    }
    let shown: Vec<Value> = shown.into_iter().map(Value::Object).collect();

    let finished: Vec<&SessionRow> = rows.iter().filter(|row| row.state == SessionState::Done).collect();
    let mut answer = json!({
        "hosts": seen.view.hosts_json(),
        "waiting": shown,
        "finished": finished,
        "mark": WaitMark::of(&seen.judged).text(),
    });
    if let Some(after) = after {
        let woke: Vec<(&str, &str)> = woke_by(&seen.judged, after)
            .into_iter()
            .map(|row| (row.host.as_str(), row.id.as_str()))
            .collect();
        let ended: Vec<Value> = rows
            .iter()
            .filter(|row| woke.iter().any(|(host, id)| *host == row.host && *id == row.id))
            .map(|row| Value::Object(row_object(row)))
            .collect();
        answer["woke"] = json!(ended);
    }
    Ok(answer)
}

/// `work` within `limit`, or `timeout` as the dispatcher says it.
async fn within(limit: Duration, work: impl Future<Output = ToolResult>) -> ToolResult {
    match tokio::time::timeout(limit, work).await {
        Ok(done) => done,
        Err(_) => Err(timed_out(limit)),
    }
}

/// The `timeout` of a call that did not end within `limit`, in the words
/// the dispatcher uses.
fn timed_out(limit: Duration) -> ToolError {
    ToolError::new(
        ErrorCode::Timeout,
        format!(
            "`my_turn` did not finish within {} s; it may still have run, so look before repeating it.",
            limit.as_secs_f64()
        ),
    )
}

/// `slow_down` for a watch that would be one too many.
fn slow_down(slow_down: SlowDown) -> ToolError {
    ToolError::new(
        ErrorCode::SlowDown,
        format!("Too many watches of `my_turn` are open; try again in {} s.", slow_down.retry_after_s),
    )
    .with("retry_after_s", slow_down.retry_after_s)
}

/// When the service saw the row start to wait.
fn waiting_since(row: &SessionRow) -> Option<DateTime<Utc>> {
    let since = DateTime::parse_from_rfc3339(row.since.as_deref()?).ok()?;
    Some(since.with_timezone(&Utc))
}

/// The bottom of the row's screen, read where the session lives. `None`
/// when it cannot be read right now: the row is still shown.
async fn screen_of(call: &Call, row: &SessionRow) -> Option<ScreenView> {
    if row.host == call.host() {
        let key = call.screen_key().ok()?;
        return read_screen_for(call, &key, &row.id, WAITING_LINES).await.ok();
    }
    let seen =
        call.run_elsewhere(&row.host, "look", json!({"id": row.id, "lines": WAITING_LINES})).await.ok()?;
    Some(ScreenView {
        text: seen.get("screen")?.as_str()?.to_string(),
        token: seen.get("screen_token")?.as_str()?.to_string(),
    })
}
