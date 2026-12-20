#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! `tenawa status` on Windows reaches the engine over its named pipe, and says its version
//! (decision 0100). It is the one command that reaches the engine without the service, and it
//! sends `hello` only. The language of its words (decision 0108) is the settings' `language`, or, without one, the
//! display language of the account (a runner of GitHub is English, so only what the settings say is asserted in words).

use std::process::Stdio;
use tenawa_core::names::Dirs;
use tenawa_store::{Language, Store};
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

/// `tenawa status` (the text a person reads) in a space with no engine, with `language` written into its settings by
/// the store (the way the service's folders are made: the store gives them to the account), or with no settings
/// at all: its exit code and what it printed.
fn status_text(language: Option<Language>) -> (Option<i32>, String) {
    let space = EngineSpace::new().unwrap();
    if let Some(language) = language {
        let dirs = Dirs { config: space.config_dir(), data: space.data_dir() };
        let store = Store::open(&dirs).unwrap_or_else(|error| panic!("the store cannot be opened: {error}"));
        store
            .update_settings(|settings| settings.language = Some(language))
            .unwrap_or_else(|error| panic!("the language cannot be written: {error}"));
    }
    let output =
        space.command(env!("CARGO_BIN_EXE_tenawa")).arg("status").stdin(Stdio::null()).output().unwrap();
    (output.status.code(), String::from_utf8_lossy(&output.stdout).to_string())
}

#[test]
fn status_speaks_the_language_of_the_settings_whatever_the_display_language_is() {
    let (code, korean) = status_text(Some(Language::Ko));
    assert_eq!(code, Some(0), "{korean}");
    assert!(korean.contains("엔진") && korean.contains("서비스"), "{korean}");
    assert!(!korean.contains("Engine"), "{korean}");
    let (code, english) = status_text(Some(Language::En));
    assert_eq!(code, Some(0), "{english}");
    assert!(english.contains("Engine") && english.contains("Service"), "{english}");
    assert!(!english.contains("엔진"), "{english}");
}

#[test]
fn status_without_a_language_in_the_settings_runs_to_its_end_in_the_display_language() {
    // The words are not asserted: the display language of the computer that runs this decides them (Korean on a
    // Korean Windows, English on the runner). What is asserted is that the read of the language did not stop it.
    let (code, said) = status_text(None);
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("Engine") || said.contains("엔진"), "{said}");
}
