//! Shared test helpers: a watcher over the in-memory engine with a store in
//! a scratch folder, a clock that only moves when told to, fake receivers,
//! and a local HTTP receiver for the real webhook sender.
#![allow(dead_code)]

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tenawa_agents::AgentSet;
use tenawa_alerts::{
    ChannelSender, EngineTerminalSender, Journal, Senders, TerminalSender, Watcher, WebhookRequest,
    WebhookSender,
};
use tenawa_core::Level;
use tenawa_core::names::Dirs;
use tenawa_engine::Engine;
use tenawa_engine::fake::FakeEngine;
use tenawa_store::chrono::{DateTime, Utc};
use tenawa_store::{Alert, AlertKind, AlertTarget, DeliveryError, NewTarget, Secret, Store, TargetKind};
use tenawa_tools::{BoxFuture, Caller, ManualClock, ToolContext};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// When every test clock starts.
pub const START: &str = "2026-03-01T10:00:00Z";
/// This computer's host name in tests.
pub const HOST: &str = "studio";
/// A webhook key no output may ever hold.
pub const KEY: &str = "whk_live_4c1d9e7a55";
/// A webhook address whose path is a secret of its own.
pub const ADDRESS: &str = "https://hooks.example.com/services/T000/path-token-9f3k";

pub const ALL: [AlertKind; 4] = [AlertKind::NeedsYou, AlertKind::Error, AlertKind::Done, AlertKind::Exited];
pub const URGENT: [AlertKind; 2] = [AlertKind::NeedsYou, AlertKind::Error];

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
        let root = std::env::temp_dir().join(format!("tenawa-alerts-test-{}-{unique}", std::process::id()));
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

/// A webhook receiver that is no network: it keeps what it was handed and
/// answers as the test says.
#[derive(Default)]
pub struct FakeWebhooks {
    pub got: Mutex<Vec<WebhookRequest>>,
    /// Addresses that fail, and how.
    pub failing: Mutex<BTreeMap<String, DeliveryError>>,
}

impl FakeWebhooks {
    pub fn fail(&self, url: &str, error: DeliveryError) {
        self.failing.lock().unwrap().insert(url.to_string(), error);
    }

    pub fn recover(&self) {
        self.failing.lock().unwrap().clear();
    }

    pub fn requests(&self) -> Vec<WebhookRequest> {
        self.got.lock().unwrap().clone()
    }

    pub fn bodies(&self) -> Vec<Value> {
        self.requests().into_iter().map(|request| request.body).collect()
    }

    pub fn count(&self) -> usize {
        self.got.lock().unwrap().len()
    }

    /// The `seq` of the alerts of every message, in the order they came.
    pub fn seqs(&self) -> Vec<Vec<u64>> {
        self.bodies()
            .iter()
            .map(|body| {
                body["alerts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|alert| alert["seq"].as_u64().unwrap())
                    .collect()
            })
            .collect()
    }
}

impl WebhookSender for FakeWebhooks {
    fn post(&self, request: WebhookRequest) -> BoxFuture<'_, Result<(), DeliveryError>> {
        Box::pin(async move {
            let outcome = match self.failing.lock().unwrap().get(&request.url) {
                Some(error) => Err(*error),
                None => Ok(()),
            };
            self.got.lock().unwrap().push(request);
            outcome
        })
    }
}

/// A terminal sender that only keeps what it was asked to type.
#[derive(Default)]
pub struct FakeTerminals {
    pub typed: Mutex<Vec<(String, String, String)>>,
    pub failing: Mutex<Option<DeliveryError>>,
}

impl TerminalSender for FakeTerminals {
    fn type_into<'a>(
        &'a self,
        host: &'a str,
        session: &'a str,
        text: &'a str,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move {
            self.typed.lock().unwrap().push((host.to_string(), session.to_string(), text.to_string()));
            match *self.failing.lock().unwrap() {
                Some(error) => Err(error),
                None => Ok(()),
            }
        })
    }
}

/// What stands in for whatever waits under channel names: it keeps what it
/// was handed, `(name, text)`, and answers as the test says.
#[derive(Default)]
pub struct FakeChannels {
    pub handed: Mutex<Vec<(String, String)>>,
    pub failing: Mutex<Option<DeliveryError>>,
}

impl FakeChannels {
    pub fn fail(&self, error: DeliveryError) {
        *self.failing.lock().unwrap() = Some(error);
    }

