//! What the engine guard decides (the Windows counterpart of the shim of the
//! Unix space): every engine command of a test goes through the program
//! `tnw-engine-guard`, which refuses a session or a pipe that is not its space's
//! and gives the real engine program a folder of the space for every place it
//! would otherwise write in the user's profile. The decision is a pure
//! function of the guard's environment, so it is tested on every platform;
//! only the guard's `main` (a few lines that run the engine) and the space that
//! calls the guard are Windows-only.

use std::io;
use std::path::{Path, PathBuf};

/// The command that builds the guard.
pub const GUARD_BUILD_COMMAND: &str = "cargo build -p tenawa-testkit --bin tnw-engine-guard";
/// The file name of the guard.
pub const GUARD_FILE: &str = if cfg!(windows) { "tnw-engine-guard.exe" } else { "tnw-engine-guard" };

/// How many folders above a test program are looked at for the guard.
pub const GUARD_SEARCH_LEVELS: usize = 6;

/// The guard that `cargo build -p tenawa-testkit --bin tnw-engine-guard` built, found from the test
/// program `program`: in the folder of the program or the nearest folder above it that holds it (at
/// most [`GUARD_SEARCH_LEVELS`] folders). Where a test program is depends on the layout of the
/// build folder: `target/<profile>/deps/` once, `target/<profile>/build/<package>/<hash>/out/` with
/// cargo's newer layout (the first Windows run showed it); the guard is in `target/<profile>/` in
/// both. Nothing else is looked at and nothing is run in its place.
///
/// # Errors
///
/// When none of the folders holds it: the error lists them and names the build command.
pub fn find_guard_above(program: &Path) -> io::Result<PathBuf> {
    let folders: Vec<&Path> = program.ancestors().skip(1).take(GUARD_SEARCH_LEVELS).collect();
    for folder in &folders {
        let guard = folder.join(GUARD_FILE);
        if guard.is_file() {
            return Ok(guard);
        }
    }
    let first = folders.first().map_or_else(|| "(none)".to_string(), |folder| folder.display().to_string());
    let last = folders.last().map_or_else(|| "(none)".to_string(), |folder| folder.display().to_string());
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "the engine guard {GUARD_FILE} is in none of the {} folders from {first} up to {last}: build it first with `{GUARD_BUILD_COMMAND}` (the test space never runs the engine without it)",
            folders.len()
        ),
    ))
}

/// The file name of the helper program of the rig (a stand-in service, the program that sends a console
/// break, the program that says its token).
pub const HELPER_FILE: &str = if cfg!(windows) { "tnw-rig-helper.exe" } else { "tnw-rig-helper" };

/// The helper of the rig that `cargo build -p tenawa-testkit --bins` built, found like the guard
/// ([`find_guard_above`]): in the folder of the test program `program` or the nearest folder above it that holds it.
///
/// # Errors
///
/// When none of the folders holds it: the error lists them and names the build command.
pub fn find_helper_above(program: &Path) -> io::Result<PathBuf> {
    let folders: Vec<&Path> = program.ancestors().skip(1).take(GUARD_SEARCH_LEVELS).collect();
    for folder in &folders {
        let helper = folder.join(HELPER_FILE);
        if helper.is_file() {
            return Ok(helper);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "the rig helper {HELPER_FILE} is in none of the {} folders above {}: build it first with `{BINS_BUILD_COMMAND}`",
            folders.len(),
            program.display()
        ),
    ))
}

/// The command that builds the guard and the helper of the rig.
pub const BINS_BUILD_COMMAND: &str = "cargo build -p tenawa-testkit --bins";

/// The guard in `folder`, or the error that says which command builds it.
/// There is no other place it is looked for and nothing it falls back to: a
/// space without its guard does not run the engine at all.
///
/// # Errors
///
/// When the file is not there.
pub fn find_guard(folder: &Path) -> io::Result<PathBuf> {
    let guard = folder.join(GUARD_FILE);
    if guard.is_file() {
        Ok(guard)
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "the engine guard {GUARD_FILE} is not in {}: build it first with `{GUARD_BUILD_COMMAND}` (the test space never runs the engine without it)",
                folder.display()
            ),
        ))
    }
}

