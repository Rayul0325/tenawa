#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The read tools against a real engine in an isolated space, with the test
//! agent reporting statuses the way a real agent does.

mod common;

use common::{START, at, cli, open_store, screen_token, viewer};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tenawa_agents::{AgentSet, USER_DIR_NAME};
use tenawa_core::ErrorCode;
use tenawa_core::names::Dirs;
use tenawa_engine::{Engine, EngineExt, ListQuery, RunRequest, SocketEngine};
use tenawa_store::{AlertKind, Mark, NewAlert, Store};
use tenawa_testkit::EngineSpace;
use tenawa_testkit::agent::{Report, TestAgent};
use tenawa_tools::{Dispatcher, ManualClock, ToolContext, builtin_tools, engine_api};

const PATIENCE: Duration = Duration::from_secs(20);
const HOST: &str = "testbox";

struct Real {
    space: EngineSpace,
    engine: SocketEngine,
    store: Store,
    clock: Arc<ManualClock>,
    dispatcher: Dispatcher,
}

/// The tools over the engine of `space`. The test agent is a shell script
/// that sleeps between its steps, so a user agent definition says that a
/// shell, and the `sleep` it waits in, is an agent here.
fn tools_over(space: EngineSpace) -> Real {
    let dirs = Dirs { config: space.config_dir(), data: space.data_dir() };
    let store = open_store(&dirs);
    let agents_dir = dirs.config.join(USER_DIR_NAME);
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(
        agents_dir.join("testagent.toml"),
        "name = \"testagent\"\nprograms = [\"sh\", \"bash\", \"dash\", \"sleep\"]\ncommand = [\"sh\"]\n",
    )
    .unwrap();
    let agents = AgentSet::load(&agents_dir);
    assert!(agents.rejected().is_empty(), "{:?}", agents.rejected());

    let engine = SocketEngine::new(space.socket_path());
    let clock = Arc::new(ManualClock::new(at(START)));
    let shared: Arc<dyn Engine> = Arc::new(engine.clone());
    let context = ToolContext::new(shared, store.clone(), agents, HOST, clock.clone());
    let dispatcher = Dispatcher::new(context, builtin_tools([]).unwrap());
    Real { space, engine, store, clock, dispatcher }
}

fn real() -> Real {
    tools_over(EngineSpace::start().unwrap())
}

impl Real {
    /// Start `argv` in a test terminal: scratch home, no parent.
    async fn start(&self, name: &str, argv: Vec<String>, size: Option<(u32, u32)>) -> String {
        let mut request = RunRequest::new(argv);
        request.env = self.space.terminal_env();
        request.cwd = Some(self.space.home().display().to_string());
        request.no_parent = true;
        request.name = Some(name.to_string());
        request.size = size;
        self.engine.run(&request).await.unwrap().address.clone()
    }

    /// Start a test agent the test drives step by step. The engine learns
    /// what runs in a new terminal a moment after it started; this waits
    /// until it knows.
    async fn agent(&self, name: &str, size: Option<(u32, u32)>) -> (TestAgent, String) {
        let agent = TestAgent::in_space(&self.space).unwrap();
        let address = self.start(name, agent.argv(), size).await;
        self.row_when(&address, "the engine to know the agent's program", |row| row["agent"] == "testagent")
            .await;
        (agent, address)
    }

    /// Start a program that is no agent and reports nothing.
    async fn plain(&self, name: &str) -> String {
        self.start(name, vec!["/bin/sh".into(), "-c".into(), "echo plain-output; exec cat".into()], None)
            .await
    }

    async fn call(&self, tool: &str, input: Value) -> Value {
        self.dispatcher.call(&cli(), tool, input).await.unwrap()
    }

    /// The session's row once `ready` holds for it.
    async fn row_when(&self, address: &str, what: &str, ready: impl Fn(&Value) -> bool) -> Value {
        eventually(what, || async {
            let overview = self.call("overview", json!({"scope": "all"})).await;
            let row =
                overview["sessions"].as_array().unwrap().iter().find(|row| row["id"] == json!(address))?;
            ready(row).then(|| row.clone())
        })
        .await
    }
}

