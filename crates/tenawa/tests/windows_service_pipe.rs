#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stderr, clippy::print_stdout)]
//! The service on its pipe on Windows (decision 0103), in this process: the listener is made and
//! a client of the same test process opens it. What these tests show and what they cannot:
//!
//! - The process of the test runs at the HIGH integrity level on the GitHub runner, so the rule
//!   that the service runs at the medium level alone would refuse it. Where the body is run here
//!   the process says the medium level (`Process::integrity` is a field the test fills): that is a
//!   fiction of the test, said once here, and the real refusal is tried with the real level in
//!   `serve_refuses_at_high_integrity_and_says_why`.
//! - A pipe made by a high process may carry a high mandatory label. The read-back of these tests
//!   judges the owner and the access list (what the rule judges), and says nothing of the label.
//!   Whether a client at the medium level can open such a pipe, and the pipe made at the medium
//!   level, are the rig phase's: `PIPE-AT-MEDIUM=owner-me no-label` was seen on the runner on
//!   2026-12-17, and `serve_at_medium_answers_status_over_its_pipe` and its neighbours are not here.
//! - That remote clients are rejected cannot be tried from one computer.
//! - Of the five console signals only an in-process stop is made here (`WindowsSeam::stopper`).

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tenawa::pipe_listener::{Listener, STOP_NAME_UNKEPT, StartError};
use tenawa::process::{IntegrityReading, Process};
use tenawa::profile::Profile;
use tenawa::service::{MAX_INSTANCES, ServeError, ServicePipe, WindowsSeam, serve_with};
use tenawa::service_body::serve_after_the_integrity_rule;
use tenawa::upkeep::Log;
use tenawa_core::descriptor::{Integrity, Who, read_descriptor};
use tenawa_core::names::Dirs;
use tenawa_core::service_pipe::{Verdict, judge_service_pipe, service_pipe_name};
use tenawa_store::Store;
use tenawa_tools::SystemClock;
use tenawa_win::{Wording, caller, security_descriptor};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, ServerOptions};
use tokio::sync::mpsc::unbounded_channel;
use tokio::task::JoinHandle;

