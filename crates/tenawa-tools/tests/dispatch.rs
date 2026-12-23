#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The single path of a tool call: find the tool, check the input, check the
//! level, runaway guard, run, write the call to the history; redaction for
//! outside callers.

mod common;

use common::{
    Bench, BrokenDeclaration, START, app, at, cli, count, failing_probe, ok_probe, probe, probe_with_limit,
    stdio, viewer,
};
use serde_json::{Value, json};
use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, Waker};
use std::time::Duration;
use tenawa_core::ToolResult;
use tenawa_core::{CallerKind, ErrorCode, Level, ToolError};
use tenawa_engine::{EngineError, EngineExt, Refusal};
use tenawa_store::{AlertKind, NewAlert};
use tenawa_tools::redact::REDACTED;
use tenawa_tools::{
    BoxFuture, Call, Caller, DEFAULT_TIME_LIMIT, Input, InputSpec, Kind, ManualClock, Receipt, SharedTool,
};

fn code(result: &Result<Value, ToolError>) -> ErrorCode {
    result.as_ref().expect_err("the call should fail").code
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

// ---------------------------------------------------------------- the path

#[tokio::test]
async fn a_call_runs_the_tool_and_returns_its_result() {
    let (tool, runs) =
        probe("look", InputSpec::new().required("id", Kind::text(20), "The session."), |_call, input| {
            Box::pin(async move { Ok(json!({"seen": input.text("id")})) })
        });
    let bench = Bench::with_tools([tool]);
    assert_eq!(bench.call(&cli(), "look", json!({"id": "t1"})).await.unwrap(), json!({"seen": "t1"}));
    assert_eq!(count(&runs), 1);
}

#[tokio::test]
async fn a_name_that_is_no_tool_is_invalid_input() {
    let bench = Bench::with_tools([ok_probe("look").0]);
    let result = bench.call(&cli(), "fly_away", json!({})).await;
    assert_eq!(code(&result), ErrorCode::InvalidInput);
    assert!(result.unwrap_err().message.contains("fly_away"));
    // What was typed is quoted back only in part.
    let long = bench.call(&cli(), &"x".repeat(5000), json!({})).await.unwrap_err();
    assert_eq!(long.code, ErrorCode::InvalidInput);
    assert!(long.message.len() < 150, "{}", long.message.len());
}

#[tokio::test]
async fn a_table_tool_nobody_registered_is_internal_and_says_which() {
    let bench = Bench::with_tools([ok_probe("look").0]);
    let error = bench.call(&cli(), "say", json!({})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Internal);
    assert!(
        error.message.contains("`say`") && error.message.contains("no implementation"),
        "{}",
        error.message
    );
}

#[tokio::test]
async fn the_level_is_checked_before_asking_whether_the_tool_is_implemented() {
    let bench = Bench::with_tools([ok_probe("look").0]);
    // `say` and `start_session` are in the tool table (level `full`) and have no implementation here.
    for tool in ["say", "start_session", "engine_call"] {
        let error = bench.call(&viewer(), tool, json!({})).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::ForbiddenLevel, "{tool}");
        assert!(!error.message.contains("implementation"), "{}", error.message);
        let line = bench.last_line();
        assert_eq!((line.tool.as_str(), line.error), (tool, Some(ErrorCode::ForbiddenLevel)));
        // Whoever may use it learns that it is not there.
        for allowed in [app(), cli()] {
            assert_eq!(code(&bench.call(&allowed, tool, json!({})).await), ErrorCode::Internal, "{tool}");
        }
    }
    // A `view` tool without an implementation: the level allows it, so it is `internal`.
    assert_eq!(code(&bench.call(&viewer(), "my_turn", json!({})).await), ErrorCode::Internal);
}

#[tokio::test]
async fn an_unknown_input_key_is_invalid_input_and_the_tool_does_not_run() {
    let (tool, runs) = ok_probe("look");
    let bench = Bench::with_tools([tool]);
    let error = bench.call(&cli(), "look", json!({"colour": "red"})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("`colour`"));
    assert_eq!(count(&runs), 0);
}

#[tokio::test]
async fn a_value_outside_its_range_is_invalid_input_and_the_tool_does_not_run() {
    let (tool, runs) = probe(
        "look",
        InputSpec::new().optional("lines", Kind::integer(1, 400), "How many."),
        |_call, _input| Box::pin(async { Ok(json!({})) }),
    );
    let bench = Bench::with_tools([tool]);
    assert_eq!(code(&bench.call(&cli(), "look", json!({"lines": 401})).await), ErrorCode::InvalidInput);
    assert_eq!(count(&runs), 0);
    assert!(bench.call(&cli(), "look", json!({"lines": 400})).await.is_ok());
    assert!(bench.call(&cli(), "look", Value::Null).await.is_ok(), "no input at all is an empty object");
}

// --------------------------------------------------------------- the level

#[tokio::test]
async fn a_view_connection_calling_a_full_tool_is_forbidden_and_the_tool_does_not_run() {
    let (say, runs) = ok_probe("say");
    let bench = Bench::with_tools([say, ok_probe("look").0]);
    let error = bench.call(&viewer(), "say", json!({})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::ForbiddenLevel);
    assert_eq!(count(&runs), 0);
    assert!(bench.call(&viewer(), "look", json!({})).await.is_ok(), "a view tool is allowed");
    assert!(bench.call(&app(), "say", json!({})).await.is_ok(), "a full connection may");
    assert_eq!(count(&runs), 1);
}

#[tokio::test]
async fn inside_callers_are_not_level_checked() {
    let bench = Bench::with_tools([ok_probe("say").0, ok_probe("start_session").0]);
    for caller in [cli(), stdio(), Caller::joined_cli("mb")] {
        assert!(bench.call(&caller, "say", json!({})).await.is_ok(), "{caller:?}");
        assert!(bench.call(&caller, "start_session", json!({})).await.is_ok(), "{caller:?}");
    }
}

