//! Tests of the file links: what more than one of the modules below uses (a bench with a
//! session, a link of each kind, an upload that is under way).
//!
//! The clock is moved by hand and the engine is the fake one.

use super::super::http::loopback;
use super::super::limits::{WATCH_EVERY, WRONG_TICKETS_PER_MINUTE};
use super::super::tests::{Bench, bench, bench_over};
use super::memory::{AT_THE_END_OF, BETWEEN_THE_LOOK_AND_THE_CHANGE};
use super::*;
use http_body_util::BodyExt;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::fs::File;
use std::rc::Rc;
use std::sync::Mutex as StdMutex;
use std::time::{Duration, SystemTime};
use tenawa_core::Level;
use tenawa_engine::fake::FakeEngine;
use tenawa_engine::{AttachRequest, Attachment, ChangeStream, Engine, EngineError, SubscribeOptions};
use tenawa_store::Mark;
use tenawa_tools::Caller;

mod download;
mod joined;
mod memory;
mod receive;
mod upload;

const OUTSIDE: &str = "[outside]\naddress = \"https://tenawa.test\"\nmade_by = \"manual\"\n";

fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp(1_800_000_000 + seconds, 0).unwrap()
}

fn life() -> i64 {
    FILE_LINK_LIFE_S
}

fn source(inode: u64) -> Source {
    Source {
        path: PathBuf::from("/nowhere/chart.png"),
        device: 1,
        inode,
        size: 10,
        changed_s: 0,
        changed_ns: 0,
    }
}

fn download(inode: u64) -> LinkKind {
    LinkKind::Download(source(inode))
}

/// A link of `form` made by `maker` for the session `t1` at `now`.
fn make_one(links: &FileLinks, form: &str, maker: &str, now: DateTime<Utc>) -> Result<DateTime<Utc>, Full> {
    links.make(form.to_string(), maker, "t1", download(1), now)
}

/// `count` links made at `now`, with the forms `f0`, `f1`, ...
fn fill(links: &FileLinks, count: usize, now: DateTime<Utc>) {
    for number in 0..count {
        make_one(links, &format!("f{number}"), "c1", now).unwrap();
    }
}

struct Scene {
    bench: Bench,
    session: String,
    work: PathBuf,
    /// The id of a connection of the store, which makes the links of `made`.
    maker: String,
}

fn scene_with(name: &str, settings: &str) -> Scene {
    let bench = bench(name, settings);
    let (session, work) = put_session(&bench);
    let new = tenawa_store::NewConnection::Key { name: "maker".to_string(), level: Level::Full };
    let maker = bench.remote.store().create_connection(new, bench.remote.now()).unwrap().0.id;
    Scene { bench, session, work, maker }
}

fn scene(name: &str) -> Scene {
    scene_with(name, OUTSIDE)
}

/// A session of the bench's fake engine started in a new folder with a
/// file of 120 KiB in it: `(address, folder)`.
fn put_session(bench: &Bench) -> (String, PathBuf) {
    let work = bench.root.join("work");
    std::fs::create_dir_all(work.join("out")).unwrap();
    std::fs::write(work.join("out/chart.png"), vec![7u8; 120 * 1024]).unwrap();
    let session = bench.fake.add_terminal(json!({"name": "agent", "cwd": work.display().to_string()}));
    (session, work)
}

fn app() -> Caller {
    Caller::connection("bot", Level::Full).with_connection_id("c1")
}

async fn ask(bench: &Bench, session: &str, path: Option<&str>) -> ToolResult {
    let mut input = json!({"action": "download", "id": session});
    if let Some(path) = path {
        input["path"] = json!(path);
    }
    bench.remote.dispatcher().call(&app(), "file_link", input).await
}

async fn made(scene: &Scene) -> (String, Value) {
    let caller = Caller::connection("bot", Level::Full).with_connection_id(scene.maker.as_str());
    let input = json!({"action": "download", "id": scene.session, "path": "out/chart.png"});
    let result = scene.bench.remote.dispatcher().call(&caller, "file_link", input).await.unwrap();
    let ticket = result["url"].as_str().unwrap().rsplit('=').next().unwrap().to_string();
    (ticket, result)
}

