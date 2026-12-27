#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The capture entry against the in-memory engine (what it asks of the
//! engine, what it does when things go wrong, how long it may take), and the
//! decisions of the whole command inside a scratch home.

mod common;

use common::{
    Pty, SERVICE_SOCKET, TIMING_ATTEMPTS, all_sessions, client, eventually, fastest_of, fastest_of_up_to,
    serve_at, serve_inside_channel, write_settings,
};
use rustix::termios::{LocalModes, Termios, tcgetattr};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tenawa_capture::{
    CapturePlan, Failure, Holder, Outcome, ProcessFacts, Shell, Skip, Window, WindowNotifier, capture,
    is_captured, run_command,
};
use tenawa_engine::fake::FakeEngine;
use tenawa_engine::{
    AttachBackend, AttachEvent, AttachRequest, Attachment, BoxFuture, ChangeStream, Engine, EngineError,
    EngineExt, SubscribeOptions, Terminal,
};
use tenawa_testkit::EngineSpace;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;

const HOLDER: u32 = 4242;

/// Stands in for the running tenawa service: a socket that takes every
/// connection. One for each thread, removed when the thread ends.
struct ServiceStandIn {
    folder: PathBuf,
}

impl Drop for ServiceStandIn {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

thread_local! {
    static SERVICE: ServiceStandIn = {
        static MADE: AtomicU64 = AtomicU64::new(0);
        let made = MADE.fetch_add(1, Ordering::Relaxed);
        let folder = PathBuf::from("/tmp").join(format!("tenawa-service-{}-{made}", std::process::id()));
        // An earlier run with this process number may have left the folder, its socket in it.
        let _ = std::fs::remove_dir_all(&folder);
        serve_at(&folder.join(SERVICE_SOCKET));
        ServiceStandIn { folder }
    };
}

/// The socket of this thread's stand-in service.
fn service() -> PathBuf {
    SERVICE.with(|stand_in| stand_in.folder.join(SERVICE_SOCKET))
}

fn plan(time_limit: Duration) -> CapturePlan {
    CapturePlan {
        shell: Shell::Zsh,
        login: true,
        cwd: Some(PathBuf::from("/work/here")),
        env: BTreeMap::from([("MY_SETTING".to_string(), "kept".to_string())]),
        holder: Holder::new(HOLDER),
        service: service(),
        time_limit,
        started: Instant::now(),
    }
}

fn mode_of(tty: &File) -> Termios {
    tcgetattr(tty).unwrap()
}

fn is_raw(tty: &File) -> bool {
    !mode_of(tty).local_modes.contains(LocalModes::ICANON)
}

/// The sessions the in-memory engine holds that this holder started.
fn own_sessions(fake: &FakeEngine) -> Vec<Value> {
    (1..20)
        .filter_map(|number| fake.record(&format!("t{number}")))
        .filter(|record| record["labels"]["tenawa.holder"] == json!(HOLDER.to_string()))
        .collect()
}

struct Captured {
    fake: FakeEngine,
    pty: Pty,
    tty: File,
    session: String,
    capturing: JoinHandle<Outcome>,
}

/// A window of 90x30 captured into the in-memory engine.
async fn captured() -> Captured {
    let fake = FakeEngine::new();
    let pty = Pty::open(90, 30);
    let tty = pty.window_file();
    let mut window = Window::new(pty.window_file()).unwrap();
    let capturing = tokio::spawn({
        let fake = fake.clone();
        async move { capture(&fake, &plan(Duration::from_secs(5)), &mut window).await }
    });
    eventually("the window to be attached", || {
        (!fake.calls_of("terminal.attach").is_empty() && is_raw(&tty)).then_some(())
    });
    let session = own_sessions(&fake)[0]["address"].as_str().unwrap().to_string();
    Captured { fake, pty, tty, session, capturing }
}

impl Captured {
    async fn outcome(&mut self) -> Outcome {
        tokio::time::timeout(common::PATIENCE, &mut self.capturing)
            .await
            .expect("capture did not end")
            .unwrap()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_session_inherits_folder_environment_and_size_and_names_its_holder() {
    let mut scene = captured().await;
    assert_eq!(
        scene.fake.calls_of("terminal.run"),
        [json!({
            "argv": ["zsh", "-l"],
            "cwd": "/work/here",
            "env": {"MY_SETTING": "kept"},
            "labels": {"tenawa.origin": "captured", "tenawa.holder": "4242"},
            "size": {"cols": 90, "rows": 30},
            "no_parent": true,
        })]
    );
    assert_eq!(
        scene.fake.calls_of("terminal.attach"),
        [json!({"terminal": scene.session, "cols": 90, "rows": 30})]
    );
    // Bytes flow: what is typed reaches the session, what it prints reaches the window.
    scene.pty.type_bytes(b"ls\r");
    eventually("the typed keys", || (scene.fake.typed(&scene.session) == b"ls\r").then_some(()));
    scene.fake.output(&scene.session, b"file-a file-b");
    scene.pty.wait_text("file-a file-b");

    let mode_before_exit = is_raw(&scene.tty);
    scene.fake.finish(&scene.session, 42);
    assert_eq!(scene.outcome().await, Outcome::Ended { session: scene.session.clone(), exit_code: 42 });
    assert!(mode_before_exit && !is_raw(&scene.tty), "raw while attached, restored afterwards");
}

/// An ended session is in no list and takes nothing: nobody needs its
/// record, which still holds its screen. The holder removes it before it
/// gives the exit code.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_has_ended_leaves_no_record_in_the_engine() {
    let mut scene = captured().await;
    scene.fake.finish(&scene.session, 7);
    assert_eq!(scene.outcome().await, Outcome::Ended { session: scene.session.clone(), exit_code: 7 });
    assert_eq!(scene.fake.calls_of("terminal.rm"), [json!({"terminal": scene.session})]);
    assert_eq!(scene.fake.record(&scene.session), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_that_cannot_be_removed_takes_nothing_from_the_exit_code() {
    let mut scene = captured().await;
    scene.fake.fail_next("terminal.rm", EngineError::Protocol("not today".to_string()));
    scene.fake.finish(&scene.session, 7);
    assert_eq!(scene.outcome().await, Outcome::Ended { session: scene.session.clone(), exit_code: 7 });
    // It is left for the service, which removes it once this holder is gone.
    assert_eq!(scene.fake.record(&scene.session).unwrap()["state"], "finished");
}

/// The window's shell waits for the exit code: an engine that does not
/// answer the removal holds it back for a moment, never for long.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_engine_that_does_not_answer_the_removal_does_not_hold_the_exit_code_back() {
    let engine = Arc::new(SlowEngine::new(&[("terminal.rm", SLOW)]));
    let pty = Pty::open(90, 30);
    let tty = pty.window_file();
    let mut window = Window::new(pty.window_file()).unwrap();
    let capturing = tokio::spawn({
        let engine = engine.clone();
        async move { capture(&*engine, &plan(Duration::from_secs(5)), &mut window).await }
    });
    eventually("the window to be attached", || {
        (!engine.fake.calls_of("terminal.attach").is_empty() && is_raw(&tty)).then_some(())
    });
    let session = own_sessions(&engine.fake)[0]["address"].as_str().unwrap().to_string();
    let ended = std::time::Instant::now();
    engine.fake.finish(&session, 5);
    let outcome = tokio::time::timeout(common::PATIENCE, capturing).await.expect("capture did not end");
    assert_eq!(outcome.unwrap(), Outcome::Ended { session, exit_code: 5 });
    assert!(ended.elapsed() < SLOW / 3, "the exit code came after {:?}", ended.elapsed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn when_the_window_goes_away_the_session_is_ended_at_once_and_leaves_no_record() {
    let mut scene = captured().await;
    scene.pty.close();
    assert_eq!(scene.outcome().await, Outcome::WindowGone { session: scene.session.clone(), ended: true });
    assert_eq!(scene.fake.calls_of("terminal.kill"), [json!({"terminal": scene.session})]);
    assert_eq!(scene.fake.calls_of("terminal.rm"), [json!({"terminal": scene.session})]);
    assert_eq!(scene.fake.record(&scene.session), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_could_not_be_ended_is_left_as_it_is() {
    let mut scene = captured().await;
    scene.fake.fail_next("terminal.kill", EngineError::Protocol("not today".to_string()));
    scene.pty.close();
    assert_eq!(scene.outcome().await, Outcome::WindowGone { session: scene.session.clone(), ended: false });
    // Nothing is asked to be removed that was not ended: the service looks after it.
    assert!(scene.fake.calls_of("terminal.rm").is_empty());
    assert_eq!(scene.fake.record(&scene.session).unwrap()["state"], "live");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_kept_session_stays_when_its_window_goes_away() {
    let mut scene = captured().await;
    // "Keep" is whatever the label says at the moment the window goes.
    scene
        .fake
        .call("terminal.label", json!({"terminal": scene.session, "labels": {"tenawa.kept": "true"}}), None)
        .await
        .unwrap();
    scene.pty.close();
    assert_eq!(scene.outcome().await, Outcome::WindowGone { session: scene.session.clone(), ended: false });
    assert_eq!(scene.fake.record(&scene.session).unwrap()["state"], "live");
    assert!(scene.fake.calls_of("terminal.kill").is_empty());
    assert!(scene.fake.calls_of("terminal.rm").is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_whose_labels_cannot_be_read_is_not_ended() {
    let mut scene = captured().await;
    // The engine cannot say what the session's labels are just as the window
    // goes: nobody knows whether it was kept, so it is left to the service.
    scene.fake.fail_next("terminal.get", EngineError::Protocol("no record today".to_string()));
    scene.pty.close();
    assert_eq!(scene.outcome().await, Outcome::WindowGone { session: scene.session.clone(), ended: false });
    assert_eq!(scene.fake.record(&scene.session).unwrap()["state"], "live");
    assert!(scene.fake.calls_of("terminal.kill").is_empty());
}

/// Capture into `engine` with a fresh window; the window's mode and whatever
/// was drawn on it come back with the outcome.
async fn attempt<E: Engine>(engine: &E, plan: &CapturePlan) -> (Outcome, bool, Vec<u8>) {
    let pty = Pty::open(90, 30);
    let tty = pty.window_file();
    let before = mode_of(&tty);
    let mut window = Window::new(pty.window_file()).unwrap();
    // An attempt that fails is over within its limit; one that wrongly goes
    // on would wait for its session forever.
    let outcome = tokio::time::timeout(Duration::from_secs(900), capture(engine, plan, &mut window))
        .await
        .expect("the attempt did not fail: it attached the window");
    let after = mode_of(&tty);
    let untouched = before.local_modes == after.local_modes
        && before.input_modes == after.input_modes
        && before.output_modes == after.output_modes;
    (outcome, untouched, pty.raw())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_engine_that_is_down_means_no_capture_and_an_untouched_window() {
    let fake = FakeEngine::new();
    fake.set_down(true);
    let (outcome, untouched, drawn) = attempt(&fake, &plan(Duration::from_secs(1))).await;
    assert!(matches!(&outcome, Outcome::Failed(Failure::Engine(error)) if error.is_down()), "{outcome:?}");
    assert!(untouched && drawn.is_empty());
    assert_eq!(outcome.stdout(), "");
    // Nothing was started, so there is nothing to look for or undo.
    let methods: Vec<String> = fake.calls().into_iter().map(|call| call.method).collect();
    assert_eq!(methods, ["terminal.run"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_service_nothing_is_asked_of_the_engine() {
    let fake = FakeEngine::new();
    let nowhere = PathBuf::from("/tmp").join(format!("tenawa-no-service-{}.sock", std::process::id()));
    let plan = CapturePlan { service: nowhere, ..plan(Duration::from_secs(1)) };
    let pty = Pty::open(90, 30);
    let mut window = Window::new(pty.window_file()).unwrap();
    // A capture that wrongly went ahead would hold the window until its session ends.
    let outcome = tokio::time::timeout(common::PATIENCE, capture(&fake, &plan, &mut window))
        .await
        .expect("the window was captured without the service");
    assert!(matches!(outcome, Outcome::Failed(Failure::ServiceUnreachable(_))), "{outcome:?}");
    assert_eq!(outcome.stdout(), "");
    assert!(pty.raw().is_empty());
    assert!(fake.calls().is_empty(), "the engine was asked: {:?}", fake.calls());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_start_means_no_capture() {
    let fake = FakeEngine::new();
    fake.fail_next("terminal.run", EngineError::Protocol("no shell today".to_string()));
    let (outcome, untouched, drawn) = attempt(&fake, &plan(Duration::from_secs(1))).await;
    assert!(matches!(outcome, Outcome::Failed(Failure::Engine(EngineError::Protocol(_)))), "{outcome:?}");
    assert!(untouched && drawn.is_empty());
    assert!(fake.calls_of("terminal.attach").is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_cannot_be_attached_is_ended_and_removed() {
    let fake = FakeEngine::new();
    fake.fail_next("terminal.attach", EngineError::Protocol("no stream today".to_string()));
    let (outcome, untouched, drawn) = attempt(&fake, &plan(Duration::from_secs(1))).await;
    assert!(matches!(outcome, Outcome::Failed(Failure::Engine(EngineError::Protocol(_)))), "{outcome:?}");
    assert!(untouched && drawn.is_empty());
    assert_eq!(fake.calls_of("terminal.run").len(), 1);
    assert!(own_sessions(&fake).is_empty(), "the half-made session is gone: {:?}", own_sessions(&fake));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_without_a_size_is_not_captured() {
    let fake = FakeEngine::new();
    let pty = Pty::open(0, 0);
    let mut window = Window::new(pty.window_file()).unwrap();
    let outcome =
        tokio::time::timeout(common::PATIENCE, capture(&fake, &plan(Duration::from_secs(1)), &mut window))
            .await
            .expect("the window was captured although it has no size");
    assert!(matches!(outcome, Outcome::Failed(Failure::Window(_))), "{outcome:?}");
    assert!(fake.calls().is_empty());
}

/// The in-memory engine, answering some functions late: the engine does the
/// work at once, but its answer takes this long to arrive.
struct SlowEngine {
    fake: FakeEngine,
    delays: HashMap<&'static str, Duration>,
    /// A function whose answer arrives unreadable, although the work was done.
    garbled: Option<&'static str>,
}

impl SlowEngine {
    fn new(delays: &[(&'static str, Duration)]) -> SlowEngine {
        SlowEngine { fake: FakeEngine::new(), delays: delays.iter().copied().collect(), garbled: None }
    }

    async fn late(&self, method: &str) {
        if let Some(delay) = self.delays.get(method) {
            tokio::time::sleep(*delay).await;
        }
    }
}

impl Engine for SlowEngine {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        Box::pin(async move {
            let answer = self.fake.call(method, params, timeout).await;
            self.late(method).await;
            if self.garbled == Some(method) {
                return Err(EngineError::Protocol("half an answer".to_string()));
            }
            answer
        })
    }

    fn subscribe(&self, options: SubscribeOptions) -> ChangeStream {
        self.fake.subscribe(options)
    }

    fn attach(&self, request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>> {
        Box::pin(async move {
            let answer = self.fake.attach(request).await;
            self.late("terminal.attach").await;
            answer
        })
    }
}

const LIMIT: Duration = Duration::from_millis(1000);
const SLOW: Duration = Duration::from_secs(30);
const UNDO_STEP: Duration = Duration::from_millis(60);

#[tokio::test(start_paused = true)]
async fn a_start_that_answers_too_late_gives_up_within_the_limit_and_undoes_itself() {
    // The answers needed for undoing take a moment too: time is held back for them.
    let engine = SlowEngine::new(&[
        ("terminal.run", SLOW),
        ("terminal.list", UNDO_STEP),
        ("terminal.kill", UNDO_STEP),
        ("terminal.rm", UNDO_STEP),
    ]);
    let plan = plan(LIMIT);
    let (outcome, untouched, drawn) = attempt(&engine, &plan).await;
    assert_eq!(outcome, Outcome::Failed(Failure::TimeLimit(LIMIT)));
    assert!(plan.started.elapsed() <= LIMIT, "gave up after {:?}", plan.started.elapsed());
    assert!(untouched && drawn.is_empty());
    // The engine had started the session although its answer never came:
    // it is found by its holder and ended.
    assert_eq!(engine.fake.calls_of("terminal.run").len(), 1);
    assert!(own_sessions(&engine.fake).is_empty(), "{:?}", own_sessions(&engine.fake));
}

#[tokio::test(start_paused = true)]
async fn a_start_whose_answer_cannot_be_read_is_looked_for_and_undone() {
    let engine = SlowEngine { garbled: Some("terminal.run"), ..SlowEngine::new(&[]) };
    let (outcome, untouched, drawn) = attempt(&engine, &plan(LIMIT)).await;
    assert!(matches!(outcome, Outcome::Failed(Failure::Engine(EngineError::Protocol(_)))), "{outcome:?}");
    assert!(untouched && drawn.is_empty());
    assert_eq!(engine.fake.calls_of("terminal.run").len(), 1);
    assert!(own_sessions(&engine.fake).is_empty(), "{:?}", own_sessions(&engine.fake));
}

/// Process ids are given out again. A kept session whose holder died long
/// ago may carry the id this capture has now; undoing a capture that failed
/// must not end it: only what this attempt started is undone.
#[tokio::test(start_paused = true)]
async fn undoing_a_failed_capture_leaves_a_kept_session_of_an_earlier_holder_alone() {
    let engine = SlowEngine { garbled: Some("terminal.run"), ..SlowEngine::new(&[]) };
    let labels = |kept: bool| {
        let mut labels = json!({"tenawa.origin": "captured", "tenawa.holder": HOLDER.to_string()});
        if kept {
            labels["tenawa.kept"] = json!("true");
        }
        json!({"labels": labels})
    };
    let kept = engine.fake.add_terminal(labels(true));
    // Not kept, and under this holder's id: nothing tells it from what the
    // attempt left behind, so it goes with it (as it always did).
    let not_kept = engine.fake.add_terminal(labels(false));

    let (outcome, untouched, _) = attempt(&engine, &plan(LIMIT)).await;
    assert!(matches!(outcome, Outcome::Failed(Failure::Engine(EngineError::Protocol(_)))), "{outcome:?}");
    assert!(untouched);
    assert_eq!(engine.fake.calls_of("terminal.run").len(), 1);
    let left = own_sessions(&engine.fake);
    assert_eq!(left.len(), 1, "what the attempt started is undone, the kept session stays: {left:?}");
    assert_eq!((&left[0]["address"], &left[0]["state"]), (&json!(kept), &json!("live")));
    assert_eq!(engine.fake.record(&not_kept), None);
}

#[tokio::test(start_paused = true)]
async fn an_attach_that_answers_too_late_gives_up_within_the_limit_and_undoes_itself() {
    let engine = SlowEngine::new(&[
        ("terminal.attach", SLOW),
        ("terminal.kill", UNDO_STEP),
        ("terminal.rm", UNDO_STEP),
    ]);
    let plan = plan(LIMIT);
    let (outcome, untouched, drawn) = attempt(&engine, &plan).await;
    assert_eq!(outcome, Outcome::Failed(Failure::TimeLimit(LIMIT)));
    assert!(plan.started.elapsed() <= LIMIT, "gave up after {:?}", plan.started.elapsed());
    assert!(untouched && drawn.is_empty());
    assert!(own_sessions(&engine.fake).is_empty(), "{:?}", own_sessions(&engine.fake));
}

#[tokio::test(start_paused = true)]
async fn undoing_never_takes_capture_past_the_limit() {
    // Every answer is late, the ones needed for undoing included.
    let engine = SlowEngine::new(&[
        ("terminal.run", SLOW),
        ("terminal.list", SLOW),
        ("terminal.kill", SLOW),
        ("terminal.rm", SLOW),
    ]);
    let plan = plan(LIMIT);
    let (outcome, ..) = attempt(&engine, &plan).await;
    assert_eq!(outcome, Outcome::Failed(Failure::TimeLimit(LIMIT)));
    assert_eq!(plan.started.elapsed(), LIMIT, "the whole attempt ends exactly at the limit");

    let engine = SlowEngine::new(&[("terminal.attach", SLOW), ("terminal.kill", SLOW)]);
    let plan = self::plan(LIMIT);
    let (outcome, ..) = attempt(&engine, &plan).await;
    assert_eq!(outcome, Outcome::Failed(Failure::TimeLimit(LIMIT)));
    assert_eq!(plan.started.elapsed(), LIMIT);
}

#[tokio::test(start_paused = true)]
async fn the_limit_counts_from_when_the_attempt_began() {
    let engine = SlowEngine::new(&[("terminal.run", Duration::from_millis(400))]);
    // 700 ms of the second were already spent before the engine was asked.
    let plan = plan(LIMIT);
    tokio::time::sleep(Duration::from_millis(700)).await;
    let (outcome, ..) = attempt(&engine, &plan).await;
    assert_eq!(outcome, Outcome::Failed(Failure::TimeLimit(LIMIT)));
    assert!(plan.started.elapsed() <= LIMIT);
}

#[tokio::test(start_paused = true)]
async fn looking_for_the_service_counts_against_the_limit_too() {
    let fake = FakeEngine::new();
    // The whole second was spent before anything was asked.
    let plan = plan(LIMIT);
    tokio::time::sleep(LIMIT).await;
    let (outcome, ..) = attempt(&fake, &plan).await;
    assert_eq!(outcome, Outcome::Failed(Failure::TimeLimit(LIMIT)));
    assert!(fake.calls().is_empty(), "the engine was asked: {:?}", fake.calls());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_limit_too_large_to_be_a_point_in_time_is_simply_a_long_one() {
    let fake = FakeEngine::new();
    fake.set_down(true);
    let (outcome, ..) = attempt(&fake, &plan(Duration::MAX)).await;
    assert!(matches!(&outcome, Outcome::Failed(Failure::Engine(error)) if error.is_down()), "{outcome:?}");
}

// ---- The engine goes away while a window is captured ----

/// The in-memory engine, except that the first attach stream is one the test
/// holds the far side of, so that the test can cut it like a restarting
/// engine does.
struct RestartingEngine {
    fake: FakeEngine,
    first_stream: Mutex<Option<oneshot::Sender<AttachBackend>>>,
}

impl RestartingEngine {
    fn new() -> (Arc<RestartingEngine>, oneshot::Receiver<AttachBackend>) {
        let (sender, first_stream) = oneshot::channel();
        let engine = RestartingEngine { fake: FakeEngine::new(), first_stream: Mutex::new(Some(sender)) };
        (Arc::new(engine), first_stream)
    }
}

impl Engine for RestartingEngine {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        self.fake.call(method, params, timeout)
    }

    fn subscribe(&self, options: SubscribeOptions) -> ChangeStream {
        self.fake.subscribe(options)
    }

    fn attach(&self, request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>> {
        let first = self.first_stream.lock().unwrap().take();
        match first {
            Some(first) => Box::pin(async move {
                let terminal = Terminal::from_raw(json!({"address": request.terminal})).unwrap();
                let (attachment, backend) = Attachment::open(terminal, json!({}));
                first.send(backend).unwrap();
                Ok(attachment)
            }),
            None => self.fake.attach(request),
        }
    }
}

/// A window captured into an engine whose first stream the test holds.
async fn captured_before_a_restart(
    limit: Duration,
) -> (Arc<RestartingEngine>, AttachBackend, Pty, WindowNotifier, JoinHandle<Outcome>) {
    let (engine, first_stream) = RestartingEngine::new();
    let pty = Pty::open(90, 30);
    let mut window = Window::new(pty.window_file()).unwrap();
    let notifier = window.notifier();
    let capturing = tokio::spawn({
        let engine = engine.clone();
        async move { capture(&*engine, &plan(limit), &mut window).await }
    });
    let stream = first_stream.await.unwrap();
    (engine, stream, pty, notifier, capturing)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_is_attached_again_after_the_engine_came_back() {
    let (engine, stream, mut pty, _, capturing) = captured_before_a_restart(Duration::from_secs(5)).await;
    let session = own_sessions(&engine.fake)[0]["address"].as_str().unwrap().to_string();
    stream.events.send(AttachEvent::Output(b"before the restart".to_vec())).await.unwrap();
    pty.wait_text("before the restart");

    // The engine restarts: the stream is cut, the session lives on.
    drop(stream);
    eventually("the second attach", || (engine.fake.calls_of("terminal.attach").len() == 1).then_some(()));
    assert_eq!(
        engine.fake.calls_of("terminal.attach"),
        [json!({"terminal": session, "cols": 90, "rows": 30})]
    );
    // The window is attached again: keys and output flow as before.
    engine.fake.output(&session, b"after the restart");
    pty.wait_text("after the restart");
    pty.type_bytes(b"still typing");
    eventually("the typed keys", || (engine.fake.typed(&session) == b"still typing").then_some(()));

    engine.fake.finish(&session, 3);
    let outcome = tokio::time::timeout(common::PATIENCE, capturing).await.unwrap().unwrap();
    assert_eq!(outcome, Outcome::Ended { session, exit_code: 3 });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_ended_while_the_engine_was_away_ends_the_window() {
    let (engine, stream, _pty, _, capturing) = captured_before_a_restart(Duration::from_secs(5)).await;
    let session = own_sessions(&engine.fake)[0]["address"].as_str().unwrap().to_string();
    engine.fake.finish(&session, 9);
    drop(stream);
    let outcome = tokio::time::timeout(common::PATIENCE, capturing).await.unwrap().unwrap();
    assert_eq!(outcome, Outcome::Ended { session, exit_code: 9 });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_ended_while_the_engine_was_away_leaves_no_record_either() {
    let (engine, stream, _pty, _, capturing) = captured_before_a_restart(Duration::from_secs(5)).await;
    let session = own_sessions(&engine.fake)[0]["address"].as_str().unwrap().to_string();
    engine.fake.finish(&session, 9);
    drop(stream);
    let outcome = tokio::time::timeout(common::PATIENCE, capturing).await.unwrap().unwrap();
    // What it ended with was read from its record first; then the record went.
    assert_eq!(outcome, Outcome::Ended { session: session.clone(), exit_code: 9 });
    assert_eq!(engine.fake.record(&session), None);
}

#[tokio::test(start_paused = true)]
async fn an_engine_that_stays_away_releases_the_window_to_its_own_shell() {
    let (engine, stream, _pty, _, capturing) = captured_before_a_restart(Duration::from_secs(5)).await;
    let session = own_sessions(&engine.fake)[0]["address"].as_str().unwrap().to_string();
    engine.fake.set_down(true);
    let lost_at = Instant::now();
    drop(stream);
    let outcome = tokio::time::timeout(Duration::from_secs(3600), capturing)
        .await
        .expect("it never stopped waiting for the engine")
        .unwrap();
    assert!(
        matches!(&outcome, Outcome::Released { session: released, .. } if *released == session),
        "{outcome:?}"
    );
    assert_eq!(outcome.stdout(), "", "the window's own shell goes on");
    // It kept trying for a while (an engine restart takes a moment), not forever.
    let waited = lost_at.elapsed();
    assert!(waited >= Duration::from_secs(5) && waited <= Duration::from_secs(60), "{waited:?}");
    assert!(engine.fake.calls_of("terminal.attach").len() >= 2, "it tried more than once");
    // The session was not touched: whether it lives is the service's decision now.
    engine.fake.set_down(false);
    assert_eq!(engine.fake.record(&session).unwrap()["state"], "live");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_that_goes_away_while_the_engine_is_away_ends_the_wait() {
    // Closed by its application, or its process told to hang up.
    for hang_up in [false, true] {
        let (engine, stream, mut pty, notifier, capturing) =
            captured_before_a_restart(Duration::from_secs(5)).await;
        let session = own_sessions(&engine.fake)[0]["address"].as_str().unwrap().to_string();
        engine.fake.set_down(true);
        drop(stream);
        eventually("a second attach", || (engine.fake.calls_of("terminal.attach").len() == 1).then_some(()));
        let gone_at = std::time::Instant::now();
        if hang_up {
            notifier.gone();
        } else {
            pty.close();
        }
        let outcome = tokio::time::timeout(common::PATIENCE, capturing).await.unwrap().unwrap();
        // Nobody can say whether the session was kept: it is left to the service.
        assert_eq!(outcome, Outcome::WindowGone { session, ended: false });
        assert!(
            gone_at.elapsed() < Duration::from_secs(5),
            "it did not wait for the engine: {:?}",
            gone_at.elapsed()
        );
    }
}

// ---- Measuring real time on a computer that may be busy ----

/// `fastest_of` over made-up samples: the fastest it gives, and how many it took.
fn fastest_of_samples(bound_ms: u64, samples_ms: &[u64]) -> (Duration, usize) {
    let mut taken = 0;
    let fastest = fastest_of(Duration::from_millis(bound_ms), || {
        taken += 1;
        Duration::from_millis(samples_ms[taken - 1])
    });
    (fastest, taken)
}

#[test]
fn a_sample_over_the_bound_is_taken_again_a_few_times_and_no_more() {
    let ms = Duration::from_millis;
    // Within the bound at once: one sample, nothing is measured twice.
    assert_eq!(fastest_of_samples(100, &[40, 1, 1]), (ms(40), 1));
    // A slow sample or two prove nothing; the first one within the bound ends it.
    assert_eq!(fastest_of_samples(100, &[900, 40, 1]), (ms(40), 2));
    assert_eq!(fastest_of_samples(100, &[900, 300, 99]), (ms(99), 3));
    // Something that really takes longer does so every time: the caller's
    // check sees a result over the bound, after exactly the allowed samples.
    assert_eq!(TIMING_ATTEMPTS, 3);
    assert_eq!(fastest_of_samples(100, &[900, 300, 100, 1]), (ms(100), 3));
    assert_eq!(fastest_of_samples(100, &[150, 700, 400, 1]), (ms(150), 3));
    // With a number of samples of the caller's choosing: the same rule, and
    // one sample is taken even when none is asked for.
    let up_to = |samples: usize, samples_ms: &[u64]| {
        let mut taken = 0;
        let fastest = fastest_of_up_to(samples, ms(100), || {
            taken += 1;
            ms(samples_ms[taken - 1])
        });
        (fastest, taken)
    };
    assert_eq!(up_to(5, &[500, 400, 300, 200, 150, 1]), (ms(150), 5));
    assert_eq!(up_to(5, &[500, 400, 30, 1, 1]), (ms(30), 3));
    assert_eq!(up_to(0, &[500, 1]), (ms(500), 1));
}

// ---- The whole command, in a scratch home ----

fn facts(space: &EngineSpace, extra: &[(&str, &str)]) -> ProcessFacts {
    let mut env: Vec<(String, String)> = space.env().into_iter().collect();
    env.extend(extra.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())));
    ProcessFacts { env, cwd: Some(space.home()), pid: std::process::id() }
}

const ZSH: [&str; 2] = ["--shell", "zsh"];

#[test]
fn the_command_does_not_capture_by_rule() {
    let space = EngineSpace::new().unwrap();
    let pty = Pty::open(80, 24);
    let window = || Some(pty.window_file());
    let service = space.data_dir().join(SERVICE_SOCKET);
    let run_command =
        |args: &[&str], facts: &ProcessFacts, window| run_command(args, facts, window, Some(&service));

    // Never switched on.
    assert_eq!(run_command(&ZSH, &facts(&space, &[]), window()), Outcome::Skipped(Skip::Disabled));
    // Switched off.
    write_settings(&space, false, 1000);
    assert_eq!(run_command(&ZSH, &facts(&space, &[]), window()), Outcome::Skipped(Skip::Disabled));

    write_settings(&space, true, 1000);
    // No terminal, or something that is not one.
    assert_eq!(run_command(&ZSH, &facts(&space, &[]), None), Outcome::Skipped(Skip::NotInteractive));
    let not_a_terminal = File::open("/dev/null").unwrap();
    assert_eq!(
        run_command(&ZSH, &facts(&space, &[]), Some(not_a_terminal)),
        Outcome::Skipped(Skip::NotInteractive)
    );
    // Already inside an engine session.
    let inside = facts(&space, &[("HC_TERMINAL_ID", "t3")]);
    assert_eq!(run_command(&ZSH, &inside, window()), Outcome::Skipped(Skip::InsideSession));
    // Arguments it does not understand.
    let outcome = run_command(&["--shell", "tcsh"], &facts(&space, &[]), window());
    assert!(matches!(outcome, Outcome::Failed(Failure::Arguments(_))), "{outcome:?}");

    assert!(pty.raw().is_empty(), "nothing was drawn on the window");
    assert!(!space.engine_running(), "no engine was started");
}

#[test]
fn settings_with_a_mistake_mean_the_ordinary_shell() {
    let space = EngineSpace::new().unwrap();
    let pty = Pty::open(80, 24);
    std::fs::write(space.config_dir().join(tenawa_store::SETTINGS_FILE), "[capture]\nenabeld = true\n")
        .unwrap();
    let service = space.data_dir().join(SERVICE_SOCKET);
    let outcome = run_command(&ZSH, &facts(&space, &[]), Some(pty.window_file()), Some(&service));
    assert!(matches!(outcome, Outcome::Failed(Failure::Settings(_))), "{outcome:?}");
    assert_eq!(outcome.stdout(), "");
}

#[test]
fn with_the_engine_off_the_command_gives_up_at_once_and_starts_nothing() {
    let space = EngineSpace::new().unwrap();
    write_settings(&space, true, 1000);
    // The service runs: what is tried here is the engine.
    let service = serve_inside_channel(&space);
    let pty = Pty::open(80, 24);
    let tty = pty.window_file();
    let before = mode_of(&tty);
    let limit = Duration::from_millis(1000);
    let took = fastest_of(limit, || {
        let started = std::time::Instant::now();
        let outcome = run_command(&ZSH, &facts(&space, &[]), Some(pty.window_file()), Some(&service));
        let took = started.elapsed();
        assert!(
            matches!(&outcome, Outcome::Failed(Failure::Engine(error)) if error.is_down()),
            "{outcome:?}"
        );
        assert_eq!(outcome.stdout(), "");
        took
    });
    assert!(took < limit, "took {took:?} at best in {TIMING_ATTEMPTS} tries");
    assert!(!space.engine_running(), "capture never starts an engine");
    assert!(pty.raw().is_empty());
    assert_eq!(mode_of(&tty).local_modes, before.local_modes);
}

#[test]
fn an_engine_that_never_answers_costs_no_more_than_the_limit() {
    let space = EngineSpace::new().unwrap();
    write_settings(&space, true, 400);
    // Something listens on the engine's socket but never says a word.
    std::fs::create_dir_all(space.socket_path().parent().unwrap()).unwrap();
    let silent = UnixListener::bind(space.socket_path()).unwrap();
    let service = serve_inside_channel(&space);
    let pty = Pty::open(80, 24);
    // The limit, plus what starting and ending the attempt may add.
    let bound = Duration::from_millis(400 + 250);
    let took = fastest_of(bound, || {
        let started = std::time::Instant::now();
        let outcome = run_command(&ZSH, &facts(&space, &[]), Some(pty.window_file()), Some(&service));
        let took = started.elapsed();
        assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");
        assert_eq!(outcome.stdout(), "");
        // (No busy computer makes an attempt shorter: this holds every time.)
        assert!(took >= Duration::from_millis(250), "gave up before trying: {took:?}");
        took
    });
    drop(silent);
    assert!(took < bound, "took {took:?} at best in {TIMING_ATTEMPTS} tries, with a limit of 400 ms");
    assert!(pty.raw().is_empty());
}

// ---- The service of this computer: without it the window stays ordinary ----

const BASH: [&str; 2] = ["--shell", "bash"];

/// `run_command` on a thread of its own, given up on after
/// [`common::PATIENCE`]: an attempt that wrongly captures holds the window
/// until its session ends. The outcome and how long it took.
fn run_command_within(space: &EngineSpace, window: File, service: Option<PathBuf>) -> (Outcome, Duration) {
    let facts = facts(space, &[]);
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let outcome = run_command(&BASH, &facts, Some(window), service.as_deref());
        let _ = sender.send((outcome, started.elapsed()));
    });
    receiver.recv_timeout(common::PATIENCE).expect("the attempt did not end: it captured the window")
}

/// With the engine running and `service` not answering, the window stays
/// ordinary, at once, and the engine starts nothing.
fn not_captured_without_the_service(space: &EngineSpace, service: &std::path::Path) {
    let pty = Pty::open(80, 24);
    let tty = pty.window_file();
    let before = mode_of(&tty);
    let limit = Duration::from_millis(1000);
    let took = fastest_of(limit, || {
        let (outcome, took) = run_command_within(space, pty.window_file(), Some(service.to_path_buf()));
        assert!(matches!(&outcome, Outcome::Failed(Failure::ServiceUnreachable(_))), "{outcome:?}");
        assert_eq!(outcome.stdout(), "");
        took
    });
    assert!(took < limit, "took {took:?} at best in {TIMING_ATTEMPTS} tries");
    let sessions = tokio::runtime::Runtime::new().unwrap().block_on(all_sessions(&client(space)));
    assert!(sessions.is_empty(), "the engine started a session: {sessions:?}");
    assert!(pty.raw().is_empty());
    assert_eq!(mode_of(&tty).local_modes, before.local_modes);
}

#[test]
fn with_the_engine_up_and_the_service_off_the_window_stays_ordinary() {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, true, 1000);
    let service = space.data_dir().join(SERVICE_SOCKET);
    assert!(!service.exists());
    not_captured_without_the_service(&space, &service);
}

#[test]
fn a_service_socket_nobody_listens_on_means_the_ordinary_shell_within_the_limit() {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, true, 1000);
    // A service that went away and left its socket behind.
    let service = space.data_dir().join(SERVICE_SOCKET);
    drop(UnixListener::bind(&service).unwrap());
    assert!(service.exists());
    not_captured_without_the_service(&space, &service);
}

#[test]
fn with_the_engine_and_the_service_up_the_window_is_captured() {
    let space = EngineSpace::start().unwrap();
    // Patient: engines start slowly when the tests run side by side.
    write_settings(&space, true, 15_000);
    let service = serve_inside_channel(&space);
    let pty = Pty::open(80, 24);
    let (facts, window) = (facts(&space, &[]), pty.window_file());
    let capturing = std::thread::spawn(move || run_command(&BASH, &facts, Some(window), Some(&service)));

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let engine = client(&space);
    let session = eventually("the window's session", || {
        runtime.block_on(all_sessions(&engine)).into_iter().find(|session| is_captured(&session.labels))
    });
    let tty = pty.window_file();
    eventually("the window to be attached", || is_raw(&tty).then_some(()));
    // Its session ends, and so does the attempt, with its exit code for the window.
    runtime.block_on(engine.kill(&session.address)).unwrap();
    let outcome = capturing.join().unwrap();
    assert!(matches!(outcome, Outcome::Ended { .. }), "{outcome:?}");
}

#[test]
fn without_the_services_location_the_window_stays_ordinary() {
    let space = EngineSpace::new().unwrap();
    write_settings(&space, true, 1000);
    let pty = Pty::open(80, 24);
    let (outcome, _) = run_command_within(&space, pty.window_file(), None);
    assert_eq!(outcome, Outcome::Failed(Failure::NoServiceLocation));
    assert!(pty.raw().is_empty());
}
