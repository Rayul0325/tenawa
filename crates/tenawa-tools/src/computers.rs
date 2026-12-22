//! The computers a tool can reach.
//!
//! Tools never assume there is one computer. They ask [`Computers`] for the
//! sessions of each computer and for running a call on a named computer, and
//! do their own work only for sessions of this computer.
//!
//! This crate knows exactly one computer, this one: [`ThisComputer`] holds
//! its engine, store and agent definitions, and [`ThisComputerOnly`] is the
//! [`Computers`] made of it alone. The layer that joins several computers
//! brings its own implementation ([`crate::ToolContext::with_computers`]),
//! built around the same [`ThisComputer`].

use crate::caller::Caller;
use crate::clock::Clock;
use crate::first_question::{ScreenMemory, apply, questions_on_screens};
use crate::since::SinceTracker;
use crate::tool::BoxFuture;
use crate::withheld::Withheld;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use tenawa_agents::{AgentSet, LiveAgentSet};
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_engine::{Engine, EngineExt, ListQuery, Terminal, TerminalFacts};
use tenawa_session::{
    Audience, ForegroundInput, HostContext, HostSessions, Lifecycle, SessionRow, StatusInput, TerminalInput,
    WaitKind, build_sessions,
};
use tenawa_store::chrono::{DateTime, Utc};
use tenawa_store::{
    Alert, EndedHidden, HiddenNow, HistoryEntry, Mark, RemovedComputer, Secret, Store, StoreError,
};
use tokio::sync::Notify;

/// One computer's sessions, or why they could not be had.
#[derive(Debug, Clone, PartialEq)]
pub struct ComputerSessions {
    pub host: String,
    /// The sessions as the audience asked for may know them. An error when
    /// the computer, or its engine, could not be reached.
    pub sessions: Result<HostSessions, ToolError>,
}

impl ComputerSessions {
    /// Whether this computer answered.
    pub fn connected(&self) -> bool {
        self.sessions.is_ok()
    }

    /// The `hosts[]` line of a result: `{host, connected, message?}`.
    pub fn host_json(&self) -> Value {
        let mut line = Map::new();
        line.insert("host".to_string(), json!(self.host));
        line.insert("connected".to_string(), json!(self.connected()));
        if let Err(error) = &self.sessions {
            line.insert("message".to_string(), json!(error.message));
        }
        Value::Object(line)
    }
}

/// The hidden sessions of every computer: what an outside caller must never
/// be shown, in session rows and in anything that names a session (history
/// lines, alerts, raw engine results).
///
/// A session that ended while it was hidden is hidden still, for what was
/// recorded about it ([`HiddenSessions::ended_hidden`]): its mark went
/// with it, and its computer remembers that it ended hidden.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HiddenSessions {
    by_host: BTreeMap<String, BTreeSet<String>>,
    /// The sessions of each computer that ended hidden, and when.
    ended: BTreeMap<String, Vec<EndedHidden>>,
    /// Computers whose hidden marks are not known.
    unknown: BTreeSet<String>,
    /// Whether the computers named here are all there are: then what
    /// carries the name of any other computer is not shown.
    no_others: bool,
    /// Computers that were removed, by name in lower case: how far the
    /// entries of each go.
    removed: BTreeMap<String, RemovedComputer>,
}

/// What an outside caller may know of a session, by the hidden marks of
/// the session's computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sight {
    /// Its computer says that it is not hidden.
    Shown,
    /// Its computer says that it is hidden; or its computer is not there
    /// any more, and so can never say that it is not.
    Hidden,
    /// Its computer cannot say right now (it cannot be asked, was never
    /// asked, or its marks could not be read): not shown now, and nothing
    /// is known about later.
    CannotTell,
}

impl HiddenSessions {
    pub fn new() -> HiddenSessions {
        HiddenSessions::default()
    }

    /// Add the ids of the hidden sessions of `host` (as its store keeps them).
    pub fn add(&mut self, host: &str, ids: impl IntoIterator<Item = String>) {
        self.by_host.entry(host.to_string()).or_default().extend(ids);
    }

    /// Add the sessions of `host` that ended while they were hidden (as its
    /// store keeps them, with the moment each ended).
    pub fn add_ended(&mut self, host: &str, ended: impl IntoIterator<Item = EndedHidden>) {
        self.ended.entry(host.to_string()).or_default().extend(ended);
    }

    /// Add what the store of `host` says right now: its hidden sessions,
    /// and the ones that ended hidden.
    pub fn add_now(&mut self, host: &str, now: HiddenNow) {
        self.add(host, now.marked);
        self.add_ended(host, now.ended);
    }

    /// The sessions of `host` that ended hidden, as they were added.
    pub fn ended_of(&self, host: &str) -> &[EndedHidden] {
        self.ended.get(host).map_or(&[], Vec::as_slice)
    }

    /// Nobody could say which sessions of `host` are hidden (it cannot be
    /// reached and was never heard from): until it says so itself, every
    /// one of its sessions counts as hidden.
    pub fn add_all(&mut self, host: &str) {
        self.unknown.insert(host.to_string());
    }

    /// The computers named so far ([`HiddenSessions::add`],
    /// [`HiddenSessions::add_all`]) are all there are. An entry that
    /// carries any other computer's name belongs to a computer that is
    /// not there (it was removed, or left): nobody can ever say whether
    /// its session was hidden, so it is not shown.
    ///
    /// `removed` are the computers that were removed, with where the
    /// entries of each end: an entry up to there is the removed
    /// computer's also when another computer has its name now.
    pub fn of_no_other_computer(&mut self, removed: impl IntoIterator<Item = RemovedComputer>) {
        self.no_others = true;
        for computer in removed {
            self.removed.insert(computer.host.to_lowercase(), computer);
        }
    }

    /// Whether `host` is none of the computers there are.
    fn is_gone(&self, host: &str) -> bool {
        self.no_others && !self.by_host.contains_key(host) && !self.unknown.contains(host)
    }

