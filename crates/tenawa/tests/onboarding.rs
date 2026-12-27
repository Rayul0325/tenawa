#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! `tenawa doctor` with the real program, in isolated engine spaces: what
//! works, what has to be fixed and how, what is undecided or unknown.
//!
//! A computer is built from a [`Spec`] (a healthy main computer unless the
//! test changes something): a real engine or a stand-in that answers as an
//! old or a confused one, a stand-in for the service that answers the
//! `status` of the inside channel with what the test wants it to say (or no
//! service at all, or the real one), the settings, the connections, the
//! hidden marks and the call history. Every state test changes ONE thing
//! and asserts that exactly that check changed, against the same computer
//! unchanged ([`base`]). The healthy state of each check is asserted once,
//! by the test of the healthy computer, so that a guard that is broken
//! fails the test that is its own.
//!
//! The exit code is asserted where its rule is owned, and nowhere else, so
//! that breaking the rule fails one test and not every test that has a
//! check in some state: `doctor_a_service_that_is_not_running...` (a `fix`
//! is exit code 1, and the count of them) and
//! `doctor_a_stale_failed_start_session...` (an `unknown` is exit code 0).
//!
//! The second half of the file is `tenawa connect`, with the same rule for
//! its tests (see the comment where it starts).
//!
//! The last part is `tenawa setup`: the tests named `setup_*` (see the comment
//! where it starts).

mod common;
mod remote_support;

use common::{Service, TENAWA, service_socket, tenawa};
use portable_pty::{Child as PtyChild, CommandBuilder, MasterPty};
use remote_support::{App as OutsideApp, Http, Looked, entrance, form};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::SocketAddr;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tenawa_capture::line_marker;
use tenawa_core::names::Dirs;
use tenawa_core::{CallerKind, ErrorCode, Level};
use tenawa_store::chrono::{DateTime, Utc};
use tenawa_store::{HistoryEntry, Language, Mark, NewConnection, Store, load_settings};
use tenawa_testkit::EngineSpace;

// ---- stand-ins -------------------------------------------------------------------

/// A thing that listens on a Unix socket and answers each line with what
/// `answer` makes of it (`None`: the connection ends). It is gone, and its
/// socket with it, when dropped.
struct Listening {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    accepting: Option<JoinHandle<()>>,
}

impl Listening {
    fn start(path: PathBuf, answer: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Listening {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let answer = Arc::new(answer);
        let (stopped, accepting) = (
            stop.clone(),
            thread::spawn({
                let stop = stop.clone();
                move || {
                    for stream in listener.incoming().flatten() {
                        if stop.load(Ordering::SeqCst) {
                            break;
                        }
                        let answer = answer.clone();
                        thread::spawn(move || {
                            let mut writer = stream.try_clone().unwrap();
                            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                                let Some(reply) = answer(&line) else { break };
                                if writeln!(writer, "{reply}").is_err() {
                                    break;
                                }
                            }
                        });
                    }
                }
            }),
        );
        Listening { path, stop: stopped, accepting: Some(accepting) }
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.path);
        if let Some(accepting) = self.accepting.take() {
            let _ = accepting.join();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

/// What the stand-in for the service says to `status`.
fn service_status(spec: &Spec) -> Value {
    let mut status = json!({"pid": 4242, "since": "2026-03-01T10:00:00Z", "version": "0.1.0",
        "host": "studio", "unrecorded_calls": 0});
    if let Some(link) = &spec.link {
        status["link"] = link.clone();
    }
    if let Some(message) = &spec.service_last_error {
        status["last_error"] = json!({"message": message});
    }
    if let Some(seen) = &spec.last_outside_request {
        status["last_outside_request"] = seen.clone();
    }
    status
}

// ---- computers -----------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Engine {
    /// A real engine of the space.
    Running,
    /// Nothing listens where the engine's socket would be.
    Down,
    /// Something answers `hello` with a version below the minimum.
    TooOld,
    /// Something answers with what is no JSON.
    Garbled,
}

#[derive(Clone, Copy, PartialEq)]
enum Svc {
    /// A stand-in that answers `status`.
    StandIn,
    /// Nothing answers on the inside channel.
    Absent,
    /// The real service.
    Real,
}

/// One line of the call history (a `start_session` call unless `tool` says another).
#[derive(Clone)]
struct Line {
    tool: &'static str,
    at: &'static str,
    error: Option<ErrorCode>,
    session: Option<&'static str>,
    /// The computer the call was aimed at (`studio`, this one, when it names a session and this is none).
    host: Option<&'static str>,
}

#[derive(Clone)]
struct Spec {
    engine: Engine,
    svc: Svc,
    role: &'static str,
    address: Option<&'static str>,
    start_mode: Option<&'static str>,
    engine_start: Option<&'static str>,
    language: Option<&'static str>,
    main_address: Option<&'static str>,
    lines: Vec<Line>,
    /// The word the history keeps of why a failed line failed (none: no word).
    failed_kind: Option<&'static str>,
    hidden: Vec<&'static str>,
    /// The hidden marks are a file that is no JSON.
    damaged_marks: bool,
    /// The lock file of the data folder is a folder: the store cannot be opened.
    lock_is_a_folder: bool,
    /// The call history is a folder: it cannot be read.
    history_is_a_folder: bool,
    members: Vec<&'static str>,
    logins: Vec<(&'static str, Level)>,
    link: Option<Value>,
    service_last_error: Option<&'static str>,
    /// What the stand-in service says as `last_outside_request`: nothing
    /// (a service that does not say), `null`, or a time.
    last_outside_request: Option<Value>,
}

/// What is said when no `start_session` call can be counted: whether the
/// history is empty, holds only calls for other computers, or holds only calls
/// about hidden sessions. One sentence, true in all three.
const NONE_COUNTED: &str = "no `start_session` call for this computer that doctor counts (calls for other computers and for hidden sessions are not counted)";

const OLD_FAIL: Line = Line {
    tool: "start_session",
    at: "2026-03-01T09:00:00Z",
    error: Some(ErrorCode::EngineError),
    session: None,
    host: None,
};
const NEW_OK: Line =
    Line { tool: "start_session", at: "2026-03-01T10:00:00Z", error: None, session: None, host: None };

impl Spec {
    /// A main computer where everything works: an engine, a service, an
    /// outside address on port 443 under a path, a start mode, a call
    /// history of one `start_session` call, which succeeded (so that no test but
    /// the one about "the most recent" depends on which of several lines is).
    fn healthy() -> Spec {
        Spec {
            engine: Engine::Running,
            svc: Svc::StandIn,
            role: "main",
            address: Some("https://studio.example/tenawa"),
            start_mode: Some("ask"),
            engine_start: None,
            language: None,
            main_address: None,
            lines: vec![NEW_OK],
            failed_kind: None,
            hidden: Vec::new(),
            damaged_marks: false,
            lock_is_a_folder: false,
            history_is_a_folder: false,
            members: Vec::new(),
            logins: Vec::new(),
            link: None,
            service_last_error: None,
            last_outside_request: None,
        }
    }

    /// A computer joined to a main computer that it reaches.
    fn joined() -> Spec {
        Spec {
            role: "member",
            address: None,
            main_address: Some("https://main.example/tenawa"),
            link: Some(json!({"role": "member", "reached": true, "refused": false, "main_host": "studio"})),
            ..Spec::healthy()
        }
    }

    /// A main computer with one computer joined, which is connected.
    fn with_a_joined_computer() -> Spec {
        Spec {
            members: vec!["mb"],
            link: Some(json!({"role": "main", "computers": [{"host": "mb", "connected": true}]})),
            ..Spec::healthy()
        }
    }

    fn settings(&self) -> String {
        let mut text = format!("host = \"studio\"\nrole = \"{}\"\n", self.role);
        for (key, value) in [
            ("start_mode", self.start_mode),
            ("engine_start", self.engine_start),
            ("language", self.language),
            ("main_address", self.main_address),
        ] {
            if let Some(value) = value {
                text.push_str(&format!("{key} = \"{value}\"\n"));
            }
        }
        if let Some(address) = self.address {
            text.push_str(&format!("\n[outside]\naddress = \"{address}\"\nmade_by = \"manual\"\n"));
        }
        text
    }
}

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
}

/// A computer built from a [`Spec`]: its isolated space, and the stand-ins
/// and the service that must outlive the commands that are run on it.
/// (Fields are dropped from the top: the stand-ins and the service must be
/// gone before the space deletes their sockets and folders.)
struct Computer {
    _real: Option<Service>,
    _stand_in: Option<Listening>,
    _stand_in_engine: Option<Listening>,
    engine_socket: Option<PathBuf>,
    space: EngineSpace,
}

impl Computer {
    fn new(spec: &Spec) -> Computer {
        let space =
            if spec.engine == Engine::Running { EngineSpace::start() } else { EngineSpace::new() }.unwrap();
        std::fs::create_dir_all(space.config_dir()).unwrap();
        std::fs::write(space.config_dir().join(tenawa_store::SETTINGS_FILE), spec.settings()).unwrap();
        let dirs = Dirs { config: space.config_dir(), data: space.data_dir() };
        let store = Store::open(&dirs).unwrap();
        for line in &spec.lines {
            store
                .append_history(&HistoryEntry {
                    at: at(line.at),
                    caller: "cli".to_string(),
                    caller_kind: CallerKind::Cli,
                    tool: line.tool.to_string(),
                    host: line.host.or(line.session.map(|_| "studio")).map(str::to_string),
                    session: line.session.map(str::to_string),
                    ok: line.error.is_none(),
                    error: line.error,
                    ms: 12,
                    kind: line.error.and(spec.failed_kind).map(str::to_string),
                })
                .unwrap();
        }
        for session in &spec.hidden {
            store.set_mark(Mark::Hidden, session).unwrap();
        }
        if spec.damaged_marks {
            std::fs::write(space.data_dir().join("marks.json"), "this is not JSON").unwrap();
        }
        let now = at("2026-03-01T10:30:00Z");
        for host in &spec.members {
            store.create_connection(NewConnection::Member { host: host.to_string() }, now).unwrap();
        }
        for (name, level) in &spec.logins {
            store
                .create_connection(NewConnection::Login { name: name.to_string(), level: *level }, now)
                .unwrap();
        }
        drop(store);
        if spec.lock_is_a_folder {
            std::fs::remove_file(space.data_dir().join(".lock")).unwrap();
            std::fs::create_dir(space.data_dir().join(".lock")).unwrap();
        }
        if spec.history_is_a_folder {
            let history = space.data_dir().join("history.jsonl");
            let _ = std::fs::remove_file(&history);
            std::fs::create_dir(&history).unwrap();
        }

        let (engine_socket, stand_in_engine) = match spec.engine {
            Engine::Running | Engine::Down => (None, None),
            Engine::TooOld | Engine::Garbled => {
                let path = space.root().join("stand-in-engine.sock");
                let too_old = spec.engine == Engine::TooOld;
                let listening = Listening::start(path.clone(), move |line| {
                    if !too_old {
                        return Some("this is no JSON".to_string());
                    }
                    let id = serde_json::from_str::<Value>(line).ok()?["id"].clone();
                    Some(
                        json!({"jsonrpc": "2.0", "id": id,
                        "result": {"version": "0.1.2", "generation": 1, "framed": false}})
                        .to_string(),
                    )
                });
                (Some(path), Some(listening))
            }
        };
        let (real, stand_in) = match spec.svc {
            Svc::Absent => (None, None),
            Svc::Real => (Some(Service::start(&space)), None),
            Svc::StandIn => {
                let status = service_status(spec);
                let listening = Listening::start(service_socket(&space), move |line| {
                    let asked = serde_json::from_str::<Value>(line).ok()?;
                    Some(match asked["op"].as_str() {
                        Some("status") => json!({"ok": true, "result": status}).to_string(),
                        _ => {
                            json!({"ok": false, "error": {"error": "invalid_input", "message": "no such op"}})
                                .to_string()
                        }
                    })
                });
                (None, Some(listening))
            }
        };
        Computer { space, engine_socket, _real: real, _stand_in: stand_in, _stand_in_engine: stand_in_engine }
    }

    /// `tenawa doctor <args>` here: exit code, standard output, standard error.
    fn doctor_in(&self, zone: Option<&str>, args: &[&str]) -> (i32, String, String) {
        let mut command = tenawa(&self.space);
        command.arg("doctor").args(args).stdin(Stdio::null());
        if let Some(socket) = &self.engine_socket {
            command.env("HC_SOCKET", socket);
        }
        if let Some(zone) = zone {
            command.env("TZ", zone);
        }
        let output = command.output().unwrap();
        (
            output.status.code().unwrap_or(-1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    fn doctor(&self, args: &[&str]) -> (i32, String, String) {
        self.doctor_in(None, args)
    }

    /// `tenawa status <args>` here.
    fn status(&self, args: &[&str]) -> (i32, String, String) {
        let mut command = tenawa(&self.space);
        command.arg("status").args(args).stdin(Stdio::null());
        let output = command.output().unwrap();
        (
            output.status.code().unwrap_or(-1),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    /// `tenawa doctor --json`: the exit code and the object.
    fn json(&self) -> (i32, Value) {
        let (code, out, err) = self.doctor(&["--json"]);
        let value = serde_json::from_str(&out)
            .unwrap_or_else(|error| panic!("no JSON ({error}) in `{out}`; `{err}`"));
        (code, value)
    }
}

/// The state of each check: id to `ok`, `fix` or `unknown`.
fn states(json: &Value) -> BTreeMap<String, String> {
    json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|check| {
            (check["check"].as_str().unwrap().to_string(), check["state"].as_str().unwrap().to_string())
        })
        .collect()
}

fn check<'a>(json: &'a Value, id: &str) -> &'a Value {
    json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["check"] == id)
        .unwrap_or_else(|| panic!("no check {id} in {json}"))
}

/// The states of the healthy computer.
fn base() -> &'static BTreeMap<String, String> {
    static BASE: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    BASE.get_or_init(|| states(&Computer::new(&Spec::healthy()).json().1))
}

/// `after` is `before` in every check but `id`, which is `wanted`.
fn only_changed(before: &BTreeMap<String, String>, after: &BTreeMap<String, String>, id: &str, wanted: &str) {
    assert_eq!(after.get(id).map(String::as_str), Some(wanted), "{id}: {after:?}");
    let mut kept = after.clone();
    let mut then = before.clone();
    kept.remove(id);
    then.remove(id);
    assert_eq!(kept, then, "something besides `{id}` changed");
}

/// A healthy computer with one thing changed: what the states of its checks
/// say, and the whole answer.
fn changed(change: impl FnOnce(&mut Spec)) -> (BTreeMap<String, String>, Value) {
    let mut spec = Spec::healthy();
    change(&mut spec);
    let (_, json) = Computer::new(&spec).json();
    (states(&json), json)
}

/// The same for a state that only another healthy computer has: the states
/// of the computer `from` says, and of the one `change` makes of it.
fn changed_from(
    from: Spec,
    change: impl FnOnce(&mut Spec),
) -> (BTreeMap<String, String>, BTreeMap<String, String>, Value) {
    let before = states(&Computer::new(&from).json().1);
    let mut spec = from;
    change(&mut spec);
    let (_, json) = Computer::new(&spec).json();
    (before, states(&json), json)
}

// ---- the healthy computer, the shape of the answer ------------------------------------

#[test]
fn doctor_a_healthy_main_computer_is_ok_in_every_check() {
    let (_, json) = Computer::new(&Spec::healthy()).json();
    let ids: Vec<&str> =
        json["checks"].as_array().unwrap().iter().map(|check| check["check"].as_str().unwrap()).collect();
    assert_eq!(ids, ["engine", "service", "outside_address", "start_session", "start_mode", "last_error"]);
    for id in ids {
        assert_eq!(check(&json, id)["state"], "ok", "{id}: {}", check(&json, id));
    }
    // An address that names port 443 is what one without a port is: `ok`.
    let (_, json) = changed(|spec| spec.address = Some("https://studio.example:443/tenawa"));
    let address = check(&json, "outside_address");
    assert_eq!(address["state"], "ok", "{address}");
    assert!(address["text"].as_str().unwrap().contains("(port 443)"), "{address}");
}

#[test]
fn doctor_json_is_one_object_with_checks_connections_to_fix_and_next() {
    let (_, json) = Computer::new(&Spec::healthy()).json();
    let mut keys: Vec<&str> = json.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["checks", "connections", "next", "to_fix"]);
    assert!(json["to_fix"].is_u64() && json["next"].is_string() && json["connections"].is_array(), "{json}");
    for check in json["checks"].as_array().unwrap() {
        // A check that is not a `fix` has no way to fix it.
        let mut keys: Vec<&str> = check.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["check", "state", "text"], "{check}");
        assert!(["ok", "fix", "unknown"].contains(&check["state"].as_str().unwrap()), "{check}");
        assert!(check["text"].is_string(), "{check}");
    }
}

#[test]
fn doctor_creates_nothing_for_a_look_and_stays_inside_the_test_space() {
    let space = EngineSpace::new().unwrap();
    // The environment of the space (its engine session, its runtime folder,
    // its home): on no platform can the command find a real engine's socket
    // with it. Only tenawa's own two folders are moved to where nothing is.
    let nowhere = space.root().join("nowhere");
    let (config, data) = (nowhere.join("config"), nowhere.join("data"));
    let output = space
        .command(TENAWA)
        .env("TENAWA_CONFIG_DIR", &config)
        .env("TENAWA_DATA_DIR", &data)
        .arg("doctor")
        .arg("--json")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(json["checks"].as_array().is_some_and(|checks| !checks.is_empty()), "{json}");
    assert_eq!(check(&json, "engine")["text"], "not running", "the space has no engine running: {json}");
    assert!(!config.exists() && !data.exists(), "a look must not create tenawa's folders");
}

// ---- engine -----------------------------------------------------------------------

#[test]
fn doctor_an_engine_that_is_not_running_is_a_fix_that_says_only_what_the_code_knows() {
    let (states, json) = changed(|spec| spec.engine = Engine::Down);
    only_changed(base(), &states, "engine", "fix");
    assert!(check(&json, "engine")["fix"].as_str().is_some_and(|fix| !fix.is_empty()), "{json}");
    let said = |start: Option<&'static str>, svc: Svc| {
        let spec = Spec { engine: Engine::Down, engine_start: start, svc, ..Spec::healthy() };
        let (_, json) = Computer::new(&spec).json();
        check(&json, "engine")["fix"].as_str().unwrap().to_string()
    };
    // The service starts the engine: how it tries again, and where the reason
    // may be told, when the service runs; that it does not run, when it does not.
    let running = said(Some("self"), Svc::StandIn);
    assert!(
        running.starts_with("`engine_start` is `self`: the service starts the engine, and tries again after a wait that doubles from 5 seconds up to 5 minutes."),
        "{running}"
    );
    assert!(running.contains("`Last error` of `tenawa status` may say why"), "{running}");
    assert!(
        running.contains("It looks for `hc` on the PATH of your login shell, and then in ~/.local/bin."),
        "{running}"
    );
    let down = said(Some("self"), Svc::Absent);
    assert!(down.contains("once it runs, and the service is not running (see the line for it)"), "{down}");
    assert!(!down.contains("Last error") && !down.contains("starts the engine, and tries again"), "{down}");
    // Nobody here starts it: nothing is said of an app, or of the service.
    for other in [said(Some("external"), Svc::StandIn), said(None, Svc::Absent)] {
        assert!(other.starts_with("tenawa does not start the engine here"), "{other}");
        assert!(
            other.contains("--engine-start self")
                && !other.contains("Herdr")
                && !other.contains("Last error"),
            "{other}"
        );
    }
}

#[test]
fn doctor_an_engine_that_is_too_old_is_a_fix_with_the_way_to_upgrade_it() {
    let (states, json) = changed(|spec| spec.engine = Engine::TooOld);
    only_changed(base(), &states, "engine", "fix");
    let engine = check(&json, "engine");
    assert!(engine["text"].as_str().unwrap().contains("too old"), "{engine}");
    assert_eq!(engine["fix"], "Upgrade the engine with `hc update`.");
}

#[test]
fn doctor_an_engine_that_cannot_be_understood_is_unknown_not_a_fix() {
    let (states, _) = changed(|spec| spec.engine = Engine::Garbled);
    only_changed(base(), &states, "engine", "unknown");
}

// ---- service: works with it down, and what a fix does -----------------------------------

