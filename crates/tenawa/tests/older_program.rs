#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Two real services of two versions of the program, joined through the test-only encrypted front: the
//! program under test and the program of the version before the fourth plan (file links reach a session on any
//! computer), which knew no `/link/file`, no orders about files and no list of what a joined computer can do in its standing
//! question.
//!
//! The plan's guard G1 (a new order is handed only to a computer whose standing question said `files1`) is
//! tested with a fake older computer in `tenawa-link` and `remote::files`; this is the one run of the guard
//! against the real older program, in the test space.
//!
//! These tests are skipped unless `TENAWA_OLDER_BIN` names the older program, built from the commit before the
//! fourth plan (`d8b3d0f`) in a worktree of its own: `cargo build -p tenawa` there, then
//! `TENAWA_OLDER_BIN=<that worktree>/target/debug/tenawa cargo test -p tenawa --test older_program -- --nocapture`.
//! GitHub's check and `just check` do not set it, so they skip and say so (the older program is not there).
//! They also skip, as the other tests of two computers do, where `openssl` is not installed.
//!
//! What this does not reach: a tunnel, a second real computer, Linux, and any pair of versions but this one.

mod common;
mod fleet;
mod remote_support;

use common::{TENAWA, engine, program};
use fleet::{Fleet, MEMBER, can_run, in_time};
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tenawa_engine::EngineExt;

/// The variable that names the program of the version before.
const OLDER_BIN: &str = "TENAWA_OLDER_BIN";

/// The path of the older program, or `None` (and a line that says why) where the test is skipped.
fn older(test: &str) -> Option<String> {
    let Ok(path) = std::env::var(OLDER_BIN) else {
        let said = format!(
            "`{OLDER_BIN}` names no program of the version before, so there is nothing to run against"
        );
        let _ = writeln!(std::io::stderr(), "SKIPPED: {test}: {said}");
        return None;
    };
    // A variable that is set and wrong is a failure of the test, not a reason to skip it.
    let (older, newer) = (std::fs::canonicalize(&path), std::fs::canonicalize(TENAWA));
    let older = older.unwrap_or_else(|error| panic!("`{OLDER_BIN}` does not name a file: {error}"));
    assert_ne!(Some(&older), newer.as_ref().ok(), "`{OLDER_BIN}` names the program under test itself");
    // The older program is the one that does not hold the name of the order that asks for the folder of an
    // upload (`file_landing`, a name of the line's messages that only this plan added); the program under test
    // is the one that does.
    let order = b"file_landing";
    let holds = |path: &std::path::Path| {
        std::fs::read(path).unwrap().windows(order.len()).any(|window| window == order)
    };
    assert!(
        !holds(&older),
        "`{OLDER_BIN}` knows the order `file_landing`: it is not the program of the version before"
    );
    assert!(
        holds(std::path::Path::new(TENAWA)),
        "the program under test does not hold the order `file_landing`"
    );
    if !can_run(test) {
        return None;
    }
    Some(older.display().to_string())
}

/// Print a line of what was seen, for the record of the run (`-- --nocapture`).
fn seen(what: &str) {
    let _ = writeln!(std::io::stderr(), "SEEN: {what}");
}

/// What the main computer's connection of level `full` asks of a session of the joined computer, and what
/// came back.
struct Asked {
    app: remote_support::Mcp,
    /// `<computer>/<address>` of the session on the joined computer.
    id: String,
}

impl Asked {
    fn look(&self) -> (bool, Value) {
        self.app.call("look", json!({"id": self.id}))
    }

    fn file_link(&self, action: &str) -> (bool, Value) {
        let mut input = json!({"action": action, "id": self.id});
        if action == "download" {
            input["path"] = json!("out/chart.png");
        }
        self.app.call("file_link", input)
    }
}