/// Poll `check` until it gives something, for at most [`PATIENCE`].
async fn eventually<T, F, Fut>(what: &str, mut check: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    let started = Instant::now();
    loop {
        if let Some(value) = check().await {
            return value;
        }
        assert!(started.elapsed() < PATIENCE, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn ids(rows: &Value) -> Vec<&str> {
    rows.as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overview_shows_what_real_sessions_report() {
    let real = real();
    let (agent, address) = real.agent("driven", None).await;
    let plain = real.plain("plain").await;

    agent.report(&Report::working()).unwrap();
    let row = real.row_when(&address, "the agent to report working", |row| row["state"] == "working").await;
    assert_eq!(
        (&row["host"], &row["name"], &row["agent"]),
        (&json!(HOST), &json!("driven"), &json!("testagent"))
    );
    assert!(row["folder"].as_str().unwrap().ends_with("/home"), "{row}");
    assert_eq!(
        (&row["origin"], &row["parent"], &row["hidden"]),
        (&json!("engine"), &Value::Null, &json!(false))
    );
    real.row_when(&plain, "the plain program in the foreground", |row| row["program"] == "cat").await;

    // By default only sessions of agents; `all` adds the plain program, which reports nothing.
    let agents = real.call("overview", json!({})).await;
    assert_eq!(ids(&agents["sessions"]), [address.as_str()]);
    assert_eq!(agents["hosts"], json!([{"host": HOST, "connected": true}]));
    assert_eq!(agents["counts"]["working"], 1);
    let all = real.call("overview", json!({"scope": "all"})).await;
    assert_eq!(ids(&all["sessions"]), [address.as_str(), plain.as_str()]);
    let plain_row = &all["sessions"][1];
    assert_eq!(
        (&plain_row["state"], &plain_row["agent"], &plain_row["program"]),
        (&json!("none"), &Value::Null, &json!("cat"))
    );
    assert_eq!(all["counts"]["none"], 1);

    // The agent asks for permission: state, kind, message, turn, and when the service saw it.
    real.clock.advance(Duration::from_secs(42));
    agent.report(&Report::blocked("permission").msg("Allow?")).unwrap();
    let row = real.row_when(&address, "the agent to wait", |row| row["state"] == "blocked").await;
    assert_eq!(
        (&row["wait_kind"], &row["msg"], &row["turn"]),
        (&json!("permission"), &json!("Allow?"), &json!(1))
    );
    assert_eq!(row["since"], "2026-03-01T10:00:42Z");

    let filtered = real.call("overview", json!({"state": "blocked", "query": "DRIV"})).await;
    assert_eq!(ids(&filtered["sessions"]), [address.as_str()]);
    assert_eq!(real.call("overview", json!({"query": "plain"})).await["sessions"], json!([]), "not an agent");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn my_turn_shows_real_waiting_sessions_with_their_screens_and_the_finished_ones() {
    let real = real();
    let (asking, asking_at) = real.agent("asking", None).await;
    let (finishing, finishing_at) = real.agent("finishing", None).await;
    let (busy, busy_at) = real.agent("busy", None).await;
    real.plain("plain").await;

    asking.print("Run the deploy script?").unwrap();
    asking.print("(y) yes   (n) no").unwrap();
    asking.report(&Report::blocked("question")).unwrap();
    finishing.report(&Report::working()).unwrap();
    finishing.report(&Report::done()).unwrap();
    busy.report(&Report::working()).unwrap();
    real.row_when(&asking_at, "the asking agent to wait", |row| row["state"] == "blocked").await;
    real.row_when(&finishing_at, "the other agent to finish its turn", |row| row["state"] == "done").await;
    real.row_when(&busy_at, "the third agent to work", |row| row["state"] == "working").await;

    let result = eventually("the question on the screen", || async {
        let result = real.call("my_turn", json!({})).await;
        let screen = result["waiting"][0]["screen"].as_str()?;
        screen.contains("(n) no").then(|| result.clone())
    })
    .await;
    assert_eq!(result["hosts"], json!([{"host": HOST, "connected": true}]));
    assert_eq!(ids(&result["waiting"]), [asking_at.as_str()]);
    let waiting = &result["waiting"][0];
    assert_eq!((&waiting["state"], &waiting["wait_kind"]), (&json!("blocked"), &json!("question")));
    assert_eq!(waiting["screen"], "Run the deploy script?\n(y) yes   (n) no");
    let visible = real.engine.read(&asking_at, 0).await.unwrap();
    assert_eq!(waiting["screen_token"], json!(screen_token(&visible.text)));
    assert_eq!(ids(&result["finished"]), [finishing_at.as_str()]);
    assert_eq!((&result["finished"][0]["unseen"], &result["finished"][0]["turn"]), (&json!(true), &json!(1)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn look_reads_a_real_screen_and_reaches_into_its_history() {
    let real = real();
    let (agent, address) = real.agent("scroller", Some((80, 10))).await;
    for line in 0..30 {
        agent.print(&format!("line {line}")).unwrap();
    }
    agent.report(&Report::working()).unwrap();
    agent.report(&Report::idle()).unwrap();
    real.row_when(&address, "the agent to rest", |row| row["state"] == "idle").await;
    eventually("the last line on the screen", || async {
        real.engine.read(&address, 0).await.unwrap().text.contains("line 29").then_some(())
    })
    .await;
    let visible = real.engine.read(&address, 0).await.unwrap();
    assert!(!visible.text.contains("line 5\n"), "ten rows cannot show thirty lines: {:?}", visible.text);

    let few = real.call("look", json!({"id": address, "lines": 3})).await;
    assert_eq!(few["screen"], "line 27\nline 28\nline 29");
    assert_eq!(few["screen_token"], json!(screen_token(&visible.text)));
    assert_eq!(
        (&few["id"], &few["name"], &few["state"]),
        (&json!(address), &json!("scroller"), &json!("idle"))
    );

    // More lines than the screen holds: the history above it.
    let many = real.call("look", json!({"id": "scroller", "lines": 25})).await;
    let expected: Vec<String> = (5..30).map(|line| format!("line {line}")).collect();
    assert_eq!(many["screen"], json!(expected.join("\n")));
    assert_eq!(many["screen_token"], few["screen_token"], "still the token of the visible screen");
    let default = real.call("look", json!({"id": format!("{HOST}/{address}")})).await;
    let everything: Vec<String> = (0..30).map(|line| format!("line {line}")).collect();
    assert_eq!(default["screen"], json!(everything.join("\n")), "80 lines by default: all there is");

    // Unknown, and finished.
    let missing = real.dispatcher.call(&cli(), "look", json!({"id": "t999"})).await.unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
    agent.exit(0).unwrap();
    let finished = eventually("the agent to end", || async {
        real.dispatcher.call(&cli(), "look", json!({"id": address})).await.err()
    })
    .await;
    assert_eq!(finished.code, ErrorCode::NotFound, "a finished session is in no list any more");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hidden_real_session_does_not_exist_for_an_outside_caller() {
    let real = real();
    let (open, open_at) = real.agent("open", None).await;
    let (secret, secret_at) = real.agent("secret", None).await;
    open.report(&Report::blocked("question")).unwrap();
    secret.print("SECRET SCREEN").unwrap();
    secret.report(&Report::blocked("permission")).unwrap();
    real.row_when(&open_at, "the open agent to wait", |row| row["state"] == "blocked").await;
    real.row_when(&secret_at, "the secret agent to wait", |row| row["state"] == "blocked").await;
    real.store.set_mark(Mark::Hidden, &secret_at).unwrap();

    let dispatcher = &real.dispatcher;
    let outside =
        |tool: &'static str, input: Value| async move { dispatcher.call(&viewer(), tool, input).await };
    assert_eq!(ids(&outside("overview", json!({})).await.unwrap()["sessions"]), [open_at.as_str()]);
    let turn = outside("my_turn", json!({})).await.unwrap();
    assert_eq!(ids(&turn["waiting"]), [open_at.as_str()]);
    assert!(!turn.to_string().contains("SECRET"));
    for id in [secret_at.as_str(), "secret"] {
        assert_eq!(outside("look", json!({"id": id})).await.unwrap_err().code, ErrorCode::NotFound, "{id}");
    }
    let inside = real.call("look", json!({"id": "secret"})).await;
    assert_eq!(inside["hidden"], true);
    assert!(inside["screen"].as_str().unwrap().contains("SECRET SCREEN"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_terminal_the_real_engine_says_was_started_to_attach_is_no_session() {
    let real = real();
    // A shell that is told `hc attach t1` as plain arguments: the program
    // never calls the engine's binary, but its launch vector reads like the
    // viewers that were started in a Herdr pane. The first word has a folder,
    // so the engine does not take it for the name of one of its templates.
    let launch = ["/bin/sh", "-c", "sleep 30", "sh", "hc", "attach", "t1"];
    let viewing = real.start("viewer", launch.iter().map(|word| (*word).to_string()).collect(), None).await;
    let control = real.plain("control").await;

    // What the engine reports back as the launch vector is the very vector.
    let listed = real.engine.list(&ListQuery { all: true, labels: BTreeMap::new() }).await.unwrap();
    let reported = listed.iter().find(|terminal| terminal.address == viewing).expect("the viewer is listed");
    assert_eq!(reported.argv, launch, "the engine gives the launch vector back as it got it");
    assert_eq!(reported.state, "live");

    // The control terminal is in the list, so the list is not empty for
    // another reason; the viewer is in no list.
    real.row_when(&control, "the control terminal to be listed", |_| true).await;
    let overview = real.call("overview", json!({"scope": "all"})).await;
    assert_eq!(ids(&overview["sessions"]), [control.as_str()]);
    let turn = real.call("my_turn", json!({})).await;
    assert!(!turn.to_string().contains(&viewing), "{turn}");
    let look = real.dispatcher.call(&cli(), "look", json!({"id": viewing})).await;
    assert_eq!(look.unwrap_err().code, ErrorCode::NotFound);
    let outside = real.dispatcher.call(&viewer(), "overview", json!({"scope": "all"})).await.unwrap();
    assert_eq!(ids(&outside["sessions"]), [control.as_str()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whats_new_and_history_follow_the_hiding_of_real_sessions() {
    let real = real();
    let (open, open_at) = real.agent("open", None).await;
    let (secret, secret_at) = real.agent("secret", None).await;
    open.report(&Report::idle()).unwrap();
    secret.report(&Report::idle()).unwrap();
    real.row_when(&open_at, "the open agent", |row| row["state"] == "idle").await;
    real.row_when(&secret_at, "the secret agent", |row| row["state"] == "idle").await;
    for id in [&open_at, &secret_at] {
        real.store
            .append_alert(NewAlert {
                at: at(START),
                kind: AlertKind::Done,
                wait_kind: None,
                id: id.to_string(),
                host: HOST.to_string(),
                name: None,
                title: None,
                msg: None,
                turn: Some(1),
                reminder: false,
                after_restart: false,
            })
            .unwrap();
    }
    // Calls of the owner that change something: their lines are the ones an
    // outside caller may be shown (a read call of an inside caller is not).
    real.call("mute", json!({"id": "open", "on": true})).await;
    real.call("mute", json!({"id": "secret", "on": true})).await;

    let alerts_for = |result: Value| -> Vec<String> {
        result["alerts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|alert| alert["id"].as_str().unwrap().to_string())
            .collect()
    };
    let looked_at = |result: Value| -> Vec<String> {
        result["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["session"].as_str().unwrap().to_string())
            .collect()
    };
    let looks = json!({"tool": "mute"});
    let dispatcher = &real.dispatcher;
    let outside = |tool: &'static str, input: Value| async move {
        dispatcher.call(&viewer(), tool, input).await.unwrap()
    };

    // Nothing hidden yet: an outside caller gets everything.
    assert_eq!(alerts_for(outside("whats_new", json!({})).await), [open_at.clone(), secret_at.clone()]);
    assert_eq!(looked_at(outside("history", looks.clone()).await), [secret_at.clone(), open_at.clone()]);
    let entry = &outside("history", looks.clone()).await["entries"][0];
    assert_eq!(
        (&entry["caller"], &entry["caller_kind"], &entry["host"], &entry["ok"]),
        (&json!("cli"), &json!("cli"), &json!(HOST), &json!(true))
    );

    real.store.set_mark(Mark::Hidden, &secret_at).unwrap();
    assert_eq!(alerts_for(outside("whats_new", json!({})).await), [open_at.as_str()]);
    assert_eq!(looked_at(outside("history", looks.clone()).await), [open_at.as_str()]);
    assert_eq!(alerts_for(real.call("whats_new", json!({})).await), [open_at.clone(), secret_at.clone()]);
    assert_eq!(looked_at(real.call("history", looks).await), [secret_at, open_at]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn engine_functions_lists_the_real_engines_functions() {
    let real = real();
    let result = real.call("engine_functions", json!({})).await;
    assert_eq!(result["host"], HOST);
    let functions: BTreeMap<&str, &Value> = result["functions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|function| (function["function"].as_str().unwrap(), function))
        .collect();

    let send = functions["terminal.send"];
    assert!(send["about"].as_str().unwrap().starts_with("Paste text"));
    assert!(send["args"].as_array().unwrap().contains(&json!({"name": "text", "required": true})));
    assert!(send["args"].as_array().unwrap().contains(&json!({"name": "force", "required": false})));
    assert_eq!(send["changes"], true);
    assert!(send.get("excluded").is_none());

    // The engine really has every function tenawa excludes, and they are marked.
    for (function, why) in engine_api::excluded_functions() {
        assert_eq!(functions[function]["excluded"], json!(why.reason()), "{function}");
    }
    let excluded: Vec<&str> = functions
        .iter()
        .filter(|(_, function)| function.get("excluded").is_some())
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(excluded, ["events.subscribe", "server.restart", "server.stop", "terminal.attach"]);

    // `changes` for every function of the engine version tenawa is tested
    // against, exactly. A function that only newer engines list is expected
    // when this engine lists it and not otherwise, so the test holds for the
    // tested engine and for a newer one alike; any other function, known or
    // not, still breaks the equality.
    let expected = |base: &[&'static str], newer: &[&'static str]| -> Vec<&'static str> {
        let mut names: Vec<&'static str> = base.to_vec();
        names.extend(newer.iter().copied().filter(|name| functions.contains_key(name)));
        names.sort_unstable();
        names
    };
    let reads: Vec<&str> = functions
        .iter()
        .filter(|(_, function)| function["changes"] == false)
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(
        reads,
        expected(
            &[
                "doc.get",
                "events.subscribe",
                "file.read",
                "machine.list",
                "rpc.discover",
                "server.status",
                "templates.list",
                "terminal.get",
                "terminal.list",
                "terminal.read",
                "terminal.wait"
            ],
            // The handshake, which engine 0.1.22 describes among its functions.
            &["hello"]
        )
    );
    let changes: Vec<&str> =
        functions.iter().filter(|(_, function)| function["changes"] == true).map(|(name, _)| *name).collect();
    assert_eq!(
        changes,
        expected(
            &[
                "doc.set",
                "file.edit",
                "file.write",
                "machine.add",
                "machine.connect",
                "machine.exec",
                "machine.rename",
                "machine.rm",
                "server.restart",
                "server.stop",
                "terminal.attach",
                "terminal.interrupt",
                "terminal.keep",
                "terminal.keys",
                "terminal.kill",
                "terminal.label",
                "terminal.put",
                "terminal.rm",
                "terminal.run",
                "terminal.send"
            ],
            // Engine 0.1.22: a put in pieces, between cores.
            &["terminal.put_abort", "terminal.put_begin", "terminal.put_chunk", "terminal.put_finish"]
        )
    );

    let found = real.call("engine_functions", json!({"query": "MACHINE.", "host": HOST})).await;
    let names: Vec<&str> =
        found["functions"].as_array().unwrap().iter().map(|f| f["function"].as_str().unwrap()).collect();
    assert!(names.contains(&"machine.list") && !names.contains(&"terminal.send"), "{names:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_no_engine_running_the_tools_say_engine_down() {
    let real = tools_over(EngineSpace::new().unwrap());
    for (tool, input) in [
        ("overview", json!({})),
        ("my_turn", json!({})),
        ("look", json!({"id": "t1"})),
        ("engine_functions", json!({})),
    ] {
        let error = real.dispatcher.call(&cli(), tool, input).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::EngineDown, "{tool}");
    }
    assert!(!real.space.engine_running(), "asking did not start an engine");
    // What lives in tenawa's own files still answers.
    assert_eq!(real.call("whats_new", json!({})).await, json!({"alerts": [], "cursor": 0}));
    assert_eq!(real.call("history", json!({"tool": "overview"})).await["count"], 1);
}
