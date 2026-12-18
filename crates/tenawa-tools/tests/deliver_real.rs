#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The sending tools against a real engine in an isolated space: text and
//! keys arriving at real programs, a session that really waits, the seen
//! mark as the engine keeps it, and ending a real program.

mod common;

use common::{START, app, at, cli, open_store, screen_token};
use serde_json::{Value, json};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tenawa_agents::{AgentSet, USER_DIR_NAME};
use tenawa_core::engine::{LABEL_KEPT, LABEL_SEEN};
use tenawa_core::names::Dirs;
use tenawa_core::{ErrorCode, ToolResult};
use tenawa_engine::{
    AttachRequest, Attachment, BoxFuture, ChangeStream, Engine, EngineError, EngineExt, RunRequest,
    SocketEngine, SubscribeOptions,
};
use tenawa_store::{Mark, Store};
use tenawa_testkit::EngineSpace;
use tenawa_testkit::agent::{Report, TestAgent};
use tenawa_tools::{Caller, Dispatcher, ManualClock, ToolContext, builtin_tools};

const PATIENCE: Duration = Duration::from_secs(20);
const HOST: &str = "testbox";

struct Real {
    space: EngineSpace,
    engine: SocketEngine,
    store: Store,
    dispatcher: Dispatcher,
}

/// The tools over the engine of a new isolated space. The test agent is a
/// shell script, so a user agent definition says that a shell is an agent
/// here.
fn real() -> Real {
    let space = EngineSpace::start().unwrap();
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
    let context = ToolContext::new(shared, store.clone(), agents, HOST, clock);
    let dispatcher = Dispatcher::new(context, builtin_tools([]).unwrap());
    Real { space, engine, store, dispatcher }
}

impl Real {
    /// Start `argv` in a test terminal: scratch home, no parent.
    async fn start(&self, name: &str, argv: Vec<String>) -> String {
        let mut request = RunRequest::new(argv);
        request.env = self.space.terminal_env();
        request.cwd = Some(self.space.home().display().to_string());
        request.no_parent = true;
        request.name = Some(name.to_string());
        self.engine.run(&request).await.unwrap().address.clone()
    }

    /// Start a test agent the test drives step by step.
    async fn agent(&self, name: &str) -> (TestAgent, String) {
        let agent = TestAgent::in_space(&self.space).unwrap();
        let address = self.start(name, agent.argv()).await;
        self.row_when(&address, "the engine to know the agent's program", |row| row["agent"] == "testagent")
            .await;
        (agent, address)
    }

    /// Start a program that takes every byte typed into it as it is (no line
    /// editing, no echo) and writes it to a file. With `pastes` it asks for
    /// pasted text to be marked, as agents do.
    async fn recorder(&self, name: &str, pastes: bool) -> (PathBuf, String) {
        let file = self.space.root().join(format!("typed-into-{name}"));
        let marks = if pastes { "printf '\\033[?2004h'; " } else { "" };
        let script = format!("stty raw -echo; {marks}printf listening; exec cat > \"$1\"");
        let argv = vec!["/bin/sh".into(), "-c".into(), script, "recorder".into(), file.display().to_string()];
        let address = self.start(name, argv).await;
        self.screen_when(&address, "the recorder to listen", |screen| screen.contains("listening")).await;
        (file, address)
    }

    async fn try_call(&self, caller: &Caller, tool: &str, input: Value) -> ToolResult {
        self.dispatcher.call(caller, tool, input).await
    }

    async fn call(&self, tool: &str, input: Value) -> Value {
        self.try_call(&cli(), tool, input).await.unwrap()
    }

    async fn refusal(&self, tool: &str, input: Value) -> tenawa_core::ToolError {
        self.try_call(&cli(), tool, input).await.unwrap_err()
    }

    /// The session's row, or `None` when no list has it.
    async fn row(&self, address: &str) -> Option<Value> {
        let overview = self.call("overview", json!({"scope": "all"})).await;
        overview["sessions"].as_array().unwrap().iter().find(|row| row["id"] == json!(address)).cloned()
    }

