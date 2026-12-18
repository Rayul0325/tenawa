//! A scriptable in-memory engine for the unit tests of other crates.
//!
//! [`FakeEngine`] implements [`Engine`] without a socket or a process. It
//! keeps terminal records the way the engine does and answers the terminal
//! functions with the engine's own shapes and refusal words, so code written
//! against it also works against the real engine (the same contract tests run
//! against both). A test steers it from outside: add terminals, set a status,
//! change the screen, make a program exit, take the engine down, or script
//! the next answer of any function.
//!
//! What it does not do: run programs (a sent text simply appears on the
//! screen), apply the filter of a subscription, or measure time (its
//! timestamps are a counter).
//!
//! `subscribe` and `attach` need a tokio runtime, like the real client.

use crate::attach::{AttachBackend, AttachCommand, AttachEnd, AttachEvent, AttachRequest, Attachment};
use crate::changes::{Change, ChangeStream, SnapshotCause, SubscribeOptions, Translator};
use crate::engine::{BoxFuture, Engine, callable};
use crate::error::{EngineError, KIND_FINISHED, KIND_NOT_FOUND, refusal_from};
use crate::types::{Terminal, is_local_address};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::mpsc;

/// The functions the fake answers by itself.
const METHODS: [&str; 15] = [
    "hello",
    "server.status",
    "rpc.discover",
    "terminal.run",
    "terminal.list",
    "terminal.get",
    "terminal.read",
    "terminal.send",
    "terminal.keys",
    "terminal.interrupt",
    "terminal.kill",
    "terminal.rm",
    "terminal.label",
    "terminal.keep",
    "terminal.wait",
];

/// Whether the engine describes `method` (one of [`METHODS`]) as taking
/// the terminal it acts on as an argument named `terminal`: every one of
/// them that acts on one terminal does, the others take none. (Like the
/// engine, the fake answers a function that takes none also when it is
/// given one.)
fn takes_terminal(method: &str) -> bool {
    method.starts_with("terminal.") && !["terminal.run", "terminal.list"].contains(&method)
}

/// One call the fake received.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeCall {
    pub method: String,
    pub params: Value,
}

struct Subscriber {
    sender: mpsc::Sender<Change>,
    translator: Translator,
    had_snapshot: bool,
}

struct State {
    version: String,
    down: bool,
    clock: u64,
    seq: u64,
    next_terminal: u64,
    order: Vec<String>,
    terminals: HashMap<String, Value>,
    screens: HashMap<String, String>,
    typed: HashMap<String, Vec<u8>>,
    viewers: HashMap<String, Vec<mpsc::Sender<AttachEvent>>>,
    calls: Vec<FakeCall>,
    scripted: HashMap<String, VecDeque<Result<Value, EngineError>>>,
    subscribers: Vec<Subscriber>,
    description: Option<Value>,
}

/// An in-memory engine. Clones share the same state.
#[derive(Clone)]
pub struct FakeEngine {
    state: Arc<Mutex<State>>,
}

impl std::fmt::Debug for FakeEngine {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("FakeEngine").finish_non_exhaustive()
    }
}

impl Default for FakeEngine {
    fn default() -> Self {
        FakeEngine::new()
    }
}

fn refused(code: i64, kind: &str, message: String) -> EngineError {
    EngineError::Refused(refusal_from(&json!({
        "code": code, "message": message, "data": {"kind": kind, "hint": "fake engine"}
    })))
}

fn status_word(record: &Value) -> Option<&str> {
    record.pointer("/status/state").and_then(Value::as_str)
}

fn is_finished(record: &Value) -> bool {
    record.get("state").and_then(Value::as_str) == Some("finished")
}

impl State {
    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    /// The address for an address or the name of a live terminal.
    fn resolve(&self, target: &str) -> Result<String, EngineError> {
        if self.terminals.contains_key(target) {
            return Ok(target.to_string());
        }
        self.order
            .iter()
            .find(|address| {
                let record = &self.terminals[address.as_str()];
                !is_finished(record) && record.get("name").and_then(Value::as_str) == Some(target)
            })
            .cloned()
            .ok_or_else(|| refused(-32000, KIND_NOT_FOUND, format!("no terminal \"{target}\"")))
    }

