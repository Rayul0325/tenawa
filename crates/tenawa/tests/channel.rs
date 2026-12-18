#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The channel, from the service to the bridge: what `tenawa mcp --channel
//! <name>` does with the alerts of a `channel` target, the confirmation that
//! each hand-over needs, and the places where the channel is not switched on.
//!
//! Two kinds of test. The waits and retries run in the library with a paused
//! clock (the limits are 25 s and 10 s, and the alerts' own retries are
//! minutes). The rest run the real `tenawa` binary, as a service and as a
//! bridge, in an isolated engine space.

mod common;

use common::{PATIENCE, Service, cli_json, eventually, tenawa, write_settings};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tenawa::assemble::{Inputs, JoinedTo, Link, assemble};
use tenawa::channel::Ops;
use tenawa::job::Shutdown;
use tenawa::meeting::{Meeting, OP_CHANNEL_ACK, OP_CHANNEL_NEXT, ops as meeting_ops};
use tenawa::upkeep::Log;
use tenawa_agents::AgentSet;
use tenawa_alerts::{NoJournal, Senders, TerminalSender, Watcher, WebhookRequest, WebhookSender};
use tenawa_core::names::Dirs;
use tenawa_engine::fake::FakeEngine;
use tenawa_engine::{Engine, EngineConfig, EngineExt, EngineStart, RunRequest};
use tenawa_link::{Packet, Transport, TransportError};
use tenawa_store::chrono::{DateTime, Utc};
use tenawa_store::{AlertKind, DeliveryError, Mark, NewTarget, Store, TargetKind};
use tenawa_testkit::EngineSpace;
use tenawa_testkit::agent::{Report, TestAgent};
use tenawa_tools::{BoxFuture, Caller, ManualClock, SystemClock, ToolContext};

const HOST: &str = "studio";
const START: &str = "2026-03-01T10:00:00Z";
const URGENT: [AlertKind; 2] = [AlertKind::NeedsYou, AlertKind::Error];

fn permission() -> Value {
    json!({"state": "blocked", "kind": "permission", "msg": "wants to run a command"})
}

// ---- in the library, over a paused clock ------------------------------------

/// A webhook and a terminal that are never used.
struct Unused;

impl WebhookSender for Unused {
    fn post(&self, _request: WebhookRequest) -> BoxFuture<'_, Result<(), DeliveryError>> {
        Box::pin(async { Err(DeliveryError::Failed) })
    }
}

impl TerminalSender for Unused {
    fn type_into<'a>(
        &'a self,
        _host: &'a str,
        _session: &'a str,
        _text: &'a str,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async { Err(DeliveryError::Failed) })
    }
}

/// Scratch folders that are gone with the test.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let path = std::env::temp_dir().join(format!("tenawa-channel-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }

    fn dirs(&self) -> Dirs {
        Dirs { config: self.0.join("config"), data: self.0.join("data") }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
}

/// The watcher of the service, with the real meeting as its channel sender,
/// over the in-memory engine and a clock the test moves.
struct Bench {
    engine: FakeEngine,
    store: Store,
    clock: Arc<ManualClock>,
    meeting: Arc<Meeting>,
    ops: Arc<Ops>,
    watcher: Watcher,
    _scratch: Scratch,
}

impl Bench {
    fn new(name: &str) -> Bench {
        let scratch = Scratch::new(name);
        let store = Store::open(&scratch.dirs()).unwrap();
        let engine = FakeEngine::new();
        let clock = Arc::new(ManualClock::new(at(START)));
        let shared: Arc<dyn Engine> = Arc::new(engine.clone());
        let context = ToolContext::new(shared, store.clone(), AgentSet::builtin(), HOST, clock.clone());
        let meeting = Arc::new(Meeting::new(scratch.0.join("engine.sock")));
        let senders =
            Senders { webhook: Arc::new(Unused), terminal: Arc::new(Unused), channel: meeting.clone() };
        let watcher = Watcher::new(context, senders, Arc::new(NoJournal));
        let ops = Arc::new(Ops::new(meeting_ops(Some(meeting.clone()))));
        Bench { engine, store, clock, meeting, ops, watcher, _scratch: scratch }
    }

    /// Register a name as a `channel` target.
    fn channel(&self, name: &str) -> String {
        let new = NewTarget {
            kind: TargetKind::Channel,
            value: name.to_string(),
            kinds: URGENT.into_iter().collect(),
            key: None,
            added_by: "cli".to_string(),
        };
        let now = at(START);
        self.store.add_alert_target(new, now).unwrap().0.target_id
    }

