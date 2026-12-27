#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! What capture does when the window cannot be put to use the very first
//! time: the session is started and its stream is open, and then the relay
//! cannot begin.
//!
//! This file holds one test and so runs in a process of its own: the test
//! uses up the file descriptors of its process. That is one of the real
//! ways a relay fails to begin (it needs handles of its own on the window),
//! and the one a test can bring about on every system.

mod common;

use common::{Pty, SERVICE_SOCKET, serve_at};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use tenawa_capture::{CapturePlan, Failure, Holder, Outcome, Shell, Window, capture};
use tenawa_engine::fake::FakeEngine;
use tenawa_engine::{
    AttachRequest, Attachment, BoxFuture, ChangeStream, Engine, EngineError, SubscribeOptions,
};
use tokio::time::Instant;

const HOLDER: u32 = 4242;

/// How many file descriptors the test's process may have: few, so that
/// using them up is quick whatever the system allows by default.
const FEW_DESCRIPTORS: u64 = 96;

/// The in-memory engine. The moment it opens the stream to the session,
/// the process runs out of file descriptors: the relay that follows cannot
/// take the handles on the window it needs.
struct NoRoomEngine {
    fake: FakeEngine,
    /// What uses the descriptors up, kept until the test lets go of it.
    used_up: Mutex<Vec<File>>,
}

impl Engine for NoRoomEngine {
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
        let mut used_up = self.used_up.lock().unwrap();
        while let Ok(file) = File::open("/dev/null") {
            used_up.push(file);
        }
        drop(used_up);
        self.fake.attach(request)
    }
}

/// The session is there and its stream is open, but the window cannot be
/// switched to it (the very first time): the capture is undone and the
/// answer is "not captured", so that the ordinary shell opens. Taken for a
/// window that lost its session later on, the session would stay behind,
/// running, with no window in front of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_that_cannot_be_put_to_use_the_first_time_is_not_captured_and_leaves_no_session() {
    let allowed = getrlimit(Resource::Nofile);
    setrlimit(Resource::Nofile, Rlimit { current: Some(FEW_DESCRIPTORS), maximum: allowed.maximum }).unwrap();

    let folder = PathBuf::from("/tmp").join(format!("tenawa-first-relay-{}", std::process::id()));
    let service = folder.join(SERVICE_SOCKET);
    // An earlier run with this process number may have left the folder, its socket in it.
    let _ = std::fs::remove_dir_all(&folder);
    serve_at(&service);
    let pty = Pty::open(90, 30);
    let mut window = Window::new(pty.window_file()).unwrap();
    let engine = NoRoomEngine { fake: FakeEngine::new(), used_up: Mutex::new(Vec::new()) };
    let plan = CapturePlan {
        shell: Shell::Zsh,
        login: false,
        cwd: None,
        env: BTreeMap::new(),
        holder: Holder::new(HOLDER),
        service,
        time_limit: Duration::from_secs(5),
        started: Instant::now(),
    };

    let outcome = capture(&engine, &plan, &mut window).await;
    let held = std::mem::take(&mut *engine.used_up.lock().unwrap());
    assert!(!held.is_empty(), "the descriptors were used up when the stream was opened");
    drop(held);
    let _ = std::fs::remove_dir_all(&folder);

    assert!(matches!(outcome, Outcome::Failed(Failure::Window(_))), "{outcome:?}");
    assert_eq!(outcome.stdout(), "", "nothing is printed: the ordinary shell opens");
    // It got as far as a session with an open stream ...
    assert_eq!(engine.fake.calls_of("terminal.run").len(), 1);
    assert_eq!(engine.fake.calls_of("terminal.attach").len(), 1);
    // ... which was ended and removed again.
    let session = json!({"terminal": "t1"});
    assert_eq!(engine.fake.calls_of("terminal.kill"), std::slice::from_ref(&session));
    assert_eq!(engine.fake.calls_of("terminal.rm"), std::slice::from_ref(&session));
    assert_eq!(engine.fake.record("t1"), None);
}
