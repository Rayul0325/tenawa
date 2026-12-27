//! Starting a stopped engine: the `engine_start: self` path.
//!
//! This is the only place in tenawa that may start an engine, and only the
//! service calls it. Nothing anywhere stops or restarts one.
//!
//! On Unix the engine is started through the person's login shell. Windows has none: there the
//! program `herdr-core.exe` is found in the absolute folders of `PATH`, else in the folder of the engine's own
//! installer ([`crate::config::find_windows_engine`]), and run directly, without a window, and what is waited for is
//! the engine's pipe passing the rule that says it is the engine of this account
//! ([`crate::pipe_trust`]). The Windows part ran on throwaway Windows computers of GitHub (the check job of the
//! public repository, never a person's computer, with a test guard program standing under the name
//! `herdr-core.exe`): runs 50213799200 and 50223389444 showed the engine started, its pipe the account's,
//! and the engine still answering after the process that started it ended, after CTRL+BREAK was sent to that
//! starting process (not to the engine), and after the service ended with CTRL+BREAK. Not seen: the engine going on when a window is closed, at
//! logoff or shutdown, or when the start was made in an SSH session; the environment that the engine needs.

use crate::config::EngineConfig;
#[cfg(unix)]
use crate::config::EngineStart;
#[cfg(windows)]
use crate::config::{WINDOWS_PROGRAM, find_windows_engine, is_windows_absolute};
use crate::error::EngineError;
#[cfg(windows)]
use crate::pipe_trust::refusal_in_words;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
#[cfg(unix)]
use tenawa_core::engine::{INSTALL_DIR_SHOWN, INSTALLED_PROGRAMS, PROGRAM, PROGRAM_BINARY, install_dir};
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::time::{Instant, sleep, timeout_at};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

/// How often the socket (or the pipe) is tried while a started engine comes up.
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
///
/// On Windows (no login shell): the pipe is looked at first (it passes the rule that says it is the engine of
/// this account: `AlreadyRunning`, and nothing is run). A pipe that holds the engine's name and does not pass
/// the rule (or that this account may not open, or that more than one pipe fits) is a failed start, said in
/// words that name no pipe, and nothing is sent to it, before the engine is run or after; this holds for
/// every choice of `engine_start` (nothing is run either way). With no pipe, a choice other than `self` is
/// `Down`. Else `herdr-core.exe` is found in the absolute folders of the `PATH` in `config.env`, else in
/// `%LOCALAPPDATA%\Programs\herdr-core` ([`crate::config::find_windows_engine`]), and run by its
/// absolute path as `server start`, without a shell and without a window, with exactly `config.env` as its
/// environment, and then the pipe is waited for until it passes the rule. All of it, the looks, the search,
/// the start and the wait, is inside the one `limit` (the one wait that cannot be cut, the search of the
/// folders of `PATH` for a file, is not a wait for anything outside this computer).
#[cfg(windows)]
pub async fn ensure_running(config: &EngineConfig, limit: Duration) -> Result<StartOutcome, EngineError> {
    use crate::pipe::look;
    use crate::pipe_trust::{BeforeStart, PipeLook, before_start};
    let deadline = Instant::now() + limit;
    // Nothing is run while a pipe holds the engine's name that is not the engine of this account: the
    // engine's own start also connects to that name (decision 0099, question 7), so what it would say
    // to a pipe that is not this account's engine is not known.
    match before_start(&look(&config.socket), config.start) {
        BeforeStart::AlreadyRunning => return Ok(StartOutcome::AlreadyRunning),
        BeforeStart::Refuse(said) => return Err(EngineError::down(said)),
        BeforeStart::Start => {}
    }
    let found = find_windows_engine(&config.env, is_windows_absolute, |file| file.is_file());
    let Some(program) = found else {
        return Err(EngineError::down(format!(
            "the engine program `{WINDOWS_PROGRAM}` was not found on PATH or in {} (only folders given by their full path are looked in; nothing was started)",
            tenawa_core::engine::WINDOWS_INSTALL_DIR_SHOWN
        )));
    };
    let said = run_server_start(config, &program, deadline, limit).await?;
    loop {
        match look(&config.socket) {
            PipeLook::Trusted => return Ok(StartOutcome::Started),
            PipeLook::Refused(refusal) => {
                return Err(EngineError::down(format!(
                    "the engine was started but its pipe cannot be used (nothing was sent to it): {}",
                    refusal_in_words(&refusal)
                )));
            }
            PipeLook::Absent | PipeLook::Busy => {}
        }
        if Instant::now() >= deadline {
            return Err(EngineError::down(format!(
                "the engine was started ({}) but its pipe never appeared and passed the check",
                if said.is_empty() { "it said nothing" } else { first_line(&said) }
            )));
        }
        sleep(POLL).await;
    }
}

/// How long what the start command said is waited for once it has ended (it is a line).
#[cfg(windows)]
const SAID_WAIT: Duration = Duration::from_secs(1);
/// How much of what it said is kept.
#[cfg(any(windows, test))]
const SAID_MAX: usize = 4096;

