//! The single path every tool call takes.
//!
//! find the tool → check the level → check the input → (the Windows table) →
//! runaway guard → run → write the call to the history.
//!
//! "Find the tool" is two steps around the level check: the name must be in
//! the tool table (else `invalid_input`), then the level is checked, and
//! only then is a tool without an implementation `internal`.
//!
//! Whoever calls and through whichever entrance, a call goes through
//! [`Dispatcher::call`] or [`Dispatcher::call_with_receipt`] (the same path;
//! see the end of this text for what the second adds). What it guarantees:
//!
//! - **Errors are one of the 27 codes.** A name that is no tool and an input
//!   the tool does not accept are `invalid_input`; a tool of the table
//!   without an implementation is `internal`; a panic inside a tool is
//!   `internal` and never reaches the caller as a panic.
//! - **The level** is checked for connections only, against the tool table
//!   (per action for `alert_targets`): `forbidden_level`. It is checked
//!   before the input, so a connection that may not use a tool is told
//!   nothing about that tool's input.
//! - **The runaway guard** counts per caller the changing calls of the last
//!   minute and the launches of the last hour (`slow_down` with
//!   `retry_after_s`; a limit of 0 is off). A call that is refused or fails
//!   is not counted; one that ends in `timeout` is, because it may have run.
//! - **The Windows table** ([`Dispatcher::local`], off unless the
//!   dispatcher was assembled with it): a call that is not in the table of
//!   `tenawa_core::tools` is refused with `unsupported` after the input was
//!   checked and before the runaway guard takes a place, so it reaches
//!   neither the engine nor the guard. The refusal is
//!   written to the history like any other, with no session and no
//!   computer: it was refused before anything was looked up.
//! - **A time limit** per call ([`crate::Tool::time_limit`]): `timeout`. The
//!   tool is abandoned where it stands; what it already asked of the engine
//!   may still happen.
//! - **Outside callers** get every result redacted, error objects included,
//!   and for an `internal` failure inside a tool one general sentence instead
//!   of the detail (which may name files of this computer).
//!   When the redaction cannot be prepared (a pattern of the settings is not
//!   valid) nothing runs and nothing goes out.
//! - **Every call is written to the history**, however it ends: when, who,
//!   which tool, the session and computer it was aimed at, the error code if
//!   any, and how long it took. Nothing else: no input, no result.
//! - **A call runs to its end** even when the caller stops waiting for it
//!   (it runs as its own task), and is recorded all the same.
//!
//! # The two ways of calling
//!
//! A tool may take something out of a memory of this computer to put it
//! into its answer (`whats_new`: the alerts of a connection that were held
//! back, [`crate::Withheld`]). That is forgotten only when the answer was
//! given, and the dispatcher cannot know that: the entrance can.
//!
//! - [`Dispatcher::call`] is for callers that give the answer to whoever
//!   asked as soon as they have it, and for inside callers (who are never
//!   held anything back): the result, and what the tool took out is
//!   forgotten at once.
//! - [`Dispatcher::call_with_receipt`] returns the result together with a
//!   [`Receipt`] that owns what the tool took out. Whoever uses it says
//!   [`Receipt::given`] at the one place where it hands the result to the
//!   caller. A receipt that is dropped without that (the answer was not
//!   given, the awaiting stopped) puts what it holds back. The receipt
//!   travels only with a result that is the tool's own success: with an
//!   error, a timeout or a panic of the tool it is dropped inside the
//!   dispatcher, and so puts back what was taken out for an answer that was
//!   not given.

use crate::caller::Caller;
use crate::context::{Call, Target, ToolContext};
use crate::guard::RunawayGuard;
use crate::input::invalid;
use crate::redact::Redactor;
use crate::tool::{BoxFuture, ToolInfo, ToolSet};
use crate::withheld::Receipt;
use serde_json::Value;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use tenawa_core::{ErrorCode, Level, ToolError, ToolResult};
use tenawa_store::{HistoryEntry, StoreError, kind_word};

/// What the history says for a call whose tool name is not in the tool
/// table. The name itself is not kept: it is whatever the caller typed.
pub const UNKNOWN_TOOL: &str = "(unknown)";

/// The compiled redaction of the extra patterns it was built from.
type CachedRedactor = Option<(Vec<String>, Arc<Redactor>)>;

struct Inner {
    context: ToolContext,
    tools: ToolSet,
    guard: RunawayGuard,
    redactor: Mutex<CachedRedactor>,
    unrecorded: AtomicU64,
    /// Only the calls of the Windows table are let through, and only its tools are listed.
    local: bool,
}