fn scratch(name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let folder = std::env::temp_dir().join(format!("tnw-pipe-{name}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

/// Gone when the test ends, however it ends.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Default)]
struct Said(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Said {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Said {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

fn process_in(folder: &Path, integrity: IntegrityReading) -> Process {
    Process {
        args: vec!["serve".to_string()],
        env: vec![
            ("TENAWA_CONFIG_DIR".to_string(), folder.join("config").display().to_string()),
            ("TENAWA_DATA_DIR".to_string(), folder.join("data").display().to_string()),
            // An engine that is not there: the service serves all the same.
            ("HC_SOCKET".to_string(), format!(r"\\.\pipe\tnw-test-no-engine-{}", std::process::id())),
        ],
        pid: 4242,
        host: "box.local".to_string(),
        integrity,
        ..Process::default()
    }
}

fn dirs_in(folder: &Path) -> Dirs {
    Dirs { config: folder.join("config"), data: folder.join("data") }
}

/// A service running in this process, over the real seam, as the medium level would run it.
struct Running {
    task: JoinHandle<Result<(), ServeError>>,
    seam: Arc<WindowsSeam>,
    said: Said,
    /// Shared: the folder outlives a service that stopped, for the restart of the next one.
    folder: Arc<Folder>,
}

impl Running {
    async fn start(name: &str) -> Running {
        let folder = Arc::new(Folder(scratch(name)));
        let process = process_in(&folder.0, IntegrityReading::Level(Integrity::Medium));
        Running::start_in(folder, process).await
    }

    async fn start_in(folder: Arc<Folder>, process: Process) -> Running {
        match Running::try_start_in(folder, process).await {
            Ok(running) => running,
            Err(error) => panic!("the service did not start: {error}"),
        }
    }

    /// Start the service and wait until it is ready, or until it ends: what it ended with when it
    /// did not start (the sentence of a refusal).
    async fn try_start_in(folder: Arc<Folder>, process: Process) -> Result<Running, ServeError> {
        let seam = Arc::new(WindowsSeam::new(process.dirs()));
        let said = Said::default();
        let log = Log::to(said.clone(), Arc::new(SystemClock));
        let task = tokio::spawn({
            let seam = seam.clone();
            async move { serve_after_the_integrity_rule(&process, log, &*seam, Profile::LocalReadOnly).await }
        });
        let running = Running { task, seam, said, folder };
        match running.ready().await {
            Ok(()) => Ok(running),
            Err(()) => Err(running
                .task
                .await
                .unwrap()
                .expect_err("a service that ended before it was ready said nothing")),
        }
    }

    /// `Err` when the service ended before it was ready.
    async fn ready(&self) -> Result<(), ()> {
        let ready = async {
            while !self.said.text().contains("service ready") {
                if self.task.is_finished() {
                    return Err(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Ok(())
        };
        tokio::time::timeout(Duration::from_secs(60), ready).await.expect("the service never got ready")
    }

    /// The name of the pipe, as a client reads it from the folder (the value is the account's).
    fn pipe_name(&self) -> String {
        pipe_name_in(&self.folder.0)
    }

    async fn stop(self) -> Result<(), ServeError> {
        self.seam.stopper().send("a stop event of the test").unwrap();
        tokio::time::timeout(Duration::from_secs(60), self.task)
            .await
            .expect("the service did not end after the stop event")
            .unwrap()
    }
}

/// The full name of the pipe, made from the value in the data folder. (Only a test says it.)
fn pipe_name_in(folder: &Path) -> String {
    let value = Store::open(&dirs_in(folder)).unwrap().service_pipe().unwrap();
    service_pipe_name(value.expose()).unwrap().expose().to_string()
}

/// Open the pipe as a client, trying again for a moment while no instance is there to be opened.
async fn open(name: &str) -> NamedPipeClient {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        match ClientOptions::new().open(name) {
            Ok(client) => return client,
            Err(error) if Instant::now() < until && matches!(error.raw_os_error(), Some(2 | 231)) => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(error) => panic!("the pipe could not be opened: {error}"),
        }
    }
}

/// What a client sees of the instance it is connected to: whether it is the service's (this
/// account's alone), judged as the rule of the client judges it. The line it prints holds the two
/// masks as they were read (no SID, no name), so a run shows what the system made of the
/// descriptor text on a pipe: `MASKS=instance <n> system=0x%08X account=0x%08X`.
fn read_back(client: &NamedPipeClient, number: usize) -> Verdict {
    use std::os::windows::io::AsRawHandle;
    let wording = Wording { what: "the security of the pipe", first_bytes: false };
    let (bytes, _) = security_descriptor(client.as_raw_handle(), wording).unwrap();
    let read = read_descriptor(&bytes, caller().unwrap()).unwrap();
    let mask_of = |who: Who| {
        read.entries
            .iter()
            .find(|entry| entry.who == who && entry.allow)
            .map_or_else(|| "none".to_string(), |entry| format!("0x{:08X}", entry.mask))
    };
    eprintln!(
        "MASKS=instance {number} system={} account={} entries={} protected={}",
        mask_of(Who::System),
        mask_of(Who::Me),
        read.entries.len(),
        read.protected
    );
    judge_service_pipe(&read)
}

async fn ask(client: NamedPipeClient, op: &str) -> (BufReader<NamedPipeClient>, Value) {
    let mut client = BufReader::new(client);
    let line = format!("{}\n", json!({"op": op, "params": {}}));
    client.get_mut().write_all(line.as_bytes()).await.unwrap();
    let mut answer = String::new();
    tokio::time::timeout(Duration::from_secs(30), client.read_line(&mut answer))
        .await
        .expect("no answer in time")
        .unwrap();
    (client, serde_json::from_str(&answer).unwrap())
}

/// A further question on a connection that has answered already. The words of a failure name the
/// symptom of the premise of the settled write being false (`CARRIES=`), and carry no name or value.
async fn ask_again(client: &mut BufReader<NamedPipeClient>, op: &str) -> Value {
    let line = format!("{}\n", json!({"op": op, "params": {}}));
    if let Err(error) = client.get_mut().write_all(line.as_bytes()).await {
        panic!(
            "CARRIES=the-second-answer-did-not-arrive (the question could not be written: {:?})",
            error.kind()
        );
    }
    let mut answer = String::new();
    match tokio::time::timeout(Duration::from_secs(30), client.read_line(&mut answer)).await {
        Err(_) => panic!("CARRIES=the-second-answer-did-not-arrive (no answer in time)"),
        Ok(Ok(0)) => panic!("CARRIES=the-second-answer-did-not-arrive (end of stream after the first)"),
        Ok(Err(error)) => {
            panic!("CARRIES=the-second-answer-did-not-arrive (the read failed: {:?})", error.kind())
        }
        Ok(Ok(_)) => serde_json::from_str(&answer).unwrap(),
    }
}

#[tokio::test]
async fn every_instance_of_the_service_pipe_is_the_accounts_alone_when_read_back() {
    eprintln!("[every] the test process is elevated: {}", caller().unwrap().elevated);
    let service = Running::start("every").await;
    let name = service.pipe_name();
    // The three clients are held until the end: the second and the third instance are made while a
    // client is connected to the one before, so the run shows what a LATER instance reads back
    // (whether the descriptor of a pipe is fixed by its first instance is not settled by reading).
    // The first instance: the one the service made first, with the flag that fails when the name exists.
    let first = open(&name).await;
    assert_eq!(read_back(&first, 1), Verdict::Trust, "the first instance");
    // The second: made by the service when the first was taken, and read back by the service
    // before it was offered; read back here from the client's handle as well.
    let second = open(&name).await;
    assert_eq!(read_back(&second, 2), Verdict::Trust, "the second instance");
    // And a third, after the second was taken in its turn.
    let third = open(&name).await;
    assert_eq!(read_back(&third, 3), Verdict::Trust, "the third instance");
    drop((first, second, third));
    service.stop().await.unwrap();
}

#[tokio::test]
async fn a_name_that_is_taken_stops_the_listener_and_the_message_holds_no_name() {
    let folder = Folder(scratch("taken"));
    let process = process_in(&folder.0, IntegrityReading::Level(Integrity::Medium));
    // Something else makes a pipe under the service's name first.
    let name = pipe_name_in(&folder.0);
    let planted = ServerOptions::new().create(&name).unwrap();
    let seam = WindowsSeam::new(process.dirs());
    let said = Said::default();
    let log = Log::to(said.clone(), Arc::new(SystemClock));
    let ended = tokio::time::timeout(
        Duration::from_secs(60),
        serve_after_the_integrity_rule(&process, log, &seam, Profile::LocalReadOnly),
    )
    .await
    .expect("the service went on although the name was taken");
    let error = ended.unwrap_err();
    assert!(matches!(&error, ServeError::Pipe(StartError::NameTaken)), "{error}");
    // No name, no value: in the sentences (both languages), the debug text, or the log.
    let value = Store::open(&dirs_in(&folder.0)).unwrap().service_pipe().unwrap();
    for text in [error.to_string(), error.ko().unwrap(), format!("{error:?}"), said.text()] {
        assert!(!text.contains(value.expose()) && !text.contains("tnw_pipe_"), "{text}");
        assert!(!text.contains(&name) && !text.contains(r"\\.\pipe"), "{text}");
    }
    assert!(!said.text().contains("service ready"), "{}", said.text());
    // Nobody connected to the planted pipe: not a byte went to it.
    let waited = tokio::time::timeout(Duration::from_millis(300), planted.connect()).await;
    assert!(waited.is_err(), "a client connected to the pipe that was planted");
}

#[tokio::test]
async fn the_listener_rejects_a_second_first_instance() {
    let name = service_pipe_name(&format!("tnw_test_first_{}", std::process::id())).unwrap();
    let (stop, _stops) = unbounded_channel();
    let first = Listener::start(ServicePipe::new(name.clone()), stop.clone()).unwrap();
    let second = Listener::start(ServicePipe::new(name.clone()), stop.clone());
    assert!(matches!(second, Err(StartError::NameTaken)), "a second first instance was made");
    // Once the first is gone the name is free again.
    drop(first);
    let third = Listener::start(ServicePipe::new(name), stop);
    assert!(third.is_ok(), "the name stayed taken after its listener was dropped");
}

#[tokio::test]
async fn a_client_that_connects_gets_the_next_instance_ready() {
    let name = service_pipe_name(&format!("tnw_test_next_{}", std::process::id())).unwrap();
    let (stop, _stops) = unbounded_channel();
    let listener = Listener::start(ServicePipe::new(name.clone()), stop).unwrap();
    let first = ClientOptions::new().open(name.expose()).unwrap();
    let handed = listener.accept().await.unwrap();
    // The next instance is there before `accept` returned: a second client opens at once, with no
    // waiting and no second try.
    let second = ClientOptions::new().open(name.expose());
    assert!(second.is_ok(), "no instance was waiting for the next client: {second:?}");
    drop((first, handed, second));
}

#[tokio::test]
async fn the_listener_hands_the_body_a_stream_that_carries_a_call_and_its_answer() {
    let service = Running::start("carries").await;
    let name = service.pipe_name();
    // A call goes in over the pipe and the answer comes back: this computer is alone.
    let (mut first_client, answer) = ask(open(&name).await, "status").await;
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["result"]["link"], json!({"role": "alone"}), "{answer}");
    // A second answer on the same connection: after the first answer was reported done (the check
    // after it is an empty write) the client still gets what follows, and no end of stream.
    let second = ask_again(&mut first_client, "status").await;
    assert_eq!(second["ok"], true, "CARRIES=the-second-answer-was-not-an-answer {second}");
    eprintln!("CARRIES=the-second-answer-arrived");
    // An open connection with a call on its way when the stop comes is answered (run, or refused
    // in words), not closed without one.
    let (mut open_one, first) = ask(open(&name).await, "status").await;
    assert_eq!(first["ok"], true);
    let line = format!("{}\n", json!({"op": "status", "params": {}}));
    open_one.get_mut().write_all(line.as_bytes()).await.unwrap();
    let said = service.said.clone();
    let seam = service.seam.clone();
    seam.stopper().send("a stop event of the test").unwrap();
    let mut last = String::new();
    let read = tokio::time::timeout(Duration::from_secs(30), open_one.read_line(&mut last)).await;
    assert!(
        read.is_ok_and(|read| read.is_ok_and(|count| count > 0)),
        "a call on its way was closed without a word"
    );
    let last: Value = serde_json::from_str(&last).unwrap();
    assert!(last["ok"] == true || last["error"]["error"] == "server_unreachable", "{last}");
    // By how the pipe file system counts, an instance (and with the last one, the name) lives until
    // both ends are closed: the clients are closed before the restart (the case with a client that
    // stays open is `a_service_started_while_a_command_is_still_connected_...`).
    drop((first_client, open_one));
    let folder_path = service.folder.0.clone();
    let service_folder = service.folder.clone();
    let ended = tokio::time::timeout(Duration::from_secs(60), service.task)
        .await
        .expect("the service did not end after the stop event")
        .unwrap();
    assert!(ended.is_ok(), "{ended:?}");
    assert!(said.text().contains("service stopped"), "{}", said.text());
    // The lock was let go and the pipe is gone: a new service starts on the same folder.
    let process = process_in(&folder_path, IntegrityReading::Level(Integrity::Medium));
    let again = Running::start_in(service_folder, process).await;
    again.stop().await.unwrap();
}

#[tokio::test]
async fn a_second_serve_on_the_same_folder_says_already_running() {
    let service = Running::start("twice").await;
    let process = process_in(&service.folder.0, IntegrityReading::Level(Integrity::Medium));
    let seam = WindowsSeam::new(process.dirs());
    let log = Log::to(std::io::sink(), Arc::new(SystemClock));
    let error =
        serve_after_the_integrity_rule(&process, log, &seam, Profile::LocalReadOnly).await.unwrap_err();
    assert!(matches!(error, ServeError::AlreadyRunning(_)), "{error}");
    service.stop().await.unwrap();
}

#[tokio::test]
async fn serve_refuses_at_high_integrity_and_says_why() {
    // The real level of this process, read the way `main` reads it.
    let reading = match tenawa_win::integrity() {
        Ok(level) => IntegrityReading::Level(level),
        Err(why) => IntegrityReading::Unreadable(why),
    };
    eprintln!("[refusal] the real reading of this process: {reading:?}");
    if reading == IntegrityReading::Level(Integrity::Medium) {
        // A test run from an ordinary window would start a real service here and never end.
        eprintln!(
            "SERVE-REFUSAL=unknown the test process runs at the medium level, which the service accepts"
        );
        return;
    }
    let folder = Folder(scratch("high"));
    let process = process_in(&folder.0, reading);
    let said = Said::default();
    let log = Log::to(said.clone(), Arc::new(SystemClock));
    let error = tenawa::service::serve(&process, log).await.unwrap_err();
    assert!(matches!(error, ServeError::Integrity(_)), "{error}");
    eprintln!("SERVE-REFUSAL=seen {error}");
    assert!(error.to_string().contains("tenawa serve") && error.ko().is_some());
    // Nothing was made and nothing was said.
    assert!(!folder.0.join("data").exists() && !folder.0.join("config").exists());
    assert_eq!(said.text(), "");
}

#[tokio::test]
async fn a_client_that_connects_and_closes_before_the_service_waits_does_not_wedge_the_listener() {
    let name = service_pipe_name(&format!("tnw_test_wedge_{}", std::process::id())).unwrap();
    let (stop, mut stops) = unbounded_channel();
    let listener = Listener::start(ServicePipe::new(name.clone()), stop).unwrap();
    // A client connects and goes before anyone waits on the instance it connected to.
    drop(open(name.expose()).await);
    // A second client comes and says one line; the listener must serve it, whichever instances
    // the first one left behind.
    let second = tokio::spawn({
        let name = name.expose().to_string();
        async move {
            let mut client = open(&name).await;
            client.write_all(b"ping\n").await.unwrap();
            // Held open until the test is done with it.
            tokio::time::sleep(Duration::from_secs(20)).await;
        }
    });
    let mut served = false;
    for _ in 0..4 {
        let accepted = tokio::time::timeout(Duration::from_secs(15), listener.accept()).await;
        let stream = match accepted {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => panic!("WEDGE=error {error}"),
            Err(_) => panic!("WEDGE=stuck: no client was served after a client had come and gone"),
        };
        let mut line = String::new();
        let mut reader = BufReader::new(stream);
        // The dead client's instance reads the end at once; the live one reads the line.
        let read = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line)).await;
        if read.is_ok() && line == "ping\n" {
            served = true;
            break;
        }
    }
    assert!(served, "WEDGE=stuck: the second client's line never arrived");
    assert!(stops.try_recv().is_err(), "the pipe was given up");
    eprintln!("WEDGE=none");
    second.abort();
}

#[tokio::test]
async fn a_service_started_while_a_command_is_still_connected_to_the_one_that_stopped_is_refused_in_words_and_starts_when_it_ends()
 {
    let service = Running::start("restart").await;
    let name = service.pipe_name();
    // A command that holds its connection across the stop.
    let (held, answer) = ask(open(&name).await, "status").await;
    assert_eq!(answer["ok"], true, "{answer}");
    let folder_path = service.folder.0.clone();
    let folder = service.folder.clone();
    service.stop().await.unwrap();
    let process = process_in(&folder_path, IntegrityReading::Level(Integrity::Medium));
    match Running::try_start_in(folder.clone(), process.clone()).await {
        Ok(started) => {
            // The name did not linger: both facts are worth one line.
            eprintln!("RESTART-WITH-CLIENT=started-at-once");
            drop(held);
            started.stop().await.unwrap();
        }
        Err(error) => {
            assert!(matches!(&error, ServeError::Pipe(StartError::NameTaken)), "{error}");
            // The light cause is said first, in both languages, and no name or value is in it.
            let (english, korean) = (error.to_string(), error.ko().unwrap());
            assert!(english.contains("still connected to the service that has just stopped"), "{english}");
            assert!(korean.contains("아직 이어져 있는"), "{korean}");
            let value = Store::open(&dirs_in(&folder_path)).unwrap().service_pipe().unwrap();
            for text in [&english, &korean] {
                assert!(!text.contains(value.expose()) && !text.contains("tnw_pipe_"), "{text}");
                assert!(!text.contains(&name) && !text.contains(r"\\.\pipe"), "{text}");
            }
            // The command ends: the service starts (the system closes the last instance a moment
            // after the handle is closed, so a few tries).
            drop(held);
            let until = Instant::now() + Duration::from_secs(20);
            let started = loop {
                match Running::try_start_in(folder.clone(), process.clone()).await {
                    Ok(started) => break started,
                    Err(error)
                        if Instant::now() < until
                            && matches!(&error, ServeError::Pipe(StartError::NameTaken)) =>
                    {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    Err(error) => panic!("the service did not start after the command ended: {error}"),
                }
            };
            eprintln!("RESTART-WITH-CLIENT=refused-then-started");
            started.stop().await.unwrap();
        }
    }
}

#[tokio::test]
async fn a_handle_closed_right_after_the_write_is_reported_done_loses_no_byte_of_a_large_answer() {
    // What the body does with an answer: write it all, then let the stream go (no flush, no
    // disconnect). No tool of the service answers more than a few bytes without an engine, so the
    // answer is made here: a megabyte, far over the buffer of a pipe.
    //
    // The service side runs on a runtime of its own that is DROPPED when the write has been
    // reported done and the handle closed: nothing of the service's I/O layer is left in this
    // process that could still deliver a byte. The client reads slowly, and only after the
    // service has shown that its write waits for it.
    const SIZE: usize = 1 << 20;
    let name = service_pipe_name(&format!("tnw_test_large_{}", std::process::id())).unwrap();
    let received = Arc::new(AtomicUsize::new(0));
    let (go, go_rx) = tokio::sync::oneshot::channel::<()>();
    let server = std::thread::spawn({
        let name = name.clone();
        let received = received.clone();
        move || {
            let runtime =
                tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
            let outcome = runtime.block_on(async move {
                let (stop, _stops) = unbounded_channel();
                let listener = Listener::start(ServicePipe::new(name), stop).unwrap();
                let stream =
                    tokio::time::timeout(Duration::from_secs(15), listener.accept()).await.unwrap().unwrap();
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                let mut answer = vec![b'x'; SIZE - 1];
                answer.push(b'\n');
                let write = stream.get_mut().write_all(&answer);
                tokio::pin!(write);
                // The client has read nothing yet: the write is not reported done.
                let waited = tokio::select! {
                    done = &mut write => {
                        done.unwrap();
                        false
                    }
                    () = tokio::time::sleep(Duration::from_millis(500)) => true,
                };
                go.send(()).unwrap();
                write.await.unwrap();
                let unread = SIZE - received.load(Ordering::SeqCst).min(SIZE);
                // Dropped here, as the body drops it, and the service ends with them.
                drop(stream);
                drop(listener);
                (waited, unread)
            });
            drop(runtime);
            outcome
        }
    });
    let client = tokio::spawn({
        let received = received.clone();
        let name = name.expose().to_string();
        async move {
            let mut client = open(&name).await;
            client.write_all(b"call\n").await.unwrap();
            go_rx.await.unwrap();
            // Slowly: a small piece, and a pause after each.
            let mut piece = vec![0u8; 16 * 1024];
            loop {
                let count = tokio::time::timeout(Duration::from_secs(60), client.read(&mut piece))
                    .await
                    .expect("the answer did not come")
                    .unwrap();
                if count == 0 {
                    break;
                }
                received.fetch_add(count, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        }
    });
    let (waited, unread) = tokio::task::spawn_blocking(move || server.join().unwrap()).await.unwrap();
    client.await.unwrap();
    let bytes = received.load(Ordering::SeqCst);
    // What was still in the pipe, unread, when the write was reported done and the handle closed
    // (a number to look at, not a promise: the point is that all of it came).
    eprintln!("LARGE-ANSWER-UNREAD-AT-RETURN={unread}");
    if waited {
        eprintln!("LARGE-ANSWER-WAITS=the-write-waits-for-the-reader");
    }
    assert!(waited, "LARGE-ANSWER-WAITS=no: the write was reported done before the client had read a byte");
    eprintln!("LARGE-ANSWER=whole {bytes}");
    assert_eq!(bytes, SIZE, "LARGE-ANSWER=cut {bytes}");
}

/// The words of a failed step of `the_check_that_a_write_was_taken_sends_nothing_to_the_client`.
fn settle_failed(result: std::io::Result<usize>) -> ! {
    match result {
        Ok(0) => panic!("SETTLE-SENDS-NOTHING=an-end-of-stream-reached-the-waiting-client"),
        Ok(count) => panic!("SETTLE-SENDS-NOTHING=bytes-reached-the-waiting-client ({count} bytes)"),
        Err(error) => panic!("SETTLE-SENDS-NOTHING=the-waiting-read-failed {:?}", error.kind()),
    }
}

#[tokio::test]
async fn the_check_that_a_write_was_taken_sends_nothing_to_the_client() {
    // THE PREMISE of the settled write (decision 0103, 7): a zero-length write on a pipe in byte
    // mode completes no read at the other end. Not seen on Windows before this test. The order of
    // the steps is the test's own, not the scheduler's:
    //   1. the service writes a few bytes (through the wrapper) and the client reads them whole;
    //   2. the client starts a further read and it is pending with nothing to read. When the I/O
    //      layer posts that read: when the client was registered (`mio-1.2.5` `named_pipe.rs`
    //      :873-880, `post_register`) and again inside the very `read` that hands out the last
    //      byte of the buffer of the read before (:622-633, `read_with`: `schedule_read` at :632),
    //      so after step 1 a read is in flight at once, and no byte is available to it;
    //   3. only now the check is issued on the service's end, through the `Settle` the product
    //      uses, until it says that nothing is in flight;
    //   4. for a fixed window the client's pending read stays pending;
    //   5. the service writes more and the SAME pending read returns exactly those bytes.
    // Then (second part) nothing is queued for a LATER read either. Failure words:
    // `SETTLE-SENDS-NOTHING=an-end-of-stream-reached-the-waiting-client`, `=bytes-reached-the-
    // waiting-client`, `=the-waiting-read-failed <kind>`; they carry no name or value.
    use tenawa::pipe_listener::Settle;
    let name = service_pipe_name(&format!("tnw_test_settle_{}", std::process::id())).unwrap();
    let (stop, _stops) = unbounded_channel();
    let listener = Listener::start(ServicePipe::new(name.clone()), stop).unwrap();
    let mut client = ClientOptions::new().open(name.expose()).unwrap();
    let mut stream = tokio::time::timeout(Duration::from_secs(15), listener.accept()).await.unwrap().unwrap();
    // 1.
    stream.write_all(b"ab").await.unwrap();
    let mut first = [0u8; 2];
    tokio::time::timeout(Duration::from_secs(5), client.read_exact(&mut first)).await.unwrap().unwrap();
    assert_eq!(&first, b"ab", "SETTLE-SENDS-NOTHING=unknown the first bytes were not the written ones");
    // 2. Polled once, and not ready.
    let mut waiting = [0u8; 8];
    {
        let mut pending = Box::pin(client.read(&mut waiting));
        tokio::select! {
            biased;
            read = &mut pending => {
                panic!("SETTLE-SENDS-NOTHING=unknown the further read was not pending: {:?}", read.map_err(|error| error.kind()))
            }
            () = std::future::ready(()) => {}
        }
        // 3. The check, as `Settled` issues it after a write, three times: each time it says that
        // nothing is in flight (`Ok`, and then it starts the empty write), or that the one before
        // is not through yet (`WouldBlock`: asked again).
        stream.get_ref().writable().await.unwrap();
        for _ in 0..3 {
            let until = Instant::now() + Duration::from_secs(5);
            while let Err(error) = stream.get_ref().try_settled() {
                assert!(
                    error.kind() == std::io::ErrorKind::WouldBlock,
                    "the check failed: {:?}",
                    error.kind()
                );
                assert!(Instant::now() < until, "SETTLE-SENDS-NOTHING=unknown the empty write never ended");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        // 4. The window: the pending read stays pending.
        tokio::select! {
            read = &mut pending => settle_failed(read),
            () = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
        // 5. More bytes: the same read returns exactly them.
        stream.write_all(b"cd").await.unwrap();
        let count = tokio::time::timeout(Duration::from_secs(5), &mut pending)
            .await
            .expect("SETTLE-SENDS-NOTHING=unknown the pending read did not return the bytes written");
        match count {
            Ok(2) => {}
            other => settle_failed(other),
        }
    }
    assert_eq!(
        &waiting[..2],
        b"cd",
        "SETTLE-SENDS-NOTHING=the-waiting-read-returned-other-bytes-than-written"
    );
    // Second part: after that write (and its check) nothing is queued for a later read.
    let mut more = [0u8; 8];
    let silent = tokio::time::timeout(Duration::from_millis(500), client.read(&mut more)).await;
    if let Ok(read) = silent {
        settle_failed(read);
    }
    stream.write_all(b"ef").await.unwrap();
    let mut last = [0u8; 2];
    tokio::time::timeout(Duration::from_secs(5), client.read_exact(&mut last)).await.unwrap().unwrap();
    assert_eq!(&last, b"ef");
    eprintln!("SETTLE-SENDS-NOTHING=seen");
}

#[tokio::test]
async fn a_client_that_finds_every_instance_in_use_is_not_handed_over_until_a_place_is_free() {
    let name = service_pipe_name(&format!("tnw_test_busy_{}", std::process::id())).unwrap();
    let (stop, mut stops) = unbounded_channel();
    let listener = Listener::start(ServicePipe::new(name.clone()), stop).unwrap();
    // MAX_INSTANCES - 1 clients, each served and held: that many conversations and the one
    // instance that waits are MAX_INSTANCES instances, the most the pipe may have.
    let mut clients = Vec::new();
    let mut streams = Vec::new();
    for _ in 0..(MAX_INSTANCES - 1) {
        clients.push(ClientOptions::new().open(name.expose()).unwrap());
        let stream = tokio::time::timeout(Duration::from_secs(15), listener.accept()).await.unwrap().unwrap();
        streams.push(stream);
    }
    // One more client takes the last instance. Its successor would be the 65th: the system says
    // that every instance is in use, and that is no failure: nothing is handed over, nothing goes
    // up as an error, and the stop event is not raised.
    let last = ClientOptions::new().open(name.expose()).unwrap();
    match tokio::time::timeout(Duration::from_millis(1500), listener.accept()).await {
        Err(_) => {}
        Ok(Err(error)) => panic!("BUSY=error {error} (stop events: {:?})", stops.try_recv()),
        Ok(Ok(_)) => panic!("BUSY=handed-over-without-a-successor"),
    }
    assert!(stops.try_recv().is_err(), "the stop event was raised for a pipe that is only full");
    eprintln!("BUSY=successor-waits");
    // A place is free once both ends of an instance are closed: the same client is handed over.
    drop((clients.remove(0), streams.remove(0)));
    let handed = tokio::time::timeout(Duration::from_secs(20), listener.accept())
        .await
        .expect("BUSY=never-handed-over")
        .expect("BUSY=error-after-a-place-was-free");
    eprintln!("BUSY=handed-over-when-a-place-was-free");
    assert!(stops.try_recv().is_err());
    drop((last, handed, clients, streams));
}

#[tokio::test]
async fn a_service_that_loses_its_pipe_ends_with_a_failure_and_one_that_is_asked_to_stop_ends_clean() {
    let folder = Folder(scratch("lost"));
    let process = process_in(&folder.0, IntegrityReading::Level(Integrity::Medium));
    // The service as `serve` runs it, over a seam the test keeps.
    let run = |label: &'static str| {
        let process = process.clone();
        async move {
            let seam = Arc::new(WindowsSeam::new(process.dirs()));
            let said = Said::default();
            let log = Log::to(said.clone(), Arc::new(SystemClock));
            let task = tokio::spawn({
                let seam = seam.clone();
                async move { serve_with(&process, log, &seam).await }
            });
            let until = Instant::now() + Duration::from_secs(60);
            while !said.text().contains("service ready") {
                assert!(
                    !task.is_finished() && Instant::now() < until,
                    "[{label}] not ready: {}",
                    said.text()
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            (seam, said, task)
        }
    };
    // The pipe is lost: the stop event that the listener raises when it gives the pipe up.
    let (seam, said, task) = run("lost").await;
    seam.stopper().send(STOP_NAME_UNKEPT).unwrap();
    let ended =
        tokio::time::timeout(Duration::from_secs(60), task).await.expect("the service did not end").unwrap();
    let error = ended.expect_err("a service that lost its pipe ended as after a request to stop");
    assert!(matches!(&error, ServeError::Pipe(StartError::PipeLost)), "{error}");
    assert!(seam.pipe_lost() && said.text().contains("shutting down"), "{}", said.text());
    eprintln!("PIPE-LOST=ended-with-a-failure");
    // A request to stop is not a lost pipe.
    let (seam, _said, task) = run("asked").await;
    seam.stopper().send("a stop event of the test").unwrap();
    let ended =
        tokio::time::timeout(Duration::from_secs(60), task).await.expect("the service did not end").unwrap();
    assert!(ended.is_ok() && !seam.pipe_lost(), "{ended:?}");
    eprintln!("STOP-REQUEST=ended-clean");
}
