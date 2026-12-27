//! Shared test helpers: a dispatcher over the in-memory engine with a store
//! in a scratch folder and a clock that only moves when told to.
#![allow(dead_code)]

use serde_json::{Value, json};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tenawa_agents::AgentSet;
use tenawa_core::names::Dirs;
use tenawa_core::{Level, ToolError, ToolResult};
use tenawa_engine::Engine;
use tenawa_engine::fake::FakeEngine;
use tenawa_store::chrono::{DateTime, Utc};
use tenawa_store::{HistoryEntry, HistoryQuery, Store};
use tenawa_tools::{
    BoxFuture, Call, Caller, Dispatcher, Input, InputSpec, ManualClock, SharedTool, Tool, ToolContext,
    ToolSet, builtin_tools,
};

/// When every test clock starts.
pub const START: &str = "2026-03-01T10:00:00Z";
/// This computer's host name in tests.
pub const HOST: &str = "studio";
/// How long [`eventually`] waits.
pub const PATIENCE: Duration = Duration::from_secs(20);

/// Poll `check` until it gives something, for at most [`PATIENCE`].
pub async fn eventually<T, F, Fut>(what: &str, mut check: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    let started = Instant::now();
    loop {
        if let Some(value) = check().await {
            return value;
        }
        assert!(started.elapsed() < PATIENCE, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// The secret the screen tokens of a test store are keyed with: the benches
/// put it into the store's data folder before anything asks for a token
/// ([`open_store`]), so that a test can say what a screen's token is.
pub const SCREEN_KEY: &str = "tnw_3141592653589793238462643383279502884197169399375105820974944592";

/// Open the store in `dirs` as a computer whose screen key is [`SCREEN_KEY`].
pub fn open_store(dirs: &Dirs) -> Store {
    let store = Store::open(dirs).unwrap();
    std::fs::write(store.data_dir().join(tenawa_store::SCREEN_KEY_FILE), SCREEN_KEY).unwrap();
    store
}

/// The token of `screen` on a computer whose screen key is [`SCREEN_KEY`].
pub fn screen_token(screen: &str) -> String {
    tenawa_session::screen_token(SCREEN_KEY.as_bytes(), screen)
}

static SCRATCH: AtomicU64 = AtomicU64::new(0);

pub fn at(time: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(time).unwrap().with_timezone(&Utc)
}

/// A scratch folder for one test, deleted when dropped.
pub struct Scratch {
    pub root: PathBuf,
}

impl Scratch {
    pub fn new() -> Scratch {
        let unique = SCRATCH.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("tenawa-tools-test-{}-{unique}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Scratch { root }
    }

    pub fn dirs(&self) -> Dirs {
        Dirs { config: self.root.join("config"), data: self.root.join("data") }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A dispatcher over the in-memory engine.
pub struct Bench {
    pub engine: FakeEngine,
    pub store: Store,
    pub clock: Arc<ManualClock>,
    pub context: ToolContext,
    pub dispatcher: Dispatcher,
    pub scratch: Scratch,
}

impl Bench {
    /// With the built-in tools.
    pub fn new() -> Bench {
        Bench::with_set(builtin_tools([]).unwrap())
    }

    /// With the built-in tools plus these.
    pub fn with_extra(tools: impl IntoIterator<Item = SharedTool>) -> Bench {
        Bench::with_set(builtin_tools(tools).unwrap())
    }

    /// With exactly these tools.
    pub fn with_tools(tools: impl IntoIterator<Item = SharedTool>) -> Bench {
        Bench::with_set(ToolSet::new(tools).unwrap())
    }

    pub fn with_set(tools: ToolSet) -> Bench {
        let scratch = Scratch::new();
        let store = open_store(&scratch.dirs());
        let engine = FakeEngine::new();
        let clock = Arc::new(ManualClock::new(at(START)));
        let shared: Arc<dyn Engine> = Arc::new(engine.clone());
        let context = ToolContext::new(shared, store.clone(), AgentSet::builtin(), HOST, clock.clone());
        let dispatcher = Dispatcher::new(context.clone(), tools);
        Bench { engine, store, clock, context, dispatcher, scratch }
    }

    pub async fn call(&self, caller: &Caller, tool: &str, input: Value) -> ToolResult {
        self.dispatcher.call(caller, tool, input).await
    }

    /// The call history, oldest call first.
    pub fn history(&self) -> Vec<HistoryEntry> {
        let mut entries = self.store.history(&HistoryQuery::newest(usize::MAX)).unwrap();
        entries.reverse();
        entries
    }

    /// The last call written to the history.
    pub fn last_line(&self) -> HistoryEntry {
        self.history().pop().expect("a history line")
    }

    /// The history file as it is on disk.
    pub fn history_file(&self) -> String {
        std::fs::read_to_string(self.store.data_dir().join("history.jsonl")).unwrap_or_default()
    }

    /// Add a terminal running an agent (`claude`) that reports `state`.
    pub fn agent(&self, name: &str, state: Option<&str>) -> String {
        let address = self.engine.add_terminal(json!({
            "name": name, "cwd": format!("/work/{name}"), "title": format!("{name} title"),
            "foreground": {"name": "claude", "argv": ["claude"], "cwd": format!("/work/{name}"), "pid": 7}
        }));
        if let Some(state) = state {
            self.engine.set_status(&address, Some(json!({"state": state})));
        }
        address
    }

    /// Add a terminal running a plain shell.
    pub fn shell(&self, name: &str) -> String {
        self.engine.add_terminal(json!({
            "name": name, "cwd": "/home/me",
            "foreground": {"name": "zsh", "argv": ["-zsh"], "cwd": "/home/me", "pid": 8}
        }))
    }
}

pub fn cli() -> Caller {
    Caller::cli()
}

pub fn stdio() -> Caller {
    Caller::stdio()
}

/// An outside connection at the `view` level.
pub fn viewer() -> Caller {
    Caller::connection("viewer", Level::View)
}

/// An outside connection at the `full` level.
pub fn app() -> Caller {
    Caller::connection("app", Level::Full)
}

type Run = Box<dyn for<'a> Fn(&'a Call, Input) -> BoxFuture<'a, ToolResult> + Send + Sync>;

/// A tool made for a test: it stands under a name of the tool table and does
/// what the test says.
pub struct Probe {
    name: &'static str,
    spec: InputSpec,
    limit: Option<Duration>,
    run: Run,
    pub runs: Arc<AtomicU64>,
}

impl Tool for Probe {
    fn name(&self) -> &'static str {
        self.name
    }

    fn about(&self) -> &'static str {
        "A tool made for a test."
    }

    fn input(&self) -> InputSpec {
        self.spec.clone()
    }

    fn time_limit(&self) -> Duration {
        self.limit.unwrap_or(tenawa_tools::DEFAULT_TIME_LIMIT)
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        (self.run)(call, input)
    }
}

/// A probe under `name` accepting `spec`. Returns the tool and the counter
/// of how often it ran.
pub fn probe<F>(name: &'static str, spec: InputSpec, run: F) -> (SharedTool, Arc<AtomicU64>)
where
    F: for<'a> Fn(&'a Call, Input) -> BoxFuture<'a, ToolResult> + Send + Sync + 'static,
{
    probe_with_limit(name, spec, None, run)
}

pub fn probe_with_limit<F>(
    name: &'static str,
    spec: InputSpec,
    limit: Option<Duration>,
    run: F,
) -> (SharedTool, Arc<AtomicU64>)
where
    F: for<'a> Fn(&'a Call, Input) -> BoxFuture<'a, ToolResult> + Send + Sync + 'static,
{
    let runs = Arc::new(AtomicU64::new(0));
    let tool = Probe { name, spec, limit, run: Box::new(run), runs: runs.clone() };
    (Arc::new(tool), runs)
}

/// A tool that breaks before it even runs: declaring its input panics.
pub struct BrokenDeclaration(pub &'static str);

impl Tool for BrokenDeclaration {
    fn name(&self) -> &'static str {
        self.0
    }

    fn about(&self) -> &'static str {
        "A tool whose declaration is broken."
    }

    fn input(&self) -> InputSpec {
        panic!("a bug in the declaration of {}", self.0)
    }

    fn run<'a>(&'a self, _call: &'a Call, _input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async { Ok(json!({})) })
    }
}

/// A probe under `name` that acts on a session, the way `say` or `press`
/// do: it resolves `id` and answers with the session's id.
pub fn acting_probe(name: &'static str) -> SharedTool {
    let spec = InputSpec::new().required("id", tenawa_tools::Kind::text(200), "The session.");
    probe(name, spec, |call, input| {
        Box::pin(async move {
            let found = call.session(input.required_text("id")?, tenawa_tools::Finished::NotRunning).await?;
            Ok(json!({"id": found.row.id}))
        })
    })
    .0
}

/// A probe that answers `{"ok": true}`.
pub fn ok_probe(name: &'static str) -> (SharedTool, Arc<AtomicU64>) {
    probe(name, InputSpec::new(), |_call, _input| Box::pin(async { Ok(json!({"ok": true})) }))
}

/// A probe that fails with `error`.
pub fn failing_probe(name: &'static str, error: ToolError) -> (SharedTool, Arc<AtomicU64>) {
    probe(name, InputSpec::new(), move |_call, _input| {
        let error = error.clone();
        Box::pin(async move { Err(error) })
    })
}

pub fn count(runs: &Arc<AtomicU64>) -> u64 {
    runs.load(Ordering::SeqCst)
}
