#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stderr, clippy::print_stdout)]
//! Starting the engine on Windows (`tenawa_engine::ensure_running`): the
//! product finds `herdr-core.exe` on `PATH`, runs `server start` without a window, and waits for a pipe
//! that passes the rule that says it is the engine of this account. Only a runner of the Windows job runs
//! these tests: all eight ran there and printed `ok` in run 50223389444 (the first seven had already run in run
//! 50213799200; the eighth ran first in run 50223389444). Both were throwaway Windows computers of GitHub, never
//! a person's computer; nothing of this was ever run anywhere else.
//!
//! What starts the engine is ALWAYS a child at the ordinary integrity level of the rig
//! (`tenawa_testkit::rig`), the way the service runs for a person, and what it starts is ALWAYS the guard
//! of the test space under the name `herdr-core.exe` (`EngineSpace::engine_program_folder`, first on the
//! `PATH` that `EngineSpace::product_env` gives): the guard refuses any session but the space's and runs the
//! real engine only inside the space. The space finds the engine that the product started by the pipe's
//! server process (`take_over_started_engine`) and stops it (`server stop` through the guard); the job of a
//! child that keeps running is the last safety net.
//!
//! The children are THIS test program again (`rig_child_…`, ignored, and doing nothing unless the rig of a
//! test in this scratch folder started them), as in `windows_medium.rs`. Every test here asserts the value
//! it says, so that a wrong value fails the job, and says its one line only after the assertions held. The
//! one exception is marked: `SECOND-SERVER-START=` says what was seen and fails only when nothing could be
//! seen.
//!
//! | test | line |
//! |---|---|
//! | `ensure_running_starts_an_engine_and_its_pipe_is_the_accounts` | `ENGINE-STARTED=by-tenawa pipe=owner-me` |
//! | `the_engine_outlives_the_process_that_started_it` | `ENGINE-OUTLIVES-STARTER=yes` |
//! | `a_ctrl_break_to_the_starter_does_not_reach_the_engine` | `ENGINE-SURVIVES-CTRL-BREAK=yes` |
//! | `ensure_running_on_a_running_engine_is_already_running_and_starts_nothing` | `ALREADY-RUNNING=started-nothing` |
//! | `what_a_second_server_start_of_a_running_session_does` | `SECOND-SERVER-START=exit=<seen> engines=<seen> answers=<yes\|no>` (report only) |
//! | `no_program_on_the_path_is_said_and_nothing_is_started` | `NO-PROGRAM=said started-nothing` |
//! | `a_name_taken_by_another_pipe_is_a_failed_start_and_gets_no_byte` | `START-NAME-TAKEN=failed planted=0-bytes` |
//! | `what_tenawa_keeps_for_itself_does_not_reach_the_engine` | `ENGINE-ENVIRONMENT=tenawa-names-withheld` |
//!
//! The last one is the one test of this file that starts no engine at all: the program that it puts first on
//! `PATH` under the name `herdr-core.exe` is the stand-in of the rig helper (`tnw-rig-helper server start`), which
//! writes the NAMES of its environment variables into a file of the space and ends.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime};
use tenawa_engine::pipe::{caller, facts_of_handle};
use tenawa_engine::pipe_trust::{judge, sid_to_string};
use tenawa_engine::{EngineConfig, EngineExt, EngineStart, SocketEngine, ensure_running};
use tenawa_testkit::guard::{find_helper_above, is_engine_pipe_of};
use tenawa_testkit::rig::lowered::{self, HeldChild};
use tenawa_testkit::rig::{self, ChildScope, ChildTest};
use tenawa_testkit::scrub::{Hide, one_line, tail};
use tenawa_testkit::{EngineSpace, pipe_names};
use tokio::io::AsyncReadExt;
use tokio::net::windows::named_pipe::{NamedPipeServer, PipeMode, ServerOptions};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::READ_CONTROL;

/// The names of the two children (tests of this file that the rig starts).
const ENSURES: &str = "rig_child_ensures_the_engine";
const ENSURES_AND_WAITS: &str = "rig_child_ensures_the_engine_and_waits";
const ENSURES_FOR_A_MOMENT: &str = "rig_child_ensures_the_engine_for_a_moment";