    /// A terminal running an agent that reports `state`.
    fn agent(&self, name: &str, state: &str) -> String {
        let address = self.engine.add_terminal(json!({
            "name": name, "cwd": format!("/work/{name}"), "title": format!("{name} title"),
            "foreground": {"name": "claude", "argv": ["claude"], "cwd": format!("/work/{name}"), "pid": 7}
        }));
        self.engine.set_status(&address, Some(json!({"state": state})));
        address
    }

    /// Look at the engine and do everything that follows from it.
    async fn look(&mut self) {
        self.watcher.look().await;
        self.watcher.settle().await;
    }

    /// Move the clock second by second, looking each time.
    async fn pass(&mut self, seconds: u64) {
        for _ in 0..seconds {
            self.clock.advance(Duration::from_secs(1));
            self.look().await;
        }
    }

    fn target(&self, target_id: &str) -> tenawa_store::AlertTarget {
        let all = self.store.alert_targets().unwrap();
        all.into_iter().find(|target| target.target_id == target_id).unwrap()
    }

    /// A bridge: it asks for the next text under `desk`, and when one comes
    /// it acknowledges it, or (`dies`) leaves without a word. The text.
    fn bridge(&self, dies: bool) -> tokio::task::JoinHandle<Option<String>> {
        let ops = self.ops.clone();
        tokio::spawn(async move { ask_for_text(&ops, "desk", dies).await })
    }
}

async fn ask(ops: &Ops, op: &str, params: Value) -> Value {
    serde_json::from_str(&ops.answer(&json!({"op": op, "params": params}).to_string()).await).unwrap()
}

/// One bridge's turn: ask, and say that the text was written unless it dies.
async fn ask_for_text(ops: &Ops, name: &str, dies: bool) -> Option<String> {
    let answer = ask(ops, OP_CHANNEL_NEXT, json!({"name": name})).await;
    if answer["result"]["state"] != "alert" {
        return None;
    }
    if !dies {
        let acknowledged = ask(ops, OP_CHANNEL_ACK, json!({"id": answer["result"]["id"]})).await;
        assert_eq!(acknowledged["result"]["acknowledged"], true, "{acknowledged}");
    }
    answer["result"]["text"].as_str().map(str::to_string)
}

#[tokio::test(start_paused = true)]
async fn a_bridge_that_takes_the_alert_and_dies_without_acknowledging_leaves_a_timeout_and_the_alert_is_tried_again()
 {
    let mut bench = Bench::new("dies");
    let target = bench.channel("desk");
    let session = bench.agent("api", "working");
    bench.look().await;
    let dying = bench.bridge(true);
    tokio::task::yield_now().await;

    // The session starts to wait: the text is taken by the bridge, which
    // never says that it wrote it. The delivery gives up after its limit.
    let before = tokio::time::Instant::now();
    bench.engine.set_status(&session, Some(permission()));
    bench.look().await;
    assert_eq!(
        before.elapsed(),
        Duration::from_secs(10),
        "the delivery waited for its acknowledgement and no longer"
    );
    let first = dying.await.unwrap().expect("the dying bridge was handed the text");
    assert_eq!(
        first,
        format!("[tenawa alert] needs you (permission) · api · {HOST}/{session}: wants to run a command")
    );
    let listed = bench.target(&target);
    assert_eq!((listed.last_ok_at, listed.last_error), (None, Some(DeliveryError::Timeout)));

    // A bridge that lives takes its place; the alert is tried again by its
    // own rules, and the same text comes (it was not lost).
    let living = bench.bridge(false);
    tokio::task::yield_now().await;
    bench.pass(20).await;
    assert_eq!(living.await.unwrap(), Some(first), "the same alert, tried again");
    let listed = bench.target(&target);
    assert_eq!(listed.last_error, None);
    assert!(listed.last_ok_at.is_some(), "written, so a success");
    assert_eq!(bench.store.alerts_after(0, 100).unwrap().len(), 1, "one alert in the ledger, tried twice");
}

