#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The read tools over several computers. This crate knows one computer;
//! these tests plug in a stand-in for the layer that joins several, to show
//! that the tools need no rewriting for it.

mod common;
mod watch_support;

use common::{Bench, HOST, START, at, cli, screen_token, viewer};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tenawa_core::{ErrorCode, Level, ToolError, ToolResult};
use tenawa_session::{Audience, ForegroundInput, HostContext, StatusInput, TerminalInput, build_sessions};
use tenawa_store::{AlertKind, EndedHidden, Mark, NewAlert, NewConnection};
use tenawa_tools::{
    BoxFuture, Caller, ComputerSessions, Computers, Dispatcher, HiddenSessions, MAX_WITHHELD, ThisComputer,
    ThisComputerOnly, builtin_tools,
};
use watch_support::calling_on;

/// One call handed over to another computer.
#[derive(Debug, Clone, PartialEq)]
struct Handed {
    host: String,
    caller: String,
    tool: String,
    input: Value,
}

/// Three computers: `studio` (this one, with the in-memory engine), `mb`
/// (answers with fixed sessions) and `air` (known, but not reachable).
struct Fleet {
    this: Arc<ThisComputer>,
    mb_hidden: BTreeSet<String>,
    /// The sessions of `mb` that ended hidden, as `mb` says them.
    mb_ended: Mutex<Vec<EndedHidden>>,
    handed: Mutex<Vec<Handed>>,
    /// Which `host` each question for sessions named.
    asked: Mutex<Vec<Option<String>>>,
    /// When set: `mb` fails with this instead of answering.
    mb_failure: Mutex<Option<ToolError>>,
    /// When set: `mb` cannot say right now which of its sessions are hidden.
    mb_cannot_tell: Mutex<bool>,
    /// When set: this computer is joined to a main one that answers so.
    main: Mutex<Option<ToolResult>>,
}

fn remote_agent(address: &str, name: &str, state: &str) -> TerminalInput {
    TerminalInput {
        address: address.to_string(),
        name: Some(name.to_string()),
        title: format!("{name} on mb"),
        cwd: "/mb/work".to_string(),
        status: Some(StatusInput { state: state.to_string(), kind: None, msg: String::new() }),
        foreground: Some(ForegroundInput {
            name: "claude".to_string(),
            argv: vec!["claude".to_string()],
            cwd: "/mb/work".to_string(),
        }),
        ..TerminalInput::default()
    }
}

fn unavailable() -> ToolError {
    ToolError::new(ErrorCode::HostUnavailable, "air is asleep or switched off.")
}

impl Fleet {
    fn mb_sessions(&self, audience: Audience) -> ComputerSessions {
        let marks =
            HostContext { host: "mb".to_string(), hidden: self.mb_hidden.clone(), ..HostContext::default() };
        let terminals = [
            remote_agent("t1", "remote-agent", "blocked"),
            remote_agent("t2", "remote-secret", "error"),
            remote_agent("t3", "remote-done", "done"),
        ];
        let agents = |_: &str, _: &[String]| Some("claude".to_string());
        // Rows of another computer carry `<host>/<address>`; only this
        // computer's own ids are bare.
        let mut sessions = build_sessions(&marks, &terminals, &agents, audience);
        for row in &mut sessions.rows {
            row.id = row.qualified_id();
        }
        // And one session of it that has finished.
        sessions.exited.push(tenawa_session::ExitedSession {
            id: "mb/t9".to_string(),
            host: "mb".to_string(),
            name: Some("remote-old".to_string()),
        });
        ComputerSessions { host: "mb".to_string(), sessions: Ok(sessions) }
    }

    fn handed(&self) -> Vec<Handed> {
        self.handed.lock().unwrap().clone()
    }
}

impl Computers for Fleet {
    fn this_host(&self) -> &str {
        self.this.host()
    }

    fn hosts(&self) -> Vec<String> {
        vec![HOST.to_string(), "mb".to_string(), "air".to_string()]
    }

    fn sessions<'a>(
        &'a self,
        audience: Audience,
        host: Option<&'a str>,
    ) -> BoxFuture<'a, Vec<ComputerSessions>> {
        Box::pin(async move {
            self.asked.lock().unwrap().push(host.map(str::to_string));
            let mut answers = Vec::new();
            if host.is_none_or(|host| host == HOST) {
                answers.push(ComputerSessions {
                    host: HOST.to_string(),
                    sessions: self.this.sessions(audience).await,
                });
            }
            if host.is_none_or(|host| host == "mb") {
                answers.push(match self.mb_failure.lock().unwrap().clone() {
                    Some(failure) => ComputerSessions { host: "mb".to_string(), sessions: Err(failure) },
                    None => self.mb_sessions(audience),
                });
            }
            if host.is_none_or(|host| host == "air") {
                answers.push(ComputerSessions { host: "air".to_string(), sessions: Err(unavailable()) });
            }
            answers
        })
    }

    fn hidden(&self) -> BoxFuture<'_, ToolResult<HiddenSessions>> {
        Box::pin(async move {
            let mut hidden = HiddenSessions::new();
            hidden.add_now(HOST, self.this.hidden()?);
            if *self.mb_cannot_tell.lock().unwrap() {
                hidden.add_all("mb");
            } else {
                hidden.add("mb", self.mb_hidden.clone());
                hidden.add_ended("mb", self.mb_ended.lock().unwrap().clone());
            }
            Ok(hidden)
        })
    }

    fn is_joined(&self) -> bool {
        self.main.lock().unwrap().is_some()
    }

    fn on_main<'a>(
        &'a self,
        caller: &'a Caller,
        tool: &'a str,
        input: Value,
    ) -> Option<BoxFuture<'a, ToolResult>> {
        let answer = self.main.lock().unwrap().clone()?;
        self.handed.lock().unwrap().push(Handed {
            host: "(main)".to_string(),
            caller: caller.name().to_string(),
            tool: tool.to_string(),
            input,
        });
        Some(Box::pin(async move { answer }))
    }

    fn unknown_host(&self, host: &str) -> ToolError {
        match self.main.lock().unwrap().as_ref() {
            Some(Err(unreachable)) => unreachable.clone(),
            _ => ToolError::new(ErrorCode::HostUnknown, format!("No computer is named \"{host}\".")),
        }
    }

    fn run<'a>(
        &'a self,
        host: &'a str,
        caller: &'a Caller,
        tool: &'a str,
        input: Value,
    ) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            self.handed.lock().unwrap().push(Handed {
                host: host.to_string(),
                caller: caller.name().to_string(),
                tool: tool.to_string(),
                input: input.clone(),
            });
            match (host, tool) {
                ("mb", "look") => Ok(json!({"id": input["id"], "host": "mb", "screen": "the screen on mb",
                    "screen_token": screen_token("the screen on mb"), "lines_asked": input["lines"]})),
                ("mb", "mute") => Ok(json!({"id": input["id"], "host": "mb", "muted": input["on"]})),
                ("mb", "engine_functions") => {
                    Ok(json!({"host": "mb", "functions": [{"function": "from.mb"}]}))
                }
                ("air", _) => Err(unavailable()),
                _ => Err(ToolError::new(
                    ErrorCode::Internal,
                    format!("unexpected hand-over of {tool} to {host}"),
                )),
            }
        })
    }
}

