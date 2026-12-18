#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! `engine_call` over the in-memory engine: arguments and results pass
//! through unchanged, excluded and unknown functions are refused, and to an
//! outside caller a hidden session does not exist, in what it sends and in
//! what it gets back.

mod common;
mod create_support;

use common::{HOST, app, cli, stdio};
use create_support::{Bench, Fleet, refusal, refused};
use serde_json::{Value, json};
use tenawa_core::ErrorCode;
use tenawa_store::Mark;
use tenawa_tools::{Caller, engine_api};

/// Three terminals: `open`, the hidden `private`, and `child`, which the
/// hidden one started.
struct Scene {
    bench: Bench,
    open: String,
    private: String,
    child: String,
}

fn scene() -> Scene {
    let bench = Bench::new();
    let open = bench.fake.add_terminal(json!({"name": "open", "cwd": "/work/open"}));
    let private = bench.fake.add_terminal(json!({"name": "private", "cwd": "/work/private"}));
    let child = bench.fake.add_terminal(json!({"name": "child", "cwd": "/work/child", "parent": private}));
    bench.fake.set_screen(&private, "THE PRIVATE SCREEN");
    bench.store.set_mark(Mark::Hidden, &private).unwrap();
    Scene { bench, open, private, child }
}

fn inside() -> [Caller; 2] {
    [cli(), stdio()]
}