#[test]
fn doctor_a_service_that_is_not_running_is_a_fix_the_command_still_answers_and_the_exit_code_is_1() {
    let computer = Computer::new(&Spec { svc: Svc::Absent, ..Spec::healthy() });
    let (code, out, err) = computer.doctor(&["--json"]);
    assert_eq!(err, "", "it works with the service down");
    let json: Value = serde_json::from_str(&out).unwrap();
    only_changed(base(), &states(&json), "service", "fix");
    // The way to fix it is the line `tenawa status` gives for the same.
    let service = check(&json, "service");
    assert!(service["fix"].as_str().unwrap().contains("`tenawa serve` starts it now"), "{service}");
    // One thing to fix: the exit code is 1, and the last line says how many.
    assert_eq!((code, &json["to_fix"]), (1, &json!(1)), "{json}");
    assert_eq!(json["next"], "1 thing to fix (the lines marked ✘).");
    // The same, for a person: the line with its way to fix it, and `Next:` last.
    let (code, text, _) = computer.doctor(&[]);
    assert_eq!(code, 1);
    assert!(
        text.contains("✘ Service") && text.contains("How to fix: `tenawa serve` starts it now"),
        "{text}"
    );
    assert_eq!(text.lines().last().unwrap(), "Next: 1 thing to fix (the lines marked ✘).");
    // In Korean, with the same way to fix it.
    let korean = Computer::new(&Spec { language: Some("ko"), svc: Svc::Absent, ..Spec::healthy() });
    let (code, text, _) = korean.doctor(&[]);
    assert_eq!(code, 1);
    assert!(
        text.contains("✘ 서비스") && text.contains("고치는 법: `tenawa serve` 는 지금 이 터미널에서 켜고"),
        "{text}"
    );
    assert_eq!(text.lines().last().unwrap(), "다음: 고칠 것이 1개 있습니다 (✘ 줄).");
}

#[test]
fn doctor_the_real_service_is_running_and_the_computer_is_healthy() {
    let computer = Computer::new(&Spec { svc: Svc::Real, ..Spec::healthy() });
    let (_, json) = computer.json();
    assert_eq!(check(&json, "service")["state"], "ok", "{json}");
    assert!(check(&json, "service")["text"].as_str().unwrap().starts_with("running (pid "), "{json}");
}

// ---- outside address ----------------------------------------------------------------

#[test]
fn doctor_an_address_on_another_port_is_unknown_and_points_to_the_guide() {
    let (states, json) = changed(|spec| spec.address = Some("https://studio.example:8443/tenawa"));
    only_changed(base(), &states, "outside_address", "unknown");
    let text = check(&json, "outside_address")["text"].as_str().unwrap();
    assert!(text.contains(":8443/tenawa (port 8443)"), "{text}");
    assert!(
        text.contains("do not take an address on a port other than 443") && text.contains("guide/connect.md"),
        "{text}"
    );
}

#[test]
fn doctor_an_address_whose_port_cannot_be_read_is_unknown() {
    let (states, json) = changed(|spec| spec.address = Some("https://studio.example:nope"));
    only_changed(base(), &states, "outside_address", "unknown");
    assert!(
        check(&json, "outside_address")["text"].as_str().unwrap().contains("its port could not be read"),
        "{json}"
    );
}

#[test]
fn doctor_an_address_that_is_not_a_plain_address_is_never_shown() {
    // A user part with a password, a query, a fragment, an address that is
    // not https, an address with brackets: none is one the entrance uses, and
    // none may be printed (it may carry a secret).
    for address in [
        "https://user:s3cr3t-pw@studio.example/tenawa",
        "https://studio.example/tenawa?token=s3cr3t-pw",
        "https://studio.example/tenawa#s3cr3t-pw",
        "http://studio.example/s3cr3t-pw",
        "https://[2001:db8::1]:8443/s3cr3t-pw",
    ] {
        let computer = Computer::new(&Spec { address: Some(address), ..Spec::healthy() });
        let (_, out, _) = computer.doctor(&["--json"]);
        let json: Value = serde_json::from_str(&out).unwrap();
        only_changed(base(), &states(&json), "outside_address", "unknown");
        assert!(!out.contains("s3cr3t") && !out.contains("studio.example"), "{address}: {out}");
        let said = check(&json, "outside_address")["text"].as_str().unwrap();
        assert!(said.starts_with("not usable ("), "{said}");
        assert!(said.contains("plain `https://host[:port][/path]` address"), "{said}");
        let (_, text, _) = computer.doctor(&[]);
        assert!(!text.contains("s3cr3t") && !text.contains("studio.example"), "{address}: {text}");
        assert!(text.contains("tenawa address set https://<its address>"), "{text}");
    }
}

#[test]
fn doctor_status_shows_an_address_that_is_not_a_plain_address_as_not_usable() {
    // `tenawa status` is the other place an outside address is printed: the
    // same words, text and JSON, never the address (it may carry a secret).
    let secret = "https://user:s3cr3t-pw@studio.example/tenawa";
    let computer = Computer::new(&Spec { address: Some(secret), ..Spec::healthy() });
    let (_, text, _) = computer.status(&[]);
    assert!(
        text.contains("Outside address:  not usable (the address in the settings is not a plain"),
        "{text}"
    );
    let (_, json, _) = computer.status(&["--json"]);
    assert!(
        !text.contains("s3cr3t") && !json.contains("s3cr3t") && !json.contains("studio.example"),
        "{text}{json}"
    );
    let json: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["outside_address"], Value::Null, "{json}");
    // A plain address, even on another port, is shown as it was.
    let plain =
        Computer::new(&Spec { address: Some("https://studio.example:8443/tenawa"), ..Spec::healthy() });
    let (_, text, _) = plain.status(&[]);
    assert!(text.contains("Outside address:  https://studio.example:8443/tenawa\n"), "{text}");
    let (_, json, _) = plain.status(&["--json"]);
    let json: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["outside_address"], "https://studio.example:8443/tenawa");
}

#[test]
fn doctor_a_main_address_that_is_not_a_plain_address_is_never_shown() {
    // A hand-edited settings file: a user part with a password and a query. The
    // check goes on saying what the code knows about reaching the main computer.
    let address = "https://user:s3cr3t-pw@main.example/x?token=s3cr3t-zz";
    let computer = Computer::new(&Spec { main_address: Some(address), ..Spec::joined() });
    let (_, out, _) = computer.doctor(&["--json"]);
    let json: Value = serde_json::from_str(&out).unwrap();
    let main = check(&json, "main_computer");
    assert_eq!(main["state"], "ok", "{main}");
    assert_eq!(
        main["text"],
        "an address that is not shown (the one in the settings is not a plain `https://` address) (reached)"
    );
    let (_, text, _) = computer.doctor(&[]);
    assert!(text.contains("an address that is not shown (the one in the settings is not a plain"), "{text}");
    for shown in [out.as_str(), text.as_str()] {
        for secret in ["user", "s3cr3t", "main.example"] {
            assert!(!shown.contains(secret), "`{secret}` shown:\n{shown}");
        }
    }
    // Not reached: the way to fix it is still said, and the address is still not shown.
    let spec = Spec {
        main_address: Some(address),
        link: Some(json!({"role": "member", "reached": false, "refused": false})),
        ..Spec::joined()
    };
    let (_, text, _) = Computer::new(&spec).doctor(&[]);
    assert!(
        text.contains("✘ Main computer") && text.contains("not reached") && !text.contains("s3cr3t"),
        "{text}"
    );
}

#[test]
fn doctor_status_shows_a_main_address_that_is_not_a_plain_address_as_not_shown() {
    let address = "https://user:s3cr3t-pw@main.example/x?token=s3cr3t-zz";
    let computer = Computer::new(&Spec { main_address: Some(address), ..Spec::joined() });
    let (_, text, _) = computer.status(&[]);
    assert!(
        text.contains("Main computer:    an address that is not shown (the one in the settings is not a plain `https://` address) (reached)"),
        "{text}"
    );
    let (_, out, _) = computer.status(&["--json"]);
    for shown in [out.as_str(), text.as_str()] {
        for secret in ["user", "s3cr3t", "main.example"] {
            assert!(!shown.contains(secret), "`{secret}` shown:\n{shown}");
        }
    }
    let json: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(json["main"]["address"], Value::Null, "{json}");
    assert_eq!(json["main"]["reached"], true, "{json}");
    // A plain address is shown as it was.
    let plain = Computer::new(&Spec::joined());
    let (_, text, _) = plain.status(&[]);
    assert!(text.contains("Main computer:    https://main.example/tenawa (reached)"), "{text}");
    let (_, out, _) = plain.status(&["--json"]);
    let json: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(json["main"]["address"], "https://main.example/tenawa");
}

#[test]
fn doctor_a_joined_computer_has_no_outside_address_check() {
    let (_, json) = Computer::new(&Spec::joined()).json();
    let ids: Vec<String> = states(&json).into_keys().collect();
    assert!(!ids.contains(&"outside_address".to_string()), "{ids:?}");
    assert!(ids.contains(&"main_computer".to_string()), "{ids:?}");
}

// ---- starting agents: what the call history says ---------------------------------------

#[test]
fn doctor_a_stale_failed_start_session_is_unknown_and_does_not_make_the_exit_code_1() {
    let spec = Spec {
        lines: vec![Line {
            tool: "start_session",
            at: "2026-03-01T10:00:00Z",
            error: Some(ErrorCode::EngineError),
            session: None,
            host: None,
        }],
        ..Spec::healthy()
    };
    let computer = Computer::new(&spec);
    let (code, json) = computer.json();
    only_changed(base(), &states(&json), "start_session", "unknown");
    // Nothing is known to be broken: nothing to fix, and the exit code is 0.
    assert_eq!((code, &json["to_fix"]), (0, &json!(0)), "{json}");
    let (code, text, _) = computer.doctor(&[]);
    assert_eq!(code, 0, "{text}");
    // The failure is shown with its code and its time (UTC in JSON), and says
    // no more than the history knows.
    let said = check(&json, "start_session")["text"].as_str().unwrap();
    assert!(said.contains("failed: engine_error (2026-03-01T10:00:00Z)"), "{said}");
    assert!(
        said.contains("does not say which agent or why") && said.contains("Agent definition files"),
        "{said}"
    );
}

/// A failed start session line that holds a word, as the doctor shows it.
fn failed_start_with(word: &'static str, language: Option<&'static str>) -> Spec {
    let line = Line {
        tool: "start_session",
        at: "2026-03-01T10:00:00Z",
        error: Some(ErrorCode::EngineError),
        session: None,
        host: None,
    };
    Spec { lines: vec![line], failed_kind: Some(word), language, ..Spec::healthy() }
}

/// The word `program_not_found` says what the launcher knows (code 127: the program, or an
/// interpreter it needs, was not found) and the advice names both.
#[test]
fn doctor_a_failed_start_session_with_program_not_found_names_the_program_and_its_interpreter() {
    let spec = failed_start_with("program_not_found", None);
    let (_, json) = Computer::new(&spec).json();
    let said = check(&json, "start_session")["text"].as_str().unwrap();
    assert!(said.contains("failed: engine_error, program_not_found (2026-03-01T10:00:00Z)"), "{said}");
    assert!(
        said.contains("the program, or an interpreter it needs") && said.contains("engine's search path"),
        "{said}"
    );
    assert!(
        said.contains("names the full path of the program and of its interpreter")
            && said.contains("Agent definition files"),
        "{said}"
    );
    assert!(!said.contains("no program of that name"), "{said}");
    let (_, text, _) = Computer::new(&failed_start_with("program_not_found", Some("ko"))).doctor(&[]);
    assert!(text.contains("engine_error, program_not_found"), "{text}");
    assert!(text.contains("프로그램이나 그것이 필요로 하는 인터프리터"), "{text}");
    assert!(text.contains("프로그램과 그 인터프리터의 전체 경로를 적은 정의 파일"), "{text}");
}

/// A word other than `program_not_found` is the reason the history has: the sentence does not
/// say that the history lacks the reason, only what it lacks (which agent, and any text).
#[test]
fn doctor_a_failed_start_session_with_another_word_does_not_say_the_history_has_no_why() {
    let spec = failed_start_with("blocked", None);
    let (_, json) = Computer::new(&spec).json();
    let said = check(&json, "start_session")["text"].as_str().unwrap();
    assert!(said.contains("failed: engine_error, blocked (2026-03-01T10:00:00Z)"), "{said}");
    assert!(
        said.contains(
            "The word is the one reason the history keeps of this failure; the history does not say which agent, and holds no text."
        ),
        "{said}"
    );
    assert!(!said.contains("or why"), "{said}");
    let (_, text, _) = Computer::new(&failed_start_with("blocked", Some("ko"))).doctor(&[]);
    assert!(
        text.contains("이 낱말이 기록에 남는 이 실패의 이유의 전부입니다. 기록에는 어느 에이전트인지가 없고 글도 없습니다."),
        "{text}"
    );
    assert!(!text.contains("왜 실패했는지가 없습니다"), "{text}");
}

/// A word that is no word of the shape the history keeps is left out, and the older sentence stays.
#[test]
fn doctor_a_failed_start_session_with_a_word_of_no_shape_shows_no_word() {
    let spec = failed_start_with("Not A Word", None);
    let (_, json) = Computer::new(&spec).json();
    let said = check(&json, "start_session")["text"].as_str().unwrap();
    assert!(said.contains("failed: engine_error (2026") && !said.contains("Not A Word"), "{said}");
    assert!(said.contains("does not say which agent or why"), "{said}");
}

#[test]
fn doctor_a_main_computer_without_an_outside_address_is_unknown() {
    let (states, _) = changed(|spec| spec.address = None);
    only_changed(base(), &states, "outside_address", "unknown");
}

#[test]
fn doctor_a_computer_whose_history_holds_no_start_session_call_is_unknown_with_one_sentence() {
    let (states, json) = changed(|spec| spec.lines = Vec::new());
    only_changed(base(), &states, "start_session", "unknown");
    assert_eq!(check(&json, "start_session")["text"], NONE_COUNTED);
}

#[test]
fn doctor_the_most_recent_start_session_call_is_the_one_shown() {
    let (_, json) = changed(|spec| spec.lines = vec![OLD_FAIL, NEW_OK]);
    let said = check(&json, "start_session")["text"].as_str().unwrap();
    assert!(
        said.starts_with("the last `start_session` call counted succeeded (2026-03-01T10:00:00Z)"),
        "{said}"
    );
    // Written in the other order, the same: it is the time that decides.
    let (_, json) = changed(|spec| spec.lines = vec![NEW_OK, OLD_FAIL]);
    let said = check(&json, "start_session")["text"].as_str().unwrap();
    assert!(
        said.starts_with("the last `start_session` call counted succeeded (2026-03-01T10:00:00Z)"),
        "{said}"
    );
}

#[test]
fn doctor_only_calls_of_start_session_count_as_starts() {
    // The newest call of the history is another tool's, and succeeded.
    let say = Line { tool: "say", at: "2026-03-01T11:00:00Z", error: None, session: None, host: None };
    let (_, json) = changed(|spec| spec.lines = vec![OLD_FAIL, say.clone()]);
    let said = check(&json, "start_session")["text"].as_str().unwrap();
    assert!(said.contains("failed: engine_error (2026-03-01T09:00:00Z)"), "{said}");
    // Alone, it is no start at all.
    let (_, json) = changed(|spec| spec.lines = vec![say.clone()]);
    assert_eq!(check(&json, "start_session")["text"], NONE_COUNTED);
}

#[test]
fn doctor_a_start_session_call_about_a_hidden_session_is_not_counted() {
    // The newest line succeeded, but it is about a session that is hidden:
    // it is as if it were not there, and the one before it (failed) is the
    // last one that counts.
    let hidden = Line {
        tool: "start_session",
        at: "2026-03-01T11:00:00Z",
        error: None,
        session: Some("t_hidden"),
        host: None,
    };
    let (_, json) = changed(|spec| {
        spec.lines = vec![OLD_FAIL, hidden.clone()];
        spec.hidden = vec!["t_hidden"];
    });
    let said = check(&json, "start_session")["text"].as_str().unwrap();
    assert!(said.contains("failed: engine_error (2026-03-01T09:00:00Z)"), "{said}");
    // The same line, when the session is not hidden, is counted.
    let (_, json) = changed(|spec| spec.lines = vec![hidden.clone()]);
    let said = check(&json, "start_session")["text"].as_str().unwrap();
    assert!(
        said.starts_with("the last `start_session` call counted succeeded (2026-03-01T11:00:00Z)"),
        "{said}"
    );
    // When it is the only line, the sentence is the one of an empty history,
    // and says nothing of what is hidden.
    let (_, json) = changed(|spec| {
        spec.lines = vec![hidden.clone()];
        spec.hidden = vec!["t_hidden"];
    });
    assert_eq!(check(&json, "start_session")["text"], NONE_COUNTED);
}

#[test]
fn doctor_a_start_session_call_aimed_at_another_computer_is_not_counted_whatever_it_names() {
    // One rule: the check is about starts on this computer. A call for
    // another computer is not counted, with a session name or without, in
    // success or in failure.
    let elsewhere = |at, error, session| Line { tool: "start_session", at, error, session, host: Some("mb") };
    let named_ok = elsewhere("2026-03-01T11:00:00Z", None, Some("t9"));
    let unnamed_fail = elsewhere("2026-03-01T12:00:00Z", Some(ErrorCode::Timeout), None);
    let (_, json) = changed(|spec| spec.lines = vec![OLD_FAIL, named_ok.clone(), unnamed_fail.clone()]);
    let said = check(&json, "start_session")["text"].as_str().unwrap();
    assert!(said.contains("failed: engine_error (2026-03-01T09:00:00Z)"), "{said}");
    let (_, json) = changed(|spec| spec.lines = vec![NEW_OK, named_ok.clone(), unnamed_fail.clone()]);
    let said = check(&json, "start_session")["text"].as_str().unwrap();
    assert!(
        said.starts_with("the last `start_session` call counted succeeded (2026-03-01T10:00:00Z)"),
        "{said}"
    );
    // Alone, they leave the sentence of an empty history (it says nothing of
    // other computers' calls being there).
    let (_, json) = changed(|spec| spec.lines = vec![named_ok.clone(), unnamed_fail.clone()]);
    assert_eq!(check(&json, "start_session")["text"], NONE_COUNTED);
    // The name of this computer is the same name in any letter case.
    let mine = Line { host: Some("STUDIO"), ..unnamed_fail };
    let (_, json) = changed(|spec| spec.lines = vec![mine]);
    let said = check(&json, "start_session")["text"].as_str().unwrap();
    assert!(said.contains("failed: timeout (2026-03-01T12:00:00Z)"), "{said}");
}

#[test]
fn doctor_when_the_hidden_marks_cannot_be_read_no_line_of_the_history_is_counted() {
    let (states, json) = changed(|spec| spec.damaged_marks = true);
    only_changed(base(), &states, "start_session", "unknown");
    let said = check(&json, "start_session")["text"].as_str().unwrap();
    assert!(said.starts_with("the call history could not be read"), "{said}");
}

#[test]
fn doctor_when_the_store_cannot_be_opened_the_history_is_unreadable_not_empty() {
    let (_, json) = changed(|spec| spec.lock_is_a_folder = true);
    let said = check(&json, "start_session")["text"].as_str().unwrap();
    assert!(said.starts_with("the call history could not be read"), "{said}");
}

#[test]
fn doctor_when_the_history_cannot_be_read_it_is_unreadable_not_empty() {
    let (_, json) = changed(|spec| spec.history_is_a_folder = true);
    let said = check(&json, "start_session")["text"].as_str().unwrap();
    assert!(said.starts_with("the call history could not be read"), "{said}");
}

#[test]
fn doctor_a_time_is_local_in_text_and_utc_in_json() {
    let spec = Spec {
        lines: vec![Line {
            tool: "start_session",
            at: "2026-03-01T10:00:00Z",
            error: Some(ErrorCode::EngineError),
            session: None,
            host: None,
        }],
        ..Spec::healthy()
    };
    let computer = Computer::new(&spec);
    let (_, text, _) = computer.doctor_in(Some("KST-9"), &[]);
    assert!(text.contains("(2026-03-01 19:00:00 +09:00)"), "{text}");
    let (_, json, _) = computer.doctor_in(Some("KST-9"), &["--json"]);
    assert!(json.contains("2026-03-01T10:00:00Z") && !json.contains("+09:00"), "{json}");
}

// ---- outside address: the last request that came in by its name ---------------------------------
//
// The service remembers, in memory, when a request last came in by the
// outside address's host name; `doctor` says it in the outside address line
// and `status --json` carries it. The sentence never changes the line's
// state or the exit code. Rules, one test each: the time is said after a
// request by the outside name; requests by the computer's own names are not
// counted (the guard: take the "own names are not counted" condition of
// `Addresses::names_outside` away and only the second test fails); "none
// yet" changes no state and no exit code; no address, no sentence; the
// output shows no path, no app and no session.