    pub fn recover(&self) {
        *self.failing.lock().unwrap() = None;
    }

    pub fn handed(&self) -> Vec<(String, String)> {
        self.handed.lock().unwrap().clone()
    }
}

impl ChannelSender for FakeChannels {
    fn hand_over<'a>(&'a self, name: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move {
            self.handed.lock().unwrap().push((name.to_string(), text.to_string()));
            match *self.failing.lock().unwrap() {
                Some(error) => Err(error),
                None => Ok(()),
            }
        })
    }
}

/// A journal that keeps its lines, and which of them it was told as a
/// trouble and as over.
#[derive(Default)]
pub struct Lines {
    lines: Mutex<Vec<String>>,
    troubles: Mutex<Vec<String>>,
    over: Mutex<Vec<String>>,
}

impl Lines {
    /// Every line, troubles included.
    pub fn all(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }

    /// The lines told as a trouble, in the order they were told.
    pub fn troubles(&self) -> Vec<String> {
        self.troubles.lock().unwrap().clone()
    }

    /// The lines told as over, in the order they were told.
    pub fn over(&self) -> Vec<String> {
        self.over.lock().unwrap().clone()
    }
}

impl Journal for Lines {
    fn note(&self, line: &str) {
        self.lines.lock().unwrap().push(line.to_string());
    }

    fn trouble(&self, line: &str) {
        self.troubles.lock().unwrap().push(line.to_string());
        self.note(line);
    }

    fn over(&self, line: &str) {
        self.over.lock().unwrap().push(line.to_string());
    }
}

/// A watcher over the in-memory engine.
pub struct Bench {
    pub engine: FakeEngine,
    pub store: Store,
    pub clock: Arc<ManualClock>,
    pub context: ToolContext,
    pub webhooks: Arc<FakeWebhooks>,
    pub channels: Arc<FakeChannels>,
    pub journal: Arc<Lines>,
    pub senders: Senders,
    pub watcher: Watcher,
    pub scratch: Scratch,
}

impl Bench {
    /// Fake webhooks and fake channels; `terminal` targets are typed into
    /// through the real terminal sender over the in-memory engine.
    pub fn new() -> Bench {
        let scratch = Scratch::new();
        let store = Store::open(&scratch.dirs()).unwrap();
        let engine = FakeEngine::new();
        let clock = Arc::new(ManualClock::new(at(START)));
        let shared: Arc<dyn Engine> = Arc::new(engine.clone());
        let context =
            ToolContext::new(shared.clone(), store.clone(), AgentSet::builtin(), HOST, clock.clone());
        let webhooks = Arc::new(FakeWebhooks::default());
        let channels = Arc::new(FakeChannels::default());
        let journal = Arc::new(Lines::default());
        let senders = Senders {
            webhook: webhooks.clone(),
            terminal: Arc::new(EngineTerminalSender::new(shared, HOST)),
            channel: channels.clone(),
        };
        let watcher = Watcher::new(context.clone(), senders.clone(), journal.clone());
        Bench { engine, store, clock, context, webhooks, channels, journal, senders, watcher, scratch }
    }

    /// A watcher started anew over the same engine and files: a restart.
    pub fn restart(&mut self) {
        self.watcher = Watcher::new(self.context.clone(), self.senders.clone(), self.journal.clone());
    }

    /// Look at the engine and do everything that follows from it.
    pub async fn look(&mut self) {
        self.watcher.look().await;
        self.watcher.settle().await;
    }