fn addresses(list: &Value) -> Vec<&str> {
    list.as_array().unwrap().iter().map(|record| record["address"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn arguments_and_results_pass_through_unchanged() {
    let scene = scene();
    let bench = &scene.bench;
    // By address and by name, for an inside and an outside caller alike.
    for (caller, terminal) in [(cli(), scene.open.as_str()), (app(), scene.open.as_str()), (app(), "open")] {
        let args = json!({"terminal": terminal, "lines": 3, "made_up": [1, {"deep": null}]});
        let result = bench
            .call(&caller, "engine_call", json!({"function": "terminal.get", "args": args}))
            .await
            .unwrap();
        assert_eq!(
            result,
            json!({"function": "terminal.get", "result": bench.fake.record(&scene.open).unwrap()})
        );
        assert_eq!(bench.fake.calls_of("terminal.get").pop().unwrap(), args, "sent as given");
    }
    // Without `args` the engine gets an empty object. (For the outside
    // callers above tenawa asked the engine who it is, by itself.)
    let asked_before = bench.fake.calls_of("server.status").len();
    let result = bench.cli("engine_call", json!({"function": "server.status"})).await.unwrap();
    assert_eq!(result["function"], "server.status");
    assert_eq!(result["result"]["core"]["name"], "fake");
    assert_eq!(bench.fake.calls_of("server.status")[asked_before..], [json!({})]);
}

#[tokio::test]
async fn an_excluded_function_is_refused_before_the_engine_hears_of_it() {
    let bench = Bench::new();
    for (function, why) in engine_api::excluded_functions() {
        for caller in [cli(), app()] {
            let error = refused(
                bench.call(&caller, "engine_call", json!({"function": function, "args": {}})).await,
                ErrorCode::Excluded,
            );
            assert!(error.message.contains(function) && error.message.contains(why.reason()), "{error}");
        }
    }
    assert!(bench.called().is_empty(), "the engine was not asked anything");
    // Also while the engine is down: the answer does not depend on it.
    bench.fake.set_down(true);
    refused(bench.cli("engine_call", json!({"function": "server.stop"})).await, ErrorCode::Excluded);
}

#[tokio::test]
async fn a_function_the_engine_does_not_have_is_unknown_function() {
    let bench = Bench::new();
    let error = refused(
        bench.cli("engine_call", json!({"function": "brand.new", "args": {"x": 1}})).await,
        ErrorCode::UnknownFunction,
    );
    assert!(error.message.contains("brand.new"), "{error}");
    assert_eq!(bench.called(), ["rpc.discover"], "it was looked up, not called");

    // A function the engine does list can be called, whatever tenawa knows about it.
    bench.fake.set_description(json!({"methods": [{"name": "brand.new", "description": "", "params": []}]}));
    bench.fake.answer_next("brand.new", json!({"fresh": true}));
    let result = bench.cli("engine_call", json!({"function": "brand.new"})).await.unwrap();
    assert_eq!(result, json!({"function": "brand.new", "result": {"fresh": true}}));
}

#[tokio::test]
async fn the_engine_is_asked_for_its_terminals_only_for_a_caller_something_can_be_hidden_from() {
    let scene = scene();
    let bench = &scene.bench;
    let input = json!({"function": "terminal.get", "args": {"terminal": scene.open}});
    // An inside caller: the function is looked up and called, no more.
    for caller in inside() {
        bench.call(&caller, "engine_call", input.clone()).await.unwrap();
    }
    let one_call = ["rpc.discover", "terminal.get"];
    assert_eq!(bench.called(), [one_call, one_call].concat());
    // An outside caller: the names of the hidden sessions have to be known,
    // and the engine's own name for this computer, before the call and again
    // after the engine has answered (a session may have been hidden while the
    // call was open).
    bench.call(&app(), "engine_call", input).await.unwrap();
    let veil = ["terminal.list", "server.status"];
    assert_eq!(bench.called()[4..], [&["rpc.discover"][..], &veil, &["terminal.get"], &veil].concat());
}

#[tokio::test]
async fn what_the_engine_refuses_comes_back_in_its_own_words() {
    let scene = scene();
    let bench = &scene.bench;
    bench.fake.fail_next("terminal.send", refusal("blocked", "t1 is blocked (permission)"));
    let input = json!({"function": "terminal.send", "args": {"terminal": scene.open, "text": "hi"}});
    let error = refused(bench.cli("engine_call", input).await, ErrorCode::EngineError);
    assert_eq!(error.message, "t1 is blocked (permission)");

    // The engine's "there is no such terminal" is `not_found`.
    let input = json!({"function": "terminal.get", "args": {"terminal": "t99"}});
    let error = refused(bench.cli("engine_call", input).await, ErrorCode::NotFound);
    assert_eq!(error.message, "no terminal \"t99\"");

    bench.fake.set_down(true);
    let input = json!({"function": "terminal.get", "args": {"terminal": scene.open}});
    refused(bench.cli("engine_call", input).await, ErrorCode::EngineDown);
}

#[tokio::test]
async fn args_must_be_an_object() {
    let bench = Bench::new();
    for args in [json!([1]), json!("x"), json!(3)] {
        let error = refused(
            bench.cli("engine_call", json!({"function": "terminal.list", "args": args})).await,
            ErrorCode::InvalidInput,
        );
        assert!(error.message.contains("`args`"), "{error}");
    }
    refused(bench.cli("engine_call", json!({"args": {}})).await, ErrorCode::InvalidInput);
}

#[tokio::test]
async fn an_outside_caller_cannot_point_at_a_hidden_session() {
    let scene = scene();
    let bench = &scene.bench;
    let private = scene.private.as_str();
    let qualified = format!("{HOST}/{private}");
    // (the function, the arguments, the value that points at the hidden session)
    let cases = [
        ("terminal.read", json!({"terminal": private, "lines": 5}), private),
        ("terminal.get", json!({"terminal": qualified}), qualified.as_str()),
        ("terminal.send", json!({"terminal": "private", "text": "hello"}), "private"),
        ("terminal.kill", json!({"terminal": private}), private),
        ("terminal.label", json!({"terminal": private, "labels": {"a": "b"}}), private),
        ("terminal.run", json!({"argv": ["x"], "parent": private}), private),
        ("terminal.run", json!({"argv": ["x"], "caller": "private", "no_parent": true}), "private"),
        ("terminal.wait", json!({"children": "all", "caller": private}), private),
    ];
    for (function, args, value) in &cases {
        let input = json!({"function": function, "args": args});
        let error = refused(bench.call(&app(), "engine_call", input.clone()).await, ErrorCode::NotFound);
        // The engine's own words for a terminal that is not there.
        assert_eq!(error.message, format!("no terminal \"{value}\""), "{function}");
        assert!(error.extra.is_empty(), "{function}");
        assert!(bench.fake.calls_of(function).is_empty(), "{function} never reached the engine");
        assert_eq!(bench.last_line().session, None, "the history does not name it either");
    }
    assert_eq!(bench.fake.record(private).unwrap()["state"], "live", "it was not touched");

    // Inside callers reach it.
    for caller in inside() {
        let input = json!({"function": "terminal.read", "args": {"terminal": private}});
        let result = bench.call(&caller, "engine_call", input).await.unwrap();
        assert_eq!(result["result"]["text"], "THE PRIVATE SCREEN");
        let input = json!({"function": "terminal.get", "args": {"terminal": "private"}});
        let result = bench.call(&caller, "engine_call", input).await.unwrap();
        assert_eq!(result["result"]["address"], private);
    }
}

/// The engine's own name for this computer, as the in-memory engine gives
/// it (`core.name` of `server.status`). tenawa's name for it is [`HOST`].
const ENGINE_MACHINE: &str = "fake";

/// The engine takes `<its own name for this computer>/<address or name>`
/// for one of its own terminals, and that name is not tenawa's host name
/// wherever the two differ (a host name with capitals, a `host` in the
/// settings).
#[tokio::test]
async fn an_outside_caller_cannot_point_at_a_hidden_session_by_the_engines_name_for_this_computer() {
    let scene = scene();
    let bench = &scene.bench;
    let private = scene.private.as_str();
    assert_ne!(ENGINE_MACHINE, HOST);
    // (what is asked for, what the engine names when it says that nothing is there)
    let spellings =
        [(format!("{ENGINE_MACHINE}/{private}"), private), (format!("{ENGINE_MACHINE}/private"), "private")];
    for (asked, named) in &spellings {
        for (function, args) in [
            ("terminal.read", json!({"terminal": asked, "lines": 5})),
            ("terminal.send", json!({"terminal": asked, "text": "hello"})),
            ("terminal.run", json!({"argv": ["x"], "parent": asked})),
        ] {
            let input = json!({"function": function, "args": args});
            let error = refused(bench.call(&app(), "engine_call", input).await, ErrorCode::NotFound);
            assert_eq!(error.message, format!("no terminal \"{named}\""), "{function} {asked}");
            assert!(bench.fake.calls_of(function).is_empty(), "{function} {asked} never reached the engine");
        }
    }
    // What is not hidden goes to the engine as it was given.
    let open = format!("{ENGINE_MACHINE}/{}", scene.open);
    let input = json!({"function": "terminal.read", "args": {"terminal": open}});
    let _ = bench.call(&app(), "engine_call", input).await;
    assert_eq!(bench.fake.calls_of("terminal.read"), [json!({"terminal": open})]);
}

/// The second net: whatever stands in front of it, the address of a hidden
/// session does not reach the engine from outside. It does not depend on
/// knowing which spellings the engine takes for this computer.
#[tokio::test]
async fn the_address_of_a_hidden_session_behind_any_prefix_does_not_reach_the_engine() {
    let scene = scene();
    let bench = &scene.bench;
    for prefix in ["somewhere", "FAKE", "", ".", "a/b"] {
        let asked = format!("{prefix}/{}", scene.private);
        let input = json!({"function": "terminal.read", "args": {"terminal": asked, "lines": 5}});
        let error = refused(bench.call(&app(), "engine_call", input).await, ErrorCode::NotFound);
        assert_eq!(error.message, format!("no terminal \"{asked}\""));
        assert!(bench.fake.calls_of("terminal.read").is_empty(), "{asked} never reached the engine");
    }
    // The address of a session that is not hidden goes to the engine as given.
    let asked = format!("somewhere/{}", scene.open);
    let input = json!({"function": "terminal.read", "args": {"terminal": asked}});
    let _ = bench.call(&app(), "engine_call", input).await;
    assert_eq!(bench.fake.calls_of("terminal.read"), [json!({"terminal": asked})]);
    // Inside callers are refused nothing.
    let asked = format!("somewhere/{}", scene.private);
    let input = json!({"function": "terminal.read", "args": {"terminal": asked}});
    let _ = bench.cli("engine_call", input).await;
    assert_eq!(bench.fake.calls_of("terminal.read").len(), 2);
}

#[tokio::test]
async fn a_hidden_session_that_has_finished_cannot_be_reached_by_its_name_either() {
    let scene = scene();
    scene.bench.fake.finish(&scene.private, 0);
    let input = json!({"function": "terminal.get", "args": {"terminal": "private"}});
    let error = refused(scene.bench.call(&app(), "engine_call", input).await, ErrorCode::NotFound);
    assert_eq!(error.message, "no terminal \"private\"");
    assert!(scene.bench.fake.calls_of("terminal.get").is_empty());
}

#[tokio::test]
async fn hidden_sessions_are_left_out_of_what_an_outside_caller_gets_back() {
    let scene = scene();
    let bench = &scene.bench;
    let input = json!({"function": "terminal.list", "args": {"all": true}});

    for caller in inside() {
        let result = bench.call(&caller, "engine_call", input.clone()).await.unwrap();
        let terminals = &result["result"]["terminals"];
        assert_eq!(addresses(terminals), [scene.open.as_str(), scene.private.as_str(), scene.child.as_str()]);
        assert_eq!(terminals[2]["parent"], scene.private.as_str());
    }

    let result = bench.call(&app(), "engine_call", input).await.unwrap();
    let terminals = &result["result"]["terminals"];
    assert_eq!(addresses(terminals), [scene.open.as_str(), scene.child.as_str()]);
    assert!(!result.to_string().contains(&format!("\"{}\"", scene.private)), "{result}");
    assert!(!result.to_string().contains("private"), "{result}");
    // Everything else is as the engine gave it.
    assert_eq!(terminals[0], bench.fake.record(&scene.open).unwrap());
    let mut child = bench.fake.record(&scene.child).unwrap();
    child["parent"] = Value::Null;
    assert_eq!(terminals[1], child, "a session started by a hidden one has no parent to show");
    assert_eq!(result["result"]["hidden_finished"], 0);
    assert_eq!(result["result"]["machines"], json!([]));
}

#[tokio::test]
async fn hidden_sessions_are_left_out_of_any_list_in_a_result() {
    let scene = scene();
    let bench = &scene.bench;
    let waited = |terminal: &str| json!({"terminal": terminal, "ended": true, "reason": "status", "turn": 1});
    let answer = json!({"terminal": scene.open, "ended": true, "reason": "children", "turn": 0,
        "children": [waited(&scene.private), waited(&scene.child)],
        "nested": {"deeper": [[{"address": scene.private}], {"address": scene.open}]}});
    let input = json!({"function": "terminal.wait", "args": {"children": "all", "caller": scene.open}});

    bench.fake.answer_next("terminal.wait", answer.clone());
    let result = bench.call(&app(), "engine_call", input.clone()).await.unwrap();
    assert_eq!(result["result"]["children"], json!([waited(&scene.child)]));
    assert_eq!(result["result"]["nested"]["deeper"], json!([[], {"address": scene.open}]));

    bench.fake.answer_next("terminal.wait", answer.clone());
    let result = bench.cli("engine_call", input).await.unwrap();
    assert_eq!(result["result"], answer, "an inside caller gets all of it");
}

#[tokio::test]
async fn a_result_that_is_a_hidden_session_itself_is_not_found() {
    let scene = scene();
    let bench = &scene.bench;
    // However the engine came to answer with it (a spelling tenawa does not know).
    bench.fake.answer_next("terminal.get", bench.fake.record(&scene.private).unwrap());
    let input = json!({"function": "terminal.get", "args": {"terminal": "some-alias"}});
    let error = refused(bench.call(&app(), "engine_call", input.clone()).await, ErrorCode::NotFound);
    assert_eq!(error.message, "no terminal \"some-alias\"");
    assert_eq!(bench.last_line().session, None);

    bench.fake.answer_next("terminal.get", bench.fake.record(&scene.private).unwrap());
    let result = bench.cli("engine_call", input).await.unwrap();
    assert_eq!(result["result"]["address"], scene.private.as_str());
}

#[tokio::test]
async fn text_that_merely_reads_like_a_hidden_session_is_not_refused() {
    let scene = scene();
    let bench = &scene.bench;
    // Only the arguments that name a terminal are looked at.
    let args = json!({"terminal": scene.open, "text": scene.private});
    let input = json!({"function": "terminal.send", "args": args});
    bench.call(&app(), "engine_call", input).await.unwrap();
    assert_eq!(bench.fake.calls_of("terminal.send"), [args]);

    let args = json!({"all": true, "labels": {"note": "private"}});
    let input = json!({"function": "terminal.list", "args": args});
    bench.call(&app(), "engine_call", input).await.unwrap();
    // Between the two lists the tool makes for itself (before the call and
    // after it).
    let lists = bench.fake.calls_of("terminal.list");
    assert_eq!(lists[lists.len() - 2], args);
}

#[tokio::test]
async fn the_history_names_the_session_a_call_was_aimed_at() {
    let scene = scene();
    let bench = &scene.bench;
    let input = json!({"function": "terminal.keys", "args": {"terminal": scene.open, "keys": ["enter"]}});
    bench.call(&app(), "engine_call", input).await.unwrap();
    let line = bench.last_line();
    assert_eq!(line.tool, "engine_call");
    assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some(HOST), Some(scene.open.as_str())));

    // A name is what the caller typed, not an id: it is not written down.
    let input = json!({"function": "terminal.get", "args": {"terminal": "open"}});
    bench.cli("engine_call", input).await.unwrap();
    assert_eq!(bench.last_line().session, None);

    // A call that names no terminal is aimed at the computer only.
    bench.cli("engine_call", json!({"function": "terminal.list"})).await.unwrap();
    let line = bench.last_line();
    assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some(HOST), None));

    // What a caller typed and the engine did not find is not written down.
    let input = json!({"function": "terminal.get", "args": {"terminal": "t99"}});
    refused(bench.cli("engine_call", input).await, ErrorCode::NotFound);
    assert_eq!(bench.last_line().session, None);
}

