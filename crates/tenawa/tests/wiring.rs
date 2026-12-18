#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! What the service is wired to, with the real binary in an isolated engine
//! space: the alerts (the `alert_targets` tool and the watcher), the home
//! folder the tools know, and marks that survive an engine that cannot be
//! reached for a moment.

mod common;

use common::{Service, cli, cli_json, engine, eventually, eventually_async, plain_session, write_settings};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tenawa_agents::AgentSet;
use tenawa_alerts::{NoBridge, NoJournal, Senders, TerminalSender, Watcher, WebhookRequest, WebhookSender};
use tenawa_core::Level;
use tenawa_core::names::Dirs;
use tenawa_engine::fake::FakeEngine;
use tenawa_engine::{
    AttachRequest, Attachment, ChangeStream, Engine, EngineError, EngineExt, RunRequest, SubscribeOptions,
};
use tenawa_store::{DeliveryError, Mark, Store};
use tenawa_testkit::EngineSpace;
use tenawa_testkit::agent::{Report, TestAgent};
use tenawa_tools::{BoxFuture, Caller, Dispatcher, SystemClock, ToolContext, builtin_tools};

/// One request a [`Receiver`] got.
#[derive(Debug, Clone)]
struct Posted {
    method: String,
    path: String,
    body: Value,
}

/// A local stand-in for a webhook receiver: it keeps what it is sent and
/// answers `200`. It listens on a port the system chose.
struct Receiver {
    port: u16,
    got: Arc<Mutex<Vec<Posted>>>,
}

impl Receiver {
    fn start() -> Receiver {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let got = Arc::new(Mutex::new(Vec::new()));
        let kept = got.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if let Some(posted) = take_request(stream) {
                    kept.lock().unwrap().push(posted);
                }
            }
        });
        Receiver { port, got }
    }

    fn address(&self) -> String {
        format!("http://127.0.0.1:{}/hook", self.port)
    }

    fn got(&self) -> Vec<Posted> {
        self.got.lock().unwrap().clone()
    }
}

/// Read one HTTP request and answer it with `200`.
fn take_request(stream: TcpStream) -> Option<Posted> {
    answer_request(stream, 200)
}

/// Read one HTTP request and answer it with the status `code`.
fn answer_request(stream: TcpStream, code: u16) -> Option<Posted> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut first = String::new();
    reader.read_line(&mut first).ok()?;
    let mut words = first.split_whitespace();
    let (method, path) = (words.next()?.to_string(), words.next()?.to_string());
    let mut length = 0;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).ok()?;
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok()?;
        }
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).ok()?;
    let mut stream = stream;
    let head = format!("HTTP/1.1 {code} Answer\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    stream.write_all(head.as_bytes()).ok()?;
    Some(Posted { method, path, body: serde_json::from_slice(&body).unwrap_or(Value::Null) })
}

/// A receiver that answers one request after the other with these status
/// codes, and then no more: where it listens (a port the system chose).
fn answering(codes: &[u16]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let codes = codes.to_vec();
    thread::spawn(move || {
        for code in codes {
            let Ok((stream, _)) = listener.accept() else { return };
            answer_request(stream, code);
        }
    });
    format!("http://127.0.0.1:{port}/flaky")
}

/// What `tenawa status` says about the alert targets, on a computer that
/// keeps its clock nine hours east of UTC.
fn targets_in_status(space: &EngineSpace, label: &str) -> String {
    let output = common::tenawa(space)
        .env("TZ", "KST-9")
        .arg("status")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let line = text
        .lines()
        .find(|line| line.starts_with(label))
        .unwrap_or_else(|| panic!("no `{label}` line in:\n{text}"));
    line[label.len()..].trim().to_string()
}

