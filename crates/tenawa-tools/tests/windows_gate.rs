#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The gate for Windows: a dispatcher assembled to let only reading through
//! refuses every other call with `unsupported`, in the one path every call
//! takes. The value is a value, not a `cfg`: these tests run everywhere.

mod common;

use common::{Bench, app, cli, stdio, viewer};
use serde_json::json;
use tenawa_core::{CallerKind, ErrorCode};
use tenawa_store::Mark;
use tenawa_tools::{Dispatcher, builtin_tools};

/// A bench whose dispatcher lets only reading through.
fn read_only_bench() -> Bench {
    let mut bench = Bench::new();
    bench.dispatcher = Dispatcher::new_local_read_only(bench.context.clone(), builtin_tools([]).unwrap());
    bench
}

fn limits(bench: &Bench, changes_per_minute: u32, launches_per_hour: u32) {
    bench
        .store
        .update_settings(|settings| {
            settings.limits.changes_per_minute = changes_per_minute;
            settings.limits.launches_per_hour = launches_per_hour;
        })
        .unwrap();
}

#[test]
fn a_dispatcher_is_not_read_only_unless_it_was_assembled_to_be() {
    let bench = Bench::new();
    assert!(!bench.dispatcher.local_read_only());
}

#[tokio::test]
async fn a_changing_tool_is_refused_with_unsupported_and_reaches_nothing() {
    let bench = read_only_bench();
    let id = bench.agent("worker", Some("idle"));
    // One change a minute: were a refused call to hold a place in the
    // runaway guard, the second refusal would be `slow_down`.
    limits(&bench, 1, 1);
    let before = bench.engine.calls().len();

    for caller in [cli(), stdio(), app()] {
        for _ in 0..3 {
            let error = bench.call(&caller, "say", json!({"id": id, "text": "hello"})).await.unwrap_err();
            assert_eq!(error.code, ErrorCode::Unsupported, "{}", caller.name());
            assert!(error.message.contains("Windows"), "{}", error.message);
        }
    }
    // A `view` connection is stopped by the level, before the gate.
    let error = bench.call(&viewer(), "say", json!({"id": id, "text": "hello"})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::ForbiddenLevel);
    // Other changing tools meet the same gate, with their input in order.
    let result = bench.call(&cli(), "mute", json!({"id": id, "on": true})).await;
    assert_eq!(result.unwrap_err().code, ErrorCode::Unsupported);

    // A call aimed at a hidden session is refused the same way, and says
    // nothing of the session: no id in the answer, no session in the history.
    let secret = bench.agent("secret-worker", Some("idle"));
    bench.store.set_mark(Mark::Hidden, &secret).unwrap();
    for caller in [cli(), app()] {
        let error = bench.call(&caller, "say", json!({"id": secret, "text": "x"})).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert!(!error.message.contains(&secret) && !error.message.contains("secret"), "{}", error.message);
    }
    assert!(!bench.history_file().contains("secret-worker"));
    assert!(!bench.history_file().contains(&secret));

    assert_eq!(bench.engine.calls().len(), before, "nothing reached the engine");
    assert!(bench.engine.typed(&id).is_empty(), "no text was typed");
    // The refusals are in the history like any other refusal: who, which
    // tool, the code; and no session, no computer.
    let lines: Vec<_> = bench.history().into_iter().filter(|line| line.tool == "say").collect();
    assert_eq!(lines.len(), 12);
    for line in &lines {
        assert!(!line.ok);
        assert!(line.session.is_none() && line.host.is_none(), "{line:?}");
        assert!(matches!(line.error, Some(ErrorCode::Unsupported | ErrorCode::ForbiddenLevel)));
    }
    let last = bench.last_line();
    assert_eq!(
        (last.tool.as_str(), last.caller_kind, last.error),
        ("say", CallerKind::Connection, Some(ErrorCode::Unsupported))
    );
}

#[tokio::test]
async fn a_reading_tool_still_runs_when_only_reading_is_let_through() {
    let bench = read_only_bench();
    let id = bench.agent("worker", Some("idle"));
    for caller in [cli(), stdio(), app(), viewer()] {
        let result = bench.call(&caller, "overview", json!({})).await.unwrap();
        assert!(result.to_string().contains(&id), "{result}");
    }
    assert!(!bench.engine.calls().is_empty(), "the reading reached the engine");
    // The gate sits after the input check: a malformed call is told so.
    let error = bench.call(&cli(), "say", json!({"colour": "red"})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
}
