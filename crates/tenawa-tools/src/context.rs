//! What a tool runs in: the service-wide [`ToolContext`] and the per-call
//! [`Call`] a tool gets.

use crate::caller::Caller;
use crate::clock::Clock;
use crate::computers::{Computers, HiddenSessions, ThisComputer, ThisComputerOnly, store_failure};
use crate::redact::Redactor;
use crate::sessions::{Finished, SessionsView};
use crate::since::SinceTracker;
use crate::withheld::{Receipt, Withheld};
use serde_json::Value;
use std::sync::{Arc, Mutex, PoisonError};
use tenawa_agents::{AgentSet, LiveAgentSet};
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_engine::Engine;
use tenawa_session::{Audience, SessionRow, local_address};
use tenawa_store::chrono::{DateTime, Utc};
use tenawa_store::{Secret, Settings, Store};

/// Everything tools share for the lifetime of the service: this computer
/// (engine, store, agent definitions, host name), the other computers and
/// the clock. Cheap to clone.
#[derive(Clone)]
pub struct ToolContext {
    this: Arc<ThisComputer>,
    computers: Arc<dyn Computers>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for ToolContext {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ToolContext").field("host", &self.this.host()).finish_non_exhaustive()
    }
}

impl ToolContext {
    /// The context of a tenawa that knows this computer only.
    ///
    /// `agents` is a fixed [`AgentSet`] or one that follows its folder
    /// ([`AgentSet::follow`]); `host` is this computer's host name; `clock`
    /// is where every "now" comes from.
    pub fn new(
        engine: Arc<dyn Engine>,
        store: Store,
        agents: impl Into<LiveAgentSet>,
        host: impl Into<String>,
        clock: Arc<dyn Clock>,
    ) -> ToolContext {
        let this = Arc::new(ThisComputer::new(engine, store, agents, host, clock.clone()));
        ToolContext { computers: Arc::new(ThisComputerOnly(this.clone())), this, clock }
    }

    /// The same context reaching other computers through `computers`
    /// (which answers for this computer too, usually by asking
    /// [`ToolContext::this_computer`]).
    #[must_use]
    pub fn with_computers(mut self, computers: Arc<dyn Computers>) -> ToolContext {
        self.computers = computers;
        self
    }

    /// This computer.
    pub fn this_computer(&self) -> &Arc<ThisComputer> {
        &self.this
    }

    /// Every computer a tool can reach.
    pub fn computers(&self) -> &dyn Computers {
        self.computers.as_ref()
    }

    /// The alerts outside connections could not be shown yet.
    pub fn withheld(&self) -> &Withheld {
        self.this.withheld()
    }

    /// This computer's engine.
    pub fn engine(&self) -> &dyn Engine {
        self.this.engine()
    }

    /// This computer's store.
    pub fn store(&self) -> &Store {
        self.this.store()
    }

    /// The agent definitions as they are now.
    pub fn agents(&self) -> Arc<AgentSet> {
        self.this.agents()
    }

    /// This computer's host name.
    pub fn host(&self) -> &str {
        self.this.host()
    }

    /// When the service saw each session of this computer enter its state.
    /// Anything that follows the engine's changes may feed it.
    pub fn since(&self) -> &SinceTracker {
        self.this.since()
    }

    pub fn clock(&self) -> &dyn Clock {
        self.clock.as_ref()
    }

    /// The time on the injected clock.
    pub fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    /// The settings as the file holds them now. A file with a mistake is
    /// `internal`.
    pub fn settings(&self) -> ToolResult<Settings> {
        self.store().settings().map_err(|error| store_failure(&error))
    }
}

/// What an outside caller is told about an `internal` failure of any
/// computer: the detail may name files and folders there.
pub(crate) const OWN_SIDE_FAILURE: &str =
    "tenawa failed on its own side on that computer; its owner can see why from the command line there.";

/// What a call is aimed at, as written to the history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Target {
    pub host: Option<String>,
    pub session: Option<String>,
}

/// Where a `host` input points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// This computer: the tool does the work itself.
    Here,
    /// Another computer: hand the call over with [`Call::forward`].
    Elsewhere(String),
}

/// A session found by `id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundSession {
    pub row: SessionRow,
    /// Whether it lives on this computer (then `row.id` is an address of
    /// this computer's engine). Otherwise hand the call over to `row.host`.
    pub here: bool,
}