/// The status text says that the last delivery to a target failed, with
/// the word and the time its record holds. (That a target without a failure
/// on record says nothing about its deliveries is pinned where the text is
/// made, in `cli/status.rs`; here the record itself is read after a later
/// delivery arrived.)
#[test]
fn status_says_that_the_last_delivery_to_a_target_failed_with_what_its_record_holds() {
    let space = EngineSpace::start().unwrap();
    let _service = Service::start(&space);
    let tool = |words: &[&str]| {
        let (code, answer) = cli_json(&space, words);
        assert_eq!(code, 0, "{words:?}: {answer}");
        answer
    };
    let add = |address: &str| {
        let added = tool(&["alert_targets", "--action", "add", "--kind", "webhook", "--value", address]);
        added["target"]["target_id"].as_str().unwrap().to_string()
    };
    let test = |id: &str| tool(&["alert_targets", "--action", "test", "--target-id", id]);
    let record = |id: &str| {
        let listed = tool(&["alert_targets", "--action", "list"]);
        let targets = listed["targets"].as_array().unwrap();
        targets.iter().find(|target| target["target_id"] == json!(id)).cloned().unwrap()
    };

    // A receiver that is down: nothing listens there (the port was free a
    // moment ago). And one that takes a message, then fails, then takes one.
    let nobody = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let down = add(&format!("http://127.0.0.1:{nobody}/down"));
    let flaky = add(&answering(&[200, 500, 200]));

    let sent = test(&down);
    assert_eq!((&sent["ok"], &sent["error"]), (&json!(false), &json!("refused")), "{sent}");
    assert_eq!(test(&flaky)["ok"], true);
    let arrived = record(&flaky)["last_ok_at"].as_str().unwrap().to_string();
    let sent = test(&flaky);
    assert_eq!((&sent["ok"], &sent["error"]), (&json!(false), &json!("http_5xx")), "{sent}");

    // Both say so: the word of the record, and for the one that had a
    // delivery arrive, when (in the local time of the computer).
    let moment = tenawa_store::chrono::DateTime::parse_from_rfc3339(&arrived).unwrap();
    let nine_east = tenawa_store::chrono::FixedOffset::east_opt(9 * 3600).unwrap();
    let local = moment.with_timezone(&nine_east).format("%Y-%m-%d %H:%M:%S %:z").to_string();
    assert_eq!(
        targets_in_status(&space, "Alert targets:"),
        format!(
            "2: http://127.0.0.1…down (key absent, last delivery failed: refused, no delivery succeeded yet), \
             http://127.0.0.1…laky (key absent, last delivery failed: http_5xx, last success {local})"
        )
    );
    write_settings(&space, "language = \"ko\"\n");
    assert_eq!(
        targets_in_status(&space, "보낼 곳:"),
        format!(
            "2: http://127.0.0.1…down (키 없음, 마지막 전송 실패: refused, 성공한 전송 아직 없음), \
             http://127.0.0.1…laky (키 없음, 마지막 전송 실패: http_5xx, 마지막 성공 {local})"
        )
    );
    // `--json` lists the targets as before.
    let (_, json_status) = cli_json(&space, &["status", "--json"]);
    let listed = json_status["alert_targets"].as_array().unwrap();
    let keys: Vec<&str> = listed[0].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["has_key", "kind", "target_id", "value_shown"], "{json_status}");

    // A delivery that arrives takes the failure off the record: what the
    // sentence rests on.
    assert_eq!(test(&flaky)["ok"], true);
    let now = record(&flaky);
    assert_eq!(now["last_error"], Value::Null, "{now}");
    assert_ne!(now["last_ok_at"], json!(arrived), "{now}");
    assert_eq!(record(&down)["last_error"], "refused");
}

/// What a `connection` caller sees: a dispatcher of the test's own over the
/// space's engine and store.
fn outside_view(space: &EngineSpace) -> (Dispatcher, Store) {
    let store = Store::open(&Dirs { config: space.config_dir(), data: space.data_dir() }).unwrap();
    let engine: Arc<dyn Engine> = Arc::new(engine(space));
    let context =
        ToolContext::new(engine, store.clone(), AgentSet::builtin(), "outside", Arc::new(SystemClock));
    (Dispatcher::new(context, builtin_tools([]).unwrap()), store)
}