/// A session on the joined computer, started in a folder of its scratch home that holds `out/chart.png`,
/// and a `full` connection of the main computer that asks about it.
async fn asked(fleet: &Fleet) -> Asked {
    let work: PathBuf = fleet.member.home().join("work");
    std::fs::create_dir_all(work.join("out")).unwrap();
    std::fs::write(work.join("out/chart.png"), vec![7u8; 4096]).unwrap();
    let mut request = program(&fleet.member, "agent", &["/bin/sh", "-c", "echo ready; exec cat"]);
    request.cwd = Some(work.display().to_string());
    let address = engine(&fleet.member).run(&request).await.unwrap().address.clone();
    Asked { app: fleet.connection("bot", "full"), id: format!("{MEMBER}/{address}") }
}

/// `look` until the screen of the session shows what the session printed.
fn looks_ready(asked: &Asked, what: &str) {
    let look = in_time(what, || {
        let (failed, look) = asked.look();
        (!failed && look["screen"].as_str().is_some_and(|screen| screen.contains("ready"))).then_some(look)
    });
    assert_eq!(look["host"], json!(MEMBER), "{look}");
}

/// How long the older program waits before it says hello again once it has marked its line down
/// (`retry_first` in `crates/tenawa-link/src/lib.rs` of `d8b3d0f`, read there): the window in which its own
/// `status` says "not reached" if it was handed an answer it cannot read.
const OLDER_RETRY_FIRST: Duration = Duration::from_millis(500);

/// A bound of the watcher's own: it ends by then whatever else happens.
const WATCH_BOUND: Duration = Duration::from_secs(60);

/// Stores `true` in the flag when it is dropped, also when the scope it lives in is left by a panic.
struct StopWhenDropped<'a>(&'a AtomicBool);

impl Drop for StopWhenDropped<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// What the older computer's own `status` said while it was watched.
struct Looked {
    /// The asks that said "reached".
    reached: usize,
    /// What `main` said in the asks that did not.
    down: Vec<Value>,
    /// The longest time between the start of one ask and the start of the next.
    longest_gap: Duration,
}