/// The exit code of a refusal (the Unix shim's as well).
pub const REFUSED: i32 = 97;
/// The environment variable that names the one session of the space.
pub const ENV_SESSION: &str = "TNW_GUARD_SESSION";
/// The folder of the space.
pub const ENV_ROOT: &str = "TNW_GUARD_ROOT";
/// The real engine program the guard runs.
pub const ENV_ENGINE: &str = "TNW_GUARD_ENGINE";

/// What the guard does with the engine: the variables it sets and removes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub set: Vec<(String, String)>,
    pub remove: Vec<String>,
    /// The real engine program.
    pub engine: String,
}

/// The decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Run(Plan),
    /// Exit [`REFUSED`] and say this.
    Refuse(String),
}

/// The machine-level variables of the parent that a process of a test space gets as they are
/// (decision 0100): what Windows programs commonly need to run at all. Nothing that names an
/// engine session or socket (`HC_*`), nothing of tenawa (`TENAWA_*`), no `XDG_*` and nothing else of
/// the parent: those the space sets itself. `USERPROFILE` is passed as it is: the space does not
/// move the profile (the probe never did, and the engine started and kept to its folders).
pub const PASSED_THROUGH: [&str; 23] = [
    "SystemRoot",
    "windir",
    "SystemDrive",
    "ComSpec",
    "PATH",
    "PATHEXT",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "CommonProgramFiles",
    "CommonProgramFiles(x86)",
    "CommonProgramW6432",
    "ALLUSERSPROFILE",
    "PUBLIC",
    "COMPUTERNAME",
    "USERNAME",
    "USERDOMAIN",
    "USERPROFILE",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "OS",
    "PSModulePath",
];

/// The variables of the parent that [`PASSED_THROUGH`] names, with the values they have there (an
/// empty one is not passed).
pub fn passed_through(parent: impl Fn(&str) -> Option<String>) -> std::collections::BTreeMap<String, String> {
    PASSED_THROUGH
        .iter()
        .filter_map(|name| {
            parent(name).filter(|value| !value.is_empty()).map(|value| ((*name).to_string(), value))
        })
        .collect()
}

