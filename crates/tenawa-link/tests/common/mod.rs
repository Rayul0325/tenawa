//! Shared test helpers: a main computer and joined computers, each with
//! its own in-memory engine, scratch store, dispatcher and alert watcher,
//! joined through a line that is no network and can be cut by the test.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tenawa_agents::AgentSet;
use tenawa_alerts::{
    EngineTerminalSender, NoBridge, NoJournal, Senders, TerminalSender, Watcher, WatcherOptions,
    WebhookRequest, WebhookSender,
};
use tenawa_core::names::Dirs;
use tenawa_core::{Level, ToolResult};
use tenawa_engine::Engine;
use tenawa_engine::fake::FakeEngine;
use tenawa_link::wire::{Landed, Looked, Saved};
use tenawa_link::{
    EndAsker, Entrance, Hand, Hub, LinkedTerminalSender, MainComputers, MemberComputers, MemberLink, Packet,
    Pieces, Seat, SendError, SendSpec, Sending, TakeSpec, Taking, Timing, Transport, TransportError,
};
use tenawa_store::chrono::{DateTime, TimeDelta, Utc};
use tenawa_store::{
    Alert, AlertKind, DeliveryError, HistoryEntry, HistoryQuery, NewConnection, NewTarget, Secret, Store,
    TargetKind,
};
use tenawa_tools::{BoxFuture, Caller, Clock, Dispatcher, ManualClock, ToolContext, builtin_tools};

pub const START: &str = "2026-03-01T10:00:00Z";
pub const MAIN: &str = "studio";
pub const MEMBER: &str = "mb";
pub const ADDRESS: &str = "https://hooks.example.com/in";

static SCRATCH: AtomicU64 = AtomicU64::new(0);

pub fn at(time: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(time).unwrap().with_timezone(&Utc)
}

/// The times of the line in tests (tokio's clock is paused and moves by
/// itself, so these cost no real time).
pub fn timing() -> Timing {
    Timing::default()
}

/// A webhook receiver that keeps what it was handed.
#[derive(Default)]
pub struct Webhooks(pub Mutex<Vec<WebhookRequest>>);

impl Webhooks {
    /// The `seq` of the alerts of every message, in the order they came.
    pub fn seqs(&self) -> Vec<Vec<u64>> {
        let got = self.0.lock().unwrap();
        got.iter()
            .map(|request| {
                let alerts = request.body["alerts"].as_array().unwrap();
                alerts.iter().map(|alert| alert["seq"].as_u64().unwrap()).collect()
            })
            .collect()
    }
}

impl WebhookSender for Webhooks {
    fn post(&self, request: WebhookRequest) -> BoxFuture<'_, Result<(), DeliveryError>> {
        Box::pin(async move {
            self.0.lock().unwrap().push(request);
            Ok(())
        })
    }
}

/// A line that is no network: what the joined computer carries is handed
/// straight to the main computer's entrance, unless the test cut it.
pub struct Direct {
    /// Where the main computer is right now (it can be started anew).
    pub entrance: Mutex<Arc<dyn Entrance>>,
    pub cut: AtomicBool,
    /// Every message that was carried while the line was whole.
    pub carried: Mutex<Vec<Value>>,
    /// The kind of message whose next one is answered with a failure of
    /// the main computer's side, although the line is whole.
    pub fail_next: Mutex<Option<String>>,
    /// The kind of message whose next answer is lost on its way back: the
    /// main computer took the message, the joined one never learns it.
    pub lose_next: Mutex<Option<String>>,
    /// When set, the joined computer answers like one that runs an older
    /// tenawa: what it says of its hidden sessions holds their ids alone.
    pub older: AtomicBool,
    /// When set, the joined computer's standing question leaves out what it
    /// can do, as the question of an earlier version does (whatever it has
    /// attached).
    pub no_word: AtomicBool,
    /// When set, a stream that a joined computer dials is refused (404).
    pub no_streams: AtomicBool,
    /// When set, the stream that comes down breaks below the runner: it gets an error piece (otherwise a
    /// break on the main computer's side ends the stream cleanly, as the real route ends it).
    pub break_line: AtomicBool,
    /// When set, neither the line nor the entrance puts a time on a stream (the runner's own deadline is
    /// what ends one that stalls).
    pub unlimited: AtomicBool,
    /// The kind of message whose next answer is replaced by this one (wrapped), although the main computer
    /// took the message.
    pub reply_instead: Mutex<Option<(String, Value)>>,
    /// Every answer the main computer gave while the line was whole.
    pub answered: Mutex<Vec<Value>>,
    /// Every stream a joined computer dialled: what the request of it says
    /// (the path, the direction, the number of the transfer, and whether it
    /// carried the join key).
    pub streams: Mutex<Vec<Value>>,
    /// How many messages were given up at the limit of the line.
    pub gave_up: std::sync::atomic::AtomicUsize,
}