#[tokio::test]
async fn a_tenawa_that_knows_one_computer_answers_for_that_one_only() {
    let bench = Bench::new();
    let address = bench.agent("local-agent", Some("working"));
    bench.store.set_mark(Mark::Hidden, &address).unwrap();
    let only = ThisComputerOnly(bench.context.this_computer().clone());
    assert_eq!((only.this_host(), only.hosts()), (HOST, vec![HOST.to_string()]));

    for asked in [None, Some(HOST)] {
        let answers = only.sessions(Audience::Inside, asked).await;
        assert_eq!(answers.len(), 1, "{asked:?}");
        assert_eq!(answers[0].host, HOST);
        assert_eq!(answers[0].sessions.as_ref().unwrap().rows.len(), 1);
    }
    assert!(
        only.sessions(Audience::Inside, Some("mb")).await.is_empty(),
        "no entry for a name it does not know"
    );
    assert!(only.sessions(Audience::Outside, None).await[0].sessions.as_ref().unwrap().rows.is_empty());

    let hidden = only.hidden().await.unwrap();
    assert!(hidden.hides(Some(HOST), &address) && !hidden.hides(Some(HOST), "t99"));

    let elsewhere = only.run("mb", &cli(), "look", json!({"id": "t1"})).await.unwrap_err();
    assert_eq!(elsewhere.code, ErrorCode::HostUnknown);
    let itself = only.run(HOST, &cli(), "look", json!({"id": "t1"})).await.unwrap_err();
    assert_eq!(itself.code, ErrorCode::Internal, "a tool never hands a call over to its own computer");
}

/// A bench whose dispatcher reaches the three computers.
fn fleet() -> (Bench, Arc<Fleet>, Dispatcher) {
    let bench = Bench::new();
    let fleet = Arc::new(Fleet {
        this: bench.context.this_computer().clone(),
        mb_hidden: BTreeSet::from(["t2".to_string()]),
        mb_ended: Mutex::new(Vec::new()),
        handed: Mutex::new(Vec::new()),
        asked: Mutex::new(Vec::new()),
        mb_failure: Mutex::new(None),
        mb_cannot_tell: Mutex::new(false),
        main: Mutex::new(None),
    });
    let context = bench.context.clone().with_computers(fleet.clone());
    let dispatcher = Dispatcher::new(context, builtin_tools([]).unwrap());
    (bench, fleet, dispatcher)
}

/// The ids of rows, as the caller is given them.
fn ids(rows: &Value) -> Vec<String> {
    rows.as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn overview_gathers_every_computer_and_says_which_one_did_not_answer() {
    let (bench, _fleet, dispatcher) = fleet();
    let local = bench.agent("local-agent", Some("working"));

    let result = dispatcher.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(
        result["hosts"],
        json!([
            {"host": HOST, "connected": true},
            {"host": "mb", "connected": true},
            {"host": "air", "connected": false, "message": "air is asleep or switched off."}
        ])
    );
    // This computer's own id is bare; the other computer's carry its name.
    assert_eq!(ids(&result["sessions"]), [local.clone(), "mb/t1".into(), "mb/t2".into(), "mb/t3".into()]);
    assert_eq!(result["sessions"][1]["host"], "mb");
    assert_eq!(
        result["counts"],
        json!({"working": 1, "blocked": 1, "error": 1, "done": 1, "idle": 0, "unknown": 0, "none": 0})
    );

    // An outside caller: each computer left its hidden sessions out.
    let outside = dispatcher.call(&viewer(), "overview", json!({})).await.unwrap();
    assert_eq!(ids(&outside["sessions"]), [local, "mb/t1".into(), "mb/t3".into()]);
}

#[tokio::test]
async fn overview_of_one_computer_asks_only_that_one() {
    let (bench, _fleet, dispatcher) = fleet();
    bench.agent("local-agent", Some("working"));

    let mb = dispatcher.call(&cli(), "overview", json!({"host": "mb"})).await.unwrap();
    assert_eq!(mb["hosts"], json!([{"host": "mb", "connected": true}]));
    assert_eq!(ids(&mb["sessions"]), ["mb/t1", "mb/t2", "mb/t3"]);
    assert_eq!(bench.last_line().host.as_deref(), Some("mb"));

    let air = dispatcher.call(&cli(), "overview", json!({"host": "air"})).await.unwrap_err();
    assert_eq!(
        (air.code, air.message.as_str()),
        (ErrorCode::HostUnavailable, "air is asleep or switched off.")
    );
    assert_eq!(bench.last_line().host.as_deref(), Some("air"));

    let nowhere = dispatcher.call(&cli(), "overview", json!({"host": "nowhere"})).await.unwrap_err();
    assert_eq!(nowhere.code, ErrorCode::HostUnknown);
}

#[tokio::test]
async fn when_this_computers_engine_is_down_the_others_still_answer() {
    let (bench, _fleet, dispatcher) = fleet();
    bench.engine.set_down(true);
    let result = dispatcher.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(result["hosts"][0]["host"], HOST);
    assert_eq!(result["hosts"][0]["connected"], false);
    assert!(result["hosts"][0]["message"].as_str().unwrap().contains("engine"));
    assert_eq!(ids(&result["sessions"]), ["mb/t1", "mb/t2", "mb/t3"]);
}

#[tokio::test]
async fn look_at_a_session_of_another_computer_is_handed_over_to_it() {
    let (bench, fleet, dispatcher) = fleet();
    bench.agent("local-agent", Some("working"));

    for (id, lines) in [("mb/t1", json!(80)), ("remote-agent", json!(80))] {
        let result = dispatcher.call(&viewer(), "look", json!({"id": id})).await.unwrap();
        assert_eq!((&result["host"], &result["screen"]), (&json!("mb"), &json!("the screen on mb")), "{id}");
        assert_eq!(result["lines_asked"], lines);
        let line = bench.last_line();
        assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some("mb"), Some("t1")));
    }
    let asked = dispatcher.call(&cli(), "look", json!({"id": "mb/t3", "lines": 5})).await.unwrap();
    assert_eq!(asked["lines_asked"], 5);

    let handed = fleet.handed();
    assert_eq!(handed.len(), 3);
    assert_eq!(
        handed[0],
        Handed {
            host: "mb".into(),
            caller: "viewer".into(),
            tool: "look".into(),
            input: json!({"id": "mb/t1", "lines": 80})
        }
    );
    assert_eq!(handed[2].caller, "cli");
    assert!(bench.engine.calls_of("terminal.read").is_empty(), "nothing was read on this computer");
}