async fn ids_seen_by(dispatcher: &Dispatcher, caller: &Caller) -> Vec<String> {
    let overview = dispatcher.call(caller, "overview", json!({"scope": "all"})).await.unwrap();
    overview["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap().to_string())
        .collect()
}

/// The session's row as the command line shows it.
fn row_of(space: &EngineSpace, address: &str) -> Value {
    let (code, overview) = cli_json(space, &["overview", "--scope", "all"]);
    assert_eq!(code, 0, "{overview}");
    let rows = overview["sessions"].as_array().unwrap();
    rows.iter().find(|row| row["id"] == json!(address)).cloned().unwrap_or(Value::Null)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blocked_session_is_alerted_once_and_gets_its_since() {
    let space = EngineSpace::start().unwrap();
    let service = Service::start(&space);
    let receiver = Receiver::start();

    // Without the service the tool is still known to the command line.
    let (code, help, _) = cli(&space, &["alert_targets", "--help"]);
    assert_eq!(code, 0);
    assert!(help.contains("--action") && help.contains("--value"), "{help}");

    let (code, added) = cli_json(
        &space,
        &["alert_targets", "--action", "add", "--kind", "webhook", "--value", &receiver.address()],
    );
    assert_eq!(code, 0, "{added}");
    let (_, listed) = cli_json(&space, &["alert_targets", "--action", "list"]);
    assert_eq!(listed["targets"].as_array().unwrap().len(), 1, "{listed}");
    assert!(!listed.to_string().contains("/hook"), "the address is only ever shown shortened: {listed}");

    // A session whose program reports its status the way an agent does.
    // Nothing here asks the service about it before the alert has arrived:
    // whatever the service knows by then it learned from the engine itself.
    let agent = TestAgent::in_space(&space).unwrap();
    let mut request = RunRequest::new(agent.argv());
    request.env = space.terminal_env();
    request.cwd = Some(space.home().display().to_string());
    request.no_parent = true;
    request.name = Some("driven".to_string());
    let address = engine(&space).run(&request).await.unwrap().address.clone();
    let reported = |state: &'static str| {
        let (space, address) = (&space, address.clone());
        async move {
            eventually_async(&format!("the engine to know the session is {state}"), || async {
                let now = engine(space).get(&address).await.unwrap();
                now.status.as_ref().is_some_and(|status| status.state == state).then_some(())
            })
            .await;
        }
    };
    agent.report(&Report::working()).unwrap();
    reported("working").await;
    // (Long enough for the watcher to have looked at the working session.)
    tokio::time::sleep(Duration::from_millis(500)).await;
    agent.report(&Report::blocked("permission")).unwrap();
    reported("blocked").await;

    // One POST to the receiver...
    let posted = eventually("the alert to arrive", || {
        let got = receiver.got();
        (!got.is_empty()).then_some(got)
    });
    assert_eq!((posted[0].method.as_str(), posted[0].path.as_str()), ("POST", "/hook"), "{}", service.log());
    let sent = posted[0].body.to_string();
    assert!(sent.contains("needs_you") && sent.contains(&address), "{sent}");

    // ...one entry in the ledger...
    let (code, news) = cli_json(&space, &["whats_new"]);
    assert_eq!(code, 0, "{news}");
    let alerts = news["alerts"].as_array().unwrap();
    assert_eq!(alerts.len(), 1, "{news}");
    assert_eq!((&alerts[0]["kind"], &alerts[0]["id"]), (&json!("needs_you"), &json!(address)), "{news}");
    assert_eq!(alerts[0]["wait_kind"], "permission");

    // ...and the row says since when it waits: the watcher saw it change.
    let row = row_of(&space, &address);
    assert_eq!((&row["state"], &row["wait_kind"]), (&json!("blocked"), &json!("permission")), "{row}");
    let since = row["since"].as_str().unwrap_or_else(|| panic!("no `since` in {row}"));
    assert!(since.ends_with('Z') && since.contains('T'), "{since}");

    // It stays one of each while the session keeps waiting.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(receiver.got().len(), 1, "{:?}", receiver.got());
    assert_eq!(cli_json(&space, &["whats_new"]).1["alerts"].as_array().unwrap().len(), 1);
    let (_, targets) = cli_json(&space, &["alert_targets", "--action", "list"]);
    assert!(targets["targets"][0]["last_ok_at"].is_string(), "{targets}");
    assert_eq!(targets["targets"][0]["last_error"], Value::Null);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn marks_survive_an_engine_that_cannot_be_reached_for_a_moment() {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, "[capture]\nholder_check_s = 1\n");
    let service = Service::start(&space);
    let shown = plain_session(&space, "shown", BTreeMap::new()).await;
    let secret = plain_session(&space, "secret", BTreeMap::new()).await;
    assert_eq!(cli(&space, &["hide", &secret]).0, 0);
    let (code, muted) = cli_json(&space, &["mute", "--id", &secret, "--on"]);
    assert_eq!(code, 0, "{muted}");
    let (dispatcher, store) = outside_view(&space);
    let outside = Caller::connection("app", Level::Full);
    assert_eq!(ids_seen_by(&dispatcher, &outside).await, std::slice::from_ref(&shown));

    // The engine restarts, again and again, for longer than several rounds
    // of the service take, until the service has demonstrably looked while
    // nobody answered. (A restart keeps the programs running.)
    let unreachable = "cannot be listed";
    let started = std::time::Instant::now();
    let mut restarts = 0;
    while started.elapsed() < Duration::from_secs(4) || !service.log().contains(unreachable) {
        // (The limit is a time, not a number of restarts: how long one
        // restart takes differs between computers, and on Linux sixty of
        // them fit into the four seconds.)
        assert!(
            started.elapsed() < common::PATIENCE,
            "the service never looked while the engine was away:\n{}",
            service.log()
        );
        let restarted = space.hc_output(&["server", "restart", "--json"]).unwrap();
        assert!(restarted.status.success(), "{}", String::from_utf8_lossy(&restarted.stderr));
        restarts += 1;
        // A hidden session never shows, also not while this goes on.
        if let Ok(overview) = dispatcher.call(&outside, "overview", json!({"scope": "all"})).await {
            assert!(!overview.to_string().contains("secret"), "after restart {restarts}: {overview}");
        }
    }
    // The engine is back for good: the service looks a few more times.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    service.wait_for_log(unreachable);

    // Both sessions lived through it, and so did the marks.
    for address in [&shown, &secret] {
        assert_eq!(engine(&space).get(address).await.unwrap().state, "live");
    }
    assert_eq!(ids_seen_by(&dispatcher, &outside).await, std::slice::from_ref(&shown));
    assert_eq!(store.marked(Mark::Hidden).unwrap(), BTreeSet::from([secret.clone()]));
    assert_eq!(store.marked(Mark::Muted).unwrap(), BTreeSet::from([secret.clone()]));
    let row = row_of(&space, &secret);
    assert_eq!((&row["hidden"], &row["muted"]), (&json!(true), &json!(true)), "{row}");

    // And a session that really ends still takes its marks with it.
    engine(&space).kill(&secret).await.unwrap();
    eventually("the marks of the ended session to be forgotten", || {
        (store.marked(Mark::Hidden).unwrap().is_empty() && store.marked(Mark::Muted).unwrap().is_empty())
            .then_some(())
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tools_know_the_home_folder() {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, "start_mode = \"ask\"\n");
    // A stand-in agent: a shell that says where it is and stays.
    let agents = space.config_dir().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("standin.toml"),
        "name = \"standin\"\nprograms = [\"standin-agent\"]\n\
         command = [\"/bin/sh\", \"-c\", \"echo standin-in:$(pwd -P); exec cat\"]\n",
    )
    .unwrap();
    let project = space.home().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    // A conversation log where the built-in `claude` definition keeps them.
    let log = space.home().join(".claude").join("projects").join("-work-alpha").join("sess-a.jsonl");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    let line = |kind: &str, content: Value| {
        json!({"type": kind, "timestamp": "2026-02-27T09:00:00Z", "sessionId": "sess-a", "cwd": "/work/alpha",
            "isSidechain": false, "message": {"role": kind, "content": content}})
        .to_string()
    };
    let lines = [
        line("user", json!("Teach the zebra crossing to blink")),
        line("assistant", json!([{"type": "text", "text": "It blinks now"}])),
    ];
    std::fs::write(&log, format!("{}\n", lines.join("\n"))).unwrap();
    let _service = Service::start(&space);

    // `~/…` is a folder inside the home folder of the service's owner.
    let (code, started) = cli_json(&space, &["start_session", "--folder", "~/proj", "--agent", "standin"]);
    assert_eq!(code, 0, "{started}");
    assert_eq!(started["folder"], json!(project.display().to_string()), "{started}");
    assert_eq!(started["agent"], "standin");
    let address = started["id"].as_str().unwrap().to_string();
    let wanted = format!("standin-in:{}", project.canonicalize().unwrap().display());
    eventually("the stand-in to say where it started", || {
        let (_, look) = cli_json(&space, &["look", "--id", &address]);
        look["screen"].as_str().is_some_and(|screen| screen.contains(&wanted)).then_some(())
    });
    // A folder that is not there is still refused, by its full path.
    let (code, missing) = cli_json(&space, &["start_session", "--folder", "~/nowhere", "--agent", "standin"]);
    assert_eq!((code, &missing["error"]), (1, &json!("folder_missing")), "{missing}");

    // The logs of the built-in agents are found under the same home folder.
    let (code, found) = cli_json(&space, &["find_conversations", "--query", "zebra crossing"]);
    assert_eq!(code, 0, "{found}");
    assert_eq!(found["hosts"][0]["ok"], true, "{found}");
    let results = found["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{found}");
    assert_eq!(
        (&results[0]["agent"], &results[0]["session_id"], &results[0]["folder"]),
        (&json!("claude"), &json!("sess-a"), &json!("/work/alpha")),
        "{found}"
    );
    assert_eq!(results[0]["first_prompt"], "Teach the zebra crossing to blink");
}

/// An engine in which, each time it has said which terminals there are, a
/// new session starts and is hidden and muted at once: the list just given
/// cannot know that session.
struct StartsOneAfterEveryList {
    inner: Arc<FakeEngine>,
    store: Store,
    late: Mutex<Vec<String>>,
}

impl Engine for StartsOneAfterEveryList {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        Box::pin(async move {
            let answer = self.inner.call(method, params, timeout).await;
            if method == "terminal.list" {
                let started = self.inner.add_terminal(json!({}));
                self.store.set_mark(Mark::Hidden, &started).unwrap();
                self.store.set_mark(Mark::Muted, &started).unwrap();
                self.late.lock().unwrap().push(started);
            }
            answer
        })
    }

    fn subscribe(&self, options: SubscribeOptions) -> ChangeStream {
        self.inner.subscribe(options)
    }

    fn attach(&self, request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>> {
        self.inner.attach(request)
    }
}

/// A sender that is never asked to send in these tests.
struct Unused;

impl WebhookSender for Unused {
    fn post(&self, _request: WebhookRequest) -> BoxFuture<'_, Result<(), DeliveryError>> {
        Box::pin(async { Err(DeliveryError::Failed) })
    }
}

impl TerminalSender for Unused {
    fn type_into<'a>(
        &'a self,
        _host: &'a str,
        _session: &'a str,
        _text: &'a str,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async { Err(DeliveryError::Failed) })
    }
}