impl Direct {
    pub fn to(entrance: Arc<dyn Entrance>) -> Arc<Direct> {
        Arc::new(Direct {
            entrance: Mutex::new(entrance),
            cut: AtomicBool::new(false),
            carried: Mutex::new(Vec::new()),
            fail_next: Mutex::new(None),
            lose_next: Mutex::new(None),
            older: AtomicBool::new(false),
            no_word: AtomicBool::new(false),
            no_streams: AtomicBool::new(false),
            unlimited: AtomicBool::new(false),
            break_line: AtomicBool::new(false),
            reply_instead: Mutex::new(None),
            answered: Mutex::new(Vec::new()),
            streams: Mutex::new(Vec::new()),
            gave_up: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    pub fn cut(&self, cut: bool) {
        self.cut.store(cut, Ordering::SeqCst);
    }

    /// The kinds of the orders about files that the main computer handed out so
    /// far, in every answer it gave.
    pub fn file_orders_handed(&self) -> Vec<String> {
        let answered = self.answered.lock().unwrap();
        answered
            .iter()
            .filter_map(|answer| answer["reply"]["orders"].as_array())
            .flatten()
            .filter_map(|order| order["order"]["kind"].as_str())
            .filter(|kind| kind.starts_with("file_"))
            .map(str::to_string)
            .collect()
    }

    /// Everything that crossed the line so far, as one text: the messages up,
    /// the answers down and the requests of the streams.
    pub fn everything_that_crossed(&self) -> String {
        let (up, down, streams) =
            (self.carried.lock().unwrap(), self.answered.lock().unwrap(), self.streams.lock().unwrap());
        format!("{up:?} {down:?} {streams:?}")
    }

    /// The kinds of the messages carried so far.
    pub fn kinds(&self) -> Vec<String> {
        let carried = self.carried.lock().unwrap();
        carried.iter().map(|body| body["kind"].as_str().unwrap_or_default().to_string()).collect()
    }
}

impl Transport for Direct {
    fn carry(&self, packet: Packet, limit: Duration) -> BoxFuture<'_, Result<Value, TransportError>> {
        Box::pin(async move {
            if self.cut.load(Ordering::SeqCst) {
                return Err(TransportError::Unreachable);
            }
            let mut packet = packet;
            if self.older.load(Ordering::SeqCst)
                && let Some(said) = packet.body.pointer_mut("/answer/ok").and_then(Value::as_object_mut)
            {
                said.remove("ended");
                said.remove("now");
            }
            if self.no_word.load(Ordering::SeqCst)
                && let Some(said) = packet.body.as_object_mut()
                && said.get("kind").and_then(Value::as_str) == Some("wait")
            {
                said.remove("can");
            }
            self.carried.lock().unwrap().push(packet.body.clone());
            {
                let mut failing = self.fail_next.lock().unwrap();
                if failing.as_deref() == packet.body["kind"].as_str() {
                    *failing = None;
                    let failed =
                        tenawa_core::ToolError::new(tenawa_core::ErrorCode::Internal, "Failed for once.");
                    return Ok(tenawa_link::wire::refused(&failed));
                }
            }
            let entrance = self.entrance.lock().unwrap().clone();
            let instead = {
                let mut other = self.reply_instead.lock().unwrap();
                if other.as_ref().is_some_and(|(kind, _)| Some(kind.as_str()) == packet.body["kind"].as_str())
                {
                    other.take().map(|(_, reply)| reply)
                } else {
                    None
                }
            };
            if let Some(reply) = instead {
                entrance.receive(packet).await;
                return Ok(json!({"ok": true, "reply": reply}));
            }
            let lost = {
                let mut losing = self.lose_next.lock().unwrap();
                let lost = losing.as_deref() == packet.body["kind"].as_str();
                if lost {
                    *losing = None;
                }
                lost
            };
            if lost {
                entrance.receive(packet).await;
                return Err(TransportError::Silent);
            }
            // Cut while the message was with the main computer: it had
            // arrived, and the answer is lost.
            // The answer first: a test moves the stopped clock by more than the hub holds a question and more
            // than the line waits for it in one step, and then both are due at once. In real time the answer
            // is there long before the limit. (Picked at random, the limit won one time in three, and the
            // computer was taken to have lost its line.) The real client looks at its limit first, so there a
            // tie is a lost answer: that order is set on purpose by the test of tenawa-link's `link.rs` whose
            // name begins `a_call_handed_out`.
            tokio::select! {
                biased;
                answer = entrance.receive(packet) => {
                    if self.cut.load(Ordering::SeqCst) {
                        Err(TransportError::Cut)
                    } else {
                        self.answered.lock().unwrap().push(answer.clone());
                        Ok(answer)
                    }
                }
                () = tokio::time::sleep(limit) => {
                    self.gave_up.fetch_add(1, Ordering::SeqCst);
                    Err(TransportError::Silent)
                }
                () = self.until_cut() => Err(TransportError::Cut),
            }
        })
    }

    /// What the real route does with a stream that goes up: the body of the
    /// request is put into the sink the entrance gave, and what the sink says
    /// is an HTTP status.
    fn send_stream<'a>(
        &'a self,
        key: &'a Secret,
        transfer: &'a str,
        mut body: Pieces,
        limit: Duration,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        Box::pin(async move {
            if self.cut.load(Ordering::SeqCst) {
                return Err(TransportError::Unreachable);
            }
            self.streams
                .lock()
                .unwrap()
                .push(json!({"path": "/link/file", "direction": "up", "transfer": transfer, "key": true}));
            let entrance = self.entrance.lock().unwrap().clone();
            let refused = |status: u16| TransportError::Broken(format!("HTTP status {status}"));
            if self.no_streams.load(Ordering::SeqCst) {
                return Err(refused(404));
            }
            let seat = entrance.open_stream(Some(key.clone()), transfer).await.map_err(|error| {
                refused(if error.code == tenawa_core::ErrorCode::Unauthorized { 401 } else { 404 })
            })?;
            let Seat::Receive { sink, until } = seat else { return Err(refused(409)) };
            // A request that is dropped before its end is a connection that broke: whoever reads
            // the transfer is told, as the route tells it when the body of a request breaks.
            let mut open = Dial { sink: Some(sink) };
            let pumping = async {
                while let Some(piece) = body.next().await {
                    let Ok(piece) = piece else { return Err(TransportError::Cut) };
                    let Some(sink) = open.sink.as_mut() else { return Err(TransportError::Cut) };
                    if let Err(error) = sink.send(piece).await {
                        let status = if error == SendError::TooMuch { 413 } else { 410 };
                        if let Some(sink) = open.sink.take() {
                            sink.fail(std::io::Error::from(error));
                        }
                        return Err(refused(status));
                    }
                }
                if let Some(sink) = open.sink.take() {
                    sink.finish();
                }
                Ok(())
            };
            tokio::select! {
                biased;
                done = pumping => done,
                () = self.limit_of_a_stream(limit) => Err(TransportError::Silent),
                () = self.until_of_a_stream(until) => Err(refused(408)),
                () = self.until_cut() => Err(TransportError::Cut),
            }
        })
    }

    /// What the real route does with a stream that comes down: the answer is
    /// what the entrance gave.
    fn take_stream<'a>(
        &'a self,
        key: &'a Secret,
        transfer: &'a str,
        _limit: Duration,
    ) -> BoxFuture<'a, Result<Pieces, TransportError>> {
        Box::pin(async move {
            if self.cut.load(Ordering::SeqCst) {
                return Err(TransportError::Unreachable);
            }
            self.streams
                .lock()
                .unwrap()
                .push(json!({"path": "/link/file", "direction": "down", "transfer": transfer, "key": true}));
            let entrance = self.entrance.lock().unwrap().clone();
            let refused = |status: u16| TransportError::Broken(format!("HTTP status {status}"));
            if self.no_streams.load(Ordering::SeqCst) {
                return Err(refused(404));
            }
            let seat = entrance.open_stream(Some(key.clone()), transfer).await.map_err(|error| {
                refused(if error.code == tenawa_core::ErrorCode::Unauthorized { 401 } else { 404 })
            })?;
            let Seat::Give { mut pieces, until } = seat else { return Err(refused(409)) };
            // As the real route does it (`GiveBody`): a stream that breaks, is cut or runs out of time on the
            // main computer's side ends the answer body cleanly, and only `Up::Ended` and whoever judges
            // it can tell. (With `break_line` the line itself breaks below the runner: an error piece.)
            let (breaking, unlimited) =
                (self.break_line.load(Ordering::SeqCst), self.unlimited.load(Ordering::SeqCst));
            let (mut sink, answer) = tenawa_link::pieces();
            tokio::spawn(async move {
                loop {
                    let next = tokio::select! {
                        piece = pieces.next() => piece,
                        () = async {
                            if unlimited {
                                std::future::pending::<()>().await;
                            }
                            tokio::time::sleep_until(until).await;
                        } => None,
                    };
                    match next {
                        Some(Ok(piece)) => {
                            if sink.send(piece).await.is_err() {
                                return;
                            }
                        }
                        Some(Err(error)) => {
                            if breaking {
                                sink.fail(error);
                            }
                            return;
                        }
                        None => return,
                    }
                }
            });
            Ok(answer)
        })
    }
}

