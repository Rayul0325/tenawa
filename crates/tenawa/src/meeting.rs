//! Where the alerts of a `channel` target meet the bridge that waits for them
//! (the main computer's side of `tenawa mcp --channel <name>`).
//!
//! The service holds one [`Meeting`]. Two inside operations, which are **not
//! tools** and no part of the contract with the outside, let a bridge take
//! part:
//!
//! - `channel_next` `{name, terminal?, terminal_socket?, probe?}`: the bridge
//!   waits under `name` for at most [`POLL_LIMIT`]. The answer says what
//!   happened in `state`: `alert` (with the hand-over's `id` and the `text`),
//!   `nothing` (the wait ran out: ask again), `taken` (another bridge waits
//!   under this name: ask again later), `refused` (with `why`) or, for a
//!   `probe`, `ready`. A probe waits for nothing and takes no name.
//! - `channel_ack` `{id}`: the bridge wrote the text of hand-over `id`.
//!
//! The service is the [`ChannelSender`] of the alerts. A delivery gives the
//! text to the bridge that waits under the name and then waits at most
//! [`ACK_LIMIT`] for its acknowledgement: acknowledged is a success, no
//! bridge attached is `unreachable`, and a text that was handed over and not
//! acknowledged is `timeout` (the alerts' own rules then try again; the same
//! alert can thus reach the bridge twice, and cannot be lost without a word).
//!
//! Several alerts at once: a bridge asks again at once after it has written
//! and acknowledged, so for a moment between two waits nobody waits under
//! the name. A delivery that comes then, to a bridge that is attached (a
//! wait is open, or one ended less than [`ATTACHED_FOR`] ago), stands in
//! line behind the deliveries before it and gets the next wait, for at most
//! [`LINE_WAIT`], and then it is `unreachable`. That is waiting inside one
//! delivery's own limits: nothing survives the delivery, nothing is written
//! to a file, and a delivery that ends (its limit, a stop, its task dropped)
//! leaves the line. With no bridge attached under the name a delivery is
//! `unreachable` at once.
//!
//! A bridge whose connection to the service closes is gone: its wait is
//! dropped at that moment (the service watches the connection while the wait
//! is open), the name is free at once, and a delivery that comes right after
//! finds nobody attached (it is `unreachable` at once, with nothing handed
//! over), where the end of a wait of its own accord leaves the bridge
//! attached for [`ATTACHED_FOR`].
//!
//! The number of a hand-over is made by the service anew for every one of
//! them: an alert's own number would not do (a batch carries several alerts,
//! a test message has none).
//!
//! A bridge is refused for the channel (and tools work for it as always)
//! when it runs inside the engine of this service, or when the environment it
//! describes names a terminal that is gone, and on a computer that is joined
//! to a main computer ([`ops`] given `None`).

use crate::channel::Op;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tenawa_alerts::{ChannelSender, is_channel_name};
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_store::DeliveryError;
use tenawa_tools::BoxFuture;
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;

/// The operation with which a bridge waits for a text.
pub const OP_CHANNEL_NEXT: &str = "channel_next";
/// The operation with which a bridge says that it wrote a text.
pub const OP_CHANNEL_ACK: &str = "channel_ack";

/// How long a bridge's wait for a text lasts at the longest, in the service.
pub const POLL_LIMIT: Duration = Duration::from_secs(25);
/// How long a delivery waits for the bridge's acknowledgement, counted from
/// the moment its text is handed over.
pub const ACK_LIMIT: Duration = Duration::from_secs(10);
/// How long after a wait ended a bridge still counts as attached under the
/// name: it asks again at once after it has written and acknowledged.
pub const ATTACHED_FOR: Duration = Duration::from_secs(2);
/// How long a delivery to an attached bridge that is between two waits
/// stands in line for the next wait.
pub const LINE_WAIT: Duration = Duration::from_secs(5);

/// Why the channel is not switched on for a bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The bridge runs in a terminal of the engine this service uses: a
    /// `terminal` target reaches an agent there, and a channel would let it
    /// wake itself.
    InsideEngine,
    /// The bridge's environment names a terminal that cannot be found (its
    /// socket is gone, or only half of the identity is there). Not switched
    /// on: the safe side.
    TerminalGone,
    /// This computer is joined to a main computer.
    Joined,
}

impl Why {
    /// The word on the wire.
    pub fn word(self) -> &'static str {
        match self {
            Why::InsideEngine => "inside_engine",
            Why::TerminalGone => "terminal_gone",
            Why::Joined => "joined",
        }
    }

    /// The reason for a word of the wire.
    pub fn of_word(word: &str) -> Option<Why> {
        [Why::InsideEngine, Why::TerminalGone, Why::Joined].into_iter().find(|why| why.word() == word)
    }
}

/// What a bridge's asking came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// A text to write, with the number of its hand-over.
    Alert { id: u64, text: String },
    /// Nothing came within the limit: ask again.
    Nothing,
    /// Another bridge waits under this name.
    Taken,
    /// The channel is not switched on for this bridge.
    Refused(Why),
    /// A probe found nothing against the bridge.
    Ready,
}

impl Next {
    fn to_json(&self) -> Value {
        match self {
            Next::Alert { id, text } => json!({"state": "alert", "id": id, "text": text}),
            Next::Nothing => json!({"state": "nothing"}),
            Next::Taken => json!({"state": "taken"}),
            Next::Refused(why) => json!({"state": "refused", "why": why.word()}),
            Next::Ready => json!({"state": "ready"}),
        }
    }

