#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The engine space on Windows, and its guard (decision 0100): the guard refuses what is not
//! its space's, the space finds the guard next to the test programs, an engine started in the
//! space makes no folder where a person's engine would, and the space cleans up.
//! The guard's decision itself is tested on every platform (`guard::tests`); what is tested
//! here is the guard run through the space, against the real engine program.
//!
//! The log of the job is public, and the failures here quote paths and what the space says: every test puts the
//! hiding of panic texts in first (`tenawa_testkit::scrub::hide_panics_from_the_public_log`).

use std::path::PathBuf;
use tenawa_testkit::EngineSpace;
use tenawa_testkit::guard::REFUSED;
use tenawa_testkit::scrub::hide_panics_from_the_public_log;

#[test]
fn the_guard_refuses_another_session_through_the_space() {
    hide_panics_from_the_public_log();
    let space = EngineSpace::new().unwrap();
    let refused = space.hc().env("HC_SESSION", "default").args(["ls"]).output().unwrap();
    assert_eq!(refused.status.code(), Some(REFUSED), "{}", String::from_utf8_lossy(&refused.stderr));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("refusing engine session 'default'"));
}

#[test]
fn the_guard_refuses_another_socket_through_the_space() {
    hide_panics_from_the_public_log();
    let space = EngineSpace::new().unwrap();
    let refused = space
        .hc()
        .env("HC_SOCKET", r"\\.\pipe\herdr-core-someone-default.sock")
        .args(["ls"])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(REFUSED), "{}", String::from_utf8_lossy(&refused.stderr));
    assert!(!space.engine_running(), "nothing was started by a refused command");
}

/// The two folders of tenawa are the store's to make (decision 0101): a folder that the elevated test process makes
/// belongs to the Administrators group and inherits its list, which the store refuses. A new space has not made them,
/// and still tells the programs under test where they are.
#[test]
fn a_new_space_leaves_the_two_folders_of_tenawa_to_the_store() {
    hide_panics_from_the_public_log();
    let space = EngineSpace::new().unwrap();
    assert!(space.root().is_dir(), "the space has no folder");
    assert!(!space.config_dir().exists(), "the space made the config folder of tenawa");
    assert!(!space.data_dir().exists(), "the space made the data folder of tenawa");
    let env = space.env();
    assert_eq!(env.get("TENAWA_CONFIG_DIR"), Some(&space.config_dir().display().to_string()));
    assert_eq!(env.get("TENAWA_DATA_DIR"), Some(&space.data_dir().display().to_string()));
}

#[test]
fn the_space_finds_the_guard_next_to_the_test_programs() {
    hide_panics_from_the_public_log();
    let space = EngineSpace::new().unwrap();
    let guard = space.hc_path();
    assert!(guard.is_file(), "{}", guard.display());
    // The folder of the guard is the nearest folder above this test program that holds it (the
    // build folder may keep test programs in `deps` or in `build/<package>/<hash>/out`).
    let program = std::env::current_exe().unwrap();
    let folder = guard.parent().unwrap();
    assert!(
        program.ancestors().skip(1).any(|ancestor| ancestor == folder),
        "{} is not above {}",
        folder.display(),
        program.display()
    );
    assert_eq!(tenawa_testkit::guard::find_guard_above(&program).unwrap(), guard);
    assert_eq!(guard.file_name().and_then(|name| name.to_str()), Some("tnw-engine-guard.exe"));
    assert_eq!(space.env().get("HC_SESSION"), Some(&space.session().to_string()));
}

/// Where a person's engine would put its state when no variable moves it: the places the probe
/// looked at (`default_folder` lines), under the real `APPDATA`, `LOCALAPPDATA` and the user state
/// location.
fn default_folders() -> Vec<PathBuf> {
    let var = |key: &str| std::env::var(key).ok().filter(|value| !value.is_empty());
    let mut folders = Vec::new();
    if let Some(appdata) = var("APPDATA") {
        folders.push(PathBuf::from(appdata).join("herdr-core"));
    }
    if let Some(local) = var("LOCALAPPDATA") {
        folders.push(PathBuf::from(local).join("herdr-core"));
    }
    if let Some(profile) = var("USERPROFILE") {
        folders.push(PathBuf::from(profile).join(".local").join("state").join("herdr-core"));
    }
    folders
}

/// What stands directly under the real profile folder and is named after the engine or the space.
fn named_after_the_engine(session: &str) -> Vec<String> {
    let Some(profile) = std::env::var("USERPROFILE").ok().filter(|value| !value.is_empty()) else {
        return Vec::new();
    };
    let mut names: Vec<String> = std::fs::read_dir(profile)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| {
                    let lower = name.to_lowercase();
                    lower.contains("herdr") || lower.contains(session) || lower.starts_with("tnw-")
                })
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// With the variables the space sets (and no `USERPROFILE` among them: the shape the probe
/// proved), no folder of the real profile comes to exist. This is what protects the profile; it can
/// only be shown on the runner: dropping one of the redirected variables from the space fails it there.
#[test]
fn an_engine_started_in_the_space_makes_no_default_folder() {
    hide_panics_from_the_public_log();
    let mut space = EngineSpace::new().unwrap();
    let before: Vec<bool> = default_folders().iter().map(|folder| folder.exists()).collect();
    let before_named = named_after_the_engine(space.session());
    space.start_engine().unwrap_or_else(|error| panic!("{error}"));
    assert!(space.engine_running(), "{}", space.diagnosis());
    let after: Vec<bool> = default_folders().iter().map(|folder| folder.exists()).collect();
    assert_eq!(before, after, "the engine wrote in a folder of the real profile: {:?}", default_folders());
    assert_eq!(
        before_named,
        named_after_the_engine(space.session()),
        "something named after the engine or the space appeared directly under the real profile folder"
    );
    // What it made is inside the space.
    assert!(
        space.root().join("state").join("herdr-core").exists(),
        "no state folder in the space: {}",
        space.diagnosis()
    );
}