#[tokio::test]
async fn a_bare_address_is_this_computers_own_and_another_computers_needs_its_host() {
    let (bench, fleet, dispatcher) = fleet();
    let local = bench.agent("local-agent", Some("working"));
    assert_eq!(local, "t1", "the same address as a session on mb");

    // Bare: this computer's session, with nothing ambiguous about it.
    for id in ["t1".to_string(), format!("{HOST}/t1")] {
        let here = dispatcher.call(&cli(), "look", json!({"id": id})).await.unwrap();
        assert_eq!((&here["host"], &here["name"]), (&json!(HOST), &json!("local-agent")), "{id}");
        assert_eq!(here["id"], "t1");
    }
    assert!(fleet.handed().is_empty(), "this computer's own session is read here");

    // With the host: the other computer's.
    let there = dispatcher.call(&cli(), "look", json!({"id": "mb/t1"})).await.unwrap();
    assert_eq!((&there["host"], &there["id"]), (&json!("mb"), &json!("mb/t1")));
    assert_eq!(fleet.handed().len(), 1);
}

#[tokio::test]
async fn an_id_that_names_this_computer_asks_no_other_computer() {
    let (bench, fleet, dispatcher) = fleet();
    let local = bench.agent("local-agent", Some("working"));
    fleet.asked.lock().unwrap().clear();
    dispatcher.call(&cli(), "look", json!({"id": format!("{HOST}/{local}")})).await.unwrap();
    assert_eq!(*fleet.asked.lock().unwrap(), [Some(HOST.to_string())], "only this computer was asked");
    // A name with a slash in it that starts like this computer is still found everywhere.
    fleet.asked.lock().unwrap().clear();
    let missing = dispatcher.call(&cli(), "look", json!({"id": format!("{HOST}/nobody")})).await.unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert_eq!(*fleet.asked.lock().unwrap(), [Some(HOST.to_string()), None]);
}

