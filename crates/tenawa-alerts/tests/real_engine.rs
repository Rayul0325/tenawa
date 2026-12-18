#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! End to end: a real engine in an isolated space, the test agent reporting
//! its status the way a real agent does, the running watcher, the real
//! webhook sender and a local receiver.

mod common;

use common::{Answer, KEY, Lines, Receiver, URGENT};
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tenawa_agents::AgentSet;
use tenawa_alerts::{Senders, Watcher, WatcherOptions};
use tenawa_core::names::Dirs;
use tenawa_engine::{Engine, EngineExt, RunRequest, SocketEngine};
use tenawa_store::{AlertKind, DeliveryError, NewTarget, Secret, Store, TargetKind};
use tenawa_testkit::EngineSpace;
use tenawa_testkit::agent::{Report, TestAgent};
use tenawa_tools::{SystemClock, ToolContext};

const PATIENCE: Duration = Duration::from_secs(30);
const HOST: &str = "testbox";

/// Poll `check` until it gives something, for at most [`PATIENCE`].
async fn eventually<T, F, Fut>(what: &str, mut check: F) -> T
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
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Start `argv` in a test terminal: scratch home, no parent.
async fn start(space: &EngineSpace, engine: &SocketEngine, name: &str, argv: Vec<String>) -> String {
    let mut request = RunRequest::new(argv);
    request.env = space.terminal_env();
    request.cwd = Some(space.home().display().to_string());
    request.no_parent = true;
    request.name = Some(name.to_string());
    engine.run(&request).await.unwrap().address.clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_session_going_blocked_reaches_the_ledger_a_webhook_and_a_directing_agent() {
    let space = EngineSpace::start().unwrap();
    let store = Store::open(&Dirs { config: space.config_dir(), data: space.data_dir() }).unwrap();
    let engine = SocketEngine::new(space.socket_path());
    let shared: Arc<dyn Engine> = Arc::new(engine.clone());
    let context =
        ToolContext::new(shared.clone(), store.clone(), AgentSet::builtin(), HOST, Arc::new(SystemClock));

    // Where alerts go: a webhook with a key, a directing agent's session,
    // and a bare shell somebody registered by mistake.
    let receiver = Receiver::start(Answer::Status(200)).await;
    let now = context.now();
    let add = |kind, value: String, key: Option<&str>| {
        let new = NewTarget {
            kind,
            value,
            kinds: URGENT.into_iter().collect(),
            key: key.map(Secret::new),
            added_by: "cli".to_string(),
        };
        store.add_alert_target(new, now).unwrap().0
    };
    add(TargetKind::Webhook, receiver.url("/hook/path-token"), Some(KEY));
    let boss_agent = TestAgent::in_space(&space).unwrap();
    let boss = start(&space, &engine, "boss", boss_agent.argv()).await;
    boss_agent.report(&Report::idle()).unwrap();
    let shell = start(&space, &engine, "shell", vec!["/bin/sh".into(), "-c".into(), "exec cat".into()]).await;
    add(TargetKind::Terminal, boss.clone(), None);
    let shell_target = add(TargetKind::Terminal, shell.clone(), None);
    eventually("the directing agent to report idle", || async {
        let status = engine.get(&boss).await.ok()?.status.clone()?;
        (status.state == "idle").then_some(())
    })
    .await;

    let journal = Arc::new(Lines::default());
    let watcher = Watcher::new(context.clone(), Senders::real(shared, HOST).unwrap(), journal.clone());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let running = tokio::spawn(watcher.run(WatcherOptions::default(), async move {
        let _ = stopped.await;
    }));

    // A session works, then needs an answer.
    let agent = TestAgent::in_space(&space).unwrap();
    let session = start(&space, &engine, "api", agent.argv()).await;
    agent.report(&Report::working()).unwrap();
    eventually("the session to report working", || async {
        let status = engine.get(&session).await.ok()?.status.clone()?;
        (status.state == "working").then_some(())
    })
    .await;
    assert!(store.alerts_after(0, 10).unwrap().is_empty(), "working is no alert");
    agent.report(&Report::blocked("permission").msg("Allow the command?")).unwrap();

    // The ledger.
    let alert = eventually("the alert to reach the ledger", || async {
        store.alerts_after(0, 10).unwrap().into_iter().next()
    })
    .await;
    assert_eq!((alert.seq, alert.kind), (1, AlertKind::NeedsYou));
    assert_eq!((alert.id.as_str(), alert.host.as_str()), (session.as_str(), HOST));
    assert_eq!(alert.name.as_deref(), Some("api"));
    assert_eq!(alert.wait_kind.as_deref(), Some("permission"));
    assert_eq!(alert.msg.as_deref(), Some("Allow the command?"));
    assert_eq!(alert.turn, Some(1));
    assert!(!alert.reminder && !alert.after_restart);

    // The webhook.
    let got = eventually("the POST to arrive", || async { receiver.received().into_iter().next() }).await;
    assert_eq!((got.method.as_str(), got.path.as_str()), ("POST", "/hook/path-token"));
    assert_eq!(got.headers.get("authorization"), Some(&format!("Bearer {KEY}")));
    let body = got.json();
    assert_eq!(body["source"], "tenawa");
    assert_eq!(body["alerts"], serde_json::json!([serde_json::to_value(&alert).unwrap()]));
    let line = format!("needs you (permission) · api · {HOST}/{session}: Allow the command?");
    assert_eq!(body["text"], line.as_str());
    assert!(body["sent_at"].is_string() && body["connect"].is_null());
    assert!(!String::from_utf8_lossy(&got.body).contains(KEY));

    // The directing agent's terminal gets the line typed in; the bare
    // shell gets nothing.
    eventually("the alert to be typed into the directing agent's terminal", || async {
        let screen = engine.read(&boss, 50).await.ok()?;
        screen.text.contains(&format!("[tenawa alert] {line}")).then_some(())
    })
    .await;
    eventually("the refusal to type into a bare shell to be written down", || async {
        let targets = store.alert_targets().unwrap();
        let target = targets.iter().find(|target| target.target_id == shell_target.target_id)?;
        (target.last_error == Some(DeliveryError::Refused)).then_some(())
    })
    .await;
    assert!(!engine.read(&shell, 50).await.unwrap().text.contains("tenawa"), "a shell would run it");

    // One stop is one alert, though the engine tells it as two events.
    assert_eq!(store.alerts_after(0, 10).unwrap().len(), 1);
    assert_eq!(receiver.received().len(), 1);

    // The session ends while it waits: `exited`, for the ledger (nobody
    // here chose that kind).
    agent.exit(1).unwrap();
    let kinds = eventually("the exit to reach the ledger", || async {
        let kinds: Vec<AlertKind> =
            store.alerts_after(0, 10).unwrap().iter().map(|alert| alert.kind).collect();
        (kinds.len() == 2).then_some(kinds)
    })
    .await;
    assert_eq!(kinds, [AlertKind::NeedsYou, AlertKind::Exited]);
    assert_eq!(receiver.received().len(), 1);

    stop.send(()).unwrap();
    running.await.unwrap();
    let written = format!("{:?}", journal.all());
    assert!(!written.contains(KEY) && !written.contains("path-token"), "{written}");
}
