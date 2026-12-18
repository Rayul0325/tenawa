#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The service as a real process in an isolated engine space: who may
//! reach it, how it starts and stops, and who starts the engine.

mod common;

use common::{Service, cli, cli_json, eventually, mode_of, service_socket, write_settings};
use serde_json::{Value, json};
use std::os::unix::fs::FileTypeExt;
use tenawa_testkit::EngineSpace;

#[test]
fn the_inside_channel_is_a_unix_socket_only_the_owner_can_reach() {
    let space = EngineSpace::start().unwrap();
    // A data folder somebody made too wide before tenawa ever ran.
    std::fs::set_permissions(space.data_dir(), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let _service = Service::start(&space);

    let socket = service_socket(&space);
    assert!(std::fs::metadata(&socket).unwrap().file_type().is_socket());
    assert_eq!(mode_of(&socket), 0o600, "the socket is the owner's only");
    assert_eq!(mode_of(&space.data_dir()), 0o700, "the folder it lives in is the owner's only");
    assert_eq!(mode_of(&space.data_dir().join("service.lock")), 0o600);
}

#[test]
fn a_second_service_for_the_same_folder_refuses_to_start() {
    let space = EngineSpace::start().unwrap();
    let mut first = Service::start(&space);

    // (Waited for with a limit: a second service that did start would run
    // for ever, and the test must fail then, not hang.) It ends well, so that
    // launchd or systemd, which start a service again when it fails, do not
    // start it again every few seconds for as long as the first one runs.
    let mut second = Service::spawn(&space);
    assert_eq!(second.wait_ended().code(), Some(0));
    let said = second.log();
    assert!(said.contains("already running"), "{said}");
    // Like every line of the service log, the line it ends with starts with its time
    // (`2026-03-01T10:00:05Z tenawa: ...`).
    let line = said.lines().find(|line| line.contains("already running")).unwrap();
    let (time, rest) = line.split_once(" tenawa: ").unwrap_or(("", line));
    assert!(
        time.len() == 20
            && time.ends_with('Z')
            && tenawa_store::chrono::DateTime::parse_from_rfc3339(time).is_ok(),
        "the line does not start with its time: {line}"
    );
    assert!(rest.starts_with("a tenawa service is already running for "), "{line}");

    // The first one was not disturbed: it still runs and still answers.
    assert!(first.ended().is_none());
    let (code, overview) = cli_json(&space, &["overview"]);
    assert_eq!(code, 0, "{overview}");
}

#[test]
fn shutdown_is_clean_on_sigterm_and_sigint_and_removes_the_socket() {
    let space = EngineSpace::start().unwrap();
    for signal in ["TERM", "INT"] {
        let mut service = Service::start(&space);
        assert!(service_socket(&space).exists());
        service.signal(signal);
        let status = service.wait_ended();
        assert_eq!(status.code(), Some(0), "SIG{signal}: {status}\n{}", service.log());
        assert!(!service_socket(&space).exists(), "SIG{signal}: the socket was left behind");
        let (code, answer) = cli_json(&space, &["overview"]);
        assert_eq!((code, &answer["error"]), (1, &json!("server_unreachable")), "SIG{signal}");
    }
    // A service that was killed leaves its socket; the next one takes over.
    drop(Service::start(&space));
    assert!(service_socket(&space).exists(), "a killed service cannot tidy up");
    let _next = Service::start(&space);
    assert_eq!(cli_json(&space, &["overview"]).0, 0);
}

/// `my_turn` with `wait` holds its call open for up to 50 seconds. A service that is told to stop
/// gives the calls under way its grace (5 s) and no more, so the watch does not hold the stop up.
#[test]
fn an_open_watch_does_not_make_the_service_stop_take_longer_than_its_grace() {
    let space = EngineSpace::start().unwrap();
    let mut service = Service::start(&space);
    let mut watch = common::tenawa(&space)
        .args(["my_turn", "--wait", "50"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Open at the service: nothing waits, so the call has not answered.
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert!(watch.try_wait().unwrap().is_none(), "the watch ended before the service was told to stop");

    let told = std::time::Instant::now();
    service.signal("TERM");
    let status = service.wait_ended();
    let stopped_in = told.elapsed();
    assert_eq!(status.code(), Some(0), "{}", service.log());
    assert!(
        stopped_in < std::time::Duration::from_secs(10),
        "the stop took {stopped_in:?}, with a watch open that could have gone on for 48 s more"
    );
    assert!(!service_socket(&space).exists(), "the socket was left behind");
    // The watch is answered "gone", like any call a stopping service lets go of.
    let output = watch.wait_with_output().unwrap();
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!((output.status.code(), &answer["error"]), (Some(1), &json!("server_unreachable")), "{answer}");
}

/// When the service puts itself together anew (its computer was renamed), calls under way finish
/// and answer on what they started with: a watch that is open then ends with its time, not with a
/// refusal or a closed connection.
#[test]
fn an_open_watch_goes_on_to_the_end_of_its_time_when_the_service_starts_over() {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, "host = \"before\"\n");
    let mut service = Service::start(&space);
    let mut watch = common::tenawa(&space)
        .args(["my_turn", "--wait", "8"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_secs(1));
    assert!(watch.try_wait().unwrap().is_none(), "the watch ended at once");

    write_settings(&space, "host = \"after\"\n");
    service.wait_for_log("starting over");
    assert!(service.ended().is_none(), "the service goes on");
    let output = watch.wait_with_output().unwrap();
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!((output.status.code(), answer.get("error")), (Some(0), None), "{answer}\n{}", service.log());
    assert_eq!(answer["woke"], json!([]), "the time ran out, nothing new");
    // And the service that was put together anew answers new calls.
    let (code, _) = cli_json(&space, &["overview"]);
    assert_eq!(code, 0);
}

#[test]
fn with_engine_start_self_the_service_starts_a_stopped_engine() {
    let space = EngineSpace::new().unwrap();
    write_settings(&space, "engine_start = \"self\"\n");
    assert!(!space.engine_running());

    let service = Service::start(&space);
    // It is started before anything is served: the first call already works.
    assert!(space.engine_running(), "{}", service.log());
    let (code, overview) = cli_json(&space, &["overview"]);
    assert_eq!((code, &overview["hosts"][0]["connected"]), (0, &json!(true)), "{overview}");
    service.wait_for_log("started the engine");
}

#[test]
fn with_engine_start_self_the_service_starts_the_engine_again_when_it_notices_that_it_is_down() {
    let mut space = EngineSpace::start().unwrap();
    write_settings(&space, "engine_start = \"self\"\n");
    let service = Service::start(&space);
    assert_eq!(cli_json(&space, &["overview"]).0, 0);
    // The engine was there when the service started: nothing was started.
    assert!(!service.log().contains("started the engine"), "{}", service.log());

    // The engine goes away while the service runs. The service looks
    // every few seconds, notices, and starts it again by itself.
    space.stop_engine().unwrap();
    eventually("the service to start the engine again", || space.engine_running().then_some(()));
    service.wait_for_log("started the engine");
    let (code, overview) = cli_json(&space, &["overview"]);
    assert_eq!((code, &overview["hosts"][0]["connected"]), (0, &json!(true)), "{overview}");
}

#[test]
fn with_engine_start_external_the_service_never_starts_one_and_finds_it_when_it_appears() {
    for settings in ["engine_start = \"external\"\n", ""] {
        let mut space = EngineSpace::new().unwrap();
        write_settings(&space, settings);
        let service = Service::start(&space);

        let (code, answer) = cli_json(&space, &["overview"]);
        assert_eq!((code, &answer["error"]), (1, &json!("engine_down")), "{settings:?}: {answer}");
        assert!(!space.engine_running(), "{settings:?}: nothing may start the engine\n{}", service.log());
        // Neither does the command line, whatever it is asked.
        for words in [&["status"][..], &["ls"], &["attach", "t1"], &["run", "true"]] {
            cli(&space, words);
        }
        assert!(!space.engine_running(), "{settings:?}: the command line started the engine");

        // Something else starts it: the same service works from then on.
        space.start_engine().unwrap();
        let (code, overview) = cli_json(&space, &["overview"]);
        assert_eq!((code, &overview["hosts"][0]["connected"]), (0, &json!(true)), "{settings:?}: {overview}");
    }
}

#[test]
fn the_service_never_stops_the_engine() {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, "engine_start = \"self\"\n");
    let mut service = Service::start(&space);
    assert_eq!(service.stop().code(), Some(0));
    assert!(space.engine_running(), "the engine outlives the service");
}

#[test]
fn status_says_what_is_there_and_what_is_not() {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, "engine_start = \"external\"\nstart_mode = \"ask\"\n");

    // Without the service: it says so, and still knows the rest.
    let (code, down) = cli_json(&space, &["status", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(down["service"], json!({"running": false}));
    assert_eq!(down["engine"]["state"], "running");
    assert_eq!(down["engine"]["engine_start"], "external");
    assert_eq!(down["start_mode"], "ask");
    assert_eq!(
        (&down["role"], &down["outside_address"], &down["capture"]),
        (&json!(null), &json!(null), &json!(null))
    );

    let service = Service::start(&space);
    let (_, up) = cli_json(&space, &["status", "--json"]);
    assert_eq!(up["service"]["running"], true);
    assert_eq!(up["service"]["pid"], service.pid());
    assert_eq!(up["connections"], 0);
    assert_eq!(up["alert_targets"], json!([]));
    assert_eq!(up["last_error"], json!(null));

    let (code, text, _) = cli(&space, &["status"]);
    assert_eq!(code, 0);
    for expected in [
        "Engine:",
        "running, version",
        "(engine_start: external)",
        &format!("pid {}", service.pid()),
        "Role:             none",
        "Start mode:       ask",
        "Last error:       none",
    ] {
        assert!(text.contains(expected), "`{expected}` missing from:\n{text}");
    }
    // In Korean when that is the language.
    write_settings(&space, "language = \"ko\"\n");
    let (_, korean, _) = cli(&space, &["status"]);
    assert!(korean.contains("엔진:") && korean.contains("없음"), "{korean}");
}

#[test]
fn calls_that_could_not_be_written_to_the_history_are_counted_by_status() {
    let space = EngineSpace::start().unwrap();
    let _service = Service::start(&space);
    let (_, before) = cli_json(&space, &["status", "--json"]);
    assert_eq!(before["unrecorded_calls"], json!(0), "{before}");
    let (_, text, _) = cli(&space, &["status"]);
    assert!(!text.contains("Unrecorded calls"), "{text}");

    // Something that is not a file sits where the history file belongs:
    // the next call is answered, and cannot be written down.
    let history = space.data_dir().join("history.jsonl");
    let _ = std::fs::remove_file(&history);
    std::fs::create_dir_all(&history).unwrap();
    let (code, overview) = cli_json(&space, &["overview"]);
    assert_eq!(code, 0, "{overview}");

    let (_, after) = cli_json(&space, &["status", "--json"]);
    assert_eq!(after["unrecorded_calls"], json!(1), "{after}");
    let (_, text, _) = cli(&space, &["status"]);
    assert!(
        text.contains("Unrecorded calls:  1 (not written to the call history since the service started)"),
        "{text}"
    );
    write_settings(&space, "language = \"ko\"\n");
    let (_, korean, _) = cli(&space, &["status"]);
    assert!(korean.contains("기록 못 한 호출:  1 (서비스가 켜진 뒤 호출 기록에 쓰지 못함)"), "{korean}");
}

#[test]
fn a_failed_engine_start_is_the_last_error_and_the_service_still_answers() {
    let mut space = EngineSpace::new().unwrap();
    write_settings(&space, "engine_start = \"self\"\n");
    // A login shell that cannot start anything.
    let mut service = Service::spawn_with(&space, &[("SHELL", "/usr/bin/false")]);
    service.wait_ready();
    let status = eventually("the service to say what went wrong", || {
        let (_, status) = cli_json(&space, &["status", "--json"]);
        status["last_error"].is_string().then_some(status)
    });
    assert!(status["last_error"].as_str().unwrap().contains("could not be started"), "{status}");
    assert_eq!(status["service"]["running"], true);
    assert_eq!(status["engine"]["state"], "down");
    assert!(!space.engine_running());
    service.wait_for_log("could not be started");

    // Something else starts the engine: the service notices within a few
    // seconds that it answers, and the error is not shown any more.
    space.start_engine().unwrap();
    let status = eventually("the last error to be taken back", || {
        let (_, status) = cli_json(&space, &["status", "--json"]);
        status["last_error"].is_null().then_some(status)
    });
    assert_eq!(status["engine"]["state"], "running", "{status}");
}

#[test]
fn what_keeps_alerts_from_going_out_is_the_last_error_of_status_until_it_is_fixed() {
    let space = EngineSpace::start().unwrap();
    let _service = Service::start(&space);
    let last_error = || cli_json(&space, &["status", "--json"]).1["last_error"].clone();
    assert_eq!(last_error(), Value::Null);
    // The alert watcher looks when the engine reports a change (and every
    // 30 seconds anyway): a session that starts makes it look now.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let look = |name: &str| {
        runtime.block_on(common::plain_session(&space, name, Default::default()));
        std::thread::sleep(std::time::Duration::from_millis(300));
    };

    // A pattern that is no pattern: no webhook can leave.
    write_settings(&space, "[redaction]\nextra_patterns = [\"(\"]\n");
    look("one");
    let shown = eventually("the trouble to show in status", || {
        let shown = last_error();
        shown.is_string().then_some(shown)
    });
    assert_eq!(
        shown,
        "Alerts: a redaction pattern of the settings is not valid: no webhook is sent until it is fixed."
    );

    // Fixed: after a round of the watcher without it, it is not shown any more.
    write_settings(&space, "");
    for name in ["two", "three", "four"] {
        look(name);
    }
    eventually("the trouble to be over", || (last_error() == Value::Null).then_some(()));
}

#[test]
fn the_inside_channel_answers_one_json_line_per_request_and_never_serves_a_connection() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;

    let space = EngineSpace::start().unwrap();
    let _service = Service::start(&space);
    let stream = UnixStream::connect(service_socket(&space)).unwrap();
    let mut answers = BufReader::new(stream.try_clone().unwrap());
    let mut ask = |request: serde_json::Value| {
        (&stream).write_all(format!("{request}\n").as_bytes()).unwrap();
        let mut line = String::new();
        answers.read_line(&mut line).unwrap();
        serde_json::from_str::<serde_json::Value>(&line).unwrap()
    };

    // Several requests on one connection, each answered in turn.
    let overview = ask(json!({"op": "call", "params": {"caller": "cli", "tool": "overview"}}));
    assert_eq!(overview["ok"], true, "{overview}");
    assert_eq!(overview["result"]["hosts"][0]["connected"], true);
    // Whoever is on this channel is an inside caller: nobody can say otherwise.
    for caller in ["connection", "some-app"] {
        let refused = ask(json!({"op": "call", "params": {"caller": caller, "tool": "overview"}}));
        assert_eq!(
            (&refused["ok"], &refused["error"]["error"]),
            (&json!(false), &json!("invalid_input")),
            "{caller}"
        );
    }
    let unknown = ask(json!({"op": "approve", "params": {}}));
    assert_eq!(unknown["error"]["error"], "invalid_input");
    let status = ask(json!({"op": "status"}));
    assert_eq!(status["result"]["version"], env!("CARGO_PKG_VERSION"));
    // Only the calls that named an inside caller ran, and they are recorded as such.
    let history = ask(json!({"op": "call", "params": {"caller": "stdio", "tool": "history"}}));
    let entries = history["result"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{history}");
    assert_eq!((&entries[0]["caller_kind"], &entries[0]["tool"]), (&json!("cli"), &json!("overview")));
}

#[test]
fn with_the_engine_down_only_the_tools_that_read_tenawas_own_files_answer() {
    let space = EngineSpace::new().unwrap();
    // A start mode is chosen: nothing is refused for want of one.
    write_settings(&space, "engine_start = \"external\"\nstart_mode = \"ask\"\n");
    // A harmless user agent, so that nothing is refused for want of a default one.
    let agents = space.config_dir().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(agents.join("plain.toml"), "name = \"plain\"\nprograms = [\"sh\"]\ncommand = [\"sh\"]\n")
        .unwrap();
    // A repository with one commit, for `new_branch`.
    let repo = space.home().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for words in [
        &["init", "-q"][..],
        &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "one"],
    ] {
        let status = space.command("git").args(words).current_dir(&repo).status().unwrap();
        assert!(status.success(), "git {words:?}");
    }
    let _service = Service::start(&space);
    let home = space.home().display().to_string();
    let token = "0123456789abcdef";

    // Every tool, with an input it accepts.
    let calls: [(&str, Value); 21] = [
        ("overview", json!({})),
        ("my_turn", json!({})),
        ("look", json!({"id": "t1"})),
        ("whats_new", json!({})),
        ("history", json!({})),
        ("find_conversations", json!({"query": "hello"})),
        ("accounts", json!({})),
        ("engine_functions", json!({})),
        ("alert_targets", json!({"action": "list"})),
        ("say", json!({"id": "t1", "text": "hello"})),
        ("press", json!({"id": "t1", "keys": ["enter"], "screen_token": token})),
        ("stop_turn", json!({"id": "t1"})),
        ("mute", json!({"id": "t1", "on": true})),
        ("keep_alive", json!({"id": "t1", "on": true})),
        ("start_session", json!({"folder": home, "agent": "plain"})),
        ("open_terminal", json!({})),
        ("new_project", json!({"name": "fresh", "root": home, "agent": "plain"})),
        ("new_branch", json!({"repo": repo.display().to_string(), "branch": "b", "agent": "plain"})),
        ("end_session", json!({"id": "t1"})),
        ("engine_call", json!({"function": "terminal.list"})),
        ("file_link", json!({"action": "download", "id": "t1", "path": "chart.png"})),
    ];
    let mut named: Vec<&str> = calls.iter().map(|(tool, _)| *tool).collect();
    named.sort_unstable();
    let mut all: Vec<&str> = tenawa_core::tools::TOOLS.iter().map(|tool| tool.name).collect();
    all.sort_unstable();
    assert_eq!(named, all, "every tool is called here");

    // What reads tenawa's own files answers; `file_link` is not for the
    // command line (it never asks the engine); everything else is
    // `engine_down`.
    let answering = ["whats_new", "history", "find_conversations", "accounts", "alert_targets"];
    for (tool, input) in calls {
        let (code, answer) = cli_json(&space, &[tool, "--json", &input.to_string()]);
        if answering.contains(&tool) {
            assert_eq!((code, answer.get("error")), (0, None), "{tool}: {answer}");
        } else if tool == "file_link" {
            assert_eq!((code, &answer["error"]), (1, &json!("unsupported")), "{tool}: {answer}");
        } else {
            assert_eq!((code, &answer["error"]), (1, &json!("engine_down")), "{tool}: {answer}");
        }
    }
    assert!(!space.engine_running(), "nothing started the engine");
    // Nothing was made on the way to the engine.
    assert!(!space.home().join("fresh").exists(), "new_project made its folder");
    assert!(!space.home().join("repo-b").exists(), "new_branch made its work folder");
}

#[test]
fn the_service_takes_an_agent_definition_file_from_the_next_call_on() {
    // The engine is down: nothing is started, and a call with a known agent
    // gets as far as the engine.
    let space = EngineSpace::new().unwrap();
    write_settings(&space, "engine_start = \"external\"\nstart_mode = \"ask\"\n");
    let _service = Service::start(&space);
    let input = json!({"folder": space.home().display().to_string(), "agent": "robo"}).to_string();
    let start = || cli_json(&space, &["start_session", "--json", &input]).1["error"].clone();
    assert_eq!(start(), "unknown_agent");

    // Added while the service runs.
    let agents = space.config_dir().join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(agents.join("robo.toml"), "name = \"robo\"\nprograms = [\"robo\"]\ncommand = [\"sh\"]\n")
        .unwrap();
    assert_eq!(start(), "engine_down");
    // `tenawa agents` reads the folder the same way.
    let (_, listed) = cli_json(&space, &["agents", "--json"]);
    assert!(listed["agents"].as_array().unwrap().iter().any(|agent| agent["name"] == "robo"), "{listed}");

    // Removed while the service runs.
    std::fs::remove_file(agents.join("robo.toml")).unwrap();
    assert_eq!(start(), "unknown_agent");
}

/// The secret this computer's screen tokens are keyed with is made by the
/// service that first needs one, kept as an owner-only file in the data
/// folder and read again by the next service: a screen has the same token
/// after a restart, and the key itself is said nowhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_screen_has_the_same_token_after_the_service_was_started_again() {
    let space = EngineSpace::start().unwrap();
    let key_file = space.data_dir().join("screen-key");
    let mut service = Service::start(&space);
    let address = common::plain_session(&space, "talk", std::collections::BTreeMap::new()).await;
    let look = || {
        eventually("the screen to show the line", || {
            let (code, look) = cli_json(&space, &["look", "--id", &address]);
            (code == 0 && look["screen"].as_str().is_some_and(|screen| screen.contains("ready")))
                .then_some(look)
        })
    };
    let before = look();
    let token = before["screen_token"].as_str().unwrap().to_string();
    assert_eq!(mode_of(&key_file), 0o600, "the key is the owner's alone");
    let key = std::fs::read_to_string(&key_file).unwrap();
    assert!(key.starts_with("tnw_") && key.len() == 68, "a key as tenawa makes them");
    let random = &key["tnw_".len()..];
    assert!(!before.to_string().contains(random) && !service.log().contains(random));

    service.stop();
    let service = Service::start(&space);
    let after = look();
    assert_eq!(after["screen_token"], json!(token), "the same screen, the same token");
    assert_eq!(std::fs::read_to_string(&key_file).unwrap(), key, "the key was not made anew");
    // The token from before the restart still names the screen: the key is pressed.
    let (code, pressed) =
        cli_json(&space, &["press", "--id", &address, "--keys", "enter", "--screen-token", &token]);
    assert_eq!(code, 0, "{pressed}");
    assert!(!pressed.to_string().contains(random) && !service.log().contains(random));
}