/// What a call left behind besides its result.
struct Trace {
    target: Target,
    redactor: Option<Arc<Redactor>>,
    /// What the tool took out of a memory for its answer; set only for a
    /// success.
    receipt: Receipt,
}

impl Trace {
    fn new() -> Trace {
        Trace { target: Target::default(), redactor: None, receipt: Receipt::empty() }
    }
}

/// The single path every tool call takes. Cheap to clone; clones share the
/// runaway guard. See the module documentation.
#[derive(Clone)]
pub struct Dispatcher {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Dispatcher {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Dispatcher").field("tools", &self.inner.tools).finish_non_exhaustive()
    }
}

impl Dispatcher {
    /// A dispatcher for `tools` (see [`crate::builtin_tools`]) in `context`.
    pub fn new(context: ToolContext, tools: ToolSet) -> Dispatcher {
        Dispatcher::assembled(context, tools, false)
    }

    /// A dispatcher that lets only the calls of the Windows table through
    /// (`tenawa_core::tools::WINDOWS_TOOLS`) and lists only its tools
    /// ([`Dispatcher::tool_list`]); every other call is refused with
    /// `unsupported`. The service of Windows (`tenawa serve`)
    /// assembles its dispatcher this way (`assemble_local` in
    /// `crates/tenawa/src/assemble.rs`); the service of the other systems
    /// and the tests of the hiding rules use [`Dispatcher::new`].
    pub fn new_local(context: ToolContext, tools: ToolSet) -> Dispatcher {
        Dispatcher::assembled(context, tools, true)
    }

    fn assembled(context: ToolContext, tools: ToolSet, local: bool) -> Dispatcher {
        Dispatcher {
            inner: Arc::new(Inner {
                context,
                tools,
                guard: RunawayGuard::new(),
                redactor: Mutex::new(None),
                unrecorded: AtomicU64::new(0),
                local,
            }),
        }
    }

    /// Whether only the calls of the Windows table are let through (see
    /// [`Dispatcher::new_local`]).
    pub fn local(&self) -> bool {
        self.inner.local
    }

    pub fn context(&self) -> &ToolContext {
        &self.inner.context
    }

    /// Run one tool call for `caller`: the tool's JSON result, or the error
    /// (`ToolError::to_json` is the error object). Needs a tokio runtime.
    /// What the tool took out of a memory for its answer is forgotten when
    /// the result is returned; for an entrance that may still fail to give
    /// the answer, see [`Dispatcher::call_with_receipt`].
    pub async fn call(&self, caller: &Caller, tool: &str, input: Value) -> ToolResult {
        let (result, receipt) = self.call_with_receipt(caller, tool, input).await;
        receipt.given();
        result
    }

