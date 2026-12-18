#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The remote MCP entrance with the real program: keys, the tool list and
//! the level check of a connection, revoking, hidden sessions, redaction,
//! where it listens, and what a joined computer refuses.

mod common;
mod remote_support;

use common::{
    HolderProcess, Service, cli, cli_json, engine, eventually, eventually_async, mode_of, plain_session,
    program, write_settings,
};
use remote_support::{
    Http, Mcp, assert_nowhere, entrance, inside, outside_settings, settings, tenawa_folders,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::time::Duration;
use tenawa_capture::{Holder, captured_labels};
use tenawa_core::Level;
use tenawa_core::names::Dirs;
use tenawa_engine::EngineExt;
use tenawa_store::{Mark, NewConnection, Store};
use tenawa_testkit::EngineSpace;
use tenawa_testkit::agent::{Report, TestAgent};

fn service_with(settings_text: &str) -> (EngineSpace, Service, Http) {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, settings_text);
    let service = Service::start(&space);
    let http = Http::to(entrance(&space));
    (space, service, http)
}

/// Issue a key: `(connection id, key)`.
fn new_key(space: &EngineSpace, name: &str, level: &str) -> (String, String) {
    let (code, answer) = cli_json(space, &["keys", "new", "--name", name, "--level", level, "--json"]);
    assert_eq!(code, 0, "{answer}");
    (answer["connection"]["id"].as_str().unwrap().to_string(), answer["key"].as_str().unwrap().to_string())
}

fn connections(space: &EngineSpace) -> Vec<Value> {
    cli_json(space, &["connections", "--json"]).1.as_array().unwrap().clone()
}

/// The level the tool table gives a tool.
fn table_level(tool: &str) -> Level {
    tenawa_core::tools::tool(tool).unwrap_or_else(|| panic!("`{tool}` is no tool")).level
}