/// What the outside address line says in `tenawa doctor --json` here.
fn address_text(space: &EngineSpace) -> String {
    let (_, json) = common::cli_json(space, &["doctor", "--json"]);
    check(&json, "outside_address")["text"].as_str().unwrap().to_string()
}

/// What `tenawa status --json` says as `last_outside_request`.
fn last_outside_request(space: &EngineSpace) -> Value {
    let (_, json) = common::cli_json(space, &["status", "--json"]);
    assert!(json.as_object().unwrap().contains_key("last_outside_request"), "{json}");
    json["last_outside_request"].clone()
}

const WHEN_SENTENCE: &str = "The last request under this address's name since the service started: ";
const NONE_SENTENCE: &str = "No request has come in under this address's name since the service started.";

#[test]
fn doctor_a_request_under_the_outside_addresss_name_makes_it_say_the_time() {
    let bench = Bench::new();
    // Before any: none yet, and the key says so.
    let before = address_text(&bench.space);
    assert!(before.contains(NONE_SENTENCE) && !before.contains(WHEN_SENTENCE), "{before}");
    assert_eq!(last_outside_request(&bench.space), Value::Null);

    // A request by the outside name, whatever it asks for (this one gets a 404).
    let asked = Http::through_tunnel(bench.address).get("/nothing-is-here");
    assert_eq!(asked.status, 404, "{}", asked.text());

    let sentence = address_text(&bench.space);
    assert!(sentence.contains(WHEN_SENTENCE) && !sentence.contains(NONE_SENTENCE), "{sentence}");
    let key = last_outside_request(&bench.space);
    let moment = DateTime::parse_from_rfc3339(key.as_str().unwrap_or_else(|| panic!("{key}")))
        .unwrap()
        .with_timezone(&Utc);
    assert!((Utc::now() - moment).num_seconds().abs() < 120, "{moment} is not just now");
    // JSON says it in UTC, as every time in JSON; the text says it in local time.
    assert!(sentence.contains(&format!("{WHEN_SENTENCE}{}", key.as_str().unwrap())), "{sentence} / {key}");
    let mut command = tenawa(&bench.space);
    let output = command.arg("doctor").env("TZ", "KST-9").stdin(Stdio::null()).output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let local =
        (moment + tenawa_store::chrono::Duration::hours(9)).format("%Y-%m-%d %H:%M:%S +09:00").to_string();
    assert!(text.contains(&format!("{WHEN_SENTENCE}{local}")), "{local} not in\n{text}");
}

#[test]
fn doctor_requests_only_under_the_computers_own_names_leave_it_at_none_yet() {
    let bench = Bench::new();
    // The entrance's own address, and the other names this computer has.
    let own = Http::to(bench.address);
    assert_eq!(own.get("/.well-known/oauth-protected-resource").status, 200);
    for host in ["localhost", "127.0.0.1", "[::1]", "localhost:80"] {
        let answered = own.request("GET", "/nothing-is-here", &[("Host", host)], b"");
        assert_eq!(answered.status, 404, "{host}: {}", answered.text());
    }
    let sentence = address_text(&bench.space);
    assert!(sentence.contains(NONE_SENTENCE) && !sentence.contains(WHEN_SENTENCE), "{sentence}");
    assert_eq!(last_outside_request(&bench.space), Value::Null);
}

#[test]
fn doctor_none_yet_changes_neither_the_state_of_the_line_nor_the_exit_code() {
    // The same computers, once with a service that does not say (as before
    // the sentence was there) and once with one that says none came in.
    let silent = Computer::new(&Spec::healthy());
    let told = Computer::new(&Spec { last_outside_request: Some(Value::Null), ..Spec::healthy() });
    let (silent_code, silent_json) = silent.json();
    let (told_code, told_json) = told.json();
    assert_eq!(states(&told_json), states(&silent_json));
    assert_eq!(states(&told_json), *base());
    assert_eq!((silent_code, told_code), (0, 0));
    assert!(check(&told_json, "outside_address")["text"].as_str().unwrap().contains(NONE_SENTENCE));
    assert!(!check(&silent_json, "outside_address")["text"].as_str().unwrap().contains(NONE_SENTENCE));

    // A line that is `unknown` stays so, keeps its own note and still exits 0;
    // the sentence comes after the note.
    let other = Spec { address: Some("https://studio.example:8443/tenawa"), ..Spec::healthy() };
    let (code, json) =
        Computer::new(&Spec { last_outside_request: Some(Value::Null), ..other.clone() }).json();
    let (plain_code, plain) = Computer::new(&other).json();
    assert_eq!((code, plain_code), (0, 0));
    assert_eq!(states(&json), states(&plain));
    let (with, without) = (
        check(&json, "outside_address")["text"].as_str().unwrap(),
        check(&plain, "outside_address")["text"].as_str().unwrap(),
    );
    assert!(
        with.starts_with(without) && with.contains("guide/connect.md") && with.contains(NONE_SENTENCE),
        "{with}"
    );

    // And a line with a time is the same too.
    let seen = json!("2026-03-01T10:20:00Z");
    let (code, json) = Computer::new(&Spec { last_outside_request: Some(seen), ..Spec::healthy() }).json();
    assert_eq!(code, 0);
    assert_eq!(states(&json), *base());
    let text = check(&json, "outside_address")["text"].as_str().unwrap();
    assert!(text.contains(&format!("{WHEN_SENTENCE}2026-03-01T10:20:00Z")), "{json}");
}

#[test]
fn doctor_without_an_outside_address_or_a_service_to_ask_there_is_no_such_sentence() {
    let seen = Some(json!("2026-03-01T10:20:00Z"));
    for told in [Some(Value::Null), seen] {
        // No outside address: the line is `none yet` and says nothing more.
        let computer = Computer::new(&Spec { address: None, last_outside_request: told, ..Spec::healthy() });
        assert_eq!(address_text(&computer.space), "none yet");
        let (_, shown, _) = computer.doctor(&[]);
        assert!(!shown.contains("request"), "{shown}");
    }
    // An address that is not a plain address is not used by the entrance.
    let computer = Computer::new(&Spec {
        address: Some("https://user:s3cr3t-pw@studio.example/tenawa"),
        last_outside_request: Some(Value::Null),
        ..Spec::healthy()
    });
    let text = address_text(&computer.space);
    assert!(!text.contains(NONE_SENTENCE) && !text.contains(WHEN_SENTENCE), "{text}");
    // The service is not running: nobody can be asked.
    let computer = Computer::new(&Spec { svc: Svc::Absent, ..Spec::healthy() });
    let text = address_text(&computer.space);
    assert!(!text.contains(NONE_SENTENCE) && !text.contains(WHEN_SENTENCE), "{text}");
    let (_, json, _) = computer.status(&["--json"]);
    let json: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["service"], json!({"running": false}));
    assert_eq!(json["last_outside_request"], Value::Null);
}

#[test]
fn status_json_carries_the_last_outside_request_and_the_text_says_it_too() {
    let seen =
        Computer::new(&Spec { last_outside_request: Some(json!("2026-03-01T10:20:00Z")), ..Spec::healthy() });
    let (_, json, _) = seen.status(&["--json"]);
    let json: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["last_outside_request"], "2026-03-01T10:20:00Z", "{json}");
    let mut command = tenawa(&seen.space);
    let output = command.arg("status").env("TZ", "KST-9").stdin(Stdio::null()).output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Last request by the address's name:  2026-03-01 19:20:00 +09:00\n"), "{text}");
    let none = Computer::new(&Spec { last_outside_request: Some(Value::Null), ..Spec::healthy() });
    let (_, json, _) = none.status(&["--json"]);
    let json: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["last_outside_request"], Value::Null);
    let (_, text, _) = none.status(&[]);
    assert!(text.contains("Last request by the address's name:  none since the service started\n"), "{text}");
    // A service that does not say: the key is there, and no line.
    let silent = Computer::new(&Spec::healthy());
    let (_, json, _) = silent.status(&["--json"]);
    let json: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["last_outside_request"], Value::Null);
    let (_, text, _) = silent.status(&[]);
    assert!(!text.contains("Last request by"), "{text}");
}

#[test]
fn status_text_has_no_such_line_on_a_joined_computer_even_with_an_address_and_a_time() {
    // The same computer as one that is not joined says it: the line is there.
    let seen = || Some(json!("2026-03-01T10:20:00Z"));
    let main = Computer::new(&Spec { last_outside_request: seen(), ..Spec::healthy() });
    let (_, text, _) = main.status(&[]);
    assert!(text.contains("Last request by the address's name:"), "{text}");
    // A joined computer's entrance is closed: no line, whatever the service says.
    let joined = Computer::new(&Spec {
        address: Some("https://studio.example/tenawa"),
        last_outside_request: seen(),
        ..Spec::joined()
    });
    let (_, text, _) = joined.status(&[]);
    assert!(text.contains("Outside address:  https://studio.example/tenawa"), "{text}");
    assert!(!text.contains("Last request by"), "{text}");
}

#[test]
fn status_text_has_no_such_line_without_an_outside_address_even_with_a_time() {
    let computer = Computer::new(&Spec {
        address: None,
        last_outside_request: Some(json!("2026-03-01T10:20:00Z")),
        ..Spec::healthy()
    });
    let (_, text, _) = computer.status(&[]);
    assert!(text.contains("Outside address:  none"), "{text}");
    assert!(!text.contains("Last request by"), "{text}");
}

#[test]
fn doctor_a_request_refused_for_its_origin_still_counts_as_one_that_came_in_by_the_name() {
    let bench = Bench::new();
    assert_eq!(last_outside_request(&bench.space), Value::Null);
    let tunnel = Http::through_tunnel(bench.address);
    let refused = tunnel.request("GET", "/nothing-is-here", &[("Origin", "https://evil.example")], b"");
    assert_eq!(refused.status, 403, "{}", refused.text());
    assert!(refused.text().contains("Requests from this web page are not taken here."), "{}", refused.text());
    let key = last_outside_request(&bench.space);
    assert!(key.is_string(), "a refused request under the outside name is counted: {key}");
    let sentence = address_text(&bench.space);
    assert!(sentence.contains(WHEN_SENTENCE) && !sentence.contains(NONE_SENTENCE), "{sentence}");
}

#[test]
fn doctor_a_host_that_is_not_accepted_is_refused_and_does_not_count() {
    let bench = Bench::new();
    let tunnel = Http::through_tunnel(bench.address);
    for host in ["evil.example", "tenawa.test.evil.example", "tenawa.test:8443", ""] {
        let refused = tunnel.request("GET", "/nothing-is-here", &[("Host", host)], b"");
        assert_eq!(refused.status, 403, "{host}: {}", refused.text());
        assert!(refused.text().contains("This address is not served here."), "{host}: {}", refused.text());
    }
    assert_eq!(last_outside_request(&bench.space), Value::Null);
    let sentence = address_text(&bench.space);
    assert!(sentence.contains(NONE_SENTENCE) && !sentence.contains(WHEN_SENTENCE), "{sentence}");
}

#[test]
fn doctor_the_sentence_shows_no_path_no_app_and_no_session_and_the_log_does_not_grow() {
    let bench = Bench::new();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let secret = runtime.block_on(common::plain_session(&bench.space, "secret-project-x", BTreeMap::new()));
    let (code, hidden, _) = common::cli(&bench.space, &["hide", &secret]);
    assert_eq!(code, 0, "{hidden:?}");

    // An app by the outside name (it registers and opens a request), and
    // requests whose paths and callers are easy to tell.
    let tunnel = Http::through_tunnel(bench.address);
    let _app = OutsideApp::register(&tunnel, "Distinct Chat App", BACK);
    let log = bench._service.log();
    for round in 0..10 {
        let path = format!("/secret-path-{round}");
        let answered = tunnel.request("GET", &path, &[("User-Agent", "distinct-caller/9")], b"");
        assert_eq!(answered.status, 404, "{}", answered.text());
    }
    assert_eq!(bench._service.log(), log, "requests under the outside name wrote to the log");

    let mut shown = String::new();
    for words in [&["doctor"][..], &["doctor", "--json"], &["status"], &["status", "--json"]] {
        let output = tenawa(&bench.space).args(words).stdin(Stdio::null()).output().unwrap();
        shown += &(String::from_utf8(output.stdout).unwrap() + &String::from_utf8(output.stderr).unwrap());
    }
    assert!(shown.contains(WHEN_SENTENCE), "{shown}");
    for hidden in [
        "secret-path",
        "distinct-caller",
        "Distinct Chat App",
        "secret-project-x",
        secret.as_str(),
        "oauth/register",
    ] {
        assert!(!shown.contains(hidden), "`{hidden}` is in the output:\n{shown}");
    }
}

// ---- start mode, last error -----------------------------------------------------------

#[test]
fn doctor_a_start_mode_that_is_not_chosen_is_unknown_with_the_command_to_choose_it() {
    let (states, json) = changed(|spec| spec.start_mode = None);
    only_changed(base(), &states, "start_mode", "unknown");
    let text = check(&json, "start_mode")["text"].as_str().unwrap();
    assert!(text.contains("tenawa setup --start-mode ask|bypass"), "{text}");
    // In Korean too.
    let (_, json) = {
        let spec = Spec { language: Some("ko"), start_mode: None, ..Spec::healthy() };
        Computer::new(&spec).json()
    };
    let text = check(&json, "start_mode")["text"].as_str().unwrap();
    assert!(
        text.contains("아직 정하지 않음")
            && text.contains("`tenawa setup --start-mode ask|bypass` 를 실행하세요."),
        "{text}"
    );
}

#[test]
fn doctor_a_last_error_the_service_recorded_is_unknown_and_said() {
    let (states, json) =
        changed(|spec| spec.service_last_error = Some("The background job `sessions` ended."));
    only_changed(base(), &states, "last_error", "unknown");
    assert_eq!(check(&json, "last_error")["text"], "The background job `sessions` ended.");
}

// ---- joined computers, the main computer -------------------------------------------------

#[test]
fn doctor_joined_computers_that_are_connected_are_ok() {
    let (_, json) = Computer::new(&Spec::with_a_joined_computer()).json();
    let joined = check(&json, "joined_computers");
    assert_eq!(
        (joined["state"].as_str(), joined["text"].as_str()),
        (Some("ok"), Some("mb (connected)")),
        "{json}"
    );
}

#[test]
fn doctor_a_joined_computer_that_is_not_connected_is_a_fix() {
    let (before, after, json) = changed_from(Spec::with_a_joined_computer(), |spec| {
        spec.link = Some(json!({"role": "main", "computers": [{"host": "mb", "connected": false}]}));
    });
    only_changed(&before, &after, "joined_computers", "fix");
    let joined = check(&json, "joined_computers");
    assert_eq!(joined["text"], "mb (not connected)");
    assert!(joined["fix"].as_str().unwrap().contains("run `tenawa doctor`"), "{joined}");
}

#[test]
fn doctor_joined_computers_and_the_main_computer_are_unknown_while_the_service_is_down() {
    let spec = Spec { svc: Svc::Absent, ..Spec::with_a_joined_computer() };
    let (_, json) = Computer::new(&spec).json();
    let joined = check(&json, "joined_computers");
    assert_eq!(
        (joined["state"].as_str(), joined["text"].as_str()),
        (Some("unknown"), Some("mb (unknown: the service is not running)")),
        "{json}"
    );
    let (_, json) = Computer::new(&Spec { svc: Svc::Absent, ..Spec::joined() }).json();
    let main = check(&json, "main_computer");
    assert_eq!(
        (main["state"].as_str(), main["text"].as_str()),
        (Some("unknown"), Some("https://main.example/tenawa (unknown: the service is not running)")),
        "{json}"
    );
}

#[test]
fn doctor_a_service_that_runs_and_does_not_say_is_not_said_to_be_down() {
    // The service answers, and its answer has no line to the main computer.
    let (_, json) = Computer::new(&Spec { link: None, ..Spec::joined() }).json();
    assert_eq!(
        check(&json, "main_computer")["text"],
        "https://main.example/tenawa (unknown: the service does not say)",
        "{json}"
    );
    assert_eq!(check(&json, "service")["text"], "running (pid 4242)", "{json}");
    // The service answers, and its answer does not list the joined computer.
    let spec =
        Spec { link: Some(json!({"role": "main", "computers": []})), ..Spec::with_a_joined_computer() };
    let (_, json) = Computer::new(&spec).json();
    assert_eq!(check(&json, "joined_computers")["text"], "mb (unknown: the service does not say)", "{json}");
}

#[test]
fn doctor_the_main_computer_that_is_reached_is_ok_and_a_joined_computer_is_not_told_to_connect_apps() {
    let (_, json) = Computer::new(&Spec::joined()).json();
    let main = check(&json, "main_computer");
    assert_eq!(
        (main["state"].as_str(), main["text"].as_str()),
        (Some("ok"), Some("https://main.example/tenawa (reached)")),
        "{json}"
    );
    assert_eq!(json["to_fix"], 0);
    assert_eq!(json["next"], "nothing is left to fix.");
}

#[test]
fn doctor_a_main_computer_that_is_not_reached_is_a_fix() {
    let (before, after, json) = changed_from(Spec::joined(), |spec| {
        spec.link = Some(json!({"role": "member", "reached": false, "refused": false}));
    });
    only_changed(&before, &after, "main_computer", "fix");
    let main = check(&json, "main_computer");
    assert_eq!(main["text"], "https://main.example/tenawa (not reached)");
    let fix = main["fix"].as_str().unwrap();
    assert!(
        fix.contains("`tenawa leave`")
            && fix.contains("tenawa connections revoke")
            && fix.contains("tenawa join"),
        "{fix}"
    );
}

#[test]
fn doctor_a_main_computer_that_removed_this_one_is_a_fix_that_says_to_join_again() {
    let (before, after, json) = changed_from(Spec::joined(), |spec| {
        spec.link = Some(json!({"role": "member", "reached": false, "refused": true}));
    });
    only_changed(&before, &after, "main_computer", "fix");
    let main = check(&json, "main_computer");
    assert!(main["text"].as_str().unwrap().contains("this computer was removed there"), "{main}");
    let fix = main["fix"].as_str().unwrap();
    assert!(fix.contains("`tenawa leave`") && fix.contains("join again") && !fix.contains("revoke"), "{fix}");
}

// ---- connections, what is next --------------------------------------------------------

#[test]
fn doctor_lists_the_connections_by_name_kind_level_and_last_use_and_shows_no_key() {
    let spec = Spec { logins: vec![("Claude", Level::Full), ("Reader", Level::View)], ..Spec::healthy() };
    let computer = Computer::new(&spec);
    let dirs = Dirs { config: computer.space.config_dir(), data: computer.space.data_dir() };
    let store = Store::open(&dirs).unwrap();
    let (key, secret) = store
        .create_connection(
            NewConnection::Key { name: "nightly".to_string(), level: Level::View },
            at("2026-03-01T10:30:00Z"),
        )
        .unwrap();
    let key_text = secret.expose().to_string();
    store.touch_connection(&key.id, at("2026-03-01T12:00:00Z")).unwrap();

    let (_, out, _) = computer.doctor(&["--json"]);
    let json: Value = serde_json::from_str(&out).unwrap();
    let mut listed: Vec<Value> = json["connections"].as_array().unwrap().clone();
    listed.sort_by_key(|row| row["name"].as_str().unwrap().to_lowercase());
    assert_eq!(
        listed,
        [
            json!({"name": "Claude", "kind": "login", "level": "full", "last_used_at": null}),
            json!({"name": "nightly", "kind": "key", "level": "view", "last_used_at": "2026-03-01T12:00:00Z"}),
            json!({"name": "Reader", "kind": "login", "level": "view", "last_used_at": null}),
        ]
    );
    let (_, text, _) = computer.doctor_in(Some("KST-9"), &[]);
    assert!(text.contains("Claude (login, full, never used)"), "{text}");
    assert!(text.contains("nightly (key, view, last used 2026-03-01 21:00:00 +09:00)"), "{text}");
    // No key, no id, no hash of either.
    for shown in [out.as_str(), text.as_str()] {
        assert!(!shown.contains(&key_text) && !shown.contains(&key.id), "{shown}");
    }
    // And with no connection at all, the line says so.
    let (_, text, _) = Computer::new(&Spec::healthy()).doctor(&[]);
    assert!(text.contains("Connections: none"), "{text}");
}