/// Ask the older computer's own `status` again and again until `stop` or [`WATCH_BOUND`].
fn watch_the_line(fleet: &Fleet, stop: &AtomicBool) -> Looked {
    let (began, mut previous) = (Instant::now(), None::<Instant>);
    let mut looked = Looked { reached: 0, down: Vec::new(), longest_gap: Duration::ZERO };
    while !stop.load(Ordering::SeqCst) && began.elapsed() < WATCH_BOUND {
        let asked_at = Instant::now();
        if let Some(before) = previous {
            looked.longest_gap = looked.longest_gap.max(asked_at - before);
        }
        previous = Some(asked_at);
        let status = common::cli_json_of(&fleet.member_program, &fleet.member, &["status", "--json"]).1;
        if status["main"]["reached"] == json!(true) {
            looked.reached += 1;
        } else {
            looked.down.push(status["main"].clone());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    looked
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_joined_computer_of_the_version_before_is_looked_at_and_handed_no_file_order_by_a_main_computer_of_this_version()
 {
    let Some(older) = older(
        "a_joined_computer_of_the_version_before_is_looked_at_and_handed_no_file_order_by_a_main_computer_of_this_version",
    ) else {
        return;
    };
    // The main computer is the program under test; the joined computer is the program of the version before.
    let fleet = Fleet::running(TENAWA, &older);
    fleet.join();
    seen("the older joined computer joined the new main computer, and the main computer sees it connected");
    let asked = asked(&fleet).await;
    looks_ready(&asked, "the main computer to look at the session of the older joined computer");
    seen("look of the session of the older joined computer, through the main computer's entrance: works");

    // The orders of a file are not handed to a computer that did not say it carries files: the answer comes
    // from the main computer, at once, and says what the plan says. An older computer that WERE handed such an
    // order cannot read the answer that holds it, marks its line down, and says hello again after its
    // `retry_first` (500 ms in the older program, `crates/tenawa-link/src/lib.rs` of `d8b3d0f`). That window opens
    // while the first `file_link` call is still under way, so the older computer's own `status` is asked BESIDE
    // the calls: a thread of its own, from before the first call to the end of the pause, with a short wait
    // between two asks (each ask starts a program; in three runs on one machine the asks started 45 to 52 ms apart at the longest). Every
    // answer must say that the older computer reaches the main one, and no two asks may lie further apart than
    // the window they look for.
    let stop = AtomicBool::new(false);
    let (looked, answers) = std::thread::scope(|scope| {
        // Whatever ends this closure, also a panic in it, stops the thread; and the thread has a bound of its own.
        let _stops = StopWhenDropped(&stop);
        let watching = scope.spawn(|| watch_the_line(&fleet, &stop));
        let answers: Vec<_> = ["download", "upload"].map(|action| (action, asked.file_link(action))).into();
        // A pause longer than the main computer's hold of a standing question (5 s).
        std::thread::sleep(Duration::from_secs(8));
        stop.store(true, Ordering::SeqCst);
        (watching.join().unwrap(), answers)
    });
    for (action, (failed, answer)) in &answers {
        assert!(*failed && answer["error"] == "unsupported", "{action}: {answer}");
        seen(&format!("file_link {action} for that session: error `unsupported` ({})", answer["message"]));
    }
    assert!(
        looked.longest_gap < OLDER_RETRY_FIRST,
        "did not look often enough (this says nothing about a handed order): {} asks, the longest gap between two was {:?}, the window looked for is {OLDER_RETRY_FIRST:?}",
        looked.reached + looked.down.len(),
        looked.longest_gap
    );
    assert!(
        looked.down.is_empty(),
        "the older computer's line was down in {} of {} asks (a handed order is one reason: the older computer cannot read an answer that holds an order it does not know): {:?}",
        looked.down.len(),
        looked.reached + looked.down.len(),
        looked.down
    );
    seen(&format!(
        "the older computer's own status said that it reaches the main computer in {} of {} asks, the longest gap between two asks {:?}, from the first file_link to the end of the pause",
        looked.reached,
        looked.reached + looked.down.len(),
        looked.longest_gap
    ));
    assert!(fleet.connected(true), "the main computer no longer sees the older computer connected");
    looks_ready(&asked, "a second look at the session of the older joined computer");
    // And again for the files: the answer is the same, and the line still holds after it.
    let (failed, answer) = asked.file_link("download");
    assert!(failed && answer["error"] == "unsupported", "{answer}");
    assert!(fleet.connected(true));
    seen("after a second look and a third file_link: the older computer is still connected");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_joined_computer_of_this_version_works_under_a_main_computer_of_the_version_before_and_its_files_are_told_unsupported()
 {
    let Some(older) = older(
        "a_joined_computer_of_this_version_works_under_a_main_computer_of_the_version_before_and_its_files_are_told_unsupported",
    ) else {
        return;
    };
    // The main computer is the program of the version before; the joined computer is the program under test,
    // which says in its standing question that it carries files and what else the older program never heard.
    let fleet = Fleet::running(&older, TENAWA);
    fleet.join();
    seen("the new joined computer joined the older main computer, and the main computer sees it connected");
    let asked = asked(&fleet).await;
    looks_ready(&asked, "the older main computer to look at the session of the joined computer");
    seen("look of the session of the new joined computer, through the older main computer's entrance: works");
    for action in ["download", "upload"] {
        let (failed, answer) = asked.file_link(action);
        assert!(failed && answer["error"] == "unsupported", "{action}: {answer}");
        seen(&format!(
            "file_link {action} for that session on the older main computer: error `unsupported` ({})",
            answer["message"]
        ));
    }
    std::thread::sleep(Duration::from_secs(8));
    assert!(fleet.connected(true), "the older main computer no longer sees the joined computer connected");
    let status = common::cli_json_of(&fleet.member_program, &fleet.member, &["status", "--json"]).1;
    assert_eq!(status["main"]["reached"], json!(true), "{status}");
    looks_ready(&asked, "a second look through the older main computer");
    seen("after 8 s and a second look: the line holds");
}