    /// What an answer of `channel_next` says. `None` when it is no answer
    /// of the operation.
    pub fn from_json(answer: &Value) -> Option<Next> {
        match answer.get("state")?.as_str()? {
            "alert" => Some(Next::Alert {
                id: answer.get("id")?.as_u64()?,
                text: answer.get("text")?.as_str()?.to_string(),
            }),
            "nothing" => Some(Next::Nothing),
            "taken" => Some(Next::Taken),
            "refused" => Some(Next::Refused(Why::of_word(answer.get("why")?.as_str()?)?)),
            "ready" => Some(Next::Ready),
            _ => None,
        }
    }
}

/// What the bridge says about where it runs: the environment it was started
/// in, as it reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Where {
    /// `HC_TERMINAL_ID`.
    pub terminal: Option<String>,
    /// `HC_TERMINAL_SOCKET`.
    pub socket: Option<String>,
}

/// What a bridge waits with: the text goes through this when it comes.
struct Handover {
    id: u64,
    text: String,
}

/// The bridge that waits under a name.
struct Waiting {
    /// Tells this wait from a later one under the same name.
    poll: u64,
    give: oneshot::Sender<Handover>,
}

/// A delivery that stands in the line of a name: its text goes to the next
/// wait that opens, after the ones that came before it.
struct Queued {
    ticket: u64,
    text: String,
    /// Tells the delivery the number of its hand-over, when the text is taken.
    told: oneshot::Sender<u64>,
    /// What the delivery waits for once the text is taken.
    acknowledged: oneshot::Sender<()>,
}

/// A hand-over whose acknowledgement is awaited.
struct Handed {
    acknowledged: oneshot::Sender<()>,
    /// The ticket of the delivery that stood in line for it, kept for as long
    /// as the entry lives (it is not cleared when the delivery is told its
    /// number): a delivery that ends in the instant between its text being
    /// taken and its being told does not know the number, and removes the
    /// entry by its ticket. A delivery that was handed straight to an open
    /// wait has no ticket.
    ticket: Option<u64>,
}

/// What is known of one name: the wait that is open, when a wait last
/// ended, and the deliveries that stand in line.
#[derive(Default)]
struct Line {
    waiting: Option<Waiting>,
    ended: Option<Instant>,
    queue: VecDeque<Queued>,
}

impl Line {
    /// Whether a bridge is attached under the name: a wait is open, or one
    /// ended a moment ago and the bridge asks again at once.
    fn attached(&self, now: Instant) -> bool {
        self.waiting.is_some() || self.ended.is_some_and(|ended| now.duration_since(ended) < ATTACHED_FOR)
    }

    /// Nothing about the name is worth keeping.
    fn idle(&self, now: Instant) -> bool {
        self.waiting.is_none() && self.queue.is_empty() && !self.attached(now)
    }
}

#[derive(Default)]
struct State {
    lines: HashMap<String, Line>,
    /// The hand-overs whose acknowledgement is awaited.
    handed: HashMap<u64, Handed>,
    last_id: u64,
    last_poll: u64,
    last_ticket: u64,
}

impl State {
    /// Forget the names that are not worth keeping.
    fn tidy(&mut self, now: Instant) {
        self.lines.retain(|_, line| !line.idle(now));
    }
}

/// The meeting place of the alerts and the bridges of this computer.
pub struct Meeting {
    /// The socket of the engine this service uses.
    own_socket: PathBuf,
    state: Mutex<State>,
    /// `true` once the service stops: every wait ends at once.
    closed: watch::Sender<bool>,
}

impl std::fmt::Debug for Meeting {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Meeting").finish_non_exhaustive()
    }
}

/// A wait under a name, released when it ends however it ends. When the wait
/// ended of itself (a text came, or its limit ran out) it
/// also notes when: that is what tells a bridge that asks again at once from
/// one that is gone. A wait that is dropped before that (the bridge's
/// connection closed, so the bridge is gone) leaves nothing that makes the
/// bridge look attached: a delivery that comes then finds nobody under the
/// name.
struct Wait<'a> {
    meeting: &'a Meeting,
    name: &'a str,
    poll: u64,
    /// Set when the wait ended of itself.
    ended: bool,
}

impl Drop for Wait<'_> {
    fn drop(&mut self) {
        let mut state = self.meeting.state();
        let line = state.lines.entry(self.name.to_string()).or_default();
        if line.waiting.as_ref().is_some_and(|waiting| waiting.poll == self.poll) {
            line.waiting = None;
        }
        line.ended = self.ended.then(Instant::now);
    }
}

/// What a delivery has put in the meeting, taken out again when the delivery
/// ends however it ends (also when its task is dropped): nothing of a
/// delivery survives it.
struct InFlight<'a> {
    meeting: &'a Meeting,
    name: &'a str,
    ticket: Option<u64>,
    id: Option<u64>,
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        let mut state = self.meeting.state();
        if let Some(ticket) = self.ticket
            && let Some(line) = state.lines.get_mut(self.name)
        {
            line.queue.retain(|queued| queued.ticket != ticket);
        }
        if let Some(ticket) = self.ticket {
            // Taken from the line and not yet told its number: not the delivery's to know.
            state.handed.retain(|_, handed| handed.ticket != Some(ticket));
        }
        if let Some(id) = self.id {
            state.handed.remove(&id);
        }
    }
}

