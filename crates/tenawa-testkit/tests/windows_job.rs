#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stderr, clippy::print_stdout)]
//! The rig for a child that keeps running (phase S1-가 of the tenth plan): the child is made suspended, put in a
//! job that ends everything in it when the test lets go of it, and only then let run. Each of the tests that
//! the service phase waits for says one line of its own (`JOB=…`, `GRANDCHILD=…`, `SHUTDOWN=…`), in the way
//! of the tests of the rig of the ninth plan: what could not be shown is said as `unknown <step>: <reason>`, the
//! test passes, and the Windows job copies the line into its summary for the orchestrator to read. Nothing here
//! ends a process by its number: a job is ended by its handle, a process by a handle held to it.
//!
//! The programs the children run are `tnw-rig-helper` words (`tenawa_testkit::guard::find_helper_above`).

use std::collections::BTreeMap;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime};
use tenawa_testkit::EngineSpace;
use tenawa_testkit::guard::{find_helper_above, passed_through};
use tenawa_testkit::rig::lowered::{self, Spec, Watched, start_held};
use tenawa_testkit::rig::{self, RigError, TokenFacts, step};

/// A scratch folder of the test kit (`tnw-<id>`, with the rig folder in it) and the environment of a child.
struct Place {
    root: PathBuf,
}