    fn target(&self, params: &Value) -> Result<String, EngineError> {
        match params.get("terminal").and_then(Value::as_str) {
            Some(target) => self.resolve(target),
            None => Err(refused(-32602, "invalid_params", "missing field `terminal`".to_string())),
        }
    }

    fn live_target(&self, params: &Value) -> Result<String, EngineError> {
        let address = self.target(params)?;
        if is_finished(&self.terminals[&address]) {
            return Err(refused(-32000, KIND_FINISHED, format!("{address} has finished")));
        }
        Ok(address)
    }

    fn records(&self) -> Vec<Value> {
        self.order.iter().map(|address| self.terminals[address.as_str()].clone()).collect()
    }

    fn snapshot_body(&self) -> Value {
        json!({"seq": self.seq, "channel": null, "terminals": self.records()})
    }

    fn deliver(&mut self, message: &Value) {
        self.subscribers.retain_mut(|subscriber| match subscriber.translator.notification(message) {
            Ok(Some(change)) => subscriber.sender.try_send(change).is_ok() || !subscriber.sender.is_closed(),
            _ => !subscriber.sender.is_closed(),
        });
    }

    fn emit(&mut self, kind: &str, terminal: Option<&str>, data: Value) {
        self.seq += 1;
        let mut params = Map::new();
        params.insert("seq".to_string(), json!(self.seq));
        params.insert("type".to_string(), json!(kind));
        if let Some(terminal) = terminal {
            params.insert("terminal".to_string(), json!(terminal));
        }
        params.insert("data".to_string(), data);
        self.deliver(&json!({"jsonrpc": "2.0", "method": "event", "params": params}));
    }