/// One tool call as the tool sees it: the context, the caller, the settings
/// in force and what the call is aimed at.
pub struct Call {
    context: ToolContext,
    caller: Caller,
    tool: String,
    settings: Settings,
    redactor: Option<Arc<Redactor>>,
    target: Mutex<Target>,
    receipt: Mutex<Receipt>,
}

impl std::fmt::Debug for Call {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Call")
            .field("tool", &self.tool)
            .field("caller", &self.caller)
            .finish_non_exhaustive()
    }
}

impl Call {
    /// A call of `tool` by `caller` under `settings`. The dispatcher makes
    /// one per call; tests of a single tool may make their own.
    pub fn new(context: ToolContext, caller: Caller, tool: &str, settings: Settings) -> Call {
        Call {
            context,
            caller,
            tool: tool.to_string(),
            settings,
            redactor: None,
            target: Mutex::new(Target::default()),
            receipt: Mutex::new(Receipt::empty()),
        }
    }

    /// The same call with the redaction its result will go through (the
    /// dispatcher sets it for an outside caller).
    #[must_use]
    pub fn with_redactor(mut self, redactor: Option<Arc<Redactor>>) -> Call {
        self.redactor = redactor;
        self
    }

    /// The redaction this call's result goes through on its way out: `None`
    /// for an inside caller. A tool that cuts a text (the last lines of a
    /// screen) redacts it with this before cutting, so that a secret which
    /// starts above the cut is still seen whole.
    pub fn redactor(&self) -> Option<&Redactor> {
        self.redactor.as_deref()
    }

    pub fn context(&self) -> &ToolContext {
        &self.context
    }

    pub fn caller(&self) -> &Caller {
        &self.caller
    }

    /// The name of the tool being run.
    pub fn tool(&self) -> &str {
        &self.tool
    }

    /// Whose eyes results are for: hidden sessions do not exist for an
    /// outside caller.
    pub fn audience(&self) -> Audience {
        self.caller.audience()
    }

    /// The settings in force for this call.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// This computer's engine.
    pub fn engine(&self) -> &dyn Engine {
        self.context.engine()
    }

    /// This computer's store.
    pub fn store(&self) -> &Store {
        self.context.store()
    }

    /// The agent definitions as they are now.
    pub fn agents(&self) -> Arc<AgentSet> {
        self.context.agents()
    }

    /// This computer's host name.
    pub fn host(&self) -> &str {
        self.context.host()
    }

    /// The time on the injected clock.
    pub fn now(&self) -> DateTime<Utc> {
        self.context.now()
    }