#[tokio::test]
async fn a_caller_that_may_not_use_a_tool_learns_nothing_but_forbidden_level() {
    let (say, runs) =
        probe("say", InputSpec::new().required("id", Kind::text(20), "The session."), |_call, _input| {
            Box::pin(async { Ok(json!({})) })
        });
    let bench = Bench::with_tools([say]);
    limits(&bench, 1, 0);

    // A wrong input does not get a `view` connection past the level check.
    let same_name = Caller::connection("same-name", Level::View);
    for wrong in [json!({}), json!({"nope": 1}), json!({"id": 7}), json!(["t1"]), json!({"id": "t1"})] {
        let error = bench.call(&same_name, "say", wrong.clone()).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::ForbiddenLevel, "{wrong}");
        assert!(!error.message.contains("`id`") && !error.message.contains("nope"), "{}", error.message);
        let line = bench.last_line();
        assert_eq!((line.tool.as_str(), line.caller.as_str()), ("say", "same-name"));
        assert_eq!((line.ok, line.error), (false, Some(ErrorCode::ForbiddenLevel)));
    }
    assert_eq!(count(&runs), 0);

    // Whoever may use the tool is told what is wrong with the input.
    for allowed in [app(), cli(), stdio()] {
        for wrong in [json!({}), json!({"nope": 1}), json!({"id": 7})] {
            let result = bench.call(&allowed, "say", wrong.clone()).await;
            assert_eq!(code(&result), ErrorCode::InvalidInput, "{wrong} by {}", allowed.name());
        }
    }
    assert_eq!(count(&runs), 0);

    // None of the refused calls was counted: the connection, now `full`, has its one call.
    let now_full = Caller::connection("same-name", Level::Full);
    assert!(bench.call(&now_full, "say", json!({"id": "t1"})).await.is_ok());
    assert_eq!(code(&bench.call(&now_full, "say", json!({"id": "t1"})).await), ErrorCode::SlowDown);
}

#[tokio::test]
async fn alert_targets_is_level_checked_by_its_action_before_its_input_is_checked() {
    const ACTIONS: &[&str] = &["list", "add", "remove", "test"];
    let spec = InputSpec::new().required("action", Kind::Word(ACTIONS), "What to do.").optional(
        "value",
        Kind::text(50),
        "Where alerts go.",
    );
    let (targets, runs) = probe("alert_targets", spec, |_call, _input| Box::pin(async { Ok(json!({})) }));
    let bench = Bench::with_tools([targets]);
    limits(&bench, 1, 0);
    let same_name = Caller::connection("same-name", Level::View);

    // No action, an action that is no text, an unknown one: the strictest level applies.
    for input in [
        json!({}),
        json!({"action": null}),
        json!({"action": 5}),
        json!({"action": "explode"}),
        json!({"action": "add", "nope": 1}),
        json!({"action": "remove"}),
        json!({"action": "test"}),
        json!("add"),
    ] {
        let result = bench.call(&same_name, "alert_targets", input.clone()).await;
        assert_eq!(code(&result), ErrorCode::ForbiddenLevel, "{input}");
        assert_eq!(bench.last_line().error, Some(ErrorCode::ForbiddenLevel));
    }
    assert_eq!(count(&runs), 0);

    // `list` passes the level check and is then checked like any input.
    assert!(bench.call(&same_name, "alert_targets", json!({"action": "list"})).await.is_ok());
    let wrong_list = bench.call(&same_name, "alert_targets", json!({"action": "list", "nope": 1})).await;
    assert_eq!(code(&wrong_list), ErrorCode::InvalidInput);
    assert_eq!(count(&runs), 1);

    // Who may use every action gets `invalid_input` for the same wrong inputs.
    for allowed in [app(), cli()] {
        for input in [
            json!({}),
            json!({"action": 5}),
            json!({"action": "explode"}),
            json!({"action": "add", "nope": 1}),
        ] {
            let result = bench.call(&allowed, "alert_targets", input.clone()).await;
            assert_eq!(code(&result), ErrorCode::InvalidInput, "{input} by {}", allowed.name());
        }
    }

    // The refused calls were not counted against the connection.
    let now_full = Caller::connection("same-name", Level::Full);
    assert!(bench.call(&now_full, "alert_targets", json!({"action": "add"})).await.is_ok());
    assert_eq!(
        code(&bench.call(&now_full, "alert_targets", json!({"action": "add"})).await),
        ErrorCode::SlowDown
    );
}

#[tokio::test]
async fn the_level_of_alert_targets_depends_on_the_action() {
    let (targets, runs) = probe(
        "alert_targets",
        InputSpec::new().optional("action", Kind::text(20), "What to do."),
        |_call, _input| Box::pin(async { Ok(json!({})) }),
    );
    let bench = Bench::with_tools([targets]);
    assert!(bench.call(&viewer(), "alert_targets", json!({"action": "list"})).await.is_ok());
    for action in ["add", "remove", "test", "explode"] {
        let result = bench.call(&viewer(), "alert_targets", json!({"action": action})).await;
        assert_eq!(code(&result), ErrorCode::ForbiddenLevel, "{action}");
    }
    let no_action = bench.call(&viewer(), "alert_targets", json!({})).await;
    assert_eq!(code(&no_action), ErrorCode::ForbiddenLevel, "no action: the strictest row");
    assert_eq!(count(&runs), 1);
    assert!(bench.call(&app(), "alert_targets", json!({"action": "add"})).await.is_ok());
}

#[tokio::test]
async fn a_tool_list_holds_only_what_the_level_may_use() {
    let bench = Bench::with_tools([
        ok_probe("say").0,
        ok_probe("start_session").0,
        ok_probe("alert_targets").0,
        probe("look", InputSpec::new().required("id", Kind::text(20), "The session."), |_call, _input| {
            Box::pin(async { Ok(json!({})) })
        })
        .0,
        ok_probe("overview").0,
    ]);
    let names = |caller: &Caller| -> Vec<&str> {
        bench.dispatcher.tool_list(caller).iter().map(|tool| tool.name).collect()
    };
    assert_eq!(names(&viewer()), ["overview", "look", "alert_targets"], "table order, view tools only");
    let everything = ["overview", "look", "alert_targets", "say", "start_session"];
    assert_eq!(names(&app()), everything);
    assert_eq!(names(&cli()), everything);
    assert_eq!(names(&stdio()), everything);

    let list = bench.dispatcher.tool_list(&viewer());
    let look = list.iter().find(|tool| tool.name == "look").unwrap();
    assert_eq!(look.about, "A tool made for a test.");
    assert_eq!(look.level, Level::View);
    assert_eq!(look.input_schema["required"], json!(["id"]));
    assert_eq!(look.input_schema["properties"]["id"]["type"], "string");
}