#[test]
fn doctor_a_sentence_with_control_characters_from_a_file_is_cleaned_in_the_text() {
    // The main address of a joined computer is read from its settings file.
    let spec = Spec { main_address: Some("https://main.example/\\u001b[2J\\u0007x"), ..Spec::joined() };
    let (_, text, _) = Computer::new(&spec).doctor(&[]);
    // (An address with a control character is not shown at all: the line is still there and says
    // that the main computer is reached. That it says nothing of the address is tested in `status.rs`.)
    assert!(text.contains("Main computer") && text.contains("(reached)"), "{text:?}");
    assert!(!text.chars().any(|c| c.is_control() && c != '\n'), "{text:?}");
}

// ---- language, hidden sessions ----------------------------------------------------------

#[test]
fn doctor_speaks_the_language_of_the_settings() {
    let korean = Computer::new(&Spec { language: Some("ko"), ..Spec::healthy() });
    let (_, text, _) = korean.doctor(&[]);
    for expected in
        ["엔진", "서비스", "바깥 주소", "에이전트 띄우기", "시작 모드", "마지막 오류", "연결: 없음"]
    {
        assert!(text.contains(expected), "`{expected}` missing from:\n{text}");
    }
    assert_eq!(
        text.lines().last().unwrap(),
        "다음: 이 컴퓨터에 채팅 앱을 연결하려면 `tenawa connect` 를 실행하세요."
    );
    let (_, json) = korean.json();
    assert!(check(&json, "engine")["text"].as_str().unwrap().starts_with("실행 중, 버전 "), "{json}");
}

#[test]
fn doctor_names_no_session_whether_it_is_hidden_or_not() {
    // A real engine with a hidden session and a session that is not, and
    // the real service: neither the names nor the addresses appear.
    let space = EngineSpace::start().unwrap();
    common::write_settings(&space, "host = \"studio\"\n");
    let mut service = Service::start(&space);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut sessions = Vec::new();
    for name in ["secret-project-x", "plain-project-y"] {
        let address = runtime.block_on(common::plain_session(&space, name, BTreeMap::new()));
        sessions.push((name, address));
    }
    let (code, hidden, _) = common::cli(&space, &["hide", &sessions[0].1]);
    assert_eq!(code, 0, "{hidden:?}");
    // Calls were made about both: the history has lines that name them.
    let dirs = Dirs { config: space.config_dir(), data: space.data_dir() };
    let store = Store::open(&dirs).unwrap();
    for (_, address) in &sessions {
        store
            .append_history(&HistoryEntry {
                at: at("2026-03-01T11:00:00Z"),
                caller: "cli".to_string(),
                caller_kind: CallerKind::Cli,
                tool: "start_session".to_string(),
                host: Some("studio".to_string()),
                session: Some(address.clone()),
                ok: true,
                error: None,
                ms: 3,
                kind: None,
            })
            .unwrap();
    }
    drop(store);
    for words in [&["doctor"][..], &["doctor", "--json"]] {
        let output = tenawa(&space).args(words).stdin(Stdio::null()).output().unwrap();
        let shown = String::from_utf8(output.stdout).unwrap() + &String::from_utf8(output.stderr).unwrap();
        for (name, address) in &sessions {
            assert!(
                !shown.contains(name) && !shown.contains(address.as_str()),
                "{words:?} shows {name} / {address}:\n{shown}"
            );
        }
    }
    service.stop();
}

// ---- connect -----------------------------------------------------------------------------
//
// `tenawa connect` with the real program. Two kinds of computer: one with the
// real service (the fake app of `remote_support` opens requests there, and
// the approval is the service's), and one whose service is a stand-in that
// answers the inside channel as the test says and records every question it
// was asked. The part at a terminal runs on a pseudo-terminal: the shipped
// program decides by itself that somebody can be asked, nothing is switched
// on by a variable or a hidden flag.
//
// As for `doctor` above, a rule is asserted by the one test that owns it, so
// that breaking it fails that test and no other. An exit code is asserted
// where its rule is owned (the test says so) and nowhere else; a level is
// asserted only where the level is the point; one test only has `connect`
// look at numbers of the real service and decide about its requests (the
// others that look or decide use the stand-in); one test only looks at the
// whole list of what `connect` asks the service; and a test that only needs
// the program to be gone ends it (`abandon`) instead of answering its
// question.

const BACK: &str = "https://chat.example/oauth/back";
/// The outside address of the connect tests: a host and a path.
const ADDRESS: &str = "https://tenawa.test/mcp";
const NUMBER_PROMPT: &str = "Type the number from that page: ";
const CHOICE_PROMPT: &str = "What may this app do? view (read only), full (everything, including running any command on your computers) or deny; empty to cancel: ";
const NUMBER_PROMPT_KO: &str = "그 페이지에 나온 번호를 입력하세요: ";
const CHOICE_PROMPT_KO: &str = "이 앱이 무엇을 할 수 있게 할까요? view (읽기만), full (전부, 이 컴퓨터들에서 어떤 명령이든 실행하는 것 포함) 또는 deny (거절). 그냥 Enter 는 취소: ";

/// `tenawa <words>` on a terminal of its own (a pseudo-terminal): somebody
/// is there who can be asked. Its environment is the one of the test space
/// and nothing else (as `space.command` makes it).
struct AtTerminal {
    child: Box<dyn PtyChild + Send + Sync>,
    keyboard: Box<dyn Write + Send>,
    drawn: Arc<Mutex<Vec<u8>>>,
    /// The thread that takes what is written; it ends with the program.
    taking: JoinHandle<()>,
    _terminal: Box<dyn MasterPty + Send>,
}

impl AtTerminal {
    fn start(space: &EngineSpace, words: &[&str]) -> AtTerminal {
        AtTerminal::start_with(space, words, &[])
    }

    /// The same, with `more` set in its environment on top of the space's.
    fn start_with(space: &EngineSpace, words: &[&str], more: &[(&str, &str)]) -> AtTerminal {
        let pair = tenawa_testkit::window::open_window(30, 100).unwrap();
        let mut command = CommandBuilder::new(TENAWA);
        command.args(words);
        command.env_clear();
        for (key, value) in space.env() {
            command.env(key, value);
        }
        for (key, value) in more {
            command.env(key, value);
        }
        command.cwd(space.home());
        let child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let drawn = Arc::new(Mutex::new(Vec::new()));
        let mut screen = pair.master.try_clone_reader().unwrap();
        let taken = drawn.clone();
        let taking = thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            while let Ok(count @ 1..) = screen.read(&mut buffer) {
                taken.lock().unwrap().extend_from_slice(&buffer[..count]);
            }
        });
        let keyboard = pair.master.take_writer().unwrap();
        AtTerminal { child, keyboard, drawn, taking, _terminal: pair.master }
    }

    /// Everything written to the terminal so far (line ends as plain `\n`).
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.drawn.lock().unwrap()).replace("\r\n", "\n")
    }

    /// Wait until `text` has been written `count` times.
    fn wait_count(&self, text: &str, count: usize) {
        let started = Instant::now();
        while self.text().matches(text).count() < count {
            assert!(started.elapsed() < common::PATIENCE, "`{text}` never came ({count}):\n{}", self.text());
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_text(&self, text: &str) {
        self.wait_count(text, 1);
    }

    fn type_line(&mut self, line: &str) {
        self.keyboard.write_all(format!("{line}\r").as_bytes()).unwrap();
    }

    /// Give up on the program: it is ended where it stands, without an
    /// answer to what it asked. What it wrote so far is returned.
    fn abandon(mut self) -> String {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.text()
    }

    /// Wait for the program to end: its exit code and everything it wrote.
    fn end(mut self) -> (u32, String) {
        let started = Instant::now();
        let code = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status.exit_code();
            }
            assert!(
                started.elapsed() < common::PATIENCE,
                "the program never left the terminal:\n{}",
                self.text()
            );
            thread::sleep(Duration::from_millis(10));
        };
        let left = Instant::now();
        while !self.taking.is_finished() && left.elapsed() < Duration::from_secs(2) {
            thread::sleep(Duration::from_millis(10));
        }
        (code, self.text())
    }

    /// Wait for the program to end: everything it wrote. (For the tests that
    /// do not own the rule of its exit code.)
    fn ended(self) -> String {
        self.end().1
    }
}

/// Settings of a main computer with the outside address [`ADDRESS`]: `more`
/// are keys of the top (before any table), and the entrance listens on a
/// port the operating system chooses.
fn connect_settings(more: &str) -> String {
    format!(
        "host = \"studio\"\n{more}\n[remote]\nport = 0\n\n[outside]\naddress = \"{ADDRESS}\"\nmade_by = \"manual\"\n"
    )
}

/// A main computer with the real service and the fake app of
/// `remote_support`, which opens requests the way an outside app does.
/// (The service is gone before the space deletes its folders.)
struct Bench {
    _service: Service,
    space: EngineSpace,
    address: SocketAddr,
}

/// A request an app opened: the app, the page it shows, the number on it.
struct Opened {
    app: OutsideApp,
    page: String,
    number: String,
}

impl Bench {
    fn new() -> Bench {
        let space = EngineSpace::start().unwrap();
        common::write_settings(&space, &connect_settings(""));
        let service = Service::start(&space);
        let address = entrance(&space);
        Bench { _service: service, space, address }
    }

    /// An app registers itself under `name` and opens a request, through the
    /// outside address as a tunnel would.
    fn opens(&self, name: &str) -> Opened {
        let app = OutsideApp::register(&Http::through_tunnel(self.address), name, BACK);
        let (page, number) = app.open_page();
        Opened { app, page, number }
    }

    fn pending(&self) -> Vec<Value> {
        let (_, answer) = common::cli_json(&self.space, &["pending", "--json"]);
        answer["requests"].as_array().unwrap_or_else(|| panic!("{answer}")).clone()
    }

    fn connections(&self) -> Vec<Value> {
        let (_, answer) = common::cli_json(&self.space, &["connections", "--json"]);
        answer.as_array().unwrap_or_else(|| panic!("{answer}")).clone()
    }

    /// `tenawa connect` at a terminal, waiting at the question for the number.
    fn connect(&self) -> AtTerminal {
        let at = AtTerminal::start(&self.space, &["connect"]);
        at.wait_text(NUMBER_PROMPT);
        at
    }
}

/// A line of the inside channel's answers.
fn answered(result: Value) -> Value {
    json!({"ok": true, "result": result})
}

fn refused(code: &str, message: &str, extra: Value) -> Value {
    let mut error = json!({"error": code, "message": message});
    for (key, value) in extra.as_object().cloned().unwrap_or_default() {
        error[key] = value;
    }
    json!({"ok": false, "error": error})
}

/// What a service that listens says to `remote`.
fn listening() -> Value {
    answered(json!({"listening": "127.0.0.1:8362", "address": ADDRESS, "outside": true}))
}

/// A login request as the preview of the service shows it.
fn login_request(id: &str, number: &str, app: &str) -> Value {
    json!({"id": id, "number": number, "kind": "login", "needs_level": true, "app": app,
        "return_to": BACK, "asked_for": ADDRESS,
        "created_at": "2026-03-01T10:00:00Z", "expires_at": "2026-03-01T10:10:00Z"})
}

/// What a service answers to an approval that made the connection `name`
/// at `level`.
fn approved(name: &str, level: &str) -> Value {
    answered(json!({"status": "approved",
        "connection": {"id": "c_1a2b3c4d", "name": name, "kind": "login", "level": level}}))
}

/// Whether what a stand-in was asked under `approve` is a look: a look
/// names no request, an approval names the one it is for. (That a look says
/// that it is one is owned by the test with the real service, which takes
/// what does not say so for an approval and refuses it.)
fn is_look(params: &Value) -> bool {
    params.get("request").is_none()
}

/// A computer whose service is a stand-in: it answers each question of the
/// inside channel with what `answer` makes of it (operation and parameters),
/// and records every question.
struct Faked {
    _listening: Listening,
    space: EngineSpace,
    calls: Arc<Mutex<Vec<Value>>>,
}

impl Faked {
    fn new(settings: &str, answer: impl Fn(&str, &Value) -> Value + Send + Sync + 'static) -> Faked {
        let space = EngineSpace::new().unwrap();
        common::write_settings(&space, settings);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let recorded = calls.clone();
        let listening = Listening::start(service_socket(&space), move |line| {
            let asked = serde_json::from_str::<Value>(line).ok()?;
            let op = asked["op"].as_str().unwrap_or_default().to_string();
            recorded.lock().unwrap().push(asked.clone());
            Some(answer(&op, &asked["params"]).to_string())
        });
        Faked { _listening: listening, space, calls }
    }

    /// A healthy main computer whose request `request` waits under its number
    /// (the preview shows it; an approval is answered by `approval`).
    fn with_request(request: Value, approval: impl Fn(&Value) -> Value + Send + Sync + 'static) -> Faked {
        Faked::with_request_in(&connect_settings(""), request, approval)
    }

    /// The same, with these settings.
    fn with_request_in(
        settings: &str,
        request: Value,
        approval: impl Fn(&Value) -> Value + Send + Sync + 'static,
    ) -> Faked {
        Faked::new(settings, move |op, params| match op {
            "remote" => listening(),
            "approve" if is_look(params) => answered(json!({"status": "waiting", "request": request})),
            "approve" => approval(params),
            "deny" => answered(json!({"status": "denied", "request": request})),
            _ => refused("invalid_input", "no such op", json!({})),
        })
    }

    /// A healthy main computer that answers `remote` and nothing else.
    fn listening() -> Faked {
        Faked::new(&connect_settings(""), |op, _| match op {
            "remote" => listening(),
            _ => refused("invalid_input", "no such op", json!({})),
        })
    }

    fn calls(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }

    fn ops(&self) -> Vec<String> {
        self.calls().iter().map(|call| call["op"].as_str().unwrap_or_default().to_string()).collect()
    }

    /// The parameters of the approvals that were asked for (not the looks).
    fn approvals(&self) -> Vec<Value> {
        self.calls()
            .iter()
            .filter(|call| call["op"] == "approve" && !is_look(&call["params"]))
            .map(|call| call["params"].clone())
            .collect()
    }

    /// `tenawa connect <more>` at a terminal, after `number` was typed: it
    /// waits at the question `prompt` of what to allow.
    fn connect_typed(&self, more: &[&str], number: &str, prompts: (&str, &str)) -> AtTerminal {
        let mut words = vec!["connect"];
        words.extend_from_slice(more);
        let mut at = AtTerminal::start(&self.space, &words);
        at.wait_text(prompts.0);
        at.type_line(number);
        at.wait_text(prompts.1);
        at
    }
}

/// The two questions in English.
const PROMPTS: (&str, &str) = (NUMBER_PROMPT, CHOICE_PROMPT);

/// `tenawa connect <args>` where nobody can be asked (standard input is
/// nothing): exit code, standard output, standard error.
fn connect_without_a_terminal(space: &EngineSpace, args: &[&str]) -> (i32, String, String) {
    let mut words = vec!["connect"];
    words.extend_from_slice(args);
    common::cli(space, &words)
}

/// Whether the stand-in was asked to look at a number, to approve or to deny.
fn looked_or_decided(faked: &Faked) -> bool {
    faked.ops().iter().any(|op| op == "approve" || op == "deny")
}

// ---- connect: the way through, with the real service ------------------------------------

#[test]
fn connect_the_typed_number_and_the_chosen_level_make_the_connection() {
    // The one test in which `connect` looks at numbers of the real service
    // and decides about its requests: what the real service answers is what
    // `connect` is made for. It owns the exit code of a choice that was
    // carried out (0); that a number nobody waits under is asked for again;
    // the meaning of `view`, `full` and `deny` and of their short answers;
    // what is made of a request that was decided elsewhere in the meantime,
    // and of a number that was handled before; and what the service itself
    // refuses when `connect` gets it wrong: a look without the number that
    // was typed or one that does not say that it is a look, an approval
    // without the number, the request or the level, a login approved as a
    // join, a denial without the number.
    let bench = Bench::new();
    let opened = bench.opens("Chat App");
    let mut at = bench.connect();

    // Step 1 and 2: the address on its own line, where the menu names are,
    // and that the page with a number follows.
    let text = at.text();
    assert!(text.contains("Step 1."), "{text}");
    assert!(text.lines().any(|line| line.trim() == ADDRESS), "the address on its own line:\n{text}");
    assert!(
        text.contains("guide/connect.md, under \"The way through each app's menus\"."),
        "where the menu names are:\n{text}"
    );
    assert!(text.contains("Step 2. The app then opens a page with a number."), "{text}");

    // A number nobody waits under approves nothing and is asked for again.
    at.type_line(if opened.number == "999-999" { "000-000" } else { "999-999" });
    at.wait_count(NUMBER_PROMPT, 2);
    assert!(
        at.text()
            .contains("tenawa: there is no request with that number; look at the number on the page again\n"),
        "{}",
        at.text()
    );
    assert!(bench.connections().is_empty());

    // The number is typed, and the request is shown before anything is asked.
    at.type_line(&opened.number);
    at.wait_text(CHOICE_PROMPT);
    let shown = at.text();
    for expected in ["Login request", "Chat App", BACK, ADDRESS, opened.number.as_str()] {
        assert!(shown.contains(expected), "`{expected}` not shown:\n{shown}");
    }
    assert!(bench.connections().is_empty(), "nothing is approved before a level is chosen");

    at.type_line("view");
    let (code, text) = at.end();
    assert_eq!(code, 0, "{text}");

    // The connection exists at that level, and the page goes back to the app.
    let rows = bench.connections();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (&rows[0]["name"], &rows[0]["kind"], &rows[0]["level"]),
        (&json!("Chat App"), &json!("login"), &json!("view"))
    );
    assert!(opened.app.follow(&opened.page).starts_with(&format!("{BACK}?")));
    assert!(bench.pending().is_empty());
    // What is said is what `approve` says of the connection the service
    // made, then how to try it and what an app may ask.
    let said = format!(
        "Approved: connection {} \"Chat App\" (view). The page that showed the number continues by itself.\n\
         To try it, ask the app to list your sessions with tenawa.\n\
         An app may ask you before every tool call; that is changed in the app, not in tenawa.\n",
        rows[0]["id"].as_str().unwrap()
    );
    // That, and nothing else, follows the answer (the terminal shows the
    // answer as it was typed).
    let after = text.rsplit(CHOICE_PROMPT).next().unwrap();
    assert_eq!(after, format!("view\n{said}"), "{text}");

    // The short answer `v` is the same choice. And the number as a person
    // may type it, a blank for the dash, is the same number.
    let second = bench.opens("Second App");
    let mut at = bench.connect();
    at.type_line(&second.number.replace('-', " "));
    at.wait_text(CHOICE_PROMPT);
    at.type_line("v");
    let text = at.ended();
    let rows = bench.connections();
    let row = rows.iter().find(|row| row["name"] == "Second App").unwrap_or_else(|| panic!("{text}"));
    assert_eq!(row["level"], "view", "{text}");

    // `full`, and its short answer `f`, ask for the level `full`.
    for (name, word) in [("Sixth App", "full"), ("Seventh App", "f")] {
        let opened = bench.opens(name);
        let mut at = bench.connect();
        at.type_line(&opened.number);
        at.wait_text(CHOICE_PROMPT);
        at.type_line(word);
        let text = at.ended();
        let rows = bench.connections();
        let row = rows.iter().find(|row| row["name"] == name).unwrap_or_else(|| panic!("{word}: {text}"));
        assert_eq!(row["level"], "full", "{word}: {text}");
    }
    let connected = bench.connections().len();

    // `deny` denies that request: no connection, and the request is decided.
    let third = bench.opens("Third App");
    let mut at = bench.connect();
    at.type_line(&third.number);
    at.wait_text(CHOICE_PROMPT);
    at.type_line("deny");
    let text = at.ended();
    assert!(
        text.contains(&format!("Denied: request {} of \"Third App\". Nothing was allowed.\n", third.number)),
        "{text}"
    );
    assert_eq!(bench.connections().len(), connected, "a denial is no connection");
    assert!(bench.pending().is_empty(), "the request was decided");
    // The number is handled now: the page does not wait any more.
    assert!(!matches!(third.app.look(&third.page), Looked::Waiting(_)));

    // The short answer `n` is the same choice.
    let fourth = bench.opens("Fourth App");
    let mut at = bench.connect();
    at.type_line(&fourth.number);
    at.wait_text(CHOICE_PROMPT);
    at.type_line("n");
    let text = at.ended();
    assert!(text.contains("of \"Fourth App\". Nothing was allowed.\n"), "{text}");
    assert_eq!(bench.connections().len(), connected, "a denial is no connection");
    assert!(bench.pending().is_empty(), "the fourth request was decided");

    // A request that is decided elsewhere after it was shown: between the
    // look and the answer for the level it is approved in another terminal.
    // The service answers the approval of `connect` with "already handled":
    // `connect` says no approval of its own, and what was decided elsewhere
    // stands.
    let fifth = bench.opens("Fifth App");
    let mut at = bench.connect();
    at.type_line(&fifth.number);
    at.wait_text(CHOICE_PROMPT);
    let (_, _, err) = common::cli(&bench.space, &["approve", &fifth.number, "--level", "view"]);
    assert_eq!(bench.connections().len(), connected + 1, "approved elsewhere: {err}");
    at.type_line("full");
    let text = at.ended();
    assert!(!text.contains("Approved"), "{text}");
    let rows = bench.connections();
    assert_eq!(rows.len(), connected + 1, "no second connection for it: {rows:?}");
    let row = rows.iter().find(|row| row["name"] == "Fifth App").unwrap_or_else(|| panic!("{rows:?}"));
    assert_eq!(row["level"], "view", "what was decided elsewhere stands");

    // A number that was handled before is said to be, and nothing is asked.
    let mut at = bench.connect();
    at.type_line(&opened.number);
    let text = at.ended();
    assert!(
        text.contains(&format!("tenawa: request {} was already handled: it was approved\n", opened.number)),
        "{text}"
    );
    assert!(!text.contains(CHOICE_PROMPT), "{text}");
    assert_eq!(bench.connections().len(), connected + 1, "no connection more");
}

