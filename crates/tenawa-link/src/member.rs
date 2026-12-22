//! The joined computer's side: the line it opens to the main computer and
//! keeps, what it does when the main computer wants something of it, and
//! what it passes on about its own sessions.
//!
//! [`MemberLink::run`] is the one future the service runs. It
//!
//! - says hello and then keeps asking [`Up::Wait`]: that is the line. When
//!   a question fails the line is down; it is tried again with a pause
//!   that grows to [`Timing::retry_most`];
//! - does what the answers to those questions order ([`Order`]), each on
//!   its own task and at most [`MAX_AT_ONCE`] at a time, through this
//!   computer's own dispatcher, engine and store, and sends the outcome
//!   back. An order that was taken is carried out to its end and answered
//!   even when the line goes down or this computer is removed meanwhile,
//!   and an answer that cannot be sent is sent again for a few seconds;
//! - sends the picture of this computer's sessions whenever it changed,
//!   and at the latest every [`Timing::refresh`].
//!
//! # While the main computer cannot be reached
//!
//! Nothing can be sent. The link keeps the picture as it is now (not a
//! log of what happened), and of each session that was busy and then
//! ended or fell silent what it was, up to [`MAX_REMEMBERED`] of them.
//! When the line is back it says what is true then: what still waits is
//! alerted at once by the main computer, what ended meanwhile as an exit,
//! and what was resolved meanwhile is never mentioned.
//!
//! # Hidden sessions
//!
//! Nothing is ever said of a session that is hidden, or was hidden when it
//! ended: what was kept to be said of it from the time it could still be
//! seen is dropped the moment a look finds it hidden or ended hidden.
//!
//! The main computer may itself still hold something to be said about a
//! session (the exit of one that had fallen silent). It keeps that for a
//! session that is listed no more only when this computer says that the
//! session ended without the hidden mark: the addresses of those go with
//! the picture (up to [`MAX_REMEMBERED`] of them while nobody can be
//! told). A session this computer last saw hidden, one that ended hidden,
//! and one this link knows nothing of (it was started anew, or the bound
//! was passed) is never among them.

use crate::far::{Hand, Runner, SendSpec, TakeSpec, words};
use crate::hub::hidden_answer;
use crate::wire::{
    Down, Order, OrderEnvelope, Outcome, Up, WireCaller, WireEnded, WireSession, WireSessions, unwrap_answer,
};
use crate::{Packet, Timing, Transport, TransportError, marks};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock};
use std::time::Duration;
use tenawa_alerts::{Outlet, SessionFacts, Standing, TerminalSender};
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_session::SessionState;
use tenawa_store::Secret;
use tenawa_tools::{Dispatcher, ThisComputer};
use tokio::sync::{Notify, Semaphore};
use tokio::time::Instant;

/// How many sessions that ended (or fell silent) while nobody could be
/// told are remembered at most.
pub const MAX_REMEMBERED: usize = 512;
/// How many orders of the main computer are worked on at once.
pub const MAX_AT_ONCE: usize = 16;

/// How the line to the main computer is, for `tenawa status`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkState {
    /// Whether the main computer answered the last question.
    pub reachable: bool,
    /// The main computer does not know this computer's key (any more).
    pub refused: bool,
    /// The main computer's name, once it said it.
    pub main_host: Option<String>,
    /// The names of the other joined computers, as last heard.
    pub others: Vec<String>,
    /// Why the main computer could not be reached, when it cannot.
    pub problem: Option<String>,
}

#[derive(Default)]
struct Reporter {
    /// This computer's sessions at the last look.
    last: Option<BTreeMap<String, SessionFacts>>,
    /// Sessions that were busy and then ended or fell silent since the
    /// last picture that got through, with what each was. Never one that
    /// is hidden now or ended hidden.
    was: BTreeMap<String, SessionFacts>,
    /// The addresses of the sessions that ended without the hidden mark
    /// since the last picture that got through.
    ended_shown: BTreeSet<String>,
    /// The last picture that got through, and when.
    sent: Option<(BTreeMap<String, SessionFacts>, Instant)>,
    /// Nobody can tell what the sessions do (the engine is down).
    blind: bool,
    blind_said: bool,
}

