//! What the tests of `my_turn` with `wait` share: a call that keeps watch
//! while the test goes on, a clock that follows the stopped one of tokio,
//! and an engine that can be told to take its time.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common::{Bench, HOST, START, Scratch, at, open_store};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tenawa_agents::AgentSet;
use tenawa_core::{ToolError, ToolResult};
use tenawa_engine::fake::FakeEngine;
use tenawa_engine::{
    AttachRequest, Attachment, BoxFuture, ChangeStream, Engine, EngineError, SubscribeOptions,
};
use tenawa_store::Store;
use tenawa_tools::{Caller, Dispatcher, ManualClock, ToolContext, builtin_tools};
use tokio::task::JoinHandle;

/// How a call that kept watch ended, and how long it took on tokio's
/// (stopped, so exact) clock.
pub type Ended = (Result<Value, ToolError>, Duration);

/// `caller` calls `tool` and the test goes on while it is open.
pub fn calling(bench: &Bench, caller: Caller, tool: &'static str, input: Value) -> JoinHandle<Ended> {
    calling_on(bench.dispatcher.clone(), caller, tool, input)
}

pub fn calling_on(
    dispatcher: Dispatcher,
    caller: Caller,
    tool: &'static str,
    input: Value,
) -> JoinHandle<Ended> {
    tokio::spawn(async move {
        let started = tokio::time::Instant::now();
        let result = dispatcher.call(&caller, tool, input).await;
        (result, started.elapsed())
    })
}

/// `caller` calls `my_turn` with this input.
pub fn watching(bench: &Bench, caller: Caller, input: Value) -> JoinHandle<Ended> {
    calling(bench, caller, "my_turn", input)
}

/// The clock of the tools moves a second each time tokio's does, so that
/// the time a call took in the history is the time it took on tokio's.
/// Stops when dropped.
pub struct Following(JoinHandle<()>);

impl Drop for Following {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub fn clock_follows(clock: &Arc<ManualClock>) -> Following {
    let clock = clock.clone();
    Following(tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            clock.advance(Duration::from_secs(1));
        }
    }))
}

/// The ids of the rows of a result.
pub fn ids(rows: &Value) -> Vec<&str> {
    rows.as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap()).collect()
}

/// An engine that takes its time over one function when told to.
pub struct Stall {
    inner: FakeEngine,
    hold: Mutex<Option<(String, Duration)>>,
}

impl Stall {
    /// Every call of `method` takes `time` from now on.
    pub fn hold(&self, method: &str, time: Duration) {
        *self.hold.lock().unwrap() = Some((method.to_string(), time));
    }
}

impl Engine for Stall {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        Box::pin(async move {
            let hold = self.hold.lock().unwrap().clone().filter(|(held, _)| held == method);
            if let Some((_, time)) = hold {
                tokio::time::sleep(time).await;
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

/// A dispatcher over an engine that can be told to take its time.
pub struct Slow {
    pub engine: FakeEngine,
    pub stall: Arc<Stall>,
    pub clock: Arc<ManualClock>,
    pub store: Store,
    pub dispatcher: Dispatcher,
    scratch: Scratch,
}

impl Slow {
    pub fn new() -> Slow {
        let scratch = Scratch::new();
        let store = open_store(&scratch.dirs());
        let engine = FakeEngine::new();
        let stall = Arc::new(Stall { inner: engine.clone(), hold: Mutex::new(None) });
        let clock = Arc::new(ManualClock::new(at(START)));
        let context =
            ToolContext::new(stall.clone(), store.clone(), AgentSet::builtin(), HOST, clock.clone());
        let dispatcher = Dispatcher::new(context, builtin_tools([]).unwrap());
        Slow { engine, stall, clock, store, dispatcher, scratch }
    }

    /// Add a terminal running an agent (`claude`) that reports `state`.
    pub fn agent(&self, name: &str, state: &str) -> String {
        let address = self.engine.add_terminal(serde_json::json!({
            "name": name, "cwd": format!("/work/{name}"), "title": format!("{name} title"),
            "foreground": {"name": "claude", "argv": ["claude"], "cwd": format!("/work/{name}"), "pid": 7}
        }));
        self.engine.set_status(&address, Some(serde_json::json!({"state": state})));
        address
    }

    pub async fn call(&self, caller: &Caller, tool: &str, input: Value) -> ToolResult {
        self.dispatcher.call(caller, tool, input).await
    }
}
