#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! One contract, two engines: the same scenarios run against the real socket
//! client (with a real isolated engine) and against the in-memory fake, so
//! that code tested with the fake also holds against the real thing.

mod common;

use common::{client, eventually, labels, program};
use serde_json::json;
use std::time::Duration;
use tenawa_engine::fake::FakeEngine;
use tenawa_engine::{
    AttachEnd, AttachEvent, AttachRequest, Change, ChangeStream, Engine, EngineEvent, EngineExt, ListQuery,
    RunRequest, SendOptions, SnapshotCause, SubscribeOptions, WaitOptions,
};
use tenawa_testkit::EngineSpace;
use tenawa_testkit::agent::{Report, TestAgent};

const PATIENCE: Duration = Duration::from_secs(15);

async fn next_change(stream: &mut ChangeStream) -> Change {
    tokio::time::timeout(PATIENCE, stream.next()).await.expect("a change in time").expect("an open stream")
}

/// The next event of this kind about this terminal (others are skipped).
async fn next_event(stream: &mut ChangeStream, kind: &str, terminal: &str) -> EngineEvent {
    loop {
        match next_change(stream).await {
            Change::Event(event) if event.kind == kind && event.terminal.as_deref() == Some(terminal) => {
                return event;
            }
            Change::Event(_) => {}
            other => panic!("expected a `{kind}` event, got {other:?}"),
        }
    }
}

async fn screen_shows(engine: &dyn Engine, terminal: &str, text: &str) {
    eventually(PATIENCE, text, || async {
        engine.read(terminal, 0).await.unwrap().text.contains(text).then_some(())
    })
    .await;
}