#[test]
fn connect_three_numbers_that_are_no_number_end_it_with_nothing_approved() {
    // What is no confirmation number is asked for again (with what a number
    // is), and the third one ends it. The stand-in refuses each look as the
    // service refuses a number that is none.
    let faked = Faked::new(&connect_settings(""), |op, _| match op {
        "remote" => listening(),
        _ => refused(
            "invalid_input",
            "A confirmation number has six digits, like 123-456.",
            json!({"reason": "bad_number"}),
        ),
    });
    let mut at = AtTerminal::start(&faked.space, &["connect"]);
    for (tries, number) in ["1", "22", "333"].into_iter().enumerate() {
        at.wait_count(NUMBER_PROMPT, tries + 1);
        at.type_line(number);
    }
    let text = at.ended();
    assert_eq!(text.matches(NUMBER_PROMPT).count(), 3, "asked three times and no more:\n{text}");
    let bad =
        "tenawa: a confirmation number has six digits, like 123-456; look at the number on the page again\n";
    assert_eq!(text.matches(bad).count(), 3, "{text}");
    assert!(
        text.contains(
            "tenawa: no request waits under the numbers that were typed, so nothing was approved\n"
        ),
        "{text}"
    );
    assert!(faked.approvals().is_empty(), "{:?}", faked.calls());
}

#[test]
fn connect_an_empty_number_cancels_and_the_request_keeps_waiting() {
    // This test owns the exit code of a run that found no request to decide
    // about (1).
    let bench = Bench::new();
    let _opened = bench.opens("Chat App");
    let mut at = bench.connect();
    at.type_line("");
    let (code, text) = at.end();
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("tenawa: no number was typed, so nothing was approved (a request the app opened keeps waiting until it expires or is decided with `tenawa approve <number>` or `tenawa deny <number>`)\n"),
        "{text}"
    );
    assert_eq!(text.matches(NUMBER_PROMPT).count(), 1, "not asked again:\n{text}");
    assert!(bench.connections().is_empty());
    assert_eq!(bench.pending().len(), 1, "the request waits on");
}

#[test]
fn connect_an_empty_level_cancels_there_is_no_default_and_the_request_keeps_waiting() {
    // This test owns the exit code of a run in which nothing was chosen (1).
    let faked =
        Faked::with_request(login_request("r_1", "123-456", "Chat App"), |_| approved("Chat App", "view"));
    let mut at = faked.connect_typed(&[], "123-456", PROMPTS);
    at.type_line("");
    let (code, text) = at.end();
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("tenawa: nothing was chosen, so nothing was approved (there is no default level; request 123-456 keeps waiting)\n"),
        "{text}"
    );
    assert_eq!(text.matches(CHOICE_PROMPT).count(), 1, "not asked again:\n{text}");
    // The request was looked at and nothing more: no approval, no denial.
    assert!(faked.approvals().is_empty(), "no connection without a chosen level: {:?}", faked.calls());
    assert!(!faked.ops().iter().any(|op| op == "deny"), "{:?}", faked.calls());
}

#[test]
fn connect_a_word_that_is_no_choice_is_asked_again_and_three_of_them_end_it() {
    let faked =
        Faked::with_request(login_request("r_1", "123-456", "Chat App"), |_| approved("Chat App", "view"));
    let mut at = faked.connect_typed(&[], "123-456", PROMPTS);
    // What merely looks like a choice is none: a word that starts like one,
    // another case, a yes. Nothing is a default.
    for (tries, word) in ["views", "FULL", "yes"].into_iter().enumerate() {
        at.wait_count(CHOICE_PROMPT, tries + 1);
        at.type_line(word);
    }
    let text = at.ended();
    assert_eq!(text.matches(CHOICE_PROMPT).count(), 3, "asked three times and no more:\n{text}");
    assert!(text.contains("tenawa: nothing was chosen, so nothing was approved"), "{text}");
    // The request was looked at and nothing more: no approval, no denial.
    assert!(faked.approvals().is_empty(), "nothing was connected: {:?}", faked.calls());
    assert!(!faked.ops().iter().any(|op| op == "deny"), "{:?}", faked.calls());
}

// ---- connect: the choices, with the stand-in ---------------------------------------------

#[test]
fn connect_name_is_what_the_connection_is_asked_to_be_called() {
    let faked =
        Faked::with_request(login_request("r_1", "123-456", "Chat App"), |_| approved("My Chat", "view"));
    let mut at = faked.connect_typed(&["--name", "My Chat"], "123-456", PROMPTS);
    at.type_line("view");
    let text = at.ended();
    let approvals = faked.approvals();
    assert_eq!(approvals.len(), 1, "{text}");
    assert_eq!(approvals[0]["name"], "My Chat");
}

#[test]
fn connect_speaks_the_language_of_the_settings() {
    let faked = Faked::with_request_in(
        &connect_settings("language = \"ko\""),
        login_request("r_1", "123-456", "Chat App"),
        |_| approved("Chat App", "view"),
    );
    let mut at = faked.connect_typed(&[], "123-456", (NUMBER_PROMPT_KO, CHOICE_PROMPT_KO));
    let text = at.text();
    assert!(
        text.contains(
            "1단계. 채팅 앱의 설정에서 사용자 지정 커넥터(MCP 서버)를 추가하고, 주소에 이것을 넣으세요:"
        ),
        "{text}"
    );
    assert!(text.contains("guide/connect.ko.md 의 \"앱마다 메뉴에서 찾아가는 길\" 에 있습니다."), "{text}");
    assert!(text.contains("2단계. 그러면 앱이 번호가 적힌 페이지를 엽니다."), "{text}");
    // (The whole hint is pinned by the unit test of its text.)
    assert!(text.contains("이 컴퓨터의 브라우저가 페이지를 열지 못하면"), "{text}");
    assert!(text.contains("로그인 요청: 앱 하나가 이 컴퓨터에 연결하려고 합니다"), "{text}");
    at.type_line("view");
    let text = at.ended();
    assert!(
        text.contains(
            "승인했습니다: 연결 c_1a2b3c4d \"Chat App\" (view). 번호를 보여 준 페이지가 저절로 넘어갑니다.\n\
             써 보려면 앱에게 tenawa 로 세션 목록을 보여 달라고 하세요.\n\
             앱은 도구를 부를 때마다 먼저 물을 수 있습니다. 그것은 tenawa 가 아니라 앱에서 바꿉니다.\n"
        ),
        "{text}"
    );
}

// ---- connect: where nobody can be asked ---------------------------------------------------

#[test]
fn connect_without_a_terminal_prints_the_address_and_the_next_step_and_asks_nothing() {
    // This test owns the exit code of a run that asks nothing (0).
    let faked = Faked::listening();
    let (code, out, err) = connect_without_a_terminal(&faked.space, &[]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{out}");
    assert_eq!(lines[0], format!("Address for the chat app: {ADDRESS}"));
    assert!(lines[1].starts_with("Next: in the chat app, add a custom connector (MCP server)"), "{out}");
    assert!(lines[1].contains("`tenawa approve <number> --level view|full`"), "{out}");
    assert!(lines[1].contains("you choose the level"), "{out}");
    assert!(!looked_or_decided(&faked), "nothing was looked up, approved or denied: {:?}", faked.ops());
}

#[test]
fn connect_json_is_one_object_with_the_address_and_the_next_step() {
    let faked = Faked::listening();
    let (_, out, err) = connect_without_a_terminal(&faked.space, &["--json"]);
    assert_eq!(err, "", "{out}");
    let object: Value = serde_json::from_str(&out).unwrap();
    let mut keys: Vec<&str> = object.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["address", "next"]);
    assert_eq!(object["address"], ADDRESS);
    let next = object["next"].as_str().unwrap();
    assert!(
        next.contains("`tenawa approve <number> --level view|full`") && next.contains("you choose the level"),
        "{next}"
    );
}

#[test]
fn connect_json_at_a_terminal_asks_nothing() {
    let faked = Faked::listening();
    let at = AtTerminal::start(&faked.space, &["connect", "--json"]);
    let text = at.ended();
    assert!(!text.contains(NUMBER_PROMPT) && !text.contains("Step 1"), "{text}");
    assert!(text.contains(ADDRESS), "the answer is there: {text}");
    assert!(!looked_or_decided(&faked), "nothing was looked up, approved or denied: {:?}", faked.ops());
}

// ---- connect: what is shown before a number is typed -----------------------------------

#[test]
fn connect_before_a_number_is_typed_nothing_about_a_waiting_request_is_shown() {
    // The service has a stranger's request waiting, and would list it if it
    // were asked. This is the one test that looks at the whole list of what
    // `connect` asks the service before a number is typed: where the
    // entrance is, and nothing else. The list of waiting requests is never
    // asked for, on no path.
    let stranger = login_request("r_9", "654-321", "Stranger App");
    let faked = Faked::new(&connect_settings(""), move |op, params| match op {
        "remote" => listening(),
        "pending" => answered(json!({"requests": [stranger.clone()]})),
        "approve" if is_look(params) => {
            answered(json!({"status": "waiting", "request": login_request("r_1", "123-456", "Chat App")}))
        }
        "approve" => approved("Chat App", "view"),
        _ => refused("invalid_input", "no such op", json!({})),
    });
    let hidden = ["Stranger App", "654-321", "654321", "Login request", "waiting", "pending", "r_9"];

    // Where nobody can be asked: nothing of the stranger's request, and the
    // service is asked where its entrance is and nothing else.
    for args in [&[][..], &["--json"]] {
        let (_, out, err) = connect_without_a_terminal(&faked.space, args);
        for word in ["Stranger App", "654-321", "654321", "r_9"] {
            assert!(!out.contains(word) && !err.contains(word), "`{word}` with {args:?}:\n{out}{err}");
        }
    }
    assert_eq!(faked.ops(), ["remote", "remote"], "only the question where the entrance is");

    // At a terminal, up to the question for the number.
    let mut at = AtTerminal::start(&faked.space, &["connect"]);
    at.wait_text(NUMBER_PROMPT);
    let before = at.text();
    for word in hidden {
        assert!(!before.contains(word), "`{word}` shown before a number was typed:\n{before}");
    }
    assert_eq!(faked.ops(), ["remote", "remote", "remote"], "only the question where the entrance is");

    // The person's own number is typed and the run goes to its end: the
    // stranger's request stays out of it, and the list is not asked for
    // afterwards either.
    at.type_line("123-456");
    at.wait_text(CHOICE_PROMPT);
    at.type_line("view");
    let text = at.ended();
    assert!(!text.contains("Stranger App") && !text.contains("654-321"), "{text}");
    let ops = faked.ops();
    assert!(!ops.iter().any(|op| op == "pending"), "the list of waiting requests was asked for: {ops:?}");
}

// ---- connect: a request that is no app's login ------------------------------------------

#[test]
fn connect_a_join_requests_number_is_refused_nothing_is_asked_and_it_still_waits() {
    // This test owns the exit code of a run that refused a request that is
    // no app's login (1).
    let join = json!({"id": "r_5", "number": "654-321", "kind": "join", "needs_level": false,
        "host": "mb", "app": null, "return_to": null, "asked_for": null});
    let faked = Faked::with_request(join, |_| approved("mb", "full"));
    let mut at = AtTerminal::start(&faked.space, &["connect"]);
    at.wait_text(NUMBER_PROMPT);
    at.type_line("654-321");
    let (code, text) = at.end();
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("tenawa: request 654-321 is not an app's login request, and this command connects apps only; nothing was approved and the request keeps waiting. A computer's request to join is approved with `tenawa approve 654-321 --join`\n"),
        "{text}"
    );
    assert!(
        !text.contains(CHOICE_PROMPT) && !text.contains("Join request"),
        "nothing is asked or shown: {text}"
    );
    // The number was looked at, and the look said that it is one: nothing was
    // approved and nothing was denied.
    assert!(faked.approvals().is_empty(), "{:?}", faked.calls());
    assert!(!faked.ops().iter().any(|op| op == "deny"), "{:?}", faked.calls());
}

#[test]
fn connect_another_refusal_of_the_service_ends_the_question_for_the_number() {
    // It is said as the service said it, with its control characters
    // replaced (what a refusal carries cannot move the cursor or start a
    // line of its own), and the number is not asked for again.
    let faked = Faked::new(&connect_settings(""), |op, _| match op {
        "remote" => listening(),
        _ => refused(
            "unsupported",
            "This computer is joined to a main computer\u{1b}[2J. Run this there.\nApproved: nothing",
            json!({"reason": "joined_computer"}),
        ),
    });
    let mut at = AtTerminal::start(&faked.space, &["connect"]);
    at.wait_text(NUMBER_PROMPT);
    at.type_line("123-456");
    let text = at.ended();
    assert!(
        text.contains(
            "tenawa: unsupported: This computer is joined to a main computer?[2J. Run this there.?Approved: nothing\n"
        ),
        "{text:?}"
    );
    assert!(!text.contains('\u{1b}'), "{text:?}");
    assert_eq!(text.matches(NUMBER_PROMPT).count(), 1, "not asked again:\n{text}");
}

// ---- connect: the approval is for the request that was shown -------------------------------

#[test]
fn connect_the_approval_names_the_request_that_was_shown_not_the_one_under_the_number_by_now() {
    // The request the person was shown (`r_1`) is gone by the time of the
    // answer, and its number was given to a stranger's request (`r_2`): a
    // look at the number now shows `r_2`, and an approval that names `r_2`
    // connects the stranger. What goes with the approval must be what was
    // SHOWN. (That an approval names a request at all is owned by the test
    // with the real service, which refuses an approval that names none.)
    let looked = Arc::new(AtomicBool::new(false));
    let seen = looked.clone();
    let faked = Faked::new(&connect_settings(""), move |op, params| match op {
        "remote" => listening(),
        "approve" if is_look(params) => {
            let request = if seen.swap(true, Ordering::SeqCst) {
                login_request("r_2", "123-456", "Stranger App")
            } else {
                login_request("r_1", "123-456", "Chat App")
            };
            answered(json!({"status": "waiting", "request": request}))
        }
        "approve" if params["request"] == "r_2" => approved("Stranger App", "view"),
        "approve" => answered(json!({"status": "changed", "number": "123-456"})),
        _ => refused("invalid_input", "no such op", json!({})),
    });
    let mut at = faked.connect_typed(&[], "123-456", PROMPTS);
    at.type_line("view");
    let text = at.ended();
    let approvals = faked.approvals();
    assert_eq!(approvals.len(), 1, "{text}");
    assert_ne!(approvals[0]["request"], "r_2", "the approval named the stranger's request:\n{text}");
}

#[test]
fn connect_a_number_that_stands_for_another_request_by_now_approves_nothing_and_says_so() {
    // The service answers `changed` when the request an approval names is
    // not the one under the number any more. This test owns the exit code
    // of an approval that made nothing (1).
    let faked = Faked::with_request(login_request("r_1", "123-456", "Chat App"), |_| {
        answered(json!({"status": "changed", "number": "123-456"}))
    });
    let mut at = faked.connect_typed(&[], "123-456", PROMPTS);
    at.type_line("view");
    let (code, text) = at.end();
    assert_eq!(code, 1, "{text}");
    // Said for a person, not as an object for a program. (How the line ends
    // is the matter of the test of what a refusal says.)
    assert!(
        text.contains("tenawa: the request under 123-456 changed: it is no longer the one that was shown, and nothing was approved. Look again (`tenawa pending`)"),
        "{text}"
    );
    assert!(!text.contains("Approved"), "{text}");
}

#[test]
fn connect_a_denial_that_made_nothing_is_said_for_a_person_not_for_a_program() {
    // The request was decided elsewhere between the look and the denial.
    // (What is said of it is `deny`'s, with a test there; here only that
    // `connect`, which answers a person, prints no object.)
    let faked = Faked::new(&connect_settings(""), |op, params| match op {
        "remote" => listening(),
        "approve" if is_look(params) => {
            answered(json!({"status": "waiting", "request": login_request("r_1", "123-456", "Chat App")}))
        }
        "deny" => answered(json!({"status": "already_handled", "number": "123-456", "outcome": "approved"})),
        _ => refused("invalid_input", "no such op", json!({})),
    });
    let mut at = faked.connect_typed(&[], "123-456", PROMPTS);
    at.type_line("deny");
    let text = at.ended();
    assert!(!text.contains("\"status\""), "{text}");
}

// ---- connect: what came from outside is said with its control characters replaced ---------

#[test]
fn connect_the_texts_of_a_request_have_their_control_characters_replaced() {
    let mut request = login_request("r_1", "123-456", "Evil\u{1b}[2J App");
    request["return_to"] = json!("https://chat.example/\u{7}back");
    request["asked_for"] = json!("https://tenawa.test/\u{8}mcp");
    let faked = Faked::with_request(request, |_| approved("Chat App", "view"));
    let at = faked.connect_typed(&[], "123-456", PROMPTS);
    // The request is shown by now: nothing is answered.
    let text = at.abandon();
    for cleaned in ["Evil?[2J App", "https://chat.example/?back", "https://tenawa.test/?mcp"] {
        assert!(text.contains(cleaned), "`{cleaned}`: {text:?}");
    }
    assert!(!text.contains(['\u{1b}', '\u{7}', '\u{8}']), "{text:?}");
}

#[test]
fn connect_a_refusal_of_the_approval_is_said_with_its_control_characters_replaced() {
    let faked = Faked::with_request(login_request("r_1", "123-456", "Chat App"), |_| {
        refused(
            "invalid_input",
            "A connection named `Evil\u{1b}[2J` exists already.\nApproved: nothing",
            json!({}),
        )
    });
    let mut at = faked.connect_typed(&[], "123-456", PROMPTS);
    at.type_line("view");
    let text = at.ended();
    assert!(
        text.contains(
            "tenawa: invalid_input: A connection named `Evil?[2J` exists already.?Approved: nothing\n"
        ),
        "{text:?}"
    );
    assert!(!text.contains('\u{1b}'), "{text:?}");
}

// ---- connect: where nothing can be connected -------------------------------------------------

/// What `connect` says on standard error where nobody can be asked.
fn cannot_connect(space: &EngineSpace) -> String {
    connect_without_a_terminal(space, &[]).2
}

/// `tenawa connect <args>` with its wait for an entrance that opens late set
/// to `wait_ms` milliseconds (it can only shorten the wait), and how long it
/// took.
fn connect_waiting(space: &EngineSpace, args: &[&str], wait_ms: &str) -> (i32, String, String, Duration) {
    let started = Instant::now();
    let output = space
        .command(TENAWA)
        .env("TENAWA_CONNECT_ENTRANCE_WAIT_MS", wait_ms)
        .arg("connect")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
        started.elapsed(),
    )
}

#[test]
fn connect_where_nothing_can_be_connected_the_exit_code_is_1_and_nothing_is_on_standard_output() {
    // This test owns the exit code of a run on a computer where nothing can
    // be connected (1). The service is not there; what is said about that is
    // the matter of the test of that sentence.
    let space = EngineSpace::new().unwrap();
    common::write_settings(&space, &connect_settings(""));
    let (code, out, err) = connect_without_a_terminal(&space, &[]);
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(err.starts_with("tenawa: ") && err.ends_with('\n') && err.lines().count() == 1, "{err}");
}

