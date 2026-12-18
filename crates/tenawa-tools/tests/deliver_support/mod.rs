//! Helpers for the tests of the sending tools: an in-memory engine whose
//! calls a test can hold back and let through one by one, a dispatcher over
//! it, and a stand-in for a second computer.
#![allow(dead_code)]

use crate::common::{HOST, START, Scratch, at, open_store};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tenawa_agents::AgentSet;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_engine::fake::FakeEngine;
use tenawa_engine::{
    AttachRequest, Attachment, ChangeStream, Engine, EngineError, Refusal, SubscribeOptions,
};
use tenawa_session::{Audience, ForegroundInput, HostContext, StatusInput, TerminalInput, build_sessions};
use tenawa_store::Store;
use tenawa_tools::{
    BoxFuture, Caller, ComputerSessions, Computers, Dispatcher, HiddenSessions, ManualClock, ThisComputer,
    ToolContext, builtin_tools,
};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// The name of the second computer.
pub const OTHER: &str = "mb";

struct Hold {
    method: String,
    terminal: Option<String>,
    state: Mutex<HoldState>,
}

#[derive(Default)]
struct HoldState {
    open: bool,
    held: Vec<oneshot::Sender<()>>,
}

/// One kind of engine call a test holds back. Calls stay held, in the order
/// they reached the engine, until the test lets them through.
pub struct Gate(Arc<Hold>);

impl Gate {
    /// How many calls are held right now.
    pub fn waiting(&self) -> usize {
        self.0.state.lock().unwrap().held.iter().filter(|held| !held.is_closed()).count()
    }

    /// Let the `index`-th of the calls held right now go on.
    pub fn let_through(&self, index: usize) {
        let mut state = self.0.state.lock().unwrap();
        state.held.retain(|held| !held.is_closed());
        let _ = state.held.remove(index).send(());
    }

    /// Let every held call go on and hold nothing from now on.
    pub fn open(&self) {
        let mut state = self.0.state.lock().unwrap();
        state.open = true;
        for held in state.held.drain(..) {
            let _ = held.send(());
        }
    }
}

/// The in-memory engine behind gates.
#[derive(Clone)]
pub struct Gated {
    inner: FakeEngine,
    holds: Arc<Mutex<Vec<Arc<Hold>>>>,
}

impl Gated {
    pub fn new(inner: FakeEngine) -> Gated {
        Gated { inner, holds: Arc::new(Mutex::new(Vec::new())) }
    }

    /// Hold back every call of `method` (for `terminal`, or for any).
    pub fn hold(&self, method: &str, terminal: Option<&str>) -> Gate {
        let hold = Arc::new(Hold {
            method: method.to_string(),
            terminal: terminal.map(str::to_string),
            state: Mutex::new(HoldState::default()),
        });
        self.holds.lock().unwrap().push(hold.clone());
        Gate(hold)
    }

    fn held_by(&self, method: &str, params: &Value) -> Vec<oneshot::Receiver<()>> {
        let terminal = params.get("terminal").and_then(Value::as_str);
        let holds = self.holds.lock().unwrap();
        holds
            .iter()
            .filter(|hold| hold.method == method)
            .filter(|hold| hold.terminal.is_none() || hold.terminal.as_deref() == terminal)
            .filter_map(|hold| {
                let mut state = hold.state.lock().unwrap();
                if state.open {
                    return None;
                }
                let (sender, receiver) = oneshot::channel();
                state.held.push(sender);
                Some(receiver)
            })
            .collect()
    }
}

impl Engine for Gated {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        Box::pin(async move {
            for held in self.held_by(method, &params) {
                let _ = held.await;
            }
            self.inner.call(method, params, timeout).await
        })
    }

    fn subscribe(&self, options: SubscribeOptions) -> ChangeStream {
        self.inner.subscribe(options)
    }

    fn attach(&self, request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>> {
        self.inner.attach(request)
    }
}

/// How long a test waits for a call that should be through at once.
pub const PATIENCE: Duration = Duration::from_secs(10);

/// The answer of a started call that should be through by now.
pub async fn soon(call: JoinHandle<ToolResult>) -> ToolResult {
    tokio::time::timeout(PATIENCE, call)
        .await
        .unwrap_or_else(|_| panic!("the call did not answer within {PATIENCE:?}"))
        .unwrap()
}

/// Let every task that can run do so, until all of them wait for something
/// (a gate, a line, a timer). Only for the single-threaded test runtime with
/// the in-memory engine, where nothing waits for a real file or socket.
pub async fn settle() {
    for _ in 0..300 {
        tokio::task::yield_now().await;
    }
}

/// A refusal of the engine with this `data.kind`.
pub fn refused(kind: &str, message: &str) -> EngineError {
    EngineError::Refused(Refusal {
        code: -32000,
        kind: Some(kind.to_string()),
        message: message.to_string(),
        hint: None,
        raw: json!({}),
    })
}

/// A dispatcher with the built-in tools over the gated in-memory engine.
pub struct Desk {
    pub engine: FakeEngine,
    pub gated: Gated,
    pub store: Store,
    pub clock: Arc<ManualClock>,
    pub context: ToolContext,
    pub dispatcher: Dispatcher,
    pub scratch: Scratch,
}

impl Desk {
    pub fn new() -> Desk {
        let scratch = Scratch::new();
        let store = open_store(&scratch.dirs());
        let engine = FakeEngine::new();
        let gated = Gated::new(engine.clone());
        let clock = Arc::new(ManualClock::new(at(START)));
        let shared: Arc<dyn Engine> = Arc::new(gated.clone());
        let context = ToolContext::new(shared, store.clone(), AgentSet::builtin(), HOST, clock.clone());
        let dispatcher = Dispatcher::new(context.clone(), builtin_tools([]).unwrap());
        Desk { engine, gated, store, clock, context, dispatcher, scratch }
    }