/// Start, list, read, send, label, end, remove: the same answers, the same
/// refusal words and the same events from any engine.
async fn lifecycle_contract(engine: &dyn Engine, mut request: RunRequest) {
    let mut changes = engine.subscribe(SubscribeOptions::default());
    let first = next_change(&mut changes).await;
    assert!(
        matches!(&first, Change::Snapshot { cause: SnapshotCause::Initial, terminals, .. } if terminals.is_empty())
    );

    request.name = Some("contract".to_string());
    request.labels = labels(&[("tenawa.origin", "opened")]);
    request.size = Some((100, 30));
    let started = engine.run(&request).await.unwrap();
    let address = started.address.clone();
    assert!(started.is_live() && started.is_local());
    assert_eq!(started.name.as_deref(), Some("contract"));
    assert_eq!((started.cols, started.rows), (100, 30));
    assert_eq!(started.status, None);
    assert_eq!(started.turn, 0);
    let created = next_event(&mut changes, "created", &address).await;
    assert_eq!(created.data["name"], json!("contract"));

    let listed = engine.list(&ListQuery::default()).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].address, address);
    assert_eq!(listed[0].labels, labels(&[("tenawa.origin", "opened")]));
    let other = ListQuery { all: true, labels: labels(&[("tenawa.origin", "captured")]) };
    assert!(engine.list(&other).await.unwrap().is_empty());
    assert_eq!(engine.get("contract").await.unwrap().address, address, "a name finds its terminal");
    let taken = engine.run(&request).await.unwrap_err();
    assert_eq!(taken.kind(), Some("name_taken"));

    let sent = engine.send(&address, "hello contract", &SendOptions::default()).await.unwrap();
    assert_eq!((sent.turn, sent.status.as_deref()), (0, None));
    screen_shows(engine, &address, "hello contract").await;
    let mismatch = SendOptions { only_if: Some("idle".to_string()), ..SendOptions::default() };
    assert_eq!(engine.send(&address, "no", &mismatch).await.unwrap_err().kind(), Some("status_mismatch"));
    let waited = engine
        .wait(&address, &WaitOptions { limit: Some(Duration::from_millis(100)), output: None })
        .await
        .unwrap();
    assert_eq!((waited.ended, waited.reason.as_str()), (false, "timeout"));

    let relabeled =
        engine.label(&address, &labels(&[("tenawa.origin", ""), ("tenawa.kept", "true")])).await.unwrap();
    assert_eq!(relabeled.labels, labels(&[("tenawa.kept", "true")]));
    let event = next_event(&mut changes, "labels", &address).await;
    assert_eq!(event.data["labels"], json!({"tenawa.kept": "true"}));
    assert!(engine.keep(&address, true).await.unwrap().keep);

    assert_eq!(engine.remove(&address).await.unwrap_err().kind(), Some("live"));
    assert!(engine.get("no-such-terminal").await.unwrap_err().is_not_found());
    assert_eq!(
        engine.call("no.such.function", json!({}), None).await.unwrap_err().kind(),
        Some("unknown_method")
    );

    let ended = engine.kill(&address).await.unwrap();
    assert!(ended.is_finished());
    assert_eq!((ended.reason.as_deref(), ended.exit_code), (Some("killed"), None));
    let finished = next_event(&mut changes, "finished", &address).await;
    assert_eq!(finished.data["reason"], json!("killed"));
    assert!(engine.send(&address, "late", &SendOptions::default()).await.unwrap_err().is_finished());
    assert!(engine.keys(&address, &["enter".to_string()]).await.unwrap_err().is_finished());
    assert!(engine.interrupt(&address, None).await.unwrap_err().is_finished());
    assert!(engine.attach(AttachRequest::new(&address, 80, 24)).await.unwrap_err().is_finished());
    assert_eq!(engine.keep(&address, true).await.unwrap_err().kind(), Some("invalid_params"));
    let waited = engine.wait(&address, &WaitOptions::default()).await.unwrap();
    assert_eq!((waited.ended, waited.reason.as_str()), (true, "exit"));
    assert!(engine.list(&ListQuery::default()).await.unwrap().is_empty());
    let all = engine.list(&ListQuery { all: true, ..ListQuery::default() }).await.unwrap();
    assert_eq!(all.iter().map(|terminal| terminal.address.as_str()).collect::<Vec<_>>(), [address.as_str()]);
    assert!(
        engine.read(&address, 0).await.unwrap().text.contains("hello contract"),
        "a finished screen stays readable"
    );

    assert_eq!(engine.remove(&address).await.unwrap().removed, address);
    next_event(&mut changes, "removed", &address).await;
    assert!(engine.get(&address).await.unwrap_err().is_not_found());
}

/// What a test does to make the program in `terminal` report a status.
type Reporter<'a> = &'a (dyn Fn(Report) + Sync);

/// A reporting program: status, kind and turn as any engine hands them up.
async fn status_contract(engine: &dyn Engine, address: &str, report: Reporter<'_>) {
    let mut changes = engine.subscribe(SubscribeOptions::default());
    assert!(matches!(next_change(&mut changes).await, Change::Snapshot { .. }));
    let word =
        |terminal: &tenawa_engine::Terminal| terminal.status.as_ref().map(|status| status.state.clone());
    let when = |wanted: &'static str| async move {
        eventually(PATIENCE, wanted, || async {
            let terminal = engine.get(address).await.unwrap();
            (word(&terminal).as_deref() == Some(wanted)).then_some(terminal)
        })
        .await
    };

    report(Report::working());
    let working = when("working").await;
    assert!(working.reported);
    assert_eq!(working.turn, 0);
    let event = next_event(&mut changes, "status", address).await;
    assert_eq!(event.data["status"]["state"], json!("working"));
    let sent = engine.send(address, "while working", &SendOptions::default()).await.unwrap();
    assert_eq!(sent.status.as_deref(), Some("working"));

    report(Report::blocked("permission"));
    let blocked = when("blocked").await;
    assert_eq!(blocked.status.as_ref().unwrap().kind.as_deref(), Some("permission"));
    assert_eq!(blocked.turn, 1);
    let turn = next_event(&mut changes, "turn", address).await;
    assert_eq!(turn.data, json!({"turn": 1, "state": "blocked"}));
    let refused = engine.send(address, "y", &SendOptions::default()).await.unwrap_err();
    assert_eq!(refused.kind(), Some("blocked"));
    let waited = engine.wait(address, &WaitOptions::default()).await.unwrap();
    assert_eq!(
        (waited.ended, waited.reason.as_str(), waited.status.as_deref()),
        (true, "status", Some("blocked"))
    );

    report(Report::working());
    when("working").await;
    report(Report::done());
    let done = when("done").await;
    assert_eq!(done.turn, 2);
    report(Report::idle());
    assert_eq!(when("idle").await.turn, 2);

    let ended = engine.kill(address).await.unwrap();
    assert_eq!(ended.status, None, "the status is cleared when the program ends");
}

