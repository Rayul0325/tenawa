#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! `ensure_running` when the login shell does not find `hc`: the engine in the
//! folder the engine is installed into (`~/.local/bin` of the home it was
//! given) is started instead.
//!
//! Nothing here touches a real engine, a real home or a real shell start file:
//! every test has a scratch home, stand-in `hc` programs that only write down
//! how they were called, and a socket that the test itself opens when the
//! stand-in has run. A test whose login shell would find a real `hc` of this
//! computer on its own says `SKIPPED:` and does nothing.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tenawa_engine::{EngineConfig, EngineError, EngineStart, StartOutcome, ensure_running};

/// A scratch folder that is gone when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "tnw-start-{}-{}-{name}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        // An earlier run with this process number may have left the folder, its socket in it.
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("home/.local/bin")).unwrap();
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        Scratch(dir)
    }

    fn home(&self) -> PathBuf {
        self.0.join("home")
    }

    /// The folder of the home the engine is installed into.
    fn install(&self) -> PathBuf {
        self.0.join("home/.local/bin")
    }

    /// A folder that is on the `PATH` the login shell is given.
    fn on_path(&self) -> PathBuf {
        self.0.join("bin")
    }

    fn socket(&self) -> PathBuf {
        self.0.join("e.sock")
    }

    fn record(&self, label: &str) -> PathBuf {
        self.0.join(format!("record-{label}"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn make_program(path: &Path, script: &str) {
    tenawa_testkit::write_program(path, script).unwrap();
}

/// A stand-in engine program: it writes down who it is and how it was called.
fn stand_in(scratch: &Scratch, path: &Path, label: &str) {
    make_program(
        path,
        &format!(
            "#!/bin/sh\nprintf '%s|%s\\n' \"$0\" \"$*\" > '{}'\nexit 0\n",
            scratch.record(label).display()
        ),
    );
}

/// The environment the service hands to the login shell, with this `PATH`.
fn env(scratch: &Scratch, path: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("HOME".to_string(), scratch.home().display().to_string()),
        ("PATH".to_string(), path.to_string()),
        ("LANG".to_string(), "C".to_string()),
    ])
}

fn config(scratch: &Scratch, shell: &str, env: BTreeMap<String, String>, program: &str) -> EngineConfig {
    EngineConfig {
        socket: scratch.socket(),
        program: PathBuf::from(program),
        login_shell: PathBuf::from(shell),
        env,
        start: EngineStart::Own,
    }
}

/// The login shells that are installed here; fish is named so when it is not.
fn shells() -> Vec<&'static str> {
    let mut shells = Vec::new();
    for shell in ["/bin/sh", "/bin/bash", "/bin/zsh"] {
        if Path::new(shell).is_file() {
            shells.push(shell);
        }
    }
    match ["/opt/homebrew/bin/fish", "/usr/local/bin/fish", "/usr/bin/fish"]
        .into_iter()
        .find(|f| Path::new(f).is_file())
    {
        Some(fish) => shells.push(fish),
        None => skipped("fish is not installed on this computer; the portable line was not run under it"),
    }
    shells
}

/// Whether this shell, started the way the service starts it with this
/// environment, finds an `hc` of its own (a real one on this computer).
fn finds_hc_by_itself(shell: &str, env: &BTreeMap<String, String>) -> bool {
    let out = Command::new(shell)
        .args(["-l", "-c", "command -v hc"])
        .env_clear()
        .envs(env)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    out.status.success() && !out.stdout.is_empty()
}

/// The way into every test that runs `hc` by its bare name: a scratch folder
/// and the environment of the service (`PATH` = `/usr/bin:/bin`), or `None`,
/// after saying `SKIPPED:`, when this login shell finds an `hc` of this
/// computer on its own. A login shell may rebuild the `PATH` (macOS's
/// `path_helper` puts the folders it adds first and ours last), so the test
/// cannot rely on its own stand-in being found first: when the shell can reach
/// a real `hc`, the test does nothing. `every_test_that_runs_hc_by_name_asks_the_guard`
/// keeps the tests honest about this.
fn guarded(shell: &str, name: &str) -> Option<(Scratch, BTreeMap<String, String>)> {
    let scratch = Scratch::new(name);
    let env = env(&scratch, "/usr/bin:/bin");
    if finds_hc_by_itself(shell, &env) {
        skipped(&format!("{shell} finds a real hc of this computer"));
        return None;
    }
    Some((scratch, env))
}