impl Meeting {
    /// The meeting place of a service whose engine listens on `own_socket`.
    pub fn new(own_socket: impl Into<PathBuf>) -> Meeting {
        Meeting {
            own_socket: own_socket.into(),
            state: Mutex::new(State::default()),
            closed: watch::channel(false).0,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The service stops: every wait of a bridge is answered with `nothing`
    /// at once, and every delivery that waits for a bridge or for its
    /// acknowledgement ends, so that a stop is as quick as without a bridge.
    pub fn close(&self) {
        self.closed.send_replace(true);
    }

    /// Whether the channel is off for a bridge that runs `here`.
    pub fn refusal(&self, here: &Where) -> Option<Why> {
        match (here.terminal.as_deref(), here.socket.as_deref()) {
            // An ordinary window: outside the engine.
            (None, None) => None,
            (Some(_), Some(socket)) => {
                let socket = Path::new(socket);
                if !socket.is_absolute() {
                    // Relative to nothing this service knows.
                    Some(Why::TerminalGone)
                } else if same_file(socket, &self.own_socket) {
                    Some(Why::InsideEngine)
                } else if fs::metadata(socket).is_err() {
                    // The terminal's engine is not there any more: what the
                    // environment says cannot be checked, so not switched on.
                    Some(Why::TerminalGone)
                } else {
                    // A terminal of another engine: outside this one.
                    None
                }
            }
            // Half of an identity: no telling where this runs.
            _ => Some(Why::TerminalGone),
        }
    }

    /// How many hand-overs wait for their acknowledgement right now.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn state_handed(&self) -> usize {
        self.state().handed.len()
    }

    /// Whether a bridge waits under `name` right now.
    pub fn waits_under(&self, name: &str) -> bool {
        self.state().lines.get(name).is_some_and(|line| line.waiting.is_some())
    }

    /// A bridge asks for the next text under `name`.
    pub async fn next(&self, name: &str, here: &Where, probe: bool) -> Next {
        if let Some(why) = self.refusal(here) {
            return Next::Refused(why);
        }
        if probe {
            return Next::Ready;
        }
        let mut closed = self.closed.subscribe();
        if *closed.borrow() {
            return Next::Nothing;
        }
        let (give, mut receive) = oneshot::channel();
        let mut wait = {
            let now = Instant::now();
            let mut guard = self.state();
            let state = &mut *guard;
            state.tidy(now);
            let line = state.lines.entry(name.to_string()).or_default();
            if line.waiting.is_some() {
                return Next::Taken;
            }
            // The deliveries that stand in line come first, in the order they came.
            while let Some(queued) = line.queue.pop_front() {
                state.last_id += 1;
                let id = state.last_id;
                // (A delivery that was dropped has left the line already; one
                // that is dropped in this very moment is not told.)
                if queued.told.send(id).is_err() {
                    continue;
                }
                state
                    .handed
                    .insert(id, Handed { acknowledged: queued.acknowledged, ticket: Some(queued.ticket) });
                line.ended = Some(now);
                return Next::Alert { id, text: queued.text };
            }
            state.last_poll += 1;
            let poll = state.last_poll;
            line.waiting = Some(Waiting { poll, give });
            Wait { meeting: self, name, poll, ended: false }
        };
        let waited = tokio::select! {
            waited = tokio::time::timeout(POLL_LIMIT, &mut receive) => waited,
            // The service stops: every delivery ends at once too, so nothing
            // looks at whether this wait counts as one that ended of itself.
            _ = closed.wait_for(|closed| *closed) => return Next::Nothing,
        };
        // Out of the table before anything is looked at again: a text can
        // only come to a wait that is in it.
        wait.ended = true;
        drop(wait);
        // A delivery made in the very instant a wait ends can end either way:
        // `timeout` when its text was still given to the ending wait and was
        // never read here (it gets no acknowledgement), `unreachable` when
        // the wait was already gone. In both cases the text was not written
        // to the agent and the alert is tried again.
        match waited {
            Ok(Ok(Handover { id, text })) => Next::Alert { id, text },
            _ => Next::Nothing,
        }
    }

    /// The bridge wrote hand-over `id`. Whether a delivery was waiting for it.
    pub fn acknowledge(&self, id: u64) -> bool {
        let waiting = self.state().handed.remove(&id);
        waiting.is_some_and(|handed| handed.acknowledged.send(()).is_ok())
    }
}

impl ChannelSender for Meeting {
    fn hand_over<'a>(&'a self, name: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move {
            let (acknowledged, acknowledgement) = oneshot::channel();
            let mut closed = self.closed.subscribe();
            let mut flight = InFlight { meeting: self, name, ticket: None, id: None };
            // Where the text goes: straight to the wait that is open, or into
            // the line of a bridge that is attached and between two waits.
            let (give, mut told) = {
                let now = Instant::now();
                let mut guard = self.state();
                let state = &mut *guard;
                state.tidy(now);
                let Some(line) = state.lines.get_mut(name) else {
                    // No bridge attached under the name: nothing is kept for later.
                    return Err(DeliveryError::Unreachable);
                };
                if let Some(waiting) = line.waiting.take() {
                    // (Nothing stands in line while a wait is open.)
                    line.ended = Some(now);
                    state.last_id += 1;
                    let id = state.last_id;
                    state.handed.insert(id, Handed { acknowledged, ticket: None });
                    flight.id = Some(id);
                    (Some((waiting.give, id)), None)
                } else if line.attached(now) {
                    state.last_ticket += 1;
                    let ticket = state.last_ticket;
                    let (told_tx, told_rx) = oneshot::channel();
                    line.queue.push_back(Queued {
                        ticket,
                        text: text.to_string(),
                        told: told_tx,
                        acknowledged,
                    });
                    flight.ticket = Some(ticket);
                    (None, Some(told_rx))
                } else {
                    return Err(DeliveryError::Unreachable);
                }
            };
            if let Some((give, id)) = give {
                if give.send(Handover { id, text: text.to_string() }).is_err() {
                    // The wait was already gone in this very instant (the other end
                    // of the same race: see the wait in `next`): nothing was handed over.
                    return Err(DeliveryError::Unreachable);
                }
            } else if let Some(told) = told.as_mut() {
                let turn = tokio::select! {
                    turn = tokio::time::timeout(LINE_WAIT, &mut *told) => turn,
                    _ = closed.wait_for(|closed| *closed) => return Err(DeliveryError::Unreachable),
                };
                let id = match turn {
                    Ok(Ok(id)) => id,
                    _ => {
                        // Out of patience. Taken in the same moment (the
                        // table says so under its lock): then it is handed over.
                        let withdrawn = {
                            let mut state = self.state();
                            let ticket = flight.ticket;
                            let line = state.lines.get_mut(name);
                            line.is_some_and(|line| {
                                let before = line.queue.len();
                                line.queue.retain(|queued| Some(queued.ticket) != ticket);
                                line.queue.len() != before
                            })
                        };
                        match told.try_recv() {
                            Ok(id) if !withdrawn => id,
                            _ => return Err(DeliveryError::Unreachable),
                        }
                    }
                };
                flight.ticket = None;
                flight.id = Some(id);
            }
            tokio::select! {
                acknowledged = tokio::time::timeout(ACK_LIMIT, acknowledgement) => match acknowledged {
                    Ok(Ok(())) => Ok(()),
                    // Handed over and not acknowledged: whether it was written is
                    // not known, so it is tried again.
                    _ => Err(DeliveryError::Timeout),
                },
                _ = closed.wait_for(|closed| *closed) => Err(DeliveryError::Timeout),
            }
        })
    }
}