struct Inner {
    this: Arc<ThisComputer>,
    transport: Arc<dyn Transport>,
    key: Secret,
    timing: Timing,
    terminal: Arc<dyn TerminalSender>,
    dispatcher: OnceLock<Dispatcher>,
    state: Mutex<LinkState>,
    reporter: Mutex<Reporter>,
    /// Raised when there may be a picture to send.
    news: Notify,
    /// What works on this computer's files, once something is attached.
    hand: RwLock<Option<Arc<dyn Hand>>>,
}

/// See the module documentation. Cheap to clone.
#[derive(Clone)]
pub struct MemberLink {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for MemberLink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("MemberLink").field("host", &self.inner.this.host()).finish_non_exhaustive()
    }
}

/// Whether the session was busy: working, or waiting for an answer that the
/// agent itself reported. A wait that only the screen told is not busy: the
/// agent reported nothing, so its going silent again is no exit.
fn was_busy(facts: &SessionFacts) -> bool {
    facts.standing == Standing::Watched
        && match facts.state {
            SessionState::Working => true,
            SessionState::Blocked => !facts.told_by_screen,
            _ => false,
        }
}

impl MemberLink {
    /// The line of the joined computer `this` to the main computer behind
    /// `transport`, proven with the join `key`. `terminal` types into this
    /// computer's own sessions.
    pub fn new(
        this: Arc<ThisComputer>,
        transport: Arc<dyn Transport>,
        key: Secret,
        terminal: Arc<dyn TerminalSender>,
        timing: Timing,
    ) -> MemberLink {
        MemberLink {
            inner: Arc::new(Inner {
                this,
                transport,
                key,
                timing,
                terminal,
                dispatcher: OnceLock::new(),
                state: Mutex::new(LinkState::default()),
                reporter: Mutex::new(Reporter::default()),
                news: Notify::new(),
                hand: RwLock::new(None),
            }),
        }
    }

    /// The dispatcher calls of the main computer run through: this
    /// computer's own.
    pub fn attach(&self, dispatcher: Dispatcher) {
        let _ = self.inner.dispatcher.set(dispatcher);
    }

    /// What works on this computer's files ([`Hand`]): attached, this
    /// computer says so with every standing question (and the main computer may
    /// then hand it the orders about files); `None`, it does not. Only the
    /// hand's own tests and the entry point's assembly call this.
    pub fn set_hand(&self, hand: Option<Arc<dyn Hand>>) {
        *self.inner.hand.write().unwrap_or_else(PoisonError::into_inner) = hand;
    }

