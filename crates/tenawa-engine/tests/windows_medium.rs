#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stderr, clippy::print_stdout)]
//! The engine's pipe seen by an ordinary process of the account, on a runner whose account is
//! always elevated (phase W1-다; decision 0101). The rig (`tenawa_testkit::rig`) runs a child with a
//! token whose Administrators group is deny-only, whose default owner is the account and whose
//! integrity level is Medium; one test starts the engine through it and greets it from such a
//! child (the branch of the rule that a person's own computer takes and that no real pipe has shown
//! yet), the other shows that such a child does not get into an engine started the elevated way.
//!
//! The child is **this test program again**, started with `--ignored --exact <one test>` (the
//! tests named `rig_child_…` below, which are ignored so that nothing but the parent test runs
//! them, and which do nothing at all unless the rig of a test in this very scratch folder started
//! them: see `tenawa_testkit::rig::check_child`). Why not a small helper program of the testkit:
//! the child has to use the engine client of this crate and the rule of its pipe, which the testkit
//! may not depend on; the test program is already built, already where the guard is looked for, and
//! already holds everything the child needs.
//!
//! Each parent test says one line about the rig: `RIG=built` (a lowered child ran and said that its
//! token is an ordinary process's) or `RIG=unknown <step>: <reason>` (the token or the first child
//! could not be made, or did not say what its token is like: the test passes and says nothing about
//! the pipe). **Once the rig is built nothing is unknown**: an engine that does not come up at the
//! medium integrity level, a guard that the lowered child cannot run, a greeting that fails are
//! findings, and the test fails with what there is to see. The Windows job copies the lines into its
//! summary.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::time::Duration;
use tenawa_engine::pipe::{caller, facts_of_handle};
use tenawa_engine::pipe_trust::judge;
use tenawa_engine::{EngineExt, SocketEngine};
use tenawa_testkit::guard::is_engine_pipe_of;
use tenawa_testkit::rig::{self, ChildScope, RigError, step};
use tenawa_testkit::{EngineSpace, pipe_names};
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, GENERIC_READ, GENERIC_WRITE};
use windows_sys::Win32::Storage::FileSystem::READ_CONTROL;

const SAYS: &str = "rig_child_says_its_token";
const GREETS: &str = "rig_child_greets_the_engine";
const TRIES: &str = "rig_child_tries_the_engine_started_elevated";

fn path_of(name: &str) -> String {
    format!(r"\\.\pipe\{name}")
}

/// What the rig is said to be when it could not be made: the one line, and then what there is to
/// know, each line marked so that none of them is taken for a `RIG=` line.
fn say_unknown(error: &RigError, space: Option<&EngineSpace>) {
    println!("{}", rig::unknown_line(error));
    println!("    the whole reason: {}", error.reason);
    if let Some(space) = space {
        println!("    the space: {}", space.diagnosis());
    }
    match rig::lowered::own_facts() {
        Ok(facts) => println!("    this process: {}", facts.line()),
        Err(why) => println!("    this process: its token could not be read: {why}"),
    }
}

/// The environment of a lowered child of a space: that of the space (the machine-level variables
/// and its own folders; nothing else of this process). The words that say whose child it is are
/// added by the rig.
fn child_env(space: &EngineSpace) -> BTreeMap<String, String> {
    space.env()
}

/// A client of the engine at `path`: the greeting must be answered within ten seconds.
fn client_of(path: String) -> SocketEngine {
    SocketEngine::new(path)
        .with_connect_timeout(Duration::from_secs(10))
        .with_call_timeout(Duration::from_secs(10))
}

/// The name in the pipe folder of the engine of `session`.
fn engine_pipe_of(session: &str) -> Option<String> {
    pipe_names().into_iter().find(|name| is_engine_pipe_of(name, session))
}

/// What a child test does first: it does nothing at all unless the rig of a test in this scratch
/// folder started it (and refuses, by failing, otherwise); and then says what its token is like.
fn start_as_a_child(test: &str) -> ChildScope {
    let scope = rig::require_parent(test, &[]).unwrap_or_else(|why| {
        panic!("refusing to run `{test}`: it is a child that the rig of a test starts, and {why}")
    });
    rig::lowered::print_own_facts();
    scope
}