/// An engine that answers as the in-memory one does, and lets something
/// happen when it is asked for the facts of a terminal: after the
/// answer is made, before it is handed back.
/// What is done once, while the engine is asked.
type Meanwhile = Arc<StdMutex<Option<Box<dyn FnOnce() + Send>>>>;

struct HappensWhileAsked {
    fake: Arc<FakeEngine>,
    meanwhile: Meanwhile,
}

impl Engine for HappensWhileAsked {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        Box::pin(async move {
            let answer = self.fake.call(method, params, timeout).await;
            if method == "terminal.get"
                && let Some(meanwhile) = self.meanwhile.lock().unwrap().take()
            {
                meanwhile();
            }
            answer
        })
    }

    fn subscribe(&self, options: SubscribeOptions) -> ChangeStream {
        self.fake.subscribe(options)
    }

    fn attach(&self, request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>> {
        self.fake.attach(request)
    }
}

/// Another computer's session, in a stand-in for the layer that joins
/// computers: `mb` has one session, `t1`.
struct WithAnotherComputer {
    this: tenawa_tools::ThisComputerOnly,
}

impl tenawa_tools::Computers for WithAnotherComputer {
    fn this_host(&self) -> &str {
        self.this.0.host()
    }

    fn hosts(&self) -> Vec<String> {
        vec![self.this.0.host().to_string(), "mb".to_string()]
    }

    fn sessions<'a>(
        &'a self,
        audience: tenawa_session::Audience,
        host: Option<&'a str>,
    ) -> BoxFuture<'a, Vec<tenawa_tools::ComputerSessions>> {
        Box::pin(async move {
            let mut answers = Vec::new();
            if host.is_none_or(|host| host == self.this.0.host()) {
                answers.extend(tenawa_tools::Computers::sessions(&self.this, audience, host).await);
            }
            if host.is_none_or(|host| host == "mb") {
                let terminal = tenawa_session::TerminalInput {
                    address: "t1".to_string(),
                    name: Some("remote".to_string()),
                    cwd: "/mb/work".to_string(),
                    ..tenawa_session::TerminalInput::default()
                };
                let marks = tenawa_session::HostContext { host: "mb".to_string(), ..Default::default() };
                let agents = |_: &str, _: &[String]| None;
                let mut sessions = tenawa_session::build_sessions(&marks, &[terminal], &agents, audience);
                for row in &mut sessions.rows {
                    row.id = row.qualified_id();
                }
                answers
                    .push(tenawa_tools::ComputerSessions { host: "mb".to_string(), sessions: Ok(sessions) });
            }
            answers
        })
    }

    fn hidden(&self) -> BoxFuture<'_, ToolResult<tenawa_tools::HiddenSessions>> {
        Box::pin(async { Ok(tenawa_tools::HiddenSessions::new()) })
    }

    fn run<'a>(
        &'a self,
        _host: &'a str,
        _caller: &'a Caller,
        _tool: &'a str,
        _input: Value,
    ) -> BoxFuture<'a, ToolResult> {
        Box::pin(async { Err(ToolError::new(ErrorCode::Internal, "nothing is handed over here")) })
    }
}

fn addresses(bench: &Bench) -> Addresses {
    Addresses::new(&bench.settings(), loopback(4100))
}

fn page_of(served: &Served) -> (u16, String) {
    match served {
        Served::Page { status, html } => (*status, html.clone()),
        Served::Wait { .. } => panic!("told to wait"),
        Served::Busy => panic!("all places busy"),
        Served::File(_) | Served::FarFile(_) => panic!("a file, no page"),
        Served::UploadPage(_) => panic!("the page of an upload, no page of a download"),
        Served::Said { status, text } => panic!("said {status}: {text}"),
    }
}

fn file_of(served: Served) -> Download {
    match served {
        Served::File(download) => *download,
        other => panic!("no file: {:?}", page_of(&other)),
    }
}

/// Let the tasks that were woken run: a few turns, never a wait.
async fn settle() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

