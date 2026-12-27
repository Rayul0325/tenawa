//! Tests of a file of a session on a joined computer: the hand that joined
//! computer has (what it looks at, what it opens for sending, what it
//! watches), and the far path of the main computer (the making, the page, the
//! button, the transfer) over a real hub with a joined computer whose answers
//! are either its own real parts or hand-written packets.
//!
//! Time is paused where a wait is part of the story, and the clock of each
//! computer is moved by hand.

use super::*;
use crate::remote::files::far_upload::{FarAsker, FarPut};
use crate::remote::tests::bench_with_hub;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use tenawa_link::wire::{Landed, Looked};
use tenawa_link::{
    EndAsker as _, Entrance as _, FileCarry, Hand, Hub, MemberComputers, MemberLink, Packet, Pieces, Seat,
    Timing, Transport, TransportError,
};
use tenawa_store::Secret;
use tenawa_store::chrono::TimeDelta;
use tenawa_tools::ManualClock;

mod download;
mod hand;
mod upload;

const MIB: usize = 1024 * 1024;

/// A computer of its own: engine, store, clock, and one session started in a
/// folder that holds `out/chart.png` (120 KiB of sevens).
struct Machine {
    root: PathBuf,
    engine: Arc<FakeEngine>,
    clock: Arc<ManualClock>,
    context: ToolContext,
    work: PathBuf,
    session: String,
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Machine {
    fn new(name: &str) -> Machine {
        Machine::over(name, |fake| fake)
    }

    /// A computer over the engine that `wrap` makes of the fake one.
    fn over(name: &str, wrap: impl FnOnce(Arc<FakeEngine>) -> Arc<dyn Engine>) -> Machine {
        let root = std::env::temp_dir().join(format!("tenawa-far-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = tenawa_store::Store::open(&tenawa_core::names::Dirs {
            config: root.join("config"),
            data: root.join("data"),
        })
        .unwrap();
        std::fs::write(store.config_dir().join(tenawa_store::SETTINGS_FILE), "").unwrap();
        let clock = Arc::new(ManualClock::new(start()));
        let engine = Arc::new(FakeEngine::new());
        let context = ToolContext::new(
            wrap(engine.clone()),
            store,
            tenawa_agents::AgentSet::builtin(),
            "mb",
            clock.clone(),
        );
        let work = root.join("work");
        std::fs::create_dir_all(work.join("out")).unwrap();
        std::fs::write(work.join("out/chart.png"), vec![7u8; 120 * 1024]).unwrap();
        let session = engine.add_terminal(json!({"name": "agent", "cwd": work.display().to_string()}));
        Machine { root, engine, clock, context, work, session }
    }

    fn store(&self) -> &tenawa_store::Store {
        self.context.store()
    }

    fn hand(&self) -> FileHand {
        FileHand::new(self.context.clone())
    }

    /// The session is hidden now.
    fn hide(&self) {
        self.store().set_mark(Mark::Hidden, &self.session).unwrap();
    }

    /// The session ended while it was hidden, now.
    fn end_hidden(&self) {
        self.hide();
        assert!(self.store().forget_ended_mark(Mark::Hidden, &self.session, self.context.now()).unwrap());
    }

    fn pass(&self, seconds: i64) {
        self.clock.advance(Duration::from_secs(u64::try_from(seconds).unwrap()));
    }
}

/// When every clock of these tests starts: the one of the bench of the main computer.
fn start() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc)
}

/// Bytes that do not repeat soon.
fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|at| (at.wrapping_mul(31).wrapping_add(at >> 8)) as u8).collect()
}

/// The folder a landing names for the session of `machine`: the real path of its start folder and `tenawa-received`.
fn received_in(machine: &Machine) -> PathBuf {
    std::fs::canonicalize(&machine.work).unwrap().join("tenawa-received")
}