#[tokio::test(start_paused = true)]
async fn four_sessions_that_wait_in_the_same_look_are_all_written_to_an_attached_bridge_at_once() {
    let mut bench = Bench::new("four");
    let target = bench.channel("desk");
    let sessions: Vec<String> =
        ["a", "b", "c", "d"].iter().map(|name| bench.agent(name, "working")).collect();
    bench.look().await;
    // A bridge that is attached and healthy: it asks, writes, acknowledges, asks again.
    let writing = {
        let ops = bench.ops.clone();
        tokio::spawn(async move {
            let mut written = Vec::new();
            while written.len() < 4 {
                match ask_for_text(&ops, "desk", false).await {
                    Some(text) => written.push((text, tokio::time::Instant::now())),
                    None => break,
                }
            }
            written
        })
    };
    tokio::task::yield_now().await;
    let before = tokio::time::Instant::now();
    for session in &sessions {
        bench.engine.set_status(session, Some(permission()));
    }
    bench.look().await;
    let written = writing.await.unwrap();
    assert_eq!(written.len(), 4, "{written:?}");
    assert!(written.iter().all(|(_, at)| at.duration_since(before) < Duration::from_secs(1)), "{written:?}");
    let mut names: Vec<char> =
        written.iter().map(|(text, _)| text.split(" · ").nth(1).unwrap().chars().next().unwrap()).collect();
    names.sort_unstable();
    assert_eq!(names, ['a', 'b', 'c', 'd'], "each session once");
    let listed = bench.target(&target);
    assert_eq!((listed.last_error, listed.last_ok_at.is_some()), (None, true));
    assert_eq!(bench.store.alerts_after(0, 100).unwrap().len(), 4);
}

#[tokio::test(start_paused = true)]
async fn no_bridge_waiting_is_unreachable_for_every_try_and_nothing_is_kept_for_a_bridge_that_comes() {
    let mut bench = Bench::new("none");
    let target = bench.channel("desk");
    let session = bench.agent("api", "working");
    bench.look().await;
    bench.engine.set_status(&session, Some(permission()));
    bench.look().await;
    let listed = bench.target(&target);
    assert_eq!((listed.last_ok_at, listed.last_error), (None, Some(DeliveryError::Unreachable)));
    assert!(!bench.meeting.waits_under("desk"));

    // A bridge that comes later is not given the text of before: it waits
    // until the alert is tried again and then it is the text of that try.
    let bridge = bench.bridge(false);
    tokio::task::yield_now().await;
    assert!(!bridge.is_finished(), "handed something that was kept for it");
    bench.pass(20).await;
    assert!(bridge.await.unwrap().is_some());
    assert_eq!(bench.target(&target).last_error, None);
}

#[tokio::test(start_paused = true)]
async fn an_alert_about_a_session_hidden_before_the_hand_over_is_not_handed_over() {
    let mut bench = Bench::new("hidden");
    let target = bench.channel("desk");
    let hidden = bench.agent("payroll", "working");
    let other = bench.agent("web", "working");
    bench.look().await;
    // Born while nothing waits: tried, unreachable, to be tried again.
    bench.engine.set_status(&hidden, Some(permission()));
    bench.look().await;
    assert_eq!(bench.target(&target).last_error, Some(DeliveryError::Unreachable));
    // Hidden before the next try, and then a bridge waits.
    bench.store.set_mark(Mark::Hidden, &hidden).unwrap();
    let bridge = bench.bridge(false);
    tokio::task::yield_now().await;
    bench.pass(600).await;
    assert!(!bridge.is_finished(), "something about the hidden session was handed over");
    assert_eq!(bench.target(&target).last_ok_at, None);

    // A session that is not hidden is handed over as ever, and nothing of the other.
    bench.engine.set_status(&other, Some(permission()));
    bench.pass(2).await;
    let text = bridge.await.unwrap().expect("the visible session's alert was handed over");
    assert!(text.contains("web") && !text.contains("payroll"), "{text}");
}