#[test]
fn a_key_is_shown_once_and_opens_the_mcp_address_at_its_level() {
    let (space, service, http) = service_with(&settings(""));

    let (code, out, err) = cli(&space, &["keys", "new", "--name", "night bot", "--level", "view"]);
    assert_eq!(code, 0, "{err}");
    let key = out.trim().to_string();
    assert_eq!(out, format!("{key}\n"), "the key alone on standard output");
    assert!(key.starts_with("tnw_") && key.len() == 68, "{}", key.len());
    assert!(err.contains("shown this once") && err.contains("night bot") && err.contains("(view)"), "{err}");
    assert!(!err.contains(&key), "the remark does not repeat the key");

    // It is a connection of the kind `key`, with exactly the listed fields.
    let rows = connections(&space);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (&rows[0]["name"], &rows[0]["kind"], &rows[0]["level"], &rows[0]["last_used_at"]),
        (&json!("night bot"), &json!("key"), &json!("view"), &Value::Null)
    );
    assert_eq!(rows[0].as_object().unwrap().len(), 6);
    let (_, listed, _) = cli(&space, &["connections"]);
    assert!(listed.contains("night bot") && listed.contains("key") && listed.contains("view"), "{listed}");
    assert!(!listed.contains(&key[4..]), "the list never shows a key");

    // The key is nowhere: not in a file, not in what the service wrote.
    assert_nowhere(&[("the key", &key)], &tenawa_folders(&space), &service.log());

    // It opens the MCP address: the tools of its level, and no others.
    let view = Mcp::new(&http, &key);
    let view_tools = view.tools();
    assert!(view_tools.contains(&"overview".to_string()), "{view_tools:?}");
    for tool in &view_tools {
        assert_eq!(table_level(tool), Level::View, "`{tool}` is in the list of a view connection");
    }
    // A `full` tool is not in the list, and called all the same it is refused.
    assert!(!view_tools.contains(&"say".to_string()));
    let (failed, refused) = view.call("say", json!({"id": "t1", "text": "hello"}));
    assert!(failed);
    assert_eq!(refused["error"], "forbidden_level", "{refused}");

    let (_, full_key) = new_key(&space, "day bot", "full");
    let full_tools = Mcp::new(&http, &full_key).tools();
    assert!(full_tools.contains(&"say".to_string()) && full_tools.contains(&"overview".to_string()));
    let only_view: Vec<&String> = full_tools.iter().filter(|tool| table_level(tool) == Level::View).collect();
    assert_eq!(only_view, view_tools.iter().collect::<Vec<_>>(), "view is full without the full tools");
    // The same tools the inside entrance has.
    let mut stdio = common::Mcp::start(&space);
    let inside_tools: Vec<String> =
        stdio.tools().iter().map(|tool| tool["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(full_tools, inside_tools);

    // A key with one character changed opens nothing.
    let mut wrong = key.clone();
    wrong.replace_range(67..68, if key.ends_with('0') { "1" } else { "0" });
    assert_eq!(Mcp::new(&http, &wrong).send("tools/list", json!({}), None).status, 401);

    // The calls are in the history under the connections' names; the
    // refused one too.
    let (_, history) = cli_json(&space, &["history", "--limit", "50"]);
    let lines = history["entries"].as_array().unwrap();
    let refused_line = lines.iter().find(|line| line["tool"] == "say").unwrap();
    assert_eq!(
        (&refused_line["caller"], &refused_line["caller_kind"], &refused_line["error"]),
        (&json!("night bot"), &json!("connection"), &json!("forbidden_level"))
    );
    assert!(!history.to_string().contains(&key[4..]), "{history}");
}

#[test]
fn every_tool_of_the_list_says_whether_it_reads_only_may_be_hard_to_undo_and_may_reach_outside() {
    let (space, _service, http) = service_with(&settings(""));
    for (name, level) in [("night bot", "view"), ("day bot", "full")] {
        let (_, key) = new_key(&space, name, level);
        let answer = Mcp::new(&http, &key).send("tools/list", json!({}), None);
        assert_eq!(answer.status, 200, "{}", answer.text());
        let listed = answer.json();
        let tools = listed["result"]["tools"].as_array().unwrap_or_else(|| panic!("no tool list: {listed}"));
        assert_eq!(tools.len(), if level == "view" { 9 } else { 21 }, "{level}");
        for tool in tools {
            // Three hints, each true or false, and no others (no title, no idempotent hint).
            let annotations =
                tool["annotations"].as_object().unwrap_or_else(|| panic!("no annotations: {tool}"));
            let mut keys: Vec<&str> = annotations.keys().map(String::as_str).collect();
            keys.sort_unstable();
            assert_eq!(
                keys,
                ["destructiveHint", "openWorldHint", "readOnlyHint"],
                "{level} {}",
                tool["name"]
            );
            assert!(annotations.values().all(Value::is_boolean), "{level} {}", tool["name"]);
        }
        if level == "view" {
            // The values themselves, for two tools no other test of this file names: a swap of two
            // of the three fields in the entrance cannot give both of these.
            let hints = |name: &str| {
                let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
                let hint = |key: &str| tool["annotations"][key].clone();
                (hint("readOnlyHint"), hint("destructiveHint"), hint("openWorldHint"))
            };
            assert_eq!(hints("overview"), (json!(true), json!(false), json!(false)));
            assert_eq!(hints("accounts"), (json!(true), json!(false), json!(true)));
        }
    }
}

#[test]
fn the_key_of_a_joined_computer_opens_no_tools_at_this_entrance() {
    let (space, _service, http) = service_with(&settings(""));
    // A joined computer is a connection without a level (made here the
    // way the store makes it; joining itself is another layer).
    let store = Store::open(&Dirs { config: space.config_dir(), data: space.data_dir() }).unwrap();
    let (member, key) = store
        .create_connection(
            NewConnection::Member { host: "studio".to_string() },
            tenawa_store::chrono::Utc::now(),
        )
        .unwrap();
    assert_eq!(member.level, None);
    let (_, rows) = cli_json(&space, &["connections", "--json"]);
    assert_eq!((&rows[0]["kind"], &rows[0]["level"]), (&json!("member"), &Value::Null));

    let mcp = Mcp::new(&http, key.expose());
    assert_eq!(mcp.send("tools/list", json!({}), None).status, 401);
    let refused = mcp.send("tools/call", json!({"name": "overview", "arguments": {}}), Some("overview"));
    assert_eq!(refused.status, 401, "{}", refused.text());
    // And it has no level to change.
    let (code, _, err) = cli(&space, &["connections", "level", &member.id, "full"]);
    assert_eq!(code, 1);
    assert!(err.contains("invalid_input") && err.contains("no level"), "{err}");
}

#[test]
fn a_key_needs_a_name_and_a_level() {
    let (space, _service, _http) = service_with(&settings(""));
    for words in
        [&["keys", "new", "--name", "bot"][..], &["keys", "new", "--level", "view"], &["keys", "new"]]
    {
        let (code, out, _) = cli(&space, words);
        assert_eq!((code, out.as_str()), (2, ""), "{words:?}");
    }
    // The inside channel itself: no level, no key.
    for params in [
        json!({"name": "bot"}),
        json!({"name": "bot", "level": null}),
        json!({"name": "bot", "level": "admin"}),
        json!({"name": "bot", "level": ""}),
        json!({"level": "view"}),
        json!({"name": "\u{1b}\n", "level": "view"}),
    ] {
        let refused = inside(&space, "key_new", params.clone());
        assert_eq!(refused["error"]["error"], "invalid_input", "{params}: {refused}");
    }
    assert!(connections(&space).is_empty(), "nothing was created");
}

#[test]
fn a_level_change_holds_from_the_next_request_on() {
    let (space, _service, http) = service_with(&settings(""));
    let (id, key) = new_key(&space, "bot", "view");
    let mcp = Mcp::new(&http, &key);
    let say = || mcp.call("say", json!({"id": "nobody-here", "text": "hello"})).1["error"].clone();
    assert!(!mcp.tools().contains(&"say".to_string()));
    assert_eq!(say(), "forbidden_level");

    let (code, out, err) = cli(&space, &["connections", "level", &id, "full"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains(&id) && out.contains("`full`"), "{out}");
    assert_eq!(connections(&space)[0]["level"], "full");
    assert!(mcp.tools().contains(&"say".to_string()), "the tool list follows the level");
    assert_eq!(say(), "not_found", "the level check follows it too: the call gets as far as the session");

    assert_eq!(cli(&space, &["connections", "level", &id, "view"]).0, 0);
    assert!(!mcp.tools().contains(&"say".to_string()));
    assert_eq!(say(), "forbidden_level");

    // An id that is not there, and a level that is none.
    let (code, _, err) = cli(&space, &["connections", "level", "c_00000000", "full"]);
    assert_eq!(code, 1);
    assert!(err.contains("not_found"), "{err}");
    assert_eq!(cli(&space, &["connections", "level", &id, "admin"]).0, 2);
    assert_eq!(connections(&space)[0]["level"], "view");
}

#[test]
fn a_revoke_lets_the_running_call_run_to_its_end_gives_it_no_answer_and_refuses_the_next() {
    // The limits address of the settings is the test's own: it answers when
    // the test says so, which keeps a call running for as long as needed.
    let limits = TcpListener::bind("127.0.0.1:0").unwrap();
    let limits_url = format!("http://{}/limits", limits.local_addr().unwrap());
    let (space, _service, http) = service_with(&settings(&format!("limits_url = \"{limits_url}\"\n")));
    let (id, key) = new_key(&space, "bot", "view");
    let mcp = Mcp::new(&http, &key);
    assert!(mcp.tools().contains(&"accounts".to_string()));

    let running = {
        let mcp = mcp.clone();
        std::thread::spawn(move || mcp.call("accounts", json!({})))
    };
    // The call is running: it asked the limits address and waits.
    let (mut asked, _) = limits.accept().unwrap();
    asked.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut request = [0u8; 512];
    let read = asked.read(&mut request).unwrap();
    assert!(String::from_utf8_lossy(&request[..read]).starts_with("GET /limits"));

    // Revoked while it runs.
    let (code, out, err) = cli(&space, &["connections", "revoke", &id]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains(&id) && out.contains("revoked"), "{out}");
    assert!(connections(&space).is_empty());

    // The next call is refused: HTTP 401 with the header, `unauthorized`.
    let refused = mcp.send("tools/call", json!({"name": "overview", "arguments": {}}), Some("overview"));
    assert_eq!(refused.status, 401, "{}", refused.text());
    assert!(refused.header("www-authenticate").unwrap().contains("resource_metadata="));
    assert_eq!(refused.json()["error"], "unauthorized");
    assert_eq!(mcp.send("tools/list", json!({}), None).status, 401);

    // The running call goes to its end and is recorded as it ended, but its
    // answer is not given to the revoked connection: `unauthorized`, and
    // nothing of what the call read.
    let body = "{\"plan\":\"max\",\"used\":17}";
    let answer = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    asked.write_all(answer.as_bytes()).unwrap();
    drop(asked);
    let (failed, result) = running.join().unwrap();
    assert!(failed, "{result}");
    assert_eq!(result["error"], "unauthorized", "{result}");
    assert!(result.get("accounts").is_none() && !result.to_string().contains("max"), "{result}");
    // The call itself was not cut: its line is in the history, as it ended (it succeeded).
    let line = eventually("the line of the call that went to its end", || {
        let (_, history) = cli_json(&space, &["history", "--tool", "accounts", "--limit", "10"]);
        history["entries"].as_array().and_then(|lines| lines.first().cloned())
    });
    assert_eq!(
        (line["caller"].as_str(), line["tool"].as_str(), line["ok"].as_bool()),
        (Some("bot"), Some("accounts"), Some(true)),
        "{line}"
    );

    // Revoking what is not there says so.
    let (code, _, err) = cli(&space, &["connections", "revoke", &id]);
    assert_eq!(code, 1);
    assert!(err.contains("not_found"), "{err}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hidden_session_is_absent_for_a_connection_and_what_leaves_is_redacted() {
    let (space, _service, http) = service_with(&settings(""));
    let shown = plain_session(&space, "shown", BTreeMap::new()).await;
    let secret = plain_session(&space, "secret", BTreeMap::new()).await;
    let leaky = engine(&space)
        .run(&program(&space, "leaky", &["/bin/sh", "-c", "echo deploy key sk-test-4f9a8b7c6d5e; exec cat"]))
        .await
        .unwrap()
        .address
        .clone();
    let (_, key) = new_key(&space, "bot", "full");
    let mcp = Mcp::new(&http, &key);
    let ids = |overview: &Value| -> Vec<String> {
        overview["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_string())
            .collect()
    };
    let seen_outside = || ids(&mcp.call("overview", json!({"scope": "all"})).1);
    assert_eq!(seen_outside(), [shown.clone(), secret.clone(), leaky.clone()]);

    // Hidden on the main computer: for the connection, whatever its level,
    // the session does not exist.
    assert_eq!(cli(&space, &["hide", "secret"]).0, 0);
    assert_eq!(seen_outside(), [shown.clone(), leaky.clone()]);
    let (failed, look) = mcp.call("look", json!({"id": secret}));
    assert!(failed);
    assert_eq!(look["error"], "not_found", "{look}");
    let (failed, look) = mcp.call("look", json!({"id": "secret"}));
    assert!(failed);
    assert_eq!(look["error"], "not_found", "{look}");
    // The command line still has it.
    let (_, inside_view) = cli_json(&space, &["overview", "--scope", "all"]);
    assert_eq!(ids(&inside_view), [shown, secret, leaky.clone()]);

    // What a connection reads is redacted; the command line reads it as it is.
    let outside_screen = eventually("the screen to show the line", || {
        let (failed, look) = mcp.call("look", json!({"id": leaky}));
        assert!(!failed, "{look}");
        let screen = look["screen"].as_str().unwrap().to_string();
        screen.contains("deploy key").then_some(screen)
    });
    assert!(outside_screen.contains("deploy key [redacted]"), "{outside_screen}");
    assert!(!outside_screen.contains("sk-test"), "{outside_screen}");
    let (_, inside_look) = cli_json(&space, &["look", "--id", &leaky]);
    assert!(inside_look["screen"].as_str().unwrap().contains("sk-test-4f9a8b7c6d5e"), "{inside_look}");
}

/// The record of an ended session still holds its screen, and the hidden
/// mark is forgotten when the session has ended. A window that was hidden
/// and then went away must leave nothing that a connection could read
/// through `engine_call`: what it left in the engine is removed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_that_ended_hidden_leaves_nothing_a_connection_can_read() {
    let (space, _service, http) = service_with(&settings("[capture]\nholder_check_s = 1\n"));
    // A captured window: a session held by a process, as capture makes it.
    let mut holder = HolderProcess::start();
    let mut window = program(&space, "private", &["/bin/sh", "-c", "echo PRIVATE-LINE; exec cat"]);
    window.labels = captured_labels(Holder::new(holder.id()));
    let private = engine(&space).run(&window).await.unwrap().address.clone();
    let (_, key) = new_key(&space, "bot", "full");
    let mcp = Mcp::new(&http, &key);
    let read = || {
        let args = json!({"terminal": private, "lines": 50});
        mcp.call("engine_call", json!({"function": "terminal.read", "args": args}))
    };
    // While it is not hidden the connection reads it: this is what must not come back.
    eventually("the screen to show the line", || {
        let (failed, answer) = read();
        (!failed && answer.to_string().contains("PRIVATE-LINE")).then_some(())
    });
    assert_eq!(cli(&space, &["hide", &private]).0, 0);
    let (failed, answer) = read();
    assert!(failed && answer["error"] == "not_found", "{answer}");

    // The window goes away without its holder doing anything about it (it
    // is killed): the service ends the session and removes what it left in
    // the engine, and the mark has done its work.
    holder.kill_hard();
    let store = Store::open(&Dirs { config: space.config_dir(), data: space.data_dir() }).unwrap();
    eventually_async("the record and the mark of the ended session to be gone", || async {
        let no_record = engine(&space).get(&private).await.is_err_and(|error| error.is_not_found());
        (no_record && store.marked(Mark::Hidden).unwrap().is_empty()).then_some(())
    })
    .await;
    let (failed, answer) = read();
    assert!(failed && answer["error"] == "not_found", "{answer}");
    let list = json!({"function": "terminal.list", "args": {"all": true}});
    let (failed, listed) = mcp.call("engine_call", list);
    assert!(!failed, "{listed}");
    assert_eq!(listed["result"]["terminals"], json!([]), "{listed}");
}

/// What a connection could not see of a session while it was hidden, it
/// cannot see after the session ended hidden: not the calls that were aimed
/// at it, not the alert that was born about it before it was hidden, and
/// not what the engine may still hold of it. With the real program, a real
/// engine, a `view` key and a `full` key.
///
/// It is shown in two states, each of them reached and seen in the engine
/// before a connection is asked: while the engine holds the record of the
/// ended session, and after that record was removed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_ended_hidden_is_shown_to_no_connection_by_history_whats_new_or_engine_call() {
    // Who takes the hidden mark off the ended session decides what stays in
    // the engine: the alert watcher leaves the record, and the service's
    // session round, when it is the one that still finds the mark, removes
    // the record first. Here the record has to stay until the test removes
    // it, so no session round may meet the session with its mark on. The
    // round after the first is an hour away. And the first has read the
    // marks it acts on before there is a session to hide: that is seen
    // when the window only that round tidies (a captured window whose
    // holder was gone before the service started) has left the engine.
    let space = EngineSpace::start().unwrap();
    write_settings(&space, &settings("[capture]\nholder_check_s = 3600\n"));
    let mut holder = HolderProcess::start();
    let mut window = program(&space, "window", &["/bin/sh", "-c", "exec cat"]);
    window.labels = captured_labels(Holder::new(holder.id()));
    let window = engine(&space).run(&window).await.unwrap().address.clone();
    holder.kill_hard();
    let _service = Service::start(&space);
    eventually_async("the session round of the start to have tidied the window", || async {
        engine(&space).get(&window).await.is_err_and(|error| error.is_not_found()).then_some(())
    })
    .await;
    let http = Http::to(entrance(&space));
    let store = Store::open(&Dirs { config: space.config_dir(), data: space.data_dir() }).unwrap();
    let view = Mcp::new(&http, &new_key(&space, "reader", "view").1);
    let full = Mcp::new(&http, &new_key(&space, "bot", "full").1);
    let keys = [("view", &view), ("full", &full)];

    // A session that reports like an agent (no captured window: nothing
    // holds it). It prints a line, works, and then needs an answer.
    let agent = TestAgent::in_space(&space).unwrap();
    let argv = agent.argv();
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    let private = engine(&space).run(&program(&space, "private", &argv)).await.unwrap().address.clone();
    agent.print("PRIVATE-LINE").unwrap();
    agent.report(&Report::working()).unwrap();
    agent.report(&Report::blocked("question").msg("A private question?")).unwrap();
    eventually("the alert about it to reach the ledger", || {
        let born = store.alerts_after(0, 10).unwrap();
        born.iter().any(|alert| alert.id == private).then_some(())
    });
    // The owner says something to it, which is refused while it waits for an
    // answer: a line of the call history aimed at it. (A line of a call that
    // only reads is not shown to a connection whatever it was aimed at.)
    assert_eq!(cli(&space, &["say", "--id", &private, "--text", "a word first"]).0, 1);
    // A session it started, which will outlive it: the engine names
    // `private` as its parent.
    let mut helper = program(&space, "helper", &["/bin/sh", "-c", "exec cat"]);
    helper.no_parent = false;
    helper.extra.insert("parent".to_string(), json!(private));
    helper.extra.insert("outlive_parent".to_string(), json!(true));
    let helper = engine(&space).run(&helper).await.unwrap().address.clone();

    // What each connection is shown about the session: the alerts about
    // it, and the lines of the history aimed at it.
    let shown = |mcp: &Mcp| -> (usize, usize) {
        let mut alerts = 0;
        for input in [json!({"cursor": 0}), json!({})] {
            let (failed, news) = mcp.call("whats_new", input);
            assert!(!failed, "{news}");
            let about = news["alerts"].as_array().unwrap().iter().filter(|alert| alert["id"] == private);
            alerts = alerts.max(about.count());
        }
        let (failed, history) = mcp.call("history", json!({"limit": 500}));
        assert!(!failed, "{history}");
        let lines = history["entries"].as_array().unwrap().iter().filter(|line| line["session"] == private);
        (alerts, lines.count())
    };
    let read = |mcp: &Mcp, function: &str| {
        mcp.call("engine_call", json!({"function": function, "args": {"terminal": private}}))
    };
    for (level, mcp) in keys {
        assert_eq!(shown(mcp), (1, 1), "before it is hidden, for the `{level}` key");
    }
    eventually("the screen to show the line", || {
        let (failed, answer) = read(&full, "terminal.read");
        (!failed && answer.to_string().contains("PRIVATE-LINE")).then_some(())
    });

    // Hidden.
    assert_eq!(cli(&space, &["hide", &private]).0, 0);
    for (level, mcp) in keys {
        assert_eq!(shown(mcp), (0, 0), "while it is hidden, for the `{level}` key");
    }
    let (failed, answer) = read(&full, "terminal.read");
    assert!(failed && answer["error"] == "not_found", "{answer}");

    // It ends hidden. Its mark goes with it, and the computer keeps that
    // it ended hidden, in a file only the owner can read.
    agent.exit(0).unwrap();
    eventually("the mark of the ended session to become an entry", || {
        let forgotten = store.marked(Mark::Hidden).unwrap().is_empty();
        (forgotten && store.ended_hidden().unwrap().len() == 1).then_some(())
    });
    assert_eq!(store.ended_hidden().unwrap()[0].session, private);
    assert_eq!(mode_of(&space.data_dir().join("ended-hidden.json")), 0o600);
    // The owner aims one more call at it, after its end.
    assert_eq!(cli(&space, &["say", "--id", &private, "--text", "still there?"]).0, 1);
    // Whether the engine holds the record of the ended session: the state
    // each part below is about, asked of the engine itself.
    let record_held = || async {
        match engine(&space).get(&private).await {
            Ok(record) => {
                assert!(record.is_finished(), "{record:?}");
                true
            }
            Err(error) => {
                assert!(error.is_not_found(), "{error}");
                false
            }
        }
    };
    assert!(record_held().await, "nothing has removed the record: the engine holds it");

    for (level, mcp) in keys {
        assert_eq!(shown(mcp), (0, 0), "after it ended hidden, for the `{level}` key");
        let (_, history) = mcp.call("history", json!({"limit": 500}));
        assert!(!history.to_string().contains(&format!("\"{private}\"")), "{history}");
    }
    // What the engine may still hold of it (its record keeps the screen).
    for function in ["terminal.read", "terminal.get"] {
        let (failed, answer) = read(&full, function);
        assert!(failed && answer["error"] == "not_found", "{function}: {answer}");
        assert!(!answer.to_string().contains("PRIVATE-LINE"), "{answer}");
        let (failed, answer) = read(&view, function);
        assert!(failed && answer["error"] == "forbidden_level", "{function}: {answer}");
    }
    let list = json!({"function": "terminal.list", "args": {"all": true}});
    let (failed, listed) = full.call("engine_call", list.clone());
    assert!(!failed, "{listed}");
    let records = listed["result"]["terminals"].as_array().unwrap();
    assert_eq!(records.len(), 1, "only the session it started: {listed}");
    assert_eq!((&records[0]["address"], &records[0]["parent"]), (&json!(helper), &Value::Null), "{listed}");
    // To a tool that acts on a session it does not exist.
    let (failed, said) = full.call("say", json!({"id": private, "text": "hello"}));
    assert!(failed && said["error"] == "not_found", "{said}");

    // The command line reads everything, as before.
    let (_, news) = cli_json(&space, &["whats_new", "--cursor", "0"]);
    assert!(news["alerts"].as_array().unwrap().iter().any(|alert| alert["id"] == private), "{news}");
    let (_, history) = cli_json(&space, &["history", "--limit", "500"]);
    let lines = history["entries"].as_array().unwrap().iter().filter(|line| line["session"] == private);
    assert!(lines.count() >= 1, "{history}");

    // The session it started goes on, and the engine goes on naming the
    // ended session as its parent: while it holds that session's record,
    // and after the record was removed. No connection is told so.
    let parent_in_overview = |overview: &Value| {
        let rows = overview["sessions"].as_array().unwrap();
        rows.iter().find(|row| row["id"] == json!(helper)).expect("the row of `helper`")["parent"].clone()
    };
    for record in ["held", "removed"] {
        if record == "removed" {
            assert_eq!(engine(&space).remove(&private).await.unwrap().removed, private);
        }
        assert_eq!(record_held().await, record == "held", "the record is to be {record}");
        assert_eq!(engine(&space).get(&helper).await.unwrap().parent.as_deref(), Some(private.as_str()));
        for (level, mcp) in keys {
            let (failed, overview) = mcp.call("overview", json!({"scope": "all"}));
            assert!(!failed, "{overview}");
            assert_eq!(parent_in_overview(&overview), Value::Null, "record {record}, the `{level}` key");
            assert!(!overview.to_string().contains(&format!("\"{private}\"")), "{overview}");
        }
        let (failed, listed) = full.call("engine_call", list.clone());
        assert!(!failed, "{listed}");
        assert_eq!(listed["result"]["terminals"][0]["parent"], Value::Null, "record {record}: {listed}");
        assert!(!listed.to_string().contains(&format!("\"{private}\"")), "{listed}");
        let get = json!({"function": "terminal.get", "args": {"terminal": helper}});
        let (failed, got) = full.call("engine_call", get);
        assert!(!failed && got["result"]["parent"] == Value::Null, "record {record}: {got}");
        // The owner sees whose session it is.
        let (_, overview) = cli_json(&space, &["overview", "--scope", "all"]);
        assert_eq!(parent_in_overview(&overview), json!(private), "record {record}: {overview}");
        // The state was the same for every call of this round.
        assert_eq!(record_held().await, record == "held", "the record was to stay {record}");
    }
    assert_eq!(store.ended_hidden().unwrap().len(), 1, "the entry is what says whose address that is");
}

/// The path whose answer is the entrance's own.
const PROBE_PATH: &str = "/.well-known/oauth-protected-resource";

/// Whether the peer at `address` answers a request for [`PROBE_PATH`] as the entrance does:
/// status 200 and the same body (`expected`, read from the entrance's own address). A refused
/// connect, a timeout, a reset, an empty reply, another status or another body is no. Every wait
/// is bounded, so a peer that accepts and then says nothing cannot hang the test.
fn answers_as_the_entrance(address: SocketAddr, expected: &[u8]) -> bool {
    let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_secs(2)) else { return false };
    let limit = Some(Duration::from_secs(2));
    if stream.set_read_timeout(limit).is_err() || stream.set_write_timeout(limit).is_err() {
        return false;
    }
    // (Named as the entrance's own address, so that the body is the same wherever it is asked.)
    let own = SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), address.port());
    let request = format!("GET {PROBE_PATH} HTTP/1.1\r\nHost: {own}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut bytes = Vec::new();
    // (A read that times out leaves what came before it: judged like any other reply.)
    let _ = stream.read_to_end(&mut bytes);
    remote_support::parse(&bytes).is_some_and(|answer| answer.status == 200 && answer.body == expected)
}