/// The names in a folder, sorted (a folder that is not there has none).
fn names_of(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .map(|entries| {
            entries.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// What carries a joined computer's messages and streams to the hub of the main
/// computer: no network. It can be cut, it can leave out what the computer
/// says it can do, it can lose the answers of the computer, it can refuse the
/// streams; and it keeps everything that crossed.
struct Wire {
    hub: Hub,
    cut: tokio::sync::watch::Sender<bool>,
    no_word: AtomicBool,
    lose_answers: AtomicBool,
    no_streams: AtomicBool,
    /// How many messages were given up at the limit of the line.
    gave_up: AtomicUsize,
    carried: std::sync::Mutex<Vec<Value>>,
    answered: std::sync::Mutex<Vec<Value>>,
    streams: std::sync::Mutex<Vec<String>>,
}

impl Wire {
    fn new(hub: &Hub) -> Arc<Wire> {
        Arc::new(Wire {
            hub: hub.clone(),
            cut: tokio::sync::watch::Sender::new(false),
            no_word: AtomicBool::new(false),
            lose_answers: AtomicBool::new(false),
            no_streams: AtomicBool::new(false),
            gave_up: AtomicUsize::new(0),
            carried: std::sync::Mutex::default(),
            answered: std::sync::Mutex::default(),
            streams: std::sync::Mutex::default(),
        })
    }

    fn cut(&self, cut: bool) {
        self.cut.send_replace(cut);
    }

    async fn until_cut(&self) {
        let mut cut = self.cut.subscribe();
        let _ = cut.wait_for(|cut| *cut).await;
    }

    /// Every order the hub handed out, in every answer it gave.
    fn orders_handed(&self) -> Vec<Value> {
        let answered = self.answered.lock().unwrap();
        answered
            .iter()
            .filter_map(|answer| answer["reply"]["orders"].as_array())
            .flatten()
            .map(|envelope| envelope["order"].clone())
            .collect()
    }

    /// The kinds of the orders about files that the hub handed out.
    fn file_orders(&self) -> Vec<String> {
        let kinds =
            self.orders_handed().into_iter().filter_map(|order| order["kind"].as_str().map(str::to_string));
        kinds.filter(|kind| kind.starts_with("file_")).collect()
    }

    /// Everything that crossed, as one text: the messages up, the answers down
    /// and what was dialled for streams.
    fn everything(&self) -> String {
        let (up, down, streams) =
            (self.carried.lock().unwrap(), self.answered.lock().unwrap(), self.streams.lock().unwrap());
        format!("{up:?} {down:?} {streams:?}")
    }
}

impl Transport for Wire {
    fn carry(&self, packet: Packet, limit: Duration) -> BoxFuture<'_, Result<Value, TransportError>> {
        Box::pin(async move {
            if *self.cut.borrow() {
                return Err(TransportError::Unreachable);
            }
            let mut packet = packet;
            let kind = packet.body["kind"].as_str().unwrap_or_default().to_string();
            if self.no_word.load(Ordering::SeqCst)
                && kind == "wait"
                && let Some(said) = packet.body.as_object_mut()
            {
                said.remove("can");
            }
            if self.lose_answers.load(Ordering::SeqCst) && kind == "answer" {
                return Err(TransportError::Silent);
            }
            self.carried.lock().unwrap().push(packet.body.clone());
            // The answer first: a test moves the stopped clock by more than the hub holds a question and more
            // than the line waits for it in one step, and then both are due at once. In real time the answer
            // is there long before the limit. (Picked at random, the limit won one time in three, and the
            // computer was taken to have lost its line.) The real client looks at its limit first, so there a
            // tie is a lost answer: that order is set on purpose by the test of tenawa-link's `link.rs` whose
            // name begins `a_call_handed_out`.
            tokio::select! {
                biased;
                answer = self.hub.receive(packet) => {
                    if *self.cut.borrow() {
                        return Err(TransportError::Cut);
                    }
                    self.answered.lock().unwrap().push(answer.clone());
                    Ok(answer)
                }
                () = tokio::time::sleep(limit) => {
                    self.gave_up.fetch_add(1, Ordering::SeqCst);
                    Err(TransportError::Silent)
                }
                () = self.until_cut() => Err(TransportError::Cut),
            }
        })
    }

    /// What the route does with a stream that goes up: the body of the request
    /// is put into the sink that the entrance gave.
    fn send_stream<'a>(
        &'a self,
        key: &'a Secret,
        transfer: &'a str,
        mut body: Pieces,
        limit: Duration,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        Box::pin(async move {
            if *self.cut.borrow() {
                return Err(TransportError::Unreachable);
            }
            self.streams.lock().unwrap().push(format!("up {transfer}"));
            let refused = |status: u16| TransportError::Broken(format!("HTTP status {status}"));
            if self.no_streams.load(Ordering::SeqCst) {
                return Err(refused(404));
            }
            let seat = self.hub.open_stream(Some(key.clone()), transfer).await.map_err(|_| refused(404))?;
            let Seat::Receive { mut sink, until } = seat else { return Err(refused(409)) };
            let pumping = async {
                while let Some(piece) = body.next().await {
                    let Ok(piece) = piece else {
                        sink.fail(std::io::Error::other("the stream broke"));
                        return Err(TransportError::Cut);
                    };
                    if sink.send(piece).await.is_err() {
                        return Err(refused(410));
                    }
                }
                sink.finish();
                Ok(())
            };
            tokio::select! {
                biased;
                done = pumping => done,
                () = tokio::time::sleep(limit) => Err(TransportError::Silent),
                () = tokio::time::sleep_until(until) => Err(refused(408)),
                () = self.until_cut() => Err(TransportError::Cut),
            }
        })
    }

    /// What the route does with a stream that comes down: the pieces that the entrance gave are
    /// the answer's body (they end when the main computer ends the stream, and break when it is
    /// cut).
    fn take_stream<'a>(
        &'a self,
        key: &'a Secret,
        transfer: &'a str,
        _limit: Duration,
    ) -> BoxFuture<'a, Result<Pieces, TransportError>> {
        Box::pin(async move {
            if *self.cut.borrow() {
                return Err(TransportError::Unreachable);
            }
            self.streams.lock().unwrap().push(format!("down {transfer}"));
            let refused = |status: u16| TransportError::Broken(format!("HTTP status {status}"));
            if self.no_streams.load(Ordering::SeqCst) {
                return Err(refused(404));
            }
            let seat = self.hub.open_stream(Some(key.clone()), transfer).await.map_err(|_| refused(404))?;
            let Seat::Give { pieces, .. } = seat else { return Err(refused(409)) };
            Ok(pieces)
        })
    }
}