/// Let what the runtime has ready run, a few times over.
async fn settle_tasks() {
    for _ in 0..5 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn an_alert_standing_in_line_for_a_bridge_is_not_handed_over_once_its_session_is_hidden() {
    let mut bench = Bench::new("line");
    bench.channel("desk");
    let hidden = bench.agent("payroll", "working");
    let other = bench.agent("web", "working");
    bench.look().await;

    // A bridge is attached: its ask ended with nothing, and it has not asked
    // again yet. (Not `Bench::look`: that waits for every delivery to end,
    // and the one standing in line would end by itself.)
    assert_eq!(bench.bridge(false).await.unwrap(), None, "nothing came in its 25 s");
    bench.engine.set_status(&hidden, Some(permission()));
    bench.watcher.look().await;
    bench.watcher.act().await;
    settle_tasks().await;

    // Hidden while the alert stands in line behind the bridge's next ask.
    bench.store.set_mark(Mark::Hidden, &hidden).unwrap();
    bench.watcher.look().await;
    bench.watcher.act().await;
    settle_tasks().await;

    // The bridge asks again: whatever stood in line for it is handed over
    // now. Nothing is, and nothing is, however far the clock goes.
    let mut asked = bench.bridge(false);
    let early = tokio::time::timeout(Duration::from_secs(20), &mut asked).await;
    assert!(early.is_err(), "the bridge was handed something about the hidden session: {early:?}");
    assert_eq!(asked.await.unwrap(), None, "and nothing came in its 25 s either");
    for _ in 0..40 {
        bench.clock.advance(Duration::from_secs(20));
        bench.watcher.look().await;
        bench.watcher.act().await;
        settle_tasks().await;
    }

    // A session that is not hidden is handed over as ever, and nothing of the other.
    let waiting = bench.bridge(false);
    settle_tasks().await;
    bench.engine.set_status(&other, Some(permission()));
    bench.watcher.look().await;
    bench.watcher.act().await;
    let text = waiting.await.unwrap().expect("the visible session's alert was handed over");
    assert!(text.contains("web") && !text.contains("payroll"), "{text}");
}

#[tokio::test(start_paused = true)]
async fn a_second_bridge_with_the_same_name_is_refused_and_gets_the_name_when_the_first_is_gone() {
    let bench = Bench::new("second");
    let ask_next = |name: &'static str| {
        let ops = bench.ops.clone();
        tokio::spawn(async move { ask(&ops, OP_CHANNEL_NEXT, json!({"name": name})).await })
    };
    let first = ask_next("desk");
    tokio::task::yield_now().await;
    // Refused while the first one waits, at once and as an answer, not an error.
    let second = ask(&bench.ops, OP_CHANNEL_NEXT, json!({"name": "desk"})).await;
    assert_eq!(second, json!({"ok": true, "result": {"state": "taken"}}));
    // Another name is no matter.
    let other = ask_next("other");
    tokio::task::yield_now().await;
    assert!(!other.is_finished());
    assert!(bench.meeting.waits_under("other"));

    // The first one's wait runs out (its bridge is gone): the name is free,
    // and the bridge that asks next gets it.
    tokio::time::sleep(Duration::from_secs(24)).await;
    assert!(!first.is_finished(), "the wait ended before 25 seconds");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(first.await.unwrap()["result"]["state"], "nothing");
    let again = ask_next("desk");
    tokio::task::yield_now().await;
    assert!(!again.is_finished(), "refused again");
    assert!(bench.meeting.waits_under("desk"));
    again.abort();
    other.abort();
}

// ---- the places where the channel is not on ---------------------------------

/// A line that leads nowhere, for a computer that is joined to nobody.
struct NoLine;

impl Transport for NoLine {
    fn carry(&self, _packet: Packet, _limit: Duration) -> BoxFuture<'_, Result<Value, TransportError>> {
        Box::pin(async { Err(TransportError::Unreachable) })
    }
}

fn inputs(scratch: &Scratch, store: Store, joined: Option<JoinedTo>, meeting: Arc<Meeting>) -> Inputs {
    Inputs {
        engine: Arc::new(FakeEngine::new()),
        engine_config: EngineConfig {
            socket: scratch.0.join("engine.sock"),
            program: PathBuf::from("hc"),
            login_shell: PathBuf::from("/bin/sh"),
            env: Default::default(),
            start: EngineStart::External,
        },
        store,
        agents: AgentSet::builtin().into(),
        host: HOST.to_string(),
        home: None,
        senders: Senders {
            webhook: Arc::new(Unused),
            terminal: Arc::new(Unused),
            channel: Arc::new(tenawa_alerts::NoBridge),
        },
        meeting,
        joined,
        hub: None,
        clock: Arc::new(SystemClock),
        pid: 7,
        log: Log::to(std::io::sink(), Arc::new(SystemClock)),
    }
}