impl Direct {
    /// The time a stream may take, unless the test took the limit away.
    async fn limit_of_a_stream(&self, limit: Duration) {
        if self.unlimited.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        tokio::time::sleep(limit).await;
    }

    /// The time of the transfer, unless the test took the limits away.
    async fn until_of_a_stream(&self, until: tokio::time::Instant) {
        if self.unlimited.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        tokio::time::sleep_until(until).await;
    }

    async fn until_cut(&self) {
        while !self.cut.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// An engine that can be told to take its time over one function, and
/// that counts how many calls of that function are under way at once.
pub struct Slow {
    inner: FakeEngine,
    hold: Mutex<Option<(String, Duration)>>,
    under_way: std::sync::atomic::AtomicUsize,
    most: std::sync::atomic::AtomicUsize,
}

impl Slow {
    /// Every call of `method` takes `time` from now on.
    pub fn hold(&self, method: &str, time: Duration) {
        *self.hold.lock().unwrap() = Some((method.to_string(), time));
    }

    /// The most held calls that were under way at the same time.
    pub fn most_at_once(&self) -> usize {
        self.most.load(Ordering::SeqCst)
    }
}

impl Engine for Slow {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> tenawa_engine::BoxFuture<'a, Result<Value, tenawa_engine::EngineError>> {
        Box::pin(async move {
            let hold = self.hold.lock().unwrap().clone().filter(|(held, _)| held == method);
            if let Some((_, time)) = hold {
                let now = self.under_way.fetch_add(1, Ordering::SeqCst) + 1;
                self.most.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(time).await;
                self.under_way.fetch_sub(1, Ordering::SeqCst);
            }
            self.inner.call(method, params, timeout).await
        })
    }

    fn subscribe(&self, options: tenawa_engine::SubscribeOptions) -> tenawa_engine::ChangeStream {
        self.inner.subscribe(options)
    }

    fn attach(
        &self,
        request: tenawa_engine::AttachRequest,
    ) -> tenawa_engine::BoxFuture<'_, Result<tenawa_engine::Attachment, tenawa_engine::EngineError>> {
        self.inner.attach(request)
    }
}

