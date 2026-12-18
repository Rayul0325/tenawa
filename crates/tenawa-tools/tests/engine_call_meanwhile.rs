#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! `engine_call` for an outside caller while the engine's call is open: a
//! call may be open for minutes (`terminal.wait` waits up to 180 s), and a
//! session that is hidden meanwhile does not exist for the caller when the
//! engine answers. The engine here is the in-memory one, wrapped so that the
//! hiding happens inside the called function, after its answer is made and
//! before it is handed back.

mod common;

use common::{Bench, HOST, START, Scratch, app, at, cli, open_store, viewer};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tenawa_agents::AgentSet;
use tenawa_core::ErrorCode;
use tenawa_engine::fake::FakeEngine;
use tenawa_engine::{AttachRequest, Attachment, ChangeStream, Engine, EngineError, SubscribeOptions};
use tenawa_store::{Mark, Store};
use tenawa_tools::{BoxFuture, Dispatcher, ManualClock, ToolContext, builtin_tools};

/// What marks a call of the test as the one the hook belongs to: the calls
/// the tool makes for itself (a list of the terminals, who the engine is)
/// carry no such argument.
const OPEN_CALL: &str = "while_open";

/// An engine that answers as the in-memory one does, and lets something
/// happen when `function` is called with [`OPEN_CALL`]: after the answer is
/// made, before it is handed back.
struct HappensWhileCalled {
    fake: FakeEngine,
    function: &'static str,
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Engine for HappensWhileCalled {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        Box::pin(async move {
            let marked = params.get(OPEN_CALL).is_some();
            let answer = self.fake.call(method, params, timeout).await;
            if method == self.function
                && marked
                && let Some(meanwhile) = self.meanwhile.lock().unwrap().take()
            {
                meanwhile();
            }
            answer
        })
    }

    fn subscribe(&self, options: SubscribeOptions) -> ChangeStream {
        self.fake.subscribe(options)
    }