#[test]
fn a_space_starts_its_engine_and_cleans_up() {
    hide_panics_from_the_public_log();
    let mut space = EngineSpace::new().unwrap();
    let root = space.root().to_path_buf();
    assert!(!space.engine_running(), "a new space has no engine yet");
    space.start_engine().unwrap();
    assert!(space.engine_running());
    assert!(space.engine_pid().is_some());
    space.stop_engine().unwrap();
    assert!(!space.engine_running());
    drop(space);
    assert!(!root.exists(), "the scratch folder is deleted on drop");
}

/// The folder that makes the guard the engine program of a product that finds it on `PATH`, and the environment that
/// carries it: the copy is the guard (it refuses a session that is not the space's), and it is first on `PATH`.
#[test]
fn the_environment_to_start_the_product_with_finds_the_guard_as_the_engine_program_first() {
    hide_panics_from_the_public_log();
    let space = EngineSpace::new().unwrap();
    let env = space.product_env().unwrap();
    let folder = space.engine_program_folder().unwrap();
    let first = std::env::split_paths(env.get("PATH").unwrap()).next().unwrap();
    assert_eq!(first, folder);
    let copy = folder.join("herdr-core.exe");
    assert_eq!(std::fs::metadata(&copy).unwrap().len(), std::fs::metadata(space.hc_path()).unwrap().len());
    for word in ["TNW_GUARD_SESSION", "TNW_GUARD_ROOT", "TNW_GUARD_ENGINE", "HC_SESSION"] {
        assert!(env.get(word).is_some_and(|value| !value.is_empty()), "{word} is not in the environment");
    }
    // The copy is the guard: asked for another session it refuses, and nothing is started.
    let mut command = std::process::Command::new(&copy);
    command.env_clear().envs(&env).env("HC_SESSION", "default").args(["ls"]);
    let refused = command.output().unwrap();
    assert_eq!(refused.status.code(), Some(REFUSED), "{}", String::from_utf8_lossy(&refused.stderr));
    assert!(!space.engine_running());
    // The environment without the engine program has no folder of it, and keeps the rest of the space.
    let bare = space.env_without_the_engine_program().unwrap();
    let path = bare.get("PATH").unwrap();
    assert!(!path.contains("engine-by-name") && !path.contains(';'), "{path}");
    assert_eq!(bare.get("HC_SESSION"), Some(&space.session().to_string()));
    assert!(!bare.contains_key("TNW_GUARD_SESSION"));
}

/// The stand-in folder and its environment: the copy is the program that was handed in, it is first on `PATH`, the
/// folder of the guard is not there, and the system folder still is.
#[test]
fn the_environment_with_a_stand_in_for_the_engine_program_has_only_that_folder_first() {
    hide_panics_from_the_public_log();
    let space = EngineSpace::new().unwrap();
    let helper = tenawa_testkit::guard::find_helper_above(&std::env::current_exe().unwrap()).unwrap();
    let folder = space.stand_in_program_folder(&helper).unwrap();
    let copy = folder.join("herdr-core.exe");
    assert_eq!(std::fs::metadata(&copy).unwrap().len(), std::fs::metadata(&helper).unwrap().len());
    let env = space.env_with_only_this_folder_for_the_engine_program(&folder).unwrap();
    let folders: Vec<PathBuf> = std::env::split_paths(env.get("PATH").unwrap()).collect();
    assert_eq!(folders.len(), 2, "{folders:?}");
    assert_eq!(folders[0], folder);
    assert!(folders[1].ends_with("System32"), "{folders:?}");
    assert!(!env.contains_key("TNW_GUARD_SESSION"));
    assert_eq!(env.get("HC_SESSION"), Some(&space.session().to_string()));
}

#[test]
fn a_folder_put_first_leads_the_path_of_the_engine_and_is_refused_once_it_runs() {
    hide_panics_from_the_public_log();
    let mut space = EngineSpace::new().unwrap_or_else(|error| panic!("{error}"));
    let folder = space.folder_first_on_path().unwrap_or_else(|error| panic!("{error}"));
    assert!(folder.starts_with(space.root()), "the folder is one of the space");
    let lead = |path: &str| std::env::split_paths(path).next();
    assert_eq!(space.env().get("PATH").and_then(|path| lead(path)), Some(folder.clone()));
    assert_eq!(space.guard_env().get("PATH").and_then(|path| lead(path)), Some(folder.clone()));
    assert_eq!(space.terminal_env().get("PATH").and_then(|path| lead(path)), Some(folder));
    space.start_engine().unwrap_or_else(|error| panic!("{error}"));
    assert!(space.folder_first_on_path().is_err(), "a running engine would not see the folder");
}