#[tokio::test(start_paused = true)]
async fn on_a_joined_computer_no_bridge_is_served_and_on_the_main_computer_an_alert_reaches_one() {
    let scratch = Scratch::new("assembly");
    let store = Store::open(&scratch.dirs()).unwrap();
    let (_trigger, shutdown) = Shutdown::new();

    // Joined to a main computer: every bridge is refused, the probe included.
    let meeting = Arc::new(Meeting::new(scratch.0.join("engine.sock")));
    let joined = JoinedTo { transport: Arc::new(NoLine), key: tenawa_store::Secret::new("tnw_join_key") };
    let assembly =
        assemble(inputs(&scratch, store.clone(), Some(joined), meeting.clone()), &shutdown).unwrap();
    assert!(matches!(assembly.link, Link::Member(_)));
    let ops = Ops::new(assembly.ops);
    for probe in [true, false] {
        let answer = ask(&ops, OP_CHANNEL_NEXT, json!({"name": "desk", "probe": probe})).await;
        assert_eq!(answer, json!({"ok": true, "result": {"state": "refused", "why": "joined"}}), "{probe}");
    }
    assert!(!meeting.waits_under("desk"));

    // The main computer: the probe finds nothing against a bridge, and the
    // test message of a `channel` target is handed to the bridge that waits.
    let assembly = assemble(inputs(&scratch, store, None, meeting.clone()), &shutdown).unwrap();
    assert!(matches!(assembly.link, Link::Main(_)));
    let ops = Arc::new(Ops::new(assembly.ops));
    let ready = ask(&ops, OP_CHANNEL_NEXT, json!({"name": "desk", "probe": true})).await;
    assert_eq!(ready, json!({"ok": true, "result": {"state": "ready"}}));
    let dispatcher = assembly.dispatcher;
    let added = dispatcher
        .call(&Caller::cli(), "alert_targets", json!({"action": "add", "kind": "channel", "value": "desk"}))
        .await
        .unwrap();
    let target_id = added["target"]["target_id"].as_str().unwrap().to_string();
    let tested = |dispatcher: tenawa_tools::Dispatcher, target_id: String| async move {
        dispatcher
            .call(&Caller::cli(), "alert_targets", json!({"action": "test", "target_id": target_id}))
            .await
            .unwrap()
    };
    let nobody = tested(dispatcher.clone(), target_id.clone()).await;
    assert_eq!((&nobody["ok"], &nobody["error"]), (&json!(false), &json!("unreachable")), "{nobody}");
    let bridge = {
        let ops = ops.clone();
        tokio::spawn(async move { ask_for_text(&ops, "desk", false).await })
    };
    tokio::task::yield_now().await;
    let reached = tested(dispatcher, target_id).await;
    assert_eq!(reached["ok"], true, "{reached}");
    let text = bridge.await.unwrap().unwrap();
    assert!(text.starts_with("[tenawa test]"), "{text}");
}

// ---- the real binary ---------------------------------------------------------

/// `tenawa mcp ...` as a child process: the client side of its protocol, and
/// everything it said that was no answer.
struct McpChild {
    child: Child,
    stdin: Option<ChildStdin>,
    messages: Receiver<Value>,
    stderr: PathBuf,
    next_id: u64,
    said: Vec<Value>,
}