/// How long `ensure_running` may take (the service gives it twenty seconds).
const START_LIMIT: Duration = Duration::from_secs(25);
/// How long the start may take in the child that only has to show what the program it runs was given: a freshly
/// copied program may take long to run for the first time (a scanner looks at it), so the limit is one that a slow
/// first launch cannot reach. The child does not use it up: it stops waiting when the program has written its file.
const STAND_IN_LIMIT: Duration = Duration::from_secs(20);
/// How long a child that keeps running waits to be ended by the break (it is ended far sooner).
const WAITS_FOR: Duration = Duration::from_secs(100);
/// `DETACHED_PROCESS`: the sender of the break has no console of its own, so it can attach to the starter's.
const DETACHED_PROCESS: u32 = 0x0000_0008;

// ---- what a failure may say: no path, no account, no pipe value

fn hiding(space: &EngineSpace) -> Hide {
    let mut hide = Hide::new()
        .from_environment(&["COMPUTERNAME", "USERNAME"], "<name>")
        .from_environment(&["TEMP", "TMP"], "<temp>")
        .from_environment(&["USERPROFILE"], "<profile>")
        .path(space.root(), "<space>");
    if let Some(base) = space.root().parent() {
        hide = hide.path(base, "<temp>");
    }
    hide
}

/// One test: a space whose engine is NOT started, the test program (the children are this program) and the
/// folder of the rig.
struct Scene {
    word: &'static str,
    space: EngineSpace,
    program: PathBuf,
    rig: PathBuf,
}

impl Scene {
    fn new(word: &'static str) -> Scene {
        let space =
            EngineSpace::new().unwrap_or_else(|error| panic!("{word}=the space could not be made: {error}"));
        let rig = space.root().join("rig");
        let program = std::env::current_exe().unwrap();
        Scene { word, space, program, rig }
    }

    /// `text` without a path, a computer, an account or a pipe value.
    fn scrub(&self, text: &str) -> String {
        hiding(&self.space).text(text)
    }

    /// Fail with `what`, scrubbed and cut, in front of the line of the test.
    fn fail(&self, what: &str) -> ! {
        panic!("{}={}", self.word, one_line(&self.scrub(what), 1800))
    }

    fn diagnosis(&self) -> String {
        tail(&self.scrub(&self.space.diagnosis()), 1200)
    }

    /// The environment that starts the product: the space's, and the guard as `herdr-core.exe` first on `PATH`.
    fn product_env(&self) -> BTreeMap<String, String> {
        self.space.product_env().unwrap_or_else(|error| {
            self.fail(&format!("the environment of the product could not be made: {error}"))
        })
    }

    /// Run the child test `test` at the ordinary level, to its end, with `env`.
    fn child(&self, test: &str, env: &BTreeMap<String, String>) -> ChildTest {
        lowered::run_child_test(&self.program, test, env, &self.rig).unwrap_or_else(|error| {
            self.fail(&format!(
                "the child could not be run at the ordinary level (a finding: the rig is built on the runner): {error}; {}",
                self.diagnosis()
            ))
        })
    }

    /// The names in the pipe folder that are engine pipes of this space's session.
    fn engine_pipes(&self) -> Vec<String> {
        let session = self.space.session().to_string();
        pipe_names().into_iter().filter(|name| is_engine_pipe_of(name, &session)).collect()
    }

    /// `hello` to the engine of the space from this (elevated) process: the version, or why not.
    fn hello(&self) -> Result<String, String> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let engine = SocketEngine::new(self.space.socket_path())
            .with_connect_timeout(Duration::from_secs(10))
            .with_call_timeout(Duration::from_secs(10));
        runtime.block_on(engine.hello()).map(|hello| hello.version.clone()).map_err(|error| error.to_string())
    }

    /// The engine answers `hello` within `limit` (it may take a moment to be served).
    fn answers_within(&self, limit: Duration) -> Result<String, String> {
        let began = Instant::now();
        loop {
            match self.hello() {
                Ok(version) => return Ok(version),
                Err(why) if began.elapsed() >= limit => return Err(why),
                Err(_) => std::thread::sleep(Duration::from_millis(250)),
            }
        }
    }

    /// Stop the engine of the space (`server stop` through the guard, the held handle as the last resort) and
    /// say so when it is still there.
    fn stop_engine(&mut self) {
        if let Err(error) = self.space.stop_engine() {
            self.fail(&format!(
                "the engine of the space could not be stopped: {error}; {}",
                self.diagnosis()
            ));
        }
        assert!(
            !self.space.engine_running(),
            "{}=the engine of the space is still there after it was stopped",
            self.word
        );
    }

    /// What a child that ended said of its own run, for the text of a failure.
    fn said(&self, child: &ChildTest) -> String {
        format!("exit {}; {}", child.report.exit_text(), one_line(&child.report.both(), 1200))
    }
}

// ---- the children: what a lowered program of the product does