#[tokio::test]
async fn the_hints_of_a_tool_list_line_are_the_ones_the_table_gives_the_caller_it_is_made_for() {
    let bench = Bench::with_tools([
        ok_probe("say").0,
        ok_probe("alert_targets").0,
        ok_probe("overview").0,
        ok_probe("accounts").0,
        ok_probe("mute").0,
    ]);
    // Each caller with the most it may do. The values themselves are pinned
    // by the test of the table in tenawa-core; here only that every line
    // carries what the table says for the caller of that list.
    let callers =
        [(viewer(), Level::View), (app(), Level::Full), (cli(), Level::Full), (stdio(), Level::Full)];
    for (caller, may) in callers {
        let list = bench.dispatcher.tool_list(&caller);
        assert!(!list.is_empty());
        for line in &list {
            let table = tenawa_core::tools::tool(line.name).unwrap();
            assert_eq!(line.hints, table.hints_for(may), "`{}` listed for {:?}", line.name, caller.name());
        }
    }
}

// ------------------------------------------------------- the runaway guard

#[tokio::test]
async fn changing_calls_over_the_limit_are_told_to_slow_down() {
    let (say, runs) = ok_probe("say");
    let bench = Bench::with_tools([say]);
    limits(&bench, 3, 0);
    for _ in 0..3 {
        bench.call(&app(), "say", json!({})).await.unwrap();
        bench.clock.advance(Duration::from_secs(10));
    }
    let error = bench.call(&app(), "say", json!({})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::SlowDown);
    assert_eq!(error.extra["retry_after_s"], json!(30));
    assert_eq!(count(&runs), 3, "a call that is told to slow down does not run");

    // Another caller has its own count, an inside caller included.
    assert!(bench.call(&cli(), "say", json!({})).await.is_ok());
    // Once the oldest call is a minute old there is room again.
    bench.clock.advance(Duration::from_secs(30));
    assert!(bench.call(&app(), "say", json!({})).await.is_ok());
}

#[tokio::test]
async fn refused_and_failed_calls_are_not_counted() {
    let (say, _) =
        probe("say", InputSpec::new().optional("id", Kind::text(20), "The session."), |_call, input| {
            Box::pin(async move {
                match input.text("id") {
                    Some("gone") => Err(ToolError::new(ErrorCode::NotFound, "No session matches.")),
                    _ => Ok(json!({})),
                }
            })
        });
    let bench = Bench::with_tools([say]);
    limits(&bench, 2, 0);
    bench.call(&app(), "say", json!({})).await.unwrap();
    bench.clock.advance(Duration::from_secs(30));
    for _ in 0..10 {
        // Refused by the tool, by the input check, and by the guard itself.
        assert_eq!(code(&bench.call(&app(), "say", json!({"id": "gone"})).await), ErrorCode::NotFound);
        assert_eq!(code(&bench.call(&app(), "say", json!({"nope": 1})).await), ErrorCode::InvalidInput);
    }
    bench.call(&app(), "say", json!({})).await.unwrap();
    for _ in 0..10 {
        assert_eq!(code(&bench.call(&app(), "say", json!({})).await), ErrorCode::SlowDown);
    }
    // Only the two calls that succeeded count: a minute after the first there is room for one.
    bench.clock.advance(Duration::from_secs(31));
    assert!(bench.call(&app(), "say", json!({})).await.is_ok());
    assert_eq!(code(&bench.call(&app(), "say", json!({})).await), ErrorCode::SlowDown);
}

#[tokio::test]
async fn a_call_refused_for_its_level_is_not_counted() {
    let bench = Bench::with_tools([ok_probe("say").0]);
    limits(&bench, 1, 0);
    let both = Caller::connection("same-name", Level::View);
    for _ in 0..5 {
        assert_eq!(code(&bench.call(&both, "say", json!({})).await), ErrorCode::ForbiddenLevel);
    }
    // The connection got the full level meanwhile: nothing was counted against it.
    assert!(bench.call(&Caller::connection("same-name", Level::Full), "say", json!({})).await.is_ok());
}

#[tokio::test]
async fn zero_switches_the_limits_off() {
    let bench = Bench::with_tools([ok_probe("say").0, ok_probe("start_session").0]);
    limits(&bench, 0, 0);
    for _ in 0..200 {
        bench.call(&app(), "say", json!({})).await.unwrap();
        bench.call(&app(), "start_session", json!({})).await.unwrap();
    }
}

#[tokio::test]
async fn launches_are_limited_per_hour() {
    let (start, runs) = ok_probe("start_session");
    let bench = Bench::with_tools([start, ok_probe("say").0]);
    limits(&bench, 0, 2);
    bench.call(&app(), "start_session", json!({})).await.unwrap();
    bench.clock.advance(Duration::from_secs(600));
    bench.call(&app(), "start_session", json!({})).await.unwrap();
    bench.clock.advance(Duration::from_secs(600));
    let error = bench.call(&app(), "start_session", json!({})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::SlowDown);
    assert_eq!(error.extra["retry_after_s"], json!(2400));
    assert_eq!(count(&runs), 2);
    assert!(bench.call(&app(), "say", json!({})).await.is_ok(), "a change that is no launch still goes");
    bench.clock.advance(Duration::from_secs(2400));
    assert!(bench.call(&app(), "start_session", json!({})).await.is_ok());
}