// ---- the parents

#[test]
fn an_engine_started_at_medium_is_greeted_through_the_ordinary_branch() {
    let mut space = EngineSpace::new().unwrap_or_else(|error| panic!("{error}"));
    let program = std::env::current_exe().unwrap();
    let rig_folder = space.root().join("rig");
    // The rig: a first lowered child says what its token is like. Only here can it be unknown.
    let first = match rig::lowered::run_child_test(&program, SAYS, &child_env(&space), &rig_folder) {
        Ok(child) => child,
        Err(error) => {
            say_unknown(&error, Some(&space));
            return;
        }
    };
    println!("{}", first.built_line());
    if let Some(note) = first.token_note() {
        println!("    {note}");
    }
    println!("    the token of the first child: {}", first.facts.line());
    println!(
        "    this process: {}",
        rig::lowered::own_facts().map_or_else(|why| why.to_string(), |facts| facts.line())
    );

    // From here the rig is built, and what fails is a finding.
    if let Err(error) = space.start_engine_lowered() {
        panic!("the rig is built, and the engine did not come up at the medium integrity level: {error}");
    }
    let child = rig::lowered::run_child_test(&program, GREETS, &child_env(&space), &rig_folder).unwrap_or_else(
        |error| {
            panic!(
                "the rig is built (the first child said so), and the child that greets the engine did not say what its token is like: {error}\n{}",
                space.diagnosis()
            )
        },
    );
    println!("{}", rig::indented(&child.report.both()));
    // Each lowered start may have fallen back from the LUA token on its own: say so when they were not all alike.
    if let Some(line) = rig::tokens_line(first.report.token, space.engine_token(), Some(child.report.token)) {
        println!("{line}");
    }

    let said = &child.report.stdout;
    assert_eq!(
        child.report.exit_code,
        0,
        "the child test failed, exit code {}\n{}\n{}",
        child.report.exit_text(),
        child.report.both(),
        space.diagnosis()
    );
    assert_eq!(
        rig::word_of(said, "GREET"),
        Some("ok"),
        "the engine was not greeted\n{}\n{}",
        child.report.both(),
        space.diagnosis()
    );
    let verdict = said
        .lines()
        .find(|line| line.starts_with("WINDOWS-VERDICT-FACTS"))
        .unwrap_or_else(|| panic!("the child printed no verdict facts\n{}", child.report.both()));
    println!("{verdict}");
    // The ordinary branch, as what a real pipe shows of it: the pipe's owner, read from the opened handle, is the
    // caller's own account (not the Administrators group), its list is exactly SYSTEM and the account and is
    // protected, and the rule trusts it; and the rule, given these same facts and a caller that is not elevated
    // (what a person's own process is), trusts it too. The caller's own elevation flag is printed with the facts
    // and is not asked for: Windows reads it as set for a restricted copy of an elevated token.
    assert!(
        verdict.contains("owner=Me "),
        "the owner of the pipe is not the caller's own account: {verdict}"
    );
    assert!(verdict.contains("entries=2 protected=true"), "{verdict}");
    assert!(verdict.contains("verdict=Trust"), "{verdict}");
    assert!(
        verdict.contains("ordinary_verdict=Trust"),
        "the rule does not trust these facts for a caller that is not elevated: {verdict}"
    );
}

