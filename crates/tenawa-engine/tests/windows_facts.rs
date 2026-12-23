#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stdout)]
//! What the engine's Windows build does on its writing side (decision 0115). These tests ASK; they do not demand an
//! answer. Each prints, for every fact it asks about, exactly one line `WINFACT-<NAME>=<value>` and passes whatever
//! the value is: an engine that does not do something is a fact, not a failure. A test fails only when it cannot
//! print its line (the space did not start, the test itself broke). The names are the table [`FACTS`], which the
//! counting step of the Windows job reads from this file and `xtask/tests/dist.rs` checks.
//!
//! Every test talks only to the engine of a test space of its own, and every terminal gets that space's environment
//! and a folder of it. What is started is a fixed program (`cmd.exe`, `powershell.exe`, `pwsh.exe`, `ping`, `git
//! --version`) or a copy of the rig helper or a `.cmd` file that the test writes into the space. PowerShell is told
//! not to save its history (whether its history file would stay inside the space was not checked).
//!
//! The log of the job is public. A value is made of fixed words (`seen`, `not-seen`, `refused <error word>`,
//! `unknown <step>`, `exact`, `differs`, `injected`, `not-injected`, `cwd`, `path`), of numbers, of the engine's
//! method names, of the NAMES of environment variables, and of the names of the stand-in programs. Nothing that a
//! screen, an error text or a path holds is printed, and the text of a test that fails goes through the hiding of
//! `tenawa_testkit::scrub` (put in first, by [`Bench::start`]).
//!
//! The facts of one test share [`TEST_LIMIT`] from the moment its engine runs, so that no test can take longer than the
//! 3.5 minutes the time limit of the job weighs it at; a fact that did not come in time is `unknown limit`.
//!
//! The tests are `#[ignore]`d so that the step that runs every test of this crate does not run them a second time:
//! the fact step of the Windows job runs them, once, with `--ignored`.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use tenawa_engine::{
    Change, ChangeStream, Engine, EngineError, EngineExt, RunRequest, SendOptions, SocketEngine,
    SubscribeOptions, WaitOptions,
};
use tenawa_testkit::EngineSpace;
use tenawa_testkit::guard::find_helper_above;
use tenawa_testkit::rig::{self, lowered};
use tenawa_testkit::scrub::hide_panics_from_the_public_log;

/// Every fact these tests ask about: one line of the log each.
const FACTS: [&str; 28] = [
    "METHODS",
    "SEND-CMD",
    "SEND-PS51",
    "SEND-PWSH",
    "SEND-UNICODE",
    "KEYS",
    "INTERRUPT",
    "KILL-LEFT",
    "RM",
    "RUN-BARE-EXE",
    "RUN-BARE-CMD",
    "RUN-FULL-EXE",
    "CMD-CWD-FIRST",
    "CMD-CWD-GUARD",
    "ARGV-EXE",
    "ARGV-CMD",
    "ROW-CMD-NODE",
    "WAIT",
    "LABEL",
    "SUBSCRIBE",
    "EXEC",
    "EXEC-CWD",
    "TERMINAL-ENV",
    "STATUS",
    // Not asked here and not of the engine: the port test of `tenawa/tests/windows_serve.rs` says these four.
    "PORT-WILDCARD",
    "PORT-WILDCARD-LOOPBACK",
    "PORT-WILDCARD-PLAIN",
    "PORT-WILDCARD-PLAIN-LOOPBACK",
];

/// How long a program has to show what it shows, or to write its file.
const PATIENCE: Duration = Duration::from_secs(15);
/// How long a shell has to show its prompt (the first PowerShell of a fresh profile is slow).
const PROMPT: Duration = Duration::from_secs(40);
/// The switch that keeps a command prompt from running the `AutoRun` of the registry.
const NO_AUTORUN: &str = "/d";

/// Watch the process `pid` when it runs `program` and is not older than `floor`. The temporary folder of a runner
/// can be written with a short name, and a process can name its program with the long one: both are tried.
fn watch(pid: u32, program: &Path, floor: u64) -> Option<lowered::Watched> {
    lowered::Watched::open(pid, program, floor).ok().or_else(|| {
        let long = std::fs::canonicalize(program).ok()?.display().to_string();
        let long = long.strip_prefix(r"\\?\").unwrap_or(&long);
        lowered::Watched::open(pid, Path::new(long), floor).ok()
    })
}

/// How long the facts of one test may take together, from the moment its engine runs.
const TEST_LIMIT: Duration = Duration::from_secs(150);
/// What a fact is that did not come within [`TEST_LIMIT`].
const TOO_LATE: &str = "unknown limit";

/// The one line of a fact.
fn say(name: &str, value: &str) {
    assert!(FACTS.contains(&name), "a fact name that is not in the table");
    println!("WINFACT-{name}={value}");
}

/// The engine's word for why it did not do something: its own `kind` when that is a plain word, else a fixed one.
fn word(error: &EngineError) -> String {
    match error {
        EngineError::Refused(refusal) => refusal
            .kind
            .as_deref()
            .filter(|kind| {
                !kind.is_empty()
                    && kind.len() <= 40
                    && kind
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
            })
            .unwrap_or("other")
            .to_string(),
        EngineError::Down { .. } => "engine_down".to_string(),
        EngineError::Timeout { .. } => "timeout".to_string(),
        EngineError::Protocol(_) => "protocol".to_string(),
        _ => "other".to_string(),
    }
}

fn refused(error: &EngineError) -> String {
    format!("refused {}", word(error))
}

/// The path of a program of the system folder.
fn system(program: &str) -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    format!(r"{root}\System32\{program}")
}