/// A transfer under way: its link is taken and nothing was read yet; `(scene, ticket, body)`.
///
/// The transfer's own task has run once when this returns, so its first
/// wait is counted from here. Without that turn a test that moves the
/// clock right away can move it before the task ever looked at it: `take`
/// waits for nothing when the file was opened before its first look at
/// the opening, and the task's first wait then starts after the move
/// (seen on Linux, 2026-12-05: the revoke test found no ended transfer).
async fn under_way(name: &str) -> (Scene, String, FileBody) {
    let scene = scene(name);
    let (ticket, _) = made(&scene).await;
    let settings = scene.bench.settings();
    let download = file_of(take(&scene.bench.remote, &settings, Some(&ticket)).await);
    settle().await;
    (scene, ticket, download.body)
}

/// Count `times` requests as wrong addresses, so that the next one is the last that is answered.
fn fill_the_count(bench: &Bench, times: u32) {
    for _ in 0..times {
        bench.remote.limits().wrong_ticket(bench.remote.now()).unwrap();
    }
}

// ================ uploads ================

/// The sender of a body: what it sends, when the test sends it. Dropping
/// the sender is the end of the body; an `Err` is a body that breaks.
type Sender = tokio::sync::mpsc::UnboundedSender<std::io::Result<Bytes>>;

/// The body of a request as `receive` reads it: the frames the test
/// sends, and the length it declares (`None`: no length, as with a
/// chunked body).
struct Fed {
    frames: tokio::sync::mpsc::UnboundedReceiver<std::io::Result<Bytes>>,
    declared: Option<u64>,
}

impl Body for Fed {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
        self.frames.poll_recv(cx).map(|item| item.map(|frame| frame.map(Frame::data)))
    }

    fn size_hint(&self) -> SizeHint {
        self.declared.map_or_else(SizeHint::default, SizeHint::with_exact)
    }
}

fn fed(declared: Option<u64>) -> (Sender, Fed) {
    let (sender, frames) = tokio::sync::mpsc::unbounded_channel();
    (sender, Fed { frames, declared })
}

/// A body that says whether anybody looked at it.
struct Spy(Arc<std::sync::atomic::AtomicBool>);

impl Body for Spy {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
        self.0.store(true, Ordering::SeqCst);
        Poll::Ready(None)
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(10)
    }
}

fn bytes_of(length: usize) -> Bytes {
    Bytes::from((0..length).map(|index| u8::try_from(index * 7 % 251).unwrap()).collect::<Vec<u8>>())
}

fn maker_caller(scene: &Scene) -> Caller {
    Caller::connection("bot", Level::Full).with_connection_id(scene.maker.as_str())
}

/// An upload link made by the connection of the scene: `(ticket, request, the answer)`.
async fn upload_link(scene: &Scene) -> (String, String, Value) {
    let input = json!({"action": "upload", "id": scene.session});
    let answer = scene.bench.remote.dispatcher().call(&maker_caller(scene), "file_link", input).await;
    let answer = answer.unwrap();
    let ticket = answer["url"].as_str().unwrap().rsplit('=').next().unwrap().to_string();
    let request = answer["request"].as_str().unwrap().to_string();
    (ticket, request, answer)
}

/// `status` of `request`, asked by the connection of the scene.
async fn status_of(scene: &Scene, request: &str) -> ToolResult {
    let input = json!({"action": "status", "request": request});
    scene.bench.remote.dispatcher().call(&maker_caller(scene), "file_link", input).await
}

/// The press of an upload: `receive` as its own task.
fn put(scene: &Scene, ticket: &str, name: Option<&str>, body: Fed) -> tokio::task::JoinHandle<Served> {
    let (remote, settings) = (scene.bench.remote.clone(), scene.bench.settings());
    let (ticket, name) = (ticket.to_string(), name.map(str::to_string));
    tokio::spawn(async move { receive(&remote, &settings, Some(&ticket), name.as_deref(), body).await })
}

/// What the request of a `put` answered, within a bound (a request that is
/// never answered fails the test instead of hanging it).
async fn answered(task: tokio::task::JoinHandle<Served>) -> Served {
    tokio::time::timeout(Duration::from_secs(20), task)
        .await
        .unwrap_or_else(|_| panic!("the request was never answered"))
        .unwrap()
}

/// The request of a `put` has ended: nothing is asked of its answer.
async fn ended(task: tokio::task::JoinHandle<Served>) {
    answered(task).await;
}

