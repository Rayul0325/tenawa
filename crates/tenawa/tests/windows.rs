#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! `tenawa run` and `tenawa attach` in a real terminal (a pseudo-terminal
//! standing in for the window), against the isolated engine.

mod common;

use common::{PATIENCE, Service, TENAWA, cli, engine, eventually_async, plain_session, write_settings};
use filedescriptor::FileDescriptor;
use portable_pty::{Child, CommandBuilder, MasterPty};
use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tenawa_capture::{Holder, captured_labels};
use tenawa_engine::{Engine, EngineExt, ListQuery, Terminal};
use tenawa_testkit::EngineSpace;

/// A terminal window with `tenawa <words>` running in it.
struct Window {
    master: Option<Box<dyn MasterPty + Send>>,
    /// The keyboard: a plain handle on the window, so that letting go of it
    /// types nothing (the pseudo-terminal's own writer types an end-of-file
    /// when it is dropped).
    keyboard: Option<FileDescriptor>,
    child: Box<dyn Child + Send + Sync>,
    seen: Arc<Mutex<Vec<u8>>>,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

impl Window {
    fn open(space: &EngineSpace, words: &[&str], env: &[(&str, &str)]) -> Window {
        let pair = tenawa_testkit::window::open_window(30, 100).unwrap();
        let mut command = CommandBuilder::new(TENAWA);
        command.args(words);
        command.env_clear();
        for (key, value) in space.env() {
            command.env(key, value);
        }
        for (key, value) in env {
            command.env(key, value);
        }
        command.cwd(space.home());
        let child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let fd = pair.master.as_raw_fd().unwrap();
        // Non-blocking, so that the reading thread can be stopped and the
        // window really closed (the flag is shared by every handle).
        let mut screen = FileDescriptor::dup(&fd).unwrap();
        screen.set_non_blocking(true).unwrap();
        let keyboard = FileDescriptor::dup(&fd).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (drawn, stopped) = (seen.clone(), stop.clone());
        let reader = thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            while !stopped.load(Ordering::Relaxed) {
                match screen.read(&mut buffer) {
                    Ok(0) => return,
                    Ok(count) => drawn.lock().unwrap().extend_from_slice(&buffer[..count]),
                    Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => return,
                }
            }
        });
        Window {
            master: Some(pair.master),
            keyboard: Some(keyboard),
            child,
            seen,
            stop,
            reader: Some(reader),
        }
    }

    /// The process id of the `tenawa` in the window.
    fn pid(&self) -> u32 {
        self.child.process_id().unwrap()
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.seen.lock().unwrap()).into_owned()
    }

    fn wait_text(&self, text: &str) {
        let started = Instant::now();
        while !self.text().contains(text) {
            assert!(started.elapsed() < PATIENCE, "`{text}` never appeared in the window:\n{}", self.text());
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn type_bytes(&mut self, bytes: &[u8]) {
        let keyboard = self.keyboard.as_mut().unwrap();
        let (mut rest, started) = (bytes, Instant::now());
        while !rest.is_empty() {
            match keyboard.write(rest) {
                Ok(written) => rest = &rest[written..],
                Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                    assert!(started.elapsed() < PATIENCE, "the window does not take input");
                    thread::sleep(Duration::from_millis(1));
                }
                Err(error) => panic!("typing failed: {error}"),
            }
        }
    }

    /// Wait for the program in the window to leave; its exit code.
    fn exit_code(&mut self) -> u32 {
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.exit_code();
            }
            assert!(started.elapsed() < PATIENCE, "the program never left the window:\n{}", self.text());
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Close the window while its program still runs: every handle on it
    /// goes, and the program is told that its terminal hung up.
    fn close(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(reader) = self.reader.take() {
            reader.join().unwrap();
        }
        drop(self.keyboard.take());
        drop(self.master.take());
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.close();
    }
}

async fn sessions(space: &EngineSpace) -> Vec<Terminal> {
    engine(space).list(&ListQuery { all: true, ..ListQuery::default() }).await.unwrap()
}

async fn state_of(space: &EngineSpace, address: &str) -> String {
    engine(space).get(address).await.unwrap().state.clone()
}

