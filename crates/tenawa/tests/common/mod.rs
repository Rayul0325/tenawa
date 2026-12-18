//! Shared test helpers: the real `tenawa` binary in an isolated engine
//! space (clean environment, scratch home, scratch tenawa folders), its
//! service as a child process, and a small MCP client for `tenawa mcp`.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};
use tenawa_engine::{EngineExt, RunRequest, SocketEngine};
use tenawa_testkit::EngineSpace;

/// How long a test waits for something that should happen promptly.
pub const PATIENCE: Duration = Duration::from_secs(20);

/// The program under test.
pub const TENAWA: &str = env!("CARGO_BIN_EXE_tenawa");

/// `tenawa` in the space: clean environment, scratch home and folders.
pub fn tenawa(space: &EngineSpace) -> Command {
    space.command(TENAWA)
}

/// Run `tenawa <words>` to its end: exit code, standard output, standard error.
pub fn cli(space: &EngineSpace, words: &[&str]) -> (i32, String, String) {
    cli_of(TENAWA, space, words)
}

/// As [`cli`], with another program in the place of the program under test (the test of two versions
/// of the program, `older_program.rs`, runs a computer with the program of the version before).
pub fn cli_of(program: &str, space: &EngineSpace, words: &[&str]) -> (i32, String, String) {
    let output = space.command(program).args(words).stdin(Stdio::null()).output().unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

/// Run `tenawa <words>` and read its standard output as JSON.
pub fn cli_json(space: &EngineSpace, words: &[&str]) -> (i32, Value) {
    cli_json_of(TENAWA, space, words)
}

/// As [`cli_json`], with another program in the place of the program under test.
pub fn cli_json_of(program: &str, space: &EngineSpace, words: &[&str]) -> (i32, Value) {
    let (code, out, err) = cli_of(program, space, words);
    let value = serde_json::from_str(&out)
        .unwrap_or_else(|error| panic!("no JSON ({error}) in `{out}`; stderr `{err}`"));
    (code, value)
}

/// Write the settings file of the space.
pub fn write_settings(space: &EngineSpace, text: &str) {
    std::fs::write(space.config_dir().join(tenawa_store::SETTINGS_FILE), text).unwrap();
}

/// The inside channel of the space.
pub fn service_socket(space: &EngineSpace) -> PathBuf {
    space.data_dir().join("service.sock")
}

/// The permission bits of a file or folder.
pub fn mode_of(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// The client for the space's isolated engine.
pub fn engine(space: &EngineSpace) -> SocketEngine {
    SocketEngine::new(space.socket_path())
}

/// A program for a test terminal: scratch home, scratch folder, no parent.
pub fn program(space: &EngineSpace, name: &str, argv: &[&str]) -> RunRequest {
    let mut request = RunRequest::new(argv.iter().copied());
    request.env = space.terminal_env();
    request.cwd = Some(space.home().display().to_string());
    request.no_parent = true;
    request.name = Some(name.to_string());
    request
}

/// Start a program that reports nothing and stays until it is ended.
pub async fn plain_session(space: &EngineSpace, name: &str, labels: BTreeMap<String, String>) -> String {
    let mut request = program(space, name, &["/bin/sh", "-c", "echo ready; exec cat"]);
    request.labels = labels;
    engine(space).run(&request).await.unwrap().address.clone()
}

/// Poll `check` until it gives a value.
pub fn eventually<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(started.elapsed() < PATIENCE, "timed out waiting for: {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Poll an async `check` until it gives a value.
pub async fn eventually_async<T, F, Fut>(what: &str, mut check: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    let started = Instant::now();
    loop {
        if let Some(value) = check().await {
            return value;
        }
        assert!(started.elapsed() < PATIENCE, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A process that stands in for the one holding a captured window. It is
/// gone when dropped, also when the test fails halfway.
pub struct HolderProcess(Child);

impl HolderProcess {
    pub fn start() -> HolderProcess {
        let child = Command::new("/bin/sh")
            .args(["-c", "exec sleep 600"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        HolderProcess(child)
    }

    pub fn id(&self) -> u32 {
        self.0.id()
    }

    /// Kill it the hard way (SIGKILL): it cannot end its session itself.
    pub fn kill_hard(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

impl Drop for HolderProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `tenawa serve` as a child process of the test. Stopped when dropped.
pub struct Service {
    child: Child,
    socket: PathBuf,
    log: PathBuf,
}

impl Service {
    /// Start the service and wait until its inside channel answers.
    pub fn start(space: &EngineSpace) -> Service {
        let mut service = Service::spawn(space);
        service.wait_ready();
        service
    }

    /// Start the service without waiting for it.
    pub fn spawn(space: &EngineSpace) -> Service {
        Service::spawn_with(space, &[])
    }

    /// Start the service with these variables added to its environment.
    pub fn spawn_with(space: &EngineSpace, env: &[(&str, &str)]) -> Service {
        Service::spawn_of(TENAWA, space, env)
    }

    /// As [`Service::start`], with another program in the place of the program under test.
    pub fn start_of(program: &str, space: &EngineSpace) -> Service {
        let mut service = Service::spawn_of(program, space, &[]);
        service.wait_ready();
        service
    }

    /// Start the service of `program` with these variables added to its environment.
    fn spawn_of(program: &str, space: &EngineSpace, env: &[(&str, &str)]) -> Service {
        static STARTED: AtomicU64 = AtomicU64::new(0);
        let log = space.root().join(format!("service-{}.log", STARTED.fetch_add(1, Ordering::Relaxed)));
        let child = space
            .command(program)
            .arg("serve")
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(&log).unwrap())
            .spawn()
            .unwrap();
        Service { child, socket: service_socket(space), log }
    }

    /// Wait until the inside channel answers.
    pub fn wait_ready(&mut self) {
        let started = Instant::now();
        while UnixStream::connect(&self.socket).is_err() {
            if let Some(status) = self.child.try_wait().unwrap() {
                panic!("the service left ({status}) before it was ready:\n{}", self.log());
            }
            assert!(started.elapsed() < PATIENCE, "the service never became ready:\n{}", self.log());
            thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// What the service wrote to its standard error so far.
    pub fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Wait until the service's log holds `text`. The service writes many of
    /// its lines after the thing they tell of can already be seen from
    /// outside (a session ended, an engine started), so a test never reads
    /// the log just once for a line it expects.
    pub fn wait_for_log(&self, text: impl AsRef<str>) {
        let text = text.as_ref();
        let started = Instant::now();
        while !self.log().contains(text) {
            assert!(started.elapsed() < PATIENCE, "the service log never said `{text}`:\n{}", self.log());
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Whether the process has ended, and how.
    pub fn ended(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().unwrap()
    }

    /// Send the service a signal (`TERM`, `INT`, ...).
    pub fn signal(&self, name: &str) {
        let sent = Command::new("/bin/kill").args([&format!("-{name}"), &self.pid().to_string()]).status();
        assert!(sent.unwrap().success(), "the signal could not be sent");
    }

    /// Wait for the process to end by itself.
    pub fn wait_ended(&mut self) -> ExitStatus {
        let started = Instant::now();
        loop {
            if let Some(status) = self.ended() {
                return status;
            }
            assert!(started.elapsed() < PATIENCE, "the service did not end:\n{}", self.log());
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Tell the service to stop (SIGTERM) and wait for it.
    pub fn stop(&mut self) -> ExitStatus {
        self.signal("TERM");
        self.wait_ended()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if self.ended().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// `tenawa mcp` as a child process, and the client side of its protocol.
pub struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    answers: Receiver<Value>,
    next_id: u64,
}

impl Mcp {
    /// Start `tenawa mcp` and go through the MCP greeting.
    pub fn start(space: &EngineSpace) -> Mcp {
        let mut child = tenawa(space)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (sender, answers) = channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { return };
                let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
                if sender.send(message).is_err() {
                    return;
                }
            }
        });
        let mut mcp = Mcp { child, stdin, answers, next_id: 0 };
        let greeting = mcp.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": {"name": "tenawa-test", "version": "0"}}),
        );
        assert_eq!(greeting["result"]["serverInfo"]["name"], "tenawa", "{greeting}");
        mcp.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        mcp
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(format!("{message}\n").as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    /// Send one request and wait for its answer (the whole JSON-RPC message).
    pub fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let started = Instant::now();
        loop {
            let left = PATIENCE.checked_sub(started.elapsed()).expect("no answer from `tenawa mcp`");
            let message = self.answers.recv_timeout(left).expect("no answer from `tenawa mcp`");
            if message["id"] == json!(id) {
                return message;
            }
        }
    }

    /// The names of the listed tools, with each tool's whole entry.
    pub fn tools(&mut self) -> Vec<Value> {
        self.request("tools/list", json!({}))["result"]["tools"].as_array().unwrap().clone()
    }

    /// Call a tool: `(is an error, the structured content)`.
    pub fn call(&mut self, tool: &str, arguments: Value) -> (bool, Value) {
        let answer = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        let result = &answer["result"];
        assert!(result.is_object(), "no result: {answer}");
        (result["isError"] == true, result["structuredContent"].clone())
    }

    /// Close the client's side and wait for the program to leave.
    pub fn close(mut self) -> ExitStatus {
        drop(self.stdin.take());
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(started.elapsed() < PATIENCE, "`tenawa mcp` did not leave when its input closed");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