    /// What an outside caller may know of the session `session` of `host`.
    pub fn sight(&self, host: &str, session: &str) -> Sight {
        if self.unknown.contains(host) {
            Sight::CannotTell
        } else if self.hides(Some(host), session) {
            Sight::Hidden
        } else {
            Sight::Shown
        }
    }

    /// What an outside caller may know of an alert of the ledger. An alert
    /// of a computer that was removed is hidden for good, whoever has its
    /// name now, and so is an alert born about a session that ended hidden
    /// later (also when it was born before the session was hidden).
    pub fn sight_of(&self, alert: &Alert) -> Sight {
        let ends = self.removed.get(&alert.host.to_lowercase());
        if ends.is_some_and(|removed| alert.seq <= removed.seq) {
            return Sight::Hidden;
        }
        match self.sight(&alert.host, &alert.id) {
            Sight::Shown if self.ended_hidden(Some(&alert.host), &alert.id, alert.at) => Sight::Hidden,
            sight => sight,
        }
    }

    /// Whether a line of the call history is not to be shown: it was aimed
    /// at a computer that is not there (any more), or at a session that is
    /// hidden, that ended hidden after the call, or that nobody can tell
    /// about right now.
    pub fn hides_line(&self, line: &HistoryEntry) -> bool {
        if let Some(host) = &line.host {
            let ends = self.removed.get(&host.to_lowercase());
            if self.is_gone(host) || ends.is_some_and(|removed| line.at <= removed.at) {
                return true;
            }
        }
        let host = line.host.as_deref();
        line.session
            .as_deref()
            .is_some_and(|session| self.hides(host, session) || self.ended_hidden(host, session, line.at))
    }

    /// Whether what was recorded at the moment `at` about `session` (an
    /// address, or `<host>/<address>`) of `host` is about a session that
    /// ended hidden ([`EndedHidden::covers`]): it was recorded up to the
    /// end of one of that id, or after it while no other session had been
    /// made under the address. Without a host: whether that holds on any
    /// computer.
    ///
    /// What is recorded from the moment another session is made under the
    /// address (the engine's state was wiped) is about that other session.
    pub fn ended_hidden(&self, host: Option<&str>, session: &str, at: DateTime<Utc>) -> bool {
        self.ended.iter().filter(|(name, _)| host.is_none_or(|host| host == *name)).any(|(name, ended)| {
            // The entries that hold at that moment, read as the marks they were.
            let then = ended.iter().filter(|ended| ended.covers(at));
            let marks = HostContext {
                host: name.clone(),
                hidden: then.map(|ended| ended.session.clone()).collect(),
                ..HostContext::default()
            };
            marks.is_hidden(session)
        })
    }

    /// Whether `session` (an address, or `<host>/<address>`) is not to be
    /// shown as a session of `host`: it is hidden there, or nobody can
    /// tell right now. Without a host: whether that holds on any computer.
    pub fn hides(&self, host: Option<&str>, session: &str) -> bool {
        let named = session.split_once('/').map(|(name, _)| name);
        if self.unknown.iter().any(|name| host.or(named).is_none_or(|asked| asked == name)) {
            return true;
        }
        if host.is_some_and(|host| self.is_gone(host)) {
            return true;
        }
        self.by_host.iter().any(|(name, ids)| {
            let marks = HostContext { host: name.clone(), hidden: ids.clone(), ..HostContext::default() };
            host.is_none_or(|host| host == name) && marks.is_hidden(session)
        })
    }
}

/// The computers a tool can reach. See the module documentation.
pub trait Computers: Send + Sync {
    /// The host name of the computer this runs on.
    fn this_host(&self) -> &str;

    /// The host name of every known computer, this one first.
    fn hosts(&self) -> Vec<String>;

    /// The sessions of `host`, or of every computer, as `audience` may know
    /// them: each computer applies its own hidden marks. One entry per
    /// computer asked; a computer that cannot be reached has an error
    /// instead of sessions and the others still answer. An unknown `host`
    /// gives no entry.
    fn sessions<'a>(
        &'a self,
        audience: Audience,
        host: Option<&'a str>,
    ) -> BoxFuture<'a, Vec<ComputerSessions>>;

    /// The hidden sessions of every computer.
    fn hidden(&self) -> BoxFuture<'_, ToolResult<HiddenSessions>>;

    /// Run a tool call on another computer and hand back what it answered.
    /// Tools call this only for a `host` other than [`Computers::this_host`];
    /// what belongs to this computer they do themselves.
    fn run<'a>(
        &'a self,
        host: &'a str,
        caller: &'a Caller,
        tool: &'a str,
        input: Value,
    ) -> BoxFuture<'a, ToolResult>;

    /// Whether this computer is joined to a main computer. Then
    /// [`Computers::on_main`] always gives an answer.
    fn is_joined(&self) -> bool {
        false
    }

    /// Run a tool call on the main computer, when this computer is joined
    /// to one: what only the main computer keeps (the alerts, where they
    /// go) is answered there. `None` when this computer is the main one,
    /// which then does the work itself.
    fn on_main<'a>(
        &'a self,
        _caller: &'a Caller,
        _tool: &'a str,
        _input: Value,
    ) -> Option<BoxFuture<'a, ToolResult>> {
        None
    }

    /// What a `host` that is not among [`Computers::hosts`] is answered
    /// with: `host_unknown`, unless this computer cannot tell right now
    /// which computers there are (a joined computer that does not reach
    /// the main one: `main_unreachable`).
    fn unknown_host(&self, host: &str) -> ToolError {
        host_unknown(host)
    }
}

/// This computer: its engine, its store, its agent definitions and what the
/// service has seen of its sessions.
pub struct ThisComputer {
    host: String,
    engine: Arc<dyn Engine>,
    store: Store,
    agents: LiveAgentSet,
    since: SinceTracker,
    clock: Arc<dyn Clock>,
    withheld: Withheld,
    /// The sessions that were hidden through this service since its
    /// watcher last looked.
    hidden_since: Mutex<BTreeSet<String>>,
    /// Raised when a session was hidden or shown again.
    marks_changed: Notify,
    /// The secret this computer's screen tokens are keyed with, once it
    /// was read from the store.
    screen_key: OnceLock<Secret>,
    /// What was last found on the screens of the sessions whose first
    /// question can only be told by their screen (see
    /// [`crate::first_question`]). In memory only.
    questions: ScreenMemory,
}