/// One computer: engine, store, clock, dispatcher.
pub struct Computer {
    pub host: String,
    pub engine: FakeEngine,
    /// The engine as the computer's own parts use it.
    pub slow: Arc<Slow>,
    pub store: Store,
    pub context: ToolContext,
    pub dispatcher: Dispatcher,
    root: PathBuf,
    stop: Vec<tokio::sync::oneshot::Sender<()>>,
}

impl Drop for Computer {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The clock of a computer that is set differently from the others: it is
/// always this much ahead of the world's clock (behind it, when negative).
pub struct SetAhead {
    of: Arc<ManualClock>,
    by: TimeDelta,
}

impl Clock for SetAhead {
    fn now(&self) -> DateTime<Utc> {
        Clock::now(self.of.as_ref()) + self.by
    }
}

fn parts(host: &str, clock: &Arc<dyn Clock>) -> (PathBuf, FakeEngine, Arc<Slow>, Store, ToolContext) {
    let unique = SCRATCH.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("tenawa-link-test-{}-{unique}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
    let engine = FakeEngine::new();
    let slow = Arc::new(Slow {
        inner: engine.clone(),
        hold: Mutex::new(None),
        under_way: std::sync::atomic::AtomicUsize::new(0),
        most: std::sync::atomic::AtomicUsize::new(0),
    });
    let context = ToolContext::new(slow.clone(), store.clone(), AgentSet::builtin(), host, clock.clone());
    (root, engine, slow, store, context)
}

impl Computer {
    /// Add a terminal running an agent (`claude`) that reports `state`.
    pub fn agent(&self, name: &str, state: Option<&str>) -> String {
        let address = self.engine.add_terminal(json!({
            "name": name, "cwd": format!("/work/{name}"), "title": format!("{name} title"),
            "foreground": {"name": "claude", "argv": ["claude"], "cwd": format!("/work/{name}"), "pid": 7}
        }));
        if let Some(state) = state {
            self.state(&address, state);
        }
        address
    }

    pub fn state(&self, address: &str, state: &str) {
        self.engine.set_status(address, Some(json!({"state": state, "msg": format!("{state} now")})));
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

    /// The alert ledger, oldest first.
    pub fn ledger(&self) -> Vec<Alert> {
        self.store.alerts_after(0, usize::MAX).unwrap()
    }

    /// What was typed into `address` through the engine.
    pub fn typed(&self, address: &str) -> Vec<String> {
        let sent = self.engine.calls_of("terminal.send");
        sent.into_iter()
            .filter(|call| call["terminal"] == json!(address))
            .map(|call| call["text"].as_str().unwrap().to_string())
            .collect()
    }
}

/// The main computer and what stands around it.
pub struct World {
    pub clock: Arc<ManualClock>,
    pub main: Computer,
    pub hub: Hub,
    pub webhooks: Arc<Webhooks>,
    pub members: BTreeMap<String, Joined>,
    /// The joined computers whose clock is not the main computer's: how
    /// many seconds each is ahead of it.
    ahead: BTreeMap<String, i64>,
}

/// One joined computer.
pub struct Joined {
    pub computer: Computer,
    pub link: MemberLink,
    pub line: Arc<Direct>,
    pub connection: String,
    /// The join key it dials with.
    pub key: Secret,
}

impl std::ops::Deref for Joined {
    type Target = Computer;

    fn deref(&self) -> &Computer {
        &self.computer
    }
}

fn stopper() -> (tokio::sync::oneshot::Sender<()>, impl Future<Output = ()>) {
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    (stop, async move {
        let _ = stopped.await;
    })
}

/// The running parts of a main computer over `engine` and `store`. With
/// `kept`, the hub it had before stays (the service was put together anew
/// in the same process); without, everything starts from nothing.
fn main_side(
    engine: &Arc<Slow>,
    store: &Store,
    clock: &Arc<ManualClock>,
    webhooks: &Arc<Webhooks>,
    kept: Option<Hub>,
) -> (ToolContext, Dispatcher, Hub, Vec<tokio::sync::oneshot::Sender<()>>) {
    let shared: Arc<dyn Engine> = engine.clone();
    let context = ToolContext::new(shared.clone(), store.clone(), AgentSet::builtin(), MAIN, clock.clone());
    let hub = match kept {
        Some(hub) => {
            hub.moved_to(context.this_computer().clone());
            hub
        }
        None => Hub::new(context.this_computer().clone(), timing()),
    };
    let context = context.with_computers(Arc::new(MainComputers::new(hub.clone())));
    let here: Arc<dyn TerminalSender> = Arc::new(EngineTerminalSender::new(shared, MAIN));
    let senders = Senders {
        webhook: webhooks.clone(),
        terminal: Arc::new(LinkedTerminalSender::new(hub.clone(), here)),
        channel: Arc::new(NoBridge),
    };
    let tools = builtin_tools(tenawa_alerts::tools(senders.clone())).unwrap();
    let dispatcher = Dispatcher::new(context.clone(), tools);
    hub.attach(dispatcher.clone());
    let mut watcher = Watcher::new(context.clone(), senders, Arc::new(NoJournal));
    hub.set_inlet(watcher.inlet());
    let (stop_watcher, watcher_stopped) = stopper();
    tokio::spawn(watcher.run(WatcherOptions::default(), watcher_stopped));
    let (stop_hub, hub_stopped) = stopper();
    tokio::spawn(hub.clone().run(hub_stopped));
    (context, dispatcher, hub, vec![stop_watcher, stop_hub])
}

/// The running parts of a joined computer named `host` over `engine`, with
/// the context `context`, that dials through `line` with `key`.
fn member_side(
    host: &str,
    engine: &Arc<Slow>,
    context: ToolContext,
    line: &Arc<Direct>,
    key: &Secret,
) -> (ToolContext, Dispatcher, MemberLink, Vec<tokio::sync::oneshot::Sender<()>>) {
    let here: Arc<dyn TerminalSender> = Arc::new(EngineTerminalSender::new(engine.clone(), host));
    let link =
        MemberLink::new(context.this_computer().clone(), line.clone(), key.clone(), here.clone(), timing());
    let context = context.with_computers(Arc::new(MemberComputers::new(link.clone())));
    // On a joined computer the alert tool only ever asks the main one.
    let senders =
        Senders { webhook: Arc::new(Webhooks::default()), terminal: here, channel: Arc::new(NoBridge) };
    let tools = builtin_tools(tenawa_alerts::tools(senders)).unwrap();
    let dispatcher = Dispatcher::new(context.clone(), tools);
    link.attach(dispatcher.clone());
    let watcher = Watcher::for_member(context.clone(), Arc::new(NoJournal), Arc::new(link.clone()));
    let (stop_watcher, watcher_stopped) = stopper();
    tokio::spawn(watcher.run(WatcherOptions::default(), watcher_stopped));
    let (stop_link, link_stopped) = stopper();
    tokio::spawn(link.clone().run(link_stopped));
    (context, dispatcher, link, vec![stop_watcher, stop_link])
}

impl World {
    /// A main computer with its hub and its alert watcher running.
    pub fn new() -> World {
        let clock = Arc::new(ManualClock::new(at(START)));
        let shared: Arc<dyn Clock> = clock.clone();
        let (root, engine, slow, store, _) = parts(MAIN, &shared);
        let webhooks = Arc::new(Webhooks::default());
        let (context, dispatcher, hub, stop) = main_side(&slow, &store, &clock, &webhooks, None);
        let main = Computer { host: MAIN.to_string(), engine, slow, store, context, dispatcher, root, stop };
        World { clock, main, hub, webhooks, members: BTreeMap::new(), ahead: BTreeMap::new() }
    }

    /// The main computer's service starts anew: the same engine and the
    /// same files, and nothing it had in memory. The joined computers'
    /// lines lead to the new one.
    pub async fn restart_main(&mut self) {
        self.put_main_together(false).await;
    }

    /// The main computer's service puts itself together anew without the
    /// process ending (its place changed): new dispatcher, new watcher,
    /// the same hub.
    pub async fn reassemble_main(&mut self) {
        self.put_main_together(true).await;
    }

    async fn put_main_together(&mut self, keep_hub: bool) {
        for stop in self.main.stop.drain(..) {
            let _ = stop.send(());
        }
        breathe().await;
        let kept = keep_hub.then(|| self.hub.clone());
        let (context, dispatcher, hub, stop) =
            main_side(&self.main.slow, &self.main.store, &self.clock, &self.webhooks, kept);
        self.main.context = context;
        self.main.dispatcher = dispatcher;
        self.main.stop = stop;
        self.hub = hub;
        for joined in self.members.values() {
            *joined.line.entrance.lock().unwrap() = Arc::new(self.hub.clone());
        }
    }

    /// Join a computer named `host`: its connection is made on the main
    /// computer, and its line and its watcher run.
    pub fn join(&mut self, host: &str) -> &Joined {
        self.join_as(host, host)
    }

    /// Join a computer named `host` whose own clock is `seconds` ahead of
    /// the main computer's (behind it, when negative), and stays so.
    pub fn join_with_its_clock_ahead(&mut self, host: &str, seconds: i64) -> &Joined {
        self.ahead.insert(host.to_string(), seconds);
        self.join(host)
    }

    /// The clock of the computer `host`: the one every computer shares,
    /// unless it joined with its own.
    fn clock_of(&self, host: &str) -> Arc<dyn Clock> {
        match self.ahead.get(host) {
            Some(seconds) => Arc::new(SetAhead { of: self.clock.clone(), by: TimeDelta::seconds(*seconds) }),
            None => self.clock.clone(),
        }
    }

    /// Join a computer the main one knows as `host` while its own service
    /// runs under the name `own`.
    pub fn join_as(&mut self, host: &str, own: &str) -> &Joined {
        let now = self.clock.as_ref();
        let new = NewConnection::Member { host: host.to_string() };
        let (connection, key) =
            self.main.store.create_connection(new, tenawa_tools::Clock::now(now)).unwrap();
        let joined = self.computer(own, key, connection.id);
        self.members.insert(host.to_string(), joined);
        &self.members[host]
    }

    /// A computer that dials the main one with `key`, whatever that key is.
    pub fn computer(&self, host: &str, key: Secret, connection: String) -> Joined {
        let (root, engine, slow, store, context) = parts(host, &self.clock_of(host));
        let line = Direct::to(Arc::new(self.hub.clone()));
        let (context, dispatcher, link, stop) = member_side(host, &slow, context, &line, &key);
        let computer =
            Computer { host: host.to_string(), engine, slow, store, context, dispatcher, root, stop };
        Joined { computer, link, line, connection, key }
    }

    /// The service of the joined computer `host` starts anew: the same
    /// engine, the same files and the same line, and nothing it had in
    /// memory.
    pub async fn restart_member(&mut self, host: &str) {
        let clock = self.clock_of(host);
        let joined = self.members.get_mut(host).unwrap();
        for stop in joined.computer.stop.drain(..) {
            let _ = stop.send(());
        }
        breathe().await;
        let (own, slow, store) = (&joined.computer.host, &joined.computer.slow, &joined.computer.store);
        let context = ToolContext::new(slow.clone(), store.clone(), AgentSet::builtin(), own, clock);
        let (context, dispatcher, link, stop) = member_side(own, slow, context, &joined.line, &joined.key);
        joined.computer.context = context;
        joined.computer.dispatcher = dispatcher;
        joined.computer.stop = stop;
        joined.link = link;
    }

    pub fn member(&self, host: &str) -> &Joined {
        &self.members[host]
    }

    /// Register a webhook for these alert kinds on the main computer.
    pub fn webhook(&self, kinds: &[AlertKind]) {
        let new = NewTarget {
            kind: TargetKind::Webhook,
            value: ADDRESS.to_string(),
            kinds: kinds.iter().copied().collect(),
            key: None,
            added_by: "cli".to_string(),
        };
        self.main.store.add_alert_target(new, tenawa_tools::Clock::now(self.clock.as_ref())).unwrap();
    }

    /// Move the clock of the rules and tokio's timers together.
    /// Move the clock of every computer on by `seconds`, at once.
    pub fn clock_forward(&self, seconds: u64) {
        self.clock.advance(Duration::from_secs(seconds));
    }

    pub async fn pass(&self, seconds: u64) {
        for _ in 0..seconds {
            self.clock.advance(Duration::from_secs(1));
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        breathe().await;
    }
}

/// Let everything that is running take its turn.
pub async fn breathe() {
    tokio::time::sleep(Duration::from_millis(50)).await;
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

/// The ids of rows.
pub fn ids(rows: &Value) -> Vec<String> {
    rows.as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap().to_string()).collect()
}

/// The sink of a stream that a joined computer dials, until the request ends.
struct Dial {
    sink: Option<tenawa_link::PieceSink>,
}

impl Drop for Dial {
    fn drop(&mut self) {
        if let Some(sink) = self.sink.take() {
            tokio::spawn(async move { sink.fail(std::io::Error::from(std::io::ErrorKind::UnexpectedEof)) });
        }
    }
}

/// What is shared between a fake hand and the files it hands out.
#[derive(Default)]
pub struct Disk {
    /// The files that can be looked at, by path below the start folder.
    pub files: Mutex<BTreeMap<String, Vec<u8>>>,
    /// Whether the sessions are in sight.
    pub sight: AtomicBool,
    /// What the hand was asked, in order.
    pub calls: Mutex<Vec<String>>,
    /// What a piece being taken holds.
    pub written: Mutex<Vec<u8>>,
    /// The file that was put under its name.
    pub saved: Mutex<Option<(String, Vec<u8>)>>,
    /// The piece was removed.
    pub removed: AtomicBool,
    /// The file that was open for sending was let go of.
    pub closed: AtomicBool,
    /// A file that is open for sending gives no piece after its first.
    pub hold_source: AtomicBool,
    /// When the hand was asked whether the sessions are in sight.
    pub sights: Mutex<Vec<tokio::time::Instant>>,
    /// The age of the address the hand was told at each look at the sight.
    pub sight_ages: Mutex<Vec<u64>>,
    /// The piece cannot be written to.
    pub fail_writing: AtomicBool,
    /// How long, in milliseconds, putting a file under its name takes.
    pub put_takes_ms: std::sync::atomic::AtomicU64,
    /// The hand never answers any of its four questions.
    pub hold_answers: AtomicBool,
    /// A file that is open for sending cannot be read after its first piece.
    pub fail_reading: AtomicBool,
}

impl Disk {
    pub fn called(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    /// Never returns while the hand is told to hold its answers.
    async fn held(&self) {
        if self.hold_answers.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
    }

    fn note(&self, what: impl Into<String>) {
        self.calls.lock().unwrap().push(what.into());
    }
}

/// A hand that works on a map of files in memory.
pub struct FakeHand {
    pub disk: Arc<Disk>,
}

impl FakeHand {
    pub fn new() -> Arc<FakeHand> {
        let disk = Arc::new(Disk::default());
        disk.sight.store(true, Ordering::SeqCst);
        Arc::new(FakeHand { disk })
    }

    pub fn with_file(self: &Arc<Self>, path: &str, bytes: Vec<u8>) -> Arc<FakeHand> {
        self.disk.files.lock().unwrap().insert(path.to_string(), bytes);
        self.clone()
    }
}

/// `n` bytes that do not repeat soon.
pub fn pattern(n: usize) -> Vec<u8> {
    (0..n).map(|at| (at.wrapping_mul(31).wrapping_add(at >> 8)) as u8).collect()
}

impl Hand for FakeHand {
    fn look<'a>(
        &'a self,
        caller: &'a Caller,
        session: &'a str,
        path: &'a str,
    ) -> BoxFuture<'a, ToolResult<Looked>> {
        Box::pin(async move {
            self.disk.note(format!("look:{}:{session}:{path}", caller.name()));
            self.disk.held().await;
            let found = self.disk.files.lock().unwrap().get(path).map(Vec::len);
            match (self.disk.sight.load(Ordering::SeqCst), found) {
                (true, Some(size)) => Ok(Looked {
                    name: path.rsplit('/').next().unwrap_or(path).to_string(),
                    size: size as u64,
                    mark: json!({"path": path}),
                }),
                _ => Err(tenawa_core::ToolError::new(tenawa_core::ErrorCode::NotFound, "No such file.")),
            }
        })
    }

    fn landing<'a>(&'a self, caller: &'a Caller, session: &'a str) -> BoxFuture<'a, ToolResult<Landed>> {
        Box::pin(async move {
            self.disk.note(format!("landing:{}:{session}", caller.name()));
            self.disk.held().await;
            Ok(Landed { folder: "/work/tenawa-received".to_string(), mark: json!({"landing": 1}) })
        })
    }

    fn open_send<'a>(&'a self, order: &'a SendSpec) -> BoxFuture<'a, ToolResult<Box<dyn Sending>>> {
        Box::pin(async move {
            self.disk.note(format!("open_send:{}", order.name));
            self.disk.held().await;
            let path = order.mark["path"].as_str().unwrap_or_default().to_string();
            let bytes = self.disk.files.lock().unwrap().get(&path).cloned().unwrap_or_default();
            let source: Box<dyn Sending> = Box::new(FakeSource { disk: self.disk.clone(), bytes, at: 0 });
            Ok(source)
        })
    }

    fn start_take<'a>(&'a self, order: &'a TakeSpec) -> BoxFuture<'a, ToolResult<Box<dyn Taking>>> {
        Box::pin(async move {
            self.disk.note(format!("start_take:{}", order.name));
            self.disk.held().await;
            self.disk.written.lock().unwrap().clear();
            let piece: Box<dyn Taking> =
                Box::new(FakePiece { disk: self.disk.clone(), name: order.name.clone() });
            Ok(piece)
        })
    }

    fn in_sight<'a>(&'a self, _session: &'a str, age_s: u64) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            self.disk.sights.lock().unwrap().push(tokio::time::Instant::now());
            self.disk.sight_ages.lock().unwrap().push(age_s);
            self.disk.sight.load(Ordering::SeqCst)
        })
    }
}