/// What a start command said on its error output, read by a thread of its own that owns the handle: the
/// chunks arrive through the channel, which is closed when the output ends. The read of a pipe on Windows
/// is a blocking call that cannot be cancelled, and a blocking call of the runtime's pool would keep the
/// runtime from shutting down; a thread that is not the runtime's may stay blocked (when an engine holds the
/// end of the pipe it stays until that engine lets go) and holds nobody up. Past [`SAID_MAX`] bytes what is
/// read is thrown away, so that the command is never stopped by a full pipe.
#[cfg(any(windows, test))]
fn read_what_is_said(
    mut output: impl std::io::Read + Send + 'static,
) -> tokio::sync::mpsc::UnboundedReceiver<Vec<u8>> {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let _ = std::thread::Builder::new().name("engine-start-output".to_string()).spawn(move || {
        let mut chunk = [0u8; 512];
        let mut kept = 0usize;
        loop {
            match output.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if kept < SAID_MAX {
                        let take = read.min(SAID_MAX - kept);
                        kept += take;
                        if sender.send(chunk[..take].to_vec()).is_err() {
                            // Nobody reads any more; the output is still drained so that the command never blocks.
                            kept = SAID_MAX;
                        }
                    }
                }
            }
        }
    });
    receiver
}

/// What has come through the channel of [`read_what_is_said`] until it is closed (the output ended) or `until`,
/// whichever is first (what is already in the channel is taken even when `until` has passed: the wait polls
/// the channel before it looks at the clock), at most [`SAID_MAX`] bytes, which the reader sees to.
#[cfg(any(windows, test))]
async fn collect_what_is_said(
    receiver: &mut tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    until: Instant,
) -> Vec<u8> {
    let mut said = Vec::new();
    let _ = timeout_at(until, async {
        while let Some(chunk) = receiver.recv().await {
            said.extend_from_slice(&chunk);
        }
    })
    .await;
    said
}

/// `<program> server start`, run directly (no shell) without a window, until it ends or `deadline`:
/// what it said on its error output. A start that does not end in time is ended with the command (the
/// engine it began is not: nothing ever ends an engine); one that ends with a failure is a failed start.
#[cfg(windows)]
async fn run_server_start(
    config: &EngineConfig,
    program: &std::path::Path,
    deadline: Instant,
    limit: Duration,
) -> Result<String, EngineError> {
    let mut command = Command::new(program);
    command
        .arg("server")
        .arg("start")
        .env_clear()
        .envs(&config.env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|error| {
        EngineError::down(format!("cannot run the engine program {}: {error}", program.display()))
    })?;
    // The output is read from the start, by a thread that owns the handle (see `read_what_is_said`).
    let mut said_so_far = child
        .stderr
        .take()
        .and_then(|stderr| stderr.into_owned_handle().ok())
        .map(|handle| read_what_is_said(std::fs::File::from(handle)));
    let status = match timeout_at(deadline, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(error)) => {
            return Err(EngineError::down(format!("waiting for the engine program to end failed: {error}")));
        }
        Err(_) => return Err(EngineError::down(format!("starting the engine took longer than {limit:?}"))),
    };
    // What it said is a line. The engine it started may hold the end of the pipe (the output would then never
    // end), so the wait for the end is bounded by time (and by the deadline), and what has come is kept.
    let said = match said_so_far.as_mut() {
        Some(receiver) => collect_what_is_said(receiver, deadline.min(Instant::now() + SAID_WAIT)).await,
        None => Vec::new(),
    };
    let said = String::from_utf8_lossy(&said).into_owned();
    if !status.success() {
        return Err(EngineError::down(format!("the engine did not start ({status}): {}", first_line(&said))));
    }
    Ok(said)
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

#[cfg(test)]
mod said_tests {
    use super::*;
    use std::io::Read;
    use std::sync::mpsc;

    /// An output that says `first` and then blocks until it is told to end (a handle that an engine holds open).
    struct Held {
        first: Option<Vec<u8>>,
        end: mpsc::Receiver<()>,
    }