    /// The session's row once `ready` holds for it.
    async fn row_when(&self, address: &str, what: &str, ready: impl Fn(&Value) -> bool) -> Value {
        eventually(what, || async { self.row(address).await.filter(|row| ready(row)) }).await
    }

    /// The visible screen once `ready` holds for it.
    async fn screen_when(&self, address: &str, what: &str, ready: impl Fn(&str) -> bool) -> String {
        eventually(what, || async {
            let screen = self.engine.read(address, 0).await.unwrap().text.clone();
            ready(&screen).then_some(screen)
        })
        .await
    }

    /// The engine's labels of a terminal.
    async fn labels(&self, address: &str) -> Value {
        json!(self.engine.get(address).await.unwrap().labels)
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

/// What a recorder has been given so far.
fn typed(file: &Path) -> String {
    String::from_utf8_lossy(&std::fs::read(file).unwrap_or_default()).into_owned()
}

/// What a recorder was given, once it is `expected` (or the time is up: then
/// whatever it got, for the failure message).
async fn typed_when(file: &Path, expected: &str) -> String {
    let started = Instant::now();
    while typed(file) != expected && started.elapsed() < PATIENCE {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    typed(file)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn say_delivers_the_text_to_a_real_program_without_changing_one_character() {
    let real = real();
    // Blanks at both ends, things a shell would expand, quotes, a backslash, three lines, a tab.
    let many_things = "  echo $HOME `whoami` $(id) \"double\" 'single' \\n\nsecond line\n\ttab and 한글 \n";
    let cases = [
        ("dash", "-rf --help", false),
        ("slash", "/compact", false),
        ("bang", "!ls -la", false),
        ("plain", many_things, false),
        ("pasted", many_things, true),
    ];
    let mut recorders = Vec::new();
    for (name, _, pastes) in cases {
        recorders.push(real.recorder(name, pastes).await);
    }

    // All at once: each session has its own line.
    let caller = cli();
    let say = |index: usize| {
        let input = json!({"id": recorders[index].1, "text": cases[index].1});
        real.try_call(&caller, "say", input)
    };
    let results = tokio::join!(say(0), say(1), say(2), say(3), say(4));
    let results = [results.0, results.1, results.2, results.3, results.4];

    for (index, (name, text, pastes)) in cases.into_iter().enumerate() {
        let (file, address) = &recorders[index];
        let result = results[index].as_ref().unwrap();
        assert_eq!(
            (&result["ok"], &result["id"], &result["seen_marked"]),
            (&json!(true), &json!(address), &json!(true)),
            "{name}"
        );
        // The text exactly as given, then Enter. A program that asked for it
        // gets the text between the paste marks.
        let expected = if pastes { format!("\u{1b}[200~{text}\u{1b}[201~\r") } else { format!("{text}\r") };
        assert_eq!(typed_when(file, &expected).await, expected, "{name}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_waiting_session_takes_text_only_when_forced_with_the_token_of_its_screen() {
    let real = real();
    let (agent, address) = real.agent("asking").await;
    agent.print("Run the deploy script?").unwrap();
    agent.print("(y) yes   (n) no").unwrap();
    agent.report(&Report::working()).unwrap();
    agent.report(&Report::blocked("question")).unwrap();
    real.row_when(&address, "the agent to wait", |row| row["state"] == "blocked").await;
    let question = "Run the deploy script?\n(y) yes   (n) no";
    real.screen_when(&address, "the question", |screen| screen.contains("(n) no")).await;
    let seen = real.call("look", json!({"id": address})).await["screen_token"].clone();
    assert_eq!(seen, json!(screen_token(question)));

    // Rule 2, then rule 3.
    let unforced = real.refusal("say", json!({"id": address, "text": "y"})).await;
    assert_eq!(unforced.code, ErrorCode::NeedsAnswer);
    let untokened = real.refusal("say", json!({"id": address, "text": "y", "force": true})).await;
    assert_eq!(untokened.code, ErrorCode::InvalidInput);

    // Rule 4: the screen moves on; the token of the old screen sends nothing.
    agent.print("Careful: this deploys to production.").unwrap();
    let now = format!("{question}\nCareful: this deploys to production.");
    real.screen_when(&address, "the warning", |screen| screen.contains("production.")).await;
    let stale = json!({"id": "asking", "text": "y", "force": true, "screen_token": seen});
    let changed = real.refusal("say", stale).await;
    assert_eq!(changed.code, ErrorCode::ScreenChanged);
    assert_eq!(changed.extra["screen"], json!(now));
    assert_eq!(changed.extra["screen_token"], json!(screen_token(&now)));
    let unchanged = real.engine.read(&address, 0).await.unwrap();
    assert_eq!(screen_token(&unchanged.text), screen_token(&now), "nothing was typed");
    assert_eq!(real.labels(&address).await, json!({}), "and nothing marked");

    // Rule 5, with the token that came back: the text goes in, typed as it is.
    let forced = json!({"id": address, "text": "/yes -y", "force": true, "screen_token": changed.extra["screen_token"]});
    let result = real.call("say", forced).await;
    assert_eq!(result, json!({"ok": true, "id": address, "state_after": "blocked", "seen_marked": true}));
    real.screen_when(&address, "the typed text", |screen| screen.contains("/yes -y")).await;
    assert_eq!(real.labels(&address).await, json!({LABEL_SEEN: "1"}), "seen at the turn it waited in");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_finished_turn_is_marked_seen_by_sending_and_not_by_looking() {
    let real = real();
    let (agent, address) = real.agent("finishing").await;
    agent.report(&Report::working()).unwrap();
    agent.report(&Report::done()).unwrap();
    let row = real.row_when(&address, "the agent to finish its turn", |row| row["state"] == "done").await;
    assert_eq!((&row["turn"], &row["unseen"]), (&json!(1), &json!(true)));

    // Reading, however often, leaves it unseen.
    real.call("look", json!({"id": address})).await;
    real.call("my_turn", json!({})).await;
    real.call("overview", json!({})).await;
    assert_eq!(real.labels(&address).await, json!({}));
    assert_eq!(real.row(&address).await.unwrap()["state"], "done");

    let result = real.call("say", json!({"id": address, "text": "and now the next step"})).await;
    assert_eq!(result, json!({"ok": true, "id": address, "state_after": "idle", "seen_marked": true}));
    assert_eq!(
        real.labels(&address).await,
        json!({LABEL_SEEN: "1"}),
        "the turn it had right before the send"
    );
    let row = real.row(&address).await.unwrap();
    assert_eq!((&row["state"], &row["unseen"]), (&json!("idle"), &json!(false)));

    // The next finished turn is unseen again.
    agent.report(&Report::working()).unwrap();
    agent.report(&Report::done()).unwrap();
    let row = real.row_when(&address, "the next turn to finish", |row| row["state"] == "done").await;
    assert_eq!(row["turn"], 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn press_reaches_a_real_program_key_by_key_in_order_or_not_at_all() {
    let real = real();
    let (file, address) = real.recorder("keys", false).await;
    let seen = real.call("look", json!({"id": address})).await["screen_token"].clone();
    assert_eq!(seen, json!(screen_token("listening")));

    let stale =
        json!({"id": address, "keys": ["n", "enter"], "screen_token": screen_token("another screen")});
    let changed = real.refusal("press", stale).await;
    assert_eq!(changed.code, ErrorCode::ScreenChanged);
    assert_eq!((&changed.extra["screen"], &changed.extra["screen_token"]), (&json!("listening"), &seen));

    let pressed = json!({"id": address, "keys": ["y", "enter", "down", "shift+tab", "ctrl+u", "space", "2"], "screen_token": seen});
    let result = real.call("press", pressed).await;
    assert_eq!((&result["ok"], &result["seen_marked"]), (&json!(true), &json!(true)));
    // Exactly these keys in this order; the refused call before pressed none.
    let expected = "y\r\u{1b}[B\u{1b}[Z\u{15} 2";
    assert_eq!(typed_when(&file, expected).await, expected);

    // A character no single key types refuses the whole call: not one of its keys is pressed.
    for character in ["?", "한"] {
        let input = json!({"id": address, "keys": ["x", character], "screen_token": seen});
        assert_eq!(real.refusal("press", input).await.code, ErrorCode::InvalidInput, "{character}");
    }
    let after = json!({"id": address, "keys": ["z"], "screen_token": seen});
    real.call("press", after).await;
    assert_eq!(typed_when(&file, &format!("{expected}z")).await, format!("{expected}z"), "no x before the z");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_one_character_key_reaches_a_real_program_as_the_character_asked_for() {
    let real = real();
    let (file, address) = real.recorder("letters", false).await;
    let seen = real.call("look", json!({"id": address})).await["screen_token"].clone();

    // `G` is not `g`: a capital arrives as the capital, not as its small letter.
    real.call("press", json!({"id": address, "keys": ["G", "g", "B", "b"], "screen_token": seen})).await;
    assert_eq!(typed_when(&file, "GgBb").await, "GgBb");

    // Then every one-character key `press` takes: each arrives as the character it names.
    let characters: Vec<String> = ('A'..='Z')
        .chain('a'..='z')
        .chain('0'..='9')
        .chain(r"`-=[]\;',./".chars())
        .map(String::from)
        .collect();
    assert_eq!(characters.len(), 73);
    for keys in characters.chunks(20) {
        real.call("press", json!({"id": address, "keys": keys, "screen_token": seen})).await;
    }
    let mut expected = format!("GgBb{}", characters.concat());
    assert_eq!(typed_when(&file, &expected).await, expected);

    // What a keyboard types with shift and another key cannot be asked for as one key:
    // refused before the engine is asked, and nothing arrives.
    for character in "?:!~@#$%^&*()_+{}|\"<>".chars() {
        let input = json!({"id": address, "keys": [character.to_string()], "screen_token": seen});
        let refused = real.refusal("press", input).await;
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{character}");
        assert!(refused.message.contains("`say`"), "{}", refused.message);
    }
    real.call("press", json!({"id": address, "keys": ["enter"], "screen_token": seen})).await;
    expected.push('\r');
    assert_eq!(typed_when(&file, &expected).await, expected);

    // The way for those characters is text: `say` brings them as they are.
    real.call("say", json!({"id": address, "text": "?:!~ G"})).await;
    expected.push_str("?:!~ G\r");
    assert_eq!(typed_when(&file, &expected).await, expected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_turn_presses_the_real_engines_stop_key_once_and_reports_what_it_saw() {
    let real = real();

    // A program that reports its status: the stop key is Esc. This one stops at
    // the first key it gets and says so.
    let file = real.space.root().join("stop-key");
    let script = "stty raw -echo; printf '\\033]7501;state=working\\033\\\\'; dd bs=1 count=1 of=\"$1\" 2>/dev/null; \
                  printf '\\033]7501;state=idle\\033\\\\'; exec cat > /dev/null";
    let argv =
        vec!["/bin/sh".into(), "-c".into(), script.into(), "stoppable".into(), file.display().to_string()];
    let reporting = real.start("reporting", argv).await;
    real.row_when(&reporting, "the program to work", |row| row["state"] == "working").await;

    let result = real.call("stop_turn", json!({"id": "reporting"})).await;
    assert_eq!(
        result,
        json!({"ok": true, "id": reporting, "state_after": "idle", "seen_marked": true, "outcome": "stopped"})
    );
    assert_eq!(typed(&file), "\u{1b}", "one Esc and nothing else");
    assert_eq!(real.labels(&reporting).await, json!({LABEL_SEEN: "0"}), "the turn right before the key");

    // A program that reports nothing: the stop key is Ctrl+C, and this one ends on it.
    let silent = real.start("silent", vec!["/bin/sh".into(), "-c".into(), "sleep 600".into()]).await;
    real.row_when(&silent, "the program to run", |row| row["program"] != "").await;
    let result = real.call("stop_turn", json!({"id": silent})).await;
    assert_eq!((&result["outcome"], &result["state_after"]), (&json!("exited"), &json!("exited")));
    assert!(result.get("key").is_none());
    assert_eq!(real.refusal("stop_turn", json!({"id": silent})).await.code, ErrorCode::NotRunning);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn end_session_ends_a_real_program_and_removes_its_session() {
    let real = real();
    let (agent, address) = real.agent("ending").await;
    agent.report(&Report::working()).unwrap();
    agent.report(&Report::done()).unwrap();
    real.row_when(&address, "the agent to finish its turn", |row| row["state"] == "done").await;

    let result = real.call("end_session", json!({"id": "ending"})).await;
    assert_eq!(
        result,
        json!({"ok": true, "id": address, "exit": {"code": null, "signal": 1, "reason": "killed"}})
    );
    assert!(real.engine.get(&address).await.unwrap_err().is_not_found(), "the engine has forgotten it");
    assert!(real.row(&address).await.is_none());
    assert_eq!(real.refusal("end_session", json!({"id": address})).await.code, ErrorCode::NotFound);

    // A session whose program ended by itself: nothing can be sent to it or done with it.
    let (leaving, left) = real.agent("leaving").await;
    leaving.exit(3).unwrap();
    eventually("the program to end", || async {
        real.engine.get(&left).await.unwrap().is_finished().then_some(())
    })
    .await;
    let seen = screen_token("");
    for (tool, input) in [
        ("say", json!({"id": left, "text": "still there?"})),
        ("press", json!({"id": left, "keys": ["enter"], "screen_token": seen})),
        ("stop_turn", json!({"id": left})),
        ("end_session", json!({"id": "leaving"})),
        ("mute", json!({"id": left, "on": true})),
        ("keep_alive", json!({"id": left, "on": true})),
    ] {
        assert_eq!(real.refusal(tool, input).await.code, ErrorCode::NotRunning, "{tool}");
    }
    let finished = real.engine.get(&left).await.unwrap();
    assert_eq!((finished.exit_code, finished.labels.len()), (Some(3), 0), "left as it ended");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keep_alive_and_mute_on_a_real_session() {
    let real = real();
    let (_agent, address) = real.agent("kept").await;

    let result = real.call("keep_alive", json!({"id": "kept", "on": true})).await;
    assert_eq!(result, json!({"id": address, "kept": true}));
    assert_eq!(real.labels(&address).await, json!({LABEL_KEPT: "true"}));
    let row = real.row(&address).await.unwrap();
    assert_eq!((&row["kept"], &row["origin"]), (&json!(true), &json!("engine")));

    let result = real.call("keep_alive", json!({"id": address, "on": false})).await;
    assert_eq!(result, json!({"id": address, "kept": false}));
    assert_eq!(real.labels(&address).await, json!({}));
    assert_eq!(real.row(&address).await.unwrap()["kept"], false);

    assert_eq!(
        real.call("mute", json!({"id": address, "on": true})).await,
        json!({"id": address, "muted": true})
    );
    assert_eq!(real.row(&address).await.unwrap()["muted"], true);
    assert_eq!(real.store.marked(Mark::Muted).unwrap().into_iter().collect::<Vec<_>>(), [address.as_str()]);
    assert_eq!(real.call("mute", json!({"id": address, "on": false})).await["muted"], false);
    assert_eq!(real.row(&address).await.unwrap()["muted"], false);
    assert_eq!(real.labels(&address).await, json!({}), "muting writes no engine label");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn of_two_callers_sending_to_one_real_session_at_once_the_later_one_is_refused() {
    let real = real();
    let (agent, address) = real.agent("shared").await;
    agent.print("ready for the next instruction").unwrap();
    agent.report(&Report::idle()).unwrap();
    real.row_when(&address, "the agent to rest", |row| row["state"] == "idle").await;
    real.screen_when(&address, "its line", |screen| screen.contains("instruction")).await;
    let seen = real.call("look", json!({"id": address})).await["screen_token"].clone();

    // Both saw the same screen. Whoever comes second finds another one: the first one's text is on it.
    let (owner, chat) = (cli(), app());
    let one = real.try_call(
        &owner,
        "say",
        json!({"id": address, "text": "from-the-command-line", "screen_token": seen}),
    );
    let two =
        real.try_call(&chat, "say", json!({"id": "shared", "text": "from-the-app", "screen_token": seen}));
    let (one, two) = tokio::join!(one, two);
    let (sent, refused, text, other) = match (one, two) {
        (Ok(sent), Err(refused)) => (sent, refused, "from-the-command-line", "from-the-app"),
        (Err(refused), Ok(sent)) => (sent, refused, "from-the-app", "from-the-command-line"),
        (one, two) => panic!("exactly one of the two is sent: {one:?} / {two:?}"),
    };
    assert_eq!(sent["ok"], true);
    assert_eq!(refused.code, ErrorCode::ScreenChanged);
    let shown = refused.extra["screen"].as_str().unwrap();
    assert!(shown.contains(text) && !shown.contains(other), "{shown}");
    let screen = real.engine.read(&address, 0).await.unwrap().text.clone();
    assert!(screen.contains(text) && !screen.contains(other), "{screen}");
}

/// The engine of a space, noting how long each of its calls took.
struct Timed {
    inner: SocketEngine,
    calls: Mutex<Vec<(String, Duration)>>,
}

impl Engine for Timed {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        Box::pin(async move {
            let started = Instant::now();
            let answer = self.inner.call(method, params, timeout).await;
            self.calls.lock().unwrap().push((method.to_string(), started.elapsed()));
            answer
        })
    }

    fn subscribe(&self, options: SubscribeOptions) -> ChangeStream {
        self.inner.subscribe(options)
    }

    fn attach(&self, request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>> {
        self.inner.attach(request)
    }
}

/// Where the time of `say` goes. Its own steps (finding the session, its
/// turn in the line, reading state and turn, the screen check, the seen
/// mark, reading the state after) are a few engine calls of milliseconds
/// each; the rest is the engine's `terminal.send`, which pastes the text,
/// presses Enter and answers only once it knows whether the program
/// `started` working. A program that reports no state is answered within
/// about a second; one that reports a state and then does not start to
/// work (a stand-in that only reported `done` or `idle`, say) is answered
/// after the engine has watched it for about 5 s (`started: false`). That
/// wait is the engine's, and tenawa does not shorten it. What is pinned
/// here is tenawa's own share.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn say_spends_its_time_in_the_engines_send_and_little_in_its_own_steps() {
    let real = real();
    let timed = Arc::new(Timed { inner: real.engine.clone(), calls: Mutex::default() });
    let shared: Arc<dyn Engine> = timed.clone();
    let clock = Arc::new(ManualClock::new(at(START)));
    let context = ToolContext::new(shared, real.store.clone(), AgentSet::builtin(), HOST, clock);
    let dispatcher = Dispatcher::new(context, builtin_tools([]).unwrap());

    // A program that reports no state, and one that reports `idle` and starts
    // to work when a line arrives.
    let shell = |script: String| vec!["/bin/sh".to_string(), "-c".to_string(), script];
    let report = |state: &str| format!("printf '\\033]7501;state={state}\\033\\\\'; ");
    let plain = real.start("plain", shell("printf ready; exec cat".to_string())).await;
    let prompt =
        format!("stty -echo; {}printf ready; while read line; do {}done", report("idle"), report("working"));
    let working = real.start("working", shell(prompt)).await;

    for address in [plain, working] {
        real.screen_when(&address, "the program to be ready", |screen| screen.contains("ready")).await;
        for with_token in [false, true] {
            let mut input = json!({"id": address, "text": "next"});
            if with_token {
                input["screen_token"] =
                    dispatcher.call(&cli(), "look", json!({"id": address})).await.unwrap()["screen_token"]
                        .clone();
            }
            timed.calls.lock().unwrap().clear();
            let started = Instant::now();
            let result = dispatcher.call(&cli(), "say", input).await.unwrap();
            let total = started.elapsed();
            let calls = std::mem::take(&mut *timed.calls.lock().unwrap());
            let send: Duration =
                calls.iter().filter(|(method, _)| method == "terminal.send").map(|(_, took)| *took).sum();
            let own = total.saturating_sub(send);
            println!(
                "say to {address} (screen_token: {with_token}): {total:?} in all, {send:?} in terminal.send, {own:?} its own: {calls:?}"
            );
            assert_eq!(result["ok"], true, "{result}");
            assert_eq!(calls.iter().filter(|(method, _)| method == "terminal.send").count(), 1, "{calls:?}");
            assert!(own < Duration::from_secs(2), "tenawa's own steps took {own:?}: {calls:?}");
        }
    }
}