#[tokio::test]
async fn a_session_of_a_computer_that_does_not_answer_is_that_computers_error() {
    let (bench, _fleet, dispatcher) = fleet();
    bench.agent("local-agent", Some("working"));
    let named = dispatcher.call(&cli(), "look", json!({"id": "air/t9"})).await.unwrap_err();
    assert_eq!(named.code, ErrorCode::HostUnavailable);
    // Found nowhere among the computers that answered: it may live on the one that did not.
    let bare = dispatcher.call(&cli(), "look", json!({"id": "nobody"})).await.unwrap_err();
    assert_eq!(bare.code, ErrorCode::HostUnavailable);
    // A computer that answered and does not have it: not found.
    let known = dispatcher.call(&cli(), "look", json!({"id": "mb/t9"})).await.unwrap_err();
    assert_eq!(known.code, ErrorCode::NotFound);
    // A hidden session of another computer does not exist for an outside caller.
    let hidden = dispatcher.call(&viewer(), "look", json!({"id": "mb/t2"})).await.unwrap_err();
    assert_eq!(hidden.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn my_turn_covers_every_computer_and_gets_the_screens_where_the_sessions_live() {
    let (bench, fleet, dispatcher) = fleet();
    let local = bench.agent("local-agent", Some("blocked"));
    bench.engine.set_screen(&local, "the screen here");

    let result = dispatcher.call(&viewer(), "my_turn", json!({})).await.unwrap();
    assert_eq!(result["hosts"].as_array().unwrap().len(), 3);
    assert_eq!(ids(&result["waiting"]), [local, "mb/t1".to_string()]);
    assert_eq!(result["waiting"][0]["screen"], "the screen here");
    assert_eq!(result["waiting"][1]["screen"], "the screen on mb");
    assert_eq!(result["waiting"][1]["screen_token"], json!(screen_token("the screen on mb")));
    assert_eq!(result["waiting"][1]["name"], "remote-agent", "the row is the session's row");
    assert_eq!(ids(&result["finished"]), ["mb/t3"]);
    assert_eq!(
        fleet.handed(),
        [Handed {
            host: "mb".into(),
            caller: "viewer".into(),
            tool: "look".into(),
            input: json!({"id": "mb/t1", "lines": 40})
        }]
    );
}

#[tokio::test]
async fn engine_functions_of_another_computer_are_asked_there() {
    let (bench, fleet, dispatcher) = fleet();
    let there =
        dispatcher.call(&cli(), "engine_functions", json!({"host": "mb", "query": "from"})).await.unwrap();
    assert_eq!(there, json!({"host": "mb", "functions": [{"function": "from.mb"}]}));
    assert_eq!(
        fleet.handed(),
        [Handed {
            host: "mb".into(),
            caller: "cli".into(),
            tool: "engine_functions".into(),
            input: json!({"query": "from"})
        }]
    );
    assert_eq!(bench.last_line().host.as_deref(), Some("mb"));
    let asleep = dispatcher.call(&cli(), "engine_functions", json!({"host": "air"})).await.unwrap_err();
    assert_eq!(asleep.code, ErrorCode::HostUnavailable);
    // A name no computer has is refused here; nothing is handed over.
    let nowhere = dispatcher.call(&cli(), "engine_functions", json!({"host": "nowhere"})).await.unwrap_err();
    assert_eq!(nowhere.code, ErrorCode::HostUnknown);
    assert_eq!(bench.last_line().host, None);
    assert_eq!(fleet.handed().len(), 2);
    // Without a host: the computer that received the request.
    let here = dispatcher.call(&cli(), "engine_functions", json!({})).await.unwrap();
    assert_eq!(here["host"], HOST);
}

#[tokio::test]
async fn hidden_sessions_of_other_computers_stay_out_of_alerts_and_history() {
    let (bench, _fleet, dispatcher) = fleet();
    let local = bench.agent("local-agent", Some("blocked"));
    bench.store.set_mark(Mark::Hidden, &local).unwrap();
    for (host, id) in [("mb", "t1"), ("mb", "t2"), (HOST, local.as_str()), (HOST, "t2")] {
        bench
            .store
            .append_alert(NewAlert {
                at: at(START),
                kind: AlertKind::NeedsYou,
                wait_kind: None,
                id: id.to_string(),
                host: host.to_string(),
                name: None,
                title: None,
                msg: None,
                turn: None,
                reminder: false,
                after_restart: false,
            })
            .unwrap();
    }
    let result = dispatcher.call(&viewer(), "whats_new", json!({})).await.unwrap();
    let seen: Vec<String> = result["alerts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|alert| format!("{}/{}", alert["host"].as_str().unwrap(), alert["id"].as_str().unwrap()))
        .collect();
    assert_eq!(seen, ["mb/t1".to_string(), format!("{HOST}/t2")], "t2 is hidden on mb, not here");

    // A call that only reads is not shown to an outside caller whatever it
    // was aimed at: the calls here change something.
    dispatcher.call(&cli(), "mute", json!({"id": "mb/t2", "on": true})).await.unwrap();
    dispatcher.call(&cli(), "mute", json!({"id": "mb/t1", "on": true})).await.unwrap();
    let history = dispatcher.call(&viewer(), "history", json!({"tool": "mute"})).await.unwrap();
    assert_eq!(history["count"], 1);
    assert_eq!(
        (&history["entries"][0]["host"], &history["entries"][0]["session"]),
        (&json!("mb"), &json!("t1"))
    );
}

#[tokio::test]
async fn an_outside_caller_is_told_nothing_of_another_computers_internal_failure() {
    let (bench, fleet, dispatcher) = fleet();
    bench.agent("local-agent", Some("working"));
    let detail = "tenawa could not use its own files: /Users/someone/.local/share/tenawa/marks.json.";
    *fleet.mb_failure.lock().unwrap() = Some(ToolError::new(ErrorCode::Internal, detail));

    let inside = dispatcher.call(&cli(), "overview", json!({})).await.unwrap();
    assert_eq!(inside["hosts"][1], json!({"host": "mb", "connected": false, "message": detail}));

    let outside = dispatcher.call(&viewer(), "overview", json!({})).await.unwrap();
    let line = &outside["hosts"][1];
    assert_eq!((&line["host"], &line["connected"]), (&json!("mb"), &json!(false)));
    let message = line["message"].as_str().unwrap();
    assert!(!message.contains("/Users") && !message.contains("marks.json"), "{message}");
    assert!(message.contains("failed on its own side"), "{message}");
    // Asked for alone, the same holds for the error itself.
    let alone = dispatcher.call(&viewer(), "overview", json!({"host": "mb"})).await.unwrap_err();
    assert_eq!(alone.code, ErrorCode::Internal);
    assert!(!alone.message.contains("/Users"), "{}", alone.message);
    // A failure that is no `internal` one keeps its own words.
    let asleep = &outside["hosts"][2];
    assert_eq!(asleep["message"], "air is asleep or switched off.");
}

#[tokio::test]
async fn on_a_joined_computer_the_alerts_are_fetched_from_the_main_one() {
    let (bench, fleet, dispatcher) = fleet();
    bench
        .store
        .append_alert(NewAlert {
            at: at(START),
            kind: AlertKind::NeedsYou,
            wait_kind: None,
            id: "t1".to_string(),
            host: HOST.to_string(),
            name: None,
            title: None,
            msg: None,
            turn: None,
            reminder: false,
            after_restart: false,
        })
        .unwrap();
    // Not joined: this computer's own ledger answers.
    let own = dispatcher.call(&cli(), "whats_new", json!({})).await.unwrap();
    assert_eq!(own["alerts"].as_array().unwrap().len(), 1);
    assert!(fleet.handed().is_empty());

    // Joined: the main computer answers, whatever this computer's files hold.
    *fleet.main.lock().unwrap() = Some(Ok(json!({"alerts": [], "cursor": 41})));
    let asked = dispatcher.call(&cli(), "whats_new", json!({"cursor": 40, "limit": 5})).await.unwrap();
    assert_eq!(asked, json!({"alerts": [], "cursor": 41}));
    assert_eq!(
        fleet.handed(),
        [Handed {
            host: "(main)".into(),
            caller: "cli".into(),
            tool: "whats_new".into(),
            input: json!({"cursor": 40, "limit": 5})
        }]
    );

    // The main computer cannot be reached: that, and nothing of this computer's own.
    let unreachable = ToolError::new(ErrorCode::MainUnreachable, "The main computer cannot be reached.");
    *fleet.main.lock().unwrap() = Some(Err(unreachable));
    let refused = dispatcher.call(&cli(), "whats_new", json!({})).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::MainUnreachable);
}

#[tokio::test]
async fn a_host_nobody_can_vouch_for_is_what_the_computers_say_it_is() {
    let (bench, fleet, dispatcher) = fleet();
    bench.agent("local-agent", Some("working"));
    let unreachable = ToolError::new(ErrorCode::MainUnreachable, "The main computer cannot be reached.");
    *fleet.main.lock().unwrap() = Some(Err(unreachable.clone()));
    *fleet.mb_failure.lock().unwrap() = Some(unreachable);

    // A name this computer does not know may be a computer the main one knows.
    for (tool, input) in [
        ("overview", json!({"host": "nowhere"})),
        ("engine_functions", json!({"host": "nowhere"})),
        ("look", json!({"id": "nowhere/t1"})),
    ] {
        let error = dispatcher.call(&cli(), tool, input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::MainUnreachable, "{tool}");
    }
    // Its own sessions it still handles.
    let own = dispatcher.call(&cli(), "look", json!({"id": "local-agent"})).await.unwrap();
    assert_eq!(own["host"], HOST);
}

#[tokio::test]
async fn a_computers_name_in_an_id_means_the_same_computer_in_any_letter_case() {
    let (bench, fleet, dispatcher) = fleet();
    let local = bench.agent("local-agent", Some("working"));

    // This computer, typed differently: its own session, asked of nobody else.
    for id in [format!("STUDIO/{local}"), format!("Studio/{local}")] {
        fleet.asked.lock().unwrap().clear();
        let here = dispatcher.call(&cli(), "look", json!({"id": id})).await.unwrap();
        assert_eq!((&here["host"], &here["id"]), (&json!(HOST), &json!(local)), "{id}");
        assert_eq!(*fleet.asked.lock().unwrap(), [Some(HOST.to_string())], "{id}");
    }
    assert!(fleet.handed().is_empty());

    // Another computer, typed differently: handed to it under the name it is known by.
    for id in ["MB/t1", "Mb/t1"] {
        let there = dispatcher.call(&cli(), "look", json!({"id": id})).await.unwrap();
        assert_eq!(there["host"], "mb", "{id}");
        assert_eq!(fleet.handed().last().unwrap().input["id"], "mb/t1", "{id}");
        let line = bench.last_line();
        assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some("mb"), Some("t1")));
    }
    // A session of it that has finished is that session too: said as
    // finished, and written into the history under the computer's own name.
    for id in ["mb/t9", "MB/t9"] {
        let over = dispatcher.call(&cli(), "say", json!({"id": id, "text": "x"})).await.unwrap_err();
        assert_eq!(over.code, ErrorCode::NotRunning, "{id}");
        let line = bench.last_line();
        assert_eq!((line.host.as_deref(), line.session.as_deref()), (Some("mb"), Some("t9")), "{id}");
    }
    // A hidden session stays hidden however its computer's name is typed.
    let hidden = dispatcher.call(&viewer(), "look", json!({"id": "MB/t2"})).await.unwrap_err();
    assert_eq!(hidden.code, ErrorCode::NotFound);
    // A name no computer has in any letter case is still unknown.
    let nowhere = dispatcher.call(&cli(), "look", json!({"id": "Nowhere/t1"})).await.unwrap_err();
    assert_eq!(nowhere.code, ErrorCode::HostUnknown);
}