#[tokio::test]
async fn reads_are_never_limited_and_alert_targets_counts_by_action() {
    let (targets, _) = probe(
        "alert_targets",
        InputSpec::new().optional("action", Kind::text(20), "What to do."),
        |_call, _input| Box::pin(async { Ok(json!({})) }),
    );
    let bench = Bench::with_tools([ok_probe("look").0, targets]);
    limits(&bench, 1, 1);
    for _ in 0..20 {
        bench.call(&app(), "look", json!({})).await.unwrap();
        bench.call(&app(), "alert_targets", json!({"action": "list"})).await.unwrap();
    }
    bench.call(&app(), "alert_targets", json!({"action": "add"})).await.unwrap();
    let again = bench.call(&app(), "alert_targets", json!({"action": "remove"})).await;
    assert_eq!(code(&again), ErrorCode::SlowDown);
    assert!(bench.call(&app(), "alert_targets", json!({"action": "list"})).await.is_ok());
}

// ------------------------------------------------- time limit, panic, drop

#[tokio::test(start_paused = true)]
async fn a_call_over_its_time_limit_answers_timeout_and_is_counted_because_it_may_have_run() {
    let spec = InputSpec::new()
        .optional("fast", Kind::Flag, "Skip the wait.")
        .optional("engine_timeout", Kind::Flag, "The engine did not answer in time.")
        .optional("refused", Kind::Flag, "The session has finished.");
    let (slow, runs) = probe("say", spec, |_call, input| {
        Box::pin(async move {
            if input.flag("refused") == Some(true) {
                return Err(ToolError::new(ErrorCode::NotRunning, "It has finished."));
            }
            if input.flag("engine_timeout") == Some(true) {
                return Err(ToolError::new(
                    ErrorCode::Timeout,
                    "The engine did not answer; the call may still have run.",
                ));
            }
            if input.flag("fast") != Some(true) {
                tokio::time::sleep(DEFAULT_TIME_LIMIT + Duration::from_secs(1)).await;
            }
            Ok(json!({}))
        })
    });
    let bench = Bench::with_tools([slow]);
    limits(&bench, 2, 0);

    let error = bench.call(&cli(), "say", json!({})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Timeout);
    assert!(error.message.contains("may still have run"), "{}", error.message);
    assert_eq!(count(&runs), 1);
    assert_eq!(bench.last_line().error, Some(ErrorCode::Timeout));
    // A time-out the tool itself reports (the engine's) may have run just the same.
    assert_eq!(code(&bench.call(&cli(), "say", json!({"engine_timeout": true})).await), ErrorCode::Timeout);

    // Both took their place: the limit of two is reached.
    let third = bench.call(&cli(), "say", json!({"fast": true})).await.unwrap_err();
    assert_eq!(third.code, ErrorCode::SlowDown);
    assert_eq!(count(&runs), 2);

    // A refused call still takes none.
    bench.clock.advance(Duration::from_secs(60));
    for _ in 0..5 {
        assert_eq!(code(&bench.call(&cli(), "say", json!({"refused": true})).await), ErrorCode::NotRunning);
    }
    assert!(bench.call(&cli(), "say", json!({"fast": true})).await.is_ok());
    assert!(bench.call(&cli(), "say", json!({"fast": true})).await.is_ok());
    assert_eq!(code(&bench.call(&cli(), "say", json!({"fast": true})).await), ErrorCode::SlowDown);
}

#[tokio::test(start_paused = true)]
async fn a_tool_may_set_its_own_time_limit() {
    fn wait<'a>(_call: &'a Call, _input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async {
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok(json!({"waited": true}))
        })
    }
    let (patient, _) = probe_with_limit("say", InputSpec::new(), Some(Duration::from_secs(90)), wait);
    let (hasty, _) = probe_with_limit("press", InputSpec::new(), Some(Duration::from_secs(5)), wait);
    let bench = Bench::with_tools([patient, hasty]);
    assert_eq!(bench.call(&cli(), "say", json!({})).await.unwrap(), json!({"waited": true}));
    assert_eq!(code(&bench.call(&cli(), "press", json!({})).await), ErrorCode::Timeout);
}

#[tokio::test]
async fn a_panic_inside_a_tool_is_internal_and_the_caller_lives_on() {
    fn explode() -> ToolResult {
        panic!("SCREEN-TEXT-IN-A-PANIC")
    }
    fn explode_at_once<'a>(_call: &'a Call, _input: Input) -> BoxFuture<'a, ToolResult> {
        panic!("before the first await")
    }
    let (broken, _) = probe("look", InputSpec::new(), |_call, _input| Box::pin(async { explode() }));
    let (eager, _) = probe("my_turn", InputSpec::new(), explode_at_once);
    let bench = Bench::with_tools([broken, eager, ok_probe("overview").0]);
    for tool in ["look", "my_turn"] {
        let error = bench.call(&cli(), tool, json!({})).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Internal, "{tool}");
        assert!(!error.message.contains("SCREEN-TEXT"), "the panic's words stay inside");
        let line = bench.last_line();
        assert_eq!((line.tool.as_str(), line.ok, line.error), (tool, false, Some(ErrorCode::Internal)));
    }
    assert!(bench.call(&cli(), "overview", json!({})).await.is_ok(), "the dispatcher still works");
}