fn stopper() -> (tokio::sync::oneshot::Sender<()>, impl Future<Output = ()>) {
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    (stop, async move {
        let _ = stopped.await;
    })
}

/// The main computer, a joined computer `mb` with its own real parts (engine,
/// store, clock, hand, line), and the line between them. Dropping it stops
/// what runs.
struct Line {
    bench: Bench,
    hub: Hub,
    wire: Arc<Wire>,
    machine: Machine,
    /// The id of the member connection that is `mb`.
    member: String,
    maker: String,
    _stops: Vec<tokio::sync::oneshot::Sender<()>>,
}

async fn line(name: &str) -> Line {
    line_over(name, |hand| hand).await
}

/// [`line`] where the hand of the joined computer is the one that `wrap` makes
/// of the real one.
async fn line_over(name: &str, wrap: impl FnOnce(Arc<FileHand>) -> Arc<dyn Hand>) -> Line {
    let (bench, hub) = bench_with_hub(name, OUTSIDE);
    let store = bench.remote.store();
    let (member, key) = store
        .create_connection(tenawa_store::NewConnection::Member { host: "mb".to_string() }, bench.remote.now())
        .unwrap();
    let maker = store
        .create_connection(
            tenawa_store::NewConnection::Key { name: "maker".to_string(), level: Level::Full },
            bench.remote.now(),
        )
        .unwrap()
        .0
        .id;
    let machine = Machine::new(name);
    let wire = Wire::new(&hub);
    let terminal = Arc::new(tenawa_alerts::EngineTerminalSender::new(machine.engine.clone(), "mb"));
    let link = MemberLink::new(
        machine.context.this_computer().clone(),
        wire.clone(),
        key.clone(),
        terminal,
        Timing::default(),
    );
    let context = machine.context.clone().with_computers(Arc::new(MemberComputers::new(link.clone())));
    link.set_hand(Some(wrap(Arc::new(FileHand::new(context)))));
    let (stop_link, link_stopped) = stopper();
    tokio::spawn(link.clone().run(link_stopped));
    let (stop_hub, hub_stopped) = stopper();
    tokio::spawn(hub.clone().run(hub_stopped));
    let line =
        Line { bench, hub, wire, machine, member: member.id, maker, _stops: vec![stop_link, stop_hub] };
    line.until(FileCarry::Yes).await;
    line
}

