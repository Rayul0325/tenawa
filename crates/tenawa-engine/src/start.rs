//! Starting a stopped engine: the `engine_start: self` path.
//!
//! This is the only place in tenawa that may start an engine, and only the
//! service calls it. Nothing anywhere stops or restarts one.

use crate::config::EngineConfig;
#[cfg(unix)]
use crate::config::EngineStart;
use crate::error::EngineError;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
#[cfg(unix)]
use std::process::Stdio;
use std::time::Duration;
#[cfg(unix)]
use tenawa_core::engine::{INSTALL_DIR_SHOWN, INSTALLED_PROGRAMS, PROGRAM, PROGRAM_BINARY, install_dir};
#[cfg(unix)]
use tokio::net::UnixStream;
#[cfg(unix)]
use tokio::process::Command;
#[cfg(unix)]
use tokio::time::{Instant, sleep, timeout_at};

/// How often the socket is tried while a started engine comes up.
#[cfg(unix)]
const POLL: Duration = Duration::from_millis(25);

/// What [`ensure_running`] found or did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartOutcome {
    /// The engine already answered on its socket.
    AlreadyRunning,
    /// The engine was stopped and has been started.
    Started,
    /// The engine was stopped and has been started, from this program: the
    /// login shell did not find `hc`, so the engine program in the folder
    /// the engine is installed into ([`tenawa_core::engine::install_dir`])
    /// was run instead.
    StartedFrom(PathBuf),
}

/// Make sure the engine is running, within `limit`.
///
/// Whether it runs is found out by connecting to its socket, never by running
/// an engine command (almost any engine command starts an engine).
///
/// - It answers: nothing is done.
/// - It is stopped and `config.start` is `external`: nothing is started; the
///   error is `Down`.
/// - It is stopped and `config.start` is `self`: the engine's own command
///   `<program> server start` is run through the login shell
///   (`<login_shell> -l -c ...`) with exactly `config.env`, so that the engine
///   gets the login environment and nothing of this process.
///
/// When the program is the bare name `hc` and the login shell says it does
/// not find it (exit status 127 and the name in what it said), the command
/// is run once more with the program in the folder the engine is installed
/// into, if it is there, again through the login shell. The two tries share
/// `limit`. A program with a folder in its name is never replaced.
#[cfg(windows)]
pub async fn ensure_running(_config: &EngineConfig, _limit: Duration) -> Result<StartOutcome, EngineError> {
    // How the engine is reached, and started, on Windows is not decided yet.
    Err(EngineError::unsupported("Starting the engine"))
}

/// See the Windows counterpart above: this is the Unix one, described there.
#[cfg(unix)]
pub async fn ensure_running(config: &EngineConfig, limit: Duration) -> Result<StartOutcome, EngineError> {
    if answers(&config.socket).await {
        return Ok(StartOutcome::AlreadyRunning);
    }
    if config.start != EngineStart::Own {
        return Err(EngineError::down("the engine is not running and `engine_start` is `external`"));
    }
    let deadline = Instant::now() + limit;
    let first = run_start(config, &config.program, deadline, limit).await?;
    let mut started_from = None;
    if !first.status.success() {
        let said = String::from_utf8_lossy(&first.stderr).into_owned();
        if !login_shell_did_not_find(config, first.status.code(), &said) {
            return Err(EngineError::down(format!(
                "the engine did not start ({}): {}",
                first.status,
                first_line(&said)
            )));
        }
        let Some(fallback) = installed_program(config) else {
            let looked = match install_folder(config) {
                Some(_) => {
                    format!("and there is no `{PROGRAM}` or `{PROGRAM_BINARY}` in {INSTALL_DIR_SHOWN}")
                }
                None => format!("and the home folder is not known, so {INSTALL_DIR_SHOWN} was not looked in"),
            };
            return Err(EngineError::down(format!(
                "the engine did not start ({}): {} (the login shell found no `{PROGRAM}` on its PATH, {looked})",
                first.status,
                first_line(&said),
            )));
        };
        let second = run_start(config, &fallback, deadline, limit).await?;
        if !second.status.success() {
            let said = String::from_utf8_lossy(&second.stderr);
            return Err(EngineError::down(format!(
                "the engine did not start from {INSTALL_DIR_SHOWN}/{} ({}) after the login shell found no `{PROGRAM}` on its PATH: {}",
                fallback.file_name().unwrap_or_default().to_string_lossy(),
                second.status,
                first_line(&said)
            )));
        }
        started_from = Some(fallback);
    }
    loop {
        if answers(&config.socket).await {
            return Ok(started_from.map_or(StartOutcome::Started, StartOutcome::StartedFrom));
        }
        if Instant::now() >= deadline {
            return Err(EngineError::down("the engine was started but its socket never answered"));
        }
        sleep(POLL).await;
    }
}