fn text_of(path: &Path) -> String {
    path.display().to_string()
}

/// What a program wrote with the `args` word of the rig helper.
struct Told {
    /// The program's own path.
    exe: PathBuf,
    /// Whether `NoDefaultCurrentDirectoryInExePath` was set for it.
    guarded: bool,
    /// The words it was given.
    words: Vec<String>,
}

impl Told {
    /// The name of the folder the program that ran is in.
    fn folder(&self) -> Option<String> {
        self.exe.parent()?.file_name().map(|name| name.to_string_lossy().to_ascii_lowercase())
    }
}

fn unhex(text: &str) -> String {
    let bytes: Vec<u8> = (0..text.len() / 2)
        .filter_map(|at| u8::from_str_radix(text.get(at * 2..at * 2 + 2)?, 16).ok())
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The file of an `args` program, waited for.
async fn told(file: &Path, limit: Duration) -> Option<Told> {
    let deadline = Instant::now() + limit;
    loop {
        if let Ok(text) = std::fs::read_to_string(file) {
            let mut told = Told { exe: PathBuf::new(), guarded: false, words: Vec::new() };
            for line in text.lines() {
                if let Some(exe) = line.strip_prefix("exe=") {
                    told.exe = PathBuf::from(unhex(exe));
                } else if let Some(guard) = line.strip_prefix("guard=") {
                    told.guarded = guard == "1";
                } else if let Some(word) = line.strip_prefix("arg=") {
                    told.words.push(unhex(word));
                }
            }
            return Some(told);
        }
        if Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A test space with its engine, a client of it, a folder first on the engine's `PATH` and a folder to work in.
struct Bench {
    space: EngineSpace,
    engine: SocketEngine,
    /// The folder named `path-first`, first on `PATH`.
    first: PathBuf,
    work: PathBuf,
    /// When the time of this test's facts is up.
    until: tokio::time::Instant,
}

impl Bench {
    fn start() -> Bench {
        hide_panics_from_the_public_log();
        let failed = |what: &str, error: &dyn std::fmt::Display| -> ! { panic!("{what}: {error}") };
        let mut space = EngineSpace::new().unwrap_or_else(|error| failed("no engine space", &error));
        let first = space.folder_first_on_path().unwrap_or_else(|error| failed("no folder on PATH", &error));
        space.start_engine().unwrap_or_else(|error| failed("the engine of the space did not start", &error));
        let work = space.root().join("work");
        std::fs::create_dir_all(&work).unwrap_or_else(|error| failed("no folder to work in", &error));
        let engine = SocketEngine::new(space.socket_path())
            .with_connect_timeout(Duration::from_secs(10))
            .with_call_timeout(Duration::from_secs(30));
        let until = tokio::time::Instant::now() + TEST_LIMIT;
        Bench { space, engine, first, work, until }
    }

    /// The answer of `asked`, or `None` when the time of the test's facts is up.
    async fn in_time<T>(&self, asked: impl std::future::Future<Output = T>) -> Option<T> {
        tokio::time::timeout_at(self.until, asked).await.ok()
    }

    /// Ask one fact within the time of the test, and say it.
    async fn fact(&self, name: &str, asked: impl std::future::Future<Output = String>) {
        let value = self.in_time(asked).await.unwrap_or_else(|| TOO_LATE.to_string());
        say(name, &value);
    }

    /// A folder of the space to work in.
    fn folder(&self, name: &str) -> PathBuf {
        let folder = self.work.join(name);
        std::fs::create_dir_all(&folder).expect("a folder of the space");
        folder
    }

    /// A copy of the rig helper under `name` in `folder`.
    fn stand_in(&self, folder: &Path, name: &str) -> PathBuf {
        let program = std::env::current_exe().expect("the test program");
        let helper = find_helper_above(&program).expect("the rig helper was built");
        let copy = folder.join(name);
        std::fs::copy(helper, &copy).expect("a copy of the rig helper in the space");
        copy
    }

    /// A `.cmd` file of these lines.
    fn script(folder: &Path, name: &str, lines: &[&str]) -> PathBuf {
        let file = folder.join(name);
        let mut text = String::from("@echo off\r\n");
        for line in lines {
            text.push_str(line);
            text.push_str("\r\n");
        }
        std::fs::write(&file, text).expect("a script in the space");
        file
    }

    /// A terminal of the space: its environment, a folder of it, a wide screen.
    fn request<S: Into<String>>(&self, argv: impl IntoIterator<Item = S>) -> RunRequest {
        let mut request = RunRequest::new(argv);
        request.env = self.space.terminal_env();
        request.cwd = Some(text_of(&self.work));
        request.size = Some((200, 50));
        request.no_parent = true;
        request
    }

    /// Start a terminal; its address, or why the engine refused.
    async fn run(&self, request: &RunRequest) -> Result<String, EngineError> {
        Ok(self.engine.run(request).await?.address.clone())
    }

    /// An interactive command prompt that has shown its prompt.
    async fn prompt_of(&self, argv: Vec<String>) -> Result<String, String> {
        let address = self.run(&self.request(argv)).await.map_err(|_| "unknown start".to_string())?;
        if self.screen_shows(&address, PROMPT, |screen| screen.contains('>')).await {
            Ok(address)
        } else {
            Err("unknown prompt".to_string())
        }
    }

    async fn command_prompt(&self) -> Result<String, String> {
        self.prompt_of(vec![system("cmd.exe"), NO_AUTORUN.to_string()]).await
    }

    /// Whether the screen of the terminal comes to satisfy `shows` within `limit`.
    async fn screen_shows(&self, address: &str, limit: Duration, shows: impl Fn(&str) -> bool) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            if let Ok(screen) = self.engine.read(address, 0).await
                && shows(&screen.text)
            {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// End a terminal the test started, whatever the engine says to that.
    async fn end(&self, address: &str) {
        let _ = self.engine.kill(address).await;
    }
}

/// The names of the engine's methods, as `hello` gives them.
async fn methods(bench: &Bench) -> String {
    match bench.engine.hello().await {
        Ok(hello) => {
            let mut names: Vec<&str> = hello
                .methods
                .iter()
                .map(String::as_str)
                .filter(|name| {
                    name.len() <= 64
                        && name.bytes().all(|byte| {
                            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'.' || byte == b'_'
                        })
                })
                .collect();
            names.sort_unstable();
            names.dedup();
            names.join(",")
        }
        Err(error) => refused(&error),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn the_methods_of_the_engine_are_named() {
    let bench = Bench::start();
    bench.fact("METHODS", methods(&bench)).await;
}

/// Type a sum into the shell that `argv` starts and look for its result on a line of its own.
async fn sum_into(bench: &Bench, argv: Vec<String>, sum: &str) -> String {
    if !Path::new(&argv[0]).is_file() {
        return "unknown program".to_string();
    }
    let address = match bench.prompt_of(argv).await {
        Ok(address) => address,
        Err(value) => return value,
    };
    let value = match bench.engine.send(&address, sum, &SendOptions::default()).await {
        Err(error) => refused(&error),
        Ok(_) => {
            // The result has a line of its own, or the next prompt follows it on the same line. The line that was
            // typed starts with the prompt.
            let shown = |screen: &str| {
                screen
                    .lines()
                    .map(str::trim)
                    .any(|line| line == "42" || line.starts_with("42") && line.contains(":\\"))
            };
            if bench.screen_shows(&address, PATIENCE, shown).await { "seen" } else { "not-seen" }.to_string()
        }
    };
    bench.end(&address).await;
    value
}

/// The arguments of a PowerShell that keeps no history (its line editor stays as it is).
fn power_shell(program: String) -> Vec<String> {
    let quiet = "Set-PSReadLineOption -HistorySaveStyle SaveNothing -ErrorAction SilentlyContinue";
    [program.as_str(), "-NoLogo", "-NoProfile", "-NoExit", "-Command", quiet].map(str::to_string).to_vec()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn text_sent_into_a_command_prompt_is_run() {
    let bench = Bench::start();
    let cmd = vec![system("cmd.exe"), NO_AUTORUN.to_string()];
    bench.fact("SEND-CMD", sum_into(&bench, cmd, "set /a 6*7")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn text_sent_into_windows_power_shell_is_run() {
    let bench = Bench::start();
    let shell = power_shell(system(r"WindowsPowerShell\v1.0\powershell.exe"));
    bench.fact("SEND-PS51", sum_into(&bench, shell, "6*7")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn text_sent_into_power_shell_seven_is_run() {
    let bench = Bench::start();
    let programs = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
    let shell = power_shell(format!(r"{programs}\PowerShell\7\pwsh.exe"));
    bench.fact("SEND-PWSH", sum_into(&bench, shell, "6*7")).await;
}

/// What a line with Korean letters and an emoji comes back as.
async fn unicode_back(bench: &Bench) -> String {
    let address = match bench.command_prompt().await {
        Ok(address) => address,
        Err(value) => return value,
    };
    let wanted = "uni-한글-🙂-end";
    let value = match bench.engine.send(&address, &format!("echo {wanted}"), &SendOptions::default()).await {
        Err(error) => refused(&error),
        Ok(_) => {
            // The line the command printed starts with the word; the line that was typed starts with the prompt.
            let printed = |screen: &str| {
                screen.lines().map(str::trim).find(|line| line.starts_with("uni-")).map(str::to_string)
            };
            let complete = |screen: &str| printed(screen).is_some_and(|line| line.ends_with("-end"));
            if bench.screen_shows(&address, PATIENCE, complete).await {
                let line = bench.engine.read(&address, 0).await.ok().and_then(|screen| printed(&screen.text));
                match line.as_deref() {
                    Some(line) if line == wanted => "exact".to_string(),
                    Some(line) if line.replace(' ', "") == wanted => "differs spaces".to_string(),
                    Some(line) => {
                        let mut value = "differs".to_string();
                        if !line.contains("한글") {
                            value.push_str(" hangul");
                        }
                        if !line.contains('🙂') {
                            value.push_str(" emoji");
                        }
                        value
                    }
                    None => "unknown screen".to_string(),
                }
            } else {
                "not-seen".to_string()
            }
        }
    };
    bench.end(&address).await;
    value
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn letters_beyond_ascii_come_back_as_they_were_sent() {
    let bench = Bench::start();
    bench.fact("SEND-UNICODE", unicode_back(&bench)).await;
}

/// The key names tenawa sends (`deliver/press.rs`), each pressed once at a prompt.
async fn keys_taken(bench: &Bench) -> String {
    let address = match bench.command_prompt().await {
        Ok(address) => address,
        Err(value) => return value,
    };
    let mut not_taken = Vec::new();
    for key in ["enter", "ctrl+c", "up", "esc", "tab"] {
        if let Err(error) = bench.engine.keys(&address, &[key.to_string()]).await {
            not_taken.push(format!("{} {key}", refused(&error)));
        }
    }
    bench.end(&address).await;
    if not_taken.is_empty() { "seen".to_string() } else { not_taken.join(", ") }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn the_key_names_that_tenawa_sends_are_taken() {
    let bench = Bench::start();
    bench.fact("KEYS", keys_taken(&bench)).await;
}

/// Whether `terminal.interrupt` stops a running `ping` within ten seconds.
async fn interrupted(bench: &Bench) -> String {
    let begun = SystemTime::now();
    let request = bench.request([&system("cmd.exe"), NO_AUTORUN, "/k", "ping -n 60 127.0.0.1"]);
    let Ok(address) = bench.run(&request).await else {
        return "unknown start".to_string();
    };
    let deadline = Instant::now() + PATIENCE;
    let ping = loop {
        let pid = bench.engine.get(&address).await.ok().and_then(|terminal| {
            let front = terminal.foreground.as_ref()?;
            front.name.to_ascii_lowercase().starts_with("ping").then_some(front.pid)?
        });
        if let Some(pid) = pid.and_then(|pid| u32::try_from(pid).ok()) {
            break watch(pid, Path::new(&system("PING.EXE")), rig::creation_floor(begun));
        }
        if Instant::now() >= deadline {
            break None;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let value = match ping {
        None => "unknown pid".to_string(),
        Some(ping) => {
            let asked = Instant::now();
            let watch = Duration::from_secs(10);
            match bench.engine.interrupt(&address, Some(watch)).await {
                Err(error) => refused(&error),
                Ok(_) => {
                    let left = watch.saturating_sub(asked.elapsed()).max(Duration::from_millis(500));
                    if ping.has_ended(left) { "seen" } else { "not-seen" }.to_string()
                }
            }
        }
    };
    bench.end(&address).await;
    value
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn an_interrupt_stops_a_running_program() {
    let bench = Bench::start();
    bench.fact("INTERRUPT", interrupted(&bench)).await;
}

/// End a command prompt that runs a program with a child of its own: how many of those processes are left, and
/// whether the record of the ended terminal can be removed.
async fn killed_and_removed(bench: &Bench) -> (String, String) {
    let folder = bench.folder("kill");
    let helper = bench.stand_in(&folder, "tnwtree.exe");
    let file = folder.join("pids.txt");
    let stop = folder.join("pids.txt.stop");
    let begun = SystemTime::now();
    let request = bench.request([
        system("cmd.exe"),
        NO_AUTORUN.to_string(),
        "/c".to_string(),
        text_of(&helper),
        "spawn".to_string(),
        text_of(&file),
    ]);
    let Ok(terminal) = bench.engine.run(&request).await else {
        return ("unknown start".to_string(), "unknown start".to_string());
    };
    let address = terminal.address.clone();
    let deadline = Instant::now() + PATIENCE;
    let written = loop {
        if let Ok(text) = std::fs::read_to_string(&file) {
            break text.lines().filter_map(|line| line.trim().parse::<u32>().ok()).collect::<Vec<_>>();
        }
        if Instant::now() >= deadline {
            break Vec::new();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let floor = rig::creation_floor(begun);
    let mut watched: Vec<lowered::Watched> =
        written.iter().filter_map(|pid| watch(*pid, &helper, floor)).collect();
    let both = watched.len() == 2;
    // The command prompt itself, when the engine's process id for the terminal is its.
    if let Some(pid) = terminal.pid.and_then(|pid| u32::try_from(pid).ok())
        && let Some(prompt) = watch(pid, Path::new(&system("cmd.exe")), floor)
    {
        watched.push(prompt);
    }
    let (left, removed) = match bench.engine.kill(&address).await {
        Err(error) => (refused(&error), "unknown kill".to_string()),
        Ok(_) => {
            let deadline = Instant::now() + Duration::from_secs(10);
            let left = watched
                .iter()
                .filter(|process| !process.has_ended(deadline.saturating_duration_since(Instant::now())))
                .count();
            let left = if both { left.to_string() } else { "unknown pid".to_string() };
            let removed = match bench.engine.remove(&address).await {
                Err(error) => refused(&error),
                Ok(_) => match bench.engine.get(&address).await {
                    Err(error) if error.kind() == Some("not_found") => "seen".to_string(),
                    _ => "not-seen".to_string(),
                },
            };
            (left, removed)
        }
    };
    // Whatever is left ends itself when the stop file is there; nothing is ended by its number.
    std::fs::write(&stop, "").expect("the stop file in the space");
    for process in &watched {
        let _ = process.has_ended(Duration::from_secs(5));
    }
    bench.end(&address).await;
    (left, removed)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn a_killed_terminal_leaves_processes_or_not_and_its_record_is_removed() {
    let bench = Bench::start();
    let late = || (TOO_LATE.to_string(), TOO_LATE.to_string());
    let (left, removed) = bench.in_time(killed_and_removed(&bench)).await.unwrap_or_else(late);
    say("KILL-LEFT", &left);
    say("RM", &removed);
}

/// Start `argv` and look for `mark` on the screen.
async fn shows_after_start(bench: &Bench, argv: &[&str], mark: &str) -> String {
    match bench.run(&bench.request(argv.iter().copied())).await {
        Err(error) => refused(&error),
        Ok(address) => {
            let seen = bench.screen_shows(&address, PATIENCE, |screen| screen.contains(mark)).await;
            bench.end(&address).await;
            if seen { "seen" } else { "not-seen" }.to_string()
        }
    }
}

/// A bare name of a `.cmd` file that is in a folder of the engine's `PATH`.
async fn bare_script(bench: &Bench) -> String {
    Bench::script(&bench.first, "tnwbare.cmd", &["echo TNWBARE", "ping -n 8 127.0.0.1 >nul"]);
    // The control: a command prompt of the same engine finds it by that name, so the folder is on the path.
    let cmd = system("cmd.exe");
    if shows_after_start(bench, &[&cmd, NO_AUTORUN, "/c", "tnwbare"], "TNWBARE").await != "seen" {
        return "unknown path".to_string();
    }
    shows_after_start(bench, &["tnwbare"], "TNWBARE").await
}

/// The full path of a program.
async fn full_program(bench: &Bench) -> String {
    let folder = bench.folder("full");
    let program = bench.stand_in(&folder, "tnwfull.exe");
    let file = folder.join("told.txt");
    let request = bench.request([text_of(&program), "args".to_string(), text_of(&file)]);
    match bench.run(&request).await {
        Err(error) => refused(&error),
        Ok(address) => {
            let ran = told(&file, PATIENCE).await.is_some();
            bench.end(&address).await;
            if ran { "seen" } else { "not-seen" }.to_string()
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn programs_are_started_by_a_bare_name_and_by_a_full_path() {
    let bench = Bench::start();
    bench.fact("RUN-BARE-EXE", shows_after_start(&bench, &["ping", "-n", "8", "127.0.0.1"], "TTL=")).await;
    bench.fact("RUN-BARE-CMD", bare_script(&bench)).await;
    bench.fact("RUN-FULL-EXE", full_program(&bench)).await;
}

/// A `.cmd` file, started by its full path, calls `tnwnode` by name: the folder of the terminal and a folder of
/// `PATH` both hold a `tnwnode.exe`. Which one ran.
async fn which_ran(bench: &Bench, guard: bool) -> String {
    let cwd = bench.folder("cwd");
    let tools = bench.folder("tools");
    let which = if guard { "guarded" } else { "plain" };
    let file = tools.join(format!("{which}.txt"));
    let call = format!("tnwnode args \"{}\"", file.display());
    let script = Bench::script(&tools, &format!("{which}.cmd"), &[&call, "ping -n 8 127.0.0.1 >nul"]);
    let mut request = bench.request([text_of(&script)]);
    request.cwd = Some(text_of(&cwd));
    if guard {
        request.env.insert("NoDefaultCurrentDirectoryInExePath".to_string(), "1".to_string());
    }
    match bench.run(&request).await {
        Err(error) => refused(&error),
        Ok(address) => {
            let ran = told(&file, PATIENCE).await;
            bench.end(&address).await;
            match ran {
                Some(ran) if ran.folder().as_deref() == Some("cwd") && guard && !ran.guarded => {
                    "unknown env".to_string()
                }
                Some(ran) if ran.folder().as_deref() == Some("cwd") => "cwd".to_string(),
                Some(ran) if ran.folder().as_deref() == Some("path-first") => "path".to_string(),
                _ => "unknown stand-in".to_string(),
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn a_name_called_by_a_script_is_looked_for_in_the_folder_first_or_not() {
    let bench = Bench::start();
    bench.stand_in(&bench.folder("cwd"), "tnwnode.exe");
    bench.stand_in(&bench.first, "tnwnode.exe");
    bench.fact("CMD-CWD-FIRST", which_ran(&bench, false)).await;
    bench.fact("CMD-CWD-GUARD", which_ran(&bench, true)).await;
}

/// The arguments with what a command prompt could read in them. The names that could be run by one (`tnwnone`)
/// are of no program.
const SPECIAL: [(&str, &str); 6] = [
    ("space", "a b"),
    ("quote", "say \"hi\""),
    ("amp", "a&tnwnone"),
    ("percent", "%PATH%"),
    ("caret", "a^b"),
    ("pipe", "a|tnwnone"),
];

/// A stand-in that tells what it was given: the program itself, or a `.cmd` file that hands its arguments on the
/// way an installed package's does (`%*`). One run for one value, so that one value cannot spoil the others.
async fn arguments_back(bench: &Bench, script: bool) -> String {
    let folder = bench.folder(if script { "argv-cmd" } else { "argv-exe" });
    let program = bench.stand_in(&folder, "tnwargv.exe");
    let mut differs = Vec::new();
    for (label, value) in SPECIAL {
        let file = folder.join(format!("{label}.txt"));
        let argv = if script {
            let hand_on = format!("\"%~dp0tnwargv.exe\" args \"%~dp0{label}.txt\" %*");
            let script =
                Bench::script(&folder, &format!("{label}.cmd"), &[&hand_on, "ping -n 8 127.0.0.1 >nul"]);
            vec![text_of(&script), value.to_string()]
        } else {
            vec![text_of(&program), "args".to_string(), text_of(&file), value.to_string()]
        };
        match bench.run(&bench.request(argv)).await {
            Err(error) => return refused(&error),
            Ok(address) => {
                let got = told(&file, Duration::from_secs(8)).await;
                if got.is_none_or(|got| got.words != [value]) {
                    differs.push(label);
                }
                bench.end(&address).await;
            }
        }
    }
    if differs.is_empty() { "exact".to_string() } else { format!("differs {}", differs.join(",")) }
}

/// Whether an argument of a `.cmd` file can become a command. What the command would print (`TNWINJECTED`) is not
/// the text of the argument (`TNW^INJECTED`).
async fn injection(bench: &Bench) -> String {
    let folder = bench.folder("inject");
    bench.stand_in(&folder, "tnwargv.exe");
    let hand_on = "\"%~dp0tnwargv.exe\" args \"%~dp0told.txt\" %*";
    let script = Bench::script(&folder, "inject.cmd", &[hand_on, "echo TNWDONE", "ping -n 8 127.0.0.1 >nul"]);
    match bench.run(&bench.request([text_of(&script), "& echo TNW^INJECTED".to_string()])).await {
        Err(error) => refused(&error),
        Ok(address) => {
            let done = bench.screen_shows(&address, PATIENCE, |screen| screen.contains("TNWDONE")).await;
            let ran =
                bench.engine.read(&address, 100).await.map(|screen| screen.text.contains("TNWINJECTED"));
            bench.end(&address).await;
            match ran {
                Ok(true) => "injected".to_string(),
                Ok(false) if done => "not-injected".to_string(),
                _ => "unknown stand-in".to_string(),
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn the_arguments_of_a_program_and_of_a_script_arrive_as_they_were_given() {
    let bench = Bench::start();
    bench.fact("ARGV-EXE", arguments_back(&bench, false)).await;
    bench
        .fact("ARGV-CMD", async {
            format!("{} {}", arguments_back(&bench, true).await, injection(&bench).await)
        })
        .await;
}

/// A program name of this test, or `other`: nothing else of the runner is printed.
fn known_name(name: &str) -> String {
    let file = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let lower = file.to_ascii_lowercase();
    if ["cmd.exe", "cmd", "tnwnode.exe", "tnwnode", "conhost.exe", "openconsole.exe"]
        .contains(&lower.as_str())
    {
        file.to_string()
    } else {
        "other".to_string()
    }
}

/// What the engine says runs in a terminal when a `.cmd` file starts an interpreter with a script: the shape a
/// package manager's installed command has. `<name> <first argument's name> <seen|not-seen>`, the last word for the
/// script among the arguments.
async fn row_of_a_script(bench: &Bench) -> String {
    let folder = bench.folder("row");
    bench.stand_in(&folder, "tnwnode.exe");
    std::fs::write(folder.join("tnwscript.js"), "").expect("a script in the space");
    let script = Bench::script(&folder, "tnwagent.cmd", &["\"%~dp0tnwnode.exe\" \"%~dp0tnwscript.js\""]);
    let address = match bench.run(&bench.request([text_of(&script)])).await {
        Ok(address) => address,
        Err(error) => return refused(&error),
    };
    let deadline = Instant::now() + PATIENCE;
    let mut value = "not-seen".to_string();
    loop {
        let front = bench.engine.get(&address).await.ok().and_then(|terminal| terminal.foreground.clone());
        if let Some(front) = front {
            let name = known_name(&front.name);
            let first = front.argv.first().map_or_else(|| "none".to_string(), |word| known_name(word));
            let script = front.argv.iter().any(|word| word.to_ascii_lowercase().ends_with("tnwscript.js"));
            value = format!("{name} {first} {}", if script { "seen" } else { "not-seen" });
            // The command prompt that reads the file is there first: wait for what it starts.
            if !name.to_ascii_lowercase().starts_with("cmd") {
                break;
            }
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    std::fs::write(folder.join("tnwscript.js.stop"), "").expect("the stop file in the space");
    bench.end(&address).await;
    value
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn the_row_of_an_installed_script_names_a_program() {
    let bench = Bench::start();
    bench.fact("ROW-CMD-NODE", row_of_a_script(&bench)).await;
}

/// `terminal.wait` on a program that ends by itself.
async fn waited(bench: &Bench) -> String {
    let request = bench.request([&system("cmd.exe"), NO_AUTORUN, "/c", "ping -n 4 127.0.0.1 >nul"]);
    let Ok(address) = bench.run(&request).await else {
        return "unknown start".to_string();
    };
    let options = WaitOptions { limit: Some(Duration::from_secs(20)), output: None };
    let value = match bench.engine.wait(&address, &options).await {
        Err(error) => refused(&error),
        Ok(waited) => if waited.ended { "seen" } else { "not-seen" }.to_string(),
    };
    bench.end(&address).await;
    value
}

/// `terminal.label`, read back with `terminal.get`.
async fn labelled(bench: &Bench) -> String {
    let address = match bench.command_prompt().await {
        Ok(address) => address,
        Err(value) => return value,
    };
    let labels = BTreeMap::from([("tnw.fact".to_string(), "1".to_string())]);
    let value = match bench.engine.label(&address, &labels).await {
        Err(error) => refused(&error),
        Ok(_) => match bench.engine.get(&address).await {
            Err(error) => refused(&error),
            Ok(terminal) => {
                let held = terminal.labels.get("tnw.fact").map(String::as_str) == Some("1");
                if held { "seen" } else { "not-seen" }.to_string()
            }
        },
    };
    bench.end(&address).await;
    value
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn a_wait_ends_and_a_label_is_kept() {
    let bench = Bench::start();
    bench.fact("WAIT", waited(&bench)).await;
    bench.fact("LABEL", labelled(&bench)).await;
}

async fn next_change(changes: &mut ChangeStream, deadline: Instant) -> Option<Change> {
    let left = deadline.saturating_duration_since(Instant::now());
    tokio::time::timeout(left, changes.next()).await.ok().flatten()
}

/// Whether the subscription tells of a terminal that appears and ends.
async fn subscribed(bench: &Bench) -> String {
    let mut changes = bench.engine.subscribe(SubscribeOptions::default());
    match next_change(&mut changes, Instant::now() + PATIENCE).await {
        Some(Change::Snapshot { .. }) => {}
        Some(Change::Disconnected { error }) => return refused(&error),
        _ => return "unknown snapshot".to_string(),
    }
    let request = bench.request([&system("cmd.exe"), NO_AUTORUN, "/c", "ping -n 4 127.0.0.1 >nul"]);
    let Ok(address) = bench.run(&request).await else {
        return "unknown start".to_string();
    };
    let (mut created, mut finished) = (false, false);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !(created && finished) {
        match next_change(&mut changes, deadline).await {
            Some(Change::Event(event)) if event.terminal.as_deref() == Some(address.as_str()) => {
                created |= event.kind == "created";
                finished |= event.kind == "finished";
            }
            Some(Change::Disconnected { error }) => return refused(&error),
            Some(_) => {}
            None => break,
        }
    }
    bench.end(&address).await;
    match (created, finished) {
        (true, true) => "seen".to_string(),
        (false, true) => "not-seen created".to_string(),
        (true, false) => "not-seen finished".to_string(),
        (false, false) => "not-seen created,finished".to_string(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn a_subscription_tells_of_a_terminal_that_appears_and_ends() {
    let bench = Bench::start();
    bench.fact("SUBSCRIBE", subscribed(&bench)).await;
}

/// `machine.exec` in `folder`.
async fn exec(bench: &Bench, argv: &[&str], folder: &Path) -> Result<Value, EngineError> {
    let params = json!({"argv": argv, "cwd": text_of(folder), "timeout": 20.0});
    bench.engine.call("machine.exec", params, Some(Duration::from_secs(30))).await
}

/// `git --version` through `machine.exec`.
async fn git_version(bench: &Bench, cwd: &Path) -> String {
    match exec(bench, &["git", "--version"], cwd).await {
        Err(error) => refused(&error),
        Ok(answer) => {
            let ran = answer.get("code").and_then(Value::as_i64) == Some(0);
            if ran { "seen" } else { "not-seen" }.to_string()
        }
    }
}

/// A bare name through `machine.exec`, with a program of that name in the folder it runs in and in a folder of `PATH`.
async fn which_the_engine_ran(bench: &Bench, cwd: &Path) -> String {
    let file = bench.work.join("where.txt");
    match exec(bench, &["tnwwhere", "args", &text_of(&file)], cwd).await {
        Err(error) => refused(&error),
        Ok(_) => match told(&file, PATIENCE).await.and_then(|ran| ran.folder()).as_deref() {
            Some("cwd") => "cwd".to_string(),
            Some("path-first") => "path".to_string(),
            _ => "unknown stand-in".to_string(),
        },
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn a_short_program_is_run_and_a_bare_name_is_found_somewhere() {
    let bench = Bench::start();
    let cwd = bench.folder("cwd");
    bench.stand_in(&cwd, "tnwwhere.exe");
    bench.stand_in(&bench.first, "tnwwhere.exe");
    bench.fact("EXEC", git_version(&bench, &cwd)).await;
    bench.fact("EXEC-CWD", which_the_engine_ran(&bench, &cwd)).await;
}

/// The names (never a value) of the variables of the engine that a program of a terminal has.
async fn terminal_variables(bench: &Bench) -> String {
    let folder = bench.folder("env");
    let program = bench.stand_in(&folder, "tnwenv.exe");
    let file = folder.join("names.txt");
    // The stand-in of the engine program of the rig helper: it writes the names of its environment and ends.
    let mut request = bench.request([text_of(&program), "server".to_string(), "start".to_string()]);
    request.env.insert(rig::ENV_NAMES_FILE.to_string(), text_of(&file));
    let address = match bench.run(&request).await {
        Ok(address) => address,
        Err(error) => return refused(&error),
    };
    let deadline = Instant::now() + PATIENCE;
    let names = loop {
        if let Ok(text) = std::fs::read_to_string(&file)
            && text.ends_with('\n')
        {
            break Some(text);
        }
        if Instant::now() >= deadline {
            break None;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    bench.end(&address).await;
    let Some(names) = names else {
        return "unknown stand-in".to_string();
    };
    let ours: Vec<&str> = names
        .lines()
        .filter(|name| {
            name.to_ascii_uppercase().starts_with("HC_TERMINAL_")
                && name.len() <= 64
                && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        })
        .collect();
    if ours.is_empty() { "not-seen".to_string() } else { ours.join(",") }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn a_terminal_names_the_variables_the_engine_gives_it() {
    let bench = Bench::start();
    bench.fact("TERMINAL-ENV", terminal_variables(&bench)).await;
}

/// Whether a status signal written into a terminal changes the engine's status of it.
async fn status_taken(bench: &Bench) -> String {
    let folder = bench.folder("status");
    let program = bench.stand_in(&folder, "tnwstatus.exe");
    let stop = folder.join("stop");
    let request = bench.request([text_of(&program), "osc-status".to_string(), text_of(&stop)]);
    let address = match bench.run(&request).await {
        Ok(address) => address,
        Err(error) => return refused(&error),
    };
    let value = if bench.screen_shows(&address, PATIENCE, |screen| screen.contains("TNWSENT")).await {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let status = bench.engine.get(&address).await.ok().and_then(|terminal| terminal.status.clone());
            if status.is_some_and(|status| status.state == "working") {
                break "seen".to_string();
            }
            if Instant::now() >= deadline {
                break "not-seen".to_string();
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    } else {
        "unknown stand-in".to_string()
    };
    std::fs::write(&stop, "").expect("the stop file in the space");
    bench.end(&address).await;
    value
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run once by the fact step of the Windows job"]
async fn a_status_signal_changes_the_status_or_not() {
    let bench = Bench::start();
    bench.fact("STATUS", status_taken(&bench)).await;
}
