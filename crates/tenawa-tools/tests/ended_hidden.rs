#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! A session that ended while it was hidden: what an outside caller could
//! not see of it while it was hidden, it cannot see after its end. Its
//! mark is gone (there is no session left to show again), and its computer
//! remembers that it ended hidden, and when.
//!
//! The tests follow one session through its life: before it is hidden,
//! while it is hidden, after it ended hidden, when a later session uses its
//! address again, and when the entry about it is dropped.

mod common;

use common::{Bench, HOST, acting_probe, app, at, cli, stdio, viewer};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tenawa_agents::AgentSet;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_engine::fake::FakeEngine;
use tenawa_engine::{
    AttachRequest, Attachment, ChangeStream, Engine, EngineError, EngineExt, ListQuery, SubscribeOptions,
};
use tenawa_session::Audience;
use tenawa_store::chrono::{DateTime, Utc};
use tenawa_store::{AlertKind, EndedHidden, Mark, NewAlert};
use tenawa_tools::{BoxFuture, Caller, ThisComputer, held_by_engine};

/// The engine's own name for this computer, as the in-memory engine gives it.
const ENGINE_MACHINE: &str = "fake";

/// `open`, which is never hidden, and `secret`, which is followed through
/// its life.
struct Life {
    bench: Bench,
    open: String,
    secret: String,
}

fn agent_record(name: &str) -> Value {
    json!({
        "name": name, "cwd": format!("/work/{name}"), "title": format!("{name} title"),
        "foreground": {"name": "claude", "argv": ["claude"], "cwd": format!("/work/{name}"), "pid": 7}
    })
}

fn life_over(bench: Bench) -> Life {
    let open = bench.agent("open", Some("working"));
    let secret = bench.agent("secret", Some("working"));
    bench.engine.set_screen(&secret, "THE SECRET SCREEN");
    Life { bench, open, secret }
}

fn life() -> Life {
    life_over(Bench::new())
}

impl Life {
    fn now(&self) -> DateTime<Utc> {
        self.bench.context.now()
    }

    /// What `tenawa hide` writes.
    fn hide(&self) {
        self.bench.store.set_mark(Mark::Hidden, &self.secret).unwrap();
    }

    /// The session ends, and the round that tidies up after ended sessions
    /// forgets its mark at this moment. The engine keeps a finished record.
    fn end_hidden(&self) {
        self.bench.engine.finish(&self.secret, 0);
        assert!(self.bench.store.forget_ended_mark(Mark::Hidden, &self.secret, self.now()).unwrap());
        assert!(self.bench.store.marked(Mark::Hidden).unwrap().is_empty(), "the mark went with the session");
        assert_eq!(self.bench.engine.record(&self.secret).unwrap()["state"], "finished");
    }

    /// The engine's state was wiped, and another session runs under the
    /// address `secret` had. It is not hidden.
    async fn later_session(&self, fields: Value) {
        if self.bench.engine.record(&self.secret).is_some() {
            self.bench.engine.finish(&self.secret, 0);
            self.bench.engine.remove(&self.secret).await.unwrap();
        }
        let mut record = agent_record("later");
        record["address"] = json!(self.secret);
        for (key, value) in fields.as_object().unwrap() {
            record[key] = value.clone();
        }
        assert_eq!(self.bench.engine.add_terminal(record), self.secret);
    }

    /// An alert about `session`, born now. Its seq.
    fn alert(&self, session: &str) -> u64 {
        let new = NewAlert {
            at: self.now(),
            kind: AlertKind::NeedsYou,
            wait_kind: None,
            id: session.to_string(),
            host: HOST.to_string(),
            name: Some(format!("name-of-{session}")),
            title: None,
            msg: None,
            turn: Some(1),
            reminder: false,
            after_restart: false,
        };
        self.bench.store.append_alert(new).unwrap().seq
    }

    /// The sessions the lines of the history are aimed at that `caller` is
    /// shown, newest line first.
    async fn aimed_at(&self, caller: &Caller, input: Value) -> Vec<String> {
        let history = self.bench.call(caller, "history", input).await.unwrap();
        let entries = history["entries"].as_array().unwrap();
        entries.iter().filter_map(|entry| entry["session"].as_str()).map(str::to_string).collect()
    }

    /// The seqs `whats_new` shows `caller`.
    async fn news(&self, caller: &Caller, input: Value) -> Vec<u64> {
        let answer = self.bench.call(caller, "whats_new", input).await.unwrap();
        answer["alerts"].as_array().unwrap().iter().map(|alert| alert["seq"].as_u64().unwrap()).collect()
    }

    /// The owner (the command line) reads the record of `session` from the
    /// engine: a call that is not a read call of the tool table, so that an
    /// outside caller may be shown its line, if it may see the session.
    async fn touch(&self, session: &str) {
        self.engine_call(&cli(), "terminal.get", json!({"terminal": session})).await.unwrap();
    }