#[test]
fn connect_json_where_nothing_can_be_connected_is_the_object_without_an_address() {
    let space = EngineSpace::new().unwrap();
    common::write_settings(&space, &connect_settings(""));
    let (_, out, err) = connect_without_a_terminal(&space, &["--json"]);
    assert_eq!(err, "", "{out}");
    let object: Value = serde_json::from_str(&out).unwrap();
    let mut keys: Vec<&str> = object.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["address", "next"]);
    assert_eq!(object["address"], Value::Null);
    assert!(object["next"].as_str().is_some_and(|next| !next.is_empty()), "what is wrong is said: {object}");
}

#[test]
fn connect_settings_that_cannot_be_read_end_it() {
    let space = EngineSpace::new().unwrap();
    common::write_settings(&space, "this is = not [ valid toml\n");
    let err = cannot_connect(&space);
    assert!(
        err.contains("tenawa: the settings file of this computer could not be read, so tenawa cannot tell which address to give an app. `tenawa status` shows why.\n"),
        "{err}"
    );
}

#[test]
fn connect_a_joined_computer_is_sent_to_the_main_computer_and_approves_nothing() {
    // Everything else is as on a main computer: an outside address, a service
    // that listens.
    let faked = Faked::new(
        &connect_settings("role = \"member\"\nmain_address = \"https://main.example/tenawa\"\n"),
        |op, _| match op {
            "remote" => listening(),
            _ => refused("invalid_input", "no such op", json!({})),
        },
    );
    let err = cannot_connect(&faked.space);
    assert!(
        err.contains("tenawa: this computer is joined to a main computer, and apps are connected on the main computer: run `tenawa connect` there. Nothing was approved.\n"),
        "{err}"
    );
    assert!(!err.contains("main.example"), "the main computer's address is not printed: {err}");
    // The service was not even asked where its entrance is.
    assert!(!looked_or_decided(&faked) && !faked.ops().iter().any(|op| op == "remote"), "{:?}", faked.ops());
}

#[test]
fn connect_without_an_outside_address_says_how_to_get_one() {
    let faked = Faked::new("host = \"studio\"\n", |op, _| match op {
        "remote" => listening(),
        _ => refused("invalid_input", "no such op", json!({})),
    });
    let err = cannot_connect(&faked.space);
    assert!(
        err.contains("tenawa: this computer has no outside address yet, and a chat app needs one. To get one: install Tailscale and run `tenawa setup --address tailscale`;"),
        "{err}"
    );
    assert!(err.contains("http://127.0.0.1:8362"), "the way to get one names the entrance's port: {err}");
}

#[test]
fn connect_an_outside_address_that_is_not_a_plain_address_is_never_printed() {
    for address in ["https://user:secret@h.example/x", "https://h.example/x?key=secret", "http://h.example"] {
        let settings =
            format!("host = \"studio\"\n\n[outside]\naddress = \"{address}\"\nmade_by = \"manual\"\n");
        let faked = Faked::new(&settings, |op, _| match op {
            "remote" => listening(),
            _ => refused("invalid_input", "no such op", json!({})),
        });
        let err = cannot_connect(&faked.space);
        assert!(
            err.contains("tenawa: the outside address in the settings is not one tenawa can use, so it is not shown. It has to be a plain `https://host[:port][/path]` address;"),
            "{err}"
        );
        // Nowhere: not on either output, with `--json` or without.
        let (_, out, _) = connect_without_a_terminal(&faked.space, &[]);
        let (_, json_out, json_err) = connect_without_a_terminal(&faked.space, &["--json"]);
        for said in [&err, &out, &json_out, &json_err] {
            assert!(!said.contains("secret") && !said.contains("h.example"), "{address}: {said}");
        }
    }
}

#[test]
fn connect_a_service_that_does_not_answer_is_said_with_the_way_to_start_it() {
    let space = EngineSpace::new().unwrap();
    common::write_settings(&space, &connect_settings(""));
    let err = cannot_connect(&space);
    assert!(
        err.contains("tenawa: the service of this computer did not answer, so nothing can be approved here. To start it: `tenawa serve` starts it now, in this terminal; `tenawa setup` registers it to start by itself.\n"),
        "{err}"
    );
}

#[test]
fn connect_a_service_that_refuses_is_said_as_it_refused_with_its_control_characters_replaced() {
    // Not as one that did not answer; and what a refusal carries cannot
    // move the cursor or start a line of its own.
    let faked = Faked::new(&connect_settings(""), |_, _| {
        refused("internal", "The store\u{1b}[2J could not be read.\nApproved: nothing", json!({}))
    });
    let err = cannot_connect(&faked.space);
    assert_eq!(err, "tenawa: internal: The store?[2J could not be read.?Approved: nothing\n");
}

#[test]
fn connect_an_entrance_that_is_not_said_to_listen_ends_it() {
    // The service names no address it listens on, or names what is none.
    for said in [json!(null), json!("somewhere")] {
        let faked = Faked::new(&connect_settings(""), move |op, _| match op {
            "remote" => answered(json!({"listening": said, "address": null, "outside": false})),
            _ => refused("invalid_input", "no such op", json!({})),
        });
        // Said as before when the time it may wait is used up.
        let (code, out, err, lasted) = connect_waiting(&faked.space, &[], "400");
        assert_eq!((code, out.as_str()), (1, ""), "{err}");
        assert!(
            err.contains("tenawa: the service's answer did not say that its entrance for outside callers is listening, so `tenawa connect` stops here and nothing was approved. `tenawa status` shows the last error the service recorded, if there is one.\n"),
            "{err}"
        );
        assert!(lasted < Duration::from_secs(5), "{lasted:?}");
    }
}

#[test]
fn connect_waits_a_moment_for_an_entrance_that_the_service_opens_just_after_it_is_ready() {
    // What `tenawa setup` last says, "next: `tenawa connect`", is followed at
    // once; the service opens its entrance for outside callers when it next
    // looks at the settings, about two seconds after an address was written.
    // The stand-in says nothing of an entrance for the first 1.2 s and then
    // listens.
    let born = Instant::now();
    let faked = Faked::new(&connect_settings(""), move |op, _| match op {
        "remote" if born.elapsed() < Duration::from_millis(1200) => {
            answered(json!({"listening": null, "address": null, "outside": true}))
        }
        "remote" => listening(),
        _ => refused("invalid_input", "no such op", json!({})),
    });
    let (code, out, err) = connect_without_a_terminal(&faked.space, &["--json"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    let object: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(object["address"], ADDRESS, "{out}");
    assert!(born.elapsed() >= Duration::from_millis(1200), "it did not wait for the entrance");
}

#[test]
fn connect_is_in_the_help_of_the_program() {
    let space = EngineSpace::new().unwrap();
    let (_, out, _) = common::cli(&space, &["help"]);
    assert!(out.contains("\n  connect "), "{out}");
}

// ---- the path `connect` shares with `approve` -------------------------------------------------
//
// What `approve --json` prints when the request changed under its number: the
// one condition of the path both commands call that no run of `connect`
// passes (`connect` never asks that path for JSON). The others are owned by
// connect tests: the test with the real service (a number handled by the
// time of the approval) and `connect_a_number_that_stands_for_another_request
// _by_now...` (the request changed: what is said, as text, and the exit code).

#[test]
fn approve_json_a_number_that_stands_for_another_request_by_now_is_the_changed_object() {
    let faked = Faked::with_request(login_request("r_1", "123-456", "Chat App"), |_| {
        answered(json!({"status": "changed", "number": "123-456"}))
    });
    let (_, out, err) = common::cli(&faked.space, &["approve", "123-456", "--level", "view", "--json"]);
    assert_eq!(err, "", "{out}");
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap(),
        json!({"status": "changed", "number": "123-456"})
    );
}

// ---- connect: the local port ------------------------------------------------------------------

/// What a person has to do when a browser on the main computer cannot open
/// the page of that computer's own outside address, measured against the
/// service. The entrance serves its pages at `http://127.0.0.1:<port>` as
/// well, but the address an app opens sends the browser on to the OUTSIDE
/// address again, and so does the page with the number when it reloads
/// itself. So a person replaces the start of the address (`https://<host>`)
/// each time a page does not open; once the request is approved, that page,
/// loaded through the local port, goes back to the app.
#[test]
fn connect_the_local_port_reaches_the_page_with_the_number_when_its_front_is_replaced_each_time() {
    let bench = Bench::new();
    let tunnel = Http::through_tunnel(bench.address);
    let app = OutsideApp::register(&tunnel, "Chat App", BACK);
    let outside = "https://tenawa.test";
    let local = format!("http://127.0.0.1:{}", bench.address.port());
    let browser = Http::to(bench.address);

    // The hint says exactly this: which start to replace, and by what.
    let hint = format!(
        "If the browser on this computer cannot open a page, replace the start of its address, `{outside}`, with `{local}` and press Enter. Do it again each time a page does not open: the address the app opens sends the browser on to the outside address again, and so does the page with the number when it reloads itself. After you approve, load that page through `{local}` once more and it goes back to the app."
    );
    let text = bench.connect().abandon();
    assert!(text.contains(&hint), "{text}");

    // 1. The address the app opens (its start replaced) is served, and sends
    //    the browser on to the outside address again.
    let query = form(&[
        ("response_type", "code"),
        ("client_id", &app.client_id),
        ("redirect_uri", &app.redirect),
        ("code_challenge", &app.challenge),
        ("code_challenge_method", "S256"),
        ("state", "state-of-chat"),
        ("resource", &app.mcp_address),
    ]);
    let opened_by_the_app = format!("{outside}/mcp/oauth/authorize?{query}");
    let first = browser.get(opened_by_the_app.strip_prefix(outside).unwrap());
    assert_eq!(first.status, 303, "{}", first.text());
    let sent_on = first.header("location").unwrap().to_string();
    assert!(sent_on.starts_with(&format!("{outside}/mcp/oauth/wait?ticket=")), "{sent_on}");

    // 2. That address, with its start replaced once more, is the page with
    //    the number; and the page reloads itself at the outside address.
    let page = browser.get(sent_on.strip_prefix(outside).unwrap());
    assert_eq!(page.status, 200, "{}", page.text());
    let body = page.text();
    let number = bench.pending()[0]["number"].as_str().unwrap().to_string();
    assert!(body.contains(&format!("<p class=\"number\">{number}</p>")), "{body}");
    assert!(
        body.contains(&format!("http-equiv=\"refresh\" content=\"3;url={outside}/mcp/oauth/wait?ticket=")),
        "the page reloads itself at the outside address: {body}"
    );

    // 3. Once the request is approved, the same page loaded through the local
    //    port goes back to the app.
    let (_, _, err) = common::cli(&bench.space, &["approve", &number, "--level", "view"]);
    let after = browser.get(sent_on.strip_prefix(outside).unwrap());
    assert_eq!(after.status, 302, "{err}{}", after.text());
    assert!(
        after.header("location").unwrap().starts_with(&format!("{BACK}?")),
        "{:?}",
        after.header("location")
    );
}

// ---- setup: what it found, what it will do, the plain questions, the next step --------------
//
// A scratch computer whose `PATH` holds only stand-ins that note every call
// (`SetupBench`). `tenawa setup` runs on a pseudo-terminal where a person
// is to be asked, and with nobody there where it is not. Every test owns
// its own rules: one test (`setup_runs_nothing_before_the_questions...`)
// reads the whole list of what the stand-ins were called with; the others
// look only at the calls of their own rule. An exit code is asserted
// nowhere here (its rule is owned by tests/setup.rs).

const ROLE_PROMPT: &str = "Answer 1 or 2 (the older words `main` and `member` work too):";
const ADDRESS_PROMPT: &str = "Answer y or n:";
const CAPTURE_PROMPT: &str = "(adds one line to your shell's start file) [y/n]";
const MODE_PROMPT: &str = "Answer 1 or 2, or Enter:";
const FIRST_LINE: &str = "tenawa setup: looked at this computer first";
const WILL_DO: &str = "This is what setup will do (how to undo each thing is shown at the end):";
const BUSY_443: &str =
    "! Tailscale's port 443 already serves something else. Setup will not put an address there by itself.";
const BY_HAND: &str = "The way by hand is in guide/connect.md, \"An address under a path, when something else already uses port 443\".";
const NEXT_DOCTOR: &str = "Next: `tenawa doctor` (it says what is left and how to fix it)";
const NEXT_CONNECT: &str = "Next: `tenawa connect` (connect a chat app)";

/// What `tailscale funnel status --json` says with something of the
/// person's own on port 443.
const SOMETHING_ELSE_ON_443: &str = "{\"TCP\":{\"443\":{\"HTTPS\":true}},\"Web\":{\"box.tail1234.ts.net:443\":{\"Handlers\":{\"/\":{\"Proxy\":\"http://127.0.0.1:3000\"}}}},\"AllowFunnel\":{\"box.tail1234.ts.net:443\":true}}\n";

struct SetupBench {
    space: EngineSpace,
}

impl SetupBench {
    /// A computer with an engine stand-in (it only says its version) and the
    /// loader programs of both kinds of computer. No tunnel program.
    fn new() -> SetupBench {
        let bench = SetupBench { space: EngineSpace::new().unwrap() };
        fs::create_dir_all(bench.bin()).unwrap();
        bench.stand_in("hc", "echo 'hc 0.1.21'\n");
        bench.stand_in("sh", "exit 0\n");
        bench.stand_in("bash", "exit 0\n");
        let loaded = format!("'{}/loaded-'", bench.root().display());
        bench.stand_in(
            "launchctl",
            &format!(
                "case \"$1\" in\n  print) [ -f {loaded}\"${{2##*/}}\" ] || {{ echo 'Could not find service' >&2; exit 113; }} ;;\n  bootstrap) file=\"${{3##*/}}\"; : > {loaded}\"${{file%.plist}}\" ;;\n  bootout) /bin/rm -f {loaded}\"${{2##*/}}\" ;;\nesac\n"
            ),
        );
        bench.stand_in("systemctl", "case \"$*\" in\n  *is-active*) exit 3 ;;\nesac\nexit 0\n");
        bench
    }

    /// Add a stand-in Tailscale that says `status` of what it serves.
    fn with_tailscale(self, status: &str) -> SetupBench {
        fs::write(self.serving(), status).unwrap();
        let on = self.root().join("funnel-on");
        self.stand_in(
            "tailscale",
            &format!(
                "case \"$*\" in\n  'status --json') echo '{{\"BackendState\":\"Running\"}}' ;;\n  'funnel status --json') /bin/cat '{}' ;;\n  'funnel --bg 8362') : > '{}' ;;\n  'funnel --https=443 --set-path=/ off') /bin/rm -f '{}' ;;\n  *) echo \"unexpected: $*\" >&2; exit 64 ;;\nesac\n",
                self.serving().display(),
                on.display(),
                on.display()
            ),
        );
        self
    }

    /// A Tailscale that cannot say what it serves.
    fn with_stopped_tailscale(self) -> SetupBench {
        self.stand_in("tailscale", "echo 'Tailscale is stopped.' >&2\nexit 1\n");
        self
    }

    fn root(&self) -> &Path {
        self.space.root()
    }

    fn bin(&self) -> PathBuf {
        self.root().join("stand-ins")
    }

    /// The file the stand-in Tailscale says what it serves from.
    fn serving(&self) -> PathBuf {
        self.root().join("serving.json")
    }

    fn zshrc(&self) -> PathBuf {
        self.space.home().join(".zshrc")
    }

    fn stand_in(&self, name: &str, body: &str) {
        let path = self.bin().join(name);
        let log = self.root().join("calls.log");
        let text = format!("#!/bin/sh\necho \"{name} $*\" >> '{}'\n{body}", log.display());
        tenawa_testkit::write_program(&path, &text).unwrap();
    }

    /// How the stand-ins were called so far, one call per line.
    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.root().join("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// How often Tailscale was asked what it serves.
    fn funnel_looks(&self) -> usize {
        self.calls().iter().filter(|call| call.as_str() == "tailscale funnel status --json").count()
    }

    /// The environment of a scratch computer: only the stand-ins.
    fn env<'a>(&'a self, more: &'a [(&'a str, &'a str)]) -> Vec<(String, String)> {
        let mut env = vec![
            ("PATH".to_string(), self.bin().display().to_string()),
            ("SHELL".to_string(), "/bin/zsh".to_string()),
            // No service starts here, so setup is not to wait for one.
            ("TENAWA_SETUP_SERVICE_WAIT_MS".to_string(), "0".to_string()),
        ];
        env.extend(more.iter().map(|(key, value)| (key.to_string(), value.to_string())));
        env
    }

    /// `tenawa <words>` with nobody at the keyboard (`unset` are removed
    /// from the environment of the scratch computer).
    fn run(&self, words: &[&str], more: &[(&str, &str)], unset: &[&str]) -> (String, String) {
        let mut command: Command = self.space.command(TENAWA);
        command.args(words).current_dir(self.space.home()).stdin(Stdio::null());
        for (key, value) in self.env(more) {
            command.env(key, value);
        }
        for key in unset {
            command.env_remove(key);
        }
        let output = command.output().unwrap();
        (String::from_utf8(output.stdout).unwrap(), String::from_utf8(output.stderr).unwrap())
    }

    /// `tenawa <words>` at a terminal.
    fn terminal(&self, words: &[&str], more: &[(&str, &str)]) -> AtTerminal {
        let env = self.env(more);
        let env: Vec<(&str, &str)> = env.iter().map(|(key, value)| (key.as_str(), value.as_str())).collect();
        AtTerminal::start_with(&self.space, words, &env)
    }

    fn settings(&self) -> tenawa_store::Settings {
        load_settings(&self.space.config_dir()).unwrap()
    }

    fn settings_file(&self) -> PathBuf {
        self.space.config_dir().join(tenawa_store::SETTINGS_FILE)
    }

    fn capture_lines(&self) -> usize {
        fs::read_to_string(self.zshrc()).map_or(0, |text| text.matches(&line_marker()).count())
    }

    /// Whether setup has changed anything: a settings file, a start-up file,
    /// tenawa's data folder, an auto-start entry.
    fn changed_anything(&self) -> bool {
        let entry = if cfg!(target_os = "macos") {
            self.space.home().join("Library/LaunchAgents/tenawa.service.plist")
        } else {
            self.space.home().join(".config/systemd/user/tenawa.service")
        };
        // (The scratch space makes the two folders of tenawa, empty.)
        let holds_something =
            |folder: PathBuf| fs::read_dir(folder).is_ok_and(|mut entries| entries.next().is_some());
        self.settings_file().exists()
            || self.zshrc().exists()
            || entry.exists()
            || holds_something(self.space.data_dir())
            || holds_something(self.space.config_dir())
    }
}

/// Every option setup takes but the ones named: a main computer, capture
/// off, no outside address, the engine started by `self`.
fn setup_options(left_out: &[&str]) -> Vec<&'static str> {
    let all = [
        ("--role", "main"),
        ("--capture", "off"),
        ("--address", "none"),
        ("--engine-start", "external"),
        ("--start-mode", "ask"),
    ];
    let mut words = vec!["setup"];
    for (option, value) in all {
        if !left_out.contains(&option) {
            words.extend([option, value]);
        }
    }
    words
}

#[test]
fn setup_runs_nothing_before_the_questions_and_shows_what_it_found_and_will_do_first() {
    let bench = SetupBench::new().with_tailscale("{}\n");
    let mut at = bench.terminal(&["setup", "--engine-start", "external"], &[]);
    at.wait_text(ROLE_PROMPT);
    let screen = at.text();
    let at_of = |text: &str| screen.find(text).unwrap_or_else(|| panic!("`{text}` missing from:\n{screen}"));
    let (found, will, role) =
        (at_of(FIRST_LINE), at_of(WILL_DO), at_of("Is this the first computer you use tenawa on?"));
    assert!(found == screen.len() - screen.trim_start().len() && found < will && will < role, "{screen}");
    // What it found: only what a look can know. The engine program is named, its version is not.
    let first_block = &screen[found..will];
    for line in [
        "✔ engine: a program was found (",
        "its version is asked after your answers",
        "✔ tailscale: found on PATH",
        "· cloudflared: not found on PATH",
    ] {
        assert!(first_block.contains(line), "`{line}` missing from:\n{first_block}");
    }
    assert!(!first_block.contains("0.1.21") && !first_block.contains("0.1."), "{first_block}");
    // What it will do, whatever is answered: no download, since an engine program is there.
    let second_block = &screen[will..role];
    assert!(
        second_block.contains("register the tenawa service to start by itself when you log in"),
        "{second_block}"
    );
    assert!(!screen.contains("download"), "{screen}");
    // Nothing at all was run until the first question: not even `hc --version`.
    assert_eq!(bench.calls(), Vec::<String>::new());
    // The one look comes right before the address question, and is the only call until then.
    at.type_line("main");
    at.wait_text(ADDRESS_PROMPT);
    assert_eq!(bench.calls(), ["tailscale funnel status --json"]);
    // A port that is not taken says nothing.
    assert!(!at.text().contains("port 443"), "{}", at.text());
    let _ = at.abandon();
}

