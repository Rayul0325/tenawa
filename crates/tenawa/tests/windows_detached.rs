#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stderr, clippy::print_stdout)]
//! `tenawa serve --detach` and `tenawa serve --stop` (decision 0119), through the built `tenawa.exe`.
//!
//! No engine is needed, started or asked: nothing on the `PATH` of these tests is one, the settings choose no
//! start, and `HC_SOCKET` names a pipe that nobody serves. Every folder the program is told of (the home, the
//! application data, the temporary folder, the two folders of tenawa) is inside the build folder of the test.
//!
//! The service runs only at the ordinary (medium) integrity level, and an SSH session or a runner of an
//! administrator is high, so `tenawa.exe` is started by the rig of the test kit. A rig that cannot be built
//! (`RIG=unknown`) is a **failure** here. Every process that may leave a service behind is started as a held
//! child: the job that holds it ends the service when the test ends, however it ends.
//!
//! The helper of the rig must be built first: `cargo build -p tenawa-testkit --bins`.

use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use tenawa_core::descriptor::{Who, is_full_control, read_descriptor};
use tenawa_core::names::Dirs;
use tenawa_store::{Language, Store};
use tenawa_testkit::guard::find_helper_above;
use tenawa_testkit::rig::lowered::{self, HeldChild, Spec};
use tenawa_testkit::rig::{self, Report};
use tenawa_testkit::scrub::hide_panics_from_the_public_log;

/// The right to read the security of an object and no other (`READ_CONTROL`).
const READ_CONTROL: u32 = 0x0002_0000;
/// How long one run of the program (or of the helper) may take.
const LIMIT: Duration = Duration::from_secs(150);

fn exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_tenawa"))
}

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|word| (*word).to_string()).collect()
}

/// The folders of one test, and the processes it holds.
struct Place {
    root: PathBuf,
    env: BTreeMap<String, String>,
    held: Vec<HeldChild>,
}