#[test]
fn the_entrance_listens_on_this_computer_only() {
    let (space, service, http) = service_with(&outside_settings(""));
    let listening = entrance(&space);
    assert!(listening.ip().is_loopback(), "{listening}");
    assert_eq!(listening.ip().to_string(), "127.0.0.1");
    service.wait_for_log(format!("listening on 127.0.0.1:{}", listening.port()));
    assert_eq!(http.get("/.well-known/oauth-protected-resource").status, 200);

    // From any other address of this computer the entrance does not answer. What is asked is who
    // answers, not whether a connect succeeds: a proxy tunnel on the default route accepts every
    // connect on every port. A helper that never says yes would pass the check below for nothing,
    // so it must first say yes on the entrance's own address.
    let expected = http.get(PROBE_PATH).body;
    assert!(
        answers_as_the_entrance(listening, &expected),
        "the check does not recognise the entrance on its own address {listening}"
    );
    let probe = UdpSocket::bind("0.0.0.0:0").unwrap();
    // No packet is sent: connecting a UDP socket only chooses the interface.
    match probe.connect("192.0.2.1:9").and_then(|()| probe.local_addr()) {
        Ok(own) if !own.ip().is_loopback() && !own.ip().is_unspecified() => {
            let other = SocketAddr::new(own.ip(), listening.port());
            let someone_accepts = TcpStream::connect_timeout(&other, Duration::from_secs(2)).is_ok();
            assert!(!answers_as_the_entrance(other, &expected), "the entrance answers on {other}");
            if someone_accepts {
                println!(
                    "NOTE: something else accepts connections on {other} (a proxy tunnel?); it did not answer as the entrance"
                );
            }
        }
        _ => println!("SKIPPED: this computer has no other network address to try from"),
    }
}