/// Wait, within a bound, until `cond` holds. (A pause that does not use the
/// blocking pool, which a test may hold, nor the clock, which it may have
/// stopped.)
async fn until(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..5000 {
        if cond() {
            return;
        }
        tokio::task::yield_now().await;
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("{what} never happened");
}

/// What a short plain answer said: `(status, text)`.
fn plainly(served: Served) -> (u16, &'static str) {
    match served {
        Served::Said { status, text } => (status, text),
        other => panic!("not a short answer: {}", plainly_page(&other)),
    }
}

fn received_of(scene: &Scene) -> PathBuf {
    scene.work.join("tenawa-received")
}

fn received(name: &str) -> Received {
    Received { path: PathBuf::from("/nowhere/tenawa-received").join(name), name: name.to_string(), bytes: 10 }
}

/// What a refusal of `status` for a session out of sight holds: the answer of an unknown request, and
/// none of what a received file would have told (`path`, `name`, `bytes`).
fn tells_nothing_of_the_file(refusal: &ToolError, unknown: &ToolError, told: &Value) {
    assert_eq!(refusal.code, ErrorCode::NotFound);
    assert_eq!(refusal.to_json(), unknown.to_json(), "the answer of a request nobody made");
    let text = refusal.to_json().to_string();
    for key in ["path", "name", "bytes"] {
        assert!(refusal.to_json().get(key).is_none(), "{key} is told: {text}");
        let held = told[key].to_string();
        assert!(!text.contains(held.trim_matches('"')), "{key} ({held}) is in the refusal: {text}");
    }
}

/// The state `status` tells of `request`.
async fn state_of_request(scene: &Scene, request: &str) -> String {
    status_of(scene, request).await.unwrap()["state"].as_str().unwrap().to_string()
}

/// A description of what was served, for a failed assertion.
fn plainly_page(served: &Served) -> String {
    match served {
        Served::Page { status, .. } => format!("page {status}"),
        Served::UploadPage(_) => "the upload page".to_string(),
        Served::Said { status, text } => format!("said {status}: {text}"),
        Served::Wait { .. } => "told to wait".to_string(),
        Served::Busy => "busy".to_string(),
        Served::File(_) | Served::FarFile(_) => "a file".to_string(),
    }
}

/// A runtime of one thread, with one blocking thread that the test holds:
/// `(runtime, release)`. While it is held nothing in the blocking pool runs
/// (a write of a piece, the making of a folder, the putting of a file under
/// its name), and what is asked of the pool waits; the runtime's own
/// thread goes on. Letting `release` go (or sending to it) frees the pool.
fn runtime_with_the_pool_held() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap()
}

/// Hold the one blocking thread until the returned sender is used.
async fn hold_the_pool() -> std::sync::mpsc::Sender<()> {
    let (release, held) = std::sync::mpsc::channel::<()>();
    let (started, hold_started) = tokio::sync::oneshot::channel::<()>();
    tokio::task::spawn_blocking(move || {
        let _ = started.send(());
        let _ = held.recv();
    });
    hold_started.await.unwrap();
    release
}

/// What the tool says to `input`, made while the pool is held; the session
/// is hidden (or, with `ends`, finished) while the call waits for the
/// pool, which is then released.
async fn asked_while_the_pool_waits(scene: &Scene, input: Value, ends: bool) -> ToolError {
    let release = hold_the_pool().await;
    let (remote, caller) = (scene.bench.remote.clone(), maker_caller(scene));
    let task = tokio::spawn(async move { remote.dispatcher().call(&caller, "file_link", input).await });
    // Drive the call until it is parked at the hop (the pool is held, the runtime has nothing else to do).
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
    assert!(!task.is_finished(), "the call waits for the pool");
    let store = scene.bench.remote.store();
    if ends {
        scene.bench.fake.finish(&scene.session, 0);
    } else {
        store.set_mark(Mark::Hidden, &scene.session).unwrap();
    }
    release.send(()).unwrap();
    let told = task.await.unwrap();
    if !ends {
        store.clear_mark(Mark::Hidden, &scene.session).unwrap();
    }
    told.unwrap_err()
}

/// Empty the place of `tenawa-received` (what a test makes of it is made
/// after the link, which leaves nothing there: a test does not lean on that).
fn clear_received(scene: &Scene) {
    let _ = std::fs::remove_dir(received_of(scene));
}