/// At most `max` bytes of the end of `text` (cut at a character), with a mark where it was cut.
pub fn bounded(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.len() <= max {
        return text.to_string();
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("[...] {}", &text[start..])
}

/// Whether `pipe` (a pipe name or `\\.\pipe\<name>`) is a pipe of the session.
pub fn is_pipe_of_session(pipe: &str, session: &str) -> bool {
    let name = pipe.strip_prefix(r"\\.\pipe\").unwrap_or(pipe);
    !session.is_empty() && !name.contains(['\\', '/']) && name.contains(session)
}

/// Whether `name`, a name in the pipe folder, is the engine's pipe of `session`:
/// `herdr-core-<anything>-<session>.sock`.
pub fn is_engine_pipe_of(name: &str, session: &str) -> bool {
    let tail = format!("-{session}.sock");
    name.starts_with("herdr-core-") && name.len() >= "herdr-core-".len() + tail.len() && name.ends_with(&tail)
}

/// The decision, given the guard's environment.
pub fn decide(lookup: impl Fn(&str) -> Option<String>) -> Decision {
    let get = |key: &str| lookup(key).filter(|value| !value.is_empty());
    let (Some(session), Some(root), Some(engine)) = (get(ENV_SESSION), get(ENV_ROOT), get(ENV_ENGINE)) else {
        return Decision::Refuse(format!(
            "tenawa-testkit: the guard was not started by an engine space ({ENV_SESSION}, {ENV_ROOT} and {ENV_ENGINE} must be set)"
        ));
    };
    if let Some(asked) = get("HC_SESSION")
        && asked != session
    {
        return Decision::Refuse(format!(
            "tenawa-testkit: refusing engine session '{asked}' (this test space is '{session}')"
        ));
    }
    if let Some(socket) = get("HC_SOCKET")
        && !is_pipe_of_session(&socket, &session)
    {
        return Decision::Refuse(
            "tenawa-testkit: refusing an engine socket that is not of the test space".to_string(),
        );
    }
    let inside = |name: &str| Path::new(&root).join(name).display().to_string();
    let set = vec![
        ("HC_SESSION".to_string(), session),
        ("HOME".to_string(), inside("home")),
        ("APPDATA".to_string(), inside("appdata")),
        ("LOCALAPPDATA".to_string(), inside("localappdata")),
        ("TEMP".to_string(), inside("tmp")),
        ("TMP".to_string(), inside("tmp")),
        ("XDG_STATE_HOME".to_string(), inside("state")),
        ("XDG_CONFIG_HOME".to_string(), inside("config")),
        ("XDG_DATA_HOME".to_string(), inside("data")),
        ("XDG_CACHE_HOME".to_string(), inside("cache")),
        ("XDG_RUNTIME_DIR".to_string(), inside("run")),
    ];
    // A terminal of a person's engine that this test runs in must not reach this one.
    let remove = vec!["HC_TERMINAL_SOCKET".to_string(), "HC_TERMINAL_ID".to_string()];
    Decision::Run(Plan { set, remove, engine })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> =
            pairs.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect();
        move |key| map.get(key).cloned()
    }

    const BASE: [(&str, &str); 3] = [
        (ENV_SESSION, "tw1a2b3c4d"),
        (ENV_ROOT, "/scratch/tnw-1a2b3c4d"),
        (ENV_ENGINE, "/engine/herdr-core"),
    ];

    fn with(extra: &[(&'static str, &'static str)]) -> Decision {
        let mut pairs = BASE.to_vec();
        pairs.extend_from_slice(extra);
        decide(lookup(&pairs))
    }

    #[test]
    fn the_space_session_runs_and_every_place_the_engine_writes_is_inside_the_space() {
        let Decision::Run(plan) = with(&[("HC_SESSION", "tw1a2b3c4d")]) else { panic!("refused") };
        assert_eq!(plan.engine, "/engine/herdr-core");
        let get = |key: &str| plan.set.iter().find(|(name, _)| name == key).map(|(_, value)| value.clone());
        assert_eq!(get("HC_SESSION").as_deref(), Some("tw1a2b3c4d"));
        for key in [
            "HOME",
            "APPDATA",
            "LOCALAPPDATA",
            "TEMP",
            "TMP",
            "XDG_STATE_HOME",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "XDG_RUNTIME_DIR",
        ] {
            let value = get(key).unwrap_or_default();
            assert!(value.starts_with("/scratch/tnw-1a2b3c4d"), "{key} = {value}");
        }
        assert!(plan.remove.contains(&"HC_TERMINAL_SOCKET".to_string()));
        assert!(plan.remove.contains(&"HC_TERMINAL_ID".to_string()));
    }

    #[test]
    fn the_guard_does_not_move_the_profile() {
        let Decision::Run(plan) = with(&[]) else { panic!("refused") };
        assert!(plan.set.iter().all(|(name, _)| name != "USERPROFILE"), "{:?}", plan.set);
    }

    #[test]
    fn only_the_named_machine_variables_of_the_parent_reach_a_child() {
        let parent = lookup(&[
            ("SystemRoot", r"C:\Windows"),
            ("PATH", r"C:\Windows\System32"),
            ("USERPROFILE", r"C:\Users\someone"),
            ("ProgramFiles(x86)", r"C:\Program Files (x86)"),
            ("EMPTY_ONE", ""),
            ("USERDOMAIN", ""),
            ("HC_SOCKET", r"\\.\pipe\herdr-core-someone-default.sock"),
            ("HC_SESSION", "default"),
            ("HC_TERMINAL_ID", "t1"),
            ("TENAWA_DATA_DIR", r"C:\data"),
            ("TENAWA_CONFIG_DIR", r"C:\config"),
            ("XDG_STATE_HOME", r"C:\state"),
            ("XDG_RUNTIME_DIR", r"C:\run"),
            ("HOME", r"C:\Users\someone"),
            ("TEMP", r"C:\Temp"),
            ("AWS_SECRET_ACCESS_KEY", "x"),
        ]);
        let passed = passed_through(parent);
        let names: Vec<&str> = passed.keys().map(String::as_str).collect();
        assert_eq!(names, ["PATH", "ProgramFiles(x86)", "SystemRoot", "USERPROFILE"]);
        for refused in [
            "HC_SOCKET",
            "HC_SESSION",
            "HC_TERMINAL_ID",
            "TENAWA_DATA_DIR",
            "TENAWA_CONFIG_DIR",
            "XDG_STATE_HOME",
            "XDG_RUNTIME_DIR",
            "HOME",
            "TEMP",
            "AWS_SECRET_ACCESS_KEY",
        ] {
            assert!(!passed.contains_key(refused), "{refused} reached the child");
        }
        // And the list itself has none of those kinds of names.
        for name in PASSED_THROUGH {
            assert!(
                !name.starts_with("HC_") && !name.starts_with("TENAWA_") && !name.starts_with("XDG_"),
                "{name}"
            );
        }
    }

    #[test]
    fn what_is_shown_of_a_failure_is_bounded_and_keeps_the_end() {
        assert_eq!(bounded("  short  ", 20), "short");
        let long = "a".repeat(50) + "THE END";
        let shown = bounded(&long, 10);
        assert!(shown.starts_with("[...] ") && shown.ends_with("THE END"), "{shown}");
        assert!(shown.len() <= 16);
        // A cut never lands inside a character.
        assert!(bounded(&"가".repeat(40), 10).ends_with('가'));
    }

    #[test]
    fn no_session_given_is_the_space_session() {
        assert!(matches!(with(&[]), Decision::Run(_)));
    }

    #[test]
    fn another_session_is_refused() {
        let Decision::Refuse(message) = with(&[("HC_SESSION", "default")]) else { panic!("ran") };
        assert!(message.contains("refusing engine session 'default'"), "{message}");
    }

    #[test]
    fn a_socket_that_is_not_of_the_space_is_refused() {
        for socket in [
            r"\\.\pipe\herdr-core-someone-default.sock",
            r"\\.\pipe\other",
            "C:\\x\\y.sock",
            r"\\.\pipe\a\tw1a2b3c4d",
        ] {
            let Decision::Refuse(message) = with(&[("HC_SOCKET", socket)]) else {
                panic!("ran with {socket}")
            };
            assert!(message.contains("engine socket"), "{message}");
        }
    }

    #[test]
    fn a_pipe_of_the_space_is_accepted() {
        assert!(matches!(
            with(&[("HC_SOCKET", r"\\.\pipe\herdr-core-me-tw1a2b3c4d.sock")]),
            Decision::Run(_)
        ));
        assert!(matches!(with(&[("HC_SOCKET", "tnw-tw1a2b3c4d-pipe")]), Decision::Run(_)));
    }

    #[test]
    fn a_guard_that_is_not_configured_refuses_and_runs_nothing() {
        for missing in [ENV_SESSION, ENV_ROOT, ENV_ENGINE] {
            let pairs: Vec<(&str, &str)> = BASE.iter().copied().filter(|(key, _)| *key != missing).collect();
            assert!(matches!(decide(lookup(&pairs)), Decision::Refuse(_)), "without {missing}");
        }
        let empty = [(ENV_SESSION, ""), (ENV_ROOT, "/r"), (ENV_ENGINE, "/e")];
        assert!(matches!(decide(lookup(&empty)), Decision::Refuse(_)));
    }

    #[test]
    fn a_missing_guard_is_an_error_that_names_the_build_command_and_a_present_one_is_found() {
        let folder = std::env::temp_dir().join(format!("tnw-guard-find-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let error = find_guard(&folder).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().contains(GUARD_BUILD_COMMAND), "{error}");
        std::fs::write(folder.join(GUARD_FILE), "").unwrap();
        assert_eq!(find_guard(&folder).unwrap(), folder.join(GUARD_FILE));
        let _ = std::fs::remove_dir_all(&folder);
    }

    fn tree(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("tnw-guard-above-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn the_helper_is_found_like_the_guard_and_a_missing_one_names_the_build_command() {
        let root = tree("helper");
        let profile = root.join("target").join("debug");
        let deps = profile.join("deps");
        std::fs::create_dir_all(&deps).unwrap();
        let error = find_helper_above(&deps.join("windows_job-1a2b.exe")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().contains(BINS_BUILD_COMMAND), "{error}");
        std::fs::write(profile.join(HELPER_FILE), b"x").unwrap();
        assert_eq!(find_helper_above(&deps.join("windows_job-1a2b.exe")).unwrap(), profile.join(HELPER_FILE));
        assert_ne!(HELPER_FILE, GUARD_FILE);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_guard_is_found_from_a_test_program_in_either_layout_of_the_build_folder() {
        let root = tree("layouts");
        let profile = root.join("target").join("debug");
        let deps = profile.join("deps");
        let out = profile.join("build").join("tenawa-engine").join("f4bbdcbf58dad3e1").join("out");
        std::fs::create_dir_all(&deps).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(profile.join(GUARD_FILE), "").unwrap();
        // Programs in `deps` (the layout of old) and in `build/<package>/<hash>/out` (the newer one).
        assert_eq!(find_guard_above(&deps.join("windows_pipe-1a2b.exe")).unwrap(), profile.join(GUARD_FILE));
        assert_eq!(find_guard_above(&out.join("windows_pipe-1a2b.exe")).unwrap(), profile.join(GUARD_FILE));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_guard_that_is_not_built_is_not_found_and_the_error_names_the_build_command() {
        let root = tree("missing");
        let deps = root.join("target").join("debug").join("deps");
        std::fs::create_dir_all(&deps).unwrap();
        let error = find_guard_above(&deps.join("windows_pipe-1a2b.exe")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().contains(GUARD_BUILD_COMMAND), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_nearest_guard_wins_and_a_far_one_is_not_looked_for() {
        let root = tree("levels");
        let near = root.join("a").join("b");
        let deep = near.join("c").join("d").join("e").join("f").join("g").join("h");
        std::fs::create_dir_all(&deep).unwrap();
        // A guard further than the levels that are looked at is not found.
        std::fs::write(root.join(GUARD_FILE), "").unwrap();
        assert!(find_guard_above(&deep.join("t.exe")).is_err());
        // One within them is, and the nearer of two wins.
        std::fs::write(near.join(GUARD_FILE), "").unwrap();
        assert_eq!(find_guard_above(&deep.join("t.exe")).unwrap_err().kind(), io::ErrorKind::NotFound);
        std::fs::write(near.join("c").join(GUARD_FILE), "").unwrap();
        let nearer = near.join("c").join("d").join("e");
        std::fs::write(nearer.join(GUARD_FILE), "").unwrap();
        assert_eq!(find_guard_above(&deep.join("t.exe")).unwrap(), nearer.join(GUARD_FILE));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_engine_pipe_of_a_session_is_found_by_its_shape() {
        assert!(is_engine_pipe_of("herdr-core-runneradmin-tw1a2b3c4d.sock", "tw1a2b3c4d"));
        assert!(is_engine_pipe_of("herdr-core--tw1a2b3c4d.sock", "tw1a2b3c4d"));
        assert!(!is_engine_pipe_of("herdr-core-runneradmin-tw99999999.sock", "tw1a2b3c4d"));
        assert!(!is_engine_pipe_of("herdr-core-tw1a2b3c4d.sock", "tw1a2b3c4d"));
        assert!(!is_engine_pipe_of("herdr-core-a-tw1a2b3c4d.holder.0a1b2c3d.sock", "tw1a2b3c4d"));
        assert!(!is_engine_pipe_of("x-runneradmin-tw1a2b3c4d.sock", "tw1a2b3c4d"));
    }
}