#[tokio::test(start_paused = true)]
async fn a_receipt_travels_with_the_tools_own_success_and_with_nothing_else() {
    // A tool that takes an alert for its answer (it hands the dispatcher the receipt that owns it),
    // and then ends the way its `mode` says.
    let (taker, _) =
        probe("look", InputSpec::new().required("mode", Kind::text(10), "How it ends."), |call, input| {
            let mode = input.text("mode").unwrap_or_default().to_string();
            Box::pin(async move {
                let alerts = call.store().alerts_after(0, 10).unwrap();
                call.hand_out(Receipt::holding(
                    call.context().this_computer().clone(),
                    call.caller().clone(),
                    alerts,
                ));
                match mode.as_str() {
                    "ok" => Ok(json!({"took": true})),
                    "error" => Err(ToolError::new(ErrorCode::NotFound, "no")),
                    // Runs past its time limit (30 s, on the paused clock) after it took the alert.
                    "slow" => {
                        tokio::time::sleep(Duration::from_secs(3600)).await;
                        Ok(json!({"took": true}))
                    }
                    _ => panic!("after it took the alert"),
                }
            })
        });
    let bench = Bench::with_tools([taker, ok_probe("overview").0]);
    let new = NewAlert {
        at: at(START),
        kind: AlertKind::NeedsYou,
        wait_kind: None,
        id: "t1".to_string(),
        host: "studio".to_string(),
        name: None,
        title: None,
        msg: None,
        turn: None,
        reminder: false,
        after_restart: false,
    };
    let seq = bench.store.append_alert(new).unwrap().seq;

    // Its own success: the receipt comes out with it, and holds the alert.
    let (result, receipt) =
        bench.dispatcher.call_with_receipt(&viewer(), "look", json!({"mode": "ok"})).await;
    assert_eq!(result.unwrap(), json!({"took": true}));
    assert_eq!(receipt.alerts().iter().map(|alert| alert.seq).collect::<Vec<_>>(), [seq]);
    receipt.given();
    // A failure of the tool, a time-out and a panic inside it: the answer is not the tool's own
    // success. The receipt that the tool handed out stays inside the dispatcher.
    for (mode, code) in
        [("error", ErrorCode::NotFound), ("slow", ErrorCode::Timeout), ("panic", ErrorCode::Internal)]
    {
        let (result, receipt) =
            bench.dispatcher.call_with_receipt(&viewer(), "look", json!({"mode": mode})).await;
        assert_eq!(result.unwrap_err().code, code, "{mode}");
        assert!(receipt.alerts().is_empty(), "{mode}: {receipt:?}");
    }
    // A tool that took nothing: an empty receipt.
    let (result, receipt) = bench.dispatcher.call_with_receipt(&viewer(), "overview", json!({})).await;
    assert!(result.is_ok());
    assert!(receipt.alerts().is_empty());
}

#[tokio::test]
async fn the_debug_text_of_a_receipt_has_the_count_and_nothing_of_the_alerts() {
    let bench = Bench::with_tools([ok_probe("overview").0]);
    let new = NewAlert {
        at: at(START),
        kind: AlertKind::NeedsYou,
        wait_kind: None,
        id: "t1".to_string(),
        host: "studio".to_string(),
        name: Some("SECRET-NAME".to_string()),
        title: Some("SECRET-TITLE".to_string()),
        msg: Some("SECRET-MESSAGE".to_string()),
        turn: None,
        reminder: false,
        after_restart: false,
    };
    let alert = bench.store.append_alert(new).unwrap();
    let receipt = Receipt::holding(bench.context.this_computer().clone(), viewer(), vec![alert]);
    assert_eq!(format!("{receipt:?}"), "Receipt { holds: 1 }");
    assert_eq!(format!("{receipt:#?}"), "Receipt {\n    holds: 1,\n}");
}

#[tokio::test]
async fn a_panic_outside_the_tools_run_is_internal_and_recorded_too() {
    let bench =
        Bench::with_tools([Arc::new(BrokenDeclaration("look")) as SharedTool, ok_probe("overview").0]);
    let error = bench.call(&viewer(), "look", json!({})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Internal);
    assert!(error.message.contains("`look`") && !error.message.contains("declaration"), "{}", error.message);
    let line = bench.last_line();
    assert_eq!(
        (line.tool.as_str(), line.caller.as_str(), line.error),
        ("look", "viewer", Some(ErrorCode::Internal))
    );
    assert!(bench.call(&viewer(), "overview", json!({})).await.is_ok());
}

#[test]
fn outside_a_tokio_runtime_a_call_is_internal_instead_of_a_panic() {
    let bench = Bench::with_tools([ok_probe("look").0]);
    let caller = cli();
    let mut call = std::pin::pin!(bench.dispatcher.call(&caller, "look", json!({})));
    let mut context = Context::from_waker(Waker::noop());
    match call.as_mut().poll(&mut context) {
        Poll::Ready(Err(error)) => assert_eq!(error.code, ErrorCode::Internal),
        other => panic!("expected an error at once, got {other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_call_whose_caller_went_away_still_runs_to_the_end_and_is_recorded() {
    let (slow, _) = probe("say", InputSpec::new(), |_call, _input| {
        Box::pin(async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            Ok(json!({}))
        })
    });
    let bench = Bench::with_tools([slow]);
    {
        let caller = app();
        let call = bench.call(&caller, "say", json!({}));
        tokio::select! {
            biased;
            _ = call => panic!("the call cannot be over yet"),
            () = tokio::task::yield_now() => {}
        }
    }
    assert!(bench.history().is_empty(), "still running");
    tokio::time::sleep(Duration::from_secs(2)).await;
    let line = bench.last_line();
    assert_eq!((line.tool.as_str(), line.caller.as_str(), line.ok), ("say", "app", true));
}

// ------------------------------------------------------------- the history

#[tokio::test]
async fn a_history_line_says_when_who_what_at_what_how_it_ended_and_how_long() {
    let (look, _) = probe("look", InputSpec::new(), |call, _input| {
        Box::pin(async move {
            call.aim_at(Some("studio"), Some("t7"));
            Ok(json!({}))
        })
    });
    let (say, _) = failing_probe("say", ToolError::new(ErrorCode::NeedsAnswer, "It waits for an answer."));
    let clock: Arc<OnceLock<Arc<ManualClock>>> = Arc::new(OnceLock::new());
    let tool_clock = clock.clone();
    let (slow, _) = probe("press", InputSpec::new(), move |_call, _input| {
        tool_clock.get().unwrap().advance(Duration::from_millis(250));
        Box::pin(async { Ok(json!({})) })
    });
    let bench = Bench::with_tools([look, say, slow]);
    clock.set(bench.clock.clone()).unwrap();
    bench.clock.advance(Duration::from_secs(5));

    bench.call(&viewer(), "look", json!({})).await.unwrap();
    let line = bench.last_line();
    assert_eq!(line.at, at("2026-03-01T10:00:05Z"));
    assert_eq!((line.caller.as_str(), line.caller_kind), ("viewer", CallerKind::Connection));
    assert_eq!(line.tool, "look");
    assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some("studio"), Some("t7")));
    assert_eq!((line.ok, line.error, line.ms), (true, None, 0));

    bench.call(&Caller::joined_cli("mb"), "say", json!({})).await.unwrap_err();
    let line = bench.last_line();
    assert_eq!((line.caller.as_str(), line.caller_kind), ("mb:cli", CallerKind::Cli));
    assert_eq!((line.host, line.session), (None, None), "a call without a target has none");
    assert_eq!((line.ok, line.error), (false, Some(ErrorCode::NeedsAnswer)));

    bench.call(&stdio(), "press", json!({})).await.unwrap();
    let line = bench.last_line();
    assert_eq!((line.caller.as_str(), line.caller_kind), ("stdio", CallerKind::Stdio));
    assert_eq!(line.at, at("2026-03-01T10:00:05Z"), "when the call began");
    assert_ne!(line.at, at(START));
    assert_eq!(line.ms, 250, "how long it took, on the injected clock");
}