impl std::fmt::Debug for ThisComputer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ThisComputer").field("host", &self.host).finish_non_exhaustive()
    }
}

impl ThisComputer {
    /// `agents`: a fixed [`AgentSet`], or one that follows its folder
    /// ([`AgentSet::follow`]).
    pub fn new(
        engine: Arc<dyn Engine>,
        store: Store,
        agents: impl Into<LiveAgentSet>,
        host: impl Into<String>,
        clock: Arc<dyn Clock>,
    ) -> ThisComputer {
        ThisComputer {
            host: host.into(),
            engine,
            store,
            agents: agents.into(),
            since: SinceTracker::new(),
            clock,
            withheld: Withheld::default(),
            hidden_since: Mutex::new(BTreeSet::new()),
            marks_changed: Notify::new(),
            screen_key: OnceLock::new(),
            questions: ScreenMemory::default(),
        }
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn engine(&self) -> &dyn Engine {
        self.engine.as_ref()
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// The agent definitions as they are now.
    pub fn agents(&self) -> Arc<AgentSet> {
        self.agents.current()
    }

    /// When the service saw each session of this computer enter its state.
    pub fn since(&self) -> &SinceTracker {
        &self.since
    }

    pub fn clock(&self) -> &dyn Clock {
        self.clock.as_ref()
    }

    /// The alerts outside connections could not be shown yet.
    pub fn withheld(&self) -> &Withheld {
        &self.withheld
    }

    /// The secret the screen tokens of this computer's sessions are keyed
    /// with ([`Store::screen_key`]): read from the store the first time it
    /// is needed (and made then, on a computer that has none yet), the same
    /// from then on. Every token of a session of this computer is made and
    /// compared with it, on this computer.
    pub fn screen_key(&self) -> Result<Secret, StoreError> {
        if let Some(key) = self.screen_key.get() {
            return Ok(key.clone());
        }
        let key = self.store.screen_key()?;
        Ok(self.screen_key.get_or_init(|| key).clone())
    }

    /// The hidden mark of the session `id` (its address) was just set
    /// (`true`) or taken off, after it was written to the store. The
    /// watcher is told at once ([`ThisComputer::marks_changed`]), and a
    /// session that was hidden is remembered until the watcher has looked
    /// ([`ThisComputer::take_hidden_since`]): it stays known as hidden
    /// also when it ends, and its mark is forgotten, before that look.
    pub fn note_hidden(&self, id: &str, hidden: bool) {
        {
            let mut since = self.hidden_since.lock().unwrap_or_else(PoisonError::into_inner);
            if hidden {
                since.insert(id.to_string());
            } else {
                since.remove(id);
            }
        }
        self.marks_changed.notify_one();
    }

    /// The sessions hidden since this was last asked. Whoever takes them
    /// looks at this computer's sessions next; when it cannot, it gives
    /// them back ([`ThisComputer::hidden_since_again`]).
    pub fn take_hidden_since(&self) -> BTreeSet<String> {
        std::mem::take(&mut *self.hidden_since.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The sessions hidden since [`ThisComputer::take_hidden_since`] last
    /// took them, as they are now, and left where they are: whoever works
    /// on what was decided about a session before the next look asks this
    /// to know which sessions it must not touch any more. Only the look
    /// takes them.
    pub fn hidden_since_peek(&self) -> BTreeSet<String> {
        self.hidden_since.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Give back what [`ThisComputer::take_hidden_since`] gave: nobody
    /// could look after all.
    pub fn hidden_since_again(&self, ids: BTreeSet<String>) {
        self.hidden_since.lock().unwrap_or_else(PoisonError::into_inner).extend(ids);
    }

    /// Wait until a session was hidden or shown again (also when that
    /// happened before this was called and nobody waited).
    pub async fn marks_changed(&self) {
        self.marks_changed.notified().await;
    }

    /// This computer's sessions as `audience` may know them: the running
    /// ones as rows, the finished ones apart. Each call is also an
    /// observation for [`ThisComputer::since`].
    pub async fn sessions(&self, audience: Audience) -> ToolResult<HostSessions> {
        // Without the marks nobody can tell what is hidden: no rows at all then.
        let marked = |mark| self.store.marked(mark).map_err(|error| store_failure(&error));
        let (hidden, muted) = (marked(Mark::Hidden)?, marked(Mark::Muted)?);
        // The sessions that ended hidden: without them nobody can tell an
        // outside caller's rows from what it must not be shown. They are
        // read after the marks (see `Store::hidden_now`) and before the
        // engine is asked: an entry is written after its session ended, so
        // whatever stands under its address in a list that is made after
        // the entry was read is not that session any more.
        let ended = match self.store.ended_hidden() {
            Ok(ended) => ended,
            Err(error) if audience == Audience::Outside => return Err(store_failure(&error)),
            Err(_) => Vec::new(),
        };
        let listed = self.engine.list(&ListQuery { all: true, labels: BTreeMap::new() }).await?;
        let terminals: Vec<TerminalInput> = listed.iter().map(|terminal| terminal_input(terminal)).collect();
        let definitions = self.agents();
        let agents =
            |program: &str, argv: &[String]| definitions.agent_for(program, argv).map(str::to_string);
        let mut marks = HostContext { host: self.host.clone(), hidden, muted, since: BTreeMap::new() };

        // The tracker sees every session, also the ones this audience may not.
        let mut everything = build_sessions(&marks, &terminals, &agents, Audience::Inside);
        // A first question that only the screen tells is a wait before the
        // tracker sees the state, so that `since` is when the wait began.
        let told = self.questions_told(&everything.rows, true).await;
        apply(&mut everything.rows, &told);
        self.since.observe(
            everything.rows.iter().map(|row| (row.id.as_str(), row.state.as_str())),
            self.clock.now(),
        );
        marks.since = self.since.all();
        // Not being able to write down that an address is another session's
        // now changes nothing for this caller (the address stays the ended
        // session's a while longer). The service's session round writes the
        // same, and says so when it cannot.
        for (session, taken_at) in addresses_taken(&self.host, &ended, &listed, self.clock.now()) {
            let _ = self.store.note_address_taken(&session, taken_at);
        }
        // What ended hidden is as absent for an outside caller as what is
        // hidden: the record the engine still holds of it is no finished
        // session to it, and its address is no session's parent, whether
        // the engine still holds that record or not. (To an inside caller
        // a hidden mark takes nothing away, on a finished record least of
        // all.)
        let theirs = ended.iter().filter(|ended| address_still_theirs(&self.host, ended, &listed));
        marks.hidden.extend(theirs.map(|ended| ended.session.clone()));
        let mut sessions = build_sessions(&marks, &terminals, &agents, audience);
        apply(&mut sessions.rows, &told);
        Ok(sessions)
    }

    /// The first questions that the screens of `rows` (rows built for an
    /// inside caller) show, as [`crate::first_question`] says. `whole_list`:
    /// `rows` are all this computer's sessions.
    pub(crate) async fn questions_told(
        &self,
        rows: &[SessionRow],
        whole_list: bool,
    ) -> BTreeMap<String, WaitKind> {
        questions_on_screens(self.engine.as_ref(), &self.agents(), &self.questions, rows, whole_list).await
    }

    /// What this computer's store says right now about which of its
    /// sessions an outside caller must not be shown: the ids of the hidden
    /// ones, and the ones that ended hidden.
    pub fn hidden(&self) -> ToolResult<HiddenNow> {
        self.store.hidden_now().map_err(|error| store_failure(&error))
    }
}

/// Whether `id` (an address, or `<host>/<address>`) is the address the
/// session `ended` of the computer `host` had.
fn is_address_of(host: &str, ended: &EndedHidden, id: &str) -> bool {
    let marks = HostContext {
        host: host.to_string(),
        hidden: BTreeSet::from([ended.session.clone()]),
        ..HostContext::default()
    };
    marks.is_hidden(id)
}

/// Whether `terminal`, a record of the engine of the computer `host`, is
/// what that engine still holds of the session `ended`, which ended hidden:
/// a finished record under the session's address that was not made after
/// the session ended.
///
/// A record under that address that runs, or that was made later, is of
/// another session (the engine's state was wiped and the address is in use
/// again): the entry says nothing about it. A finished record that does not
/// say when it was made counts as the session's.
pub fn is_record_of(host: &str, ended: &EndedHidden, terminal: &TerminalFacts) -> bool {
    let made_later = terminal
        .created_ms
        .is_some_and(|made| i64::try_from(made).is_ok_and(|made| made > ended.ended_at.timestamp_millis()));
    terminal.is_finished() && is_address_of(host, ended, &terminal.address) && !made_later
}

/// Whether the address of the session `ended` of the computer `host`, which
/// ended hidden, is still that session's in `listed`, what the engine of
/// that computer lists: no terminal stands under it that is not the
/// session's own record.
///
/// As long as that is so, the address names the session that ended hidden
/// wherever the engine still says it (as the `parent` of a session it
/// started, as the sender of a message), also when the engine holds no
/// record of the session itself any more. Once another session stands
/// under the address, the address is that session's.
pub fn address_still_theirs(host: &str, ended: &EndedHidden, listed: &[Terminal]) -> bool {
    let under_it = |terminal: &&Terminal| is_address_of(host, ended, &terminal.address);
    listed.iter().filter(under_it).all(|terminal| is_record_of(host, ended, terminal))
}

/// The ids (as the entries carry them) of those of `ended`, sessions of
/// the computer `host` that ended hidden, of which the engine of that
/// computer still holds something in `listed`: the record of the session,
/// or a terminal that names the session's address as its parent.
///
/// While the engine holds the record, a call can still be aimed at it (and
/// is written down), and the record can be asked for; while a terminal
/// names the address as its parent, the entry is what keeps that from
/// outside callers.
pub fn held_by_engine(host: &str, ended: &[EndedHidden], listed: &[Terminal]) -> BTreeSet<String> {
    let holds = |ended: &&EndedHidden| {
        listed.iter().any(|terminal| {
            let its_child =
                terminal.parent.as_deref().is_some_and(|parent| is_address_of(host, ended, parent));
            its_child || is_record_of(host, ended, terminal)
        })
    };
    ended.iter().filter(holds).map(|ended| ended.session.clone()).collect()
}

/// For each of `ended`, the sessions of the computer `host` that ended
/// hidden, under whose address `listed` holds another session, and that
/// does not say yet when its address was taken: its id and that moment
/// ([`Store::note_address_taken`]). From that moment on what is recorded
/// about the address is the other session's ([`EndedHidden::covers`]).
///
/// The moment is the one the engine says the other session was made at;
/// when it does not say one after the end, it is `now`. `listed` must have
/// been asked for after `ended` was read: in an older list the ended
/// session itself may still run under its address.
pub fn addresses_taken(
    host: &str,
    ended: &[EndedHidden],
    listed: &[Terminal],
    now: DateTime<Utc>,
) -> Vec<(String, DateTime<Utc>)> {
    let open = ended.iter().filter(|ended| ended.taken_at.is_none());
    let taken = open.filter_map(|ended| {
        let other = listed.iter().find(|terminal| {
            is_address_of(host, ended, &terminal.address) && !is_record_of(host, ended, terminal)
        })?;
        let made = other.created_ms.and_then(|made| i64::try_from(made).ok());
        let made = made.and_then(DateTime::<Utc>::from_timestamp_millis);
        Some((ended.session.clone(), made.filter(|made| *made > ended.ended_at).unwrap_or(now)))
    });
    taken.collect()
}

/// The [`Computers`] of a tenawa that knows no other computer.
#[derive(Debug, Clone)]
pub struct ThisComputerOnly(pub Arc<ThisComputer>);

impl Computers for ThisComputerOnly {
    fn this_host(&self) -> &str {
        self.0.host()
    }

    fn hosts(&self) -> Vec<String> {
        vec![self.0.host().to_string()]
    }

    fn sessions<'a>(
        &'a self,
        audience: Audience,
        host: Option<&'a str>,
    ) -> BoxFuture<'a, Vec<ComputerSessions>> {
        Box::pin(async move {
            if host.is_some_and(|host| host != self.0.host()) {
                return Vec::new();
            }
            vec![ComputerSessions {
                host: self.0.host().to_string(),
                sessions: self.0.sessions(audience).await,
            }]
        })
    }

    fn hidden(&self) -> BoxFuture<'_, ToolResult<HiddenSessions>> {
        Box::pin(async move {
            let mut hidden = HiddenSessions::new();
            hidden.add_now(self.0.host(), self.0.hidden()?);
            Ok(hidden)
        })
    }

    fn run<'a>(
        &'a self,
        host: &'a str,
        _caller: &'a Caller,
        tool: &'a str,
        _input: Value,
    ) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            if host == self.0.host() {
                return Err(ToolError::new(
                    ErrorCode::Internal,
                    format!(
                        "`{tool}` was sent to \"{host}\", which is this computer; a tool does its own work here."
                    ),
                ));
            }
            Err(host_unknown(host))
        })
    }
}