#[test]
fn nothing_listens_until_there_is_something_to_serve_and_the_first_key_opens_the_entrance() {
    // No outside address, no connection, nothing chosen about the entrance:
    // a computer on which tenawa is merely installed and running.
    let space = EngineSpace::start().unwrap();
    write_settings(&space, "[remote]\nport = 0\n");
    let service = Service::start(&space);
    eventually("the service to say that the entrance is closed", || {
        service.log().contains("closed until there is something to serve").then_some(())
    });
    assert_eq!(
        inside(&space, "remote", json!({}))["result"],
        json!({"listening": null, "address": null, "outside": false})
    );
    assert!(!service.log().contains("entrance listening on"), "{}", service.log());

    // The first key is something to serve: when the command returns, the
    // entrance listens and the key works.
    let (code, answer) = cli_json(&space, &["keys", "new", "--name", "first", "--level", "view", "--json"]);
    assert_eq!(code, 0, "{answer}");
    // It is what `tenawa keys --help` says `--json` prints.
    let (_, help, _) = cli(&space, &["keys", "--help"]);
    let named = help.split("`{").nth(1).and_then(|rest| rest.split("}`").next()).unwrap_or_default();
    let mut printed: Vec<&str> = answer.as_object().unwrap().keys().map(String::as_str).collect();
    let mut named: Vec<&str> = named.split(", ").collect();
    printed.sort_unstable();
    named.sort_unstable();
    assert_eq!(named, printed, "{help}");
    let address = answer["address"].as_str().unwrap_or_else(|| panic!("no address: {answer}")).to_string();
    let listening = entrance(&space);
    assert_eq!(address, format!("http://{listening}"));
    let key = answer["key"].as_str().unwrap();
    assert!(Mcp::new(&Http::to(listening), key).tools().contains(&"overview".to_string()));
    // The command says where the key is good.
    let (_, _, said) = cli(&space, &["keys", "new", "--name", "second", "--level", "view"]);
    assert!(said.contains(&format!("It opens the MCP address {address}")), "{said}");
}

