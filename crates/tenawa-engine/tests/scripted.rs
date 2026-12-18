#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The socket client against a scripted stand-in for the engine socket: the
//! situations a real engine cannot be made to produce on demand.

mod common;

use common::{Conn, scratch, serve};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tenawa_engine::{
    AttachRequest, Change, ChangeStream, Engine, EngineError, EngineExt, ListQuery, SendOptions,
    SnapshotCause, SocketEngine, SubscribeOptions, WaitOptions,
};
use tokio::sync::Notify;

const PATIENCE: Duration = Duration::from_secs(10);

fn current() -> &'static str {
    tenawa_core::engine::TESTED_VERSION
}

async fn next_change(stream: &mut ChangeStream) -> Change {
    tokio::time::timeout(PATIENCE, stream.next()).await.expect("a change in time").expect("an open stream")
}

/// The test fails, instead of hanging, when something never comes back.
async fn within<T>(limit: Duration, what: &str, work: impl Future<Output = T>) -> T {
    tokio::time::timeout(limit, work)
        .await
        .unwrap_or_else(|_| panic!("{what} did not come back in {limit:?}"))
}

fn fast_retry() -> SubscribeOptions {
    SubscribeOptions { retry_every: Duration::from_millis(20), ..SubscribeOptions::default() }
}

#[tokio::test]
async fn an_engine_below_the_minimum_is_engine_too_old_and_is_asked_nothing() {
    let space = scratch();
    let old = serve(space.root().join("old.sock"), |_, mut conn: Conn| async move {
        conn.greet("0.1.20").await;
        conn.hold().await;
    });
    let too_old = EngineError::TooOld {
        version: "0.1.20".to_string(),
        minimum: tenawa_core::engine::MIN_VERSION.to_string(),
    };
    let engine = old.engine();

    // A call, an attach stream and a subscription all stop at the greeting.
    assert_eq!(engine.list(&ListQuery::default()).await.unwrap_err(), too_old);
    assert_eq!(engine.attach(AttachRequest::new("t1", 80, 24)).await.unwrap_err(), too_old);
    let mut changes = engine.subscribe(fast_retry());
    assert_eq!(next_change(&mut changes).await, Change::Disconnected { error: too_old });
    drop(changes);
    assert!(old.methods().iter().all(|method| method == "hello"), "{:?}", old.methods());

    // An engine that does not say its version counts as too old as well.
    let odd = serve(space.root().join("odd.sock"), |_, mut conn: Conn| async move {
        let hello = conn.read().await.unwrap();
        conn.reply(&hello, json!({"methods": []})).await;
        conn.hold().await;
    });
    let error = odd.engine().call("server.status", json!({}), None).await.unwrap_err();
    assert!(matches!(&error, EngineError::TooOld { version, .. } if version == "unknown"), "{error:?}");
}