#[tokio::test]
async fn a_host_naming_another_computer_hands_the_call_over() {
    let bench = Bench::new();
    let (fleet, dispatcher) = Fleet::over(&bench);
    let args = json!({"all": true});
    let input = json!({"function": "terminal.list", "args": args, "host": "mb"});
    let result = dispatcher.call(&app(), "engine_call", input).await.unwrap();
    assert_eq!(result["from"], "mb");
    let handed = fleet.handed().pop().unwrap();
    assert_eq!(
        (handed.host.as_str(), handed.tool.as_str(), handed.caller.as_str()),
        ("mb", "engine_call", "app")
    );
    assert_eq!(handed.input, json!({"function": "terminal.list", "args": args}));
    // Without `args` none are handed over either.
    dispatcher.call(&app(), "engine_call", json!({"function": "server.status", "host": "mb"})).await.unwrap();
    assert_eq!(fleet.handed().pop().unwrap().input, json!({"function": "server.status"}));
    assert!(bench.called().is_empty(), "this computer's engine was not asked");
    assert_eq!(bench.last_line().host.as_deref(), Some("mb"));

    // This computer by name: the work is done here.
    let input = json!({"function": "terminal.list", "host": HOST});
    let result = dispatcher.call(&cli(), "engine_call", input).await.unwrap();
    assert_eq!(result["function"], "terminal.list");
    assert_eq!(fleet.handed().len(), 2, "not handed over");

    refused(
        dispatcher.call(&cli(), "engine_call", json!({"function": "terminal.list", "host": "nowhere"})).await,
        ErrorCode::HostUnknown,
    );
}