#[tokio::test(start_paused = true)]
async fn every_call_is_recorded_however_it_ends_and_whoever_calls() {
    let (say, _) = probe("say", InputSpec::new().optional("fail", Kind::Flag, "Fail."), |_call, input| {
        Box::pin(async move {
            if input.flag("fail") == Some(true) {
                return Err(ToolError::new(ErrorCode::NotRunning, "It has finished."));
            }
            Ok(json!({}))
        })
    });
    let (stuck, _) = probe("press", InputSpec::new(), |_call, _input| {
        Box::pin(async {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            Ok(json!({}))
        })
    });
    let bench = Bench::with_tools([say, stuck, ok_probe("look").0]);
    limits(&bench, 1, 0);

    let calls: [(Caller, &str, Value, Option<ErrorCode>); 9] = [
        (cli(), "look", json!({}), None),
        (stdio(), "look", json!({}), None),
        (viewer(), "look", json!({}), None),
        (viewer(), "look", json!({"x": 1}), Some(ErrorCode::InvalidInput)),
        (viewer(), "say", json!({}), Some(ErrorCode::ForbiddenLevel)),
        (app(), "say", json!({"fail": true}), Some(ErrorCode::NotRunning)),
        (app(), "say", json!({}), None),
        (app(), "say", json!({}), Some(ErrorCode::SlowDown)),
        (cli(), "press", json!({}), Some(ErrorCode::Timeout)),
    ];
    for (caller, tool, input, expected) in &calls {
        let result = bench.call(caller, tool, input.clone()).await;
        assert_eq!(result.as_ref().err().map(|error| error.code), *expected, "{tool} by {}", caller.name());
    }
    bench.call(&cli(), "end_session", json!({})).await.unwrap_err();
    bench.call(&cli(), "sk-abc123-not-a-tool", json!({})).await.unwrap_err();

    let history = bench.history();
    assert_eq!(history.len(), calls.len() + 2);
    for (line, (caller, tool, _, expected)) in history.iter().zip(&calls) {
        assert_eq!((line.caller.as_str(), line.caller_kind), (caller.name(), caller.kind()));
        assert_eq!(line.tool, *tool);
        assert_eq!((line.ok, line.error), (expected.is_none(), *expected), "{tool} by {}", caller.name());
    }
    let unregistered = &history[calls.len()];
    assert_eq!((unregistered.tool.as_str(), unregistered.error), ("end_session", Some(ErrorCode::Internal)));
    let no_tool = &history[calls.len() + 1];
    assert_eq!((no_tool.tool.as_str(), no_tool.error), ("(unknown)", Some(ErrorCode::InvalidInput)));
    assert!(!bench.history_file().contains("sk-abc123"), "what was typed as a tool name is not kept");
}

#[tokio::test]
async fn the_history_holds_no_sent_text_no_screen_text_and_no_secrets() {
    let spec = InputSpec::new().required("id", Kind::text(50), "The session.").required(
        "text",
        Kind::text(200),
        "The text.",
    );
    let (say, _) = probe("say", spec.clone(), |_call, _input| {
        Box::pin(async { Ok(json!({"screen": "SCREEN-CONTENT password=hunter2"})) })
    });
    let (press, _) = probe("press", spec, |_call, input| {
        Box::pin(async move {
            Err(ToolError::new(
                ErrorCode::ScreenChanged,
                format!("MESSAGE-TEXT {}", input.text("text").unwrap_or_default()),
            )
            .with("screen", "SCREEN-IN-ERROR"))
        })
    });
    let bench = Bench::with_tools([say, press]);
    let input = json!({"id": "NAME-TYPED-BY-CALLER", "text": "TOP-SECRET-TEXT ghp_abcdef12345"});
    for caller in [cli(), app()] {
        bench.call(&caller, "say", input.clone()).await.unwrap();
        bench.call(&caller, "press", input.clone()).await.unwrap_err();
        bench.call(&caller, "say", json!({"id": "x", "text": "y", "TYPED-KEY": 1})).await.unwrap_err();
    }

    let file = bench.history_file();
    assert_eq!(file.lines().count(), 6);
    for forbidden in [
        "TOP-SECRET-TEXT",
        "ghp_abcdef12345",
        "SCREEN-CONTENT",
        "hunter2",
        "MESSAGE-TEXT",
        "SCREEN-IN-ERROR",
        "NAME-TYPED-BY-CALLER",
        "TYPED-KEY",
    ] {
        assert!(!file.contains(forbidden), "the history holds `{forbidden}`");
    }
    for line in file.lines() {
        let line: Value = serde_json::from_str(line).unwrap();
        let mut keys: Vec<&str> = line.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["at", "caller", "caller_kind", "error", "host", "ms", "ok", "session", "tool"]);
    }
}

#[tokio::test]
async fn a_call_that_cannot_be_recorded_still_answers_and_is_counted_as_unrecorded() {
    let bench = Bench::with_tools([ok_probe("look").0]);
    // Something that is not a file sits where the history file belongs.
    std::fs::create_dir_all(bench.store.data_dir().join("history.jsonl")).unwrap();
    assert_eq!(bench.dispatcher.unrecorded_calls(), 0);
    assert_eq!(bench.call(&cli(), "look", json!({})).await.unwrap(), json!({"ok": true}));
    assert_eq!(bench.dispatcher.unrecorded_calls(), 1);
}