#[tokio::test]
async fn the_minimum_version_itself_is_accepted() {
    let space = scratch();
    let server = serve(space.root().join("min.sock"), |_, mut conn: Conn| async move {
        conn.greet(tenawa_core::engine::MIN_VERSION).await;
        let request = conn.read().await.unwrap();
        conn.reply(&request, json!({"terminals": [], "hidden_finished": 0, "machines": []})).await;
    });
    assert!(server.engine().list(&ListQuery::default()).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_call_without_an_answer_times_out() {
    let space = scratch();
    let server = serve(space.root().join("slow.sock"), |_, mut conn: Conn| async move {
        conn.greet(current()).await;
        conn.hold().await;
    });
    let engine = server.engine();

    let options = SendOptions { timeout: Some(Duration::from_millis(150)), ..SendOptions::default() };
    let error = within(PATIENCE, "the call", engine.send("t1", "hello", &options)).await.unwrap_err();
    assert_eq!(
        error,
        EngineError::Timeout { method: "terminal.send".to_string(), limit: Duration::from_millis(150) }
    );
    // The request did go out: it may have run.
    assert_eq!(server.methods(), ["hello", "terminal.send"]);

    // The client-wide limit applies when a call names none.
    let hasty = engine.with_call_timeout(Duration::from_millis(100));
    let error = within(PATIENCE, "the call", hasty.call("server.status", json!({}), None)).await.unwrap_err();
    assert_eq!(
        error,
        EngineError::Timeout { method: "server.status".to_string(), limit: Duration::from_millis(100) }
    );
}

#[tokio::test]
async fn a_socket_that_never_answers_the_greeting_is_engine_down_in_bounded_time() {
    let space = scratch();
    let server = serve(space.root().join("mute.sock"), |_, conn: Conn| conn.hold());

    // The connect limit bounds the greeting, whatever the call's own limit.
    let engine = server.engine().with_connect_timeout(Duration::from_millis(150));
    let error =
        within(PATIENCE, "the call", engine.call("terminal.list", json!({}), None)).await.unwrap_err();
    assert!(error.is_down(), "nothing was asked yet, so this is not a timeout: {error:?}");
    let error =
        within(PATIENCE, "the attach", engine.attach(AttachRequest::new("t1", 80, 24))).await.unwrap_err();
    assert!(error.is_down(), "{error:?}");
    assert_eq!(server.methods(), ["hello", "hello"]);

    // And a call with a short limit does not wait out the connect limit.
    let patient = server.engine().with_connect_timeout(Duration::from_secs(3600));
    let started = Instant::now();
    let error = patient.call("terminal.list", json!({}), Some(Duration::from_millis(150))).await.unwrap_err();
    assert!(error.is_down(), "{error:?}");
    assert!(started.elapsed() < PATIENCE);
}

#[tokio::test]
async fn a_connection_that_ends_mid_call_is_engine_down() {
    let space = scratch();
    let server = serve(space.root().join("cut.sock"), |_, mut conn: Conn| async move {
        conn.greet(current()).await;
        let _ = conn.read().await;
    });
    let error = server.engine().get("t1").await.unwrap_err();
    assert!(error.is_down(), "{error:?}");
}

#[tokio::test]
async fn an_answer_is_matched_to_its_call() {
    let space = scratch();
    let server = serve(space.root().join("ids.sock"), |_, mut conn: Conn| async move {
        conn.greet(current()).await;
        let request = conn.read().await.unwrap();
        // Something that is not the answer comes first.
        conn.send(&json!({"jsonrpc": "2.0", "method": "heartbeat", "params": {"seq": 1}})).await;
        conn.send(&json!({"jsonrpc": "2.0", "id": 4242, "result": {"live": "someone else's answer"}})).await;
        conn.reply(&request, json!({"live": 3})).await;
    });
    assert_eq!(server.engine().call("server.status", json!({}), None).await.unwrap(), json!({"live": 3}));
}

#[tokio::test]
async fn refusals_keep_the_engine_words() {
    let space = scratch();
    let server = serve(space.root().join("no.sock"), |_, mut conn: Conn| async move {
        conn.greet(current()).await;
        let request = conn.read().await.unwrap();
        match request["params"]["terminal"].as_str().unwrap() {
            "missing" => conn.refuse(&request, "not_found", "no terminal \"missing\"").await,
            "ended" => conn.refuse(&request, "finished", "t3 has finished").await,
            _ => conn.refuse(&request, "blocked", "t1 is blocked (permission)").await,
        }
    });
    let engine = server.engine();

    let missing = engine.get("missing").await.unwrap_err();
    assert!(missing.is_not_found() && !missing.is_finished());
    assert_eq!(missing.to_string(), "no terminal \"missing\"");

    let ended = engine.send("ended", "hi", &SendOptions::default()).await.unwrap_err();
    assert!(ended.is_finished() && !ended.is_not_found());

    let blocked = engine.send("t1", "hi", &SendOptions::default()).await.unwrap_err();
    assert_eq!(blocked.kind(), Some("blocked"));
    let EngineError::Refused(refusal) = &blocked else { panic!("not a refusal: {blocked:?}") };
    assert_eq!(refusal.message, "t1 is blocked (permission)");
    assert_eq!(refusal.hint.as_deref(), Some("a hint"));
    assert_eq!(refusal.code, -32000);
    assert_eq!(refusal.raw["data"]["kind"], json!("blocked"));
}

fn record(address: &str, status: Value) -> Value {
    json!({"address": address, "state": "live", "status": status, "labels": {}, "argv": ["x"],
        "cwd": "/w", "created_ms": 1, "screen": "exact", "cols": 80, "rows": 24})
}

#[tokio::test]
async fn lists_hold_only_this_computers_terminals_and_keep_unknown_words() {
    let space = scratch();
    let listing = json!({"hidden_finished": 0, "machines": [{"name": "studio", "state": "connected"}],
    "terminals": [
        record("t1", json!({"state": "pondering", "kind": "riddle"})),
        record("studio/t7", json!({"state": "working"})),
    ]});
    let answer = listing.clone();
    let server = serve(space.root().join("ls.sock"), move |_, mut conn: Conn| {
        let answer = answer.clone();
        async move {
            conn.greet(current()).await;
            let request = conn.read().await.unwrap();
            conn.reply(&request, answer).await;
        }
    });
    let engine = server.engine();

    let terminals = engine.list(&ListQuery::default()).await.unwrap();
    assert_eq!(terminals.len(), 1, "the other computer's terminal is not a tenawa session");
    assert_eq!(terminals[0].address, "t1");
    // A status word nobody knows is handed up exactly as the engine sent it.
    assert_eq!(terminals[0].status.as_ref().unwrap().state, "pondering");
    assert_eq!(terminals[0].status.as_ref().unwrap().kind.as_deref(), Some("riddle"));
    assert_eq!(terminals[0].raw(), &listing["terminals"][0]);

    // The raw call still reaches everything, unchanged.
    let raw = engine.call("terminal.list", json!({}), None).await.unwrap();
    assert_eq!(raw, listing);
}

/// "No terminals" is an empty list. An answer without the list is not the
/// protocol: read as "no sessions" it would make every session look ended,
/// and whoever tidies up after ended sessions would forget their marks.
#[tokio::test]
async fn a_list_answer_without_its_terminals_is_a_protocol_error_not_an_empty_list() {
    let space = scratch();
    let answers = [
        json!({"hidden_finished": 0, "machines": []}),
        json!({"terminals": null}),
        json!({"terminals": "none"}),
        json!({"terminals": []}),
    ];
    let scripted = answers.clone();
    let server = serve(space.root().join("nolist.sock"), move |index, mut conn: Conn| {
        let answer = scripted[index].clone();
        async move {
            conn.greet(current()).await;
            let request = conn.read().await.unwrap();
            conn.reply(&request, answer).await;
        }
    });
    let engine = server.engine();
    for answer in &answers[..3] {
        let refused = engine.list(&ListQuery::default()).await.unwrap_err();
        assert!(matches!(refused, EngineError::Protocol(_)), "{answer}: {refused}");
    }
    // The engine that has none says so, and that is an empty list.
    assert!(engine.list(&ListQuery::default()).await.unwrap().is_empty());
}

/// The same for the picture a subscription starts with: without its list
/// it is not a picture of an engine without terminals.
#[tokio::test]
async fn a_subscription_whose_snapshot_lacks_its_terminals_gives_no_empty_picture() {
    let space = scratch();
    let server = serve(space.root().join("nopicture.sock"), |index, mut conn: Conn| async move {
        conn.greet(current()).await;
        let request = conn.read().await.unwrap();
        if index == 0 {
            conn.reply(&request, json!({"seq": 4, "channel": null})).await;
        } else {
            conn.reply(
                &request,
                json!({"seq": 5, "channel": null, "terminals": [record("t1", Value::Null)]}),
            )
            .await;
        }
        conn.hold().await;
    });
    let mut changes = server.engine().subscribe(fast_retry());
    // Not a snapshot that says "nothing runs": the stream says it lost the engine ...
    let first = next_change(&mut changes).await;
    assert!(matches!(&first, Change::Disconnected { error: EngineError::Protocol(_) }), "{first:?}");
    // ... and asks again.
    let Change::Snapshot { seq, terminals, .. } = next_change(&mut changes).await else {
        panic!("no snapshot")
    };
    assert_eq!((seq, terminals.len()), (5, 1));
}

#[tokio::test]
async fn typed_calls_refuse_terminals_of_other_computers_without_asking_the_engine() {
    let space = scratch();
    let server = serve(space.root().join("far.sock"), |_, mut conn: Conn| async move {
        conn.greet(current()).await;
        let request = conn.read().await.unwrap();
        conn.reply(&request, json!({"address": "studio/t7", "state": "live"})).await;
    });
    let engine = server.engine();

    let far = "studio/t7";
    let errors = [
        engine.get(far).await.unwrap_err(),
        engine.read(far, 0).await.unwrap_err(),
        engine.send(far, "hi", &SendOptions::default()).await.unwrap_err(),
        engine.keys(far, &["enter".to_string()]).await.unwrap_err(),
        engine.interrupt(far, None).await.unwrap_err(),
        engine.kill(far).await.unwrap_err(),
        engine.remove(far).await.unwrap_err(),
        engine.label(far, &common::labels(&[("a", "b")])).await.unwrap_err(),
        engine.keep(far, true).await.unwrap_err(),
        engine.wait(far, &WaitOptions::default()).await.unwrap_err(),
        engine.attach(AttachRequest::new(far, 80, 24)).await.unwrap_err(),
    ];
    for error in errors {
        assert_eq!(error, EngineError::NotLocal { terminal: far.to_string() });
    }
    assert_eq!(server.accepted(), 0, "the engine was never asked");

    // The raw call is the one way there.
    let raw = engine.call("terminal.get", json!({"terminal": far}), None).await.unwrap();
    assert_eq!(raw["address"], json!(far));
}

fn event(seq: u64, kind: &str, terminal: &str) -> Value {
    json!({"jsonrpc": "2.0", "method": "event",
        "params": {"seq": seq, "type": kind, "terminal": terminal, "data": {}}})
}

#[tokio::test]
async fn a_subscription_resyncs_and_reconnects() {
    let space = scratch();
    let server = serve(space.root().join("ev.sock"), |index, mut conn: Conn| async move {
        conn.greet(current()).await;
        let request = conn.read().await.unwrap();
        assert_eq!(request["method"], "events.subscribe");
        assert_eq!(request["params"], json!({"labels": {"tenawa.origin": "opened"}}));
        if index > 0 {
            // After the drop: a restarted engine, whose sequence starts over.
            conn.reply(
                &request,
                json!({"seq": 0, "channel": null, "terminals": [record("t9", Value::Null)]}),
            )
            .await;
            conn.send(&event(1, "title", "t9")).await;
            conn.hold().await;
            return;
        }
        conn.reply(&request, json!({"seq": 10, "channel": null, "terminals": [record("t1", Value::Null)]}))
            .await;
        conn.send(&event(11, "status", "t1")).await;
        conn.send(&json!({"jsonrpc": "2.0", "method": "missed", "params":
            {"seq": 57, "terminals": [record("t1", Value::Null), record("t2", Value::Null)]}}))
            .await;
        conn.send(&event(58, "turn", "t2")).await;
        // ...and the connection drops.
    });
    let options = SubscribeOptions { params: json!({"labels": {"tenawa.origin": "opened"}}), ..fast_retry() };
    let mut changes = server.engine().subscribe(options);

    let Change::Snapshot { seq, terminals, cause } = next_change(&mut changes).await else {
        panic!("no snapshot")
    };
    assert_eq!((seq, cause), (10, SnapshotCause::Initial));
    assert_eq!(terminals.iter().map(|terminal| terminal.address.as_str()).collect::<Vec<_>>(), ["t1"]);
    let Change::Event(first) = next_change(&mut changes).await else { panic!("no event") };
    assert_eq!((first.seq, first.kind.as_str(), first.terminal.as_deref()), (11, "status", Some("t1")));

    // The engine says we fell behind: a fresh snapshot, flagged.
    let missed = next_change(&mut changes).await;
    assert!(missed.may_have_missed());
    let Change::Snapshot { seq, terminals, cause } = missed else { panic!("no snapshot") };
    assert_eq!((seq, cause, terminals.len()), (57, SnapshotCause::Missed, 2));
    let Change::Event(next) = next_change(&mut changes).await else { panic!("no event") };
    assert_eq!((next.seq, next.terminal.as_deref()), (58, Some("t2")));

    // The drop is announced; then the stream is back by itself with a fresh snapshot.
    let dropped = next_change(&mut changes).await;
    assert!(matches!(&dropped, Change::Disconnected { error } if error.is_down()), "{dropped:?}");
    assert!(dropped.may_have_missed());
    let again = next_change(&mut changes).await;
    assert!(again.may_have_missed());
    let Change::Snapshot { seq, terminals, cause } = again else { panic!("no snapshot") };
    assert_eq!((seq, cause), (0, SnapshotCause::Reconnected));
    assert_eq!(terminals[0].address, "t9");
    // The new engine's low sequence numbers are not mistaken for old events.
    let Change::Event(after) = next_change(&mut changes).await else { panic!("no event") };
    assert_eq!((after.seq, after.kind.as_str()), (1, "title"));
    assert_eq!(server.accepted(), 2);
}

#[tokio::test]
async fn a_subscription_that_cannot_connect_says_so_once_and_keeps_trying() {
    let space = scratch();
    let socket = space.root().join("late.sock");
    let mut changes = SocketEngine::new(&socket).subscribe(fast_retry());

    let down = next_change(&mut changes).await;
    assert!(matches!(&down, Change::Disconnected { error } if error.is_down()), "{down:?}");
    // Many retries later there is still only that one announcement.
    assert!(tokio::time::timeout(Duration::from_millis(200), changes.next()).await.is_err());

    // The engine appears (someone else started it): the stream attaches by itself.
    let _server = serve(socket, |_, mut conn: Conn| async move {
        conn.greet(current()).await;
        let request = conn.read().await.unwrap();
        conn.reply(&request, json!({"seq": 3, "channel": null, "terminals": []})).await;
        conn.hold().await;
    });
    let up = next_change(&mut changes).await;
    assert!(matches!(up, Change::Snapshot { seq: 3, cause: SnapshotCause::Initial, .. }), "{up:?}");
}

#[tokio::test]
async fn a_silent_subscription_is_treated_as_dropped() {
    let space = scratch();
    let server = serve(space.root().join("quiet.sock"), |_, mut conn: Conn| async move {
        conn.greet(current()).await;
        let request = conn.read().await.unwrap();
        conn.reply(&request, json!({"seq": 1, "channel": null, "terminals": []})).await;
        // No heartbeat, no event, and the connection stays open.
        conn.hold().await;
    });
    let options = SubscribeOptions { silence_limit: Duration::from_millis(150), ..fast_retry() };
    let mut changes = server.engine().subscribe(options);

    assert!(matches!(
        next_change(&mut changes).await,
        Change::Snapshot { cause: SnapshotCause::Initial, .. }
    ));
    let dropped = next_change(&mut changes).await;
    assert!(matches!(&dropped, Change::Disconnected { error } if error.is_down()), "{dropped:?}");
    let again = next_change(&mut changes).await;
    assert!(matches!(again, Change::Snapshot { cause: SnapshotCause::Reconnected, .. }), "{again:?}");
}

#[tokio::test]
async fn dropping_a_subscription_closes_its_connection() {
    let space = scratch();
    let closed = Arc::new(Notify::new());
    let notify = closed.clone();
    let server = serve(space.root().join("bye.sock"), move |_, mut conn: Conn| {
        let notify = notify.clone();
        async move {
            conn.greet(current()).await;
            let request = conn.read().await.unwrap();
            conn.reply(&request, json!({"seq": 1, "channel": null, "terminals": []})).await;
            assert_eq!(conn.read().await, None, "the client hangs up");
            notify.notify_one();
        }
    });
    let mut changes = server.engine().subscribe(SubscribeOptions::default());
    assert!(matches!(next_change(&mut changes).await, Change::Snapshot { .. }));
    drop(changes);
    within(PATIENCE, "the hang-up", closed.notified()).await;
}

/// A scripted engine in framed mode that opens an attach stream on channel 1.
async fn open_stream(conn: &mut Conn) {
    conn.greet(current()).await;
    let (channel, kind, payload) = conn.read_frame().await.unwrap();
    assert_eq!((channel, kind), (0, 0), "the request travels as DATA on channel 0");
    let request: Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(request["method"], "terminal.attach");
    assert_eq!(request["params"], json!({"terminal": "t1", "cols": 80, "rows": 24}));
    let answer = json!({"jsonrpc": "2.0", "id": request["id"], "result":
        {"channel": 1, "terminal": record("t1", Value::Null)}});
    conn.send_frame(0, 0, answer.to_string().as_bytes()).await;
}

#[tokio::test]
async fn dropping_an_attachment_closes_its_connection() {
    let space = scratch();
    let closed = Arc::new(Notify::new());
    let notify = closed.clone();
    let server = serve(space.root().join("att.sock"), move |_, mut conn: Conn| {
        let notify = notify.clone();
        async move {
            open_stream(&mut conn).await;
            conn.send_frame(1, 0, b"first paint").await;
            // Whatever the viewer still sends, in the end it hangs up.
            while conn.read_frame().await.is_some() {}
            notify.notify_one();
        }
    });
    let mut attachment = server.engine().attach(AttachRequest::new("t1", 80, 24)).await.unwrap();
    assert_eq!(attachment.next().await, tenawa_engine::AttachEvent::Output(b"first paint".to_vec()));
    let input = attachment.input();
    drop(attachment);
    within(PATIENCE, "the hang-up", closed.notified()).await;
    drop(input);
}

#[tokio::test]
async fn an_attach_without_an_answer_times_out() {
    let space = scratch();
    let server = serve(space.root().join("noatt.sock"), |_, mut conn: Conn| async move {
        conn.greet(current()).await;
        while conn.read_frame().await.is_some() {}
    });
    let request =
        AttachRequest { timeout: Some(Duration::from_millis(150)), ..AttachRequest::new("t1", 80, 24) };
    let error = within(PATIENCE, "the attach", server.engine().attach(request)).await.unwrap_err();
    assert_eq!(
        error,
        EngineError::Timeout { method: "terminal.attach".to_string(), limit: Duration::from_millis(150) }
    );
}

#[tokio::test]
async fn the_engine_is_never_stopped_or_restarted_through_a_call() {
    let space = scratch();
    let server = serve(space.root().join("stop.sock"), |_, mut conn: Conn| async move {
        conn.greet(current()).await;
        let request = conn.read().await.unwrap();
        conn.reply(&request, json!({"stopped": true})).await;
    });
    let engine = server.engine();
    for method in ["server.stop", "server.restart"] {
        let error = engine.call(method, json!({}), None).await.unwrap_err();
        assert_eq!(error, EngineError::Excluded { method: method.to_string() });
    }
    assert_eq!(server.accepted(), 0, "the engine was never asked");
    // Its neighbours go through as always.
    assert_eq!(engine.call("server.status", json!({}), None).await.unwrap(), json!({"stopped": true}));
}