impl Line {
    /// The session as the main computer names it.
    fn id(&self) -> String {
        format!("mb/{}", self.machine.session)
    }

    fn caller(&self) -> Caller {
        Caller::connection("bot", Level::Full).with_connection_id(self.maker.as_str())
    }

    /// `file_link download` of `path` of the session.
    async fn make(&self, path: &str) -> ToolResult {
        let input = json!({"action": "download", "id": self.id(), "path": path});
        self.bench.remote.dispatcher().call(&self.caller(), "file_link", input).await
    }

    /// A link made for `path`: its ticket.
    async fn made(&self, path: &str) -> String {
        let told = self.make(path).await.unwrap();
        told["url"].as_str().unwrap().rsplit('=').next().unwrap().to_string()
    }

    async fn page(&self, ticket: &str) -> Served {
        let (remote, settings) = (&self.bench.remote, self.bench.settings());
        page(remote, &settings, &addresses(&self.bench), Some(ticket)).await
    }

    async fn press(&self, ticket: &str) -> Served {
        press(&self.bench.remote, &self.bench.settings(), Some(ticket)).await
    }

    fn state(&self, ticket: &str) -> Option<State> {
        self.bench.remote.files().state_of(ticket)
    }

    /// `file_link upload` for the session.
    async fn make_upload(&self) -> ToolResult {
        let input = json!({"action": "upload", "id": self.id()});
        self.bench.remote.dispatcher().call(&self.caller(), "file_link", input).await
    }

    /// An upload link made: `(its ticket, its request)`.
    async fn made_upload(&self) -> (String, String) {
        let told = self.make_upload().await.unwrap();
        let ticket = told["url"].as_str().unwrap().rsplit('=').next().unwrap().to_string();
        (ticket, told["request"].as_str().unwrap().to_string())
    }

    /// `GET` of an address (a far download's page or a far upload's).
    async fn get(&self, ticket: &str) -> Served {
        let (remote, settings) = (&self.bench.remote, self.bench.settings());
        get(remote, &settings, &addresses(&self.bench), Some(ticket)).await
    }

    /// The button of an upload pressed on its own task: the body is `body`, the header `x-file-name` is `name`.
    fn puts(&self, ticket: &str, name: Option<&str>, body: Fed) -> tokio::task::JoinHandle<Served> {
        let (remote, settings) = (self.bench.remote.clone(), self.bench.settings());
        let (ticket, name) = (ticket.to_string(), name.map(str::to_string));
        tokio::spawn(async move {
            crate::remote::files::put(&remote, &settings, Some(&ticket), name.as_deref(), body).await
        })
    }

    /// A whole file put through the button, answered.
    async fn put_whole(&self, ticket: &str, name: &str, bytes: &[u8]) -> Served {
        finished(self.puts(ticket, Some(name), whole(bytes))).await
    }

    /// `file_link status` of `request`.
    async fn status(&self, request: &str) -> ToolResult {
        let input = json!({"action": "status", "request": request});
        self.bench.remote.dispatcher().call(&self.caller(), "file_link", input).await
    }

    /// The folder the joined computer receives into.
    fn received(&self) -> PathBuf {
        received_in(&self.machine)
    }

    /// Time passes on every computer and on the line.
    async fn passes(&self, seconds: u64) {
        self.bench.pass(seconds);
        self.machine.pass(i64::try_from(seconds).unwrap());
        tokio::time::advance(Duration::from_secs(seconds)).await;
        settle().await;
    }