#[test]
fn an_entrance_switched_off_in_the_settings_stays_closed() {
    let space = EngineSpace::start().unwrap();
    write_settings(
        &space,
        "[remote]\nport = 0\nenabled = false\n\n[outside]\naddress = \"https://tenawa.test\"\nmade_by = \"manual\"\n",
    );
    let service = Service::start(&space);
    let (code, answer) = cli_json(&space, &["keys", "new", "--name", "bot", "--level", "view", "--json"]);
    assert_eq!(code, 0, "a key can be issued; it opens nothing while the entrance is off: {answer}");
    assert_eq!(answer["address"], Value::Null);
    assert_eq!(inside(&space, "remote", json!({}))["result"]["listening"], Value::Null);
    service.wait_for_log("`remote.enabled` is false");
    assert!(!service.log().contains("entrance listening on"), "{}", service.log());
}

#[test]
fn a_joined_computer_decides_nothing_about_outside_access_and_keeps_its_entrance_closed() {
    let space = EngineSpace::start().unwrap();
    write_settings(
        &space,
        &settings("role = \"member\"\nhost = \"studio\"\nmain_address = \"https://main.example.ts.net\"\n"),
    );
    let service = Service::start(&space);

    let refused: [&[&str]; 8] = [
        &["pending"],
        &["approve", "123456", "--level", "view"],
        &["deny", "123456"],
        &["keys", "new", "--name", "bot", "--level", "view"],
        &["connections"],
        &["connections", "--json"],
        &["connections", "level", "c_00000000", "full"],
        &["connections", "revoke", "c_00000000"],
    ];
    for words in refused {
        let (code, out, err) = cli(&space, words);
        assert_eq!((code, out.as_str()), (1, ""), "{words:?}");
        assert!(
            err.contains("unsupported")
                && err.contains("main computer")
                && err.contains("https://main.example.ts.net"),
            "{words:?}: {err}"
        );
    }
    assert!(!space.data_dir().join("connections.json").exists(), "nothing was created");

    // Its entrance does not listen at all.
    eventually("the service to say that the entrance stays closed", || {
        service.log().contains("the remote MCP entrance stays closed").then_some(())
    });
    assert_eq!(inside(&space, "remote", json!({}))["result"]["listening"], Value::Null);
    // The tools themselves work on a joined computer as on any other.
    assert_eq!(cli_json(&space, &["overview"]).0, 0);

    // With Korean chosen, the command line says the refusal in Korean.
    write_settings(
        &space,
        &settings(
            "language = \"ko\"\nrole = \"member\"\nhost = \"studio\"\nmain_address = \"https://main.example.ts.net\"\n",
        ),
    );
    for words in refused {
        let (code, out, err) = cli(&space, words);
        assert_eq!((code, out.as_str()), (1, ""), "{words:?}");
        assert!(
            err.contains(
                "unsupported: 이 컴퓨터는 대표 컴퓨터(https://main.example.ts.net)에 합류해 있습니다."
            ),
            "{words:?}: {err}"
        );
    }
}