    impl Read for Held {
        fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
            if let Some(first) = self.first.take() {
                into[..first.len()].copy_from_slice(&first);
                return Ok(first.len());
            }
            let _ = self.end.recv();
            Ok(0)
        }
    }

    #[test]
    fn an_output_that_ends_is_read_whole_and_one_that_does_not_is_not_waited_for_longer_than_the_limit() {
        let runtime =
            tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        // It ends: everything is there.
        let said = runtime.block_on(async {
            let mut receiver = read_what_is_said(std::io::Cursor::new(b"line one\nline two\n".to_vec()));
            collect_what_is_said(&mut receiver, Instant::now() + Duration::from_secs(5)).await
        });
        assert_eq!(said, b"line one\nline two\n");
        // It never ends (the handle stays open): what has come is returned at the limit, and not a moment later.
        let (end_sender, end) = mpsc::channel();
        let began = std::time::Instant::now();
        let said = runtime.block_on(async {
            let mut receiver = read_what_is_said(Held { first: Some(b"it started".to_vec()), end });
            collect_what_is_said(&mut receiver, Instant::now() + Duration::from_millis(300)).await
        });
        assert_eq!(said, b"it started");
        assert!(began.elapsed() < Duration::from_secs(3), "{:?}", began.elapsed());
        // The read that is still blocked holds nobody up: the runtime shuts down at once.
        let shutting = std::time::Instant::now();
        drop(runtime);
        assert!(shutting.elapsed() < Duration::from_secs(3), "{:?}", shutting.elapsed());
        drop(end_sender);
    }

    /// An output of `total` bytes that counts what has been read of it.
    struct Counted {
        left: usize,
        read: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Read for Counted {
        fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
            let take = self.left.min(into.len()).min(300);
            into[..take].fill(b'x');
            self.left -= take;
            self.read.fetch_add(take, std::sync::atomic::Ordering::SeqCst);
            Ok(take)
        }
    }

    #[test]
    fn what_is_said_is_cut_at_the_size_and_the_rest_is_read_and_thrown_away() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let read = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let total = SAID_MAX * 3 + 7;
        let said = runtime.block_on(async {
            let mut receiver = read_what_is_said(Counted { left: total, read: read.clone() });
            collect_what_is_said(&mut receiver, Instant::now() + Duration::from_secs(5)).await
        });
        assert_eq!(said.len(), SAID_MAX);
        // All of it was read (the command is never stopped by a full pipe), though only the size was kept.
        for _ in 0..100 {
            if read.load(std::sync::atomic::Ordering::SeqCst) == total {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(read.load(std::sync::atomic::Ordering::SeqCst), total);
    }

    #[test]
    fn what_is_already_there_is_taken_when_the_limit_has_passed() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let said = runtime.block_on(async {
            let mut receiver = read_what_is_said(std::io::Cursor::new(b"late".to_vec()));
            tokio::time::sleep(Duration::from_millis(200)).await;
            collect_what_is_said(&mut receiver, Instant::now()).await
        });
        assert_eq!(said, b"late");
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use crate::config::{EngineStart, WINDOWS_PROGRAM};
    use std::collections::BTreeMap;

    /// A configuration whose pipe is of a session that no engine has, with `env` for the engine.
    fn config(start: EngineStart, env: &[(&str, &str)]) -> EngineConfig {
        let session = format!("tnwunit{}", std::process::id());
        let mut whole: BTreeMap<String, String> =
            env.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect();
        whole.insert("HC_SESSION".to_string(), session);
        EngineConfig::for_windows(&whole, start)
    }

    /// With the choice `external` nothing is started, and the error says why. (A pipe of this session is
    /// not there, so nothing answers.)
    #[tokio::test]
    async fn an_engine_that_is_somebody_elses_to_start_is_not_started() {
        // A folder that would hold the program does not matter: nothing is looked for.
        let error =
            ensure_running(&config(EngineStart::External, &[]), Duration::from_secs(2)).await.unwrap_err();
        assert!(error.is_down() && error.to_string().contains("`engine_start` is `external`"), "{error}");
    }

    /// Without the program in an absolute folder of `PATH` the start is not made, and the error names the
    /// program and `PATH`.
    #[tokio::test]
    async fn no_program_on_the_path_is_a_clear_error_and_starts_nothing() {
        for env in [&[][..], &[("Path", ""), ("Pathext", ".EXE")][..], &[("Path", "bin;.")][..]] {
            let error =
                ensure_running(&config(EngineStart::Own, env), Duration::from_secs(2)).await.unwrap_err();
            let said = error.to_string();
            assert!(
                error.is_down() && said.contains(&format!("`{WINDOWS_PROGRAM}` was not found on PATH")),
                "{said}"
            );
        }
    }
}

/// The start of Windows looks in the folder of the engine's installer when no folder of `PATH` holds the
/// program (decision 0121). The file there is a text, no program: the start fails on it, and by failing on it
/// says that it was found. Nothing is run.
#[cfg(all(test, windows))]
mod official_folder {
    use super::*;
    use crate::config::{EngineConfig, EngineStart};

    #[tokio::test]
    async fn an_engine_that_is_only_in_the_installers_folder_is_the_one_started() {
        let root = std::env::temp_dir().join(format!("tnw-official-{}", std::process::id()));
        let folder = tenawa_core::engine::windows_install_dir(&root);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(WINDOWS_PROGRAM), "not a program").unwrap();
        let env = [("LOCALAPPDATA".to_string(), root.display().to_string())].into();
        let mut config = EngineConfig::for_windows(&env, EngineStart::Own);
        config.socket =
            std::path::PathBuf::from(format!(r"\\.\pipe\tnw-official-none-{}", std::process::id()));
        let error = ensure_running(&config, std::time::Duration::from_secs(10)).await.unwrap_err();
        let said = error.to_string();
        let _ = std::fs::remove_dir_all(&root);
        assert!(said.contains("cannot run the engine program"), "{said}");
        assert!(said.contains("herdr-core"), "{said}");
    }
}
