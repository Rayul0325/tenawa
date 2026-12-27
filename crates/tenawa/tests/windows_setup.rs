#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stderr, clippy::print_stdout)]
//! `tenawa setup` and `tenawa uninstall` through the built `tenawa.exe`, with stand-ins for `reg.exe` and for
//! the engine's program. **No registry is written or read**: the `PATH` of these tests holds one folder of the
//! test, with the two stand-ins (copies of the rig helper), and nothing else.
//!
//! The computer of the test is set apart by `LOCALAPPDATA` (and the profile folders) only: with a variable that
//! names tenawa's folders or the engine session, `setup` refuses. So the engine's pipe is the one of an ordinary
//! computer, and **the test fails before it starts anything when any engine pipe exists**.
//!
//! The service runs only at the ordinary (medium) integrity level, and an SSH session or a runner of an
//! administrator is high, so `tenawa.exe` is started by the rig of the test kit. A rig that cannot be built
//! (`RIG=unknown`) is a **failure** here. What may leave a service behind is started as a held child: the job
//! that holds it ends the service when the test ends, however it ends.
//!
//! **What is started is a copy** of `tenawa.exe` and of the rig helper, in a folder of the test that only this
//! account may write: `setup` refuses to set a program to start that another account can replace, and the
//! folder cargo builds into may be one (on a drive where ordinary users may add files).
//!
//! The helper of the rig must be built first: `cargo build -p tenawa-testkit --bins`.

use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use tenawa_testkit::guard::find_helper_above;
use tenawa_testkit::rig::lowered::{self, HeldChild, Spec};
use tenawa_testkit::rig::{self, Report};
use tenawa_testkit::scrub::hide_panics_from_the_public_log;

/// Where the built program is told the engine's releases are: a file that is not there.
const NO_RELEASES: &str = "file:///tnw-test-no-releases-here";
/// How long one run of the program (or of the helper) may take.
const LIMIT: Duration = Duration::from_secs(150);

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|word| (*word).to_string()).collect()
}

/// No engine pipe may exist: without it the product of this test would talk to an engine of this computer.
/// (Only how many there are is said.)
fn no_engine_pipe() {
    let found = std::fs::read_dir(r"\\.\pipe\")
        .expect("the pipes of this computer cannot be listed")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("herdr-core-"))
        .count();
    assert!(found == 0, "{found} engine pipes exist: this test does not run where an engine runs");
}

/// The folders of one test, and the processes it holds.
struct Computer {
    root: PathBuf,
    /// The copies of `tenawa.exe` and of the rig helper that this test starts.
    program: PathBuf,
    helper: PathBuf,
    env: BTreeMap<String, String>,
    held: Vec<HeldChild>,
}