struct FakeSource {
    disk: Arc<Disk>,
    bytes: Vec<u8>,
    at: usize,
}

const FAKE_PIECE: usize = 1024 * 1024;

impl Sending for FakeSource {
    fn next(&mut self) -> BoxFuture<'_, std::io::Result<Option<bytes::Bytes>>> {
        Box::pin(async move {
            if self.at > 0 && self.disk.hold_source.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            if self.at > 0 && self.disk.fail_reading.load(Ordering::SeqCst) {
                return Err(std::io::Error::other("the disk gave out"));
            }
            if self.at >= self.bytes.len() {
                return Ok(None);
            }
            let end = (self.at + FAKE_PIECE).min(self.bytes.len());
            let piece = bytes::Bytes::copy_from_slice(&self.bytes[self.at..end]);
            self.at = end;
            Ok(Some(piece))
        })
    }

    fn close(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            self.disk.note("close_send");
            self.disk.closed.store(true, Ordering::SeqCst);
        })
    }
}

struct FakePiece {
    disk: Arc<Disk>,
    name: String,
}

impl Taking for FakePiece {
    fn write<'a>(&'a mut self, piece: &'a [u8]) -> BoxFuture<'a, std::io::Result<()>> {
        Box::pin(async move {
            if self.disk.fail_writing.load(Ordering::SeqCst) {
                return Err(std::io::Error::other("the disk gave out"));
            }
            self.disk.written.lock().unwrap().extend_from_slice(piece);
            Ok(())
        })
    }