    async fn engine_call(&self, caller: &Caller, function: &str, args: Value) -> ToolResult {
        self.bench.call(caller, "engine_call", json!({"function": function, "args": args})).await
    }

    /// The round that deletes what is too old, as the service runs it once
    /// an hour: the history and the ledger (kept 30 days), then, with the
    /// same moment, the entries about sessions that ended hidden, after
    /// asking the engine what it still holds. How many entries it dropped.
    async fn retention_round(&self) -> usize {
        let (store, now) = (&self.bench.store, self.now());
        store.prune_history(now, 30).unwrap();
        store.prune_alerts(now, 30).unwrap();
        let listed = self.bench.engine.list(&ListQuery { all: true, labels: BTreeMap::new() }).await.unwrap();
        let held = held_by_engine(HOST, &store.ended_hidden().unwrap(), &listed);
        store.prune_ended_hidden(now, &held).unwrap()
    }

    /// The one entry about a session that ended hidden.
    fn entry(&self) -> EndedHidden {
        let mut ended = self.bench.store.ended_hidden().unwrap();
        assert_eq!(ended.len(), 1, "{ended:?}");
        ended.remove(0)
    }

    /// The `parent` an `overview` shows `caller` of the session `id`.
    async fn parent_shown(&self, caller: &Caller, id: &str) -> Value {
        let overview = self.bench.call(caller, "overview", json!({})).await.unwrap();
        let rows = overview["sessions"].as_array().unwrap();
        rows.iter().find(|row| row["id"] == json!(id)).expect("the session's row")["parent"].clone()
    }

    /// The `parent` in the record of the session `id` that the engine's
    /// own list gives `caller` through `engine_call`.
    async fn listed_parent(&self, caller: &Caller, id: &str) -> Value {
        let listed = self.engine_call(caller, "terminal.list", json!({"all": true})).await.unwrap();
        let records = listed["result"]["terminals"].as_array().unwrap();
        records.iter().find(|record| record["address"] == json!(id)).expect("its record")["parent"].clone()
    }

    /// No outside caller is told that `child` was started by `secret`, in a
    /// row or in a raw record of the engine; the owner is.
    async fn nobody_is_the_child_of_secret(&self, child: &str, when: &str) {
        for caller in outside() {
            assert_eq!(self.parent_shown(&caller, child).await, Value::Null, "{when}, {}", caller.name());
        }
        assert_eq!(self.listed_parent(&app(), child).await, Value::Null, "{when}");
        let got = self.engine_call(&app(), "terminal.get", json!({"terminal": child})).await.unwrap();
        assert_eq!(got["result"]["parent"], Value::Null, "{when}");
        for caller in inside() {
            assert_eq!(
                self.parent_shown(&caller, child).await,
                json!(self.secret),
                "{when}, {}",
                caller.name()
            );
            assert_eq!(self.listed_parent(&caller, child).await, json!(self.secret), "{when}");
        }
    }
}

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const HOUR: Duration = Duration::from_secs(60 * 60);

fn outside() -> [Caller; 2] {
    [viewer(), app()]
}

fn inside() -> [Caller; 2] {
    [cli(), stdio()]
}

fn refused(result: ToolResult, code: ErrorCode) -> ToolError {
    let error = result.unwrap_err();
    assert_eq!(error.code, code, "{error}");
    error
}