// ----------------------------------------------------------- the redaction

fn leaky(name: &'static str) -> tenawa_tools::SharedTool {
    probe(name, InputSpec::new().optional("fail", Kind::Flag, "Fail."), |_call, input| {
        Box::pin(async move {
            if input.flag("fail") == Some(true) {
                return Err(ToolError::new(ErrorCode::EngineError, "refused: API_TOKEN=abc123")
                    .with("candidates", json!([{"title": "postgres://u:hunter2@db/x"}])));
            }
            Ok(json!({"screen": "export GITHUB_TOKEN=ghp_abcdef123456\nBearer zzz.yyy", "n": 3,
                "rows": [{"msg": "corp_ab12 is internal"}]}))
        })
    })
    .0
}

#[tokio::test]
async fn an_outside_caller_gets_every_result_redacted() {
    let bench = Bench::with_tools([leaky("look")]);
    for caller in [viewer(), app()] {
        let result = bench.call(&caller, "look", json!({})).await.unwrap();
        assert_eq!(
            result,
            json!({"screen": format!("export GITHUB_TOKEN={REDACTED}\nBearer {REDACTED}"), "n": 3,
                "rows": [{"msg": "corp_ab12 is internal"}]})
        );
    }
}

#[tokio::test]
async fn an_outside_caller_gets_error_objects_redacted_too() {
    let bench = Bench::with_tools([leaky("look")]);
    let error = bench.call(&viewer(), "look", json!({"fail": true})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::EngineError);
    assert_eq!(error.message, format!("refused: API_TOKEN={REDACTED}"));
    assert_eq!(error.extra["candidates"], json!([{"title": format!("postgres://u:{REDACTED}@db/x")}]));
}

#[tokio::test]
async fn an_outside_caller_gets_strings_under_secret_looking_keys_redacted() {
    let (raw, _) = probe("look", InputSpec::new().optional("fail", Kind::Flag, "Fail."), |_call, input| {
        Box::pin(async move {
            if input.flag("fail") == Some(true) {
                return Err(ToolError::new(ErrorCode::ScreenChanged, "The screen changed.")
                    .with("screen_token", "fedcba9876543210")
                    .with("api_key", "plain-looking"));
            }
            Ok(json!({
                "result": {"env": {"GITHUB_TOKEN": "plain-looking", "HOME": "/home/me"},
                           "labels": {"password": "hunter2", "tenawa.origin": "opened"},
                           "token_count": 12, "has_key": true},
                "screen_token": "0123456789abcdef"
            }))
        })
    });
    let bench = Bench::with_tools([raw]);
    for caller in [viewer(), app()] {
        assert_eq!(
            bench.call(&caller, "look", json!({})).await.unwrap(),
            json!({
                "result": {"env": {"GITHUB_TOKEN": REDACTED, "HOME": "/home/me"},
                           "labels": {"password": REDACTED, "tenawa.origin": "opened"},
                           "token_count": 12, "has_key": true},
                "screen_token": "0123456789abcdef"
            }),
            "tenawa's own `screen_token` stays; numbers and flags stay"
        );
        let error = bench.call(&caller, "look", json!({"fail": true})).await.unwrap_err();
        assert_eq!(error.extra["api_key"], json!(REDACTED));
        assert_eq!(error.extra["screen_token"], json!("fedcba9876543210"));
    }
    let inside = bench.call(&cli(), "look", json!({})).await.unwrap();
    assert_eq!(inside["result"]["env"]["GITHUB_TOKEN"], "plain-looking");
    assert_eq!(inside["result"]["labels"]["password"], "hunter2");
}

#[tokio::test]
async fn an_outside_caller_is_not_told_where_tenawas_files_are() {
    let (broken, _) = probe("my_turn", InputSpec::new(), |_call, _input| {
        Box::pin(async {
            Err(ToolError::new(
                ErrorCode::Internal,
                "could not read /Users/someone/.local/share/tenawa/x.json",
            )
            .with("path", "/Users/someone/.local/share/tenawa/x.json"))
        })
    });
    let bench = Bench::with_extra([]);
    let bench = Bench {
        dispatcher: tenawa_tools::Dispatcher::new(
            bench.context.clone(),
            tenawa_tools::ToolSet::new(
                tenawa_tools::read::tools()
                    .into_iter()
                    .filter(|tool| tool.name() != "my_turn")
                    .chain([broken]),
            )
            .unwrap(),
        ),
        ..bench
    };
    bench.agent("api", Some("idle"));
    // As it stands inside a JSON text: the backslashes of Windows are doubled there.
    let quoted = json!(bench.store.data_dir().display().to_string()).to_string();
    let data_dir = quoted.trim_matches('"').to_string();
    std::fs::write(bench.store.data_dir().join("marks.json"), "{ not json").unwrap();
    std::fs::remove_file(bench.store.data_dir().join("history.jsonl")).ok();
    std::fs::create_dir_all(bench.store.data_dir().join("alerts.jsonl")).unwrap();

    // The marks cannot be read; the alert ledger cannot be read; a tool reports a failure of its own.
    for (tool, input) in [
        ("overview", json!({})),
        ("look", json!({"id": "api"})),
        ("whats_new", json!({})),
        ("my_turn", json!({})),
    ] {
        let outside = bench.call(&viewer(), tool, input.clone()).await.unwrap_err();
        assert_eq!(outside.code, ErrorCode::Internal, "{tool}");
        let said = outside.to_json().to_string();
        assert!(
            !said.contains(&data_dir) && !said.contains(".json") && !said.contains("/Users/"),
            "{tool}: {said}"
        );
        assert!(outside.extra.is_empty(), "{tool}: {said}");

        let inside = bench.call(&cli(), tool, input).await.unwrap_err();
        assert_eq!(inside.code, ErrorCode::Internal, "{tool}");
        let said = inside.to_json().to_string();
        assert!(
            said.contains(&data_dir) || said.contains("/Users/someone"),
            "{tool}: an inside caller keeps the detail: {said}"
        );
    }
    // Other errors keep their words for outside callers.
    let missing = bench.call(&viewer(), "engine_functions", json!({"host": "nowhere"})).await.unwrap_err();
    assert!(missing.message.contains("nowhere"));
}