    /// The same call as [`Dispatcher::call`], with the [`Receipt`] of what
    /// the tool took out of a memory of this computer for its answer (an
    /// empty one when it took nothing, and for any result but the tool's own
    /// success). The receipt forgets it only when told
    /// [`Receipt::given`]; dropped without that it puts it back. Only an
    /// entrance that can fail to give the answer uses this.
    pub async fn call_with_receipt(
        &self,
        caller: &Caller,
        tool: &str,
        input: Value,
    ) -> (ToolResult, Receipt) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return (
                Err(ToolError::new(ErrorCode::Internal, "tenawa's tools were called outside their runtime.")),
                Receipt::empty(),
            );
        };
        // Its own task: the call runs to its end, and is recorded, even when
        // the caller stops waiting for the answer.
        let whole = self.clone().run_to_the_end(caller.clone(), tool.to_string(), input);
        match runtime.spawn(whole).await {
            Ok(answer) => answer,
            Err(_) => (
                Err(ToolError::new(
                    ErrorCode::Internal,
                    "The call was cut short inside tenawa; it may or may not have run.",
                )),
                Receipt::empty(),
            ),
        }
    }

    /// The tools `caller` may use, in the order of the tool table: for a
    /// connection the ones its level allows, for an inside caller all. Only
    /// tools with an implementation are listed, and a dispatcher of the Windows
    /// table lists only the tools that table holds whole
    /// (`ToolSpec::listed_on_windows`), so that no list offers what the gate
    /// would refuse.
    pub fn tool_list(&self, caller: &Caller) -> Vec<ToolInfo> {
        tenawa_core::TOOLS
            .iter()
            .filter(|spec| caller.may(spec.level))
            .filter(|spec| !self.inner.local || spec.listed_on_windows())
            .filter_map(|spec| {
                let tool = self.inner.tools.get(spec.name)?;
                // The hints are for what this caller may do with the tool.
                Some(ToolInfo::of(spec, tool.as_ref(), caller.level().unwrap_or(Level::Full)))
            })
            .collect()
    }

    /// How many calls could not be written to the history (the store
    /// refused). Such a call still answers.
    pub fn unrecorded_calls(&self) -> u64 {
        self.inner.unrecorded.load(Ordering::Relaxed)
    }

    /// The whole path of one call, history line included, and the receipt of
    /// what the tool took out of a memory.
    async fn run_to_the_end(self, caller: Caller, name: String, input: Value) -> (ToolResult, Receipt) {
        let context = &self.inner.context;
        let started = context.now();
        let label = tenawa_core::tools::tool(&name).map_or(UNKNOWN_TOOL, |spec| spec.name);

        let mut trace = Trace::new();
        // A panic anywhere on the way is caught here; one inside the tool's
        // own run is caught closer by, so that what the call was aimed at is kept.
        let attempt = NoPanic(Box::pin(self.attempt(&caller, &name, input, &mut trace)));
        let result = match attempt.await {
            Some(result) => result,
            None => Err(broke(label)),
        };
        let result = if caller.is_inside() { result } else { leave(result, trace.redactor) };

        let took = context.now().signed_duration_since(started).num_milliseconds();
        let line = HistoryEntry {
            at: started,
            caller: caller.name().to_string(),
            caller_kind: caller.kind(),
            tool: label.to_string(),
            host: trace.target.host,
            session: trace.target.session,
            ok: result.is_ok(),
            error: result.as_ref().err().map(|error| error.code),
            ms: u64::try_from(took).unwrap_or(0),
            // The engine's own word for a refusal, when its shape is a word's;
            // never the message, and never anything a caller is sent.
            kind: result.as_ref().err().and_then(|error| error.engine_kind()).and_then(kind_word),
        };
        if context.store().append_history(&line).is_err() {
            self.inner.unrecorded.fetch_add(1, Ordering::Relaxed);
        }
        (result, trace.receipt)
    }

    /// Everything before the history line. `trace` is filled as far as the
    /// call got.
    async fn attempt(&self, caller: &Caller, name: &str, input: Value, trace: &mut Trace) -> ToolResult {
        let inner = &self.inner;
        let settings = inner.context.store().settings().map_err(|error| settings_failure(caller, &error))?;
        if !caller.is_inside() {
            trace.redactor = Some(self.redactor(&settings.redaction.extra_patterns)?);
        }

        // Find the tool.
        let spec = tenawa_core::tools::tool(name)
            .ok_or_else(|| invalid(format!("There is no tool named `{}`.", shortened(name))))?;
        // Check the level, before anything is said about the input: a caller
        // that may not use the tool learns nothing more than that. Only the
        // raw `action` is looked at (the level of `alert_targets` depends on
        // it); a missing, non-text or unknown one needs the strictest level.
        let needed = spec.level_for(input.get("action").and_then(Value::as_str));
        if !caller.may(needed) {
            let has = caller.level().map_or("no", |level| level.as_str());
            return Err(ToolError::new(
                ErrorCode::ForbiddenLevel,
                format!(
                    "This connection has the `{has}` level; this use of `{}` needs `{}`.",
                    spec.name,
                    needed.as_str()
                ),
            ));
        }

        // Only now is the caller told whether the tool is there at all.
        let tool = inner.tools.get(spec.name).ok_or_else(|| {
            ToolError::new(
                ErrorCode::Internal,
                format!("`{}` is not available: no implementation is registered for it.", spec.name),
            )
        })?;

        // Check the input.
        let input = tool.input().check(input)?;
        let action = input.text("action");

        // A call that is not in the Windows table stops here. After the input check (so `action` is known and a malformed
        // call is told what is wrong with it), before the runaway guard (so
        // a refused call holds no place and counts for nothing) and before
        // anything is asked of the engine or looked up for the session.
        if inner.local && !spec.allowed_on_windows(action) {
            return Err(ToolError::unsupported_on_windows(&format!("`{}`", spec.name)));
        }
        if inner.local
            && let Some(why) = spec.refused_input_on_windows(action, input.text("kind"))
        {
            return Err(ToolError::new(ErrorCode::Unsupported, why));
        }

        // Runaway guard: the call takes its place now and gives it back if it
        // is refused. A call that timed out may have run: it keeps its place.
        let now = inner.context.now();
        let ticket = inner
            .guard
            .admit(&caller.guard_key(), spec.effect_for(action), &settings.limits, now)
            .map_err(|slow_down| {
            ToolError::new(
                ErrorCode::SlowDown,
                format!("Too many changing calls; try again in {} s.", slow_down.retry_after_s),
            )
            .with("retry_after_s", slow_down.retry_after_s)
        })?;

        // Run.
        let limit = tool.time_limit();
        let call = Call::new(inner.context.clone(), caller.clone(), spec.name, settings)
            .with_redactor(trace.redactor.clone());
        let running = NoPanic(Box::pin(async { tool.run(&call, input).await }));
        let result = match tokio::time::timeout(limit, running).await {
            Ok(Some(result)) => result.map_err(|error| own_failure(caller, error)),
            Ok(None) => Err(broke(spec.name)),
            Err(_) => Err(ToolError::new(
                ErrorCode::Timeout,
                format!(
                    "`{}` did not finish within {} s; it may still have run, so look before repeating it.",
                    spec.name,
                    limit.as_secs_f64()
                ),
            )),
        };
        trace.target = call.target();
        // What the tool took out of a memory goes with its own success only;
        // for anything else `call` drops it here, and it is put back.
        if result.is_ok() {
            trace.receipt = call.take_receipt();
        }
        if let (Err(error), Some(ticket)) = (&result, ticket)
            && error.code != ErrorCode::Timeout
        {
            inner.guard.release(ticket);
        }
        result
    }

    /// The redaction for these extra patterns, compiled once per change of
    /// the setting.
    fn redactor(&self, extra: &[String]) -> ToolResult<Arc<Redactor>> {
        let mut cached = self.inner.redactor.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((patterns, redactor)) = cached.as_ref()
            && patterns == extra
        {
            return Ok(redactor.clone());
        }
        let redactor = Redactor::new(extra).map(Arc::new).map_err(|error| {
            ToolError::new(ErrorCode::Internal, format!("Nothing is sent out until this is fixed: {error}."))
        })?;
        *cached = Some((extra.to_vec(), redactor.clone()));
        Ok(redactor)
    }
}