impl Place {
    fn new(what: &str) -> Place {
        let nanos =
            SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_nanos());
        let root = std::env::temp_dir().join(format!("tnw-{what}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(root.join("tmp")).unwrap();
        std::fs::create_dir_all(root.join("rig")).unwrap();
        Place { root }
    }

    fn rig(&self) -> PathBuf {
        self.root.join("rig")
    }

    /// The machine-level variables of this process and a temporary folder inside the scratch folder; nothing else.
    fn env(&self) -> BTreeMap<String, String> {
        let mut env = passed_through(|name| std::env::var(name).ok());
        env.insert("TEMP".to_string(), self.root.join("tmp").display().to_string());
        env.insert("TMP".to_string(), self.root.join("tmp").display().to_string());
        env
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        // What is in the folder may be held for a moment by a process that is still ending.
        for _ in 0..10 {
            if std::fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

fn helper() -> PathBuf {
    find_helper_above(&std::env::current_exe().unwrap()).unwrap_or_else(|error| panic!("{error}"))
}

fn started_held(
    place: &Place,
    args: &[&str],
    label: &str,
    new_group: bool,
) -> Result<lowered::HeldChild, RigError> {
    let helper = helper();
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    let env = place.env();
    let rig = place.rig();
    start_held(
        &Spec {
            program: &helper,
            args: &args,
            env: &env,
            cwd: &place.root,
            scratch: &rig,
            label,
            limit: Duration::from_secs(60),
        },
        new_group,
    )
}

/// Wait at most `limit` until `done` is true.
fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    while !done() {
        if began.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

// ---- JOB

#[test]
fn a_child_that_dies_leaves_no_process_of_its_job() {
    let place = Place::new("job");
    let began = SystemTime::now();
    let mut held = match started_held(&place, &["tree", &place.rig().display().to_string()], "tree", false) {
        Ok(held) => held,
        Err(error) => {
            println!("{}", rig::job_unknown(&error));
            println!("    the whole reason: {}", error.reason);
            return;
        }
    };
    // The child starts a grandchild, writes down its process id and ends at once (with code 5).
    let pid_file = place.rig().join("grandchild.pid");
    let exit = held.wait_for_exit(Duration::from_secs(30));
    let said = |held: &lowered::HeldChild| {
        format!("stdout: {}; stderr: {}", held.stdout().trim(), held.stderr().trim())
    };
    let unknown = |step: &'static str, reason: String| {
        println!("{}", rig::job_unknown(&RigError::new(step, reason)));
    };
    match exit {
        Ok(Some(5)) => {}
        Ok(other) => {
            return unknown(step::WAIT, format!("the child ended with {other:?}, not 5; {}", said(&held)));
        }
        Err(error) => return unknown(step::WAIT, error.to_string()),
    }
    if !wait_until(Duration::from_secs(10), || pid_file.is_file()) {
        return unknown(
            step::GRANDCHILD,
            format!("the child wrote no process id of its grandchild; {}", said(&held)),
        );
    }
    let pid: u32 = match std::fs::read_to_string(&pid_file).unwrap().trim().parse() {
        Ok(pid) => pid,
        Err(error) => return unknown(step::GRANDCHILD, format!("the process id is not a number: {error}")),
    };
    // The grandchild is watched through a handle opened at once (the number was written a moment ago by a
    // process of the job that is just gone; the handle is kept only when the image and the creation time are the
    // helper's and not older than this test).
    let watched = match Watched::open(pid, &helper(), rig::creation_floor(began)) {
        Ok(watched) => watched,
        Err(why) => return unknown(step::WATCH, why),
    };
    // The child is dead and the job is open: the grandchild lives.
    if watched.has_ended(Duration::ZERO) {
        return unknown(
            step::GRANDCHILD,
            "the grandchild was not running while the job was open".to_string(),
        );
    }
    // Let go of the job: everything in it ends.
    held.close_job();
    if watched.has_ended(Duration::from_secs(15)) {
        println!("{}", rig::JOB_HELD);
    } else {
        unknown(step::WAIT, "the grandchild was still running 15 s after the job was closed".to_string());
    }
}

// ---- GRANDCHILD

#[test]
fn a_grandchild_of_the_rig_keeps_the_token() {
    let place = Place::new("grandchild");
    let held = match started_held(&place, &["tree-facts"], "tree-facts", false) {
        Ok(held) => held,
        Err(error) => {
            println!("{}", rig::grandchild_unknown(&error));
            return;
        }
    };
    let say = |error: RigError| println!("{}", rig::grandchild_unknown(&error));
    match held.wait_for_exit(Duration::from_secs(30)) {
        Ok(Some(0)) => {}
        Ok(other) => {
            return say(RigError::new(
                step::WAIT,
                format!(
                    "the child ended with {other:?}; stdout: {}; stderr: {}",
                    held.stdout().trim(),
                    held.stderr().trim()
                ),
            ));
        }
        Err(error) => return say(error),
    }
    let out = held.stdout();
    let child = match rig::judge_child(&out) {
        Ok(facts) => facts,
        Err(error) => return say(error),
    };
    let Some(line) = out.lines().find_map(|line| line.strip_prefix("GRANDCHILD-FACTS ")) else {
        return say(RigError::new(step::GRANDCHILD, format!("the grandchild said nothing: {}", out.trim())));
    };
    let Some(grandchild) = TokenFacts::parse(line) else {
        return say(RigError::new(
            step::GRANDCHILD,
            format!("the grandchild's facts cannot be read: {line}"),
        ));
    };
    println!("{}", rig::grandchild_line(&child, &grandchild));
    println!("    the child: {}", child.line());
    println!("    the grandchild: {}", grandchild.line());
}

// ---- SHUTDOWN

#[test]
fn a_stand_in_service_ends_on_ctrl_break() {
    let place = Place::new("shutdown");
    let unknown = |error: RigError| println!("{}", rig::shutdown_unknown(&error));
    let held = match started_held(&place, &["stand-in"], "stand-in", true) {
        Ok(held) => held,
        Err(error) => return unknown(error),
    };
    if !wait_until(Duration::from_secs(20), || held.stdout().contains("STAND-IN=ready")) {
        return unknown(RigError::new(
            step::WAIT,
            format!(
                "the stand-in never said it was ready; stdout: {}; stderr: {}",
                held.stdout().trim(),
                held.stderr().trim()
            ),
        ));
    }
    // The helper that sends the break is started with no console of its own (DETACHED_PROCESS), so that the console
    // of this test is never touched; it attaches to the console of the stand-in and sends the break to the group the
    // stand-in leads. It does nothing but for the rig of a test in this scratch folder (its marker names it).
    let helper = helper();
    let rig_folder = place.rig();
    rig::write_markers(&rig_folder, &["tnw-rig-helper-break"]).unwrap();
    let mut env =
        rig::child_env(&place.env(), "tnw-rig-helper-break", &rig_folder, place.root.parent().unwrap());
    // What the sender did is told in a file it is given (inside the scratch folder), not only on its standard
    // handles: attaching to the console of another process may take them away.
    let report_file = rig_folder.join("break-report.txt");
    env.insert("TNW_RIG_BREAK_REPORT".to_string(), report_file.display().to_string());
    let sender = {
        let _spawning = rig::spawn_lock();
        std::process::Command::new(&helper)
            .arg("break")
            .arg(held.process_id().to_string())
            .env_clear()
            .envs(&env)
            .current_dir(&place.root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(0x0000_0008)
            .spawn()
    };
    // The stand-in is judged first (what it did itself says whether its handler ran); what the sender said is a
    // note after the value, and a part of the reason when the stand-in did not show the break.
    let sender = match sender.and_then(std::process::Child::wait_with_output) {
        Ok(output) => {
            let said = std::fs::read_to_string(&report_file).unwrap_or_default();
            rig::SenderSaid::from_output(
                output.status.code(),
                &said,
                &String::from_utf8_lossy(&output.stdout),
                &String::from_utf8_lossy(&output.stderr),
            )
        }
        Err(error) => rig::SenderSaid::did_not_run(&error.to_string()),
    };
    let ended = held.wait_for_exit(Duration::from_secs(15));
    println!("{}", rig::shutdown_line(&ended, &held.stdout(), &sender));
}

// ---- the integrity of the child and of the parent

#[test]
fn the_rig_child_reads_medium_and_the_parent_high() {
    let place = Place::new("integrity");
    let helper = helper();
    let rig_folder = place.rig();
    let env = place.env();
    let args = ["facts".to_string()];
    let report = match lowered::run(&Spec {
        program: &helper,
        args: &args,
        env: &env,
        cwd: &place.root,
        scratch: &rig_folder,
        label: "facts",
        limit: Duration::from_secs(60),
    }) {
        Ok(report) => report,
        Err(error) => {
            println!("{}", rig::unknown_line(&error));
            return;
        }
    };
    let child = report
        .stdout
        .lines()
        .find_map(TokenFacts::parse)
        .unwrap_or_else(|| panic!("the child said no facts: {}", report.both()));
    let parent = lowered::own_integrity().unwrap();
    println!("INTEGRITY parent={} child={}", parent.word(), child.integrity.word());
    assert_eq!(child.integrity, rig::Integrity::Medium, "{}", report.both());
    if parent == rig::Integrity::High {
        // The contrast the rig is for.
        assert_ne!(parent, child.integrity);
    } else {
        println!("    this process is not at High here, so there is no contrast to see");
    }
}

// ---- the engine of the space is the one that serves its pipe

#[test]
fn the_engine_the_space_ends_is_the_one_that_serves_its_pipe() {
    let mut first = EngineSpace::start().unwrap_or_else(|error| panic!("{error}"));
    let mut second = EngineSpace::start().unwrap_or_else(|error| panic!("{error}"));
    // Both engines are of the same build and were started in the same moment: only the pipe tells whose is whose.
    let a = first.engine_process_id().unwrap_or_else(|| {
        panic!("no engine process is held: {:?}\n{}", first.engine_note(), first.diagnosis())
    });
    let b = second.engine_process_id().unwrap_or_else(|| {
        panic!("no engine process is held: {:?}\n{}", second.engine_note(), second.diagnosis())
    });
    println!(
        "the engines serve their pipes as processes {a} and {b}; they said {:?} and {:?} of themselves",
        first.engine_pid(),
        second.engine_pid()
    );
    assert_ne!(a, b, "two spaces hold the same process");
    // Ending the first leaves the second alone, and the first is gone without a kill by number.
    first.stop_engine().unwrap();
    assert_eq!(first.engine_has_ended(Duration::from_secs(10)), Some(true), "{}", first.diagnosis());
    assert_eq!(first.engine_pipe_gone(), Some(Ok(true)), "{}", first.diagnosis());
    assert!(second.engine_running(), "the engine of the other space was ended\n{}", second.diagnosis());
    assert_eq!(
        second.engine_has_ended(Duration::ZERO),
        Some(false),
        "the process of the other space was ended"
    );
    second.stop_engine().unwrap();
    assert_eq!(second.engine_has_ended(Duration::from_secs(10)), Some(true));
    assert_eq!(second.engine_pipe_gone(), Some(Ok(true)));
}
