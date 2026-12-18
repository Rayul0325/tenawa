//! Shared test helpers: a scripted stand-in for the engine socket, and small
//! conveniences for tests against a real isolated engine.
#![allow(dead_code)]

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tenawa_engine::{RunRequest, SocketEngine};
use tenawa_testkit::EngineSpace;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::task::JoinHandle;

/// One accepted connection of the scripted socket.
pub struct Conn {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    seen: Arc<Mutex<Vec<Value>>>,
}

impl Conn {
    /// The next request line (recorded), or `None` when the client is gone.
    pub async fn read(&mut self) -> Option<Value> {
        let mut line = String::new();
        if self.reader.read_line(&mut line).await.ok()? == 0 {
            return None;
        }
        let value: Value = serde_json::from_str(&line).ok()?;
        self.seen.lock().unwrap().push(value.clone());
        Some(value)
    }

    pub async fn send(&mut self, message: &Value) {
        let _ = self.writer.write_all(format!("{message}\n").as_bytes()).await;
    }

    pub async fn reply(&mut self, request: &Value, result: Value) {
        self.send(&json!({"jsonrpc": "2.0", "id": request["id"], "result": result})).await;
    }

    pub async fn refuse(&mut self, request: &Value, kind: &str, message: &str) {
        self.send(&json!({"jsonrpc": "2.0", "id": request["id"], "error":
            {"code": -32000, "message": message, "data": {"kind": kind, "hint": "a hint"}}}))
            .await;
    }

    /// Answer the client's `hello` as an engine of this version.
    pub async fn greet(&mut self, version: &str) -> bool {
        let Some(hello) = self.read().await else { return false };
        assert_eq!(hello["method"], "hello", "the first message must be hello");
        self.reply(
            &hello,
            json!({"version": version, "generation": 1, "framed": false,
                "core": {"id": "x", "name": "test"}, "methods": ["hello", "terminal.list"], "features": []}),
        )
        .await;
        true
    }

    /// Keep the connection open and silent until the client goes away.
    pub async fn hold(mut self) {
        while self.read().await.is_some() {}
    }

    /// The next frame of a connection in framed mode: `(channel, kind, payload)`.
    /// `None` when the client is gone.
    pub async fn read_frame(&mut self) -> Option<(u32, u8, Vec<u8>)> {
        let mut header = [0u8; 9];
        self.reader.read_exact(&mut header).await.ok()?;
        let channel = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let len = u32::from_le_bytes([header[5], header[6], header[7], header[8]]) as usize;
        let mut payload = vec![0u8; len];
        self.reader.read_exact(&mut payload).await.ok()?;
        Some((channel, header[4], payload))
    }

    /// Send one frame on a connection in framed mode.
    pub async fn send_frame(&mut self, channel: u32, kind: u8, payload: &[u8]) {
        let mut bytes = channel.to_le_bytes().to_vec();
        bytes.push(kind);
        bytes.extend_from_slice(&u32::try_from(payload.len()).unwrap().to_le_bytes());
        bytes.extend_from_slice(payload);
        let _ = self.writer.write_all(&bytes).await;
    }
}

/// A scripted stand-in for the engine socket.
pub struct Scripted {
    pub socket: PathBuf,
    seen: Arc<Mutex<Vec<Value>>>,
    accepted: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl Scripted {
    /// Every request line any connection received, in order.
    pub fn seen(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }

    /// The methods of every request received, in order.
    pub fn methods(&self) -> Vec<String> {
        self.seen().iter().map(|request| request["method"].as_str().unwrap_or_default().to_string()).collect()
    }

    /// How many connections were accepted.
    pub fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }

    pub fn engine(&self) -> SocketEngine {
        SocketEngine::new(&self.socket)
    }
}

impl Drop for Scripted {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Listen on `socket`; `handler(n, conn)` runs for the n-th connection (from 0).
pub fn serve<F, Fut>(socket: PathBuf, handler: F) -> Scripted
where
    F: Fn(usize, Conn) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let listener = UnixListener::bind(&socket).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let accepted = Arc::new(AtomicUsize::new(0));
    let (seen_in_task, accepted_in_task) = (seen.clone(), accepted.clone());
    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { return };
            let index = accepted_in_task.fetch_add(1, Ordering::SeqCst);
            let (reader, writer) = stream.into_split();
            let conn = Conn { reader: BufReader::new(reader), writer, seen: seen_in_task.clone() };
            tokio::spawn(handler(index, conn));
        }
    });
    Scripted { socket, seen, accepted, task }
}

/// A scratch folder with a short path (deleted on drop); no engine is started.
pub fn scratch() -> EngineSpace {
    EngineSpace::new().unwrap()
}

/// The client for a space's isolated engine.
pub fn client(space: &EngineSpace) -> SocketEngine {
    SocketEngine::new(space.socket_path())
}

/// A program for a test terminal: scratch home, scratch folder, no parent.
pub fn program<S: Into<String>>(space: &EngineSpace, argv: impl IntoIterator<Item = S>) -> RunRequest {
    let mut request = RunRequest::new(argv);
    request.env = space.terminal_env();
    request.cwd = Some(space.home().display().to_string());
    request.no_parent = true;
    request
}

pub fn labels(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect()
}

/// Poll `check` until it returns `Some`, for at most `limit`.
pub async fn eventually<T, F, Fut>(limit: Duration, what: &str, mut check: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    let started = Instant::now();
    loop {
        if let Some(value) = check().await {
            return value;
        }
        assert!(started.elapsed() < limit, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