/// One run of the start command through the login shell, until `deadline`.
#[cfg(unix)]
async fn run_start(
    config: &EngineConfig,
    program: &Path,
    deadline: Instant,
    limit: Duration,
) -> Result<std::process::Output, EngineError> {
    let mut command = Command::new(&config.login_shell);
    command
        .arg("-l")
        .arg("-c")
        .arg(start_line(program))
        .env_clear()
        .envs(&config.env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    match timeout_at(deadline, command.output()).await {
        Ok(Ok(output)) => Ok(output),
        Ok(Err(error)) => Err(EngineError::down(format!(
            "cannot run the login shell {}: {error}",
            config.login_shell.display()
        ))),
        Err(_) => Err(EngineError::down(format!("starting the engine took longer than {limit:?}"))),
    }
}

#[cfg(unix)]
fn first_line(said: &str) -> &str {
    said.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("no message")
}

/// Whether a failed start says that the login shell did not find the
/// program: the program is the bare name `hc`, the shell ended with 127
/// (sh, bash and zsh end an `exec` of an unknown command so; fish is not
/// tested here), and what it said names the program (an engine that is
/// found and fails with 127 on its own is not this).
#[cfg(unix)]
fn login_shell_did_not_find(config: &EngineConfig, code: Option<i32>, said: &str) -> bool {
    config.program == Path::new(PROGRAM) && code == Some(127) && said.contains(PROGRAM)
}

/// The folder the engine is installed into, when the home is known.
#[cfg(unix)]
fn install_folder(config: &EngineConfig) -> Option<PathBuf> {
    config.env.get("HOME").filter(|home| !home.is_empty()).map(|home| install_dir(Path::new(home)))
}

/// The engine program in that folder, if one is there: `hc`, else
/// `herdr-core`, a file that may be run.
#[cfg(unix)]
fn installed_program(config: &EngineConfig) -> Option<PathBuf> {
    let folder = install_folder(config)?;
    INSTALLED_PROGRAMS.iter().map(|name| folder.join(name)).find(|path| is_program(path))
}

#[cfg(unix)]
fn is_program(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(unix)]
async fn answers(socket: &Path) -> bool {
    UnixStream::connect(socket).await.is_ok()
}

/// The line the login shell runs: the engine program, quoted, with its
/// documented `server start` command. `exec` and single quotes read the same
/// in sh, bash, zsh and fish.
#[cfg(unix)]
fn start_line(program: &Path) -> String {
    format!("exec '{}' server start", program.display().to_string().replace('\'', "'\\''"))
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;

    #[test]
    fn the_start_line_quotes_the_program() {
        assert_eq!(start_line(Path::new("hc")), "exec 'hc' server start");
        assert_eq!(
            start_line(Path::new("/Users/some one/it's here/hc")),
            "exec '/Users/some one/it'\\''s here/hc' server start"
        );
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use crate::config::EngineStart;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    /// Starting the engine stays unsupported on Windows (decision 0100): how it is started there
    /// is decided in a later plan. Whatever the configuration says, nothing is run and nothing is
    /// connected to.
    #[tokio::test]
    async fn starting_the_engine_is_not_supported_on_windows() {
        for start in [EngineStart::Own, EngineStart::External] {
            let config = EngineConfig {
                socket: PathBuf::from(r"\\.\pipe\herdr-core-*-default.sock"),
                program: PathBuf::from("herdr-core"),
                login_shell: PathBuf::from("cmd"),
                env: BTreeMap::new(),
                start,
            };
            let error = ensure_running(&config, Duration::from_secs(1)).await.unwrap_err();
            assert!(matches!(error, EngineError::Unsupported { .. }), "{error}");
        }
    }
}