    fn insert(&mut self, mut record: Value) -> String {
        if !record.is_object() {
            record = json!({});
        }
        let address = match record.get("address").and_then(Value::as_str) {
            Some(address) => address.to_string(),
            None => {
                self.next_terminal += 1;
                format!("t{}", self.next_terminal)
            }
        };
        let now = self.tick();
        let defaults = json!({
            "address": address, "name": null, "title": "", "cwd": "/", "argv": [], "labels": {},
            "parent": null, "state": "live", "status": null, "status_ms": null, "turn": 0,
            "reported": false, "foreground": null, "keep": false, "exit_code": null, "signal": null,
            "reason": null, "pid": 1000 + now, "cols": 200, "rows": 120, "created_ms": now,
            "finished_ms": null, "screen": "exact"
        });
        if let (Some(fields), Some(defaults)) = (record.as_object_mut(), defaults.as_object()) {
            for (key, value) in defaults {
                fields.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
        if !self.terminals.contains_key(&address) {
            self.order.push(address.clone());
        }
        self.terminals.insert(address.clone(), record.clone());
        self.emit("created", Some(&address), record);
        address
    }

    /// Set the root status; the turn goes up when the status leaves `working`.
    fn set_status(&mut self, address: &str, status: Option<Value>) {
        let now = self.tick();
        let Some(record) = self.terminals.get_mut(address) else { return };
        let was_working = status_word(record) == Some("working");
        let word = status.as_ref().and_then(|status| status.get("state")).and_then(Value::as_str);
        let left_working = was_working && word != Some("working");
        let word = word.map(str::to_string);
        if status.is_some() {
            record["reported"] = json!(true);
        }
        record["status"] = status.clone().unwrap_or(Value::Null);
        record["status_ms"] = json!(now);
        let reported = record["reported"].clone();
        let mut turn = None;
        if left_working {
            let next = record["turn"].as_u64().unwrap_or(0) + 1;
            record["turn"] = json!(next);
            turn = Some(next);
        }
        self.emit(
            "status",
            Some(address),
            json!({"status": status.unwrap_or(Value::Null), "records": {}, "reported": reported}),
        );
        if let (Some(turn), Some(word)) = (turn, word) {
            self.emit("turn", Some(address), json!({"turn": turn, "state": word}));
        }
    }

    /// End a terminal's program: the record, the events and the attach streams.
    fn finish(&mut self, address: &str, reason: &str, exit_code: Option<i64>, signal: Option<i64>) {
        if self.terminals.get(address).is_none_or(is_finished) {
            return;
        }
        if status_word(&self.terminals[address]).is_some() {
            self.set_status(address, None);
        }
        let now = self.tick();
        let ending = json!({"reason": reason, "exit_code": exit_code, "signal": signal, "finished_ms": now});
        if let Some(record) = self.terminals.get_mut(address) {
            record["state"] = json!("finished");
            record["foreground"] = Value::Null;
            for key in ["reason", "exit_code", "signal", "finished_ms"] {
                record[key] = ending[key].clone();
            }
        }
        self.emit("finished", Some(address), ending.clone());
        for viewer in self.viewers.remove(address).unwrap_or_default() {
            let end = AttachEnd::Closed {
                reason: Some(reason.to_string()),
                exit_code,
                signal,
                raw: ending.clone(),
            };
            let _ = viewer.try_send(AttachEvent::End(end));
        }
    }

    fn show(&mut self, address: &str, bytes: &[u8]) {
        self.screens.entry(address.to_string()).or_default().push_str(&String::from_utf8_lossy(bytes));
        if let Some(viewers) = self.viewers.get_mut(address) {
            viewers.retain(|viewer| viewer.try_send(AttachEvent::Output(bytes.to_vec())).is_ok());
        }
    }

    fn resize(&mut self, address: &str, cols: u16, rows: u16) {
        if let Some(record) = self.terminals.get_mut(address) {
            record["cols"] = json!(cols);
            record["rows"] = json!(rows);
            self.emit("size", Some(address), json!({"cols": cols, "rows": rows}));
        }
    }

    fn hello(&self) -> Value {
        json!({"version": self.version, "generation": 1, "framed": false,
            "core": {"id": "fake", "name": "fake"}, "methods": METHODS, "features": ["events", "status"]})
    }

    fn describe(&self) -> Value {
        self.description.clone().unwrap_or_else(|| {
            let methods: Vec<Value> = METHODS
                .iter()
                .map(|name| {
                    let params = match takes_terminal(name) {
                        true => json!([{"name": "terminal", "required": true, "schema": {"type": "string"}}]),
                        false => json!([]),
                    };
                    json!({"name": name, "description": format!("{name} (fake engine)"), "params": params})
                })
                .collect();
            json!({"openrpc": "1.3.2", "info": {"title": "fake engine", "version": self.version},
                "methods": methods})
        })
    }

    fn handle(&mut self, method: &str, params: &Value) -> Result<Value, EngineError> {
        match method {
            "hello" => Ok(self.hello()),
            "rpc.discover" => Ok(self.describe()),
            "server.status" => {
                let finished = self.terminals.values().filter(|record| is_finished(record)).count();
                Ok(json!({"version": self.version, "core": {"id": "fake", "name": "fake"}, "pid": 1,
                    "uptime_ms": self.clock, "holders": [], "live": self.terminals.len() - finished,
                    "finished": finished}))
            }
            "terminal.run" => self.run(params),
            "terminal.list" => Ok(self.list(params)),
            "terminal.get" => Ok(self.terminals[&self.target(params)?].clone()),
            "terminal.read" => {
                let address = self.target(params)?;
                let text = self.screens.get(&address).cloned().unwrap_or_default();
                Ok(json!({"text": text.trim_end_matches('\n'), "complete": true, "how": "screen"}))
            }
            "terminal.send" => self.send(params),
            "terminal.keys" => {
                let address = self.live_target(params)?;
                let record = &self.terminals[&address];
                Ok(json!({"turn": record["turn"], "status": status_word(record)}))
            }
            "terminal.interrupt" => {
                let address = self.live_target(params)?;
                let (key, outcome) = match status_word(&self.terminals[&address]) {
                    Some("working") => ("esc", "still_working"),
                    Some(_) => ("esc", "stopped"),
                    None => ("ctrl+c", "unknown"),
                };
                Ok(json!({"key": key, "outcome": outcome}))
            }
            "terminal.kill" => {
                let address = self.target(params)?;
                self.finish(&address, "killed", None, Some(1));
                Ok(self.terminals[&address].clone())
            }
            "terminal.rm" => {
                let address = self.target(params)?;
                if !is_finished(&self.terminals[&address]) {
                    return Err(refused(-32000, "live", format!("{address} is still running")));
                }
                self.terminals.remove(&address);
                self.order.retain(|known| known != &address);
                self.screens.remove(&address);
                self.emit("removed", Some(&address), json!({}));
                Ok(json!({"removed": address}))
            }
            "terminal.label" => self.label(params),
            "terminal.keep" => {
                let address = self.target(params)?;
                if is_finished(&self.terminals[&address]) {
                    let message = "only live terminals can be kept".to_string();
                    return Err(refused(-32602, "invalid_params", message));
                }
                let keep = params.get("keep").and_then(Value::as_bool).unwrap_or(false);
                if let Some(record) = self.terminals.get_mut(&address) {
                    record["keep"] = json!(keep);
                }
                self.emit("keep", Some(&address), json!({"keep": keep}));
                Ok(self.terminals[&address].clone())
            }
            "terminal.wait" => {
                let address = self.target(params)?;
                let record = &self.terminals[&address];
                let (ended, reason) = if is_finished(record) {
                    (true, "exit")
                } else if status_word(record).is_some_and(|word| word != "working") {
                    (true, "status")
                } else {
                    (false, "timeout")
                };
                Ok(json!({"terminal": address, "ended": ended, "reason": reason,
                    "status": status_word(record), "turn": record["turn"],
                    "exit_code": record["exit_code"], "signal": record["signal"], "children": []}))
            }
            _ => Err(refused(-32601, "unknown_method", format!("unknown method \"{method}\""))),
        }
    }

    fn run(&mut self, params: &Value) -> Result<Value, EngineError> {
        if let Some(machine) = params.get("on").and_then(Value::as_str) {
            return Err(refused(-32000, "machine_unknown", format!("unknown machine \"{machine}\"")));
        }
        let name = params.get("name").and_then(Value::as_str);
        if let Some(name) = name
            && self.resolve(name).is_ok()
        {
            let message = format!("a live terminal is already named \"{name}\"");
            return Err(refused(-32000, "name_taken", message));
        }
        let mut record = Map::new();
        for key in ["argv", "cwd", "labels", "name", "keep"] {
            if let Some(value) = params.get(key).filter(|value| !value.is_null()) {
                record.insert(key.to_string(), value.clone());
            }
        }
        if let Some(size) = params.get("size").filter(|size| size.is_object()) {
            record.insert("cols".to_string(), size["cols"].clone());
            record.insert("rows".to_string(), size["rows"].clone());
        }
        let address = self.insert(Value::Object(record));
        Ok(self.terminals[&address].clone())
    }

    fn list(&self, params: &Value) -> Value {
        let all = params.get("all").and_then(Value::as_bool).unwrap_or(false);
        let wanted = params.get("labels").and_then(Value::as_object).cloned().unwrap_or_default();
        let matches =
            |record: &Value| wanted.iter().all(|(key, value)| record["labels"].get(key) == Some(value));
        let matching: Vec<Value> = self.records().into_iter().filter(matches).collect();
        let hidden = if all { 0 } else { matching.iter().filter(|record| is_finished(record)).count() };
        let terminals: Vec<Value> =
            matching.into_iter().filter(|record| all || !is_finished(record)).collect();
        json!({"terminals": terminals, "hidden_finished": hidden, "machines": []})
    }

    fn send(&mut self, params: &Value) -> Result<Value, EngineError> {
        let address = self.live_target(params)?;
        let record = &self.terminals[&address];
        let word = status_word(record).map(str::to_string);
        if let Some(wanted) = params.get("if").and_then(Value::as_str)
            && word.as_deref() != Some(wanted)
        {
            let now = word.as_deref().unwrap_or("not reporting a status");
            return Err(refused(-32000, "status_mismatch", format!("{address} is {now}, not {wanted}")));
        }
        let force = params.get("force").and_then(Value::as_bool).unwrap_or(false);
        if word.as_deref() == Some("blocked") && !force {
            let kind = record.pointer("/status/kind").and_then(Value::as_str).unwrap_or("blocked");
            return Err(refused(-32000, "blocked", format!("{address} is blocked ({kind})")));
        }
        let answer = json!({"turn": record["turn"], "status": word, "started": null});
        let text = params.get("text").and_then(Value::as_str).unwrap_or_default();
        self.show(&address, format!("{text}\n").as_bytes());
        Ok(answer)
    }

    fn label(&mut self, params: &Value) -> Result<Value, EngineError> {
        let address = self.target(params)?;
        let changes = params.get("labels").and_then(Value::as_object).cloned().unwrap_or_default();
        let mut labels = Value::Null;
        if let Some(current) =
            self.terminals.get_mut(&address).and_then(|record| record["labels"].as_object_mut())
        {
            for (key, value) in changes {
                if value.as_str().is_some_and(str::is_empty) {
                    current.remove(&key);
                } else {
                    current.insert(key, value);
                }
            }
            labels = Value::Object(current.clone());
        }
        self.emit("labels", Some(&address), json!({"labels": labels}));
        Ok(self.terminals[&address].clone())
    }
}

impl FakeEngine {
    /// An empty engine of the version tenawa is tested against.
    pub fn new() -> FakeEngine {
        FakeEngine {
            state: Arc::new(Mutex::new(State {
                version: tenawa_core::engine::TESTED_VERSION.to_string(),
                down: false,
                clock: 0,
                seq: 0,
                next_terminal: 0,
                order: Vec::new(),
                terminals: HashMap::new(),
                screens: HashMap::new(),
                typed: HashMap::new(),
                viewers: HashMap::new(),
                calls: Vec::new(),
                scripted: HashMap::new(),
                subscribers: Vec::new(),
                description: None,
            })),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Pretend to be an engine of this version. One below the supported
    /// minimum makes every call fail with `TooOld`, as the real client does.
    pub fn set_version(&self, version: &str) {
        self.state().version = version.to_string();
    }

    /// Take the engine down or bring it back. While down every call fails
    /// with `Down`; subscribers are told, and get a fresh snapshot afterwards.
    pub fn set_down(&self, down: bool) {
        let mut state = self.state();
        state.down = down;
        let body = state.snapshot_body();
        state.subscribers.retain_mut(|subscriber| {
            let change = if down {
                Ok(Change::Disconnected { error: EngineError::down("the fake engine is down") })
            } else {
                let cause =
                    if subscriber.had_snapshot { SnapshotCause::Reconnected } else { SnapshotCause::Initial };
                subscriber.had_snapshot = true;
                subscriber.translator.snapshot(&body, cause)
            };
            change.is_ok_and(|change| subscriber.sender.try_send(change).is_ok())
        });
    }

    /// The next call of `method` fails with this error (queued in order).
    pub fn fail_next(&self, method: &str, error: EngineError) {
        self.state().scripted.entry(method.to_string()).or_default().push_back(Err(error));
    }

    /// The next call of `method` (any name, known or not) answers this
    /// (queued in order).
    pub fn answer_next(&self, method: &str, result: Value) {
        self.state().scripted.entry(method.to_string()).or_default().push_back(Ok(result));
    }

    /// What `rpc.discover` answers.
    pub fn set_description(&self, description: Value) {
        self.state().description = Some(description);
    }

    /// Every call received so far, in order.
    pub fn calls(&self) -> Vec<FakeCall> {
        self.state().calls.clone()
    }

    /// The arguments of every call of `method` so far, in order.
    pub fn calls_of(&self, method: &str) -> Vec<Value> {
        self.state()
            .calls
            .iter()
            .filter(|call| call.method == method)
            .map(|call| call.params.clone())
            .collect()
    }

    /// Add a terminal record as if it had always been there. Missing fields
    /// get the engine's defaults; an `address` is made up when absent. An
    /// address like `studio/t7` adds a terminal of another computer. Returns
    /// the address.
    pub fn add_terminal(&self, record: Value) -> String {
        self.state().insert(record)
    }

    /// The terminal's record as the fake holds it now.
    pub fn record(&self, address: &str) -> Option<Value> {
        self.state().terminals.get(address).cloned()
    }

    /// The program reports this status (`None` clears it). Like the engine:
    /// the turn goes up when the status leaves `working`, and `status` and
    /// `turn` events go out. Any state word is taken as it is.
    pub fn set_status(&self, address: &str, status: Option<Value>) {
        self.state().set_status(address, status);
    }

    /// Replace what the terminal's screen shows.
    pub fn set_screen(&self, address: &str, text: &str) {
        self.state().screens.insert(address.to_string(), text.to_string());
    }

    /// The program prints this: it is appended to the screen and reaches the
    /// attached viewers.
    pub fn output(&self, address: &str, bytes: &[u8]) {
        self.state().show(address, bytes);
    }

    /// Everything typed into the terminal through attach streams.
    pub fn typed(&self, address: &str) -> Vec<u8> {
        self.state().typed.get(address).cloned().unwrap_or_default()
    }

    /// The program ends by itself with this exit code.
    pub fn finish(&self, address: &str, exit_code: i64) {
        self.state().finish(address, "exited", Some(exit_code), None);
    }

    /// Send any event to the subscribers, as the engine would.
    pub fn emit(&self, kind: &str, terminal: Option<&str>, data: Value) {
        self.state().emit(kind, terminal, data);
    }

    /// Tell every subscriber it fell behind: `missed` with a fresh snapshot.
    pub fn miss(&self) {
        let mut state = self.state();
        let message = json!({"jsonrpc": "2.0", "method": "missed", "params": state.snapshot_body()});
        state.deliver(&message);
    }

    fn check_reachable(state: &State) -> Result<(), EngineError> {
        if state.down {
            return Err(EngineError::down("the fake engine is down"));
        }
        if !tenawa_core::engine::version_supported(&state.version) {
            return Err(EngineError::TooOld {
                version: state.version.clone(),
                minimum: tenawa_core::engine::MIN_VERSION.to_string(),
            });
        }
        Ok(())
    }

    fn call_now(&self, method: &str, params: Value) -> Result<Value, EngineError> {
        callable(method)?;
        let mut state = self.state();
        state.calls.push(FakeCall { method: method.to_string(), params: params.clone() });
        FakeEngine::check_reachable(&state)?;
        if let Some(scripted) = state.scripted.get_mut(method).and_then(VecDeque::pop_front) {
            return scripted;
        }
        state.handle(method, &params)
    }

    fn attach_now(
        &self,
        request: &AttachRequest,
    ) -> Result<(Attachment, AttachBackend, String), EngineError> {
        if !is_local_address(&request.terminal) {
            return Err(EngineError::NotLocal { terminal: request.terminal.clone() });
        }
        let mut state = self.state();
        state.calls.push(FakeCall { method: "terminal.attach".to_string(), params: request.to_params() });
        FakeEngine::check_reachable(&state)?;
        if let Some(Err(error)) = state.scripted.get_mut("terminal.attach").and_then(VecDeque::pop_front) {
            return Err(error);
        }
        let address = state.live_target(&request.to_params())?;
        if !request.observe {
            state.resize(&address, request.cols, request.rows);
        }
        let record = state.terminals[&address].clone();
        let answer = json!({"channel": 1, "terminal": record, "resize_notifications": false,
            "automatic_input": false});
        let (attachment, backend) = Attachment::open(Terminal::from_raw(record)?, answer);
        // The first paint: what the screen shows now.
        let paint = state.screens.get(&address).cloned().unwrap_or_default();
        let _ = backend.events.try_send(AttachEvent::Output(paint.into_bytes()));
        state.viewers.entry(address.clone()).or_default().push(backend.events.clone());
        Ok((attachment, backend, address))
    }

    /// What a viewer does with its stream: typing shows up (and is recorded),
    /// a resize changes the terminal, a detach ends this viewer's stream.
    async fn serve_viewer(self, address: String, mut backend: AttachBackend) {
        while let Some(command) = backend.commands.recv().await {
            let mut state = self.state();
            match command {
                AttachCommand::Input(bytes) => {
                    state.typed.entry(address.clone()).or_default().extend_from_slice(&bytes);
                    state.show(&address, &bytes);
                }
                AttachCommand::Resize { cols, rows } => state.resize(&address, cols, rows),
                AttachCommand::Detach => {
                    if let Some(viewers) = state.viewers.get_mut(&address) {
                        viewers.retain(|viewer| !viewer.same_channel(&backend.events));
                    }
                    let _ = backend.events.try_send(AttachEvent::End(AttachEnd::Detached));
                    return;
                }
                AttachCommand::Focus(_) | AttachCommand::Consumed(_) => {}
            }
        }
    }
}

impl Engine for FakeEngine {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        _timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        Box::pin(async move { self.call_now(method, params) })
    }

    fn subscribe(&self, options: SubscribeOptions) -> ChangeStream {
        let (sender, stream) = ChangeStream::channel(options.capacity);
        let mut state = self.state();
        let mut subscriber = Subscriber { sender, translator: Translator::default(), had_snapshot: false };
        let first = match FakeEngine::check_reachable(&state) {
            Ok(()) => {
                subscriber.had_snapshot = true;
                subscriber.translator.snapshot(&state.snapshot_body(), SnapshotCause::Initial)
            }
            Err(error) => Ok(Change::Disconnected { error }),
        };
        if let Ok(first) = first
            && subscriber.sender.try_send(first).is_ok()
        {
            state.subscribers.push(subscriber);
        }
        stream
    }

    fn attach(&self, request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>> {
        Box::pin(async move {
            let (attachment, backend, address) = self.attach_now(&request)?;
            tokio::spawn(self.clone().serve_viewer(address, backend));
            Ok(attachment)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{EngineExt, ListQuery, RunRequest};

    async fn next(stream: &mut ChangeStream) -> Change {
        tokio::time::timeout(Duration::from_secs(5), stream.next()).await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn calls_are_recorded_and_can_be_scripted() {
        let fake = FakeEngine::new();
        fake.answer_next("machine.list", json!({"machines": []}));
        fake.fail_next(
            "terminal.list",
            EngineError::Timeout { method: "terminal.list".into(), limit: Duration::ZERO },
        );

        assert_eq!(fake.call("machine.list", json!({}), None).await.unwrap(), json!({"machines": []}));
        assert!(matches!(fake.list(&ListQuery::default()).await, Err(EngineError::Timeout { .. })));
        // Scripted answers are used once; then the fake answers by itself again.
        assert!(fake.list(&ListQuery::default()).await.unwrap().is_empty());
        assert_eq!(
            fake.call("machine.list", json!({}), None).await.unwrap_err().kind(),
            Some("unknown_method")
        );

        let methods: Vec<String> = fake.calls().into_iter().map(|call| call.method).collect();
        assert_eq!(methods, ["machine.list", "terminal.list", "terminal.list", "machine.list"]);
        assert_eq!(fake.calls_of("terminal.list"), [json!({}), json!({})]);
    }

    #[tokio::test]
    async fn down_and_too_old() {
        let fake = FakeEngine::new();
        let mut changes = fake.subscribe(SubscribeOptions::default());
        assert!(matches!(next(&mut changes).await, Change::Snapshot { cause: SnapshotCause::Initial, .. }));

        fake.set_down(true);
        assert!(fake.hello().await.unwrap_err().is_down());
        assert!(fake.attach(AttachRequest::new("t1", 80, 24)).await.unwrap_err().is_down());
        assert!(matches!(next(&mut changes).await, Change::Disconnected { .. }));
        // A subscription that starts while the engine is down begins disconnected.
        let mut late = fake.subscribe(SubscribeOptions::default());
        assert!(matches!(next(&mut late).await, Change::Disconnected { .. }));
        fake.set_down(false);
        assert!(matches!(
            next(&mut changes).await,
            Change::Snapshot { cause: SnapshotCause::Reconnected, .. }
        ));
        assert!(matches!(next(&mut late).await, Change::Snapshot { cause: SnapshotCause::Initial, .. }));

        fake.set_version("0.1.20");
        assert!(
            matches!(fake.hello().await, Err(EngineError::TooOld { version, .. }) if version == "0.1.20")
        );
    }

    #[tokio::test]
    async fn terminals_of_other_computers_can_be_staged() {
        let fake = FakeEngine::new();
        let here = fake.add_terminal(json!({"name": "here"}));
        let far = fake.add_terminal(json!({"address": "studio/t7"}));
        assert_eq!((here.as_str(), far.as_str()), ("t1", "studio/t7"));
        // The raw call shows both, like the engine; an attach stream is local only.
        let raw = fake.call("terminal.list", json!({}), None).await.unwrap();
        assert_eq!(raw["terminals"].as_array().unwrap().len(), 2);
        let refused = fake.attach(AttachRequest::new(&far, 80, 24)).await.unwrap_err();
        assert_eq!(refused, EngineError::NotLocal { terminal: far });
    }

    #[tokio::test]
    async fn a_subscriber_can_be_told_it_fell_behind() {
        let fake = FakeEngine::new();
        let mut changes = fake.subscribe(SubscribeOptions::default());
        next(&mut changes).await;
        let address = fake.add_terminal(json!({}));
        fake.emit("brand_new_type", Some(&address), json!({"x": 1}));
        fake.miss();
        assert!(matches!(next(&mut changes).await, Change::Event(event) if event.kind == "created"));
        assert!(matches!(next(&mut changes).await, Change::Event(event) if event.kind == "brand_new_type"));
        let Change::Snapshot { terminals, cause, .. } = next(&mut changes).await else {
            panic!("no snapshot")
        };
        assert_eq!((terminals.len(), cause), (1, SnapshotCause::Missed));
    }

    #[tokio::test]
    async fn any_status_word_can_be_staged() {
        let fake = FakeEngine::new();
        let address = fake.add_terminal(json!({}));
        fake.set_status(&address, Some(json!({"state": "pondering", "kind": "riddle"})));
        let terminal = fake.get(&address).await.unwrap();
        let status = terminal.status.as_ref().unwrap();
        assert_eq!((status.state.as_str(), status.kind.as_deref()), ("pondering", Some("riddle")));
        assert!(terminal.reported);
    }

    #[tokio::test]
    async fn the_fake_never_stops_or_restarts_either() {
        let fake = FakeEngine::new();
        // Even a scripted answer does not get such a call through.
        fake.answer_next("server.stop", json!({"stopped": true}));
        for method in ["server.stop", "server.restart"] {
            let error = fake.call(method, json!({}), None).await.unwrap_err();
            assert_eq!(error, EngineError::Excluded { method: method.to_string() });
        }
        assert!(fake.calls().is_empty(), "nothing reached the engine");
    }

    #[tokio::test]
    async fn attach_streams_type_resize_and_end() {
        let fake = FakeEngine::new();
        let terminal = fake.run(&RunRequest::new(["sh"])).await.unwrap();
        fake.set_screen(&terminal.address, "$ ");
        let mut attachment = fake.attach(AttachRequest::new(&terminal.address, 90, 30)).await.unwrap();
        assert_eq!(attachment.next().await, AttachEvent::Output(b"$ ".to_vec()));
        assert_eq!(fake.get(&terminal.address).await.unwrap().cols, 90);

        attachment.write(b"ls\n").await.unwrap();
        assert_eq!(attachment.next().await, AttachEvent::Output(b"ls\n".to_vec()));
        assert_eq!(fake.typed(&terminal.address), b"ls\n");
        attachment.resize(100, 40).await.unwrap();
        while fake.record(&terminal.address).unwrap()["rows"] != json!(40) {
            tokio::task::yield_now().await;
        }
        fake.output(&terminal.address, b"file\n");
        assert_eq!(attachment.next().await, AttachEvent::Output(b"file\n".to_vec()));

        // A viewer that only watches leaves the size alone.
        let mut observer = AttachRequest::new(&terminal.address, 10, 5);
        observer.observe = true;
        let mut watching = fake.attach(observer).await.unwrap();
        assert_eq!(fake.record(&terminal.address).unwrap()["cols"], json!(100));

        fake.finish(&terminal.address, 7);
        assert_eq!(attachment.wait().await.exit_code(), Some(7));
        assert_eq!(watching.wait().await.exit_code(), Some(7));
    }
}