    fn attach(&self, request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>> {
        self.fake.attach(request)
    }
}

/// A bench over an engine that hides `secret` while `function` is open.
/// `open` is never hidden.
struct Scene {
    bench: Bench,
    open: String,
    secret: String,
}

fn scene_hiding_during(function: &'static str) -> Scene {
    scene_during(function, |store, secret| {
        store.set_mark(Mark::Hidden, secret).unwrap();
    })
}

/// A bench over an engine that does `meanwhile` (to the store, and the
/// address of `secret`) while `function` is open.
fn scene_during(function: &'static str, meanwhile: fn(&Store, &str)) -> Scene {
    let scratch = Scratch::new();
    let store = open_store(&scratch.dirs());
    let fake = FakeEngine::new();
    let add = |name: &str| fake.add_terminal(json!({"name": name, "cwd": format!("/work/{name}")}));
    let (open, secret) = (add("open"), add("secret"));
    fake.set_screen(&open, "THE OPEN SCREEN");
    fake.set_screen(&secret, "THE SECRET SCREEN");
    let hide: Box<dyn FnOnce() + Send> = {
        let (store, secret) = (store.clone(), secret.clone());
        Box::new(move || meanwhile(&store, &secret))
    };
    let engine = HappensWhileCalled { fake: fake.clone(), function, meanwhile: Mutex::new(Some(hide)) };
    let clock = Arc::new(ManualClock::new(at(START)));
    let shared: Arc<dyn Engine> = Arc::new(engine);
    let context = ToolContext::new(shared, store.clone(), AgentSet::builtin(), HOST, clock.clone());
    let dispatcher = Dispatcher::new(context.clone(), builtin_tools([]).unwrap());
    let bench = Bench { engine: fake, store, clock, context, dispatcher, scratch };
    Scene { bench, open, secret }
}

/// `engine_call` as `caller` with the hook's mark among the arguments.
async fn call_open(scene: &Scene, caller: &tenawa_tools::Caller, function: &str, mut args: Value) -> Value {
    args[OPEN_CALL] = json!(true);
    let input = json!({"function": function, "args": args});
    match scene.bench.call(caller, "engine_call", input).await {
        Ok(answer) => answer,
        Err(error) => json!({"error": error.code.as_str(), "message": error.message}),
    }
}

/// The answer of `terminal.read` does not name the terminal it is about:
/// what the second refusal of the arguments stops is told by nothing else
/// (cleaning the answer finds no record of a hidden session in it). The
/// in-memory engine says so here, so that the test below tells the two
/// apart.
#[tokio::test]
async fn the_answer_of_a_read_names_no_terminal() {
    let scene = scene_hiding_during("terminal.read");
    let args = json!({"terminal": scene.secret});
    let answer = call_open(&scene, &cli(), "terminal.read", args).await;
    let result = answer["result"].as_object().unwrap();
    assert_eq!(result["text"], "THE SECRET SCREEN");
    for field in ["address", "terminal", "parent", "from"] {
        assert!(!result.contains_key(field), "{field}: {answer}");
    }
}

/// A call that is open when its session is hidden is `not_found` in the
/// engine's own words, and none of what the engine answered is given out,
/// whether or not the answer says which terminal it is about (a read does
/// not, a wait does), and whether the engine answered or refused (a text
/// sent under a condition that does not hold is refused by the engine, in
/// words that name the terminal). The engine did what it was asked: it is the
/// answer that does not exist, nothing is undone. A refusal about a session
/// that is not hidden reaches the caller as the engine gave it.
#[tokio::test]
async fn a_session_hidden_while_a_call_about_it_is_open_is_not_found_and_nothing_of_it_is_given() {
    let refused_send = json!({"text": "hello", "if": "working"});
    for (function, extra) in
        [("terminal.read", json!({})), ("terminal.wait", json!({})), ("terminal.send", refused_send.clone())]
    {
        let scene = scene_hiding_during(function);
        let mut args = extra.clone();
        args["terminal"] = json!(scene.secret);
        let answer = call_open(&scene, &app(), function, args).await;
        assert_eq!(answer["error"], ErrorCode::NotFound.as_str(), "{function}: {answer}");
        assert_eq!(answer["message"], format!("no terminal \"{}\"", scene.secret), "{function}");
        assert!(!answer.to_string().contains("SECRET SCREEN"), "{function}: {answer}");
        assert!(!answer.to_string().contains("not working"), "{function}: {answer}");
        // The engine was called, once: what it did is done.
        assert_eq!(scene.bench.engine.calls_of(function).len(), 1, "{function}");

        // What was not hidden is given, while the other one is hidden meanwhile.
        let scene = scene_hiding_during(function);
        let mut args = extra;
        args["terminal"] = json!(scene.open);
        let answer = call_open(&scene, &app(), function, args).await;
        if function == "terminal.send" {
            // The engine's refusal, as it gave it.
            assert_eq!(answer["error"], ErrorCode::EngineError.as_str(), "{answer}");
            assert!(answer["message"].as_str().unwrap().contains("not working"), "{answer}");
        } else {
            assert!(answer.get("error").is_none(), "{function}: {answer}");
            assert_eq!(answer["function"], function);
        }
    }
}

/// The line the owner's history keeps of such a call names the session it
/// was aimed at (the answer it keeps is the one the caller got); an inside
/// reader is shown it, an outside one is not (the session is hidden).
#[tokio::test]
async fn the_history_of_a_call_about_a_session_hidden_meanwhile_names_it_for_the_owner_only() {
    let scene = scene_hiding_during("terminal.read");
    // (What the caller is answered is the business of the test above: this
    // one only asks what the line says and who is shown it.)
    call_open(&scene, &app(), "terminal.read", json!({"terminal": scene.secret})).await;
    let line = scene.bench.last_line();
    assert_eq!(line.session.as_deref(), Some(scene.secret.as_str()));
    for (caller, shown) in [(cli(), 1), (app(), 0), (viewer(), 0)] {
        let history = scene.bench.call(&caller, "history", json!({"tool": "engine_call"})).await.unwrap();
        let named = history["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["session"].as_str() == Some(scene.secret.as_str()))
            .count();
        assert_eq!(named, shown, "for {}", caller.name());
    }
}

/// A call the engine refused leaves a line that names no session, whatever
/// the second veil makes of it: a function that takes a terminal refuses an
/// address under which nothing stands, and a line aimed at such an address
/// would outlive the note of the session. The caller's answer is the same
/// (`not_found`, the test above).
#[tokio::test]
async fn the_history_of_a_call_the_engine_refused_about_a_session_hidden_meanwhile_names_no_session() {
    let scene = scene_hiding_during("terminal.send");
    let args = json!({"terminal": scene.secret, "text": "hello", "if": "working"});
    call_open(&scene, &app(), "terminal.send", args).await;
    assert_eq!(scene.bench.last_line().session, None);
    let history = scene.bench.call(&cli(), "history", json!({"tool": "engine_call"})).await.unwrap();
    let entries = history["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{history}");
    assert!(entries[0]["session"].is_null(), "{history}");
}

/// When the veil cannot be made again after the engine answered, nobody can
/// tell whether the session is hidden now: that is the error of the call,
/// and nothing of the answer is given, nor the engine's refusal. Here the
/// marks of the computer are unreadable by then.
#[tokio::test]
async fn a_second_veil_that_cannot_be_made_is_the_error_of_the_call_and_nothing_of_the_answer_is_given() {
    fn spoil(store: &Store, _secret: &str) {
        std::fs::write(store.data_dir().join("marks.json"), "{ not json").unwrap();
    }
    let scene = scene_during("terminal.read", spoil);
    let args = json!({"terminal": scene.secret});
    let answer = call_open(&scene, &app(), "terminal.read", args).await;
    assert_eq!(answer["error"], ErrorCode::Internal.as_str(), "{answer}");
    assert!(!answer.to_string().contains("SECRET SCREEN"), "{answer}");
    assert_eq!(scene.bench.engine.calls_of("terminal.read").len(), 1, "the engine was asked");
    let scene = scene_during("terminal.send", spoil);
    let args = json!({"terminal": scene.open, "text": "x", "if": "working"});
    let answer = call_open(&scene, &app(), "terminal.send", args).await;
    assert_eq!(answer["error"], ErrorCode::Internal.as_str(), "{answer}");
}

/// A list the engine made before a session was hidden does not show the
/// session when it is handed back.
#[tokio::test]
async fn a_session_hidden_while_a_list_is_open_is_not_in_the_answer() {
    let scene = scene_hiding_during("terminal.list");
    let answer = call_open(&scene, &app(), "terminal.list", json!({"all": true})).await;
    assert!(answer.get("error").is_none(), "{answer}");
    let listed: Vec<&str> = answer["result"]["terminals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| record["address"].as_str().unwrap())
        .collect();
    assert_eq!(listed, [scene.open.as_str()], "{answer}");
    assert!(!answer.to_string().contains(&scene.secret) && !answer.to_string().contains("secret"));
}

/// Nothing is hidden from an inside caller: what is hidden while its call
/// is open is its to have.
#[tokio::test]
async fn an_inside_caller_is_given_what_was_hidden_while_its_call_was_open() {
    let scene = scene_hiding_during("terminal.read");
    let answer = call_open(&scene, &cli(), "terminal.read", json!({"terminal": scene.secret})).await;
    assert_eq!(answer["result"]["text"], "THE SECRET SCREEN", "{answer}");
}