    /// Until the main computer knows the state of the joined computer that it
    /// is to be; time passes for as long as that takes (at most a minute).
    async fn until(&self, carry: FileCarry) {
        for _ in 0..600 {
            if self.hub.can_carry_files("mb") == carry {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the computer is {:?}, not {carry:?}", self.hub.can_carry_files("mb"));
    }
}

/// What a button answered, within a bound that only a request that hangs passes: with the clock stopped an idle
/// test runs it on, so a request that waits for something that never comes fails the test at once instead of
/// hanging it. (The bound is above the 310 seconds that a lost answer is waited for.)
async fn finished(task: tokio::task::JoinHandle<Served>) -> Served {
    tokio::time::timeout(Duration::from_secs(400), task)
        .await
        .unwrap_or_else(|_| panic!("the request was never answered"))
        .unwrap()
}

/// A body of a request that holds `bytes` and declares their number, sent in pieces.
fn whole(bytes: &[u8]) -> Fed {
    let (sender, body) = fed(Some(bytes.len() as u64));
    for piece in bytes.chunks(256 * 1024) {
        sender.send(Ok(Bytes::copy_from_slice(piece))).unwrap();
    }
    body
}

/// A page that opens nothing, as a person is told it.
fn gone_page(bench: &Bench) -> (u16, String) {
    (404, page::link_gone(Lang::of(&bench.settings())))
}

/// The link of an address, as the memory keeps it.
fn kept(line: &Line, ticket: &str) -> Option<Found> {
    line.bench.remote.files().peek(&secret::form_of(ticket), line.bench.remote.now())
}

/// A main computer with a hub and one joined computer `mb` whose messages the
/// test writes (nothing answers for it), and a hand-made link for a far file.
struct Raw {
    bench: Bench,
    hub: Hub,
    key: Secret,
    /// The id of the member connection that is `mb`.
    connection: String,
    maker: String,
    _stop: tokio::sync::oneshot::Sender<()>,
}

const TICKET: &str = "0123456789abcdef0123456789abcdef";
const REQUEST: &str = "fedcba9876543210fedcba9876543210";

async fn raw(name: &str) -> Raw {
    let (bench, hub) = bench_with_hub(name, OUTSIDE);
    let store = bench.remote.store();
    let new = tenawa_store::NewConnection::Member { host: "mb".to_string() };
    let (member, key) = store.create_connection(new, bench.remote.now()).unwrap();
    let new = tenawa_store::NewConnection::Key { name: "maker".to_string(), level: Level::Full };
    let maker = store.create_connection(new, bench.remote.now()).unwrap().0.id;
    let (stop, stopped) = stopper();
    tokio::spawn(hub.clone().run(stopped));
    Raw { bench, hub, key, connection: member.id, maker, _stop: stop }
}

impl Raw {
    async fn say(&self, body: Value) -> Value {
        self.hub.receive(Packet { key: Some(self.key.clone()), body }).await
    }

    async fn hello(&self) {
        assert_eq!(self.say(json!({"kind": "hello"})).await["ok"], true);
    }

    /// The standing question; with `word` it says that the computer can carry files. The task
    /// ends with the hub's answer: at once when an order waits, else after the hub's hold.
    fn asks(&self, word: bool) -> tokio::task::JoinHandle<Value> {
        let (hub, key) = (self.hub.clone(), self.key.clone());
        tokio::spawn(async move {
            let body =
                if word { json!({"kind": "wait", "can": ["files1"]}) } else { json!({"kind": "wait"}) };
            hub.receive(Packet { key: Some(key), body }).await
        })
    }

    async fn answers(&self, order: u64, outcome: Value) {
        let said = self.say(json!({"kind": "answer", "order": order, "answer": outcome})).await;
        assert_eq!(said["ok"], true, "{said}");
    }

    /// A link for a file of the session `t1` of `mb`, as a look of it answered.
    fn link(&self, size: u64) -> String {
        let looked = Looked { name: "chart.png".to_string(), size, mark: json!({"opaque": true}) };
        let far = FarFile::new("mb", &self.connection, looked);
        let made = self.bench.remote.files().make(
            secret::form_of(TICKET),
            &self.maker,
            "t1",
            LinkKind::Far(far),
            self.bench.remote.now(),
        );
        made.unwrap();
        TICKET.to_string()
    }

    fn state(&self) -> Option<State> {
        self.bench.remote.files().state_of(TICKET)
    }

    /// A link for the folder of the session `t1` of `mb`, as the landing of that computer answered it.
    fn upload_link(&self) -> String {
        let landed =
            Landed { folder: "/somewhere/tenawa-received".to_string(), mark: json!({"opaque": true}) };
        let far = FarLanding::new("mb", &self.connection, landed);
        let made = self.bench.remote.files().make_far_upload(
            secret::form_of(TICKET),
            REQUEST.to_string(),
            &self.maker,
            "t1",
            far,
            self.bench.remote.now(),
        );
        made.unwrap();
        TICKET.to_string()
    }

    /// The button of an upload pressed on its own task, with the body `body`.
    fn puts_with(&self, body: Fed) -> tokio::task::JoinHandle<Served> {
        let (remote, settings) = (self.bench.remote.clone(), self.bench.settings());
        tokio::spawn(async move {
            crate::remote::files::put(&remote, &settings, Some(TICKET), Some("a.txt"), body).await
        })
    }

    /// The button of an upload pressed with a short file, answered.
    async fn put_whole(&self) -> Served {
        finished(self.puts_with(whole(b"hello"))).await
    }

    async fn press(&self) -> Served {
        press(&self.bench.remote, &self.bench.settings(), Some(TICKET)).await
    }

    /// The button pressed on its own task.
    fn presses(&self) -> tokio::task::JoinHandle<Served> {
        let (remote, settings) = (self.bench.remote.clone(), self.bench.settings());
        tokio::spawn(async move { press(&remote, &settings, Some(TICKET)).await })
    }

    /// Every place for a transfer is free.
    fn places_are_free(&self) -> bool {
        let slots: Vec<_> = (0..MAX_TRANSFERS).map(|_| self.bench.remote.files().slot()).collect();
        slots.iter().all(Option::is_some)
    }

    /// Whether the answer just given was counted as an address that opens nothing: the count was one short of its
    /// bound before it, so the next such answer is told to wait only when it was.
    fn counted_since(&self) -> bool {
        let lang = Lang::of(&self.bench.settings());
        matches!(wrong(&self.bench.remote, lang, self.bench.remote.now()), Served::Wait { .. })
    }
}

/// The order that the computer's standing question was answered with.
fn the_order(handed: &Value) -> Value {
    let orders = handed["reply"]["orders"].as_array().unwrap_or_else(|| panic!("no orders: {handed}"));
    assert_eq!(orders.len(), 1, "{handed}");
    json!({"id": orders[0]["id"], "order": orders[0]["order"]})
}

/// The tool of a main computer whose layer for other computers lists the session `t1` of `mb` (the
/// stand-in of the tests of the near path), and whose hub is the one of `raw`.
fn tool_over(raw: &Raw) -> tenawa_tools::Dispatcher {
    let context = raw.bench.remote.dispatcher().context().clone();
    let others = Arc::new(WithAnotherComputer {
        this: tenawa_tools::ThisComputerOnly(context.this_computer().clone()),
    });
    let links = raw.bench.remote.files().clone();
    tenawa_tools::Dispatcher::new(
        context.with_computers(others),
        tenawa_tools::builtin_tools(tools(links)).unwrap(),
    )
}

/// A transfer of a big file that is under way and read by nobody: `(line, ticket, download)`.
async fn under_way(name: &str) -> (Line, String, FarDownload) {
    let line = line(name).await;
    std::fs::write(line.machine.work.join("out/big.bin"), pattern(8 * MIB)).unwrap();
    let ticket = line.made("out/big.bin").await;
    let Served::FarFile(download) = line.press(&ticket).await else { panic!("no file") };
    settle().await;
    assert_eq!(line.state(&ticket), Some(State::Claimed));
    assert_eq!(line.hub.open_transfers(), 1, "the hub holds the transfer while it is under way");
    (line, ticket, *download)
}

/// Every file below `folder`.
fn files_below(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut open = vec![folder.to_path_buf()];
    while let Some(folder) = open.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                open.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found
}