/// The whole environment of this process, as the entry point of the product hands it down (the library
/// never reads it).
fn whole_environment() -> BTreeMap<String, String> {
    std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect()
}

fn path_of(name: &str) -> String {
    format!(r"\\.\pipe\{name}")
}

/// What a child test does first: nothing at all unless the rig of a test in this scratch folder started it;
/// then it says what its token is like (the rig reads that).
fn start_as_a_child(test: &str) -> ChildScope {
    let scope = rig::require_parent(test, &[]).unwrap_or_else(|why| {
        panic!("refusing to run `{test}`: it is a child that the rig of a test starts, and {why}")
    });
    lowered::print_own_facts();
    scope
}

/// What the product does: `ensure_running` with the configuration of Windows for the environment this
/// process has (the session of the space, `self`), and what it came to. The configuration is for the
/// session of THIS scratch folder only: a child that was handed another one refuses.
async fn ensure_and_say(scope: &ChildScope) {
    ensure_and_say_within(scope, START_LIMIT).await;
}

/// [`ensure_and_say`] with `limit` for the start.
async fn ensure_and_say_within(scope: &ChildScope, limit: Duration) {
    let session = scope.session().expect("the scratch folder of the rig names a session");
    let config = EngineConfig::for_windows(&whole_environment(), EngineStart::Own);
    assert_eq!(
        config.socket,
        PathBuf::from(rig::engine_socket_pattern(&session)),
        "the environment of the child names another session than the one of its scratch folder"
    );
    match ensure_running(&config, limit).await {
        Ok(outcome) => {
            println!("START=ok {outcome:?}");
            say_the_pipe(&session);
        }
        Err(error) => println!("START=failed {error} | down={}", error.is_down()),
    }
}