/// Open the engine's socket once the stand-in `record` exists: what a
/// started engine does. The task ends with the returned guard.
fn engine_comes_up_after(record: PathBuf, socket: PathBuf) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        for _ in 0..800 {
            if record.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let _listener = tokio::net::UnixListener::bind(&socket).unwrap();
        tokio::time::sleep(Duration::from_secs(60)).await;
    })
}

/// Say that a test did nothing, and why (as the other tests of this repository do).
fn skipped(why: &str) {
    let _ = writeln!(std::io::stderr(), "SKIPPED: {why}");
}

const LIMIT: Duration = Duration::from_secs(20);

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[tokio::test]
async fn a_login_shell_that_does_not_find_hc_gets_the_engine_from_the_install_folder() {
    for shell in shells() {
        let Some((scratch, env)) = guarded(shell, "found-there") else { continue };
        let program = scratch.install().join("hc");
        stand_in(&scratch, &program, "install");
        let up = engine_comes_up_after(scratch.record("install"), scratch.socket());
        let outcome = ensure_running(&config(&scratch, shell, env, "hc"), LIMIT).await;
        up.abort();
        assert_eq!(outcome.unwrap(), StartOutcome::StartedFrom(program.clone()), "{shell}");
        assert_eq!(
            read(&scratch.record("install")),
            format!("{}|server start\n", program.display()),
            "{shell}"
        );
    }
}

#[tokio::test]
async fn the_hc_link_comes_before_the_file_it_points_at_and_that_file_is_used_alone_too() {
    let shell = "/bin/sh";
    let Some((both, env_both)) = guarded(shell, "both") else { return };
    stand_in(&both, &both.install().join("hc"), "hc");
    stand_in(&both, &both.install().join("herdr-core"), "core");
    let up = engine_comes_up_after(both.record("hc"), both.socket());
    let outcome = ensure_running(&config(&both, shell, env_both, "hc"), LIMIT).await.unwrap();
    up.abort();
    assert_eq!(outcome, StartOutcome::StartedFrom(both.install().join("hc")));
    assert!(!both.record("core").exists(), "the second name is not run when the first is there");

    let Some((alone, env_alone)) = guarded(shell, "alone") else { return };
    stand_in(&alone, &alone.install().join("herdr-core"), "core");
    let up = engine_comes_up_after(alone.record("core"), alone.socket());
    let outcome = ensure_running(&config(&alone, shell, env_alone, "hc"), LIMIT).await.unwrap();
    up.abort();
    assert_eq!(outcome, StartOutcome::StartedFrom(alone.install().join("herdr-core")));
}

#[tokio::test]
async fn an_hc_on_the_login_shells_path_is_used_and_the_install_folder_is_not_looked_at() {
    for shell in shells() {
        let Some((scratch, _)) = guarded(shell, "on-path") else { continue };
        let path = format!("{}:/usr/bin:/bin", scratch.on_path().display());
        stand_in(&scratch, &scratch.on_path().join("hc"), "path");
        stand_in(&scratch, &scratch.install().join("hc"), "install");
        let up = engine_comes_up_after(scratch.record("path"), scratch.socket());
        let outcome = ensure_running(&config(&scratch, shell, env(&scratch, &path), "hc"), LIMIT).await;
        up.abort();
        assert_eq!(outcome.unwrap(), StartOutcome::Started, "{shell}");
        assert!(read(&scratch.record("path")).ends_with("|server start\n"), "{shell}");
        assert!(!scratch.record("install").exists(), "{shell}: the install folder was run");
    }
}

#[tokio::test]
async fn an_engine_in_neither_place_is_an_error_that_names_both_places() {
    for shell in shells() {
        let Some((scratch, env)) = guarded(shell, "neither") else { continue };
        let outcome = ensure_running(&config(&scratch, shell, env, "hc"), LIMIT).await;
        let Err(EngineError::Down { reason }) = outcome else { panic!("{shell}: {outcome:?}") };
        assert!(reason.contains("the engine did not start (exit status: 127)"), "{shell}: {reason}");
        assert!(reason.contains("the login shell found no `hc` on its PATH"), "{shell}: {reason}");
        assert!(reason.contains("no `hc` or `herdr-core` in ~/.local/bin"), "{shell}: {reason}");
        assert!(!reason.contains(&scratch.0.display().to_string()), "{shell}: no path of the home: {reason}");
    }
}