/// A result on its way to an outside caller: redacted, or not sent at all.
fn leave(result: ToolResult, redactor: Option<Arc<Redactor>>) -> ToolResult {
    // Without the redaction of the settings (the call failed before it was
    // ready) only tenawa's own words about that failure are left to send.
    let redactor = match redactor {
        Some(redactor) => redactor,
        None => Redactor::builtin().map(Arc::new).map_err(|_| {
            ToolError::new(
                ErrorCode::Internal,
                "Nothing can be sent out: the redaction could not be prepared.",
            )
        })?,
    };
    match result {
        Ok(mut value) => {
            redactor.redact_json(&mut value);
            Ok(value)
        }
        Err(error) => Err(redactor.redact_error(&error)),
    }
}

/// `internal` for settings that cannot be read. The store's own words may
/// quote the file, so they go to inside callers only.
fn settings_failure(caller: &Caller, error: &StoreError) -> ToolError {
    let message = if caller.is_inside() {
        format!("The settings cannot be used: {error}.")
    } else {
        "The settings file on this computer cannot be used; its owner has to fix it first.".to_string()
    };
    ToolError::new(ErrorCode::Internal, message)
}

/// What a failure of tenawa's own side becomes on its way to the caller. An
/// inside caller gets it as it is. An outside caller gets one general
/// sentence: the detail of an `internal` error may name files and folders
/// of this computer.
fn own_failure(caller: &Caller, error: ToolError) -> ToolError {
    if caller.is_inside() || error.code != ErrorCode::Internal {
        return error;
    }
    ToolError::new(
        ErrorCode::Internal,
        "tenawa failed on its own side on this computer; its owner can see why from the command line there.",
    )
}

/// `internal` for a tool that panicked. The panic's own words are not passed
/// on: they may hold anything the tool had in its hands.
fn broke(tool: &str) -> ToolError {
    ToolError::new(
        ErrorCode::Internal,
        format!("`{tool}` broke inside tenawa (a bug); what it did before that is not known."),
    )
}

/// At most 64 characters of what a caller typed, for an error message.
fn shortened(text: &str) -> String {
    text.chars().take(64).collect()
}

/// A tool's run that ends with `None` instead of unwinding when the tool
/// panics.
struct NoPanic<'a>(BoxFuture<'a, ToolResult>);

impl Future for NoPanic<'_> {
    type Output = Option<ToolResult>;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let run = self.0.as_mut();
        match catch_unwind(AssertUnwindSafe(|| run.poll(context))) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(result)) => Poll::Ready(Some(result)),
            Err(_) => Poll::Ready(None),
        }
    }
}