    fn hand(&self) -> Option<Arc<dyn Hand>> {
        self.inner.hand.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The hand, or `unsupported` when none is attached.
    fn hand_or_unsupported(&self) -> ToolResult<Arc<dyn Hand>> {
        self.hand().ok_or_else(|| ToolError::new(ErrorCode::Unsupported, "This computer carries no files."))
    }

    /// What one transfer's run works with.
    fn runner(&self, hand: Arc<dyn Hand>) -> Runner {
        let inner = &self.inner;
        Runner { hand, transport: inner.transport.clone(), key: inner.key.clone(), ask: inner.timing.ask }
    }

    /// This (the joined) computer.
    pub fn this(&self) -> &Arc<ThisComputer> {
        &self.inner.this
    }

    fn lock_state(&self) -> MutexGuard<'_, LinkState> {
        self.inner.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn reporter(&self) -> MutexGuard<'_, Reporter> {
        self.inner.reporter.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How the line is right now.
    pub fn state(&self) -> LinkState {
        self.lock_state().clone()
    }

    /// `main_unreachable`, in the words that fit how the line is.
    pub fn unreachable(&self) -> ToolError {
        let message = if self.lock_state().refused {
            "The main computer no longer knows this computer (it was removed there). Run `tenawa leave` here, then join again."
        } else {
            "The main computer cannot be reached right now. This computer's own sessions still work; everything that needs another computer, the alerts or their targets has to wait."
        };
        ToolError::new(ErrorCode::MainUnreachable, message)
    }

    fn down(&self, problem: &TransportError) {
        let mut state = self.lock_state();
        state.reachable = false;
        state.problem = Some(problem.to_string());
    }

    /// Carry one message to the main computer, whatever the line is like.
    async fn carry(&self, up: &Up, limit: Duration) -> Result<Down, ToolError> {
        self.send(up, limit).await.map_err(|unanswered| unanswered.error)
    }

    /// [`MemberLink::carry`], which also says whether a message that got
    /// no answer may have arrived all the same.
    async fn send(&self, up: &Up, limit: Duration) -> Result<Down, Unanswered> {
        let not_sent = |error: ToolError| Unanswered { error, may_have_arrived: false };
        let body = serde_json::to_value(up).map_err(|_| {
            not_sent(ToolError::new(
                ErrorCode::Internal,
                "A message for the main computer could not be written.",
            ))
        })?;
        let packet = Packet { key: Some(self.inner.key.clone()), body };
        match self.inner.transport.carry(packet, limit).await {
            // What the main computer says itself, a refusal too, is an answer.
            Ok(answer) => match unwrap_answer(&answer) {
                Err(error) if error.code == ErrorCode::Unauthorized => {
                    let mut state = self.lock_state();
                    state.reachable = false;
                    state.refused = true;
                    state.problem = Some("the main computer does not know this computer's key".to_string());
                    drop(state);
                    Err(not_sent(self.unreachable()))
                }
                other => other.map_err(not_sent),
            },
            // No answer to one long question is not yet a line that is
            // down: the standing question finds that out.
            Err(TransportError::Silent) => {
                Err(Unanswered { error: self.unreachable(), may_have_arrived: true })
            }
            Err(problem) => {
                // Only these two say that nothing was sent.
                let nothing_sent = matches!(problem, TransportError::Unreachable | TransportError::Untrusted);
                self.down(&problem);
                Err(Unanswered { error: self.unreachable(), may_have_arrived: !nothing_sent })
            }
        }
    }

    /// Ask the main computer something. While the line is down nothing is
    /// tried: `main_unreachable` at once.
    pub(crate) async fn ask(&self, up: &Up, limit: Duration) -> Result<Down, ToolError> {
        if !self.lock_state().reachable {
            return Err(self.unreachable());
        }
        self.carry(up, limit).await
    }

    /// Ask the main computer for something that ends in a tool's outcome.
    ///
    /// While the line is down nothing is sent: `main_unreachable` at once.
    /// A call that was sent and got no answer may have been carried out all
    /// the same: that is `timeout`, never `main_unreachable`, which
    /// promises that nothing happened.
    pub(crate) async fn outcome_of(&self, up: &Up, limit: Duration) -> ToolResult {
        if !self.lock_state().reachable {
            return Err(self.unreachable());
        }
        match self.send(up, limit).await {
            Ok(Down::Outcome { outcome }) => outcome.into_result(),
            Ok(_) => Err(ToolError::new(
                ErrorCode::Internal,
                "The main computer answered something else than was asked.",
            )),
            Err(unanswered) if unanswered.may_have_arrived => Err(ToolError::new(
                ErrorCode::Timeout,
                "The call was sent to the main computer and no answer came back; what was asked may still happen.",
            )),
            Err(unanswered) => Err(unanswered.error),
        }
    }

    pub(crate) fn timing(&self) -> &Timing {
        &self.inner.timing
    }

    /// Hide or show a session that lives on the computer `host`: the main
    /// computer passes it to that computer, where the mark is written.
    pub async fn mark_elsewhere(&self, host: &str, id: &str, hidden: bool) -> ToolResult {
        let up = Up::Mark { host: host.to_string(), id: id.to_string(), hidden };
        self.outcome_of(&up, self.inner.timing.ask).await
    }

    /// Tell the main computer that this computer leaves. `Ok` when it took
    /// note; the caller forgets the key either way.
    pub async fn leave(&self) -> Result<(), ToolError> {
        self.carry(&Up::Leave, self.inner.timing.ask).await.map(|_| ())
    }

    /// Keep the line until `shutdown` completes. See the module documentation.
    pub async fn run(self, shutdown: impl Future<Output = ()>) {
        tokio::pin!(shutdown);
        let line = self.clone().keep_line();
        let pictures = self.clone().send_pictures();
        tokio::pin!(line);
        tokio::pin!(pictures);
        tokio::select! {
            biased;
            () = &mut shutdown => {}
            () = &mut line => {}
            () = &mut pictures => {}
        }
    }

    /// Say hello, then ask the standing question again and again.
    async fn keep_line(self) {
        let timing = self.inner.timing.clone();
        let slots = Arc::new(Semaphore::new(MAX_AT_ONCE));
        let mut pause = timing.retry_first;
        loop {
            if !self.lock_state().reachable {
                match self.carry(&Up::Hello, timing.ask).await {
                    Ok(Down::Welcome { main_host, hosts }) => {
                        {
                            let mut state = self.lock_state();
                            state.reachable = true;
                            state.refused = false;
                            state.problem = None;
                            state.main_host = Some(main_host);
                            state.others = hosts;
                        }
                        // Whoever answers may know nothing of this computer
                        // yet: the whole picture goes again.
                        {
                            let mut reporter = self.reporter();
                            reporter.sent = None;
                            reporter.blind_said = false;
                        }
                        self.inner.news.notify_one();
                    }
                    _ => {
                        // A computer the main one no longer knows asks
                        // less often: only joining again changes that.
                        let wait = if self.lock_state().refused { timing.retry_most * 6 } else { pause };
                        tokio::time::sleep(wait).await;
                        pause = (pause * 2).min(timing.retry_most);
                        continue;
                    }
                }
            }
            match self.carry(&Up::Wait { can: words(self.hand().is_some()) }, timing.hold + timing.ask).await
            {
                Ok(Down::Orders { orders, main_host, hosts }) => {
                    pause = timing.retry_first;
                    {
                        let mut state = self.lock_state();
                        state.main_host = Some(main_host);
                        state.others = hosts;
                    }
                    for OrderEnvelope { id, order } in orders {
                        let (link, slots) = (self.clone(), slots.clone());
                        // On its own: what was handed to this computer is
                        // carried out to its end and answered, whatever
                        // becomes of the line meanwhile (also when this
                        // computer is being removed, or leaves).
                        tokio::spawn(async move {
                            let Ok(_slot) = slots.acquire().await else { return };
                            let answer = Outcome::from(link.obey(order).await);
                            link.answer(id, answer).await;
                        });
                    }
                }
                Ok(_) => {}
                // The standing question got no answer: the line is down.
                Err(_) => {
                    {
                        let mut state = self.lock_state();
                        if state.reachable {
                            state.reachable = false;
                            state.problem = Some(TransportError::Silent.to_string());
                        }
                    }
                    tokio::time::sleep(pause).await;
                    pause = (pause * 2).min(timing.retry_most);
                }
            }
        }
    }

    /// Send the outcome of the order `id` back. A line that fails for a
    /// moment does not lose it: it is sent again, for as long as the main
    /// computer would still take this computer for there (after that the
    /// main computer has given the call up itself).
    async fn answer(&self, id: u64, answer: Outcome) {
        let timing = &self.inner.timing;
        let give_up = Instant::now() + timing.hold + timing.grace;
        let up = Up::Answer { order: id, answer };
        loop {
            // (Not `ask`: the answer is owed whatever the line is like, also
            // by a computer that was removed meanwhile.)
            if self.carry(&up, timing.ask).await.is_ok() {
                return;
            }
            // Refused: nobody waits for it. Too late: nobody waits either.
            if self.lock_state().refused || Instant::now() >= give_up {
                return;
            }
            tokio::time::sleep(timing.retry_first).await;
        }
    }

    /// Do what the main computer orders, on this computer.
    async fn obey(&self, order: Order) -> ToolResult {
        let this = &self.inner.this;
        match order {
            Order::Sessions { audience } => {
                let sessions = this.sessions(audience.into()).await?;
                serde_json::to_value(WireSessions::from(sessions)).map_err(|_| {
                    ToolError::new(ErrorCode::Internal, "The sessions of this computer could not be written.")
                })
            }
            Order::Hidden { keeps_days } => {
                // What this computer's entries about sessions that ended
                // hidden keep out of sight is in the main computer's files:
                // remember how long it keeps them. The number is almost
                // never news, and then nothing is locked or written: the
                // answer waits for nobody. When it is news and cannot be
                // written down, that changes nothing in the answer either:
                // the main computer says it again with every question, and
                // the round that drops entries writes the same file.
                if let Some(days) = keeps_days {
                    let _ = this.store().note_main_keeps(days);
                }
                this.hidden().map(|hidden| hidden_answer(&hidden, this.clock().now()))
            }
            Order::Run { caller, tool, input } => {
                // Through this computer's own dispatcher, as the caller it
                // really came from: its level, its redaction and this
                // computer's hidden marks hold here as everywhere.
                let caller = caller.arriving().ok_or_else(|| {
                    ToolError::new(ErrorCode::InvalidInput, "The call does not say properly who makes it.")
                })?;
                let dispatcher = self.inner.dispatcher.get().ok_or_else(|| {
                    ToolError::new(ErrorCode::Internal, "This computer is not ready to run tools yet.")
                })?;
                dispatcher.call(&caller, &tool, input).await
            }
            Order::Type { session, text } => {
                Ok(match self.inner.terminal.type_into(this.host(), &session, &text).await {
                    Ok(()) => json!({"delivered": true}),
                    Err(error) => json!({"delivered": false, "error": error}),
                })
            }
            Order::Mark { id, hidden } => marks::set_hidden(this, &id, hidden).await,
            Order::FileLook { caller, session, path } => {
                let hand = self.hand_or_unsupported()?;
                let caller = file_caller(&caller)?;
                to_answer(hand.look(&caller, &session, &path).await?)
            }
            Order::FileLanding { caller, session } => {
                let hand = self.hand_or_unsupported()?;
                let caller = file_caller(&caller)?;
                to_answer(hand.landing(&caller, &session).await?)
            }
            Order::FileSend { transfer, session, name, size, mark, age_s, left_ms } => {
                let hand = self.hand_or_unsupported()?;
                let left = Duration::from_millis(left_ms);
                let spec = SendSpec { transfer, session, name, size, mark, age_s, left };
                let source = hand.open_send(&spec).await?;
                // On its own: the stream goes on after "opened" is answered.
                let runner = self.runner(hand);
                tokio::spawn(async move {
                    let _ = runner.send(&spec, source).await;
                });
                Ok(json!({"opened": true}))
            }
            Order::FileTake { transfer, session, folder, mark, name, declared, age_s, left_ms } => {
                let hand = self.hand_or_unsupported()?;
                let left = Duration::from_millis(left_ms);
                let spec = TakeSpec { transfer, session, folder, mark, name, declared, age_s, left };
                let taking = hand.start_take(&spec).await?;
                // The answer is the end of the transfer: what was saved.
                to_answer(self.runner(hand).take(&spec, taking).await?)
            }
        }
    }

    /// Send the picture whenever there is news, and now and then anyway.
    async fn send_pictures(self) {
        let timing = self.inner.timing.clone();
        let mut pause = timing.retry_first;
        loop {
            tokio::select! {
                () = self.inner.news.notified() => {}
                () = tokio::time::sleep(timing.refresh) => {}
            }
            if !self.lock_state().reachable {
                continue;
            }
            let Some((up, sent)) = self.due() else { continue };
            if self.ask(&up, timing.ask).await.is_ok() {
                self.got_through(sent);
                pause = timing.retry_first;
            } else if self.lock_state().reachable {
                // It did not get through although the line is up: what a
                // session waits for must not wait for the next look. Tried
                // again shortly. (A line that is down says so itself when
                // it is back.)
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(timing.retry_most);
                self.inner.news.notify_one();
            }
        }
    }

    /// What there is to tell the main computer about the sessions now, and
    /// what will have been told once it got through.
    fn due(&self) -> Option<(Up, Option<Told>)> {
        let reporter = self.reporter();
        if reporter.blind {
            return (!reporter.blind_said).then_some((Up::Blind, None));
        }
        let last = reporter.last.as_ref()?;
        let fresh = reporter
            .sent
            .as_ref()
            .is_some_and(|(sent, at)| sent == last && at.elapsed() < self.inner.timing.refresh);
        if fresh && reporter.was.is_empty() {
            return None;
        }
        let sessions = last
            .iter()
            .map(|(id, facts)| WireSession {
                id: id.clone(),
                facts: facts.into(),
                was: reporter.was.get(id).map(Into::into),
            })
            .collect();
        let ended = reporter
            .was
            .iter()
            .filter(|(id, _)| !last.contains_key(*id))
            .map(|(id, was)| WireEnded { id: id.clone(), was: was.into() })
            .collect();
        let ended_shown = reporter.ended_shown.iter().cloned().collect();
        Some((
            Up::Picture { sessions, ended, ended_shown },
            Some(Told {
                picture: last.clone(),
                was: reporter.was.clone(),
                ended_shown: reporter.ended_shown.clone(),
            }),
        ))
    }

    /// The main computer took what [`MemberLink::due`] gave.
    fn got_through(&self, told: Option<Told>) {
        let mut reporter = self.reporter();
        match told {
            None => reporter.blind_said = true,
            Some(told) => {
                // Only what was told is forgotten: what happened while the
                // message was under way is still to be said.
                reporter.was.retain(|id, was| told.was.get(id) != Some(was));
                reporter.ended_shown.retain(|id| !told.ended_shown.contains(id));
                reporter.sent = Some((told.picture, Instant::now()));
                if !reporter.was.is_empty() {
                    self.inner.news.notify_one();
                }
            }
        }
    }
}

/// A message to the main computer that got no answer.
struct Unanswered {
    /// `main_unreachable` in the words that fit how the line is (or what
    /// the main computer itself refused with).
    error: ToolError,
    /// Whether the message may have reached the main computer all the same.
    may_have_arrived: bool,
}

/// What one picture told the main computer.
struct Told {
    picture: BTreeMap<String, SessionFacts>,
    was: BTreeMap<String, SessionFacts>,
    ended_shown: BTreeSet<String>,
}

/// The joined computer's watcher hands every look here.
impl Outlet for MemberLink {
    fn picture(
        &self,
        sessions: Vec<(String, SessionFacts)>,
        ended_hidden: BTreeSet<String>,
        ended_muted: BTreeSet<String>,
    ) {
        let now: BTreeMap<String, SessionFacts> = sessions.into_iter().collect();
        {
            let mut reporter = self.reporter();
            // Nothing is kept to be said of a session that is hidden now or
            // was hidden when it ended, also not what it was while it could
            // still be seen.
            reporter.was.retain(|id, _| match now.get(id) {
                Some(facts) => facts.standing != Standing::Unwatched,
                None => !ended_hidden.contains(id),
            });
            if let Some(before) = reporter.last.take() {
                for (id, was) in before {
                    // It ended, and without the hidden mark: it was not
                    // hidden at the last look, and not hidden after it.
                    let ended_shown = !now.contains_key(&id)
                        && was.standing != Standing::Unwatched
                        && !ended_hidden.contains(&id);
                    let silent = match now.get(&id) {
                        Some(facts) => facts.standing == Standing::Quiet,
                        // The end of a session that was hidden when it
                        // ended is never said, also not when it was
                        // hidden only after the last look.
                        None => ended_shown,
                    };
                    // Bounded: beyond this many, the main computer is not
                    // told that the session ended without the hidden mark
                    // (and says nothing it still held about it).
                    if ended_shown && reporter.ended_shown.len() < MAX_REMEMBERED {
                        reporter.ended_shown.insert(id.clone());
                    }
                    // Bounded: beyond this many, an exit nobody could be
                    // told about is not remembered.
                    if was_busy(&was) && silent && reporter.was.len() < MAX_REMEMBERED {
                        reporter.was.insert(id, was);
                    }
                }
            }
            // The end of a session that carried the muted mark to its end
            // is no exit to tell, also when it was muted only after the
            // last look. Neither is what it was before it was muted.
            reporter.was.retain(|id, _| !ended_muted.contains(id));
            reporter.last = Some(now);
            reporter.blind = false;
            reporter.blind_said = false;
        }
        self.inner.news.notify_one();
    }

    fn unknown(&self) {
        self.reporter().blind = true;
        self.inner.news.notify_one();
    }
}

/// The caller of an order about files, as this computer reads it.
fn file_caller(caller: &WireCaller) -> ToolResult<tenawa_tools::Caller> {
    caller.arriving().ok_or_else(|| {
        ToolError::new(ErrorCode::InvalidInput, "The call does not say properly who makes it.")
    })
}

/// An answer of the hand as it travels.
fn to_answer(answer: impl serde::Serialize) -> ToolResult {
    serde_json::to_value(answer)
        .map_err(|_| ToolError::new(ErrorCode::Internal, "An answer of this computer could not be written."))
}

/// What the answer to an order to type says.
pub(crate) fn typed(answer: &Value) -> Result<(), tenawa_store::DeliveryError> {
    if answer.get("delivered").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    Err(answer
        .get("error")
        .cloned()
        .and_then(|word| serde_json::from_value(word).ok())
        .unwrap_or(tenawa_store::DeliveryError::Failed))
}