#[tokio::test]
async fn without_a_home_there_is_no_folder_to_look_in_and_the_error_says_so() {
    let Some((scratch, mut env)) = guarded("/bin/sh", "no-home") else { return };
    env.remove("HOME");
    let outcome = ensure_running(&config(&scratch, "/bin/sh", env, "hc"), LIMIT).await;
    let Err(EngineError::Down { reason }) = outcome else { panic!("{outcome:?}") };
    assert!(reason.contains("the home folder is not known, so ~/.local/bin was not looked in"), "{reason}");
}

// This test never runs `hc` by its bare name: its programs have a folder in
// the name or are another name, and the folder's stand-ins must stay unused.
#[tokio::test]
async fn a_program_with_a_folder_in_its_name_or_another_name_is_never_replaced() {
    let scratch = Scratch::new("never");
    stand_in(&scratch, &scratch.install().join("hc"), "install");
    stand_in(&scratch, &scratch.install().join("herdr-core"), "core");
    stand_in(&scratch, &scratch.install().join("other-engine"), "other");
    let env = env(&scratch, "/usr/bin:/bin");
    // An engine by its full name that ends with 127 and says its own name, as a
    // shell does for a command it does not find.
    std::fs::create_dir_all(scratch.0.join("gone")).unwrap();
    make_program(&scratch.0.join("gone/hc"), "#!/bin/sh\necho 'hc: not found' >&2\nexit 127\n");
    let programs = [
        scratch.0.join("missing/hc").display().to_string(),
        scratch.0.join("gone/hc").display().to_string(),
        "other-engine".to_string(),
    ];
    for program in programs {
        let outcome = ensure_running(&config(&scratch, "/bin/sh", env.clone(), &program), LIMIT).await;
        let Err(EngineError::Down { reason }) = outcome else { panic!("{program}: {outcome:?}") };
        assert!(reason.contains("the engine did not start"), "{program}: {reason}");
        assert!(!reason.contains("the login shell found no"), "{program}: {reason}");
        assert!(!reason.contains("~/.local/bin"), "{program}: {reason}");
    }
    for label in ["install", "core", "other"] {
        assert!(!scratch.record(label).exists(), "{label} was run");
    }
}

#[tokio::test]
async fn a_start_that_fails_for_another_reason_is_not_tried_again_from_the_install_folder() {
    // The stand-in `hc` below is put on the PATH, and a login shell may move
    // that folder to the end: with a real hc anywhere, this test stands aside.
    let Some((scratch, _)) = guarded("/bin/sh", "other-failure") else { return };
    // An hc on the PATH that is found and ends with 127 without naming itself.
    make_program(&scratch.on_path().join("hc"), "#!/bin/sh\necho boom >&2\nexit 127\n");
    stand_in(&scratch, &scratch.install().join("hc"), "install");
    let path = format!("{}:/usr/bin:/bin", scratch.on_path().display());
    let outcome = ensure_running(&config(&scratch, "/bin/sh", env(&scratch, &path), "hc"), LIMIT).await;
    let Err(EngineError::Down { reason }) = outcome else { panic!("{outcome:?}") };
    assert!(reason.contains("boom"), "{reason}");
    assert!(!scratch.record("install").exists(), "the install folder was run");

    // An hc that is found, names itself and ends with another code.
    make_program(&scratch.on_path().join("hc"), "#!/bin/sh\necho 'hc: no database' >&2\nexit 3\n");
    let outcome = ensure_running(&config(&scratch, "/bin/sh", env(&scratch, &path), "hc"), LIMIT).await;
    let Err(EngineError::Down { reason }) = outcome else { panic!("{outcome:?}") };
    assert!(reason.contains("hc: no database"), "{reason}");
    assert!(!scratch.record("install").exists(), "the install folder was run");
}

#[tokio::test]
async fn an_empty_home_is_no_home_and_a_file_that_cannot_be_run_is_no_engine() {
    let Some((scratch, plain)) = guarded("/bin/sh", "no-use") else { return };
    // A home that is the empty text would make the folder `.local/bin` of the
    // working folder: it is no home.
    let mut empty = plain.clone();
    empty.insert("HOME".to_string(), String::new());
    let outcome = ensure_running(&config(&scratch, "/bin/sh", empty, "hc"), LIMIT).await;
    let Err(EngineError::Down { reason }) = outcome else { panic!("{outcome:?}") };
    assert!(reason.contains("the home folder is not known"), "{reason}");

    // A file that is there but may not be run.
    let program = scratch.install().join("hc");
    stand_in(&scratch, &program, "install");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o644)).unwrap();
    let outcome = ensure_running(&config(&scratch, "/bin/sh", plain, "hc"), LIMIT).await;
    let Err(EngineError::Down { reason }) = outcome else { panic!("{outcome:?}") };
    assert!(reason.contains("no `hc` or `herdr-core` in ~/.local/bin"), "{reason}");
}