// ---- alerts of a computer that cannot be asked right now -------------------------

/// Write an alert about the session `id` of `host` into the ledger; its seq.
fn alert_about(bench: &Bench, host: &str, id: &str) -> u64 {
    let new = NewAlert {
        at: at(START),
        kind: AlertKind::NeedsYou,
        wait_kind: None,
        id: id.to_string(),
        host: host.to_string(),
        name: None,
        title: None,
        msg: None,
        turn: None,
        reminder: false,
        after_restart: false,
    };
    bench.store.append_alert(new).unwrap().seq
}

/// An outside connection that exists in the store, as the service admits it.
fn connection(bench: &Bench, name: &str) -> (Caller, String) {
    let new = NewConnection::Key { name: name.to_string(), level: Level::View };
    let (made, _) = bench.store.create_connection(new, at(START)).unwrap();
    (Caller::connection(name, Level::View).with_connection_id(made.id.clone()), made.id)
}

/// What `whats_new` answers `caller`: the seqs, and the cursor.
async fn news(dispatcher: &Dispatcher, caller: &Caller, input: Value) -> (Vec<u64>, u64) {
    let answer = dispatcher.call(caller, "whats_new", input).await.unwrap();
    let seqs = answer["alerts"].as_array().unwrap().iter().map(|alert| alert["seq"].as_u64().unwrap());
    (seqs.collect(), answer["cursor"].as_u64().unwrap())
}

#[tokio::test]
async fn an_alert_nobody_could_judge_is_not_shown_then_and_not_lost() {
    let (bench, fleet, dispatcher) = fleet();
    let (bot, _) = connection(&bench, "bot");
    let withheld = dispatcher.context().withheld();
    let waits = alert_about(&bench, "mb", "t1");
    assert_eq!(waits, 1);

    // `mb` cannot say right now which of its sessions are hidden.
    *fleet.mb_cannot_tell.lock().unwrap() = true;
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 0})).await, (vec![], 1), "not shown, and looked at");
    assert_eq!(withheld.count(&bot), 1);
    // An inside caller is shown it all along, and nothing is kept for one.
    assert_eq!(news(&dispatcher, &cli(), json!({"cursor": 0})).await, (vec![1], 1));
    assert_eq!(withheld.count(&cli()), 0);
    // Still nobody can tell: still not shown, still remembered.
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 1})).await, (vec![], 1));
    assert_eq!(withheld.count(&bot), 1);

    // It can say again, and the session is not hidden: the alert comes now,
    // below the cursor, once.
    *fleet.mb_cannot_tell.lock().unwrap() = false;
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 1})).await, (vec![1], 1));
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 1})).await, (vec![], 1), "not a second time");
    assert_eq!(withheld.count(&bot), 0);
}

#[tokio::test]
async fn a_withheld_alert_that_was_handed_out_comes_back_when_its_receipt_is_dropped_without_the_answer_given()
 {
    let (bench, fleet, dispatcher) = fleet();
    let (bot, _) = connection(&bench, "bot");
    let withheld = dispatcher.context().withheld();
    let seq = alert_about(&bench, "mb", "t1");

    // Nobody could tell: remembered. Then `mb` can say that the session is not hidden.
    *fleet.mb_cannot_tell.lock().unwrap() = true;
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 0})).await, (vec![], seq));
    assert_eq!(withheld.count(&bot), 1);
    *fleet.mb_cannot_tell.lock().unwrap() = false;

    // The call that can judge it puts it into its answer. The receipt holds it: it is not in the
    // memory (a call of the connection that comes meanwhile with the current cursor shows nothing; one
    // that asks with an older cursor is not looked at here).
    let (answer, receipt) = dispatcher.call_with_receipt(&bot, "whats_new", json!({"cursor": seq})).await;
    assert_eq!(answer.unwrap()["alerts"][0]["seq"], seq);
    assert_eq!(receipt.alerts().iter().map(|alert| alert.seq).collect::<Vec<_>>(), [seq]);
    assert_eq!(withheld.count(&bot), 0);
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": seq})).await, (vec![], seq));

    // The answer did not reach the caller: the receipt is dropped without "given". The alert is
    // remembered again, and the same cursor shows it.
    drop(receipt);
    assert_eq!(withheld.count(&bot), 1);
    let (answer, receipt) = dispatcher.call_with_receipt(&bot, "whats_new", json!({"cursor": seq})).await;
    assert_eq!(answer.unwrap()["alerts"][0]["seq"], seq);

    // This time the answer was given: the alert is forgotten and does not come again.
    receipt.given();
    assert_eq!(withheld.count(&bot), 0);
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": seq})).await, (vec![], seq));
    assert_eq!(withheld.count(&bot), 0);
}

#[tokio::test]
async fn a_caller_that_carries_no_connection_id_is_remembered_under_its_name() {
    let (bench, fleet, dispatcher) = fleet();
    // Another connection exists; the caller here is none the store knows.
    let (other, _) = connection(&bench, "other");
    alert_about(&bench, "mb", "t1");
    *fleet.mb_cannot_tell.lock().unwrap() = true;
    assert_eq!(news(&dispatcher, &viewer(), json!({"cursor": 0})).await, (vec![], 1));
    assert_eq!(news(&dispatcher, &other, json!({"cursor": 0})).await, (vec![], 1));
    assert_eq!(
        dispatcher.context().withheld().count(&viewer()),
        1,
        "not dropped as a connection that is gone"
    );
    *fleet.mb_cannot_tell.lock().unwrap() = false;
    assert_eq!(news(&dispatcher, &viewer(), json!({"cursor": 1})).await, (vec![1], 1));
}