    /// What this call is aimed at so far.
    pub fn target(&self) -> Target {
        self.target.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Say what this call is aimed at; the dispatcher writes it to the
    /// history. [`Call::session`], [`Call::sessions`] and [`Call::place`] do
    /// this themselves; a tool that creates a session names it here. Only
    /// ever pass the name of a computer and the id of a session: nothing a
    /// caller typed that was not found, and never text or secrets.
    pub fn aim_at(&self, host: Option<&str>, session: Option<&str>) {
        let mut target = self.target.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(host) = host {
            target.host = Some(host.to_string());
        }
        if let Some(session) = session {
            target.session = Some(session.to_string());
        }
    }

    /// Hand the dispatcher the alerts this call took out of what is
    /// remembered for its caller (`whats_new` is the one that does): it
    /// returns them with the call's answer ([`crate::Dispatcher::call_with_receipt`]),
    /// and they are forgotten only when it is told that the answer was
    /// given. A receipt handed out earlier by the same call is dropped, and
    /// so puts its alerts back.
    pub fn hand_out(&self, receipt: Receipt) {
        *self.receipt.lock().unwrap_or_else(PoisonError::into_inner) = receipt;
    }

    /// The receipt this call handed out, if any (else an empty one); none
    /// is left in the call.
    pub(crate) fn take_receipt(&self) -> Receipt {
        std::mem::replace(&mut *self.receipt.lock().unwrap_or_else(PoisonError::into_inner), Receipt::empty())
    }

    /// Where a `host` input points. Without one: this computer, the one that
    /// received the request. A name no computer has is `host_unknown`.
    pub fn place(&self, host: Option<&str>) -> ToolResult<Place> {
        let Some(host) = host else { return Ok(Place::Here) };
        let host = self.computer_named(host)?;
        self.aim_at(Some(&host), None);
        Ok(if host == self.host() { Place::Here } else { Place::Elsewhere(host) })
    }

    /// The computer a `host` input names, written the way that computer is
    /// known. Letter case makes no other name (`MB` is `mb`), exactly as
    /// in the host part of an id; a name no computer has in any letter
    /// case is `host_unknown`.
    fn computer_named(&self, host: &str) -> ToolResult<String> {
        let known = self.context.computers().hosts();
        let wanted = host.to_lowercase();
        let named = known.into_iter().find(|known| known.to_lowercase() == wanted);
        named.ok_or_else(|| self.context.computers().unknown_host(host))
    }

    /// The sessions this caller may see: of `host`, or of every computer.
    ///
    /// A name no computer has is `host_unknown`. When `host` is given and
    /// that computer cannot answer, its error is returned. When every
    /// computer was asked, the ones that cannot answer are listed as not
    /// connected in [`SessionsView::hosts_json`] and the rest still come;
    /// only when none answers is the first one's error returned.
    pub async fn sessions(&self, host: Option<&str>) -> ToolResult<SessionsView> {
        let host = host.map(|host| self.computer_named(host)).transpose()?;
        if let Some(host) = &host {
            self.aim_at(Some(host), None);
        }
        self.view(host.as_deref()).await
    }

    /// The sessions of `host` (a known one), or of every computer, without
    /// saying that the call is aimed there.
    async fn view(&self, host: Option<&str>) -> ToolResult<SessionsView> {
        let computers = self.context.computers();
        let mut answers = computers.sessions(self.audience(), host).await;
        if !self.caller.is_inside() {
            // What went wrong inside tenawa on some computer may name its
            // files: an outside caller gets one general sentence.
            for answer in &mut answers {
                if let Err(error) = &mut answer.sessions
                    && error.code == ErrorCode::Internal
                {
                    *error = ToolError::new(ErrorCode::Internal, OWN_SIDE_FAILURE);
                }
            }
        }
        let view = SessionsView::new(answers, computers.hosts());
        if !view.computers().iter().any(|computer| computer.connected()) {
            return Err(view.first_failure().cloned().unwrap_or_else(|| {
                ToolError::new(ErrorCode::Internal, "No computer was there to be asked for its sessions.")
            }));
        }
        Ok(view)
    }

    /// Resolve an `id` input (an address, `<host>/<address>` or a name) into
    /// the row of a running session this caller may see: `not_found`,
    /// `ambiguous` (with `candidates`), `host_unknown`, or the error of a
    /// computer that could not answer. To an outside caller a hidden session
    /// is `not_found`.
    ///
    /// `finished` says what a session that is known but has finished is
    /// answered with, and every tool must choose: [`Finished::NotFound`] for
    /// a tool that only reads (`look`), [`Finished::NotRunning`] for a tool
    /// whose row in the tool table lists `not_running` (`say`, `press`,
    /// `stop_turn`, `mute`, `keep_alive`, `end_session`).
    pub async fn session(&self, id: &str, finished: Finished) -> ToolResult<FoundSession> {
        // An id that names this computer is looked for here first, without
        // asking any other computer: a call another computer handed over
        // comes with such an id and must not go round again.
        if self.names_this_computer(id)
            && let Ok(view) = self.view(Some(self.host())).await
            && let Ok(row) = view.find(id, finished)
        {
            self.aim_at(Some(&row.host), Some(&row.id));
            return Ok(FoundSession { here: true, row });
        }
        let view = self.sessions(None).await?;
        match view.find(id, finished) {
            Ok(row) => {
                // The history names the computer and, next to it, the
                // session's address there.
                self.aim_at(Some(&row.host), Some(local_address(&row.host, &row.id)));
                Ok(FoundSession { here: row.host == self.host(), row })
            }
            Err(error) => {
                if let (ErrorCode::NotRunning, Some(finished)) = (error.code, view.exited(id)) {
                    self.aim_at(Some(&finished.host), Some(local_address(&finished.host, &finished.id)));
                }
                // A computer nobody here knows may be one the main computer knows.
                if let (ErrorCode::HostUnknown, Some((host, _))) = (error.code, id.split_once('/')) {
                    let said = self.context.computers().unknown_host(host);
                    if said.code != ErrorCode::HostUnknown {
                        return Err(said);
                    }
                }
                Err(error)
            }
        }
    }

    /// Whether `id` is written as `<this computer>/…` (in whichever letter
    /// case the name was typed).
    fn names_this_computer(&self, id: &str) -> bool {
        id.split_once('/').is_some_and(|(host, _)| host.to_lowercase() == self.host().to_lowercase())
    }

    /// Hand this call, with `input`, over to another computer and return
    /// what it answered. That computer names its own sessions by their bare
    /// address; here they are another computer's, so the session the answer
    /// is about comes back as `<host>/<address>`.
    pub async fn forward(&self, host: &str, input: Value) -> ToolResult {
        let mut answer = self.context.computers().run(host, &self.caller, &self.tool, input).await?;
        as_seen_from_here(&mut answer, host);
        Ok(answer)
    }

    /// Run another tool on another computer (for a tool that needs a part of
    /// its answer from there).
    pub async fn run_elsewhere(&self, host: &str, tool: &str, input: Value) -> ToolResult {
        self.context.computers().run(host, &self.caller, tool, input).await
    }

    /// Whether this computer is joined to a main computer.
    pub fn is_joined(&self) -> bool {
        self.context.computers().is_joined()
    }

    /// For a tool whose work only the main computer does (the alerts and
    /// where they go): on a computer that is joined to a main one, the main
    /// computer's answer to this call with `input`; `None` on the main
    /// computer itself, where the tool goes on and does the work.
    pub async fn on_main(&self, input: Value) -> Option<ToolResult> {
        let asking = self.context.computers().on_main(&self.caller, &self.tool, input)?;
        Some(asking.await)
    }

    /// The secret the screen tokens of this computer's sessions are keyed
    /// with. A key file that cannot be used is `internal`: without the key
    /// no token is made and none is compared.
    pub fn screen_key(&self) -> ToolResult<Secret> {
        self.context.this_computer().screen_key().map_err(|error| store_failure(&error))
    }

    /// The sessions that do not exist for this caller: for an outside caller
    /// the hidden sessions of every computer, for an inside caller none.
    /// Drop from a result whatever names one of them (a history line, an
    /// alert, a raw engine record): `hidden.hides(host, session)`.
    pub async fn hidden(&self) -> ToolResult<HiddenSessions> {
        match self.audience() {
            Audience::Inside => Ok(HiddenSessions::new()),
            Audience::Outside => {
                let mut hidden = self.context.computers().hidden().await?;
                // What carries the name of a computer that is not there
                // (any more) is nobody's to judge: never shown.
                let removed = self.store().removed_computers().map_err(|error| store_failure(&error))?;
                hidden.of_no_other_computer(removed);
                Ok(hidden)
            }
        }
    }
}

/// Whether `text` has the shape of an engine address (`t7`).
pub(crate) fn is_address(text: &str) -> bool {
    text.strip_prefix('t').is_some_and(|digits| {
        (1..=20).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// The answer of the computer `host` as this computer shows it: the session
/// it is about (`id`, `parent`, and `session.id` of a tool that made one)
/// is named `<host>/<address>`. Only a bare engine address is touched.
pub(crate) fn as_seen_from_here(answer: &mut Value, host: &str) {
    fn qualify(fields: &mut serde_json::Map<String, Value>, host: &str) {
        for key in ["id", "parent"] {
            if let Some(Value::String(id)) = fields.get_mut(key)
                && is_address(id)
            {
                *id = format!("{host}/{id}");
            }
        }
    }
    let Value::Object(fields) = answer else { return };
    qualify(fields, host);
    if let Some(Value::Object(made)) = fields.get_mut("session") {
        qualify(made, host);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn another_computers_answer_names_its_session_with_the_host() {
        let mut look = json!({"id": "t5", "host": "mb", "parent": "t2", "screen": "t9"});
        as_seen_from_here(&mut look, "mb");
        assert_eq!(look, json!({"id": "mb/t5", "host": "mb", "parent": "mb/t2", "screen": "t9"}));
        let mut made = json!({"session": {"id": "t7", "parent": null}, "folder": "/w"});
        as_seen_from_here(&mut made, "mb");
        assert_eq!(made, json!({"session": {"id": "mb/t7", "parent": null}, "folder": "/w"}));
        // Anything that is no bare address stays as it is.
        for untouched in [json!({"id": "mb/t5"}), json!({"id": "review"}), json!({"id": 5}), json!([1])] {
            let mut answer = untouched.clone();
            as_seen_from_here(&mut answer, "mb");
            assert_eq!(answer, untouched);
        }
    }
}