#[tokio::test]
async fn an_install_folder_engine_that_fails_says_so_and_where() {
    let Some((scratch, env)) = guarded("/bin/sh", "fallback-fails") else { return };
    make_program(&scratch.install().join("hc"), "#!/bin/sh\necho 'cannot open the database' >&2\nexit 3\n");
    let outcome = ensure_running(&config(&scratch, "/bin/sh", env, "hc"), LIMIT).await;
    let Err(EngineError::Down { reason }) = outcome else { panic!("{outcome:?}") };
    assert!(reason.contains("did not start from ~/.local/bin/hc (exit status: 3)"), "{reason}");
    assert!(reason.contains("after the login shell found no `hc` on its PATH"), "{reason}");
    assert!(reason.contains("cannot open the database"), "{reason}");
}

#[tokio::test]
async fn the_two_tries_share_one_limit() {
    let Some((scratch, env)) = guarded("/bin/sh", "limit") else { return };
    // The login shell takes 1.5 s to start, every time: the first try ends at
    // 1.5 s, and a second try would end at 3 s, after the limit of 2.5 s.
    std::fs::write(scratch.home().join(".profile"), "sleep 1.5\n").unwrap();
    stand_in(&scratch, &scratch.install().join("hc"), "install");
    let up = engine_comes_up_after(scratch.record("install"), scratch.socket());
    let outcome = ensure_running(&config(&scratch, "/bin/sh", env, "hc"), Duration::from_millis(2500)).await;
    up.abort();
    let Err(EngineError::Down { reason }) = outcome else { panic!("{outcome:?}") };
    assert!(reason.contains("took longer than"), "{reason}");
}

#[test]
fn a_login_shell_that_brings_an_hc_of_its_own_makes_a_test_stand_aside() {
    // A login shell of a computer with a real hc in a system folder: it puts
    // that folder on the PATH, wherever the service's PATH had its folders.
    let fake = Scratch::new("fake-shell");
    std::fs::create_dir_all(fake.0.join("system")).unwrap();
    make_program(&fake.0.join("system/hc"), "#!/bin/sh\nexit 0\n");
    let shell = fake.0.join("login-shell");
    make_program(
        &shell,
        &format!(
            "#!/bin/sh\nshift\nPATH=\"$PATH:{}\"\nexport PATH\nexec /bin/sh \"$@\"\n",
            fake.0.join("system").display()
        ),
    );
    assert!(
        guarded(shell.to_str().unwrap(), "fake").is_none(),
        "a shell that finds a real hc must make the test stand aside"
    );
    // And one that does not: the guard hands the test its scratch folder.
    match guarded("/bin/sh", "plain") {
        Some((scratch, env)) => {
            assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin:/bin"));
            assert!(scratch.install().is_dir());
        }
        None => skipped("/bin/sh finds a real hc of this computer: the plain case was not looked at"),
    }
}

#[test]
fn every_test_that_runs_hc_by_name_asks_the_guard() {
    // Tests that start `hc` by its bare name go through `guarded`; the ones
    // listed here never run it by that name.
    let not_by_name = [
        "a_program_with_a_folder_in_its_name_or_another_name_is_never_replaced",
        "a_login_shell_that_brings_an_hc_of_its_own_makes_a_test_stand_aside",
        "every_test_that_runs_hc_by_name_asks_the_guard",
    ];
    let source = include_str!("start_from_install_folder.rs");
    let mut checked = 0;
    for part in source.split("#[tokio::test]\nasync fn ").skip(1) {
        let name = part.split('(').next().unwrap();
        let body = part.split("\n}\n").next().unwrap();
        if not_by_name.contains(&name) {
            continue;
        }
        assert!(body.contains("guarded("), "{name} runs hc by its name without asking the guard");
        checked += 1;
    }
    assert!(checked >= 8, "only {checked} tests were looked at");
}