#[tokio::test]
async fn an_inside_caller_gets_results_and_errors_as_they_are() {
    let bench = Bench::with_tools([leaky("look")]);
    for caller in [cli(), stdio(), Caller::joined_cli("mb")] {
        let result = bench.call(&caller, "look", json!({})).await.unwrap();
        assert_eq!(result["screen"], "export GITHUB_TOKEN=ghp_abcdef123456\nBearer zzz.yyy");
        let error = bench.call(&caller, "look", json!({"fail": true})).await.unwrap_err();
        assert_eq!(error.message, "refused: API_TOKEN=abc123");
        assert_eq!(error.extra["candidates"], json!([{"title": "postgres://u:hunter2@db/x"}]));
    }
}

#[tokio::test]
async fn the_extra_patterns_of_the_settings_are_applied_and_follow_the_file() {
    let bench = Bench::with_tools([leaky("look")]);
    let msg = |result: Value| result["rows"][0]["msg"].as_str().unwrap().to_string();
    assert_eq!(msg(bench.call(&viewer(), "look", json!({})).await.unwrap()), "corp_ab12 is internal");

    bench
        .store
        .update_settings(|settings| settings.redaction.extra_patterns = vec!["corp_[a-z0-9]+".to_string()])
        .unwrap();
    let result = bench.call(&viewer(), "look", json!({})).await.unwrap();
    assert_eq!(msg(result.clone()), format!("{REDACTED} is internal"));
    assert_eq!(
        result["screen"],
        format!("export GITHUB_TOKEN={REDACTED}\nBearer {REDACTED}"),
        "built-ins stay"
    );
    assert_eq!(msg(bench.call(&cli(), "look", json!({})).await.unwrap()), "corp_ab12 is internal");

    bench.store.update_settings(|settings| settings.redaction.extra_patterns.clear()).unwrap();
    assert_eq!(msg(bench.call(&viewer(), "look", json!({})).await.unwrap()), "corp_ab12 is internal");
}

#[tokio::test]
async fn with_a_broken_extra_pattern_nothing_goes_out_and_nothing_runs_for_outside_callers() {
    let (look, runs) = ok_probe("look");
    let bench = Bench::with_tools([look]);
    bench
        .store
        .update_settings(|settings| settings.redaction.extra_patterns = vec!["broken(".to_string()])
        .unwrap();
    let error = bench.call(&viewer(), "look", json!({})).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Internal);
    assert!(error.message.contains("redaction pattern 1"), "{}", error.message);
    assert_eq!(count(&runs), 0);
    assert_eq!(bench.last_line().error, Some(ErrorCode::Internal));
    // An inside caller needs no redaction and is not held up.
    assert!(bench.call(&cli(), "look", json!({})).await.is_ok());
}

#[tokio::test]
async fn a_settings_file_with_a_mistake_is_internal_and_not_quoted_to_outside_callers() {
    let (look, runs) = ok_probe("look");
    let bench = Bench::with_tools([look]);
    std::fs::write(bench.store.settings_path(), "limits_url = \"https://u:hunter2@x\"\nnot a key\n").unwrap();
    let outside = bench.call(&viewer(), "look", json!({})).await.unwrap_err();
    assert_eq!(outside.code, ErrorCode::Internal);
    assert!(
        !outside.message.contains("hunter2") && !outside.message.contains("not a key"),
        "{}",
        outside.message
    );
    let inside = bench.call(&cli(), "look", json!({})).await.unwrap_err();
    assert_eq!(inside.code, ErrorCode::Internal);
    assert!(inside.message.contains("settings"), "{}", inside.message);
    assert_eq!(count(&runs), 0);
    assert_eq!(bench.history().len(), 2, "recorded all the same");
}

// ------------------------------------------------------- what the engine says

#[tokio::test]
async fn what_the_engine_says_keeps_its_words_and_gets_one_of_the_fixed_codes() {
    let (look, _) =
        probe("look", InputSpec::new().required("id", Kind::text(20), "The session."), |call, input| {
            Box::pin(async move {
                let terminal = call.engine().get(input.required_text("id")?).await?;
                Ok(json!({"address": terminal.address}))
            })
        });
    let bench = Bench::with_tools([look]);
    let address = bench.shell("box");

    assert_eq!(
        bench.call(&cli(), "look", json!({"id": address})).await.unwrap(),
        json!({"address": address})
    );

    // The engine's "not found" becomes not_found, in the engine's words.
    let missing = bench.call(&cli(), "look", json!({"id": "t404"})).await.unwrap_err();
    assert_eq!((missing.code, missing.message.as_str()), (ErrorCode::NotFound, "no terminal \"t404\""));

    // Any other refusal is engine_error with the engine's reason as the message.
    let refusal = Refusal {
        code: -32000,
        kind: Some("status_mismatch".to_string()),
        message: "t1 is working, not idle".to_string(),
        hint: None,
        raw: json!({}),
    };
    bench.engine.fail_next("terminal.get", EngineError::Refused(refusal));
    let refused = bench.call(&cli(), "look", json!({"id": address})).await.unwrap_err();
    assert_eq!((refused.code, refused.message.as_str()), (ErrorCode::EngineError, "t1 is working, not idle"));

    bench.engine.fail_next(
        "terminal.get",
        EngineError::Timeout { method: "terminal.get".into(), limit: Duration::from_secs(5) },
    );
    assert_eq!(code(&bench.call(&cli(), "look", json!({"id": address})).await), ErrorCode::Timeout);

    bench.engine.set_version("0.1.2");
    assert_eq!(code(&bench.call(&cli(), "look", json!({"id": address})).await), ErrorCode::EngineTooOld);
    bench.engine.set_version(tenawa_core::engine::TESTED_VERSION);

    bench.engine.set_down(true);
    assert_eq!(code(&bench.call(&cli(), "look", json!({"id": address})).await), ErrorCode::EngineDown);
    assert_eq!(bench.last_line().error, Some(ErrorCode::EngineDown));
    assert_eq!(bench.last_line().host, None);
}