#[test]
fn a_medium_process_cannot_open_an_engine_started_elevated() {
    match rig::lowered::own_facts() {
        Ok(facts) if facts.elevated => {}
        Ok(facts) => {
            let error = RigError::new(
                step::PARENT,
                format!(
                    "this process is not elevated, so its engine would not be one that an ordinary process is kept out of ({})",
                    facts.line()
                ),
            );
            say_unknown(&error, None);
            return;
        }
        Err(error) => {
            say_unknown(&error, None);
            return;
        }
    }
    let space = EngineSpace::start().unwrap_or_else(|error| panic!("{error}"));
    let program = std::env::current_exe().unwrap();
    // The child that tries the engine is the first child: it says what its token is like, then tries.
    let child =
        match rig::lowered::run_child_test(&program, TRIES, &child_env(&space), &space.root().join("rig")) {
            Ok(child) => child,
            Err(error) => {
                say_unknown(&error, Some(&space));
                return;
            }
        };
    println!("{}", child.built_line());
    if let Some(note) = child.token_note() {
        println!("    {note}");
    }
    println!("{}", rig::indented(&child.report.both()));
    println!(
        "    this process: {}",
        rig::lowered::own_facts().map_or_else(|why| why.to_string(), |facts| facts.line())
    );

    let said = &child.report.stdout;
    assert_eq!(
        child.report.exit_code,
        0,
        "the child test failed, exit code {}\n{}",
        child.report.exit_text(),
        child.report.both()
    );
    // What decision 0099 read from the label (an elevated engine's pipe carries a High label that keeps
    // out reading and writing from below): neither the client nor a plain open gets through.
    let greeted = rig::word_of(said, "GREET").unwrap_or("(nothing)");
    let opened = rig::word_of(said, "RAW-OPEN").unwrap_or("(nothing)");
    assert!(
        greeted.starts_with("refused"),
        "an ordinary process greeted an engine started elevated: GREET={greeted}\n{}",
        child.report.both()
    );
    assert!(
        opened.starts_with("denied"),
        "an ordinary process opened the pipe of an engine started elevated: RAW-OPEN={opened}\n{}",
        child.report.both()
    );
}

// ---- the children (run by the parents above, at the medium integrity level)

#[test]
#[ignore = "run by the test that starts it, as a child at the medium integrity level"]
fn rig_child_says_its_token() {
    let _ = start_as_a_child(SAYS);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by the test that starts it, as a child at the medium integrity level"]
async fn rig_child_greets_the_engine() {
    let scope = start_as_a_child(GREETS);
    let session = scope.session().expect("the scratch folder of the rig names a session");
    let engine = client_of(rig::engine_socket_pattern(&session));
    match engine.hello().await {
        Ok(hello) => println!("GREET=ok\nVERSION={}", hello.version),
        Err(error) => println!("GREET=refused {error}"),
    }
    let name = engine_pipe_of(&session).unwrap_or_else(|| panic!("no pipe of the engine of {session}"));
    // Only the right to read the security: what the verdict of the client was made from.
    match OpenOptions::new().access_mode(READ_CONTROL).open(path_of(&name)) {
        Ok(pipe) => {
            let facts = facts_of_handle(pipe.as_raw_handle()).unwrap();
            let caller = caller().unwrap();
            println!(
                "WINDOWS-VERDICT-FACTS owner={:?} entries={} protected={} caller_elevated={} verdict={:?} ordinary_verdict={:?}",
                facts.owner,
                facts.entries.len(),
                facts.protected,
                caller.elevated,
                judge(&facts, caller.elevated),
                // The same facts for a caller that is not elevated: the branch a person's own process takes.
                judge(&facts, false)
            );
        }
        Err(error) => println!("PIPE-SECURITY=unreadable {error}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by the test that starts it, as a child at the medium integrity level"]
async fn rig_child_tries_the_engine_started_elevated() {
    let scope = start_as_a_child(TRIES);
    let session = scope.session().expect("the scratch folder of the rig names a session");
    let name = engine_pipe_of(&session).unwrap_or_else(|| panic!("no pipe of the engine of {session}"));
    // A plain open for reading and writing: nothing is sent, and the handle is closed at once.
    match OpenOptions::new().access_mode(GENERIC_READ | GENERIC_WRITE).open(path_of(&name)) {
        Ok(_) => println!("RAW-OPEN=opened"),
        Err(error) if error.raw_os_error() == i32::try_from(ERROR_ACCESS_DENIED).ok() => {
            println!("RAW-OPEN=denied {error}");
        }
        Err(error) => println!("RAW-OPEN=failed {error}"),
    }
    match client_of(rig::engine_socket_pattern(&session)).hello().await {
        Ok(hello) => println!("GREET=ok\nVERSION={}", hello.version),
        Err(error) => println!("GREET=refused {error}"),
    }
}