#[tokio::test]
async fn an_alert_of_a_session_that_turns_out_hidden_is_never_shown() {
    let (bench, fleet, dispatcher) = fleet();
    let (bot, _) = connection(&bench, "bot");
    // `t2` is hidden on `mb`; nobody can tell while `mb` cannot say so.
    alert_about(&bench, "mb", "t2");
    *fleet.mb_cannot_tell.lock().unwrap() = true;
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 0})).await, (vec![], 1));
    assert_eq!(dispatcher.context().withheld().count(&bot), 1);
    *fleet.mb_cannot_tell.lock().unwrap() = false;
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 1})).await, (vec![], 1));
    assert_eq!(dispatcher.context().withheld().count(&bot), 0, "forgotten for good");
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 0})).await, (vec![], 1));
}

#[tokio::test]
async fn an_alert_of_a_session_that_ended_hidden_meanwhile_is_not_given_back() {
    let (bench, fleet, dispatcher) = fleet();
    let (bot, _) = connection(&bench, "bot");
    // Two alerts about sessions of `mb`, born at the start. Nobody can tell
    // while `mb` cannot be asked: both wait for this connection.
    alert_about(&bench, "mb", "t1");
    alert_about(&bench, "mb", "t3");
    *fleet.mb_cannot_tell.lock().unwrap() = true;
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 0})).await, (vec![], 2));
    assert_eq!(dispatcher.context().withheld().count(&bot), 2);
    // `mb` can be asked again. Its `t1` was hidden and has ended since: its
    // mark is gone, and `mb` says that it ended hidden, a minute after the
    // alert was born.
    let ended = EndedHidden::new("t1", at("2026-03-01T10:01:00Z"));
    *fleet.mb_ended.lock().unwrap() = vec![ended];
    *fleet.mb_cannot_tell.lock().unwrap() = false;
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 2})).await, (vec![2], 2), "only the other one");
    assert_eq!(dispatcher.context().withheld().count(&bot), 0, "forgotten for good");
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 0})).await, (vec![2], 2));
    assert_eq!(news(&dispatcher, &cli(), json!({"cursor": 0})).await, (vec![1, 2], 2));
}

#[tokio::test]
async fn what_another_computer_says_ended_hidden_stays_out_of_the_history_of_this_one() {
    let (bench, fleet, dispatcher) = fleet();
    dispatcher.call(&cli(), "mute", json!({"id": "mb/t1", "on": true})).await.unwrap();
    dispatcher.call(&cli(), "mute", json!({"id": "mb/t3", "on": true})).await.unwrap();
    let aimed_at = |caller: Caller| {
        let dispatcher = dispatcher.clone();
        async move {
            let history = dispatcher.call(&caller, "history", json!({"tool": "mute"})).await.unwrap();
            let entries = history["entries"].as_array().unwrap().clone();
            let aim = |entry: &Value| {
                format!("{}/{}", entry["host"].as_str().unwrap(), entry["session"].as_str().unwrap())
            };
            entries.iter().map(aim).collect::<Vec<String>>()
        }
    };
    assert_eq!(aimed_at(viewer()).await, ["mb/t3", "mb/t1"]);
    // `t1` of `mb` ended hidden at this moment; this computer's own `t1`
    // (there is none) and the other sessions of `mb` have nothing to do with it.
    let mut ended = EndedHidden::new("t1", at(START));
    *fleet.mb_ended.lock().unwrap() = vec![ended.clone()];
    assert_eq!(aimed_at(viewer()).await, ["mb/t3"]);
    assert_eq!(aimed_at(cli()).await, ["mb/t3", "mb/t1"], "an inside caller reads everything");
    // `mb` says that another session was made under the address a second
    // later: a call aimed at it from then on is about that one.
    bench.clock.advance(std::time::Duration::from_secs(1));
    ended.taken_at = Some(at("2026-03-01T10:00:01Z"));
    *fleet.mb_ended.lock().unwrap() = vec![ended];
    dispatcher.call(&cli(), "mute", json!({"id": "mb/t1", "on": true})).await.unwrap();
    assert_eq!(aimed_at(viewer()).await, ["mb/t1", "mb/t3"]);
}

#[tokio::test]
async fn an_alert_that_was_remembered_is_not_shown_twice_by_a_caller_that_reads_the_newest() {
    let (bench, fleet, dispatcher) = fleet();
    let (bot, _) = connection(&bench, "bot");
    alert_about(&bench, "mb", "t1");
    *fleet.mb_cannot_tell.lock().unwrap() = true;
    assert_eq!(news(&dispatcher, &bot, json!({})).await, (vec![], 1));
    *fleet.mb_cannot_tell.lock().unwrap() = false;
    // Without a cursor the newest are read again: it is among them, once.
    assert_eq!(news(&dispatcher, &bot, json!({})).await, (vec![1], 1));
}

#[tokio::test]
async fn remembered_alerts_come_first_and_count_within_the_limit() {
    let (bench, fleet, dispatcher) = fleet();
    let (bot, _) = connection(&bench, "bot");
    for _ in 0..3 {
        alert_about(&bench, "mb", "t1");
    }
    *fleet.mb_cannot_tell.lock().unwrap() = true;
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 0})).await, (vec![], 3));
    *fleet.mb_cannot_tell.lock().unwrap() = false;
    // Two more, of this computer.
    alert_about(&bench, HOST, "t7");
    alert_about(&bench, HOST, "t7");

    let two = json!({"cursor": 3, "limit": 2});
    // The oldest two of what was remembered; nothing after the cursor was looked at.
    assert_eq!(news(&dispatcher, &bot, two).await, (vec![1, 2], 3));
    assert_eq!(dispatcher.context().withheld().count(&bot), 1, "what did not fit stays remembered");
    // The last one of them, then what follows the cursor.
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 3, "limit": 2})).await, (vec![3, 4], 4));
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 4, "limit": 2})).await, (vec![5], 5));
}