    fn close(&mut self) -> BoxFuture<'_, std::io::Result<()>> {
        Box::pin(async move {
            self.disk.note("close_take");
            Ok(())
        })
    }

    fn put(self: Box<Self>) -> BoxFuture<'static, ToolResult<Saved>> {
        Box::pin(async move {
            self.disk.note(format!("put:{}", self.name));
            let takes = self.disk.put_takes_ms.load(Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(takes)).await;
            let bytes = self.disk.written.lock().unwrap().clone();
            let saved = Saved {
                name: self.name.clone(),
                path: format!("/work/tenawa-received/{}", self.name),
                bytes: bytes.len() as u64,
            };
            *self.disk.saved.lock().unwrap() = Some((self.name.clone(), bytes));
            Ok(saved)
        })
    }

    fn remove(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            self.disk.note("remove");
            self.disk.removed.store(true, Ordering::SeqCst);
        })
    }
}

/// Whoever opened an upload, as a fake: it says what it was told to say, and
/// keeps what it was asked.
pub struct FakeAsker {
    pub says: AtomicBool,
    pub asked: Mutex<Vec<u64>>,
    /// While set, the answer is held back.
    pub held: AtomicBool,
}

impl FakeAsker {
    pub fn saying(says: bool) -> Arc<FakeAsker> {
        Arc::new(FakeAsker {
            says: AtomicBool::new(says),
            asked: Mutex::new(Vec::new()),
            held: AtomicBool::new(false),
        })
    }
}

impl EndAsker for FakeAsker {
    fn ended(&self, bytes: u64) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            self.asked.lock().unwrap().push(bytes);
            while self.held.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            self.says.load(Ordering::SeqCst)
        })
    }
}

impl Joined {
    /// Attach `hand` to this computer's line: it says the word from the next
    /// standing question on.
    pub fn attach(&self, hand: &Arc<FakeHand>) {
        let hand: Arc<dyn Hand> = hand.clone();
        self.link.set_hand(Some(hand));
    }
}