#[tokio::test]
async fn the_watcher_does_not_forget_a_mark_set_after_the_engine_was_asked() {
    let root = std::env::temp_dir().join(format!("tenawa-wiring-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
    let inner = Arc::new(FakeEngine::new());
    let ended = inner.add_terminal(json!({}));
    inner.finish(&ended, 0);
    store.set_mark(Mark::Hidden, &ended).unwrap();
    let engine =
        Arc::new(StartsOneAfterEveryList { inner, store: store.clone(), late: Mutex::new(Vec::new()) });
    let context =
        ToolContext::new(engine.clone(), store.clone(), AgentSet::builtin(), "box", Arc::new(SystemClock));
    let senders =
        Senders { webhook: Arc::new(Unused), terminal: Arc::new(Unused), channel: Arc::new(NoBridge) };
    let mut watcher = Watcher::new(context, senders, Arc::new(NoJournal));

    for round in 1..=3 {
        watcher.look().await;
        let late: BTreeSet<String> = engine.late.lock().unwrap().iter().cloned().collect();
        assert_eq!(late.len(), round, "one session started after each list");
        assert_eq!(store.marked(Mark::Hidden).unwrap(), late, "round {round}: hidden stays hidden");
        assert_eq!(store.marked(Mark::Muted).unwrap(), late, "round {round}");
    }
    // (The mark of the session that had really ended went in the first round.)
    assert!(!store.marked(Mark::Hidden).unwrap().contains(&ended));
    let _ = std::fs::remove_dir_all(&root);
}