#[tokio::test]
async fn without_a_cursor_the_answers_cursor_does_not_pass_what_was_not_looked_at() {
    let (bench, fleet, dispatcher) = fleet();
    let (bot, _) = connection(&bench, "bot");
    alert_about(&bench, "mb", "t1");
    alert_about(&bench, "mb", "t1");
    *fleet.mb_cannot_tell.lock().unwrap() = true;
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 0})).await, (vec![], 2));
    *fleet.mb_cannot_tell.lock().unwrap() = false;
    // One of this computer that the connection never fetched.
    alert_about(&bench, HOST, "t7");

    // The two remembered ones fill the answer: the third was not looked
    // at, and the cursor says from where to go on.
    assert_eq!(news(&dispatcher, &bot, json!({"limit": 2})).await, (vec![1, 2], 2));
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 2})).await, (vec![3], 3));

    // The same when nothing of what is new was among what was returned:
    // the cursor stops right before the first alert there was no room for.
    let (other, _) = connection(&bench, "other");
    *fleet.mb_cannot_tell.lock().unwrap() = true;
    assert_eq!(news(&dispatcher, &other, json!({"cursor": 0, "limit": 2})).await, (vec![], 2));
    *fleet.mb_cannot_tell.lock().unwrap() = false;
    alert_about(&bench, HOST, "t7");
    alert_about(&bench, HOST, "t7");
    assert_eq!(news(&dispatcher, &other, json!({"limit": 2})).await, (vec![1, 2], 3));
    assert_eq!(news(&dispatcher, &other, json!({"cursor": 3})).await, (vec![4, 5], 5));
    // With room for all of it, the cursor is the ledger's last, as ever.
    assert_eq!(news(&dispatcher, &other, json!({})).await.1, 5);
}

#[tokio::test]
async fn a_ledger_that_cannot_be_read_loses_nothing_that_was_remembered() {
    let (bench, fleet, dispatcher) = fleet();
    let (bot, _) = connection(&bench, "bot");
    alert_about(&bench, "mb", "t1");
    *fleet.mb_cannot_tell.lock().unwrap() = true;
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 0})).await, (vec![], 1));
    *fleet.mb_cannot_tell.lock().unwrap() = false;

    // The ledger cannot be read for a moment (something that is no file
    // stands in its place): the call fails, and what was remembered is
    // still remembered.
    let ledger = bench.store.data_dir().join("alerts.jsonl");
    let whole = std::fs::read(&ledger).unwrap();
    std::fs::remove_file(&ledger).unwrap();
    std::fs::create_dir(&ledger).unwrap();
    let failed = dispatcher.call(&bot, "whats_new", json!({"cursor": 1})).await.unwrap_err();
    assert_eq!(failed.code, ErrorCode::Internal);
    assert_eq!(dispatcher.context().withheld().count(&bot), 1, "not taken out for an answer that never came");
    std::fs::remove_dir(&ledger).unwrap();
    std::fs::write(&ledger, whole).unwrap();
    assert_eq!(news(&dispatcher, &bot, json!({"cursor": 1})).await, (vec![1], 1));
}

#[tokio::test]
async fn what_is_remembered_for_one_connection_is_bounded() {
    let (bench, fleet, dispatcher) = fleet();
    let (bot, _) = connection(&bench, "bot");
    let over = 5;
    for _ in 0..MAX_WITHHELD + over {
        alert_about(&bench, "mb", "t1");
    }
    *fleet.mb_cannot_tell.lock().unwrap() = true;
    let mut cursor = 0;
    // As many calls as it takes to look at every alert at 200 a call, and one more that sees
    // nothing new. A cursor that keeps moving makes the test fail instead of hang.
    let (mut ended, calls) = (false, (MAX_WITHHELD + over) / 200 + 2);
    for _ in 0..calls {
        let (shown, next) = news(&dispatcher, &bot, json!({"cursor": cursor, "limit": 200})).await;
        assert!(shown.is_empty());
        if next == cursor {
            ended = true;
            break;
        }
        cursor = next;
    }
    assert!(ended, "the cursor stops moving within {calls} calls");
    assert_eq!(cursor as usize, MAX_WITHHELD + over);
    assert_eq!(dispatcher.context().withheld().count(&bot), MAX_WITHHELD, "the newest, and no more");

    *fleet.mb_cannot_tell.lock().unwrap() = false;
    let mut came = Vec::new();
    // At 200 a call: what is remembered comes in that many calls, and one more shows nothing.
    // Alerts that keep coming back (a receipt that puts them back every time) make the test fail
    // instead of hang.
    let (mut ended, calls) = (false, MAX_WITHHELD / 200 + 2);
    for _ in 0..calls {
        let (shown, _) = news(&dispatcher, &bot, json!({"cursor": cursor, "limit": 200})).await;
        if shown.is_empty() {
            ended = true;
            break;
        }
        came.extend(shown);
    }
    assert!(ended, "nothing is shown any more within {calls} calls");
    let newest: Vec<u64> = (over as u64 + 1..=(MAX_WITHHELD + over) as u64).collect();
    assert_eq!(came, newest, "the oldest were given up, the rest came oldest first");
}

#[tokio::test]
async fn nothing_is_remembered_for_a_connection_that_is_gone() {
    let (bench, fleet, dispatcher) = fleet();
    let (bot, bot_id) = connection(&bench, "bot");
    let (other, _) = connection(&bench, "other");
    let withheld = dispatcher.context().withheld();
    alert_about(&bench, "mb", "t1");
    *fleet.mb_cannot_tell.lock().unwrap() = true;
    for caller in [&bot, &other] {
        assert_eq!(news(&dispatcher, caller, json!({"cursor": 0})).await, (vec![], 1));
        assert_eq!(withheld.count(caller), 1);
    }

    // `bot` is revoked. What was kept for it goes; what is kept for the other stays.
    assert!(bench.store.revoke_connection(&bot_id).unwrap());
    assert_eq!(news(&dispatcher, &other, json!({"cursor": 1})).await, (vec![], 1));
    assert_eq!((withheld.count(&bot), withheld.count(&other)), (0, 1));
    // A connection that is given the same name later is another connection.
    let (namesake, _) = connection(&bench, "bot");
    *fleet.mb_cannot_tell.lock().unwrap() = false;
    assert_eq!(news(&dispatcher, &namesake, json!({"cursor": 1})).await, (vec![], 1));
    assert_eq!(news(&dispatcher, &other, json!({"cursor": 1})).await, (vec![1], 1));
}

// ---- a `host` input names a computer in any letter case -------------------------

