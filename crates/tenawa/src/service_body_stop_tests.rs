//! The stop request of the service (decision 0119), through the real body of the service over a listener that is
//! handed in and a fake engine, on every operating system. It is the module `service_body::stop_request`.

use super::*;
use serde_json::json;
use std::fs::OpenOptions;
use std::sync::Mutex;
use tenawa_engine::fake::FakeEngine;
use tokio::io::DuplexStream;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// A seam whose connections and stop events come from the test, with the stop operation of a service that was
/// started detached or not, as the seam of Windows gives it: its own stop event handed to
/// [`crate::ops::stop_ops`].
struct Started {
    connections: Mutex<Option<UnboundedReceiver<DuplexStream>>>,
    stops: Mutex<Option<UnboundedReceiver<&'static str>>>,
    stop: UnboundedSender<&'static str>,
    detached: bool,
}

struct Listener(tokio::sync::Mutex<UnboundedReceiver<DuplexStream>>);

impl Seam for Started {
    type Stream = DuplexStream;
    type Listener = Listener;
    type Signals = UnboundedReceiver<&'static str>;

    fn create_lock_file(&self, path: &Path) -> io::Result<File> {
        OpenOptions::new().write(true).create(true).truncate(false).open(path)
    }

    fn signals(&self) -> io::Result<Self::Signals> {
        self.stops.lock().unwrap().take().ok_or_else(|| io::Error::other("signals taken twice"))
    }

    async fn next_signal(signals: &mut Self::Signals) -> &'static str {
        match signals.recv().await {
            Some(name) => name,
            None => std::future::pending().await,
        }
    }

    fn listen(&self, _data: &Path) -> Result<Listener, ServeError> {
        let connections = self.connections.lock().unwrap().take();
        Ok(Listener(tokio::sync::Mutex::new(connections.expect("the listener is made once"))))
    }

    async fn accept(listener: &Listener) -> io::Result<DuplexStream> {
        match listener.0.lock().await.recv().await {
            Some(stream) => Ok(stream),
            None => std::future::pending().await,
        }
    }

    fn endpoint(&self, _data: &Path) -> String {
        "the listener that was handed in".to_string()
    }

    fn remove_endpoint(&self, _data: &Path) {}

    fn own_ops(&self) -> Vec<Op> {
        crate::ops::stop_ops(self.detached, self.stop.clone())
    }
}

#[derive(Clone, Default)]
struct Said(Arc<Mutex<Vec<u8>>>);