fn addresses(list: &Value) -> Vec<&str> {
    list.as_array().unwrap().iter().map(|record| record["address"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn history_shows_an_outside_caller_no_line_aimed_at_a_session_that_ended_hidden() {
    let life = life();
    let bench = &life.bench;
    let (open, secret) = (life.open.clone(), life.secret.clone());
    life.touch(&secret).await;
    life.touch(&open).await;

    // Before it is hidden: a session like any other.
    for caller in outside() {
        assert_eq!(life.aimed_at(&caller, json!({})).await, [open.clone(), secret.clone()]);
    }

    // While it is hidden.
    life.hide();
    for caller in outside() {
        assert_eq!(life.aimed_at(&caller, json!({})).await, std::slice::from_ref(&open));
    }

    // It ends hidden a minute later. One more line is aimed at it in the
    // very moment its mark is forgotten.
    bench.clock.advance(Duration::from_secs(60));
    life.touch(&secret).await;
    life.end_hidden();
    for caller in outside() {
        assert_eq!(
            life.aimed_at(&caller, json!({})).await,
            std::slice::from_ref(&open),
            "for {}",
            caller.name()
        );
        // Filters do not bring the lines back.
        assert!(
            life.aimed_at(&caller, json!({"tool": "engine_call", "caller": "cli"})).await
                == std::slice::from_ref(&open)
        );
        let since = json!({"since": "2026-03-01T10:00:30Z", "tool": "engine_call"});
        assert!(life.aimed_at(&caller, since).await.is_empty());
    }
    // An inside caller reads everything, as before.
    for caller in inside() {
        assert_eq!(
            life.aimed_at(&caller, json!({})).await,
            [secret.clone(), open.clone(), secret.clone()],
            "for {}",
            caller.name()
        );
    }

    // Five seconds later the owner aims two more calls at it: one is
    // answered "not running any more", one reads the record the engine
    // still holds. Those lines are about the session that ended hidden
    // too, although they were recorded after its end.
    bench.clock.advance(Duration::from_secs(5));
    let said = bench.call(&cli(), "say", json!({"id": secret, "text": "still there?"})).await;
    assert_eq!(said.unwrap_err().code, ErrorCode::NotRunning);
    life.engine_call(&cli(), "terminal.get", json!({"terminal": secret})).await.unwrap();
    assert_eq!(bench.last_line().session.as_deref(), Some(secret.as_str()));
    for caller in outside() {
        assert_eq!(life.aimed_at(&caller, json!({})).await, std::slice::from_ref(&open));
        assert!(life.aimed_at(&caller, json!({"tool": "say"})).await.is_empty());
    }
    assert_eq!(life.aimed_at(&cli(), json!({})).await.len(), 5, "an inside caller reads all five");

    // Five seconds later the address is in use again: another session,
    // not hidden. What is recorded about it is shown; everything that was
    // recorded about the address before stays out.
    bench.clock.advance(Duration::from_secs(5));
    life.later_session(json!({})).await;
    // Whoever lists the sessions sees that the address is in use again; the
    // call after it is about the session that is there now.
    bench.call(&cli(), "overview", json!({})).await.unwrap();
    life.touch(secret.as_str()).await;
    for caller in outside() {
        assert_eq!(life.aimed_at(&caller, json!({})).await, [secret.clone(), open.clone()]);
        assert_eq!(
            life.aimed_at(&caller, json!({"tool": "engine_call"})).await,
            [secret.clone(), open.clone()]
        );
    }
}

#[tokio::test]
async fn an_address_is_another_sessions_from_the_moment_that_session_was_made() {
    let life = life();
    let bench = &life.bench;
    let (store, secret) = (&bench.store, life.secret.as_str());
    life.hide();
    life.end_hidden();
    let taken_at = || store.ended_hidden().unwrap()[0].taken_at;
    // Whoever lists the sessions looks whether the address is in use again.
    bench.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(taken_at(), None, "the record of the ended session is no other session");

    // Another session is made under the address five seconds after the
    // end. tenawa lists the sessions again a minute after the end.
    let ended_ms = u64::try_from(life.now().timestamp_millis()).unwrap();
    life.later_session(json!({"created_ms": ended_ms + 5_000})).await;
    bench.clock.advance(Duration::from_secs(60));
    assert_eq!(taken_at(), None, "nobody has looked yet");
    bench.call(&viewer(), "overview", json!({})).await.unwrap();
    assert_eq!(taken_at(), Some(at("2026-03-01T10:00:05Z")), "the moment the engine says it was made");
    // What was recorded in between is told apart by that moment.
    for (second, tool) in [(4, "mute"), (5, "press")] {
        let line = tenawa_store::HistoryEntry {
            at: at(&format!("2026-03-01T10:00:0{second}Z")),
            caller: "cli".to_string(),
            caller_kind: tenawa_core::CallerKind::Cli,
            tool: tool.to_string(),
            host: Some(HOST.to_string()),
            session: Some(secret.to_string()),
            ok: true,
            error: None,
            ms: 1,
            kind: None,
        };
        store.append_history(&line).unwrap();
    }
    let history = bench.call(&viewer(), "history", json!({"caller": "cli"})).await.unwrap();
    let aimed = history["entries"].as_array().unwrap().iter().filter(|line| line["session"] == secret);
    assert_eq!(aimed.map(|line| line["tool"].as_str().unwrap()).collect::<Vec<_>>(), ["press"]);
    // Looking again changes nothing about that moment.
    bench.clock.advance(Duration::from_secs(60));
    bench.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(taken_at(), Some(at("2026-03-01T10:00:05Z")));

    // An engine that does not say that the other session was made after
    // the end: the address is that session's from the look that found it.
    let other = life_over(Bench::new());
    other.hide();
    other.end_hidden();
    other.later_session(json!({"created_ms": 7})).await;
    other.bench.clock.advance(Duration::from_secs(90));
    other.bench.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(other.bench.store.ended_hidden().unwrap()[0].taken_at, Some(at("2026-03-01T10:01:30Z")));
}

#[tokio::test]
async fn whats_new_shows_an_outside_caller_no_alert_born_about_a_session_that_ended_hidden() {
    let life = life();
    let bench = &life.bench;
    let about_open = life.alert(&life.open);
    // Born before the session was hidden: nothing kept it out of the ledger.
    let about_secret = life.alert(&life.secret);
    assert_eq!((about_open, about_secret), (1, 2));

    for caller in outside() {
        assert_eq!(life.news(&caller, json!({"cursor": 0})).await, [1, 2], "before it is hidden");
    }
    life.hide();
    for caller in outside() {
        assert_eq!(life.news(&caller, json!({"cursor": 0})).await, [1], "while it is hidden");
    }

    bench.clock.advance(Duration::from_secs(60));
    // (An alert born in the very moment the mark is forgotten.)
    assert_eq!(life.alert(&life.secret), 3);
    life.end_hidden();
    for caller in outside() {
        // With an old cursor, and without one.
        let from_the_start = bench.call(&caller, "whats_new", json!({"cursor": 0})).await.unwrap();
        assert_eq!(from_the_start["cursor"], 3, "the cursor moves past what is left out");
        assert_eq!(life.news(&caller, json!({"cursor": 0})).await, [1], "for {}", caller.name());
        assert_eq!(life.news(&caller, json!({})).await, [1], "for {}", caller.name());
        let its_name = format!("name-of-{}", life.secret);
        assert!(!from_the_start.to_string().contains(&its_name), "{from_the_start}");
    }
    for caller in inside() {
        assert_eq!(life.news(&caller, json!({"cursor": 0})).await, [1, 2, 3]);
    }

    // Another session under the same address, later: its alerts are shown.
    // (The watcher lists the sessions whenever the engine says that one was
    // made; here an inside caller does.)
    bench.clock.advance(Duration::from_secs(1));
    life.later_session(json!({})).await;
    bench.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(life.alert(&life.secret), 4);
    for caller in outside() {
        assert_eq!(life.news(&caller, json!({"cursor": 0})).await, [1, 4]);
        assert_eq!(life.news(&caller, json!({})).await, [1, 4]);
    }
}

#[tokio::test]
async fn engine_call_gives_an_outside_caller_nothing_of_the_record_of_a_session_that_ended_hidden() {
    let life = life();
    let bench = &life.bench;
    let secret = life.secret.as_str();
    let child = bench.engine.add_terminal(json!({"name": "child", "cwd": "/work/child", "parent": secret}));

    // Before it is hidden its record is there to read.
    let record = life.engine_call(&app(), "terminal.get", json!({"terminal": secret})).await.unwrap();
    assert_eq!(record["result"]["name"], "secret");
    // While it is hidden it is not there.
    life.hide();
    refused(life.engine_call(&app(), "terminal.get", json!({"terminal": secret})).await, ErrorCode::NotFound);
    assert_eq!(bench.engine.calls_of("terminal.get").len(), 1, "the engine was not asked again");

    // It ended hidden. The engine still holds its name, folder and screen.
    life.end_hidden();
    let asked_before = |function: &str| bench.engine.calls_of(function).len();
    let (got, read) = (asked_before("terminal.get"), asked_before("terminal.read"));
    // (what is asked for, what the engine names when it says that nothing is there)
    let spellings = [
        (secret.to_string(), secret.to_string()),
        (format!("{HOST}/{secret}"), format!("{HOST}/{secret}")),
        ("secret".to_string(), "secret".to_string()),
        (format!("{ENGINE_MACHINE}/{secret}"), secret.to_string()),
        (format!("{ENGINE_MACHINE}/secret"), "secret".to_string()),
        (format!("anything/{secret}"), format!("anything/{secret}")),
    ];
    for (asked, named) in &spellings {
        for function in ["terminal.get", "terminal.read"] {
            let error = refused(
                life.engine_call(&app(), function, json!({"terminal": asked})).await,
                ErrorCode::NotFound,
            );
            // The engine's own words for a terminal that is not there.
            assert_eq!(error.message, format!("no terminal \"{named}\""), "{function} {asked}");
            assert_eq!(bench.last_line().session, None, "the history does not name it either");
        }
    }
    assert_eq!((asked_before("terminal.get"), asked_before("terminal.read")), (got, read), "never asked");
    // The other arguments that name a terminal.
    for args in [json!({"argv": ["x"], "parent": secret}), json!({"children": "all", "caller": secret})] {
        refused(life.engine_call(&app(), "terminal.run", args).await, ErrorCode::NotFound);
    }

    // Lists: its record is left out, and nobody is said to be its child.
    let listed = life.engine_call(&app(), "terminal.list", json!({"all": true})).await.unwrap();
    let terminals = &listed["result"]["terminals"];
    assert_eq!(addresses(terminals), [life.open.as_str(), child.as_str()]);
    assert_eq!(terminals[1]["parent"], Value::Null);
    let text = listed.to_string();
    assert!(!text.contains("secret") && !text.contains(&format!("\"{secret}\"")), "{text}");
    // An answer that is its record, however the engine came to give it.
    bench.engine.answer_next("terminal.get", bench.engine.record(secret).unwrap());
    let error = refused(
        life.engine_call(&app(), "terminal.get", json!({"terminal": "some-alias"})).await,
        ErrorCode::NotFound,
    );
    assert_eq!(error.message, "no terminal \"some-alias\"");

    // Inside callers read it as before.
    for caller in inside() {
        let record = life.engine_call(&caller, "terminal.get", json!({"terminal": secret})).await.unwrap();
        assert_eq!(
            (&record["result"]["name"], &record["result"]["state"]),
            (&json!("secret"), &json!("finished"))
        );
        let screen = life.engine_call(&caller, "terminal.read", json!({"terminal": secret})).await.unwrap();
        assert_eq!(screen["result"]["text"], "THE SECRET SCREEN");
        let listed = life.engine_call(&caller, "terminal.list", json!({"all": true})).await.unwrap();
        assert_eq!(addresses(&listed["result"]["terminals"]).len(), 3);
    }
}

#[tokio::test]
async fn a_later_session_under_the_address_of_one_that_ended_hidden_is_reached_like_any_other() {
    let life = life();
    let bench = &life.bench;
    let secret = life.secret.as_str();
    life.hide();
    life.end_hidden();
    let ended_ms = u64::try_from(life.now().timestamp_millis()).unwrap();

    // The engine's state was wiped; another session runs under the address.
    life.later_session(json!({})).await;
    let record = life.engine_call(&app(), "terminal.get", json!({"terminal": secret})).await.unwrap();
    assert_eq!(record["result"]["name"], "later", "a session that runs and is not hidden is not covered");
    let listed = life.engine_call(&app(), "terminal.list", json!({})).await.unwrap();
    assert_eq!(addresses(&listed["result"]["terminals"]), [life.open.as_str(), secret]);
    for caller in outside() {
        let seen = bench.call(&caller, "look", json!({"id": secret})).await.unwrap();
        assert_eq!(seen["name"], "later");
    }
    // Hidden itself, it is as hidden as any session.
    life.hide();
    refused(life.engine_call(&app(), "terminal.get", json!({"terminal": secret})).await, ErrorCode::NotFound);
    bench.store.clear_mark(Mark::Hidden, secret).unwrap();

    // A later session that has finished too, and was never hidden: the
    // engine says that it was made after the other one ended.
    life.later_session(json!({"created_ms": ended_ms + 1})).await;
    bench.engine.finish(secret, 0);
    let record = life.engine_call(&app(), "terminal.get", json!({"terminal": secret})).await.unwrap();
    assert_eq!(
        (&record["result"]["name"], &record["result"]["state"]),
        (&json!("later"), &json!("finished"))
    );

    // A finished record made at the moment of the end at the latest, or
    // one that does not say when it was made, is the hidden session's.
    for made in [json!(ended_ms), Value::Null] {
        life.later_session(json!({"created_ms": made})).await;
        bench.engine.finish(secret, 0);
        refused(
            life.engine_call(&app(), "terminal.get", json!({"terminal": secret})).await,
            ErrorCode::NotFound,
        );
    }
}

#[tokio::test]
async fn a_session_that_ended_hidden_is_not_found_rather_than_not_running() {
    let tools = tenawa_tools::read::tools().into_iter().chain([acting_probe("say")]);
    let life = life_over(Bench::with_tools(tools));
    let bench = &life.bench;
    let secret = life.secret.as_str();
    // A session it started, which goes on.
    let mut child = agent_record("child");
    child["parent"] = json!(secret);
    let child = bench.engine.add_terminal(child);
    bench.engine.set_status(&child, Some(json!({"state": "working"})));
    life.hide();
    life.end_hidden();
    bench.engine.finish(&life.open, 0);

    // A tool that acts on a session says `not_running` of a finished one,
    // unless the session does not exist for the caller.
    for id in [secret.to_string(), format!("{HOST}/{secret}"), "secret".to_string()] {
        let said = bench.call(&app(), "say", json!({"id": id})).await;
        assert_eq!(refused(said, ErrorCode::NotFound).message, format!("No session matches \"{id}\"."));
        assert_eq!((bench.last_line().host, bench.last_line().session), (None, None));
    }
    refused(bench.call(&app(), "say", json!({"id": "open"})).await, ErrorCode::NotRunning);
    for caller in inside() {
        refused(bench.call(&caller, "say", json!({"id": "secret"})).await, ErrorCode::NotRunning);
        assert_eq!(bench.last_line().session.as_deref(), Some(secret));
    }

    // Nobody is said to be its child.
    for caller in outside() {
        let overview = bench.call(&caller, "overview", json!({})).await.unwrap();
        assert_eq!(overview["sessions"][0]["id"], json!(child));
        assert_eq!(overview["sessions"][0]["parent"], Value::Null);
        assert!(!overview.to_string().contains(&format!("\"{secret}\"")), "{overview}");
    }
    let overview = bench.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(overview["sessions"][0]["parent"], json!(secret));

    // A later session under the address that has finished: `not_running`.
    let made = u64::try_from(life.now().timestamp_millis()).unwrap() + 1;
    life.later_session(json!({"created_ms": made})).await;
    bench.engine.finish(secret, 0);
    refused(bench.call(&app(), "say", json!({"id": secret})).await, ErrorCode::NotRunning);
}

#[tokio::test]
async fn when_the_entries_about_what_ended_hidden_cannot_be_read_an_outside_caller_gets_nothing() {
    let life = life();
    let bench = &life.bench;
    life.alert(&life.open);
    std::fs::write(bench.store.data_dir().join("ended-hidden.json"), "{ not what tenawa wrote").unwrap();
    // Nobody can tell which records are those of sessions that ended hidden.
    for (tool, input) in [
        ("overview", json!({})),
        ("my_turn", json!({})),
        ("look", json!({"id": life.open})),
        ("whats_new", json!({})),
        ("history", json!({})),
    ] {
        for caller in outside() {
            let error = refused(bench.call(&caller, tool, input.clone()).await, ErrorCode::Internal);
            assert!(!error.message.contains("ended-hidden"), "{tool}: no file is named to it: {error}");
        }
    }
    let list = life.engine_call(&app(), "terminal.list", json!({})).await;
    refused(list, ErrorCode::Internal);
    // The owner still sees the sessions from inside.
    for caller in inside() {
        let overview = bench.call(&caller, "overview", json!({})).await.unwrap();
        assert_eq!(overview["sessions"].as_array().unwrap().len(), 2);
        assert_eq!(life.news(&caller, json!({})).await, [1]);
    }
}

#[tokio::test]
async fn the_entry_about_a_session_that_ended_hidden_outlives_what_it_keeps_out_of_sight() {
    let life = life();
    let bench = &life.bench;
    let (store, secret) = (&bench.store, life.secret.as_str());
    bench.call(&cli(), "look", json!({"id": secret})).await.unwrap();
    life.alert(secret);
    life.hide();
    life.end_hidden();
    // Whoever held its window removes the record of the session at once.
    bench.engine.remove(secret).await.unwrap();

    // 30 days on, to the second: the line and the alert are still kept,
    // and so is the entry that keeps them out of sight.
    bench.clock.advance(30 * DAY);
    assert_eq!(life.retention_round().await, 0);
    assert_eq!(life.aimed_at(&cli(), json!({"tool": "look"})).await, [secret.to_string()]);
    assert_eq!(life.news(&cli(), json!({"cursor": 0})).await, [1]);
    for caller in outside() {
        assert!(life.aimed_at(&caller, json!({})).await.is_empty());
        assert!(life.news(&caller, json!({"cursor": 0})).await.is_empty());
    }

    // A day more: the line and the alert are deleted, the entry is exactly
    // 31 days old and still there. A second later it is dropped, and
    // nothing that was recorded about the session is left to show anybody.
    bench.clock.advance(DAY);
    assert_eq!(life.retention_round().await, 0);
    bench.clock.advance(Duration::from_secs(1));
    assert_eq!(life.retention_round().await, 1);
    assert!(store.ended_hidden().unwrap().is_empty());
    for caller in outside().into_iter().chain(inside()) {
        assert!(life.aimed_at(&caller, json!({})).await.is_empty(), "for {}", caller.name());
        assert!(life.news(&caller, json!({"cursor": 0})).await.is_empty(), "for {}", caller.name());
    }
    assert_eq!(at("2026-04-01T10:00:01Z"), life.now(), "31 days and a second after it ended");
}

/// What is recorded about the address after the end (a call aimed at the
/// record the engine still holds) is kept as long as any other line, from
/// its own time. The entry that keeps it out of sight is not dropped by the
/// age of the end: it is there for as long as that line is.
#[tokio::test]
async fn a_line_recorded_after_the_end_stays_out_of_sight_for_as_long_as_it_is_kept() {
    let life = life();
    let bench = &life.bench;
    let secret = life.secret.as_str();
    life.hide();
    life.end_hidden();
    let ended_at = life.now();

    // Ten days after the end the hourly round finds the record still held.
    bench.clock.advance(10 * DAY);
    assert_eq!(life.retention_round().await, 0);
    let held_at = life.now();
    assert_eq!(life.entry().held_at, Some(held_at));
    // Half an hour later the owner aims a call at that record.
    bench.clock.advance(HOUR / 2);
    let said = bench.call(&cli(), "say", json!({"id": secret, "text": "still there?"})).await;
    refused(said, ErrorCode::NotRunning);
    let line_at = life.now();
    assert_eq!((bench.last_line().session.as_deref(), bench.last_line().at), (Some(secret), line_at));
    // Then the record goes from the engine, before the next round.
    bench.engine.remove(secret).await.unwrap();
    bench.clock.advance(HOUR / 2);
    assert_eq!(life.retention_round().await, 0);
    assert_eq!(life.entry().held_at, Some(held_at), "nothing is held any more: the moment stays");

    // 31 days and a second after the end: by the age of the end alone the
    // entry would go now, and the line, which is kept 30 days from its own
    // time, would be shown.
    bench.clock.set(ended_at + 31 * DAY + Duration::from_secs(1));
    assert_eq!(life.retention_round().await, 0);
    for caller in outside() {
        assert!(life.aimed_at(&caller, json!({})).await.is_empty(), "for {}", caller.name());
    }
    assert_eq!(life.aimed_at(&cli(), json!({})).await, [secret.to_string()]);

    // The last second the line is kept: still out of sight.
    bench.clock.set(line_at + 30 * DAY);
    assert_eq!(life.retention_round().await, 0);
    assert_eq!(life.aimed_at(&cli(), json!({})).await, [secret.to_string()]);
    for caller in outside() {
        assert!(life.aimed_at(&caller, json!({})).await.is_empty(), "for {}", caller.name());
    }
    // A second later the line is deleted; the entry outlives it.
    bench.clock.advance(Duration::from_secs(1));
    assert_eq!(life.retention_round().await, 0);
    assert!(life.aimed_at(&cli(), json!({})).await.is_empty());
    // The entry goes 31 days after the last round that found the record.
    bench.clock.set(held_at + 31 * DAY);
    assert_eq!(life.retention_round().await, 0);
    bench.clock.advance(Duration::from_secs(1));
    assert_eq!(life.retention_round().await, 1);
    assert!(bench.store.ended_hidden().unwrap().is_empty());
}

/// The engine names the session that started another one as that one's
/// `parent`, for as long as that one is listed: also after it holds no
/// record of the parent itself any more.
#[tokio::test]
async fn a_session_started_by_one_that_ended_hidden_names_no_parent_whatever_the_engine_still_holds() {
    let life = life();
    let bench = &life.bench;
    let secret = life.secret.as_str();
    let mut child = agent_record("child");
    child["parent"] = json!(secret);
    let child = bench.engine.add_terminal(child);
    bench.engine.set_status(&child, Some(json!({"state": "working"})));

    life.hide();
    life.nobody_is_the_child_of_secret(&child, "while it is hidden").await;
    life.end_hidden();
    life.nobody_is_the_child_of_secret(&child, "ended hidden, the engine holds its record").await;
    // The record goes from the engine: the entry about the session is all
    // that says whose address the child names.
    bench.engine.remove(secret).await.unwrap();
    assert!(bench.engine.record(secret).is_none() && bench.engine.record(&child).is_some());
    life.nobody_is_the_child_of_secret(&child, "ended hidden, the engine holds no record").await;

    // An argument that names the address is answered as the engine answers
    // for a terminal that never was, and does not reach the engine.
    let never_was = life.engine_call(&app(), "terminal.get", json!({"terminal": "t99"})).await;
    let never_was = refused(never_was, ErrorCode::NotFound).message.replace("t99", secret);
    for (function, args) in [
        ("terminal.get", json!({"terminal": secret})),
        ("terminal.list", json!({"parent": secret})),
        ("terminal.get", json!({"terminal": format!("{HOST}/{secret}")})),
        // Whatever stands in front of the address, also the name of no computer.
        ("terminal.get", json!({"terminal": format!("elsewhere/{secret}")})),
        ("terminal.read", json!({"terminal": format!("{ENGINE_MACHINE}/{secret}")})),
    ] {
        let error = refused(life.engine_call(&app(), function, args.clone()).await, ErrorCode::NotFound);
        assert!(!bench.engine.calls_of(function).contains(&args), "{function} {args} reached the engine");
        if args["terminal"] == json!(secret) {
            assert_eq!(error.message, never_was);
        }
    }

    // While the child names the address, the entry stays, however old.
    bench.clock.advance(400 * DAY);
    assert_eq!(life.retention_round().await, 0);
    assert_eq!(life.entry().held_at, Some(life.now()));
    life.nobody_is_the_child_of_secret(&child, "a year on").await;

    // Another session is made under the address (the engine's state was
    // wiped, the child was carried over): the address is that session's
    // now, and so is whoever names it.
    let made = u64::try_from(life.now().timestamp_millis()).unwrap() + 1;
    life.later_session(json!({"created_ms": made})).await;
    for caller in outside() {
        assert_eq!(life.parent_shown(&caller, &child).await, json!(secret), "for {}", caller.name());
    }
    assert_eq!(life.listed_parent(&app(), &child).await, json!(secret));

    // That session and the child are gone: the entry goes when its time is over.
    bench.engine.finish(secret, 0);
    bench.engine.remove(secret).await.unwrap();
    bench.engine.finish(&child, 0);
    bench.engine.remove(&child).await.unwrap();
    assert_eq!(life.retention_round().await, 0);
    bench.clock.advance(31 * DAY + Duration::from_secs(1));
    assert_eq!(life.retention_round().await, 1);
}

/// An engine that lists as the in-memory one does, and lets something
/// happen while its list is on the way back.
struct ListsWhileThingsHappen {
    fake: FakeEngine,
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Engine for ListsWhileThingsHappen {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        Box::pin(async move {
            let answer = self.fake.call(method, params, timeout).await;
            if method == "terminal.list"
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

/// A list of the engine can be older than the entry about a session that
/// ended hidden: the session ended, and its mark was forgotten, while the
/// list was on its way. The session it still shows as running under the
/// address is the one that ended, not a later one.
#[tokio::test]
async fn a_session_that_ended_while_the_engine_listed_it_is_not_taken_for_a_later_one() {
    let life = life();
    let bench = &life.bench;
    life.hide();
    let (fake, store, secret, now) =
        (bench.engine.clone(), bench.store.clone(), life.secret.clone(), life.now());
    let meanwhile: Box<dyn FnOnce() + Send> = Box::new(move || {
        fake.finish(&secret, 0);
        assert!(store.forget_ended_mark(Mark::Hidden, &secret, now).unwrap());
    });
    let engine =
        ListsWhileThingsHappen { fake: bench.engine.clone(), meanwhile: Mutex::new(Some(meanwhile)) };
    let this = ThisComputer::new(
        Arc::new(engine),
        bench.store.clone(),
        AgentSet::builtin(),
        HOST,
        bench.clock.clone(),
    );

    let seen = this.sessions(Audience::Outside).await.unwrap();
    let rows: Vec<&str> = seen.rows.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(rows, [life.open.as_str()], "hidden by the mark that was read before the list");
    assert_eq!(life.entry().taken_at, None, "the address is still the ended session's");
    // And it stays so: the next list shows the finished record.
    bench.clock.advance(Duration::from_secs(60));
    this.sessions(Audience::Outside).await.unwrap();
    assert_eq!(life.entry().taken_at, None);
    bench.call(&cli(), "say", json!({"id": life.secret})).await.unwrap_err();
    for caller in outside() {
        assert!(life.aimed_at(&caller, json!({})).await.is_empty(), "for {}", caller.name());
    }
}

/// The engine answers a function that takes no terminal also when it is
/// given one, whatever stands under that address, or nothing. The line of
/// such a call names no session: nothing says that it was about one, and a
/// line aimed at the address while the engine holds nothing of the session
/// would outlive the entry that keeps it out of outside view.
#[tokio::test]
async fn an_engine_call_that_is_given_a_terminal_its_function_does_not_take_leaves_a_line_about_no_session() {
    let life = life();
    let bench = &life.bench;
    let secret = life.secret.as_str();
    life.hide();
    life.end_hidden();
    // The record goes at once (a captured window): the engine holds nothing of the session.
    bench.engine.remove(secret).await.unwrap();

    let mut shown_on = Vec::new();
    for day in 1..=52u32 {
        bench.clock.advance(DAY);
        if day == 20 {
            for (function, args) in [
                ("terminal.list", json!({"all": true, "terminal": secret})),
                ("server.status", json!({"terminal": secret})),
            ] {
                life.engine_call(&cli(), function, args).await.unwrap();
                let line = bench.last_line();
                assert_eq!((line.host.as_deref(), line.session), (Some(HOST), None), "{function}");
            }
            // A function that takes one is refused where nothing stands: no session either.
            let got = life.engine_call(&cli(), "terminal.get", json!({"terminal": secret})).await;
            refused(got, ErrorCode::NotFound);
            assert_eq!(bench.last_line().session, None);
            // And where something stands, the line names it.
            life.engine_call(&cli(), "terminal.get", json!({"terminal": life.open})).await.unwrap();
            assert_eq!(bench.last_line().session.as_deref(), Some(life.open.as_str()));
        }
        let dropped = life.retention_round().await;
        assert_eq!(
            dropped,
            usize::from(day == 32),
            "day {day}: the entry goes 31 days and a round after the end"
        );
        let about = life.aimed_at(&viewer(), json!({"tool": "engine_call", "limit": 500})).await;
        if about.iter().any(|session| session == secret) {
            shown_on.push(day);
        }
    }
    assert_eq!(
        shown_on,
        Vec::<u32>::new(),
        "days on which a connection is shown a line aimed at the address"
    );
}