#[tokio::test]
async fn a_host_input_names_a_computer_in_any_letter_case() {
    let (bench, fleet, dispatcher) = fleet();
    bench.agent("local-agent", Some("working"));
    let as_stored = dispatcher.call(&cli(), "overview", json!({"host": "mb"})).await.unwrap();
    for host in ["MB", "Mb"] {
        let typed = dispatcher.call(&cli(), "overview", json!({"host": host})).await.unwrap();
        assert_eq!(typed, as_stored, "{host}");
        assert_eq!(typed["hosts"], json!([{"host": "mb", "connected": true}]), "{host}");
        assert_eq!(bench.last_line().host.as_deref(), Some("mb"), "the history has the stored spelling");
        // A call that is handed over is handed to the computer as it is known.
        let there = dispatcher.call(&cli(), "engine_functions", json!({"host": host})).await.unwrap();
        assert_eq!(there["host"], "mb", "{host}");
        assert_eq!(fleet.handed().last().unwrap().host, "mb", "{host}");
    }
    // This computer, typed differently, is this computer.
    for host in ["STUDIO", "Studio"] {
        let here = dispatcher.call(&cli(), "overview", json!({"host": host})).await.unwrap();
        assert_eq!(here["hosts"], json!([{"host": HOST, "connected": true}]), "{host}");
        let own = dispatcher.call(&cli(), "engine_functions", json!({"host": host})).await.unwrap();
        assert_eq!(own["host"], HOST, "{host}");
    }
    // A computer that cannot answer says the same however its name is typed.
    for host in ["air", "AIR", "Air"] {
        let asleep = dispatcher.call(&cli(), "overview", json!({"host": host})).await.unwrap_err();
        assert_eq!(asleep.code, ErrorCode::HostUnavailable, "{host}");
        let asleep = dispatcher.call(&cli(), "engine_functions", json!({"host": host})).await.unwrap_err();
        assert_eq!(asleep.code, ErrorCode::HostUnavailable, "{host}");
    }
    // A name no computer has in any letter case is unknown.
    for tool in ["overview", "engine_functions"] {
        let nowhere = dispatcher.call(&cli(), tool, json!({"host": "Nowhere"})).await.unwrap_err();
        assert_eq!(nowhere.code, ErrorCode::HostUnknown, "{tool}");
        assert!(nowhere.message.contains("Nowhere"), "{}", nowhere.message);
    }
}

// ---- keeping watch (`my_turn` with `wait`) over several computers

#[tokio::test(start_paused = true)]
async fn my_turn_wait_is_ended_by_a_session_of_another_computer_and_not_by_one_that_computer_hides() {
    let (_bench, _fleet, dispatcher) = fleet();
    // `mb` has a session that asks (`t1`) and one that fails (`t2`), which `mb` hides.
    let first =
        calling_on(dispatcher.clone(), cli(), "my_turn", json!({"wait": 30})).await.unwrap().0.unwrap();
    assert_eq!(ids(&first["woke"]), ["mb/t1"], "not `mb/t2`, which is hidden");
    assert_eq!(first["mark"].as_str().unwrap().matches('.').count(), 1);
    assert_eq!(ids(&first["waiting"]), ["mb/t1", "mb/t2"], "an inside caller is shown all that waits");

    let mark = first["mark"].as_str().unwrap();
    let (again, took) =
        calling_on(dispatcher.clone(), cli(), "my_turn", json!({"wait": 6, "after": mark})).await.unwrap();
    let again = again.unwrap();
    assert!(took >= Duration::from_secs(6), "{took:?}: nothing new, though a hidden session waits");
    assert_eq!(again["woke"], json!([]));
    assert_eq!(again["mark"], json!(mark));
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_goes_on_when_another_computer_cannot_be_asked_and_says_so_in_hosts() {
    let (_bench, fleet, dispatcher) = fleet();
    let first =
        calling_on(dispatcher.clone(), viewer(), "my_turn", json!({"wait": 30})).await.unwrap().0.unwrap();
    let mark = first["mark"].as_str().unwrap().to_string();

    let call = calling_on(dispatcher.clone(), viewer(), "my_turn", json!({"wait": 10, "after": mark}));
    tokio::time::sleep(Duration::from_secs(3)).await;
    *fleet.mb_failure.lock().unwrap() = Some(unavailable());
    let (result, took) = call.await.unwrap();
    let result = result.expect("a computer that cannot be asked is no failure of the call");
    assert!(took >= Duration::from_secs(10), "{took:?}");
    assert_eq!(result["woke"], json!([]));
    let hosts = result["hosts"].as_array().unwrap();
    let mb = hosts.iter().find(|line| line["host"] == "mb").unwrap();
    assert_eq!(mb["connected"], false, "{result}");
    assert_eq!(result["mark"], "m", "what cannot be asked is named by nothing");
}

/// This computer, which can say what is hidden to an inside caller but
/// not to an outside one.
struct CannotSayWhatIsHidden(ThisComputerOnly);

impl Computers for CannotSayWhatIsHidden {
    fn this_host(&self) -> &str {
        self.0.this_host()
    }

    fn hosts(&self) -> Vec<String> {
        self.0.hosts()
    }

    fn sessions<'a>(
        &'a self,
        audience: Audience,
        host: Option<&'a str>,
    ) -> BoxFuture<'a, Vec<ComputerSessions>> {
        Box::pin(async move {
            if audience == Audience::Outside {
                return vec![ComputerSessions { host: HOST.to_string(), sessions: Err(unavailable()) }];
            }
            self.0.sessions(audience, host).await
        })
    }

    fn hidden(&self) -> BoxFuture<'_, ToolResult<HiddenSessions>> {
        self.0.hidden()
    }

    fn run<'a>(
        &'a self,
        host: &'a str,
        caller: &'a Caller,
        tool: &'a str,
        input: Value,
    ) -> BoxFuture<'a, ToolResult> {
        self.0.run(host, caller, tool, input)
    }
}

#[tokio::test(start_paused = true)]
async fn my_turn_wait_is_not_ended_by_a_session_of_which_it_cannot_be_told_whether_it_is_hidden() {
    let bench = Bench::new();
    bench.agent("asking", Some("blocked"));
    let computers = Arc::new(CannotSayWhatIsHidden(ThisComputerOnly(bench.context.this_computer().clone())));
    let dispatcher =
        Dispatcher::new(bench.context.clone().with_computers(computers), builtin_tools([]).unwrap());

    let (result, took) = calling_on(dispatcher, cli(), "my_turn", json!({"wait": 6})).await.unwrap();
    let result = result.unwrap();
    assert!(took >= Duration::from_secs(6), "{took:?}: it counts as hidden");
    assert_eq!(result["woke"], json!([]));
    assert_eq!(result["mark"], "m");
    assert_eq!(ids(&result["waiting"]).len(), 1, "the answer is for the eyes of an inside caller");

    // Where it can be told, the same session ends the wait at once.
    let (result, took) =
        calling_on(bench.dispatcher.clone(), cli(), "my_turn", json!({"wait": 6})).await.unwrap();
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert_eq!(result.unwrap()["woke"].as_array().unwrap().len(), 1);
}