#[test]
fn an_app_of_the_revision_with_an_initialize_handshake_connects_too() {
    let (space, _service, http) = service_with(&settings(""));
    let (_, key) = new_key(&space, "older app", "view");
    let bearer = format!("Bearer {key}");
    let post = |body: Value, version: Option<&str>| {
        let mut headers = vec![
            ("Content-Type", "application/json"),
            ("Accept", "application/json, text/event-stream"),
            ("Authorization", bearer.as_str()),
        ];
        if let Some(version) = version {
            headers.push(("MCP-Protocol-Version", version));
        }
        http.request("POST", "/", &headers, body.to_string().as_bytes())
    };
    let greeting = post(
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18",
            "capabilities": {}, "clientInfo": {"name": "older-app", "version": "1"}}}),
        None,
    );
    assert_eq!(greeting.status, 200, "{}", greeting.text());
    assert_eq!(greeting.json()["result"]["serverInfo"]["name"], "tenawa", "{}", greeting.text());
    assert_eq!(greeting.json()["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(greeting.header("mcp-session-id"), None, "nothing is kept between two requests");
    let ready = post(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), Some("2025-06-18"));
    assert_eq!(ready.status, 202, "{}", ready.text());

    let listed = post(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}), Some("2025-06-18"));
    assert_eq!(listed.status, 200, "{}", listed.text());
    let listed = listed.json();
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"overview") && !names.contains(&"say"), "{names:?}");
    let called = post(
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "overview", "arguments": {}}}),
        Some("2025-06-18"),
    );
    assert_eq!(called.status, 200, "{}", called.text());
    assert!(called.json()["result"]["structuredContent"]["sessions"].is_array(), "{}", called.text());

    // Without the key the handshake itself is refused.
    let refused = http.request(
        "POST",
        "/",
        &[("Content-Type", "application/json"), ("Accept", "application/json, text/event-stream")],
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18",
            "capabilities": {}, "clientInfo": {"name": "older-app", "version": "1"}}})
        .to_string()
        .as_bytes(),
    );
    assert_eq!(refused.status, 401);
    // The MCP address takes POST only.
    let get =
        http.request("GET", "/", &[("Accept", "text/event-stream"), ("Authorization", bearer.as_str())], b"");
    assert_eq!(get.status, 405, "{}", get.text());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_on_a_sessions_screen_does_not_reach_a_view_connection() {
    let (space, _service, http) = service_with(&settings(""));
    // Somebody issues a `full` key in a terminal: it is on that screen now.
    let (_, full_key) = new_key(&space, "admin", "full");
    let script = format!("echo issued {full_key} today; exec cat");
    let terminal = engine(&space)
        .run(&program(&space, "ops", &["/bin/sh", "-c", &script]))
        .await
        .unwrap()
        .address
        .clone();

    let (_, view_key) = new_key(&space, "reader", "view");
    let mcp = Mcp::new(&http, &view_key);
    let seen = eventually("the screen to show the line", || {
        let (failed, look) = mcp.call("look", json!({"id": terminal}));
        assert!(!failed, "{look}");
        let screen = look["screen"].as_str().unwrap().to_string();
        screen.contains("issued").then_some(look)
    });
    let text = seen.to_string();
    assert!(
        !text.contains(&full_key) && !text.contains(&full_key[4..]),
        "the key reached a view connection: {text}"
    );
    assert!(seen["screen"].as_str().unwrap().contains("issued [redacted] today"), "{seen}");
    // On the computer itself the screen is what it is.
    let (_, inside_look) = cli_json(&space, &["look", "--id", &terminal]);
    assert!(inside_look["screen"].as_str().unwrap().contains(&full_key), "{inside_look}");
}