    /// Move the clock second by second, looking each time.
    pub async fn pass(&mut self, seconds: u64) {
        for _ in 0..seconds {
            self.clock.advance(Duration::from_secs(1));
            self.look().await;
        }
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

    pub fn status(&self, address: &str, status: Value) {
        self.engine.set_status(address, Some(status));
    }

    pub fn state(&self, address: &str, state: &str) {
        self.status(address, json!({"state": state}));
    }

    /// Register a webhook target the way the store keeps it.
    pub fn webhook(&self, url: &str, kinds: &[AlertKind], key: Option<&str>) -> AlertTarget {
        let new = NewTarget {
            kind: TargetKind::Webhook,
            value: url.to_string(),
            kinds: kinds.iter().copied().collect(),
            key: key.map(Secret::new),
            added_by: "cli".to_string(),
        };
        self.store.add_alert_target(new, self.clock_now()).unwrap().0
    }

    /// Register a session as a `terminal` target.
    pub fn terminal(&self, session: &str, kinds: &[AlertKind]) -> AlertTarget {
        let new = NewTarget {
            kind: TargetKind::Terminal,
            value: session.to_string(),
            kinds: kinds.iter().copied().collect(),
            key: None,
            added_by: "cli".to_string(),
        };
        self.store.add_alert_target(new, self.clock_now()).unwrap().0
    }

    /// Register a name as a `channel` target the way the store keeps it.
    pub fn channel(&self, name: &str, kinds: &[AlertKind]) -> AlertTarget {
        let new = NewTarget {
            kind: TargetKind::Channel,
            value: name.to_string(),
            kinds: kinds.iter().copied().collect(),
            key: None,
            added_by: "cli".to_string(),
        };
        self.store.add_alert_target(new, self.clock_now()).unwrap().0
    }

    pub fn clock_now(&self) -> DateTime<Utc> {
        self.context.now()
    }

    /// The ledger, oldest first.
    pub fn ledger(&self) -> Vec<Alert> {
        self.store.alerts_after(0, usize::MAX).unwrap()
    }

    pub fn kinds(&self) -> Vec<AlertKind> {
        self.ledger().iter().map(|alert| alert.kind).collect()
    }

    pub fn target(&self, target_id: &str) -> Option<AlertTarget> {
        self.store.alert_targets().unwrap().into_iter().find(|target| target.target_id == target_id)
    }

    /// What was typed into `address` through the engine.
    pub fn typed(&self, address: &str) -> Vec<String> {
        self.engine
            .calls_of("terminal.send")
            .into_iter()
            .filter(|call| call["terminal"] == json!(address))
            .map(|call| call["text"].as_str().unwrap().to_string())
            .collect()
    }
}

pub fn cli() -> Caller {
    Caller::cli()
}

/// An outside connection at the `view` level.
pub fn viewer() -> Caller {
    Caller::connection("viewer", Level::View)
}

/// An outside connection at the `full` level.
pub fn app() -> Caller {
    Caller::connection("app", Level::Full)
}

/// One request a local receiver got.
#[derive(Debug, Clone)]
pub struct Received {
    pub method: String,
    pub path: String,
    /// Header names in lower case.
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl Received {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

/// How a local receiver answers.
#[derive(Debug, Clone)]
pub enum Answer {
    /// This status, at once.
    Status(u16),
    /// A redirect to this address.
    Redirect(String),
    /// Nothing, ever: the request is read and the connection kept open.
    Silence,
}

/// A local HTTP receiver on `127.0.0.1` with a port the system chose.
pub struct Receiver {
    pub port: u16,
    pub got: Arc<Mutex<Vec<Received>>>,
    pub answer: Arc<Mutex<Answer>>,
    task: tokio::task::JoinHandle<()>,
}

impl Receiver {
    pub async fn start(answer: Answer) -> Receiver {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let got: Arc<Mutex<Vec<Received>>> = Arc::default();
        let answer = Arc::new(Mutex::new(answer));
        let (kept, answering) = (got.clone(), answer.clone());
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { return };
                let (kept, answering) = (kept.clone(), answering.clone());
                tokio::spawn(async move {
                    let Some(received) = read_request(&mut stream).await else { return };
                    kept.lock().unwrap().push(received);
                    let answer = answering.lock().unwrap().clone();
                    let response = match answer {
                        Answer::Status(code) => {
                            format!("HTTP/1.1 {code} X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                        }
                        Answer::Redirect(to) => format!(
                            "HTTP/1.1 307 X\r\nlocation: {to}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                        ),
                        Answer::Silence => {
                            tokio::time::sleep(Duration::from_secs(3600)).await;
                            return;
                        }
                    };
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Receiver { port, got, answer, task }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    pub fn received(&self) -> Vec<Received> {
        self.got.lock().unwrap().clone()
    }

    pub fn set(&self, answer: Answer) {
        *self.answer.lock().unwrap() = answer;
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn read_request(stream: &mut tokio::net::TcpStream) -> Option<Received> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break end;
        }
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        bytes.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&bytes[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, path) = (first.next()?.to_string(), first.next()?.to_string());
    let headers: BTreeMap<String, String> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_lowercase(), value.trim().to_string()))
        .collect();
    let length: usize = headers.get("content-length").and_then(|value| value.parse().ok()).unwrap_or(0);
    let mut body = bytes[head_end + 4..].to_vec();
    while body.len() < length {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    Some(Received { method, path, headers, body })
}