/// What the session rules need to know about one engine terminal.
pub fn terminal_input(terminal: &TerminalFacts) -> TerminalInput {
    TerminalInput {
        address: terminal.address.clone(),
        name: terminal.name.clone(),
        title: terminal.title.clone(),
        cwd: terminal.cwd.clone(),
        argv: terminal.argv.clone(),
        labels: terminal.labels.clone(),
        parent: terminal.parent.clone(),
        life: Lifecycle::from_engine_word(&terminal.state),
        status: terminal.status.as_ref().map(|status| StatusInput {
            state: status.state.clone(),
            kind: status.kind.clone(),
            msg: status.msg.clone().unwrap_or_default(),
        }),
        turn: terminal.turn,
        foreground: terminal.foreground.as_ref().map(|program| ForegroundInput {
            name: program.name.clone(),
            argv: program.argv.clone(),
            cwd: program.cwd.clone(),
        }),
    }
}

/// `host_unknown` for a host name no computer has.
pub(crate) fn host_unknown(host: &str) -> ToolError {
    ToolError::new(ErrorCode::HostUnknown, format!("No computer is named \"{host}\"."))
}

/// `internal` for a store file that could not be used.
pub(crate) fn store_failure(error: &StoreError) -> ToolError {
    ToolError::new(ErrorCode::Internal, format!("tenawa could not use its own files: {error}."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tenawa_store::chrono::{DateTime, Utc};

    #[test]
    fn hidden_sessions_are_known_per_computer_in_both_spellings() {
        let mut hidden = HiddenSessions::new();
        hidden.add("studio", ["t5".to_string(), "studio/t9".to_string()]);
        hidden.add("mb", ["t1".to_string()]);
        assert!(hidden.hides(Some("studio"), "t5"));
        assert!(hidden.hides(Some("studio"), "studio/t5"));
        assert!(hidden.hides(Some("studio"), "t9"));
        assert!(!hidden.hides(Some("studio"), "t1"), "t1 is hidden on another computer");
        assert!(hidden.hides(Some("mb"), "t1"));
        assert!(!hidden.hides(Some("nowhere"), "t5"));
        // Without a computer: hidden anywhere counts.
        assert!(hidden.hides(None, "t1") && hidden.hides(None, "t5") && hidden.hides(None, "mb/t1"));
        assert!(!hidden.hides(None, "t2"));
        assert!(!HiddenSessions::new().hides(None, "t5"));
    }

    #[test]
    fn a_computer_whose_marks_nobody_knows_hides_everything_it_has() {
        let mut hidden = HiddenSessions::new();
        hidden.add("studio", ["t5".to_string()]);
        hidden.add_all("air");
        assert!(hidden.hides(Some("air"), "t1") && hidden.hides(Some("air"), "air/t9"));
        assert!(hidden.hides(None, "air/t9"), "named by its id alone");
        assert!(hidden.hides(None, "t9"), "a bare id may be that computer's");
        assert!(!hidden.hides(Some("studio"), "t1") && !hidden.hides(None, "studio/t1"));
    }

    #[test]
    fn hidden_and_cannot_tell_are_told_apart() {
        let mut hidden = HiddenSessions::new();
        hidden.add("studio", ["t5".to_string()]);
        hidden.add("mb", Vec::new());
        hidden.add_all("air");
        assert_eq!(hidden.sight("studio", "t5"), Sight::Hidden);
        assert_eq!(hidden.sight("studio", "t1"), Sight::Shown);
        assert_eq!(hidden.sight("mb", "t5"), Sight::Shown);
        assert_eq!(hidden.sight("air", "t1"), Sight::CannotTell);
        // Neither of the two is shown.
        assert!(hidden.hides(Some("studio"), "t5") && hidden.hides(Some("air"), "t1"));
    }

    fn alert(host: &str, seq: u64) -> Alert {
        Alert {
            seq,
            at: DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc),
            kind: tenawa_store::AlertKind::NeedsYou,
            wait_kind: None,
            id: "t1".to_string(),
            host: host.to_string(),
            name: None,
            title: None,
            msg: None,
            turn: None,
            reminder: false,
            after_restart: false,
        }
    }

    fn line(host: Option<&str>, session: Option<&str>, at: &str) -> HistoryEntry {
        HistoryEntry {
            at: DateTime::parse_from_rfc3339(at).unwrap().with_timezone(&Utc),
            caller: "bot".to_string(),
            caller_kind: tenawa_core::CallerKind::Connection,
            tool: "look".to_string(),
            host: host.map(str::to_string),
            session: session.map(str::to_string),
            ok: true,
            error: None,
            ms: 1,
            kind: None,
        }
    }

    #[test]
    fn what_names_a_computer_that_is_not_there_is_not_shown_once_the_computers_are_all_named() {
        let mut hidden = HiddenSessions::new();
        hidden.add("studio", ["t5".to_string()]);
        hidden.add("mb", Vec::new());
        // As long as nobody said that these are all: anything else is shown
        // (an inside caller's view names no computer at all).
        assert_eq!(hidden.sight_of(&alert("gone", 1)), Sight::Shown);
        assert!(!HiddenSessions::new().hides_line(&line(Some("gone"), Some("t1"), "2026-03-01T10:00:00Z")));

        hidden.of_no_other_computer(Vec::new());
        assert_eq!(hidden.sight_of(&alert("gone", 1)), Sight::Hidden, "not shown, and not to be remembered");
        assert!(hidden.hides(Some("gone"), "t1"));
        assert_eq!(hidden.sight_of(&alert("mb", 1)), Sight::Shown);
        assert_eq!(hidden.sight_of(&alert("studio", 1)), Sight::Shown);
        // A history line aimed at such a computer, with a session or without.
        for session in [Some("t1"), None] {
            assert!(hidden.hides_line(&line(Some("gone"), session, "2026-03-01T10:00:00Z")));
            assert!(!hidden.hides_line(&line(Some("mb"), session, "2026-03-01T10:00:00Z")));
        }
        // A line that names no computer is judged by its session alone.
        assert!(!hidden.hides_line(&line(None, None, "2026-03-01T10:00:00Z")));
        assert!(hidden.hides_line(&line(None, Some("t5"), "2026-03-01T10:00:00Z")));
    }

    #[test]
    fn entries_up_to_a_computers_removal_stay_out_whoever_has_its_name_now() {
        let removed_at = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let mut hidden = HiddenSessions::new();
        hidden.add("studio", Vec::new());
        // A computer named `mb` is there now, and hides nothing.
        hidden.add("mb", Vec::new());
        // One of that name (typed differently then) was removed at seq 5.
        hidden.of_no_other_computer([RemovedComputer { host: "MB".to_string(), seq: 5, at: removed_at }]);
        for host in ["mb", "MB", "Mb"] {
            assert_eq!(hidden.sight_of(&alert(host, 5)), Sight::Hidden, "{host}: the removed computer's");
        }
        assert_eq!(hidden.sight_of(&alert("mb", 6)), Sight::Shown, "the new computer's");
        assert_eq!(hidden.sight_of(&alert("studio", 3)), Sight::Shown, "another computer's");
        // History lines have no seq: the moment of the removal divides them.
        for host in ["mb", "Mb"] {
            assert!(hidden.hides_line(&line(Some(host), None, "2026-03-01T10:00:00Z")), "{host}");
            assert!(hidden.hides_line(&line(Some(host), Some("t1"), "2026-03-01T09:00:00Z")), "{host}");
        }
        assert!(!hidden.hides_line(&line(Some("mb"), Some("t1"), "2026-03-01T10:00:01Z")));
        assert!(!hidden.hides_line(&line(Some("studio"), Some("t1"), "2026-03-01T09:00:00Z")));

        // The computer that is there now is spelled exactly like the one
        // that was removed: its name is found all the same.
        let mut hidden = HiddenSessions::new();
        hidden.add("MB", Vec::new());
        hidden.of_no_other_computer([RemovedComputer { host: "MB".to_string(), seq: 5, at: removed_at }]);
        assert_eq!(hidden.sight_of(&alert("MB", 5)), Sight::Hidden);
        assert_eq!(hidden.sight_of(&alert("MB", 6)), Sight::Shown);
        assert!(hidden.hides_line(&line(Some("MB"), None, "2026-03-01T10:00:00Z")));
        assert!(!hidden.hides_line(&line(Some("MB"), None, "2026-03-01T10:00:01Z")));
    }

    fn moment(time: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(time).unwrap().with_timezone(&Utc)
    }

    fn ended(session: &str, at: &str) -> EndedHidden {
        EndedHidden::new(session, moment(at))
    }

    /// An entry whose address another session was made under at `taken`.
    fn taken(session: &str, at: &str, taken: &str) -> EndedHidden {
        EndedHidden { taken_at: Some(moment(taken)), ..ended(session, at) }
    }

    fn alert_at(host: &str, id: &str, at: &str) -> Alert {
        Alert { id: id.to_string(), at: moment(at), ..alert(host, 1) }
    }

    #[test]
    fn what_was_recorded_up_to_the_end_of_a_session_that_ended_hidden_is_not_shown() {
        let mut hidden = HiddenSessions::new();
        hidden.add("studio", Vec::new());
        hidden.add("mb", Vec::new());
        // `t5` of `studio` ended hidden at 10:00; `t9` under the other
        // spelling a mark may have, a minute later. Another session was
        // made under each address a second after its end.
        hidden.add_ended(
            "studio",
            [
                taken("t5", "2026-03-01T10:00:00Z", "2026-03-01T10:00:01Z"),
                taken("studio/t9", "2026-03-01T10:01:00Z", "2026-03-01T10:01:01Z"),
            ],
        );
        // Lines of the call history: up to the end, in either spelling.
        for (session, at) in [
            ("t5", "2026-03-01T09:00:00Z"),
            ("studio/t5", "2026-03-01T09:59:59Z"),
            ("t5", "2026-03-01T10:00:00Z"),
            ("t9", "2026-03-01T10:01:00Z"),
            ("studio/t9", "2026-03-01T10:00:30Z"),
        ] {
            assert!(hidden.hides_line(&line(Some("studio"), Some(session), at)), "{session} at {at}");
        }
        // After the end the address is another session's.
        for (host, session, at) in [
            (Some("studio"), "t5", "2026-03-01T10:00:01Z"),
            (Some("studio"), "t9", "2026-03-01T10:01:01Z"),
            // Another session, another computer.
            (Some("studio"), "t6", "2026-03-01T09:00:00Z"),
            (Some("mb"), "t5", "2026-03-01T09:00:00Z"),
            (Some("studio"), "mb/t5", "2026-03-01T09:00:00Z"),
        ] {
            assert!(!hidden.hides_line(&line(host, Some(session), at)), "{session} of {host:?} at {at}");
        }
        // A line that names no computer: ended hidden on any of them counts.
        assert!(hidden.hides_line(&line(None, Some("t5"), "2026-03-01T09:00:00Z")));
        assert!(!hidden.hides_line(&line(None, Some("t5"), "2026-03-01T10:00:01Z")));
        assert!(!hidden.hides_line(&line(Some("studio"), None, "2026-03-01T09:00:00Z")));

        // Alerts of the ledger: born up to the end, hidden for good.
        assert_eq!(hidden.sight_of(&alert_at("studio", "t5", "2026-03-01T09:00:00Z")), Sight::Hidden);
        assert_eq!(hidden.sight_of(&alert_at("studio", "t5", "2026-03-01T10:00:00Z")), Sight::Hidden);
        assert_eq!(hidden.sight_of(&alert_at("studio", "t9", "2026-03-01T10:00:30Z")), Sight::Hidden);
        assert_eq!(hidden.sight_of(&alert_at("studio", "t5", "2026-03-01T10:00:01Z")), Sight::Shown);
        assert_eq!(hidden.sight_of(&alert_at("mb", "t5", "2026-03-01T09:00:00Z")), Sight::Shown);
        assert_eq!(hidden.sight_of(&alert_at("studio", "t6", "2026-03-01T09:00:00Z")), Sight::Shown);

        // It is no hidden session: nothing runs under that mark.
        assert!(!hidden.hides(Some("studio"), "t5"));
        assert_eq!(hidden.sight("studio", "t5"), Sight::Shown);
        assert_eq!(hidden.ended_of("studio").len(), 2);
        assert!(hidden.ended_of("mb").is_empty());
    }

    #[test]
    fn an_address_that_ended_hidden_twice_is_judged_by_the_end_that_covers_the_moment() {
        let mut hidden = HiddenSessions::new();
        hidden.add_ended("studio", [taken("t5", "2026-03-01T10:00:00Z", "2026-03-01T10:00:01Z")]);
        hidden.add_ended("studio", [taken("studio/t5", "2026-03-03T10:00:00Z", "2026-03-03T10:00:01Z")]);
        assert!(hidden.ended_hidden(Some("studio"), "t5", moment("2026-03-02T10:00:00Z")));
        assert!(!hidden.ended_hidden(Some("studio"), "t5", moment("2026-03-03T10:00:01Z")));
        assert!(!HiddenSessions::new().ended_hidden(None, "t5", moment("2026-03-01T09:00:00Z")));
    }

    #[test]
    fn until_another_session_is_made_under_its_address_all_that_is_recorded_is_the_ended_sessions() {
        let mut hidden = HiddenSessions::new();
        hidden.add("studio", Vec::new());
        // Ended hidden at 10:00, and nothing else is known under the address.
        hidden.add_ended("studio", [ended("t5", "2026-03-01T10:00:00Z")]);
        // A call that was aimed at what the engine still holds of it, days later.
        assert!(hidden.hides_line(&line(Some("studio"), Some("t5"), "2026-03-04T10:00:00Z")));
        assert_eq!(hidden.sight_of(&alert_at("studio", "t5", "2026-03-04T10:00:00Z")), Sight::Hidden);
        assert!(!hidden.hides_line(&line(Some("studio"), Some("t6"), "2026-03-04T10:00:00Z")));

        // Another session was made under it on the fifth: what is recorded
        // from then on is that one's, what was recorded before is not.
        let mut hidden = HiddenSessions::new();
        hidden.add_ended("studio", [taken("t5", "2026-03-01T10:00:00Z", "2026-03-05T10:00:00Z")]);
        assert!(hidden.hides_line(&line(Some("studio"), Some("t5"), "2026-03-04T10:00:00Z")));
        assert!(hidden.hides_line(&line(Some("studio"), Some("t5"), "2026-03-05T09:59:59Z")));
        assert!(!hidden.hides_line(&line(Some("studio"), Some("t5"), "2026-03-05T10:00:00Z")));
    }

    #[test]
    fn a_computer_that_cannot_say_which_sessions_ended_hidden_still_cannot_tell() {
        // What it said earlier is not known: its alerts wait until it can be asked.
        let mut hidden = HiddenSessions::new();
        hidden.add_all("mb");
        assert_eq!(hidden.sight_of(&alert_at("mb", "t5", "2026-03-01T09:00:00Z")), Sight::CannotTell);
    }

    fn record(fields: Value) -> TerminalFacts {
        let mut record = json!({"address": "t5", "state": "finished", "created_ms": 1_000});
        for (key, value) in fields.as_object().unwrap() {
            record[key] = value.clone();
        }
        serde_json::from_value(record).unwrap()
    }

    #[test]
    fn the_record_of_a_session_that_ended_hidden_is_a_finished_one_made_before_its_end() {
        // Ended hidden 10 seconds into 1970, to keep the numbers small.
        let gone = ended("t5", "1970-01-01T00:00:10Z");
        assert!(is_record_of("studio", &gone, &record(json!({}))));
        assert!(is_record_of("studio", &gone, &record(json!({"created_ms": 10_000}))), "made at the end");
        // The mark may have been kept under the other spelling.
        assert!(is_record_of("studio", &ended("studio/t5", "1970-01-01T00:00:10Z"), &record(json!({}))));
        // A record that does not say when it was made counts as the session's.
        assert!(is_record_of("studio", &gone, &record(json!({"created_ms": null}))));

        // A session that runs under that address is another session.
        assert!(!is_record_of("studio", &gone, &record(json!({"state": "live"}))));
        // So is a finished one that was made after the end.
        assert!(!is_record_of("studio", &gone, &record(json!({"created_ms": 10_001}))));
        // Another address, another computer's mark.
        assert!(!is_record_of("studio", &gone, &record(json!({"address": "t6"}))));
        assert!(!is_record_of("studio", &ended("mb/t5", "1970-01-01T00:00:10Z"), &record(json!({}))));
    }

    #[tokio::test(start_paused = true)]
    async fn a_hide_is_remembered_until_somebody_looked_and_tells_whoever_waits() {
        use tenawa_engine::fake::FakeEngine;
        let folder = std::env::temp_dir().join(format!("tenawa-tools-note-hidden-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let dirs = tenawa_core::names::Dirs { config: folder.join("config"), data: folder.join("data") };
        let store = Store::open(&dirs).unwrap();
        let clock = Arc::new(crate::ManualClock::new(
            DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc),
        ));
        let this = Arc::new(ThisComputer::new(
            Arc::new(FakeEngine::new()),
            store,
            AgentSet::builtin(),
            "studio",
            clock,
        ));
        // Nobody is told anything while nothing happened.
        let waiting = tokio::spawn({
            let this = this.clone();
            async move { this.marks_changed().await }
        });
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        assert!(!waiting.is_finished());

        this.note_hidden("t1", true);
        this.note_hidden("t2", true);
        // Shown again before anybody looked: it is not one that was hidden.
        this.note_hidden("t2", false);
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        assert!(waiting.is_finished(), "told at once");
        // Told also when nobody waited at that moment.
        tokio::time::timeout(std::time::Duration::from_millis(1), this.marks_changed()).await.unwrap();

        assert_eq!(this.take_hidden_since(), BTreeSet::from(["t1".to_string()]));
        assert!(this.take_hidden_since().is_empty(), "taken once");
        // Whoever could not look after all gives them back.
        this.hidden_since_again(BTreeSet::from(["t1".to_string()]));
        assert_eq!(this.take_hidden_since(), BTreeSet::from(["t1".to_string()]));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_hosts_line_carries_a_message_only_when_not_connected() {
        let up = ComputerSessions { host: "studio".to_string(), sessions: Ok(HostSessions::default()) };
        assert_eq!(up.host_json(), json!({"host": "studio", "connected": true}));
        let down = ComputerSessions {
            host: "mb".to_string(),
            sessions: Err(ToolError::new(ErrorCode::HostUnavailable, "mb is asleep.")),
        };
        assert_eq!(down.host_json(), json!({"host": "mb", "connected": false, "message": "mb is asleep."}));
    }

    /// A record as the engine lists it. `made`: the second of 10:00 it was
    /// made in.
    fn listed(address: &str, state: &str, made: u32, parent: Option<&str>) -> Terminal {
        let made = moment(&format!("2026-03-01T10:00:{made:02}Z")).timestamp_millis();
        let raw = json!({"address": address, "state": state, "created_ms": made, "parent": parent});
        Terminal::from_raw(raw).unwrap()
    }

    #[test]
    fn an_address_is_the_ended_sessions_until_another_session_stands_under_it() {
        // `t5` ended hidden at 10:00:30 (the entry is kept under either spelling).
        for entry in [ended("t5", "2026-03-01T10:00:30Z"), ended("studio/t5", "2026-03-01T10:00:30Z")] {
            let theirs = |list: &[Terminal]| address_still_theirs("studio", &entry, list);
            assert!(theirs(&[]), "nothing is listed under it");
            assert!(theirs(&[listed("t6", "live", 40, Some("t5"))]), "only somebody who names it");
            assert!(theirs(&[listed("t5", "finished", 10, None)]), "its own record");
            // Another session: it runs, or it was made after the end.
            assert!(!theirs(&[listed("t5", "live", 40, None)]));
            assert!(!theirs(&[listed("t5", "finished", 40, None), listed("t6", "live", 40, None)]));
            // On another computer the address is somebody else's.
            assert!(address_still_theirs("mb", &ended("studio/t5", "2026-03-01T10:00:30Z"), &[]));
            assert!(address_still_theirs("mb", &entry, &[listed("t6", "live", 40, None)]));
        }
    }

    #[test]
    fn the_engine_holds_something_of_a_session_while_it_lists_its_record_or_a_session_it_started() {
        let entries = [
            ended("t1", "2026-03-01T10:00:30Z"),
            ended("studio/t2", "2026-03-01T10:00:30Z"),
            ended("t3", "2026-03-01T10:00:30Z"),
            ended("t4", "2026-03-01T10:00:30Z"),
        ];
        let list = [
            // The record of the first.
            listed("t1", "finished", 10, None),
            // A session the second started, itself finished.
            listed("t7", "finished", 20, Some("t2")),
            // Under the address of the third another session runs.
            listed("t3", "live", 40, None),
            listed("t8", "live", 40, Some("t9")),
        ];
        let held = held_by_engine("studio", &entries, &list);
        assert_eq!(held, BTreeSet::from(["t1".to_string(), "studio/t2".to_string()]));
        assert!(held_by_engine("studio", &entries, &[]).is_empty());
    }

    #[test]
    fn an_address_is_taken_at_the_moment_the_engine_says_the_other_session_was_made() {
        let now = moment("2026-03-01T10:05:00Z");
        let entries = [
            ended("t1", "2026-03-01T10:00:30Z"),
            ended("studio/t2", "2026-03-01T10:00:30Z"),
            ended("t3", "2026-03-01T10:00:30Z"),
            // Said already: it is not said again.
            taken("t4", "2026-03-01T10:00:30Z", "2026-03-01T10:00:35Z"),
            ended("t5", "2026-03-01T10:00:30Z"),
        ];
        let list = [
            // Its own record is no other session.
            listed("t1", "finished", 10, None),
            // Made after the end, and finished meanwhile.
            listed("t2", "finished", 40, None),
            // Runs, and the engine says a time that is not after the end
            // (a clock went back): the moment it was found.
            listed("t3", "live", 20, None),
            listed("t4", "live", 50, None),
            // Naming an address is not standing under it.
            listed("t6", "live", 50, Some("t5")),
        ];
        assert_eq!(
            addresses_taken("studio", &entries, &list, now),
            [("studio/t2".to_string(), moment("2026-03-01T10:00:40Z")), ("t3".to_string(), now)]
        );
        assert!(addresses_taken("studio", &entries, &[], now).is_empty());
    }
}