impl Drop for Computer {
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

impl Computer {
    fn new(name: &str) -> Computer {
        hide_panics_from_the_public_log();
        no_engine_pipe();
        let root =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("tnw-setup-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // Made as tenawa makes its own folders: the account's (and the system's) alone, whatever the folder
        // above lets others do. What is made inside takes that over.
        tenawa_store::ensure_private_folder(&root).unwrap();
        for folder in ["home", "appdata", "localappdata", "tmp", "rig", "bin"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let own = root.join("program");
        tenawa_store::ensure_private_folder(&own).unwrap();
        let built = PathBuf::from(env!("CARGO_BIN_EXE_tenawa"));
        let built_helper = find_helper_above(&built).unwrap_or_else(|error| panic!("{error}"));
        let program = own.join(built.file_name().unwrap());
        let helper = own.join(built_helper.file_name().unwrap());
        std::fs::copy(&built, &program).unwrap();
        std::fs::copy(&built_helper, &helper).unwrap();
        for stand_in in ["reg.exe", "herdr-core.exe"] {
            std::fs::copy(&helper, root.join("bin").join(stand_in)).unwrap();
        }
        let text = |folder: &str| root.join(folder).display().to_string();
        // What Windows itself needs, as it is; everything that names a folder of a person is the test's.
        let mut env: BTreeMap<String, String> =
            ["SystemRoot", "SystemDrive", "windir", "ComSpec", "PATHEXT", "COMPUTERNAME", "USERNAME"]
                .into_iter()
                .filter_map(|name| Some((name.to_string(), std::env::var(name).ok()?)))
                .collect();
        env.extend(
            [
                // (As Windows spells it.)
                ("Path", text("bin")),
                ("USERPROFILE", text("home")),
                ("APPDATA", text("appdata")),
                ("LOCALAPPDATA", text("localappdata")),
                ("TEMP", text("tmp")),
                ("TMP", text("tmp")),
                ("TNW_SETUP_MARKER", "1".to_string()),
                // The built program has the computer's own way to fetch: the address it would fetch the
                // engine from is a file that is not there, so nothing can be downloaded here.
                ("HERDR_RELEASES_URL", NO_RELEASES.to_string()),
                (rig::ENV_NAMES_FILE, text("engine-environment.txt")),
            ]
            .map(|(name, value)| (name.to_string(), value)),
        );
        let computer = Computer { root, program, helper, env, held: Vec::new() };
        computer.its_programs_get_the_tests_environment();
        computer
    }

    /// Before the product is started once: a program started under the environment of this computer gets the
    /// `PATH` of the stand-ins only, no real release site and the scratch application data. (Only the names are
    /// said when not: the values hold folders of an account.)
    fn its_programs_get_the_tests_environment(&self) {
        let expected = [
            ("PATH", self.root.join("bin").display().to_string()),
            ("HERDR_RELEASES_URL", NO_RELEASES.to_string()),
            ("LOCALAPPDATA", self.root.join("localappdata").display().to_string()),
        ];
        let args: Vec<String> = words(&["vars"])
            .into_iter()
            .chain(expected.iter().map(|(name, _)| (*name).to_string()))
            .collect();
        let scratch = self.root.join("rig");
        let report = lowered::run(&self.spec(&self.helper, &args, &scratch))
            .unwrap_or_else(|error| panic!("{}", rig::unknown_line(&error)));
        for (name, value) in &expected {
            let got = format!("VAR {name}={value}");
            assert!(
                report.stdout.lines().any(|line| line == got),
                "a program would not get the test's {name}"
            );
        }
    }

    fn spec<'a>(&'a self, program: &'a Path, args: &'a [String], scratch: &'a Path) -> Spec<'a> {
        Spec { program, args, env: &self.env, cwd: &self.root, scratch, label: "setup", limit: LIMIT }
    }

    /// The rig is built, or the test fails: the helper says what its token is like.
    fn rig_must_be_built(&self) {
        let args = words(&["facts"]);
        let scratch = self.root.join("rig");
        let report = lowered::run(&self.spec(&self.helper, &args, &scratch))
            .unwrap_or_else(|error| panic!("{}", rig::unknown_line(&error)));
        let facts =
            rig::judge_child(&report.stdout).unwrap_or_else(|error| panic!("{}", rig::unknown_line(&error)));
        println!("{}", rig::built_line(&facts, report.token));
    }

    /// `tenawa <args>` at the ordinary level, to its end. It must leave nothing running.
    fn cli(&self, args: &[&str]) -> Report {
        let args = words(args);
        let scratch = self.root.join("rig");
        lowered::run(&self.spec(&self.program, &args, &scratch))
            .unwrap_or_else(|error| panic!("a command could not be run at the ordinary level: {error}"))
    }

    /// `tenawa <args>` held in a job, waited for to its end: what it leaves running stays in the job until
    /// the test ends. The exit code, the standard output and the error output.
    fn run_held(&mut self, args: &[&str]) -> (u32, String, String) {
        let args = words(args);
        let scratch = self.root.join("rig");
        let held = lowered::start_held(&self.spec(&self.program, &args, &scratch), false)
            .unwrap_or_else(|error| panic!("a program could not be started at the ordinary level: {error}"));
        let code = held.wait_for_exit(LIMIT).unwrap().expect("the program did not end in time");
        let said = (code, held.stdout(), held.stderr());
        self.held.push(held);
        said
    }

    fn service_runs(&self) -> bool {
        let report = self.cli(&["status", "--json"]);
        let status: Value = serde_json::from_str(report.stdout.trim()).unwrap();
        status["service"]["running"] == true
    }

    /// What the stand-in registry holds under `tenawa`.
    fn value(&self) -> Option<String> {
        std::fs::read_to_string(self.root.join("bin").join("value.txt")).ok()
    }

    fn reg_calls(&self) -> Vec<String> {
        let calls = std::fs::read_to_string(self.root.join("bin").join("calls.txt")).unwrap_or_default();
        calls.lines().map(str::to_string).collect()
    }

    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.root.join(name)).unwrap_or_default()
    }
}

#[test]
fn setup_leaves_a_service_without_a_window_and_uninstall_takes_it_and_the_value_away() {
    let mut computer = Computer::new("goal");
    computer.rig_must_be_built();

    let (code, out, err) = computer.run_held(&[
        "setup",
        "--start-mode",
        "ask",
        "--capture",
        "off",
        "--address",
        "none",
        "--language",
        "en",
    ]);
    assert!(code == 0, "setup ended with {code}: {out}\n{err}");
    let command = format!("\"{}\" serve --detach", computer.program.display());
    assert!(computer.value().as_deref() == Some(command.as_str()), "the value is not the command");
    assert!(out.contains("runs without a window"), "{out}");
    // Every sentence is in the language that was asked for, whatever the account's display language is.
    assert!(!out.chars().any(|letter| ('가'..='힣').contains(&letter)), "{out}");
    assert!(out.contains("the Herdr app is not looked for on Windows"), "{out}");
    assert!(computer.service_runs(), "no service answers after setup");
    println!("SETUP=value-written service=running");

    // The service, not this window, gave the engine its environment: the whole of it, without tenawa's own.
    let began = Instant::now();
    while computer.file("engine-environment.txt").is_empty() {
        assert!(began.elapsed() < Duration::from_secs(60), "the service did not start the engine's program");
        std::thread::sleep(Duration::from_millis(100));
    }
    let names = computer.file("engine-environment.txt");
    for name in ["TNW_SETUP_MARKER", "LOCALAPPDATA", "USERPROFILE"] {
        assert!(names.lines().any(|line| line == name), "{name} did not reach the engine");
    }
    println!("SETUP-ENGINE-ENVIRONMENT=handed-on");

    // A second run changes nothing, and says the running service in the language it was asked for, not the
    // one the settings held when it began (so this holds whatever the account's display language is).
    // The running service is asked its version, which is this program's.
    assert!(!out.contains("takes no stop request"), "{out}");
    for (language, said, version) in
        [("ko", "이미 돌고 있습니다", "같은 버전입니다"), ("en", "already runs", "this program's version")]
    {
        let (code, out, err) = computer.run_held(&["setup", "--language", language]);
        assert!(code == 0, "the second setup ({language}) ended with {code}: {out}\n{err}");
        assert!(out.contains(said) && out.contains(version), "{out}");
        assert!(computer.value().as_deref() == Some(command.as_str()), "the value is not the command");
    }
    println!("SETUP-AGAIN=same-value service=left");

    let removed = computer.cli(&["uninstall"]);
    assert!(removed.exit_code == 0, "uninstall: {}\n{}", removed.stdout, removed.stderr);
    assert!(removed.stdout.contains("has let go of its data folder"), "{}", removed.stdout);
    assert!(removed.stdout.contains("deleted the value `tenawa`"), "{}", removed.stdout);
    assert!(removed.stdout.contains("`tenawa uninstall --purge` deletes them"), "{}", removed.stdout);
    assert!(computer.value().is_none(), "the value is still there");
    assert!(!computer.service_runs(), "a service still answers after uninstall");
    println!("UNINSTALL=service-stopped value-deleted");

    // Only the value `tenawa` was ever written or deleted, and nothing of another program's was said or kept.
    for call in computer.reg_calls() {
        assert!(
            !call.starts_with("add ") && !call.starts_with("delete ") || call.contains("/v tenawa"),
            "{call}"
        );
    }
    let log = computer.file(r"localappdata\tenawa\data\service.log");
    for said in [&out, &err, &removed.stdout, &removed.stderr, &log] {
        assert!(!said.contains("tnw-not-ours"), "another program's value was said or logged");
    }
}

/// `uninstall --purge` from a running service: the service is stopped, the value deleted, and both folders go,
/// the lock file that `uninstall` itself holds meanwhile included. The engine's folder and a file of it stay.
#[test]
fn uninstall_purge_leaves_no_folder_of_tenawa_and_does_not_touch_the_engines() {
    let mut computer = Computer::new("purge");
    computer.rig_must_be_built();
    let engine = computer.root.join(r"localappdata\Programs\herdr-core");
    std::fs::create_dir_all(&engine).unwrap();
    std::fs::rename(computer.root.join(r"bin\herdr-core.exe"), engine.join("herdr-core.exe")).unwrap();

    let words = ["setup", "--start-mode", "ask", "--address", "none", "--language", "en"];
    let (code, out, err) = computer.run_held(&words);
    assert!(code == 0, "setup ended with {code}: {out}\n{err}");
    assert!(computer.service_runs(), "no service answers after setup");
    let folders = computer.root.join(r"localappdata\tenawa");
    assert!(folders.join(r"data\service.log").is_file() && folders.join("config").is_dir());

    let purged = computer.cli(&["uninstall", "--purge"]);
    assert!(purged.exit_code == 0, "uninstall --purge: {}\n{}", purged.stdout, purged.stderr);
    assert!(computer.value().is_none(), "the value is still there");
    assert!(!folders.join("data").exists(), "the data folder is still there: {}", purged.stderr);
    assert!(!folders.join("config").exists(), "the config folder is still there: {}", purged.stderr);
    assert!(engine.join("herdr-core.exe").is_file(), "the engine's program went");
    println!("UNINSTALL-PURGE=folders-gone engine-left");
}

#[test]
fn an_engine_in_the_installers_folder_is_used_and_said_without_the_unix_way() {
    let mut computer = Computer::new("folder");
    computer.rig_must_be_built();
    // The stand-in engine is in the folder of the engine's installer only.
    let folder = computer.root.join(r"localappdata\Programs\herdr-core");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::rename(computer.root.join(r"bin\herdr-core.exe"), folder.join("herdr-core.exe")).unwrap();

    let (code, out, err) =
        computer.run_held(&["setup", "--start-mode", "ask", "--address", "none", "--language", "en"]);
    assert!(code == 0, "setup ended with {code}: {out}\n{err}");
    assert!(out.contains("is not on PATH. tenawa looks in that folder itself"), "{out}");
    assert!(!out.contains("`hc`") && !out.contains("login shell"), "{out}");
    let removed = computer.cli(&["uninstall"]);
    assert!(removed.exit_code == 0, "uninstall: {}\n{}", removed.stdout, removed.stderr);
    println!("SETUP-FOLDER=used said");
}

/// Nobody at the terminal and no engine: the built program runs `setup`, which would download. It is stopped
/// here before that (the `PATH` of the test holds no `tar.exe` of Windows), and nothing is changed. (The release
/// list it would ask is a file that is not there.)
#[test]
fn setup_without_an_engine_and_without_the_tar_of_windows_changes_nothing() {
    let mut computer = Computer::new("no-engine");
    computer.rig_must_be_built();
    std::fs::remove_file(computer.root.join(r"bin\herdr-core.exe")).unwrap();

    let (code, out, err) =
        computer.run_held(&["setup", "--start-mode", "ask", "--address", "none", "--language", "en"]);
    assert!(code == 1, "setup ended with {code}: {out}\n{err}");
    assert!(err.contains("Windows' own `tar.exe`") && err.contains("Nothing was changed."), "{err}");
    assert!(computer.value().is_none() && computer.reg_calls().is_empty(), "something was run or written");
    println!("SETUP-NO-ENGINE=refused nothing-downloaded");
}

#[test]
fn setup_at_a_high_integrity_level_is_refused_and_runs_nothing() {
    let computer = Computer::new("high");
    // This test process is the elevated one; without that there is nothing to see.
    assert!(
        matches!(lowered::own_integrity(), Ok(rig::Integrity::High)),
        "this test process does not run at the high integrity level"
    );
    let output = Command::new(&computer.program)
        .args(["setup", "--start-mode", "ask", "--address", "none"])
        .env_clear()
        .envs(&computer.env)
        .current_dir(&computer.root)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.code() == Some(1), "{said}");
    // (The language is that of the display of the account, so only what both languages share.)
    assert!(said.contains("tenawa setup"), "{said}");
    assert!(computer.reg_calls().is_empty(), "the refused setup ran a program");
    assert!(!computer.root.join(r"localappdata\tenawa").exists(), "the refused setup made a folder");
    println!("SETUP-HIGH=refused nothing-made");
}