/// The attach stream: typing shows up, a resize reaches the terminal, and a
/// detach leaves the program running.
async fn attach_contract(engine: &dyn Engine, address: &str) {
    let mut attachment = engine.attach(AttachRequest::new(address, 90, 30)).await.unwrap();
    assert_eq!(attachment.terminal().address, address);
    assert_eq!(engine.get(address).await.unwrap().cols, 90, "the viewer sets the size");

    attachment.write(b"ping\n").await.unwrap();
    let mut seen = Vec::new();
    let echoed = async {
        while !String::from_utf8_lossy(&seen).contains("ping") {
            match attachment.next().await {
                AttachEvent::Output(bytes) => seen.extend_from_slice(&bytes),
                AttachEvent::Resize { .. } => {}
                AttachEvent::End(end) => panic!("ended early: {end:?}"),
            }
        }
    };
    tokio::time::timeout(PATIENCE, echoed).await.expect("the typed text comes back");

    attachment.resize(100, 40).await.unwrap();
    eventually(PATIENCE, "the new size", || async {
        let terminal = engine.get(address).await.unwrap();
        ((terminal.cols, terminal.rows) == (100, 40)).then_some(())
    })
    .await;

    attachment.detach().await.unwrap();
    assert_eq!(tokio::time::timeout(PATIENCE, attachment.wait()).await.unwrap(), AttachEnd::Detached);
    assert!(engine.get(address).await.unwrap().is_live());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lifecycle_with_the_real_engine() {
    let space = EngineSpace::start().unwrap();
    lifecycle_contract(&client(&space), program(&space, ["/bin/sh", "-c", "exec cat"])).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lifecycle_with_the_fake() {
    lifecycle_contract(&FakeEngine::new(), RunRequest::new(["cat"])).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_with_the_real_engine() {
    let space = EngineSpace::start().unwrap();
    let engine = client(&space);
    let agent = TestAgent::in_space(&space).unwrap();
    let terminal = engine.run(&program(&space, agent.argv())).await.unwrap();
    status_contract(&engine, &terminal.address, &|report| agent.report(&report).unwrap()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_with_the_fake() {
    let fake = FakeEngine::new();
    let terminal = fake.run(&RunRequest::new(["agent"])).await.unwrap();
    let address = terminal.address.clone();
    let report = |report: Report| {
        let mut status = json!({"state": report.state});
        if let Some(kind) = report.kind {
            status["kind"] = json!(kind);
        }
        fake.set_status(&address, Some(status));
    };
    status_contract(&fake, &terminal.address, &report).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_with_the_real_engine() {
    let space = EngineSpace::start().unwrap();
    let engine = client(&space);
    let terminal = engine.run(&program(&space, ["/bin/sh", "-c", "exec cat"])).await.unwrap();
    attach_contract(&engine, &terminal.address).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_with_the_fake() {
    let fake = FakeEngine::new();
    let terminal = fake.run(&RunRequest::new(["cat"])).await.unwrap();
    attach_contract(&fake, &terminal.address).await;
}
