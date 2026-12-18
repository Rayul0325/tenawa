#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! `tenawa status` on Windows reaches the engine over its named pipe, and says its version
//! (decision 0100). It is the one command that reaches the engine without the service, and it
//! sends `hello` only.

use std::process::Stdio;
use tenawa_testkit::EngineSpace;

#[test]
fn status_says_the_engine_version_of_the_space() {
    let space = EngineSpace::start().unwrap_or_else(|error| panic!("{error}"));
    let output = space
        .command(env!("CARGO_BIN_EXE_tenawa"))
        .args(["status", "--json"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout).to_string();
    let status: serde_json::Value = serde_json::from_str(&text).unwrap_or_else(|error| {
        panic!(
            "status said no JSON ({error}): {text} / {}\n{}",
            String::from_utf8_lossy(&output.stderr),
            space.diagnosis()
        )
    });
    assert_eq!(status["engine"]["state"], "running", "{text}\n{}", space.diagnosis());
    let version = status["engine"]["version"].as_str().unwrap_or_default();
    assert!(tenawa_core::engine::version_supported(version), "the engine's version: {version:?} in {text}");
}

#[test]
fn status_of_a_space_without_an_engine_says_it_is_down() {
    let space = EngineSpace::new().unwrap();
    let output = space
        .command(env!("CARGO_BIN_EXE_tenawa"))
        .args(["status", "--json"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout).to_string();
    let status: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(status["engine"]["state"], "down", "{text}");
}