#[test]
fn setup_with_no_engine_program_says_it_will_download_the_tested_build() {
    let bench = SetupBench::new();
    fs::remove_file(bench.bin().join("hc")).unwrap();
    let at = bench.terminal(&["setup"], &[]);
    at.wait_text(ROLE_PROMPT);
    let screen = at.abandon();
    assert!(screen.contains("· engine: no program was found"), "{screen}");
    // The download is named after the first block, which names no version.
    let first_block = &screen[..screen.find(WILL_DO).unwrap()];
    assert!(!first_block.contains(tenawa_core::engine::TESTED_VERSION), "{first_block}");
    let download = screen.lines().find(|line| line.contains("download the tested engine build")).unwrap();
    assert!(download.contains(&format!("version {}", tenawa_core::engine::TESTED_VERSION)), "{download}");
    assert!(download.contains("~/.local/bin"), "{download}");
    // A look finds no engine and installs nothing.
    assert!(!bench.space.home().join(".local").exists(), "nothing is installed before the questions");
}

#[test]
fn setup_an_engine_program_that_is_only_in_the_installers_folder_is_found_and_not_downloaded() {
    let bench = SetupBench::new();
    let folder = bench.space.home().join(".local/bin");
    fs::create_dir_all(&folder).unwrap();
    fs::rename(bench.bin().join("hc"), folder.join("hc")).unwrap();
    let at = bench.terminal(&["setup"], &[]);
    at.wait_text(ROLE_PROMPT);
    let screen = at.abandon();
    assert!(screen.contains("✔ engine: a program was found (~/.local/bin/hc)"), "{screen}");
    assert!(!screen.contains("download"), "{screen}");
}

#[test]
fn setup_with_something_else_on_port_443_says_so_before_the_address_question_and_makes_no_address() {
    let bench = SetupBench::new().with_tailscale(SOMETHING_ELSE_ON_443);
    let serving_before = fs::read(bench.serving()).unwrap();
    let mut at = bench.terminal(&["setup", "--engine-start", "external", "--start-mode", "ask"], &[]);
    at.wait_text(ROLE_PROMPT);
    at.type_line("main");
    at.wait_text(ADDRESS_PROMPT);
    let screen = at.text();
    let (line, question) = (
        screen.find(BUSY_443).expect(&screen),
        screen.find("Set up the MCP address that chat apps").unwrap(),
    );
    assert!(line < question, "the line comes before the question:\n{screen}");
    at.type_line("auto");
    at.wait_text(CAPTURE_PROMPT);
    at.type_line("off");
    let text = at.ended();
    // The pointer is in the line before the question and in the failure sentence of the step.
    assert_eq!(text.matches(BY_HAND).count(), 2, "{text}");
    assert!(text.contains("- Outside address: FAILED: Tailscale Funnel did not make the outside address: Tailscale already serves something else on port 443"), "{text}");
    // Nothing was turned on, and what Tailscale serves is byte for byte what it was.
    assert_eq!(fs::read(bench.serving()).unwrap(), serving_before);
    assert!(
        !bench.calls().iter().any(|call| call.contains("funnel --bg") || call.contains(" off")),
        "{:?}",
        bench.calls()
    );
    assert_eq!(bench.settings().outside, None);
}

/// What the stand-in Tailscale says when the person's own site is on 443 under `/`, with
/// these paths of the three lines tenawa needs under `/tenawa` there too (each forwarding to
/// tenawa's port with its own path at the end of the target), Funnel on.
fn hand_made_lines_on_443(paths: &[&str]) -> String {
    let mut handlers = json!({ "/": { "Proxy": "http://127.0.0.1:3000" } });
    for path in paths {
        handlers[*path] = json!({ "Proxy": format!("http://127.0.0.1:8362{path}") });
    }
    json!({
        "TCP": { "443": { "HTTPS": true } },
        "Web": { "box.tail1234.ts.net:443": { "Handlers": handlers } },
        "AllowFunnel": { "box.tail1234.ts.net:443": true },
    })
    .to_string()
}

const HAND_MADE_PATHS: [&str; 3] = [
    "/tenawa",
    "/.well-known/oauth-protected-resource/tenawa",
    "/.well-known/oauth-authorization-server/tenawa",
];

#[test]
fn setup_does_not_warn_about_port_443_for_the_three_hand_made_lines() {
    // All three there: 443 is not busy for tenawa, and the look says nothing. (That one or two
    // of them still leave it busy is pinned where the look is made: tests/address.rs of
    // tenawa-setup.)
    let bench = SetupBench::new().with_tailscale(&hand_made_lines_on_443(&HAND_MADE_PATHS));
    let mut at = bench.terminal(&["setup", "--engine-start", "external", "--start-mode", "ask"], &[]);
    at.wait_text(ROLE_PROMPT);
    at.type_line("main");
    at.wait_text(ADDRESS_PROMPT);
    let screen = at.text();
    assert!(!screen.contains("port 443") && !screen.contains(BUSY_443), "{screen}");
    // The look is the one status question.
    assert_eq!(bench.calls(), ["tailscale funnel status --json"]);
    let _ = at.abandon();
}

#[test]
fn setup_with_the_three_hand_made_lines_makes_the_address_by_answering_y_and_turns_nothing_on() {
    let bench = SetupBench::new().with_tailscale(&hand_made_lines_on_443(&HAND_MADE_PATHS));
    let mut at = bench.terminal(&["setup", "--engine-start", "external", "--start-mode", "ask"], &[]);
    at.wait_text(ROLE_PROMPT);
    at.type_line("main");
    at.wait_text(ADDRESS_PROMPT);
    at.type_line("auto");
    at.wait_text(CAPTURE_PROMPT);
    at.type_line("off");
    let text = at.ended();
    assert!(
        text.contains("- Outside address: https://box.tail1234.ts.net/tenawa (the three Tailscale Funnel lines under that path, each forwarding to tenawa, that setup has no record of turning on"),
        "{text}"
    );
    assert!(text.contains(NEXT_CONNECT), "{text}");
    assert_eq!(bench.settings().outside.unwrap().address, "https://box.tail1234.ts.net/tenawa");
    // Only what Tailscale serves was asked (twice: the look before the question, and the step).
    assert_eq!(bench.funnel_looks(), 2, "{:?}", bench.calls());
    assert!(
        bench
            .calls()
            .iter()
            .filter(|call| call.starts_with("tailscale"))
            .all(|call| call == "tailscale funnel status --json"),
        "{:?}",
        bench.calls()
    );
}

#[test]
fn setup_the_blocks_come_before_the_port_443_line_when_the_address_is_the_first_question() {
    let bench = SetupBench::new().with_tailscale(SOMETHING_ELSE_ON_443);
    common::write_settings(&bench.space, "role = \"main\"\n");
    let at = bench.terminal(&["setup", "--engine-start", "external"], &[]);
    at.wait_text(ADDRESS_PROMPT);
    let screen = at.abandon();
    let (blocks, line, question) = (
        screen.find(FIRST_LINE).expect(&screen),
        screen.find("port 443").expect(&screen),
        screen.find("Set up the MCP address that chat apps").expect(&screen),
    );
    assert!(blocks < line && line < question, "{screen}");
}

#[test]
fn setup_that_cannot_read_what_tailscale_serves_says_so_and_goes_on() {
    let bench = SetupBench::new().with_stopped_tailscale();
    let mut at = bench.terminal(&["setup", "--engine-start", "external", "--start-mode", "ask"], &[]);
    at.wait_text(ROLE_PROMPT);
    at.type_line("main");
    at.wait_text(ADDRESS_PROMPT);
    let screen = at.text();
    let (line, question) = (
        screen.find("· could not read what Tailscale serves").expect(&screen),
        screen.find("Set up the MCP address that chat apps").unwrap(),
    );
    assert!(line < question, "{screen}");
    assert!(!screen.contains("is free") && !screen.contains("port 443"), "{screen}");
    // It went on: the question was asked and `y` was taken, and the run goes to its end. The
    // step fails for the reason Tailscale gave, and no pointer to port 443 is given for that.
    for answer in ["auto", "off"] {
        at.type_line(answer);
    }
    let text = at.ended();
    assert!(text.contains("- Role: main"), "{text}");
    assert!(text.contains("Tailscale could not be asked: Tailscale is stopped."), "{text}");
    assert!(!text.contains("guide/connect.md"), "{text}");
}

#[test]
fn setup_does_not_look_at_port_443_for_a_computer_that_joins() {
    let bench = SetupBench::new().with_tailscale(SOMETHING_ELSE_ON_443);
    let mut at = bench.terminal(&["setup", "--engine-start", "external", "--start-mode", "ask"], &[]);
    at.wait_text(ROLE_PROMPT);
    at.type_line("member");
    at.wait_text("Enter to leave it open");
    at.type_line("https://main.example");
    at.wait_text(CAPTURE_PROMPT);
    at.type_line("off");
    let text = at.ended();
    assert!(!text.contains("outside address to reach") && !text.contains("port 443"), "{text}");
    assert!(text.contains("tenawa join https://main.example"), "{text}");
    assert_eq!(bench.funnel_looks(), 0, "{:?}", bench.calls());
}

#[test]
fn setup_does_not_look_at_port_443_for_a_run_with_an_address_option() {
    let bench = SetupBench::new().with_tailscale(SOMETHING_ELSE_ON_443);
    let mut at = bench
        .terminal(&["setup", "--engine-start", "external", "--address", "none", "--start-mode", "ask"], &[]);
    at.wait_text(ROLE_PROMPT);
    at.type_line("main");
    at.wait_text(CAPTURE_PROMPT);
    at.type_line("off");
    let text = at.ended();
    assert!(!text.contains("port 443"), "{text}");
    assert_eq!(bench.funnel_looks(), 0, "{:?}", bench.calls());
}

#[test]
fn setup_does_not_look_at_port_443_when_the_settings_hold_an_answer_for_the_address() {
    let bench = SetupBench::new().with_tailscale(SOMETHING_ELSE_ON_443);
    common::write_settings(
        &bench.space,
        "role = \"main\"\n\n[outside]\naddress = \"https://tenawa.test/mcp\"\nmade_by = \"manual\"\n",
    );
    let mut at = bench.terminal(&["setup", "--engine-start", "external", "--start-mode", "ask"], &[]);
    at.wait_text(CAPTURE_PROMPT);
    at.type_line("off");
    let text = at.ended();
    assert!(!text.contains("outside address to reach") && !text.contains("port 443"), "{text}");
    assert_eq!(bench.funnel_looks(), 0, "{:?}", bench.calls());
}

#[test]
fn setup_does_not_look_at_port_443_without_tailscale() {
    let bench = SetupBench::new();
    let mut at = bench.terminal(&["setup", "--engine-start", "external"], &[]);
    at.wait_text(ROLE_PROMPT);
    at.type_line("main");
    at.wait_text(ADDRESS_PROMPT);
    // (Without the program a look would fail and say so: nothing is said.)
    let screen = at.text();
    assert!(!screen.contains("could not read what Tailscale serves"), "{screen}");
    let _ = at.abandon();
}

#[test]
fn setup_without_a_terminal_does_not_look_at_port_443_and_prints_no_blocks() {
    let bench = SetupBench::new().with_tailscale(SOMETHING_ELSE_ON_443);
    // The address is the one answer missing: with nobody to ask, setup stops.
    let (out, err) = bench.run(&setup_options(&["--address"]), &[], &[]);
    assert!(err.contains("there is no answer for: --address"), "{err}");
    assert_eq!(bench.funnel_looks(), 0, "{:?}", bench.calls());
    assert!(!out.contains(FIRST_LINE) && !out.contains(WILL_DO), "{out}");
    // A run that goes on prints the report, and not the blocks either.
    let (out, _) = bench.run(&setup_options(&[]), &[], &[]);
    assert!(out.starts_with("What setup did, and how to undo each thing:"), "{out}");
    assert!(!out.contains(FIRST_LINE) && !out.contains(WILL_DO), "{out}");
}

#[test]
fn setup_without_an_answer_to_the_role_changes_nothing() {
    let bench = SetupBench::new();
    let mut at = bench.terminal(&setup_options(&["--role"]), &[]);
    at.wait_text(ROLE_PROMPT);
    // An empty answer opens nothing, three times.
    for _ in 0..3 {
        at.type_line("");
    }
    let text = at.ended();
    assert!(text.contains("no answer for: --role"), "{text}");
    assert!(!bench.changed_anything());
}

#[test]
fn setup_without_an_answer_to_the_outside_address_changes_nothing() {
    let bench = SetupBench::new();
    let mut at = bench.terminal(&setup_options(&["--address"]), &[]);
    at.wait_text(ADDRESS_PROMPT);
    for _ in 0..3 {
        at.type_line("");
    }
    let text = at.ended();
    assert!(text.contains("no answer for: --address"), "{text}");
    assert!(!bench.changed_anything());
}

#[test]
fn setup_without_an_answer_to_capture_changes_nothing() {
    let bench = SetupBench::new();
    let mut at = bench.terminal(&setup_options(&["--capture"]), &[]);
    at.wait_text(CAPTURE_PROMPT);
    for _ in 0..3 {
        at.type_line("");
    }
    let text = at.ended();
    assert!(text.contains("no answer for: --capture"), "{text}");
    assert!(!bench.changed_anything());
}

#[test]
fn setup_enter_at_the_start_mode_leaves_it_not_chosen_and_no_default_appears() {
    let bench = SetupBench::new();
    let mut at = bench.terminal(&setup_options(&["--start-mode"]), &[]);
    at.wait_text(MODE_PROMPT);
    let screen = at.text();
    assert!(screen.contains("(Enter: decide later):"), "{screen}");
    assert!(
        screen.contains(
            "1) start it as you would yourself: it asks for permission as its own settings say (ask)"
        ),
        "{screen}"
    );
    assert!(
        screen.contains(
            "2) add the agent's own \"do not ask for permission\" option, when it has one (bypass)"
        ),
        "{screen}"
    );
    at.type_line("");
    let text = at.ended();
    assert_eq!(bench.settings().start_mode, None);
    assert!(text.contains("- Start mode: not chosen."), "{text}");
}

#[test]
fn setup_run_again_with_enter_only_keeps_every_value_capture_stays_on() {
    let bench = SetupBench::new();
    let (out, err) = bench.run(
        &[
            "setup",
            "--role",
            "main",
            "--capture",
            "on",
            "--address",
            "none",
            "--engine-start",
            "external",
            "--start-mode",
            "ask",
            "--language",
            "en",
        ],
        &[],
        &[],
    );
    assert!(out.contains("- Capture: Capture is on for zsh"), "{out}{err}");
    assert_eq!(bench.capture_lines(), 1);
    // Again at a terminal, with an empty line for whatever is asked.
    let mut at = bench.terminal(&["setup"], &[]);
    at.wait_text(MODE_PROMPT);
    let screen = at.text();
    // Only what was not answered before is asked; the start mode says what it keeps.
    assert!(screen.contains("(Enter: keep ask):"), "{screen}");
    for asked_again in ["first computer", "outside address to reach", "Open new terminal windows"] {
        assert!(!screen.contains(asked_again), "`{asked_again}` was asked again:\n{screen}");
    }
    at.type_line("");
    let _ = at.ended();
    let settings = bench.settings();
    assert_eq!(
        (settings.capture.enabled, settings.start_mode.map(|mode| mode.as_str())),
        (Some(true), Some("ask"))
    );
    assert_eq!(bench.capture_lines(), 1, "the line is still in the shell's start file");
}

#[test]
fn setup_a_computer_that_joins_is_not_asked_for_an_address_and_is_shown_the_join_command() {
    let bench = SetupBench::new();
    let mut at = bench.terminal(&["setup", "--engine-start", "external", "--start-mode", "ask"], &[]);
    at.wait_text(ROLE_PROMPT);
    let role_screen = at.text();
    assert!(
        role_screen
            .contains("1) yes, the first one: it becomes the main computer and gets the outside address"),
        "{role_screen}"
    );
    assert!(
        role_screen.contains("2) no, there is a main computer already: this one joins it"),
        "{role_screen}"
    );
    at.type_line("member");
    at.wait_text("Enter to leave it open");
    at.type_line("https://main.example");
    at.wait_text(CAPTURE_PROMPT);
    at.type_line("off");
    let text = at.ended();
    assert!(!text.contains("outside address to reach"), "{text}");
    assert!(text.contains("- Role: member: not joined yet."), "{text}");
    assert!(text.contains("Run: tenawa join https://main.example"), "{text}");
}

#[test]
fn setup_asks_the_outside_address_in_plain_words_and_y_is_auto_and_n_is_none() {
    let bench = SetupBench::new();
    let mut at = bench
        .terminal(&["setup", "--engine-start", "external", "--role", "main", "--start-mode", "ask"], &[]);
    at.wait_text(ADDRESS_PROMPT);
    let screen = at.text();
    for line in [
        "Set up the MCP address that chat apps (ChatGPT, Claude, Grok) are given?",
        "y) yes: with Tailscale or Cloudflare, when this computer has one of them",
        "n) no: no outside address",
        "(The older words `auto`, `tailscale`, `cloudflare`, `none` and an https:// address work too.)",
    ] {
        assert!(screen.contains(line), "`{line}` missing from:\n{screen}");
    }
    // `y` promises no address: with neither tunnel program there, setup makes none and says so.
    at.type_line("y");
    at.wait_text(CAPTURE_PROMPT);
    at.type_line("off");
    let text = at.ended();
    assert!(text.contains("- Outside address: none was made (`tailscale` was not found on PATH; `cloudflared` was not found on PATH)"), "{text}");
    assert_eq!(bench.settings().outside, None);
    // `n` is none: the answer is kept, so that a later run does not ask again.
    let bench = SetupBench::new();
    let mut at = bench
        .terminal(&["setup", "--engine-start", "external", "--role", "main", "--start-mode", "ask"], &[]);
    at.wait_text(ADDRESS_PROMPT);
    at.type_line("n");
    at.wait_text(CAPTURE_PROMPT);
    at.type_line("off");
    let text = at.ended();
    assert!(text.contains("- Outside address: none. To get one: install Tailscale"), "{text}");
    let again = bench.terminal(&["setup", "--engine-start", "external", "--start-mode", "ask"], &[]);
    assert!(!again.ended().contains("outside address to reach"), "the answer none is not asked again");
}

#[test]
fn setup_capture_is_answered_with_y_or_n() {
    let words =
        ["setup", "--engine-start", "external", "--role", "main", "--address", "none", "--start-mode", "ask"];
    for (answer, on) in [("y", true), ("n", false)] {
        let bench = SetupBench::new();
        let mut at = bench.terminal(&words, &[]);
        at.wait_text(CAPTURE_PROMPT);
        at.type_line(answer);
        let _ = at.ended();
        assert_eq!(bench.settings().capture.enabled, Some(on), "{answer}");
        assert_eq!(bench.capture_lines(), usize::from(on), "{answer}");
    }
}

#[test]
fn setup_the_language_is_never_asked_and_the_last_line_is_the_next_step() {
    let bench = SetupBench::new();
    let mut at = bench.terminal(&["setup", "--engine-start", "external", "--start-mode", "ask"], &[]);
    for (prompt, answer) in [(ROLE_PROMPT, "main"), (ADDRESS_PROMPT, "none"), (CAPTURE_PROMPT, "off")] {
        at.wait_text(prompt);
        at.type_line(answer);
    }
    let text = at.ended();
    assert!(!text.contains("Language /") && !text.contains("en or ko") && !text.contains("언어"), "{text}");
    // The last line of what was written, at a terminal too.
    assert!(last_line(&text).starts_with("Next: `tenawa "), "{text}");
}

#[test]
fn setup_every_question_comes_before_any_change() {
    let bench = SetupBench::new();
    let mut at = bench.terminal(&["setup", "--engine-start", "external"], &[]);
    for (prompt, answer) in [(ROLE_PROMPT, "main"), (ADDRESS_PROMPT, "none"), (CAPTURE_PROMPT, "on")] {
        at.wait_text(prompt);
        at.type_line(answer);
        assert!(!bench.changed_anything(), "something changed before the last question");
    }
    at.wait_text(MODE_PROMPT);
    assert!(!bench.changed_anything(), "something changed before the last question");
    let _ = at.abandon();
}

// ---- setup: the next step -------------------------------------------------------------------

fn last_line(out: &str) -> &str {
    out.trim_end().lines().last().unwrap_or_default()
}