/// Whether two paths are one file: written the same (which is all that can
/// be told of a socket that is not there), or the very same file of the
/// system (the device and the file number: whatever links and `..` the two
/// paths go through). Following the paths by hand as well would decide
/// nothing more: a file that both reach has one device and one number.
fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    same_system_file(a, b)
}

#[cfg(unix)]
fn same_system_file(a: &Path, b: &Path) -> bool {
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

/// Windows: the standard library gives no file number; two paths that lead
/// to the same real path are one file.
// PLACEHOLDER, not a guard (decision 0097): it fails open (a hard link, or a path that
// cannot be canonicalised, reads as "not the same"). Replace it before the service runs here.
#[cfg(windows)]
fn same_system_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// The two operations of the inside channel. On a computer that is joined to
/// a main computer there is no meeting: every bridge is refused there.
pub fn ops(meeting: Option<Arc<Meeting>>) -> Vec<Op> {
    let next = {
        let meeting = meeting.clone();
        Op::new(OP_CHANNEL_NEXT, move |params| {
            let meeting = meeting.clone();
            async move { channel_next(meeting.as_deref(), &params).await }
        })
        // A bridge whose connection closed is gone: its wait ends with it.
        .ends_with_its_client()
    };
    let acknowledge = Op::new(OP_CHANNEL_ACK, move |params| {
        let meeting = meeting.clone();
        async move { channel_ack(meeting.as_deref(), &params) }
    });
    vec![next, acknowledge]
}

async fn channel_next(meeting: Option<&Meeting>, params: &Value) -> ToolResult {
    let name = params.get("name").and_then(Value::as_str).unwrap_or_default();
    if !is_channel_name(name) {
        return Err(ToolError::new(ErrorCode::InvalidInput, "`name` must be the name of a channel."));
    }
    let word = |key: &str| {
        params.get(key).and_then(Value::as_str).filter(|value| !value.is_empty()).map(str::to_string)
    };
    let here = Where { terminal: word("terminal"), socket: word("terminal_socket") };
    let probe = params.get("probe").and_then(Value::as_bool).unwrap_or(false);
    let Some(meeting) = meeting else {
        return Ok(Next::Refused(Why::Joined).to_json());
    };
    Ok(meeting.next(name, &here, probe).await.to_json())
}

fn channel_ack(meeting: Option<&Meeting>, params: &Value) -> ToolResult {
    let Some(id) = params.get("id").and_then(Value::as_u64) else {
        return Err(ToolError::new(ErrorCode::InvalidInput, "`id` is required."));
    };
    Ok(json!({"acknowledged": meeting.is_some_and(|meeting| meeting.acknowledge(id))}))
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use crate::channel::Ops;
    use std::os::unix::net::UnixListener;
    use tokio::time::Instant;

    fn meeting() -> Arc<Meeting> {
        Arc::new(Meeting::new("/nowhere/engine.sock"))
    }

    async fn ask(ops: &Ops, op: &str, params: Value) -> Value {
        serde_json::from_str(&ops.answer(&json!({"op": op, "params": params}).to_string()).await).unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_wait_ends_with_nothing_when_its_limit_is_over_and_not_before() {
        let meeting = meeting();
        let started = Instant::now();
        let waiting = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.next("desk", &Where::default(), false).await }
        });
        // A wait lasts 25 seconds, as the bridges and the documents say.
        tokio::time::sleep(Duration::from_secs(24)).await;
        assert!(!waiting.is_finished(), "ended before its limit");
        assert_eq!(waiting.await.unwrap(), Next::Nothing);
        assert_eq!(started.elapsed(), Duration::from_secs(25));
        assert_eq!(POLL_LIMIT, Duration::from_secs(25));
        // The name is free again.
        assert!(!meeting.waits_under("desk"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_hand_over_waits_for_its_acknowledgement_for_its_limit_and_no_longer() {
        let meeting = meeting();
        let waiting = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.next("desk", &Where::default(), false).await }
        });
        tokio::task::yield_now().await;
        let started = Instant::now();
        let delivery = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.hand_over("desk", "[tenawa alert] x").await }
        });
        let Next::Alert { id, text } = waiting.await.unwrap() else { panic!("no text") };
        assert_eq!(text, "[tenawa alert] x");
        // An acknowledgement is waited for 10 seconds, as the documents say.
        tokio::time::sleep(Duration::from_secs(9)).await;
        assert!(!delivery.is_finished(), "gave up before its limit");
        // Taken and never acknowledged.
        assert_eq!(delivery.await.unwrap(), Err(DeliveryError::Timeout));
        assert_eq!(started.elapsed(), Duration::from_secs(10));
        assert_eq!(ACK_LIMIT, Duration::from_secs(10));
        // A late acknowledgement finds nobody waiting for it.
        assert!(!meeting.acknowledge(id));
        assert!(meeting.state().handed.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn an_acknowledged_hand_over_is_a_success_and_each_has_a_number_of_its_own() {
        let meeting = meeting();
        let mut ids = Vec::new();
        for text in ["one", "two"] {
            let waiting = tokio::spawn({
                let meeting = meeting.clone();
                async move { meeting.next("desk", &Where::default(), false).await }
            });
            tokio::task::yield_now().await;
            let delivery = tokio::spawn({
                let meeting = meeting.clone();
                async move { meeting.hand_over("desk", text).await }
            });
            let Next::Alert { id, .. } = waiting.await.unwrap() else { panic!("no text") };
            assert!(meeting.acknowledge(id));
            assert_eq!(delivery.await.unwrap(), Ok(()));
            ids.push(id);
        }
        assert_ne!(ids[0], ids[1]);
        // An acknowledgement is taken once.
        assert!(!meeting.acknowledge(ids[1]));
    }

    #[tokio::test(start_paused = true)]
    async fn nobody_waiting_under_the_name_is_unreachable_and_nothing_is_kept() {
        let meeting = meeting();
        assert_eq!(meeting.hand_over("desk", "x").await, Err(DeliveryError::Unreachable));
        assert_eq!(meeting.hand_over("other", "x").await, Err(DeliveryError::Unreachable));
        // A bridge that comes later is not given what came before.
        assert_eq!(meeting.next("desk", &Where::default(), false).await, Next::Nothing);
        assert!(meeting.state().handed.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_bridge_asks_under_a_name_of_its_own_and_a_second_under_the_same_one_is_taken() {
        let meeting = meeting();
        let first = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.next("desk", &Where::default(), false).await }
        });
        tokio::task::yield_now().await;
        assert_eq!(meeting.next("desk", &Where::default(), false).await, Next::Taken);
        // Another name is no trouble.
        let other = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.next("other", &Where::default(), false).await }
        });
        tokio::task::yield_now().await;
        assert!(!other.is_finished());
        // The first bridge's wait runs out; then the name is free.
        assert_eq!(first.await.unwrap(), Next::Nothing);
        let again = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.next("desk", &Where::default(), false).await }
        });
        tokio::task::yield_now().await;
        assert!(!again.is_finished(), "got the name");
        again.abort();
        other.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_wait_that_is_dropped_frees_its_name() {
        let meeting = meeting();
        let first = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.next("desk", &Where::default(), false).await }
        });
        tokio::task::yield_now().await;
        assert!(meeting.waits_under("desk"));
        first.abort();
        let _ = first.await;
        // Gone with its wait, before anything else touched the table.
        assert!(!meeting.waits_under("desk"));
        assert_eq!(meeting.hand_over("desk", "x").await, Err(DeliveryError::Unreachable));
        assert!(!meeting.waits_under("desk"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_wait_that_is_dropped_leaves_no_bridge_attached_and_a_delivery_right_after_it_is_unreachable() {
        let meeting = meeting();
        let first = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.next("desk", &Where::default(), false).await }
        });
        tokio::task::yield_now().await;
        assert!(meeting.waits_under("desk"));
        // The bridge is gone (its connection closed, so its wait was dropped).
        first.abort();
        let _ = first.await;
        // Not "a bridge that asks again at once" (which a wait that ended of itself
        // is, for 2 s): nobody is attached, so nothing stands in line for 5 s and
        // nothing is handed to a wait that is not there.
        let started = Instant::now();
        assert_eq!(meeting.hand_over("desk", "x").await, Err(DeliveryError::Unreachable));
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert!(meeting.state().handed.is_empty());
        assert!(meeting.state().lines.is_empty(), "something of the name was kept");
    }

    #[tokio::test(start_paused = true)]
    async fn a_probe_takes_no_name_and_waits_for_nothing() {
        let meeting = meeting();
        assert_eq!(meeting.next("desk", &Where::default(), true).await, Next::Ready);
        assert!(meeting.state().lines.is_empty(), "a probe leaves nothing behind");
    }

    /// A folder that is gone with the test.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let path = std::env::temp_dir().join(format!("tenawa-meeting-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(path.join("engine")).unwrap();
            Folder(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn here(terminal: &str, socket: &Path) -> Where {
        Where { terminal: Some(terminal.to_string()), socket: Some(socket.display().to_string()) }
    }

    #[test]
    fn where_a_bridge_runs_decides_whether_the_channel_is_on() {
        let folder = Folder::new("where");
        let own = folder.0.join("engine/own.sock");
        let _listener = UnixListener::bind(&own).unwrap();
        let other_folder = folder.0.join("other");
        fs::create_dir_all(&other_folder).unwrap();
        let other = other_folder.join("their.sock");
        let _theirs = UnixListener::bind(&other).unwrap();
        let meeting = Meeting::new(&own);

        // An ordinary window says nothing about a terminal.
        assert_eq!(meeting.refusal(&Where::default()), None);
        // A terminal of this very engine.
        assert_eq!(meeting.refusal(&here("t7", &own)), Some(Why::InsideEngine));
        // A terminal of another engine is outside this one.
        assert_eq!(meeting.refusal(&here("t7", &other)), None);
        // A terminal whose engine is not there: not switched on.
        let gone = folder.0.join("engine/gone.sock");
        assert_eq!(meeting.refusal(&here("t7", &gone)), Some(Why::TerminalGone));
        // Half of an identity: not switched on either.
        let half = |terminal: Option<&str>, socket: Option<&Path>| Where {
            terminal: terminal.map(str::to_string),
            socket: socket.map(|socket| socket.display().to_string()),
        };
        assert_eq!(meeting.refusal(&half(Some("t7"), None)), Some(Why::TerminalGone));
        assert_eq!(meeting.refusal(&half(None, Some(&own))), Some(Why::TerminalGone));
    }

    #[test]
    fn a_relative_path_is_refused_also_when_it_would_name_the_engines_own_socket() {
        let folder = Folder::new("relative");
        let own = folder.0.join("engine/own.sock");
        let _listener = UnixListener::bind(&own).unwrap();
        let meeting = Meeting::new(&own);
        // The path that leads from where this test runs to the socket: it
        // exists, and it is the very file of the engine, so only the rule
        // against paths that are relative to nothing the service knows can
        // be why it is refused.
        let here = std::env::current_dir().unwrap();
        let up = "../".repeat(here.components().count() - 1);
        let relative = PathBuf::from(format!("{up}{}", own.strip_prefix("/").unwrap().display()));
        assert!(relative.is_relative());
        assert!(same_file(&relative, &own), "the test path does not reach the socket: {relative:?}");
        let said = Where { terminal: Some("t7".to_string()), socket: Some(relative.display().to_string()) };
        assert_eq!(meeting.refusal(&said), Some(Why::TerminalGone));
    }

    #[test]
    fn the_same_socket_written_as_another_path_is_the_same_engine() {
        let folder = Folder::new("spelling");
        let own = folder.0.join("engine/own.sock");
        let _listener = UnixListener::bind(&own).unwrap();
        let meeting = Meeting::new(&own);
        // `..` in the path.
        let dotted = folder.0.join("engine/../engine/./own.sock");
        assert_eq!(meeting.refusal(&here("t7", &dotted)), Some(Why::InsideEngine), "{dotted:?}");
        // A link to the folder.
        let link = folder.0.join("link");
        std::os::unix::fs::symlink(folder.0.join("engine"), &link).unwrap();
        let linked = link.join("own.sock");
        assert_eq!(meeting.refusal(&here("t7", &linked)), Some(Why::InsideEngine), "{linked:?}");
        // A link to the socket itself.
        let socket_link = folder.0.join("sock-link");
        std::os::unix::fs::symlink(&own, &socket_link).unwrap();
        assert_eq!(meeting.refusal(&here("t7", &socket_link)), Some(Why::InsideEngine));
    }

    #[test]
    fn a_service_whose_engine_is_not_listening_still_refuses_a_terminal_it_cannot_find() {
        let folder = Folder::new("down");
        let own = folder.0.join("engine/own.sock");
        let meeting = Meeting::new(&own);
        assert_eq!(meeting.refusal(&here("t7", &own)), Some(Why::InsideEngine), "written the same");
        let somewhere = folder.0.join("engine/else.sock");
        assert_eq!(meeting.refusal(&here("t7", &somewhere)), Some(Why::TerminalGone));
    }

    #[tokio::test(start_paused = true)]
    async fn the_operations_speak_in_states_and_a_refused_bridge_waits_for_nothing() {
        let folder = Folder::new("ops");
        let own = folder.0.join("engine/own.sock");
        let _listener = UnixListener::bind(&own).unwrap();
        let ops = Ops::new(super::ops(Some(Arc::new(Meeting::new(&own)))));
        assert_eq!(ops.names(), [OP_CHANNEL_ACK, OP_CHANNEL_NEXT]);

        let inside = ask(
            &ops,
            OP_CHANNEL_NEXT,
            json!({"name": "desk", "terminal": "t7", "terminal_socket": own.display().to_string()}),
        )
        .await;
        assert_eq!(inside, json!({"ok": true, "result": {"state": "refused", "why": "inside_engine"}}));
        let probe = ask(&ops, OP_CHANNEL_NEXT, json!({"name": "desk", "probe": true})).await;
        assert_eq!(probe, json!({"ok": true, "result": {"state": "ready"}}));
        let bad = ask(&ops, OP_CHANNEL_NEXT, json!({"name": "not a name"})).await;
        assert_eq!(bad["error"]["error"], "invalid_input", "{bad}");
        let no_id = ask(&ops, OP_CHANNEL_ACK, json!({})).await;
        assert_eq!(no_id["error"]["error"], "invalid_input", "{no_id}");
        let late = ask(&ops, OP_CHANNEL_ACK, json!({"id": 99})).await;
        assert_eq!(late, json!({"ok": true, "result": {"acknowledged": false}}));
        let waited = ask(&ops, OP_CHANNEL_NEXT, json!({"name": "desk"})).await;
        assert_eq!(waited, json!({"ok": true, "result": {"state": "nothing"}}));
    }

    #[tokio::test]
    async fn a_joined_computer_has_no_meeting_and_refuses_every_bridge() {
        let ops = Ops::new(super::ops(None));
        let asked = ask(&ops, OP_CHANNEL_NEXT, json!({"name": "desk"})).await;
        assert_eq!(asked, json!({"ok": true, "result": {"state": "refused", "why": "joined"}}));
        let probe = ask(&ops, OP_CHANNEL_NEXT, json!({"name": "desk", "probe": true})).await;
        assert_eq!(probe["result"]["why"], "joined");
        let acknowledged = ask(&ops, OP_CHANNEL_ACK, json!({"id": 1})).await;
        assert_eq!(acknowledged["result"]["acknowledged"], false);
    }

    #[test]
    fn what_a_bridge_is_told_is_read_back_as_it_was_written() {
        for next in [
            Next::Alert { id: 3, text: "t".to_string() },
            Next::Nothing,
            Next::Taken,
            Next::Refused(Why::InsideEngine),
            Next::Refused(Why::TerminalGone),
            Next::Refused(Why::Joined),
            Next::Ready,
        ] {
            assert_eq!(Next::from_json(&next.to_json()), Some(next.clone()), "{next:?}");
        }
        assert_eq!(Next::from_json(&json!({"state": "maybe"})), None);
        assert_eq!(Next::from_json(&json!({"state": "refused", "why": "bored"})), None);
        assert_eq!(Next::from_json(&json!({})), None);
    }

    // ---- several alerts at once, a stop, and what a delivery leaves behind ----------

    /// A bridge that takes `count` texts one after the other, pausing for
    /// `pause` between acknowledging one and asking for the next, and says
    /// when each came (from `since`).
    fn bridge(
        meeting: &Arc<Meeting>,
        count: usize,
        pause: Duration,
        since: Instant,
    ) -> tokio::task::JoinHandle<Vec<(String, Duration)>> {
        let meeting = meeting.clone();
        tokio::spawn(async move {
            let mut taken = Vec::new();
            for _ in 0..count {
                let Next::Alert { id, text } = meeting.next("desk", &Where::default(), false).await else {
                    break;
                };
                taken.push((text, since.elapsed()));
                assert!(meeting.acknowledge(id));
                tokio::time::sleep(pause).await;
            }
            taken
        })
    }

    fn deliver(
        meeting: &Arc<Meeting>,
        text: &'static str,
    ) -> tokio::task::JoinHandle<Result<(), DeliveryError>> {
        let meeting = meeting.clone();
        tokio::spawn(async move { meeting.hand_over("desk", text).await })
    }

    #[tokio::test(start_paused = true)]
    async fn four_deliveries_at_once_to_an_attached_bridge_are_all_written_within_a_second_in_order() {
        let meeting = meeting();
        let since = Instant::now();
        // A bridge that is slow to ask again: for a moment nobody waits.
        let bridge = bridge(&meeting, 4, Duration::from_millis(100), since);
        tokio::task::yield_now().await;
        let mut deliveries = Vec::new();
        for text in ["one", "two", "three", "four"] {
            deliveries.push(deliver(&meeting, text));
            tokio::task::yield_now().await;
        }
        for delivery in deliveries {
            assert_eq!(delivery.await.unwrap(), Ok(()));
        }
        let taken = bridge.await.unwrap();
        let texts: Vec<&str> = taken.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!(texts, ["one", "two", "three", "four"], "first come, first handed");
        assert!(taken.iter().all(|(_, at)| *at < Duration::from_secs(1)), "{taken:?}");
        assert!(meeting.state().handed.is_empty());
        assert!(meeting.state().lines.values().all(|line| line.queue.is_empty()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_delivery_that_comes_between_two_waits_after_a_wait_ran_out_stands_in_line() {
        let meeting = meeting();
        let first = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.next("desk", &Where::default(), false).await }
        });
        tokio::task::yield_now().await;
        // The wait runs out (25 s) and the bridge is about to ask again.
        assert_eq!(first.await.unwrap(), Next::Nothing);
        let delivery = deliver(&meeting, "late");
        tokio::task::yield_now().await;
        assert!(!delivery.is_finished(), "answered while the bridge was only asking again");
        let Next::Alert { id, text } = meeting.next("desk", &Where::default(), false).await else {
            panic!("no text");
        };
        assert_eq!(text, "late");
        assert!(meeting.acknowledge(id));
        assert_eq!(delivery.await.unwrap(), Ok(()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_delivery_to_a_name_with_no_bridge_attached_is_unreachable_without_waiting() {
        let meeting = meeting();
        let started = Instant::now();
        assert_eq!(meeting.hand_over("desk", "x").await, Err(DeliveryError::Unreachable));
        assert_eq!(started.elapsed(), Duration::ZERO);
        // A bridge that was here and has not asked for longer than a moment is none either.
        let gone = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.next("desk", &Where::default(), false).await }
        });
        tokio::task::yield_now().await;
        gone.abort();
        let _ = gone.await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        let started = Instant::now();
        assert_eq!(meeting.hand_over("desk", "x").await, Err(DeliveryError::Unreachable));
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert!(meeting.state().lines.is_empty(), "nothing is kept of a name nobody asks under");
    }

    #[tokio::test(start_paused = true)]
    async fn a_delivery_behind_a_bridge_that_stops_asking_is_unreachable_after_5_s_and_nothing_is_written_later()
     {
        let meeting = meeting();
        let since = Instant::now();
        let bridge = bridge(&meeting, 1, Duration::ZERO, since);
        tokio::task::yield_now().await;
        let first = deliver(&meeting, "one");
        assert_eq!(first.await.unwrap(), Ok(()));
        assert_eq!(bridge.await.unwrap().len(), 1);
        // The bridge asks no more. The second delivery stands in line, for 5 s.
        let before = Instant::now();
        let second = deliver(&meeting, "two");
        assert_eq!(second.await.unwrap(), Err(DeliveryError::Unreachable));
        assert_eq!(before.elapsed(), Duration::from_secs(5));
        // A bridge that asks later is not given what was given up.
        assert!(meeting.state().lines.values().all(|line| line.queue.is_empty()));
        let late = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.next("desk", &Where::default(), false).await }
        });
        tokio::task::yield_now().await;
        assert!(!late.is_finished(), "was given a text that nobody waits for");
        assert!(meeting.waits_under("desk"));
        late.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_delivery_dropped_while_it_stands_in_the_line_leaves_it_and_does_not_block_the_ones_behind() {
        let meeting = meeting();
        let since = Instant::now();
        // Takes one text, then is slow to ask again.
        let bridge = bridge(&meeting, 1, Duration::from_secs(1), since);
        tokio::task::yield_now().await;
        assert_eq!(deliver(&meeting, "one").await.unwrap(), Ok(()));
        let dropped = deliver(&meeting, "two");
        tokio::task::yield_now().await;
        let behind = deliver(&meeting, "three");
        tokio::task::yield_now().await;
        let queued = |meeting: &Meeting| meeting.state().lines.get("desk").map_or(0, |line| line.queue.len());
        assert_eq!(queued(&meeting), 2);
        dropped.abort();
        let _ = dropped.await;
        assert_eq!(queued(&meeting), 1, "the dropped delivery is still in the line");
        // The next wait that opens is handed the one behind it.
        bridge.await.unwrap();
        let next = meeting.next("desk", &Where::default(), false).await;
        let Next::Alert { id, text } = next else { panic!("{next:?}") };
        assert_eq!(text, "three");
        assert!(meeting.acknowledge(id));
        assert_eq!(behind.await.unwrap(), Ok(()));
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_of_a_delivery_stays_when_its_task_is_dropped_after_its_text_was_handed_over() {
        let meeting = meeting();
        let waiting = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.next("desk", &Where::default(), false).await }
        });
        tokio::task::yield_now().await;
        let delivery = deliver(&meeting, "x");
        let Next::Alert { id, .. } = waiting.await.unwrap() else { panic!("no text") };
        assert!(meeting.state().handed.contains_key(&id));
        delivery.abort();
        let _ = delivery.await;
        assert!(meeting.state().handed.is_empty(), "an entry was left behind");
        assert!(!meeting.acknowledge(id));
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_of_a_delivery_stays_when_it_is_dropped_after_its_text_was_taken_from_the_line_and_before_it_was_told()
     {
        let meeting = meeting();
        // The bridge takes a first text and acknowledges it: now it is attached and between two waits.
        let waiting = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.next("desk", &Where::default(), false).await }
        });
        tokio::task::yield_now().await;
        let first = deliver(&meeting, "one");
        let Next::Alert { id, .. } = waiting.await.unwrap() else { panic!("no text") };
        assert!(meeting.acknowledge(id));
        assert_eq!(first.await.unwrap(), Ok(()));
        // A second delivery stands in the line.
        let second = deliver(&meeting, "two");
        tokio::task::yield_now().await;
        // The bridge asks: the text is taken from the line and the delivery is given its number,
        // but its task has not run since. It is dropped in exactly that instant.
        let Next::Alert { id: taken, text } = meeting.next("desk", &Where::default(), false).await else {
            panic!("no text")
        };
        assert_eq!(text, "two");
        assert!(meeting.state().handed.contains_key(&taken));
        second.abort();
        let _ = second.await;
        assert!(meeting.state().handed.is_empty(), "an entry was left behind");
        assert!(meeting.state().lines.values().all(|line| line.queue.is_empty()));
        assert!(!meeting.acknowledge(taken), "a late acknowledgement found its delivery");
    }

    #[tokio::test(start_paused = true)]
    async fn an_acknowledgement_with_another_id_does_not_confirm_the_hand_over_that_waits() {
        let meeting = meeting();
        let waiting = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.next("desk", &Where::default(), false).await }
        });
        tokio::task::yield_now().await;
        let delivery = deliver(&meeting, "x");
        let Next::Alert { id, .. } = waiting.await.unwrap() else { panic!("no text") };
        tokio::task::yield_now().await;
        // An old one, a later one and one that never was.
        for other in [0, id + 1, id + 1000] {
            assert!(!meeting.acknowledge(other), "{other} confirmed hand-over {id}");
        }
        assert!(!delivery.is_finished(), "confirmed by an id that is not its own");
        assert_eq!(delivery.await.unwrap(), Err(DeliveryError::Timeout));
        assert!(!meeting.acknowledge(id));
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_answers_the_waits_and_ends_the_deliveries_at_once() {
        let meeting = meeting();
        let started = Instant::now();
        // A wait that is open, a delivery that waits for its acknowledgement, and one in line.
        let first = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.next("desk", &Where::default(), false).await }
        });
        tokio::task::yield_now().await;
        let acknowledging = deliver(&meeting, "one");
        let Next::Alert { .. } = first.await.unwrap() else { panic!("no text") };
        let lined = deliver(&meeting, "two");
        tokio::task::yield_now().await;
        let second = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.next("other", &Where::default(), false).await }
        });
        tokio::task::yield_now().await;
        assert!(!acknowledging.is_finished() && !lined.is_finished() && !second.is_finished());

        meeting.close();
        assert_eq!(second.await.unwrap(), Next::Nothing);
        assert_eq!(acknowledging.await.unwrap(), Err(DeliveryError::Timeout));
        assert_eq!(lined.await.unwrap(), Err(DeliveryError::Unreachable));
        // Asking after the stop is answered at once too.
        assert_eq!(meeting.next("desk", &Where::default(), false).await, Next::Nothing);
        assert_eq!(started.elapsed(), Duration::ZERO, "something waited for its limit");
    }
}