impl McpChild {
    /// Start `tenawa mcp <args>` in the space, with these variables added.
    fn start(space: &EngineSpace, args: &[&str], env: &[(&str, &str)]) -> McpChild {
        static STARTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = STARTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let stderr = space.root().join(format!("mcp-{n}.err"));
        let mut child = tenawa(space)
            .arg("mcp")
            .args(args)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(&stderr).unwrap())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (sender, messages) = channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { return };
                let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
                if sender.send(message).is_err() {
                    return;
                }
            }
        });
        McpChild { child, stdin, messages, stderr, next_id: 0, said: Vec::new() }
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(format!("{message}\n").as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    fn receive(&mut self, within: Duration) -> Option<Value> {
        match self.messages.recv_timeout(within) {
            Ok(message) => Some(message),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => panic!("`tenawa mcp` left\n{}", self.stderr()),
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let started = Instant::now();
        loop {
            let left = PATIENCE.checked_sub(started.elapsed()).expect("no answer from `tenawa mcp`");
            let message = self.receive(left).expect("no answer from `tenawa mcp`");
            if message["id"] == json!(id) {
                return message;
            }
            self.said.push(message);
        }
    }

    /// The greeting as the Claude Code of the trial said it (an `initialize`
    /// of the revision 2025-11-25): the answer.
    fn greet(&mut self) -> Value {
        let answer = self.request(
            "initialize",
            json!({"protocolVersion": "2025-11-25", "capabilities": {},
                "clientInfo": {"name": "tenawa-test", "version": "0"}}),
        );
        self.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        assert_eq!(answer["result"]["serverInfo"]["name"], "tenawa", "{answer}");
        answer
    }

    /// The next channel event, within the patience of a test.
    fn event(&mut self) -> Value {
        let started = Instant::now();
        loop {
            let left = PATIENCE.checked_sub(started.elapsed()).unwrap_or_else(|| {
                panic!("no channel event within {PATIENCE:?}; said {:?}\n{}", self.said, self.stderr())
            });
            if let Some(message) = self.receive(left) {
                if message["method"] == "notifications/claude/channel" {
                    return message;
                }
                self.said.push(message);
            }
        }
    }

    /// Everything the child said so far, answers not counted, after waiting
    /// a moment for more.
    fn silence(&mut self, wait: Duration) -> Vec<Value> {
        while let Some(message) = self.receive(wait) {
            self.said.push(message);
        }
        self.said.clone()
    }

    fn stderr(&self) -> String {
        std::fs::read_to_string(&self.stderr).unwrap_or_default()
    }

    fn capabilities(greeting: &Value) -> Value {
        greeting["result"]["capabilities"].clone()
    }
}

impl Drop for McpChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn tool(space: &EngineSpace, words: &[&str]) -> Value {
    let (code, answer) = cli_json(space, words);
    assert_eq!(code, 0, "{words:?}: {answer}");
    answer
}

fn add_channel(space: &EngineSpace, name: &str) -> String {
    let added = tool(space, &["alert_targets", "--action", "add", "--kind", "channel", "--value", name]);
    added["target"]["target_id"].as_str().unwrap().to_string()
}

fn test_message(space: &EngineSpace, target_id: &str) -> Value {
    tool(space, &["alert_targets", "--action", "test", "--target-id", target_id])
}

fn record(space: &EngineSpace, target_id: &str) -> Value {
    let listed = tool(space, &["alert_targets", "--action", "list"]);
    let targets = listed["targets"].as_array().unwrap();
    targets.iter().find(|target| target["target_id"] == json!(target_id)).cloned().unwrap()
}

/// Retry every second, so that a test does not wait out the minutes of the usual wait.
const QUICK_RETRIES: &str = "[alerts]\nretry_start_s = 1\nretry_cap_s = 2\n";

/// A session whose program reports its status the way an agent does.
async fn driven_session(space: &EngineSpace, agent: &TestAgent, name: &str) -> String {
    let mut request = RunRequest::new(agent.argv());
    request.env = space.terminal_env();
    request.cwd = Some(space.home().display().to_string());
    request.no_parent = true;
    request.name = Some(name.to_string());
    common::engine(space).run(&request).await.unwrap().address.clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_waits_makes_a_real_bridge_write_the_event_and_acknowledge_it() {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, QUICK_RETRIES);
    let _service = Service::start(&space);
    let target_id = add_channel(&space, "desk");
    let mut bridge = McpChild::start(&space, &["--channel", "desk"], &[]);
    let greeting = bridge.greet();
    assert_eq!(
        McpChild::capabilities(&greeting),
        json!({"experimental": {"claude/channel": {}}, "tools": {}}),
        "{greeting}"
    );
    assert_eq!(greeting["result"]["protocolVersion"], "2025-11-25");

    // A test message first: it is handed over as the same kind of event, and
    // the target says that it was written once the bridge confirmed it.
    let sent = eventually("the bridge to wait at the service", || {
        let sent = test_message(&space, &target_id);
        (sent["ok"] == true).then_some(sent)
    });
    assert_eq!(sent["ok"], true);
    let event = bridge.event();
    assert_eq!(event["params"]["meta"], json!({"origin": "tenawa"}));
    assert!(event["params"]["content"].as_str().unwrap().starts_with("[tenawa test]"), "{event}");

    // A session starts to wait for an answer.
    let agent = TestAgent::in_space(&space).unwrap();
    let address = driven_session(&space, &agent, "driven").await;
    agent.report(&Report::working()).unwrap();
    eventually("the engine to know the session works", || {
        let seen = row_state(&space, &address);
        (seen.as_deref() == Some("working")).then_some(())
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    agent.report(&Report::blocked("permission")).unwrap();
    let event = bridge.event();
    let content = event["params"]["content"].as_str().unwrap();
    assert!(
        content.starts_with("[tenawa alert] needs you (permission) · driven · ")
            && content.contains(&address),
        "{content}"
    );
    assert!(!content.contains('\n'), "one alert, one line: {content}");
    let wrote = eventually("the delivery to be written down as a success", || {
        let now = record(&space, &target_id);
        (now["last_error"] == Value::Null && now["last_ok_at"].is_string()).then_some(now)
    });
    assert_eq!(wrote["last_error"], Value::Null, "{wrote}");
    // One alert in the ledger, and nothing more said than the answers and the events.
    let news = tool(&space, &["whats_new"]);
    assert_eq!(news["alerts"].as_array().unwrap().len(), 1, "{news}");
}

fn row_state(space: &EngineSpace, address: &str) -> Option<String> {
    let overview = tool(space, &["overview", "--scope", "all"]);
    let rows = overview["sessions"].as_array().unwrap();
    let row = rows.iter().find(|row| row["id"] == json!(address))?;
    row["state"].as_str().map(str::to_string)
}

fn data_files(space: &EngineSpace) -> BTreeSet<String> {
    std::fs::read_dir(space.data_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn without_the_option_nothing_is_declared_or_written_and_with_no_bridge_waiting_a_delivery_is_unreachable_and_stores_nothing()
 {
    let space = EngineSpace::start().unwrap();
    let _service = Service::start(&space);
    let target_id = add_channel(&space, "desk");
    // No `--channel`: the declaration is what it always was, and the tools work.
    let mut plain = McpChild::start(&space, &[], &[]);
    let greeting = plain.greet();
    assert_eq!(McpChild::capabilities(&greeting), json!({"tools": {}}), "{greeting}");
    assert_eq!(plain.request("tools/list", json!({}))["result"]["tools"].as_array().unwrap().len(), 21);

    // Nothing waits under the name: a test message is `unreachable`.
    let before = data_files(&space);
    let sent = test_message(&space, &target_id);
    assert_eq!((&sent["ok"], &sent["error"]), (&json!(false), &json!("unreachable")), "{sent}");
    assert_eq!(data_files(&space), before, "something was stored for a text nobody took");
    // The server without the option wrote nothing but its answers.
    assert_eq!(plain.silence(Duration::from_millis(500)), Vec::<Value>::new());
    assert_eq!(plain.stderr(), "");
}

#[test]
fn a_bridge_inside_the_engine_is_not_a_channel_also_when_its_socket_is_written_as_another_path() {
    let space = EngineSpace::start().unwrap();
    let _service = Service::start(&space);
    let target_id = add_channel(&space, "desk");
    let socket = space.socket_path();
    let folder = socket.parent().unwrap();
    let alias = space.root().join("alias");
    std::os::unix::fs::symlink(folder, &alias).unwrap();
    let file = socket.file_name().unwrap();
    let dotted = folder.join("..").join(folder.file_name().unwrap()).join(file);
    let spellings = [socket.clone(), dotted, alias.join(file)];
    for spelling in spellings {
        let spelling = spelling.display().to_string();
        let mut bridge = McpChild::start(
            &space,
            &["--channel", "desk"],
            &[("HC_TERMINAL_ID", "t1"), ("HC_TERMINAL_SOCKET", &spelling)],
        );
        let greeting = bridge.greet();
        assert_eq!(McpChild::capabilities(&greeting), json!({"tools": {}}), "{spelling}: {greeting}");
        let said = bridge.stderr();
        assert!(said.contains("inside the engine") && said.contains("terminal target"), "{spelling}: {said}");
        // The tools work as always.
        assert_eq!(bridge.request("tools/list", json!({}))["result"]["tools"].as_array().unwrap().len(), 21);
        // And nothing waits at the service under the name.
        let sent = test_message(&space, &target_id);
        assert_eq!(sent["error"], "unreachable", "{spelling}: {sent}");
    }
}

#[test]
fn a_terminal_of_another_engine_is_outside_and_one_that_cannot_be_found_is_not_enabled() {
    let space = EngineSpace::start().unwrap();
    let _service = Service::start(&space);
    let target_id = add_channel(&space, "desk");
    // The socket of some other engine: it exists, and it is not this one's.
    let other = space.root().join("other-engine.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&other).unwrap();
    let theirs = other.display().to_string();
    let mut outside = McpChild::start(
        &space,
        &["--channel", "desk"],
        &[("HC_TERMINAL_ID", "t1"), ("HC_TERMINAL_SOCKET", &theirs)],
    );
    let greeting = outside.greet();
    assert_eq!(
        McpChild::capabilities(&greeting),
        json!({"experimental": {"claude/channel": {}}, "tools": {}}),
        "{greeting}"
    );
    let sent = eventually("the bridge of the other engine's terminal to wait", || {
        let sent = test_message(&space, &target_id);
        (sent["ok"] == true).then_some(sent)
    });
    assert_eq!(sent["ok"], true);
    drop(outside);

    // A stale environment: the socket of its terminal is gone.
    let gone = space.root().join("gone.sock").display().to_string();
    let mut stale = McpChild::start(
        &space,
        &["--channel", "desk"],
        &[("HC_TERMINAL_ID", "t1"), ("HC_TERMINAL_SOCKET", &gone)],
    );
    let greeting = stale.greet();
    assert_eq!(McpChild::capabilities(&greeting), json!({"tools": {}}), "{greeting}");
    assert!(stale.stderr().contains("cannot be found"), "{}", stale.stderr());
}

#[test]
fn the_bridge_attaches_again_after_the_service_is_started_anew() {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, QUICK_RETRIES);
    let mut service = Service::start(&space);
    let target_id = add_channel(&space, "desk");
    let mut bridge = McpChild::start(&space, &["--channel", "desk"], &[]);
    bridge.greet();
    eventually("the bridge to wait at the service", || {
        (test_message(&space, &target_id)["ok"] == true).then_some(())
    });
    let _ = bridge.event();

    // The service goes away and a new one comes: the bridge asks again by itself.
    service.stop();
    drop(service);
    let _service = Service::start(&space);
    eventually("the bridge to wait at the new service", || {
        (test_message(&space, &target_id)["ok"] == true).then_some(())
    });
    let event = bridge.event();
    assert!(event["params"]["content"].as_str().unwrap().starts_with("[tenawa test]"), "{event}");
}

/// What stands in for a service on a joined computer: it answers the inside
/// channel as that service does, with the table of a computer that has no meeting.
fn stand_in_for_a_joined_service(space: &EngineSpace) -> thread::JoinHandle<()> {
    stand_in_service(space, meeting_ops(None))
}

/// What stands in for a service that answers the inside channel with `table`.
fn stand_in_service(space: &EngineSpace, table: Vec<tenawa::channel::Op>) -> thread::JoinHandle<()> {
    let socket = space.data_dir().join("service.sock");
    let _ = std::fs::remove_file(&socket);
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let ops = Arc::new(Mutex::new(Ops::new(table)));
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        for stream in listener.incoming().flatten() {
            let ops = ops.lock().unwrap().clone();
            let mut writer = stream.try_clone().unwrap();
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                let answer = runtime.block_on(ops.answer(&line));
                if writer.write_all(format!("{answer}\n").as_bytes()).is_err() {
                    break;
                }
            }
        }
    })
}

#[test]
fn on_a_joined_computer_the_option_does_not_switch_the_channel_on_and_says_why() {
    let space = EngineSpace::new().unwrap();
    std::fs::create_dir_all(space.data_dir()).unwrap();
    let _service = stand_in_for_a_joined_service(&space);
    let mut bridge = McpChild::start(&space, &["--channel", "desk"], &[]);
    let greeting = bridge.greet();
    assert_eq!(McpChild::capabilities(&greeting), json!({"tools": {}}), "{greeting}");
    let said = bridge.stderr();
    assert!(said.contains("joined to a main computer"), "{said}");
    assert_eq!(bridge.silence(Duration::from_millis(300)), Vec::<Value>::new());
}

#[test]
fn a_service_of_an_older_version_leaves_the_channel_off_with_one_line_and_the_tools_work() {
    let space = EngineSpace::new().unwrap();
    std::fs::create_dir_all(space.data_dir()).unwrap();
    // An earlier version of the service knows no `channel_next`.
    let _service = stand_in_service(&space, Vec::new());
    let mut bridge = McpChild::start(&space, &["--channel", "desk"], &[]);
    let greeting = bridge.greet();
    assert_eq!(McpChild::capabilities(&greeting), json!({"tools": {}}), "{greeting}");
    assert!(bridge.stderr().contains("older version"), "{}", bridge.stderr());
    assert_eq!(bridge.request("tools/list", json!({}))["result"]["tools"].as_array().unwrap().len(), 21);
}

#[test]
fn a_service_with_a_bridge_attached_stops_as_quickly_as_one_without() {
    let space = EngineSpace::start().unwrap();
    let mut service = Service::start(&space);
    let target_id = add_channel(&space, "desk");
    let mut bridge = McpChild::start(&space, &["--channel", "desk"], &[]);
    bridge.greet();
    eventually("the bridge to wait at the service", || {
        (test_message(&space, &target_id)["ok"] == true).then_some(())
    });
    let _ = bridge.event();
    // A wait of the bridge is open now. The service's grace for what is under
    // way is 5 s; the stop must not use it.
    let asked = Instant::now();
    service.stop();
    assert!(
        asked.elapsed() < Duration::from_secs(3),
        "the stop waited for the bridge: {:?}",
        asked.elapsed()
    );
}

#[test]
fn a_name_that_is_no_channel_name_is_a_usage_error() {
    let space = EngineSpace::new().unwrap();
    for name in ["", "not a name", "-x", &"a".repeat(33)] {
        let output = tenawa(&space)
            .args(["mcp".to_string(), format!("--channel={name}")])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{name:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("name of a channel"), "{name:?}");
        assert!(output.stdout.is_empty());
    }
}