#[test]
fn setup_next_1_a_run_that_ended_early_or_stopped_has_no_next_line() {
    // Stopped for a missing answer.
    let bench = SetupBench::new();
    let (out, err) = bench.run(&setup_options(&["--capture"]), &[], &[]);
    assert!(err.contains("there is no answer for: --capture"), "{err}");
    assert!(!out.contains("Next:") && !err.contains("Next:"), "{out}{err}");
    // Stopped for a refusal: a joined computer is not made a main computer.
    let bench = SetupBench::new();
    common::write_settings(&bench.space, "role = \"member\"\nmain_address = \"https://main.example\"\n");
    let (out, err) = bench.run(&setup_options(&[]), &[], &[]);
    assert!(err.contains("tenawa leave"), "{err}");
    assert!(!out.contains("Next:") && !err.contains("Next:"), "{out}{err}");
    // The engine step failed and setup stopped: an engine that is too old.
    let bench = SetupBench::new();
    bench.stand_in("hc", "echo 'hc 0.0.1'\n");
    let (out, err) = bench.run(&setup_options(&[]), &[], &[]);
    assert!(err.contains("engine_too_old"), "{err}");
    assert!(!out.contains("Next:") && !err.contains("Next:"), "{out}{err}");
}

#[test]
fn setup_next_2_a_failed_step_points_to_doctor() {
    let bench = SetupBench::new();
    // Tailscale is asked for by name and is not there: a failed step.
    let (out, err) = bench.run(
        &[
            "setup",
            "--role",
            "main",
            "--capture",
            "off",
            "--engine-start",
            "external",
            "--address",
            "tailscale",
        ],
        &[],
        &[],
    );
    assert!(out.contains("FAILED:") && err.contains("a step failed"), "{out}{err}");
    assert_eq!(last_line(&out), NEXT_DOCTOR, "{out}");
    // A failed step comes before the join command and before `connect`: the start-up file of the
    // shell cannot be read (a folder is where it should be), so capture fails.
    for words in [
        vec![
            "setup",
            "--role",
            "member",
            "--main-address",
            "https://main.example",
            "--capture",
            "on",
            "--shell",
            "zsh",
            "--engine-start",
            "external",
        ],
        vec![
            "setup",
            "--role",
            "main",
            "--capture",
            "on",
            "--shell",
            "zsh",
            "--engine-start",
            "external",
            "--address",
            "https://tenawa.test/mcp",
        ],
    ] {
        let bench = SetupBench::new();
        fs::create_dir(bench.zshrc()).unwrap();
        let (out, err) = bench.run(&words, &[], &[]);
        assert!(out.contains("- Capture: FAILED:") && err.contains("a step failed"), "{out}{err}");
        assert_eq!(last_line(&out), NEXT_DOCTOR, "{words:?}: {out}");
    }
}

#[test]
fn setup_next_3_a_computer_that_is_to_join_gets_its_join_command_and_then_doctor() {
    let bench = SetupBench::new();
    let (out, err) = bench.run(
        &[
            "setup",
            "--role",
            "member",
            "--main-address",
            "https://main.example",
            "--host",
            "mb",
            "--capture",
            "off",
            "--engine-start",
            "external",
        ],
        &[],
        &[],
    );
    assert_eq!(err, "");
    assert_eq!(
        last_line(&out),
        "Next: run `tenawa join https://main.example --host mb` (shown above); after the main computer has approved it, run `tenawa doctor`",
        "{out}"
    );
}

#[test]
fn setup_next_4_a_computer_that_is_joined_already_points_to_doctor() {
    let bench = SetupBench::new();
    common::write_settings(
        &bench.space,
        "role = \"member\"\nhost = \"mb\"\nmain_address = \"https://main.example\"\n",
    );
    let (out, err) = bench.run(&["setup", "--capture", "off", "--engine-start", "external"], &[], &[]);
    assert_eq!(err, "");
    assert!(out.contains("member: already joined to https://main.example"), "{out}");
    assert_eq!(last_line(&out), NEXT_DOCTOR, "{out}");
}

#[test]
fn setup_next_5_a_main_computer_with_a_plain_outside_address_points_to_connect() {
    let bench = SetupBench::new();
    let (out, err) = bench.run(
        &[
            "setup",
            "--role",
            "main",
            "--capture",
            "off",
            "--engine-start",
            "external",
            "--address",
            "https://tenawa.test/mcp",
        ],
        &[],
        &[],
    );
    assert_eq!(err, "");
    assert_eq!(last_line(&out), NEXT_CONNECT, "{out}");
}

#[test]
fn setup_next_6_a_main_computer_without_such_an_address_points_to_doctor() {
    // No outside address.
    let bench = SetupBench::new();
    let (out, _) = bench.run(&setup_options(&[]), &[], &[]);
    assert_eq!(last_line(&out), NEXT_DOCTOR, "{out}");
    // An address in the settings that is not a plain address (`status` would not show it).
    let bench = SetupBench::new();
    common::write_settings(
        &bench.space,
        "role = \"main\"\n\n[outside]\naddress = \"https://user:pw@tenawa.test/mcp\"\nmade_by = \"manual\"\n",
    );
    let (out, err) = bench.run(&["setup", "--capture", "off", "--engine-start", "external"], &[], &[]);
    assert_eq!(err, "");
    assert_eq!(last_line(&out), NEXT_DOCTOR, "{out}");
}

// ---- setup: the language ----------------------------------------------------------------------

/// The language setup spoke in a run with nobody there (its first line says).
fn language_spoken(env: &[(&str, &str)], unset: &[&str]) -> Language {
    let bench = SetupBench::new();
    let (out, _) = bench.run(&setup_options(&[]), env, unset);
    match out.lines().next() {
        Some("What setup did, and how to undo each thing:") => Language::En,
        Some("준비 명령이 한 일과 되돌리는 법:") => Language::Ko,
        other => panic!("{other:?} in:\n{out}"),
    }
}

#[test]
fn setup_with_a_korean_locale_and_no_language_in_the_settings_speaks_korean_and_writes_it() {
    let bench = SetupBench::new();
    // (Only the role is asked; the Korean words of the questions are pinned by unit tests. The
    // locale is the bare `ko`: which marks end the language part of `ko_KR.UTF-8` is pinned by
    // the unit test of `locale_language` alone, so that no command test is a second owner of one.)
    let mut at = bench.terminal(
        &[
            "setup",
            "--engine-start",
            "external",
            "--address",
            "none",
            "--capture",
            "off",
            "--start-mode",
            "ask",
        ],
        &[("LANG", "ko")],
    );
    at.wait_text("나머지는 아래 답에 따라 정해집니다.");
    let screen = at.text();
    // The first screen is already Korean.
    assert!(screen.trim_start().starts_with("tenawa 준비 — 먼저 이 컴퓨터를 살폈습니다"), "{screen}");
    assert!(screen.contains("이렇게 하겠습니다 (되돌리는 법은 끝에 보여 드립니다):"), "{screen}");
    at.type_line("main");
    let text = at.ended();
    assert!(last_line(&text).starts_with("다음: `tenawa "), "{text}");
    // What setup chose is what the service, the pages and every later command read.
    assert_eq!(bench.settings().language, Some(Language::Ko));
}

#[test]
fn setup_an_empty_locale_variable_counts_as_not_set_and_no_variable_is_english() {
    use Language::{En, Ko};
    // (The order of the variables and the language part of a locale are pinned by the unit tests.)
    for (env, unset, wanted) in [
        (vec![("LC_ALL", ""), ("LANG", "ko")], vec![], Ko),
        (vec![("LC_ALL", ""), ("LC_MESSAGES", ""), ("LANG", "ko")], vec![], Ko),
        (vec![], vec!["LANG"], En),
    ] {
        assert_eq!(language_spoken(&env, &unset), wanted, "{env:?} without {unset:?}");
    }
}

#[test]
fn setup_a_language_in_the_settings_wins_over_the_environment_and_stays() {
    let bench = SetupBench::new();
    common::write_settings(&bench.space, "language = \"en\"\n");
    let (out, _) = bench.run(&setup_options(&[]), &[("LANG", "ko")], &[]);
    assert!(out.starts_with("What setup did, and how to undo each thing:"), "{out}");
    assert!(out.contains("- Language: en (as chosen before)"), "{out}");
    assert_eq!(bench.settings().language, Some(Language::En));
    // And the other way round.
    let bench = SetupBench::new();
    common::write_settings(&bench.space, "language = \"ko\"\n");
    let (out, _) = bench.run(&setup_options(&[]), &[("LANG", "en_US.UTF-8")], &[]);
    assert!(out.starts_with("준비 명령이 한 일과 되돌리는 법:"), "{out}");
    assert_eq!(bench.settings().language, Some(Language::Ko));
}

#[test]
fn setup_the_language_option_changes_what_the_settings_hold() {
    let bench = SetupBench::new();
    common::write_settings(&bench.space, "language = \"en\"\n");
    let mut words = setup_options(&[]);
    words.extend(["--language", "ko"]);
    let (out, _) = bench.run(&words, &[("LANG", "en_US.UTF-8")], &[]);
    assert!(out.starts_with("준비 명령이 한 일과 되돌리는 법:"), "{out}");
    assert_eq!(bench.settings().language, Some(Language::Ko));
}

#[test]
fn setup_a_run_that_stops_writes_no_language_but_speaks_the_one_it_decided() {
    let bench = SetupBench::new();
    let (_, err) = bench.run(&setup_options(&["--capture"]), &[("LANG", "ko")], &[]);
    assert!(err.contains("터미널에 연결되어 있지 않아 물어볼 수 없고"), "{err}");
    assert!(!bench.settings_file().exists(), "nothing was written");
}

#[test]
fn setup_settings_that_cannot_be_read_are_refused_in_the_language_option_else_the_locale() {
    // Settings that cannot be read hold no language to keep: `--language` decides, else the
    // locale rule does, like for settings without one. Nothing is written over the file.
    let said = |option: &[&str], locale: &str| {
        let bench = SetupBench::new();
        let broken = "language = \"klingon\"\n";
        common::write_settings(&bench.space, broken);
        let mut words = setup_options(&[]);
        words.extend(option);
        let (out, err) = bench.run(&words, &[("LANG", locale)], &[]);
        assert_eq!(out, "");
        assert_eq!(
            fs::read_to_string(bench.settings_file()).unwrap(),
            broken,
            "the file is not written over"
        );
        err
    };
    let cases = [
        (said(&["--language", "ko"], "en_US.UTF-8"), "tenawa: 설정을 쓸 수 없습니다: "),
        (said(&[], "ko"), "tenawa: 설정을 쓸 수 없습니다: "),
        (said(&[], "en_US.UTF-8"), "tenawa: the settings cannot be used: "),
        (said(&["--language", "en"], "ko"), "tenawa: the settings cannot be used: "),
    ];
    // (Printed here so that a run shows the sentences.)
    for (err, _) in &cases {
        eprint!("{err}");
    }
    // What follows the colon is the store's own error, passed through in English in all four (it
    // gives the kind and the place of the mistake and none of the file's words).
    let mut details = Vec::new();
    for (err, lead) in &cases {
        let detail = err.strip_prefix(lead).unwrap_or_else(|| panic!("`{lead}` is not the start of {err}"));
        details.push(detail);
    }
    for detail in details {
        assert!(detail.contains("line 1, column "), "{detail}");
        assert!(!detail.chars().any(|c| ('\u{ac00}'..='\u{d7a3}').contains(&c)), "{detail}");
    }
}

#[test]
fn setup_the_environment_is_looked_at_by_setup_only() {
    let bench = SetupBench::new();
    let korean = [("LANG", "ko")];
    // The help of setup itself reads the settings: English until a language is written.
    let (out, _) = bench.run(&["setup", "--help"], &korean, &[]);
    assert!(out.contains("Usage:") && !out.contains("사용법:"), "{out}");
    // So do the other commands.
    let (out, _) = bench.run(&["status"], &korean, &[]);
    assert!(out.contains("Role:") && !out.contains("역할:"), "{out}");
}

#[test]
fn setup_says_the_shell_it_cannot_tell_in_the_one_language_it_decided_and_in_that_one_alone() {
    // Capture is the one answer that needs a shell, and `SHELL` names none capture knows.
    let said = |locale: &str| {
        let bench = SetupBench::new();
        let (out, err) = bench.run(
            &setup_options(&["--capture"]).into_iter().chain(["--capture", "on"]).collect::<Vec<_>>(),
            &[("LANG", locale), ("SHELL", "/bin/tcsh")],
            &[],
        );
        assert_eq!(out, "");
        assert!(!bench.changed_anything());
        err
    };
    let korean = said("ko");
    let english = said("en_US.UTF-8");
    // (Printed here so that a run shows the sentences.)
    eprintln!("{korean}{english}");
    // One sentence, wholly in one language: nothing of the other one is in it.
    assert_eq!(
        korean,
        "tenawa: 어떤 셸을 쓰는지 알 수 없습니다 (`SHELL` 이 붙잡기가 아는 셸이 아닙니다): `--shell zsh`, `--shell bash`, `--shell fish` 중 하나를 주세요. 아무것도 바꾸지 않았습니다.\n"
    );
    assert_eq!(
        english,
        "tenawa: cannot tell which shell you use (`SHELL` names none capture knows): give `--shell zsh`, `--shell bash` or `--shell fish`. Nothing was changed.\n"
    );
}

#[test]
fn setup_says_the_home_folder_it_cannot_find_in_the_language_it_decided() {
    // The same rule as for every other sentence of the run: `--language`, else the settings, else
    // the locale. (The folders are named by the scratch space, so that the settings are there to
    // be read while `HOME` is not set.)
    const KO: &str = "tenawa: 홈 폴더 위치를 알 수 없습니다: HOME 이 설정되어 있지 않습니다\n";
    const EN: &str = "tenawa: cannot tell where the home folder is: HOME is not set\n";
    let said = |settings: Option<&str>, option: &[&str], locale: &str| {
        let bench = SetupBench::new();
        if let Some(settings) = settings {
            common::write_settings(&bench.space, settings);
        }
        let mut words = setup_options(&[]);
        words.extend(option);
        let (out, err) = bench.run(&words, &[("LANG", locale)], &["HOME"]);
        assert_eq!(out, "");
        err
    };
    let (ko, en) = ("language = \"ko\"\n", "language = \"en\"\n");
    // No language anywhere else: the locale rule.
    assert_eq!(said(None, &[], "ko"), KO);
    assert_eq!(said(None, &[], "en_US.UTF-8"), EN);
    // The settings win over the locale, both ways.
    assert_eq!(said(Some(ko), &[], "en_US.UTF-8"), KO);
    assert_eq!(said(Some(en), &[], "ko"), EN);
    // `--language` wins over both.
    assert_eq!(said(Some(en), &["--language", "ko"], "en_US.UTF-8"), KO);
    assert_eq!(said(Some(ko), &["--language", "en"], "ko"), EN);
    // (Printed here so that a run shows the sentences.)
    eprint!("{}{}", said(None, &[], "ko"), said(Some(ko), &[], "en_US.UTF-8"));
}

#[test]
fn setup_is_not_reached_when_no_folder_of_tenawa_can_be_named_and_the_program_says_so_in_english() {
    // Without `HOME` and without any variable that names tenawa's folders, no command starts: the
    // program refuses before setup runs, in English, whatever the locale (there are no settings
    // to read and only setup looks at the locale).
    let bench = SetupBench::new();
    let (out, err) = bench.run(
        &setup_options(&[]),
        &[("LANG", "ko")],
        &["HOME", "TENAWA_CONFIG_DIR", "TENAWA_DATA_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME"],
    );
    eprint!("{err}");
    assert_eq!(out, "");
    assert_eq!(err, "tenawa: cannot tell where tenawa keeps its files: HOME is not set\n");

    // The narrower case: the program refuses as soon as EITHER of its two folders cannot be named,
    // not only when neither can. Here the settings folder is named (and its settings are readable
    // and say `ko`), and the data folder is not (`HOME`, `TENAWA_DATA_DIR` and `XDG_DATA_HOME` are
    // unset): the refusal is the same English sentence, also under `--language ko` and a Korean
    // locale, because the settings are not read when a folder is missing.
    let bench = SetupBench::new();
    common::write_settings(&bench.space, "language = \"ko\"\n");
    let mut words = setup_options(&[]);
    words.extend(["--language", "ko"]);
    let (out, err) = bench.run(&words, &[("LANG", "ko")], &["HOME", "TENAWA_DATA_DIR", "XDG_DATA_HOME"]);
    eprint!("{err}");
    assert_eq!(out, "");
    assert_eq!(err, "tenawa: cannot tell where tenawa keeps its files: HOME is not set\n");
}

#[test]
fn setup_does_not_translate_the_message_of_an_error_it_passes_through_under_a_korean_locale() {
    // `tenawa: <code>: <message>`: the message is the library's own and is not translated
    // anywhere in the product, setup included.
    let said = |option: &str, value: &str| {
        let bench = SetupBench::new();
        let mut words = setup_options(&[]);
        words.extend([option, value]);
        let (out, err) = bench.run(&words, &[("LANG", "ko")], &[]);
        assert_eq!(out, "");
        assert!(!bench.changed_anything());
        err
    };
    let address = said("--main-address", "http://main.example");
    let host = said("--host", "a b");
    // (Printed here so that a run shows the sentences.)
    eprint!("{address}{host}");
    assert!(address.starts_with("tenawa: invalid_input: The main computer's address must be"), "{address}");
    assert!(host.starts_with("tenawa: invalid_input: A computer's name is 1 to 64"), "{host}");
    for err in [&address, &host] {
        assert!(!err.chars().any(|c| ('\u{ac00}'..='\u{d7a3}').contains(&c)), "{err}");
    }
}

#[test]
fn setup_with_an_english_or_empty_locale_writes_en_into_the_settings() {
    // (What the first line says is pinned by the test of empty variables; this one owns what is
    // written: a language setup decided is written, the English one too.)
    for (env, unset) in [
        (vec![("LANG", "en_US.UTF-8")], vec![]),
        (vec![("LANG", "C")], vec![]),
        (vec![("LC_ALL", ""), ("LANG", "")], vec![]),
        (vec![], vec!["LANG"]),
    ] {
        let bench = SetupBench::new();
        bench.run(&setup_options(&[]), &env, &unset);
        assert_eq!(bench.settings().language, Some(Language::En), "{env:?} without {unset:?}");
    }
}

#[test]
fn setup_says_in_the_report_where_a_language_taken_from_the_locale_came_from_in_both_languages() {
    let line = |locale: &str| {
        let bench = SetupBench::new();
        let (out, _) = bench.run(&setup_options(&[]), &[("LANG", locale)], &[]);
        let line =
            out.lines().find(|line| line.starts_with("- Language") || line.starts_with("- 언어")).unwrap();
        line.to_string()
    };
    let (english, korean) = (line("en_US.UTF-8"), line("ko"));
    // (Printed here so that a run shows the sentences.)
    eprintln!("{english}\n{korean}");
    assert_eq!(
        english,
        "- Language: en, taken from the locale this run was started in (`LC_ALL`, `LC_MESSAGES` or `LANG`) and written into the settings; the service, the pages and every later command read it from there. To change it: `tenawa setup --language en|ko`."
    );
    assert_eq!(
        korean,
        "- 언어: ko. 이 실행이 시작된 환경의 로케일(`LC_ALL`, `LC_MESSAGES`, `LANG`)에서 가져와 설정에 적었습니다. 서비스와 웹 페이지와 이후의 모든 명령이 설정에서 읽습니다. 바꾸려면: `tenawa setup --language en|ko`."
    );
}

#[test]
fn setup_capture_on_says_its_shell_refusal_in_the_language_of_the_settings_not_of_the_locale() {
    // `capture on` is no setup run: it reads the settings and never the environment's locale.
    let said = |settings: Option<&str>, locale: &str| {
        let bench = SetupBench::new();
        if let Some(settings) = settings {
            common::write_settings(&bench.space, settings);
        }
        let (out, err) = bench.run(&["capture", "on"], &[("LANG", locale), ("SHELL", "/bin/tcsh")], &[]);
        assert_eq!(out, "");
        err
    };
    let korean = said(Some("language = \"ko\"\n"), "en_US.UTF-8");
    let english = said(None, "ko");
    // (Printed here so that a run shows the sentences.)
    eprint!("{korean}{english}");
    assert!(korean.starts_with("tenawa: 어떤 셸을 쓰는지 알 수 없습니다"), "{korean}");
    assert!(english.starts_with("tenawa: cannot tell which shell you use"), "{english}");
    assert!(!english.chars().any(|c| ('\u{ac00}'..='\u{d7a3}').contains(&c)), "{english}");
}