async fn holder_of(space: &EngineSpace, address: &str) -> Option<String> {
    engine(space).get(address).await.unwrap().labels.get("tenawa.holder").cloned()
}

/// The one session of the space, once it is there.
async fn only_session(space: &EngineSpace) -> Terminal {
    eventually_async("the session to be started", || async { sessions(space).await.into_iter().next() }).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_shows_a_command_in_the_window_and_leaves_with_its_exit_code() {
    let space = EngineSpace::start().unwrap();
    let script = "echo \"started-$TENAWA_TEST_MARK in $PWD\"; read line; echo \"got-$line\"; exit 7";
    let mut window =
        Window::open(&space, &["run", "/bin/sh", "-c", script], &[("TENAWA_TEST_MARK", "from-the-window")]);

    // The session got the window's environment and folder.
    window.wait_text("started-from-the-window in ");
    assert!(
        window.text().contains(&format!("in {}", space.home().canonicalize().unwrap().display()))
            || window.text().contains(&format!("in {}", space.home().display())),
        "{}",
        window.text()
    );
    let session = only_session(&space).await;
    assert!(session.is_live());
    assert_eq!((session.cols, session.rows), (100, 30), "the session has the window's size");
    assert_eq!(
        session.labels,
        captured_labels(Holder::new(window.pid())),
        "held by the process in the window"
    );
    assert_eq!(session.parent, None);

    // What is typed goes into the session, and the window ends as the command did.
    window.type_bytes(b"hello\r");
    window.wait_text("got-hello");
    assert_eq!(window.exit_code(), 7);
    // The session has ended: the program in the window removed its record
    // before it left.
    assert!(engine(&space).get(&session.address).await.unwrap_err().is_not_found());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_starts_a_bare_name_through_the_launcher_so_that_an_engine_template_cannot_take_its_place() {
    let space = EngineSpace::start().unwrap();
    // The engine has a template named like a program on the search path:
    // started by that bare name, it would run the template's command in its
    // place and type the other words in as a message.
    let templates = space.root().join("config").join("herdr-core").join("templates");
    std::fs::create_dir_all(&templates).unwrap();
    std::fs::write(
        templates.join("sh.md"),
        "---\ndescription: a role\ncommand: /bin/sh -c 'echo TEMPLATE > template-ran; exec /bin/cat'\n---\nDo this.\n",
    )
    .unwrap();
    let listed = engine(&space).call("templates.list", serde_json::json!({}), None).await.unwrap();
    assert_eq!(listed["templates"][0]["name"], "sh", "the engine knows the template");

    let mut window =
        Window::open(&space, &["run", "sh", "-c", "echo up-from-the-program; read line; exit 5"], &[]);
    window.wait_text("up-from-the-program");
    let session = only_session(&space).await;
    assert_eq!(
        session.argv,
        ["/usr/bin/env", "sh", "-c", "echo up-from-the-program; read line; exit 5"],
        "the launcher in front, the other words as they were typed"
    );
    window.type_bytes(b"go\r");
    assert_eq!(window.exit_code(), 5, "the window ends with the program's exit code");
    assert!(!space.home().join("template-ran").exists(), "the template's command did not run");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_ends_the_window_with_the_exit_code_of_a_program_that_ended_before_the_attach() {
    let space = EngineSpace::start().unwrap();
    // The program ends at once, usually before the window can be attached to
    // it: the engine then refuses the attach because the session has
    // finished. Whether the end or the attach comes first is a race, so the
    // same window is opened five times; the branch for an end that came first
    // is seen by at least one of them.
    for _ in 0..5 {
        let mut window = Window::open(&space, &["run", "/bin/sh", "-c", "echo quick; exit 3"], &[]);
        assert_eq!(window.exit_code(), 3, "{}", window.text());
        // What it left is shown. The window's reading thread may still be
        // behind when the program has left: on Linux a program leaves without
        // waiting for its terminal to be read (seen there, 2026-12-05: the
        // text was empty right after the exit in two runs of three), so the
        // text is waited for, within the same bound as everywhere here.
        window.wait_text("quick");
        assert!(sessions(&space).await.is_empty(), "no session, not even an ended record, is left");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_the_window_ends_a_run_session_unless_it_is_kept() {
    let space = EngineSpace::start().unwrap();
    for kept in [false, true] {
        let mut window = Window::open(&space, &["run", "/bin/sh", "-c", "echo up; exec cat"], &[]);
        window.wait_text("up");
        let session = eventually_async("the session to be started", || async {
            sessions(&space).await.into_iter().find(|session| session.is_live())
        })
        .await;
        if kept {
            let keep = BTreeMap::from([("tenawa.kept".to_string(), "true".to_string())]);
            engine(&space).label(&session.address, &keep).await.unwrap();
        }
        window.close();
        // The program in the window leaves once it has tidied up: a session
        // that is not kept is ended, and its record removed.
        window.exit_code();
        if kept {
            assert_eq!(state_of(&space, &session.address).await, "live");
            engine(&space).kill(&session.address).await.unwrap();
        } else {
            assert!(engine(&space).get(&session.address).await.unwrap_err().is_not_found());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_shows_a_session_types_into_it_and_leaves_it_running() {
    let space = EngineSpace::start().unwrap();
    let script = "echo ready; while read line; do echo \"got-$line\"; done";
    let mut request = common::program(&space, "talker", &["/bin/sh", "-c", script]);
    // A captured session whose own window is still there.
    let mut first_holder = common::HolderProcess::start();
    request.labels = captured_labels(Holder::new(first_holder.id()));
    let address = engine(&space).run(&request).await.unwrap().address.clone();

    // By name, as a person would say it.
    let mut window = Window::open(&space, &["attach", "talker"], &[]);
    window.wait_text("ready");
    window.type_bytes(b"ping\r");
    window.wait_text("got-ping");
    // The session's own window is alive: it stays the holder.
    assert_eq!(holder_of(&space, &address).await, Some(first_holder.id().to_string()));

    // Ctrl+\ leaves; the session keeps running, held as before.
    window.type_bytes(&[0x1c]);
    assert_eq!(window.exit_code(), 0);
    assert!(window.text().contains("the session keeps running"), "{}", window.text());
    assert_eq!(state_of(&space, &address).await, "live");
    assert_eq!(holder_of(&space, &address).await, Some(first_holder.id().to_string()));

    // The first window is gone for good (its holder was killed): the one who
    // attaches now holds the session, and stays its holder on leaving.
    first_holder.kill_hard();
    let mut window = Window::open(&space, &["attach", &address], &[]);
    window.wait_text("got-ping");
    eventually_async("the attached process to be the holder", || async {
        (holder_of(&space, &address).await == Some(window.pid().to_string())).then_some(())
    })
    .await;
    let attached = window.pid().to_string();
    window.type_bytes(&[0x1c]);
    assert_eq!(window.exit_code(), 0);
    assert_eq!(holder_of(&space, &address).await, Some(attached));
    assert_eq!(state_of(&space, &address).await, "live");

    // Nothing holds it any more and it is not kept: the service ends it,
    // and removes what it left in the engine.
    write_settings(&space, "[capture]\nholder_check_s = 1\n");
    let _service = Service::start(&space);
    eventually_async("the service to end the session nobody holds", || async {
        engine(&space).get(&address).await.is_err_and(|error| error.is_not_found()).then_some(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn killing_an_attach_does_not_cost_a_living_window_its_session() {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, "[capture]\nholder_check_s = 1\n");
    let service = Service::start(&space);
    // A captured session, not kept, whose own window is alive.
    let window_holder = common::HolderProcess::start();
    let mut request = common::program(&space, "in-use", &["/bin/sh", "-c", "echo ready; exec cat"]);
    request.labels = captured_labels(Holder::new(window_holder.id()));
    let address = engine(&space).run(&request).await.unwrap().address.clone();

    // Somebody attaches from elsewhere, and that attach is killed the hard way.
    let mut attached = Window::open(&space, &["attach", &address], &[]);
    attached.wait_text("ready");
    assert_eq!(holder_of(&space, &address).await, Some(window_holder.id().to_string()));
    let killed = std::process::Command::new("/bin/kill").args(["-9", &attached.pid().to_string()]).status();
    assert!(killed.unwrap().success());
    attached.exit_code();

    // The service looks at it several times and leaves it: its window lives.
    tokio::time::sleep(Duration::from_millis(3500)).await;
    assert_eq!(state_of(&space, &address).await, "live", "{}", service.log());
    assert_eq!(holder_of(&space, &address).await, Some(window_holder.id().to_string()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_takes_over_a_kept_session_whose_window_is_gone() {
    let space = EngineSpace::start().unwrap();
    let mut gone = common::HolderProcess::start();
    let mut labels = captured_labels(Holder::new(gone.id()));
    labels.insert("tenawa.kept".to_string(), "true".to_string());
    let mut request = common::program(&space, "kept", &["/bin/sh", "-c", "echo ready; exec cat"]);
    request.labels = labels;
    let address = engine(&space).run(&request).await.unwrap().address.clone();
    gone.kill_hard();

    let mut window = Window::open(&space, &["attach", "kept"], &[]);
    window.wait_text("ready");
    eventually_async("the attached process to be the holder", || async {
        (holder_of(&space, &address).await == Some(window.pid().to_string())).then_some(())
    })
    .await;
    window.type_bytes(&[0x1c]);
    assert_eq!(window.exit_code(), 0);
    assert_eq!(state_of(&space, &address).await, "live");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_to_an_ordinary_session_leaves_its_labels_alone() {
    let space = EngineSpace::start().unwrap();
    let address = plain_session(&space, "plain", BTreeMap::new()).await;
    let mut window = Window::open(&space, &["attach", &address], &[]);
    window.wait_text("ready");
    window.type_bytes(&[0x1c]);
    assert_eq!(window.exit_code(), 0);
    assert!(engine(&space).get(&address).await.unwrap().labels.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_says_what_is_wrong_with_the_session_it_was_given() {
    let space = EngineSpace::start().unwrap();
    let over = plain_session(&space, "over", BTreeMap::new()).await;
    engine(&space).kill(&over).await.unwrap();

    // (The engine itself refuses two running sessions with one name.)
    for (id, expected) in
        [("nobody", "No running session"), (over.as_str(), "has finished"), ("over", "has finished")]
    {
        let (code, out, err) = cli(&space, &["attach", id]);
        assert_eq!((code, out.as_str()), (1, ""), "{id}");
        assert!(err.contains(expected), "{id}: {err}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_capture_command_captures_a_window_only_while_the_service_runs() {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, "[capture]\nenabled = true\ntime_limit_ms = 15000\n");
    let words = ["capture", "run", "--shell", "bash"];
    // The prompt of the shell inside is set in the start-up file of the
    // scratch home. (Handed over in the environment it does not last
    // everywhere: on Debian and Ubuntu the system's own start-up file for
    // bash sets a prompt whatever the environment says.)
    std::fs::write(space.home().join(".bashrc"), "PS1='captured> '\n").unwrap();
    let env = [("BASH_SILENCE_DEPRECATION_WARNING", "1")];

    // The engine runs, the service does not: nothing is printed, the
    // window's own shell goes on, and the engine started nothing.
    let mut window = Window::open(&space, &words, &env);
    assert_eq!(window.exit_code(), 0);
    assert_eq!(window.text(), "", "nothing is drawn or printed");
    assert!(sessions(&space).await.is_empty(), "{:?}", sessions(&space).await);

    // With the service the window is captured, and its shell's exit code
    // is what the command prints for the window's shell to leave with.
    let _service = Service::start(&space);
    let mut window = Window::open(&space, &words, &env);
    window.wait_text("captured> ");
    let session = only_session(&space).await;
    assert_eq!(session.labels.get("tenawa.origin").map(String::as_str), Some("captured"), "{session:?}");
    window.type_bytes(b"exit 7\r");
    assert_eq!(window.exit_code(), 0);
    assert!(window.text().trim_end().ends_with("\n7"), "{:?}", window.text());
}