    /// The same, reaching a second computer ([`OTHER`]) as well.
    pub fn with_fleet() -> (Desk, Arc<Fleet>) {
        let mut desk = Desk::new();
        let fleet = Arc::new(Fleet {
            this: desk.context.this_computer().clone(),
            handed: Mutex::new(Vec::new()),
            answers: Mutex::new(true),
        });
        desk.context = desk.context.clone().with_computers(fleet.clone());
        desk.dispatcher = Dispatcher::new(desk.context.clone(), builtin_tools([]).unwrap());
        (desk, fleet)
    }

    /// Make a call and wait for its answer, which must come within a moment:
    /// a call that waits for something that never comes fails its test
    /// instead of holding it up.
    pub async fn call(&self, caller: &Caller, tool: &str, input: Value) -> ToolResult {
        tokio::time::timeout(PATIENCE, self.dispatcher.call(caller, tool, input))
            .await
            .unwrap_or_else(|_| panic!("`{tool}` did not answer within {PATIENCE:?}"))
    }

    /// Start a call and do not wait for it.
    pub fn start(&self, caller: Caller, tool: &'static str, input: Value) -> JoinHandle<ToolResult> {
        let dispatcher = self.dispatcher.clone();
        tokio::spawn(async move { dispatcher.call(&caller, tool, input).await })
    }

    /// Add a terminal running an agent (`claude`) that reports `state`.
    pub fn agent(&self, name: &str, state: Option<&str>) -> String {
        let address = self.engine.add_terminal(json!({
            "name": name, "cwd": format!("/work/{name}"),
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

    /// The engine functions called so far that are not plain reads, in order.
    pub fn acts(&self) -> Vec<String> {
        const READS: [&str; 3] = ["terminal.list", "terminal.get", "terminal.read"];
        self.engine
            .calls()
            .into_iter()
            .map(|call| call.method)
            .filter(|method| !READS.contains(&method.as_str()))
            .collect()
    }

    /// The labels of a terminal as the engine holds them now.
    pub fn labels(&self, address: &str) -> Value {
        self.engine.record(address).unwrap()["labels"].clone()
    }
}

/// One call handed over to the other computer.
#[derive(Debug, Clone, PartialEq)]
pub struct Handed {
    pub host: String,
    pub caller: String,
    pub tool: String,
    pub input: Value,
}

/// Two computers: this one (the in-memory engine) and [`OTHER`], which has
/// one waiting session `t1` named `remote-agent` and answers every call
/// handed to it with `{"handled_by": "mb", ...}`, or never answers at all.
pub struct Fleet {
    this: Arc<ThisComputer>,
    handed: Mutex<Vec<Handed>>,
    answers: Mutex<bool>,
}

impl Fleet {
    pub fn handed(&self) -> Vec<Handed> {
        self.handed.lock().unwrap().clone()
    }

    /// From now on the other computer never answers what is handed to it.
    pub fn stop_answering(&self) {
        *self.answers.lock().unwrap() = false;
    }

    fn other_sessions(&self, audience: Audience) -> ComputerSessions {
        let marks = HostContext { host: OTHER.to_string(), ..HostContext::default() };
        let terminals = [TerminalInput {
            address: "t1".to_string(),
            name: Some("remote-agent".to_string()),
            cwd: "/mb/work".to_string(),
            status: Some(StatusInput { state: "blocked".to_string(), kind: None, msg: String::new() }),
            foreground: Some(ForegroundInput {
                name: "claude".to_string(),
                argv: vec!["claude".to_string()],
                cwd: "/mb/work".to_string(),
            }),
            ..TerminalInput::default()
        }];
        let agents = |_: &str, _: &[String]| Some("claude".to_string());
        ComputerSessions {
            host: OTHER.to_string(),
            sessions: Ok(build_sessions(&marks, &terminals, &agents, audience)),
        }
    }
}

impl Computers for Fleet {
    fn this_host(&self) -> &str {
        self.this.host()
    }

    fn hosts(&self) -> Vec<String> {
        vec![HOST.to_string(), OTHER.to_string()]
    }

    fn sessions<'a>(
        &'a self,
        audience: Audience,
        host: Option<&'a str>,
    ) -> BoxFuture<'a, Vec<ComputerSessions>> {
        Box::pin(async move {
            let mut answers = Vec::new();
            if host.is_none_or(|host| host == HOST) {
                answers.push(ComputerSessions {
                    host: HOST.to_string(),
                    sessions: self.this.sessions(audience).await,
                });
            }
            if host.is_none_or(|host| host == OTHER) {
                answers.push(self.other_sessions(audience));
            }
            answers
        })
    }

    fn hidden(&self) -> BoxFuture<'_, ToolResult<HiddenSessions>> {
        Box::pin(async move {
            let mut hidden = HiddenSessions::new();
            hidden.add_now(HOST, self.this.hidden()?);
            Ok(hidden)
        })
    }

    fn run<'a>(
        &'a self,
        host: &'a str,
        caller: &'a Caller,
        tool: &'a str,
        input: Value,
    ) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            self.handed.lock().unwrap().push(Handed {
                host: host.to_string(),
                caller: caller.name().to_string(),
                tool: tool.to_string(),
                input: input.clone(),
            });
            if host != OTHER {
                return Err(ToolError::new(ErrorCode::Internal, format!("unexpected hand-over to {host}")));
            }
            let answers = *self.answers.lock().unwrap();
            if !answers {
                std::future::pending::<()>().await;
            }
            Ok(json!({"handled_by": OTHER, "tool": tool}))
        })
    }
}