/// The owner and the list of the engine's pipe as the child sees them, and the verdict of the rule, read from
/// the open pipe (only the right to read its security).
fn say_the_pipe(session: &str) {
    let Some(name) = pipe_names().into_iter().find(|name| is_engine_pipe_of(name, session)) else {
        println!("PIPE=none");
        return;
    };
    match OpenOptions::new().access_mode(READ_CONTROL).open(path_of(&name)) {
        Ok(pipe) => match facts_of_handle(pipe.as_raw_handle()) {
            Ok(facts) => println!(
                "PIPE=owner={:?} entries={} protected={} verdict={:?}",
                facts.owner,
                facts.entries.len(),
                facts.protected,
                judge(&facts, caller().unwrap().elevated)
            ),
            Err(why) => println!("PIPE=unreadable {why}"),
        },
        Err(error) => println!("PIPE=unopened {error}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by the test that starts it, as a child at the medium integrity level"]
async fn rig_child_ensures_the_engine() {
    let scope = start_as_a_child(ENSURES);
    ensure_and_say(&scope).await;
}

/// The same for a test whose program is a stand-in that starts no engine: its pipe never appears, so the start
/// would wait for the whole limit. The child stops waiting as soon as the stand-in has written the file that the
/// test named (`TNW_RIG_ENV_NAMES_FILE`) and says so; a start that ends first says what it came to.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by the test that starts it, as a child at the medium integrity level"]
async fn rig_child_ensures_the_engine_for_a_moment() {
    let scope = start_as_a_child(ENSURES_FOR_A_MOMENT);
    let Some(file) = std::env::var_os(rig::ENV_NAMES_FILE).map(PathBuf::from) else {
        println!("START=failed the file of the stand-in is not named | down=false");
        return;
    };
    let session = scope.session().expect("the scratch folder of the rig names a session");
    let config = EngineConfig::for_windows(&whole_environment(), EngineStart::Own);
    assert_eq!(
        config.socket,
        PathBuf::from(rig::engine_socket_pattern(&session)),
        "the environment of the child names another session than the one of its scratch folder"
    );
    let written = async {
        loop {
            if std::fs::metadata(&file).is_ok_and(|meta| meta.len() > 0) {
                // (Let the stand-in end: it has nothing more to do after its one write.)
                tokio::time::sleep(Duration::from_millis(300)).await;
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::select! {
        started = ensure_running(&config, STAND_IN_LIMIT) => match started {
            Ok(outcome) => println!("START=ok {outcome:?}"),
            Err(error) => println!("START=failed {error} | down={}", error.is_down()),
        },
        () = written => println!("START=stopped-waiting the-program-wrote-its-names"),
    }
}

/// The same, and then it stays (a service stays): the test that started it ends it with a break.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by the test that starts it, as a child at the medium integrity level"]
async fn rig_child_ensures_the_engine_and_waits() {
    let scope = start_as_a_child(ENSURES_AND_WAITS);
    ensure_and_say(&scope).await;
    tokio::time::sleep(WAITS_FOR).await;
}

// ---- the parents

#[test]
fn ensure_running_starts_an_engine_and_its_pipe_is_the_accounts() {
    let mut scene = Scene::new("ENGINE-STARTED");
    assert!(
        !scene.space.engine_running(),
        "ENGINE-STARTED=an engine of the space was there before the test began"
    );
    let begun = SystemTime::now();
    let child = scene.child(ENSURES, &scene.product_env());
    let said = &child.report.stdout;
    assert_eq!(child.report.exit_code, 0, "ENGINE-STARTED={}", scene.scrub(&scene.said(&child)));
    // Started by the product (the space never started it: it was not there), and by nothing else.
    assert_eq!(
        rig::word_of(said, "START"),
        Some("ok Started"),
        "ENGINE-STARTED={}; {}",
        scene.scrub(&scene.said(&child)),
        scene.diagnosis()
    );
    assert!(
        scene.space.engine_running(),
        "ENGINE-STARTED=the product said it started and no pipe of the engine is there"
    );
    // The engine is the space's now, and is stopped by it (through the process that serves the pipe).
    scene.space.take_over_started_engine(begun);
    assert_eq!(
        rig::word_of(said, "PIPE"),
        Some("owner=Me entries=2 protected=true verdict=Trust"),
        "ENGINE-STARTED={}",
        scene.scrub(&scene.said(&child))
    );
    scene.stop_engine();
    println!("ENGINE-STARTED=by-tenawa pipe=owner-me");
}

#[test]
fn the_engine_outlives_the_process_that_started_it() {
    let mut scene = Scene::new("ENGINE-OUTLIVES-STARTER");
    let begun = SystemTime::now();
    let child = scene.child(ENSURES, &scene.product_env());
    assert_eq!(child.report.exit_code, 0, "ENGINE-OUTLIVES-STARTER={}", scene.scrub(&scene.said(&child)));
    assert_eq!(
        rig::word_of(&child.report.stdout, "START"),
        Some("ok Started"),
        "ENGINE-OUTLIVES-STARTER={}; {}",
        scene.scrub(&scene.said(&child)),
        scene.diagnosis()
    );
    scene.space.take_over_started_engine(begun);
    // The starter has ended (the rig waited for it). The engine is still there a moment later, and answers.
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        scene.space.engine_running(),
        "ENGINE-OUTLIVES-STARTER=the pipe of the engine is gone after its starter ended; {}",
        scene.diagnosis()
    );
    // The process that serves the pipe is the one the space holds (the proof that it is the engine, found through
    // the pipe), and it has not ended.
    assert_eq!(
        scene.space.engine_has_ended(Duration::ZERO),
        Some(false),
        "ENGINE-OUTLIVES-STARTER=the process that serves the pipe is not held or has ended: {:?}",
        scene.scrub(&format!("{:?}", scene.space.engine_note()))
    );
    match scene.answers_within(Duration::from_secs(15)) {
        Ok(_) => {}
        Err(why) => scene.fail(&format!(
            "the engine does not answer after its starter ended: {why}; {}",
            scene.diagnosis()
        )),
    }
    scene.stop_engine();
    println!("ENGINE-OUTLIVES-STARTER=yes");
}

#[test]
fn a_ctrl_break_to_the_starter_does_not_reach_the_engine() {
    let mut scene = Scene::new("ENGINE-SURVIVES-CTRL-BREAK");
    let begun = SystemTime::now();
    let env = scene.product_env();
    // The starter keeps running, held in a job (the last safety net), and leads a process group of its own, so that
    // a break can be sent to it alone.
    let held: HeldChild = lowered::start_held_child_test_in(
        &scene.program,
        ENSURES_AND_WAITS,
        &[],
        &env,
        &scene.rig,
        Duration::from_secs(150),
        true,
    )
    .unwrap_or_else(|error| {
        scene.fail(&format!("the starter could not be started at the ordinary level: {error}"))
    });
    let said = wait_until(Duration::from_secs(75), || {
        let out = held.stdout();
        let ended = matches!(held.wait_for_exit(Duration::ZERO), Ok(Some(_)));
        (rig::word_of(&out, "START").is_some() || ended).then_some(out)
    });
    let Some(said) = said else {
        scene.fail(&format!("the starter said nothing in 75 s; {}", scene.diagnosis()));
    };
    assert_eq!(
        rig::word_of(&said, "START"),
        Some("ok Started"),
        "ENGINE-SURVIVES-CTRL-BREAK={}; stderr: {}; {}",
        scene.scrub(&one_line(&said, 900)),
        scene.scrub(&one_line(&held.stderr(), 600)),
        scene.diagnosis()
    );
    scene.space.take_over_started_engine(begun);
    assert!(
        matches!(held.wait_for_exit(Duration::ZERO), Ok(None)),
        "ENGINE-SURVIVES-CTRL-BREAK=the starter was not running when the break was to be sent"
    );
    // The break goes to the starter's console process group.
    let sender = send_break(&scene, held.process_id());
    assert!(
        sender.sent,
        "ENGINE-SURVIVES-CTRL-BREAK=the break could not be sent: {}",
        scene.scrub(&sender.note)
    );
    let ended = held.wait_for_exit(Duration::from_secs(30));
    match ended {
        Ok(Some(code)) => assert_ne!(
            code, 0,
            "ENGINE-SURVIVES-CTRL-BREAK=the starter ended with 0: it was not the break that ended it"
        ),
        other => scene.fail(&format!("the starter did not end on the break: {other:?}")),
    }
    // The engine is where it was, and answers.
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        scene.space.engine_running(),
        "ENGINE-SURVIVES-CTRL-BREAK=the pipe of the engine is gone after the break; {}",
        scene.diagnosis()
    );
    // The process that serves the pipe is the one the space holds (the proof that it is the engine, found through
    // the pipe), and it has not ended.
    assert_eq!(
        scene.space.engine_has_ended(Duration::ZERO),
        Some(false),
        "ENGINE-SURVIVES-CTRL-BREAK=the process that serves the pipe is not held or has ended: {:?}",
        scene.scrub(&format!("{:?}", scene.space.engine_note()))
    );
    match scene.answers_within(Duration::from_secs(15)) {
        Ok(_) => {}
        Err(why) => {
            scene.fail(&format!("the engine does not answer after the break: {why}; {}", scene.diagnosis()))
        }
    }
    scene.stop_engine();
    drop(held);
    println!("ENGINE-SURVIVES-CTRL-BREAK=yes");
}

#[test]
fn ensure_running_on_a_running_engine_is_already_running_and_starts_nothing() {
    let mut scene = Scene::new("ALREADY-RUNNING");
    // The engine is there before the product asks: started by the space, at the ordinary level.
    if let Err(error) = scene.space.start_engine_lowered() {
        scene.fail(&format!("the engine of the space could not be started: {error}"));
    }
    let pipes_before = scene.engine_pipes();
    let served_before = scene.space.engine_process_id();
    assert_eq!(
        pipes_before.len(),
        1,
        "ALREADY-RUNNING=the engine of the space has {} pipes",
        pipes_before.len()
    );
    // The guard is on the `PATH`: a start would find a program to run.
    let child = scene.child(ENSURES, &scene.product_env());
    assert_eq!(child.report.exit_code, 0, "ALREADY-RUNNING={}", scene.scrub(&scene.said(&child)));
    assert_eq!(
        rig::word_of(&child.report.stdout, "START"),
        Some("ok AlreadyRunning"),
        "ALREADY-RUNNING={}",
        scene.scrub(&scene.said(&child))
    );
    assert_eq!(scene.engine_pipes(), pipes_before, "ALREADY-RUNNING=the pipes of the session changed");
    assert_eq!(
        scene.space.engine_process_id(),
        served_before,
        "ALREADY-RUNNING=the process that serves the pipe changed"
    );
    assert_ne!(
        scene.space.engine_has_ended(Duration::ZERO),
        Some(true),
        "ALREADY-RUNNING=the engine has ended"
    );
    assert!(scene.hello().is_ok(), "ALREADY-RUNNING=the engine does not answer afterwards");
    scene.stop_engine();
    println!("ALREADY-RUNNING=started-nothing");
}

/// REPORT ONLY: what a second `server start` of a session that already runs does. The product never sends one (it
/// looks at the pipe first); the test kit sends it through the guard, as an ordinary process, and says what it saw.
/// It fails only when nothing could be seen (the engine could not be started or the command could not be run).
#[test]
fn what_a_second_server_start_of_a_running_session_does() {
    let mut scene = Scene::new("SECOND-SERVER-START");
    if let Err(error) = scene.space.start_engine_lowered() {
        scene.fail(&format!("the engine of the space could not be started: {error}"));
    }
    let report = scene
        .space
        .run_engine_command_lowered(&["server", "start", "--json"], "second-start")
        .unwrap_or_else(|error| scene.fail(&format!("the second start could not be run: {error}")));
    let engines = scene.engine_pipes().len();
    let answers = if scene.answers_within(Duration::from_secs(10)).is_ok() { "yes" } else { "no" };
    // What it said, scrubbed and short, before the line (information for the decision that reads it).
    println!("    second start said: {}", one_line(&scene.scrub(&report.both()), 400));
    scene.stop_engine();
    println!("SECOND-SERVER-START=exit={} engines={engines} answers={answers}", report.exit_code);
}

#[test]
fn no_program_on_the_path_is_said_and_nothing_is_started() {
    let mut scene = Scene::new("NO-PROGRAM");
    let env = scene
        .space
        .env_without_the_engine_program()
        .unwrap_or_else(|error| scene.fail(&format!("the environment could not be made: {error}")));
    let child = scene.child(ENSURES, &env);
    assert_eq!(child.report.exit_code, 0, "NO-PROGRAM={}", scene.scrub(&scene.said(&child)));
    let start = rig::word_of(&child.report.stdout, "START").unwrap_or("(nothing)");
    assert!(
        start.starts_with("failed ")
            && start.contains("`herdr-core.exe` was not found on PATH")
            && start.ends_with("down=true"),
        "NO-PROGRAM={}",
        scene.scrub(&scene.said(&child))
    );
    assert!(scene.engine_pipes().is_empty(), "NO-PROGRAM=a pipe of an engine of the space is there");
    assert!(!scene.space.engine_running(), "NO-PROGRAM=an engine of the space is running");
    scene.stop_engine();
    println!("NO-PROGRAM=said started-nothing");
}

#[test]
fn a_name_taken_by_another_pipe_is_a_failed_start_and_gets_no_byte() {
    let mut scene = Scene::new("START-NAME-TAKEN");
    // A pipe of the engine's name shape for the session of the space (the user part is a made-up one that holds
    // no hyphen), made by this elevated process with a list that names Everyone: it is not the engine of this
    // account. It counts the bytes that reach it.
    let name = format!("herdr-core-tnwplant-{}.sock", scene.space.session());
    let wide = format!("O:{me}D:P(A;;FA;;;SY)(A;;FA;;;{me})(A;;FA;;;WD)", me = me());
    let planted = Planted::make(&path_of(&name), &wide)
        .unwrap_or_else(|why| scene.fail(&format!("the pipe could not be planted: {why}")));
    let child = scene.child(ENSURES, &scene.product_env());
    // The pipes of the session are read while the planted pipe is still there: it is the one that must be the only one
    // (nothing was started), and it is gone once its server is closed.
    let pipes = scene.engine_pipes();
    let (connections, bytes) = planted.finish();
    assert_eq!(child.report.exit_code, 0, "START-NAME-TAKEN={}", scene.scrub(&scene.said(&child)));
    let start = rig::word_of(&child.report.stdout, "START").unwrap_or("(nothing)");
    // A refused start says so, says why (the planted pipe's list names somebody besides SYSTEM and this account, or
    // this account may not open it), and names no pipe.
    assert!(
        start.starts_with("failed ")
            && start.contains("no engine was started")
            && (start.contains("are not the engine of this account")
                || start.contains("may not be opened by this account"))
            && !start.contains("herdr-core-"),
        "START-NAME-TAKEN={}",
        scene.scrub(&scene.said(&child))
    );
    // Not a byte reached the planted pipe, whether the product could open it (and refused it after reading its
    // security) or could not.
    assert_eq!(bytes, 0, "START-NAME-TAKEN=the planted pipe received {bytes} bytes");
    // And nothing was started: the planted pipe is the only one of the session.
    assert_eq!(
        pipes,
        [name],
        "START-NAME-TAKEN=pipes of the session: {}",
        scene.scrub(&format!("{pipes:?}"))
    );
    scene.stop_engine();
    println!(
        "    the planted pipe was {}",
        if connections > 0 { "opened and refused after its security was read" } else { "not opened" }
    );
    println!("START-NAME-TAKEN=failed planted=0-bytes");
}

/// What the engine program is given of the environment of the program that starts it: the names that tenawa keeps for
/// itself (`TENAWA_…`, in any case) and those of a terminal of the engine (`HC_TERMINAL_…`) are not among them, and an
/// ordinary variable is. The program that is run is the stand-in of the rig helper under the name `herdr-core.exe`,
/// which writes the NAMES of its environment (never a value) into a file of the space and ends; it starts no engine.
#[test]
fn what_tenawa_keeps_for_itself_does_not_reach_the_engine() {
    let scene = Scene::new("ENGINE-ENVIRONMENT");
    let helper = find_helper_above(&scene.program)
        .unwrap_or_else(|error| scene.fail(&format!("the helper of the rig was not found: {error}")));
    let folder = scene.space.stand_in_program_folder(&helper).unwrap_or_else(|error| {
        scene.fail(&format!("the folder of the stand-in could not be made: {error}"))
    });
    let mut env = scene
        .space
        .env_with_only_this_folder_for_the_engine_program(&folder)
        .unwrap_or_else(|error| scene.fail(&format!("the environment could not be made: {error}")));
    let names_file = scene.rig.join("engine-environment-names.txt");
    // Names of tenawa's own (one in another case) and of a terminal, and one that is nobody's business but the
    // program's. The values are of no interest to the test: they say nothing.
    for (name, value) in [
        ("TENAWA_PROBE_OF_THE_TEST", "x"),
        ("Tenawa_Probe_In_Another_Case", "x"),
        ("HC_TERMINAL_PROBE_OF_THE_TEST", "x"),
        ("TNW_PROBE_ORDINARY_VARIABLE", "x"),
    ] {
        env.insert(name.to_string(), value.to_string());
    }
    env.insert(rig::ENV_NAMES_FILE.to_string(), names_file.display().to_string());
    let child = scene.child(ENSURES_FOR_A_MOMENT, &env);
    assert_eq!(child.report.exit_code, 0, "ENGINE-ENVIRONMENT={}", scene.scrub(&scene.said(&child)));
    // The product ran the program that it found first, which ended without an engine: the child stopped waiting
    // when the program had written its names, or its start says that no pipe came (and in neither case that the
    // program could not be found or run, or that the limit of 20 s was too short).
    let start = rig::word_of(&child.report.stdout, "START").unwrap_or("(nothing)");
    assert!(
        start == "stopped-waiting the-program-wrote-its-names"
            || (start.starts_with("failed ")
                && start.contains("never appeared")
                && start.ends_with("down=true")),
        "ENGINE-ENVIRONMENT={}",
        scene.scrub(&scene.said(&child))
    );
    let written = std::fs::read_to_string(&names_file).unwrap_or_else(|error| {
        scene.fail(&format!("the stand-in wrote no names (it did not run, or could not write): {error}"))
    });
    let names: Vec<&str> = written.lines().filter(|name| !name.is_empty()).collect();
    assert!(
        !names.is_empty() && names.contains(&"TNW_PROBE_ORDINARY_VARIABLE"),
        "ENGINE-ENVIRONMENT=an ordinary variable of the starter did not reach the program ({} names came)",
        names.len()
    );
    let kept_back: Vec<&&str> = names
        .iter()
        .filter(|name| {
            let upper = name.to_ascii_uppercase();
            upper.starts_with("TENAWA_") || upper.starts_with("HC_TERMINAL_")
        })
        .collect();
    assert!(
        kept_back.is_empty(),
        "ENGINE-ENVIRONMENT=names that tenawa keeps for itself reached the program: {kept_back:?}"
    );
    // Nothing was started by anybody, and the space has nothing to stop.
    assert!(!scene.space.engine_running(), "ENGINE-ENVIRONMENT=an engine of the space is running");
    println!("ENGINE-ENVIRONMENT=tenawa-names-withheld");
}

// ---- helpers of the parents

/// `done` until it says something or `limit` is over.
fn wait_until<T>(limit: Duration, mut done: impl FnMut() -> Option<T>) -> Option<T> {
    let began = Instant::now();
    loop {
        if let Some(found) = done() {
            return Some(found);
        }
        if began.elapsed() >= limit {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Send `CTRL_BREAK` to the starter by the helper of the rig (it attaches to the console of the starter from a
/// process with no console of its own, so the console of this test is never touched).
fn send_break(scene: &Scene, pid: u32) -> rig::SenderSaid {
    let helper = match find_helper_above(&scene.program) {
        Ok(helper) => helper,
        Err(error) => return rig::SenderSaid::did_not_run(&error.to_string()),
    };
    if let Err(error) = rig::write_markers(&scene.rig, &["tnw-rig-helper-break"]) {
        return rig::SenderSaid::did_not_run(&format!(
            "the markers of the helper cannot be written: {error}"
        ));
    }
    let Some(base) = scene.space.root().parent() else {
        return rig::SenderSaid::did_not_run("the scratch folder has no parent");
    };
    let mut env = rig::child_env(&scene.space.env(), "tnw-rig-helper-break", &scene.rig, base);
    let report_file = scene.rig.join("break-report.txt");
    env.insert("TNW_RIG_BREAK_REPORT".to_string(), report_file.display().to_string());
    let sender = {
        let _spawning = rig::spawn_lock();
        std::process::Command::new(&helper)
            .arg("break")
            .arg(pid.to_string())
            .env_clear()
            .envs(&env)
            .current_dir(scene.space.root())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(DETACHED_PROCESS)
            .spawn()
    };
    match sender.and_then(std::process::Child::wait_with_output) {
        Ok(output) => rig::SenderSaid::from_output(
            output.status.code(),
            &std::fs::read_to_string(&report_file).unwrap_or_default(),
            &String::from_utf8_lossy(&output.stdout),
            &String::from_utf8_lossy(&output.stderr),
        ),
        Err(error) => rig::SenderSaid::did_not_run(&error.to_string()),
    }
}

// ---- a pipe that is not the engine's, and a reader that counts what arrives

fn me() -> String {
    sid_to_string(&caller().unwrap().sid).unwrap()
}

/// A pipe server under `name` (the whole `\\.\pipe\...` path) with the descriptor `sddl`, in the runtime this is
/// called in.
fn make_pipe(name: &str, sddl: &str) -> std::io::Result<NamedPipeServer> {
    let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    let mut descriptor: *mut c_void = std::ptr::null_mut();
    // SAFETY: `wide` is a null-terminated UTF-16 string and `descriptor` is a place for the pointer that is made.
    #[allow(unsafe_code)]
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if converted == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap(),
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let mut options = ServerOptions::new();
    options.pipe_mode(PipeMode::Byte).max_instances(4).reject_remote_clients(true);
    // SAFETY: `attributes` is a valid SECURITY_ATTRIBUTES that points at a valid descriptor and outlives the call.
    #[allow(unsafe_code)]
    let created = unsafe {
        options.create_with_security_attributes_raw(name, std::ptr::addr_of_mut!(attributes).cast())
    };
    // SAFETY: `descriptor` was allocated by the conversion above and nothing uses it after the pipe is made.
    #[allow(unsafe_code)]
    let _ = unsafe { LocalFree(descriptor) };
    created
}

/// A pipe made in a thread of its own that stays there until it is told to stop: it takes every client that connects,
/// however many and however briefly, counts the connections and the bytes of all of them, lets each go and waits for the
/// next. The name is present from the moment the pipe is made until `finish`, whatever the clients do (a client that
/// opens it, reads its security and lets go does not take the name away).
struct Planted {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<(usize, usize)>>,
}

impl Planted {
    /// Make the pipe now (the answer says whether it could be made), then take clients in the thread.
    fn make(name: &str, sddl: &str) -> Result<Planted, String> {
        let (ready, ready_at) = std::sync::mpsc::channel();
        let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
        let (name, sddl) = (name.to_string(), sddl.to_string());
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            runtime.block_on(async move {
                let mut server = match make_pipe(&name, &sddl) {
                    Ok(server) => server,
                    Err(error) => {
                        let _ = ready.send(Err(error.to_string()));
                        return (0, 0);
                    }
                };
                let _ = ready.send(Ok(()));
                let (mut connections, mut bytes) = (0usize, 0usize);
                loop {
                    let connected = tokio::select! {
                        done = server.connect() => done.is_ok(),
                        _ = &mut stopped => false,
                    };
                    if !connected {
                        // Told to stop (or the pipe cannot take clients any more): the server is dropped only now.
                        return (connections, bytes);
                    }
                    connections += 1;
                    let mut buffer = [0u8; 512];
                    while let Ok(Ok(read)) =
                        tokio::time::timeout(Duration::from_secs(3), server.read(&mut buffer)).await
                    {
                        if read == 0 {
                            break;
                        }
                        bytes += read;
                    }
                    // Let this client go and take the next one on the same instance: the name stays.
                    if server.disconnect().is_err() {
                        return (connections, bytes);
                    }
                }
            })
        });
        match ready_at.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => Ok(Planted { stop: Some(stop), thread: Some(thread) }),
            Ok(Err(error)) => Err(error),
            Err(error) => Err(format!("the pipe was not made in time: {error}")),
        }
    }

    /// Stop, drop the pipe, and say how many clients connected and how many bytes all of them sent together.
    fn finish(mut self) -> (usize, usize) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        self.thread.take().map_or((0, 0), |thread| thread.join().unwrap_or((0, 0)))
    }
}