impl Drop for Place {
    fn drop(&mut self) {
        // The jobs first: a service that runs holds files of the folder.
        self.held.clear();
        for _ in 0..50 {
            if std::fs::remove_dir_all(&self.root).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// What a held run came to.
struct Ran {
    code: u32,
    stdout: String,
    stderr: String,
}

impl Place {
    fn new(name: &str) -> Place {
        hide_panics_from_the_public_log();
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("tnw-detached-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for folder in ["home", "appdata", "localappdata", "tmp", "rig"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let text = |folder: &str| root.join(folder).display().to_string();
        // What Windows itself needs, as it is; everything that names a folder of a person is the test's.
        let mut env: BTreeMap<String, String> =
            ["SystemRoot", "SystemDrive", "windir", "ComSpec", "PATHEXT", "COMPUTERNAME", "USERNAME"]
                .into_iter()
                .filter_map(|name| Some((name.to_string(), std::env::var(name).ok()?)))
                .collect();
        let system = env.get("SystemRoot").cloned().unwrap_or_else(|| r"C:\Windows".to_string());
        env.extend(
            [
                ("PATH", format!(r"{system}\System32")),
                ("HOME", text("home")),
                ("USERPROFILE", text("home")),
                ("APPDATA", text("appdata")),
                ("LOCALAPPDATA", text("localappdata")),
                ("TEMP", text("tmp")),
                ("TMP", text("tmp")),
                ("TENAWA_CONFIG_DIR", text("config")),
                ("TENAWA_DATA_DIR", text("data")),
                ("HC_SOCKET", format!(r"\\.\pipe\tnw-test-no-engine-{}-{name}", std::process::id())),
            ]
            .map(|(name, value)| (name.to_string(), value)),
        );
        Place { root, env, held: Vec::new() }
    }

    fn dirs(&self) -> Dirs {
        Dirs { config: self.root.join("config"), data: self.root.join("data") }
    }

    /// The folders of tenawa made, with English chosen, so that the sentences are the ones asked for here.
    fn speak_english(&self) -> Store {
        let store = Store::open(&self.dirs()).unwrap();
        store.update_settings(|settings| settings.language = Some(Language::En)).unwrap();
        store
    }

    fn spec<'a>(
        &'a self,
        program: &'a Path,
        args: &'a [String],
        scratch: &'a Path,
        label: &'a str,
    ) -> Spec<'a> {
        Spec { program, args, env: &self.env, cwd: &self.root, scratch, label, limit: LIMIT }
    }

    /// The rig is built, or the test fails: the helper says what its token is like.
    fn rig_must_be_built(&self) -> PathBuf {
        let helper = find_helper_above(&exe()).unwrap_or_else(|error| panic!("{error}"));
        let args = words(&["facts"]);
        let scratch = self.root.join("rig");
        let report = lowered::run(&self.spec(&helper, &args, &scratch, "facts"))
            .unwrap_or_else(|error| panic!("{}", rig::unknown_line(&error)));
        let facts =
            rig::judge_child(&report.stdout).unwrap_or_else(|error| panic!("{}", rig::unknown_line(&error)));
        println!("{}", rig::built_line(&facts, report.token));
        helper
    }

    /// `tenawa <args>` at the ordinary level, to its end. It must leave nothing running.
    fn cli(&self, args: &[&str]) -> Report {
        let program = exe();
        let args = words(args);
        let scratch = self.root.join("rig");
        lowered::run(&self.spec(&program, &args, &scratch, "cli"))
            .unwrap_or_else(|error| panic!("a command could not be run at the ordinary level: {error}"))
    }

    /// Start `program` held in a job: what it leaves running stays in the job until the test ends.
    fn start(&mut self, program: &Path, args: &[&str]) -> usize {
        let args = words(args);
        let scratch = self.root.join("rig");
        let held = lowered::start_held(&self.spec(program, &args, &scratch, "held"), false)
            .unwrap_or_else(|error| panic!("a program could not be started at the ordinary level: {error}"));
        self.held.push(held);
        self.held.len() - 1
    }

    /// [`Place::start`], waited for to its end.
    fn run_held(&mut self, program: &Path, args: &[&str]) -> Ran {
        let at = self.start(program, args);
        let held = &self.held[at];
        let code = held.wait_for_exit(LIMIT).unwrap().expect("the program did not end in time");
        Ran { code, stdout: held.stdout(), stderr: held.stderr() }
    }

    /// `tenawa serve --detach`, which must end well and say the service runs: its process id.
    fn detach(&mut self) -> u64 {
        let program = exe();
        let ran = self.run_held(&program, &["serve", "--detach"]);
        assert!(ran.code == 0, "--detach ended with {}: {}", ran.code, ran.stderr);
        let pid = self.service_pid().expect("no service answers after --detach ended well");
        assert!(
            ran.stdout.contains(&format!("runs without a window (pid {pid})")),
            "--detach said: {}",
            ran.stdout
        );
        pid
    }

    /// The process id of the service that answers `tenawa status`, if one does.
    fn service_pid(&self) -> Option<u64> {
        let report = self.cli(&["status", "--json"]);
        let status: Value = serde_json::from_str(report.stdout.trim()).unwrap();
        (status["service"]["running"] == true).then(|| status["service"]["pid"].as_u64().unwrap())
    }

    /// `tenawa serve --detach` started by the helper, which pipes its output: what the helper said.
    fn start_piped(&mut self) -> String {
        let helper = self.rig_must_be_built();
        let program = exe().display().to_string();
        let ran = self.run_held(&helper, &["start", &program, "serve", "--detach"]);
        assert!(ran.code == 0, "the helper ended with {}: {}", ran.code, ran.stderr);
        assert!(rig::word_of(&ran.stdout, "START-EXIT") == Some("0"), "{}", ran.stdout);
        ran.stdout
    }
}

#[test]
fn the_pipes_of_the_caller_come_to_their_end_while_the_detached_service_lives() {
    let mut place = Place::new("pipes");
    place.speak_english();
    let said = place.start_piped();
    assert!(rig::word_of(&said, "START-OUT-END") == Some("seen"), "{said}");
    assert!(rig::word_of(&said, "START-ERR-END") == Some("seen"), "{said}");
    assert!(said.contains("START-OUT| The tenawa service runs without a window"), "{said}");
    assert!(place.service_pid().is_some(), "the service does not live");
    println!("DETACHED-PIPES=ended service=alive");
}

#[test]
fn the_detached_service_does_not_share_the_console_of_its_starter() {
    let mut place = Place::new("console");
    place.speak_english();
    let said = place.start_piped();
    let service = place.service_pid().expect("the service does not live");
    let console = rig::word_of(&said, "START-CONSOLE").expect("the helper said nothing of its console");
    let attached: Vec<u64> = console
        .split(',')
        .map(|number| number.parse().unwrap_or_else(|_| panic!("the console cannot be asked: {console}")))
        .collect();
    // The helper itself is one of them, so the list is one of a console that is there.
    assert!(!attached.is_empty(), "no process is attached to the console of the helper");
    assert!(!attached.contains(&service), "the service is attached to the console of its starter");
    println!("DETACHED-CONSOLE=own");
}

#[test]
fn the_log_of_a_detached_service_is_the_accounts_alone() {
    let mut place = Place::new("log");
    place.speak_english();
    place.rig_must_be_built();
    place.detach();
    let log = place.dirs().data.join("service.log");
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("service ready"), "the log does not hold the lines of the service");
    let file = OpenOptions::new().access_mode(READ_CONTROL).open(&log).unwrap();
    let wording = tenawa_win::Wording { what: "the security of the log", first_bytes: false };
    let (bytes, _) = tenawa_win::security_descriptor(file.as_raw_handle(), wording).unwrap();
    let read = read_descriptor(&bytes, tenawa_win::caller().unwrap()).unwrap();
    assert!(read.owner == Who::Me, "the log is owned by {:?}", read.owner);
    assert!(read.has_access_list && read.protected, "the list of the log inherits from the folder");
    let mut who: Vec<&str> = read
        .entries
        .iter()
        .map(|entry| {
            assert!(entry.allow && !entry.inherited && is_full_control(entry.mask), "{entry:?}");
            match entry.who {
                Who::Me => "me",
                Who::System => "system",
                Who::Administrators | Who::Other => "somebody-else",
            }
        })
        .collect();
    who.sort_unstable();
    assert!(who == ["me", "system"], "the list of the log holds {who:?}");
    println!("DETACHED-LOG=account-and-system protected");
}

#[test]
fn a_second_start_leaves_the_service_that_runs_and_stop_ends_it() {
    let mut place = Place::new("stop");
    place.speak_english();
    place.rig_must_be_built();
    let pid = place.detach();
    let second = place.cli(&["serve", "--detach"]);
    assert!(second.exit_code == 0, "{}", second.stderr);
    assert!(
        second.stdout.contains(&format!("already runs for this data folder (pid {pid})")),
        "{}",
        second.stdout
    );
    assert!(place.service_pid() == Some(pid), "another service answers after the second start");

    let stopped = place.cli(&["serve", "--stop"]);
    assert!(stopped.exit_code == 0, "{}", stopped.stderr);
    assert!(stopped.stdout.contains("has let go of its data folder"), "{}", stopped.stdout);
    assert!(place.service_pid().is_none(), "a service still answers");
    // The process itself ends too: it is no longer in the job that held it.
    let began = Instant::now();
    let number = u32::try_from(pid).unwrap();
    while place.held.iter().any(|held| held.processes_in_job().unwrap().contains(&number)) {
        assert!(began.elapsed() < Duration::from_secs(20), "the process of the service did not end");
        std::thread::sleep(Duration::from_millis(100));
    }
    let log = std::fs::read_to_string(place.dirs().data.join("service.log")).unwrap();
    assert!(log.contains("a stop request received, shutting down"), "the log does not say why it stopped");

    let again = place.cli(&["serve", "--stop"]);
    assert!(again.exit_code == 0, "{}", again.stderr);
    assert!(again.stdout.contains("There was nothing to stop."), "{}", again.stdout);
    println!("DETACHED-STOP=ended second-stop=nothing");
}

#[test]
fn stop_where_nothing_ever_ran_ends_well_and_makes_nothing() {
    let place = Place::new("nothing");
    place.rig_must_be_built();
    let report = place.cli(&["serve", "--stop"]);
    assert!(report.exit_code == 0, "{}", report.stderr);
    assert!(!place.dirs().data.exists(), "--stop made the data folder");
    assert!(!place.dirs().config.exists(), "--stop made the config folder");
    println!("STOP-NOTHING=ok nothing-made");
}

#[test]
fn a_service_that_runs_in_a_window_is_not_stopped_by_the_stop_request() {
    let mut place = Place::new("window");
    place.speak_english();
    place.rig_must_be_built();
    let program = exe();
    let at = place.start(&program, &["serve"]);
    let began = Instant::now();
    while !place.held[at].stderr().contains("service ready") {
        assert!(began.elapsed() < Duration::from_secs(60), "{}", place.held[at].stderr());
        std::thread::sleep(Duration::from_millis(100));
    }
    let report = place.cli(&["serve", "--stop"]);
    assert!(report.exit_code == 1, "--stop ended with {}: {}", report.exit_code, report.stdout);
    assert!(report.stderr.contains("takes no stop request"), "{}", report.stderr);
    assert!(place.service_pid().is_some(), "the service was stopped");
    println!("STOP-WINDOW=refused service=alive");
}

#[test]
fn a_service_that_does_not_start_is_said_with_what_it_said() {
    let mut place = Place::new("joined");
    let store = place.speak_english();
    store
        .update_settings(|settings| {
            settings.role = Some(tenawa_store::Role::Member);
            settings.main_address = Some("https://main.example".to_string());
        })
        .unwrap();
    place.rig_must_be_built();
    let program = exe();
    let ran = place.run_held(&program, &["serve", "--detach"]);
    assert!(ran.code == 1, "--detach ended with {}: {}", ran.code, ran.stdout);
    assert!(ran.stderr.contains("The service did not start"), "{}", ran.stderr);
    assert!(ran.stderr.contains("recorded as joined to a main computer"), "{}", ran.stderr);
    println!("DETACH-FAILED=said");
}

#[test]
fn detach_at_a_high_integrity_level_is_refused_and_makes_nothing() {
    let place = Place::new("high");
    // This test process is the elevated one; without that there is nothing to see.
    assert!(
        matches!(lowered::own_integrity(), Ok(rig::Integrity::High)),
        "this test process does not run at the high integrity level"
    );
    let output = Command::new(exe())
        .args(["serve", "--detach"])
        .env_clear()
        .envs(&place.env)
        .current_dir(&place.root)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.code() == Some(1), "{said}");
    // (The language is that of the display of the account, so only what both languages share.)
    assert!(said.contains("tenawa serve"), "{said}");
    assert!(!place.dirs().data.exists(), "the refused start made the data folder");
    assert!(!place.dirs().config.exists(), "the refused start made the config folder");
    println!("DETACH-HIGH=refused nothing-made");
}