impl io::Write for Said {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Said {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

/// Gone when the test ends, however it ends.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A service of this computer only, running over the seam above and a fake engine that has one session.
struct Running {
    service: JoinHandle<Result<Ended, ServeError>>,
    connections: UnboundedSender<DuplexStream>,
    stop: UnboundedSender<&'static str>,
    fake: Arc<FakeEngine>,
    session: String,
    said: Said,
    _folder: Folder,
}

async fn running(name: &str, detached: bool) -> Running {
    let folder = Folder(std::env::temp_dir().join(format!("tenawa-stop-{}-{name}", std::process::id())));
    let _ = std::fs::remove_dir_all(&folder.0);
    std::fs::create_dir_all(&folder.0).unwrap();
    let dirs = Dirs { config: folder.0.join("config"), data: folder.0.join("data") };
    let store = Store::open(&dirs).unwrap();
    let fake = Arc::new(FakeEngine::new());
    let session = fake.add_terminal(json!({}));
    let process = Process {
        env: vec![
            ("HOME".to_string(), folder.0.join("home").display().to_string()),
            ("TENAWA_CONFIG_DIR".to_string(), dirs.config.display().to_string()),
            ("TENAWA_DATA_DIR".to_string(), dirs.data.display().to_string()),
        ],
        pid: 4242,
        host: "box".to_string(),
        ..Process::default()
    };
    let place = Place::read(&store, &process).unwrap();
    let engine_config = EngineConfig {
        socket: folder.0.join("engine.sock"),
        program: PathBuf::from("hc"),
        login_shell: PathBuf::from("/bin/sh"),
        env: Default::default(),
        start: EngineStart::External,
    };
    let (connections, accepted) = unbounded_channel();
    let (stop, stops) = unbounded_channel();
    let seam = Started {
        connections: Mutex::new(Some(accepted)),
        stops: Mutex::new(Some(stops)),
        stop: stop.clone(),
        detached,
    };
    let said = Said::default();
    let log = Log::to(said.clone(), Arc::new(SystemClock));
    let engine: Arc<dyn Engine> = fake.clone();
    let service = tokio::spawn(async move {
        let context =
            Context { process: &process, dirs: &dirs, store: &store, log: &log, profile: Profile::Local };
        let mut signals = seam.signals().unwrap();
        let mut kept = Kept { listener: None, hub: None, meeting: None };
        run_as(&seam, &context, &mut signals, &place, &mut kept, engine, engine_config).await
    });
    let ready = async {
        while !said.text().contains("service ready") {
            assert!(!service.is_finished(), "ended before it was ready: {}", said.text());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), ready).await.expect("the service never got ready");
    // Time passes (the clock is paused: every job gets its rounds).
    tokio::time::sleep(Duration::from_secs(2 * 3600)).await;
    Running { service, connections, stop, fake, session, said, _folder: folder }
}

impl Running {
    /// One request over a new connection: the answer.
    async fn ask(&self, op: &str, params: Value) -> Value {
        let (client, server) = tokio::io::duplex(64 * 1024);
        self.connections.send(server).unwrap();
        let mut client = BufReader::new(client);
        let line = format!("{}\n", json!({"op": op, "params": params}));
        client.get_mut().write_all(line.as_bytes()).await.unwrap();
        let mut answer = String::new();
        tokio::time::timeout(Duration::from_secs(30), client.read_line(&mut answer))
            .await
            .expect("no answer in time")
            .unwrap();
        serde_json::from_str(&answer).expect("the connection was closed without an answer")
    }

    async fn ended(&mut self) -> Result<Ended, ServeError> {
        tokio::time::timeout(Duration::from_secs(60), &mut self.service)
            .await
            .expect("the service did not end")
            .unwrap()
    }
}

#[tokio::test(start_paused = true)]
async fn the_stop_request_ends_a_detached_service_and_sends_the_engine_nothing() {
    let mut service = running("detached", true).await;
    // It is no tool of the table and no tool call: an entrance from outside and the MCP server have no other way
    // to the service than these.
    assert!(tenawa_core::tools::tool("stop").is_none(), "`stop` must not be a tool");
    for caller in ["cli", "stdio"] {
        let refused = service.ask("call", json!({"caller": caller, "tool": "stop", "input": {}})).await;
        assert_eq!(refused["error"]["error"], "invalid_input", "{refused}");
    }
    assert!(!service.service.is_finished());

    assert_eq!(service.ask("stop", json!({})).await, json!({"ok": true, "result": {"stopping": true}}));
    assert!(matches!(service.ended().await, Ok(Ended::Stopped)));
    let said = service.said.text();
    assert!(said.contains("a stop request received, shutting down"), "{said}");
    // Nothing but what the rounds read with ever reached the engine, and the session is still there.
    const READING: [&str; 5] = ["hello", "rpc.discover", "terminal.list", "terminal.get", "terminal.read"];
    let more: Vec<String> = service
        .fake
        .calls()
        .into_iter()
        .map(|call| call.method)
        .filter(|method| !READING.contains(&method.as_str()))
        .collect();
    assert!(more.is_empty(), "sent to the engine: {more:?}");
    let listed = service.fake.call("terminal.list", json!({}), None).await.unwrap();
    assert!(listed.to_string().contains(&service.session), "the session is gone: {listed}");
}

#[tokio::test(start_paused = true)]
async fn a_service_that_was_not_started_detached_has_no_stop_request() {
    let mut service = running("window", false).await;
    let refused = service.ask("stop", json!({})).await;
    let words = refused["error"]["message"].as_str().unwrap_or_default();
    assert!(words.contains("has no operation named"), "{refused}");
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert!(!service.service.is_finished(), "the service ended: {}", service.said.text());
    service.stop.send("a stop event").unwrap();
    service.ended().await.unwrap();
}
