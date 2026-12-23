#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! What reaches the engine without the service (decision 0100), read from the source on every
//! platform: on Windows the only command that talks to the engine by itself is `status` (and
//! `doctor`, through it), and it sends `hello` and nothing else. Every other place that makes a
//! direct client belongs to a command that Windows refuses up front (`NEEDS_UNIX`) or to the
//! service, which runs on Windows for this computer only (decisions 0102 and 0116). A new place fails
//! here until it is decided.
//!
//! Starting the engine on Windows (`tenawa_engine::ensure_running` finds `herdr-core.exe` on `PATH` and
//! runs it without a window) was run on a runner (runs 50213799200 and 50223389444: throwaway Windows
//! computers of GitHub, never a person's computer). The one place that may call it is the upkeep of the
//! service: no command starts an engine. The service calls it on every shape, when the setting
//! `engine_start` is `self` (the service did so on a runner in run 50223389444).

use std::fs;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().to_path_buf()
}

fn rust_files(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

/// Where a program of the product makes a direct client of the engine or starts the engine.
fn direct_users() -> Vec<String> {
    let mut files = Vec::new();
    for entry in fs::read_dir(root().join("crates")).unwrap() {
        let source = entry.unwrap().path().join("src");
        if source.is_dir() && !source.to_string_lossy().contains("tenawa-testkit") {
            rust_files(&source, &mut files);
        }
    }
    let mut users: Vec<String> = files
        .iter()
        .filter(|path| !path.to_string_lossy().contains("tenawa-engine"))
        .filter(|path| {
            let text = fs::read_to_string(path).unwrap();
            // Comments do not count.
            text.lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .any(|line| line.contains("SocketEngine::new(") || line.contains("ensure_running("))
        })
        .map(|path| path.strip_prefix(root()).unwrap().to_string_lossy().replace('\\', "/"))
        .collect();
    users.sort();
    users
}

#[test]
fn the_only_command_that_reaches_the_engine_without_the_service_is_status() {
    // Capture and the window commands need Unix; `status` is the one that is not refused there, and
    // `serve` is not either (the service runs on Windows, for this computer only: decisions 0102 and 0116).
    assert_eq!(
        direct_users(),
        [
            "crates/tenawa-capture/src/capture.rs",
            "crates/tenawa/src/cli/status.rs",
            "crates/tenawa/src/cli/window.rs",
            "crates/tenawa/src/service_body.rs",
            "crates/tenawa/src/upkeep.rs",
        ],
        "a place that talks to the engine by itself was added or removed: decide what Windows does with it \
         (decision 0100 of the maintainers' records) and update this list"
    );
    let commands = fs::read_to_string(root().join("crates/tenawa/src/cli/mod.rs")).unwrap();
    let refused = commands.split("const NEEDS_UNIX").nth(1).unwrap().split("];").next().unwrap();
    // The commands that use the engine on their own are refused on Windows, except `status` (and `serve`, which
    // runs there for this computer only and is no longer in the list).
    for name in ["capture", "run", "attach"] {
        assert!(refused.contains(&format!("\"{name}\"")), "`{name}` is not refused on Windows any more");
    }
    assert!(!refused.contains("\"status\""), "`status` must work on Windows");
    assert!(!refused.contains("\"doctor\""), "`doctor` must work on Windows");
}

#[test]
fn status_sends_hello_and_nothing_else() {
    let status = fs::read_to_string(root().join("crates/tenawa/src/cli/status.rs")).unwrap();
    let code: Vec<&str> = status.lines().filter(|line| !line.trim_start().starts_with("//")).collect();
    let uses: Vec<&str> = code.iter().copied().filter(|line| line.contains("engine.")).collect();
    assert!(
        uses.iter().any(|line| line.contains("engine.hello()")),
        "status does not greet the engine any more"
    );
    for line in uses {
        assert!(
            line.contains("engine.hello()"),
            "status asks the engine for more than `hello`: `{}`",
            line.trim()
        );
    }
    for refused in [".call(", ".list(", ".run(", ".send(", ".read(", ".describe(", "ensure_running"] {
        assert!(!code.iter().any(|line| line.contains(refused)), "status uses `{refused}`");
    }
}

#[test]
fn the_only_place_that_starts_the_engine_is_the_upkeep_of_the_service() {
    // `ensure_running` exists for Windows as well as for Unix; no command and no other part of the product
    // starts an engine: a place that calls it fails here until it is decided, whatever the system.
    let mut files = Vec::new();
    for entry in fs::read_dir(root().join("crates")).unwrap() {
        let source = entry.unwrap().path().join("src");
        if source.is_dir() && !source.to_string_lossy().contains("tenawa-testkit") {
            rust_files(&source, &mut files);
        }
    }
    let mut callers: Vec<String> = files
        .iter()
        .filter(|path| !path.to_string_lossy().contains("tenawa-engine"))
        .filter(|path| {
            fs::read_to_string(path)
                .unwrap()
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .any(|line| line.contains("ensure_running("))
        })
        .map(|path| path.strip_prefix(root()).unwrap().to_string_lossy().replace('\\', "/"))
        .collect();
    callers.sort();
    assert_eq!(
        callers,
        ["crates/tenawa/src/upkeep.rs"],
        "a place that starts the engine was added or removed: only the upkeep of the service may"
    );
}