#[test]
fn a_name_that_a_connection_has_is_not_given_to_a_second_key() {
    let (space, _service, _http) = service_with(&settings(""));
    new_key(&space, "night bot", "view");
    let (code, out, err) = cli(&space, &["keys", "new", "--name", "night bot", "--level", "full"]);
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(err.contains("invalid_input") && err.contains("night bot") && err.contains("already"), "{err}");
    // Blanks around it make no other name.
    assert_eq!(cli(&space, &["keys", "new", "--name", "  night   bot ", "--level", "full"]).0, 1);
    assert_eq!(connections(&space).len(), 1);
    // Another name is fine, and so is the old one once its connection is gone.
    new_key(&space, "Night Bot", "view");
    let id = connections(&space)[0]["id"].as_str().unwrap().to_string();
    assert_eq!(cli(&space, &["connections", "revoke", &id]).0, 0);
    new_key(&space, "night bot", "full");
}

/// Whether anything listens at `address`.
fn listens(address: SocketAddr) -> bool {
    TcpStream::connect_timeout(&address, Duration::from_secs(2)).is_ok()
}

#[test]
fn the_entrance_closes_and_opens_while_the_service_runs() {
    let outside = "\n[outside]\naddress = \"https://tenawa.test\"\nmade_by = \"manual\"\n";
    let open = format!("[remote]\nport = 0\n{outside}");
    let space = EngineSpace::start().unwrap();
    write_settings(&space, &open);
    let service = Service::start(&space);
    let (_, key) = new_key(&space, "bot", "view");
    let works = |address: SocketAddr| {
        let http = Http::through_tunnel(address);
        Mcp::new(&http, &key).send("tools/list", json!({}), None).status
    };
    let first = entrance(&space);
    assert_eq!(works(first), 200);
    let closed = || inside(&space, "remote", json!({}))["result"]["listening"].is_null();

    // The computer joins a main computer: no outside connection any more.
    write_settings(
        &space,
        &format!("role = \"member\"\nmain_address = \"https://main.example.ts.net\"\n{open}"),
    );
    eventually("the entrance to close on a joined computer", || (closed() && !listens(first)).then_some(()));
    service.wait_for_log("this computer is joined to a main computer");

    // It is the main computer again: the entrance opens by itself.
    write_settings(&space, &open);
    let second = entrance(&space);
    assert_eq!(works(second), 200, "the key works again");

    // Switched off in the settings, and on again.
    write_settings(&space, &format!("[remote]\nport = 0\nenabled = false\n{outside}"));
    eventually("the entrance to close when it is switched off", || {
        (closed() && !listens(second)).then_some(())
    });
    service.wait_for_log("`remote.enabled` is false");
    write_settings(&space, &format!("[remote]\nport = 0\nenabled = true\n{outside}"));
    assert_eq!(works(entrance(&space)), 200);
}
