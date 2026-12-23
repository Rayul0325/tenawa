#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The gate for Windows: a dispatcher assembled with the Windows table
//! refuses every call that is not in it with `unsupported`, in the one path
//! every call takes, and lists only the tools of the table. The value is a
//! value, not a `cfg`: these tests run everywhere.

mod common;

use common::{Bench, app, cli, stdio, viewer};
use serde_json::json;
use tenawa_core::{CallerKind, ErrorCode};
use tenawa_store::Mark;
use tenawa_tools::{Dispatcher, builtin_tools};

/// A bench whose dispatcher goes by the Windows table.
fn local_bench() -> Bench {
    let mut bench = Bench::new();
    bench.dispatcher = Dispatcher::new_local(bench.context.clone(), builtin_tools([]).unwrap());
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
fn a_dispatcher_goes_by_no_table_unless_it_was_assembled_to() {
    let bench = Bench::new();
    assert!(!bench.dispatcher.local());
}

#[tokio::test]
async fn a_changing_tool_is_refused_with_unsupported_and_reaches_nothing() {
    let bench = local_bench();
    let id = bench.agent("worker", Some("idle"));
    // One change a minute: were a refused call to hold a place in the
    // runaway guard, the second refusal would be `slow_down`.
    limits(&bench, 1, 1);
    let before = bench.engine.calls().len();

    // A tool that is not in the table: `engine_call` calls any function of the engine by name.
    let called = json!({"function": "terminal.send", "args": {"terminal": id, "text": "x"}});
    for caller in [cli(), stdio(), app()] {
        for _ in 0..3 {
            let error = bench.call(&caller, "engine_call", called.clone()).await.unwrap_err();
            assert_eq!(error.code, ErrorCode::Unsupported, "{}: {}", caller.name(), error.message);
            assert!(error.message.contains("Windows"), "{}", error.message);
        }
    }
    // A `view` connection is stopped by the level, before the gate.
    let error = bench.call(&viewer(), "engine_call", called.clone()).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::ForbiddenLevel);
    // Other tools outside the table meet the same gate, with their input in order.
    let result = bench.call(&cli(), "accounts", json!({})).await;
    assert_eq!(result.unwrap_err().code, ErrorCode::Unsupported);

    // A call aimed at a hidden session is refused the same way, and says
    // nothing of the session: no id in the answer, no session in the history.
    let secret = bench.agent("secret-worker", Some("idle"));
    bench.store.set_mark(Mark::Hidden, &secret).unwrap();
    for caller in [cli(), app()] {
        let input = json!({"function": "terminal.send", "args": {"terminal": secret, "text": "x"}});
        let error = bench.call(&caller, "engine_call", input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert!(!error.message.contains(&secret) && !error.message.contains("secret"), "{}", error.message);
    }
    assert!(!bench.history_file().contains("secret-worker"));
    assert!(!bench.history_file().contains(&secret));

    assert_eq!(bench.engine.calls().len(), before, "nothing reached the engine");
    assert!(bench.engine.typed(&id).is_empty(), "no text was typed");
    // The refusals are in the history like any other refusal: who, which
    // tool, the code; and no session, no computer.
    let lines: Vec<_> = bench.history().into_iter().filter(|line| line.tool == "engine_call").collect();
    assert_eq!(lines.len(), 12);
    for line in &lines {
        assert!(!line.ok);
        assert!(line.session.is_none() && line.host.is_none(), "{line:?}");
        assert!(matches!(line.error, Some(ErrorCode::Unsupported | ErrorCode::ForbiddenLevel)));
    }
    let last = bench.last_line();
    assert_eq!(
        (last.tool.as_str(), last.caller_kind, last.error),
        ("engine_call", CallerKind::Connection, Some(ErrorCode::Unsupported))
    );
}

#[tokio::test]
async fn the_changing_tools_of_the_table_reach_the_engine_and_a_hidden_session_answers_as_one_that_is_not_there()
 {
    let bench = local_bench();
    let id = bench.agent("worker", Some("idle"));
    let secret = bench.agent("secret-worker", Some("idle"));
    bench.store.set_mark(Mark::Hidden, &secret).unwrap();
    // An address under which the engine has nothing.
    let not_there = format!("{secret}9");

    // The gate lets these through: what comes back is the tool's own answer.
    let said = bench.call(&app(), "say", json!({"id": id, "text": "hello"})).await.unwrap();
    let sent = bench.engine.calls_of("terminal.send");
    assert_eq!(sent.len(), 1, "{said}");
    assert_eq!(sent[0]["terminal"], id.as_str());

    // To an outside caller a hidden session is one that is not there, on the path that types into it: the
    // same code and, the id aside, the same words, and nothing is read from it or sent to it.
    let calls_before = bench.engine.calls().len();
    let hidden = bench.call(&app(), "say", json!({"id": secret, "text": "x"})).await.unwrap_err();
    let missing = bench.call(&app(), "say", json!({"id": not_there, "text": "x"})).await.unwrap_err();
    assert_eq!(hidden.code, ErrorCode::NotFound, "{}", hidden.message);
    assert_eq!(hidden.code, missing.code);
    assert_eq!(hidden.message.replace(&secret, "ID"), missing.message.replace(&not_there, "ID"));
    let about_it: Vec<String> = bench.engine.calls()[calls_before..]
        .iter()
        .filter(|call| call.params["terminal"] == secret.as_str())
        .map(|call| call.method.clone())
        .filter(|method| method != "terminal.get")
        .collect();
    assert!(about_it.is_empty(), "the hidden session was touched: {about_it:?}");
}

#[tokio::test]
async fn a_reading_tool_still_runs_under_the_windows_table() {
    let bench = local_bench();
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

/// The list an outside connection gets is cut by the same table as the list of stdio MCP.
#[test]
fn a_dispatcher_of_the_windows_table_lists_only_the_tools_of_that_table() {
    let bench = local_bench();
    let names = |caller| -> Vec<&'static str> {
        bench.dispatcher.tool_list(&caller).iter().map(|info| info.name).collect()
    };
    // A `full` connection, and a caller of this computer.
    let full = [
        "overview",
        "my_turn",
        "look",
        "whats_new",
        "history",
        "find_conversations",
        "engine_functions",
        "say",
        "press",
        "stop_turn",
        "mute",
        "keep_alive",
        "start_session",
        "open_terminal",
        "new_project",
        "new_branch",
        "end_session",
    ];
    assert_eq!(names(app()), full);
    assert_eq!(names(cli()), full);
    // A `view` connection gets the reading ones of them.
    assert_eq!(names(viewer()), full[..7]);
}
