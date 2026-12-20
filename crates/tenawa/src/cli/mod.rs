//! The command line.
//!
//! `tenawa <command> ...` runs a command of the table ([`commands`]);
//! `tenawa <tool> --<key> <value> ...` runs one of the tools ([`tool`]).
//!
//! # Adding a command
//!
//! A command is a module with a `command()` function that returns a
//! [`CommandSpec`], and one line in [`commands`]. The spec names the
//! command, describes it in both languages, adds its arguments to a
//! `clap::Command` and runs it with the parsed arguments, the [`App`] (the
//! process, the folders, the language, the tool declarations, a client for
//! the inside channel) and the output handles ([`Out`]).
//!
//! # Preparing and removing
//!
//! `setup`, `capture on|off`, `address set` and `uninstall` are the
//! commands that change things outside tenawa's own folders: a shell
//! start-up file, an auto-start entry, a tunnel. They do it through
//! `tenawa-setup`, on the home folder and the `PATH` of the process they
//! were started in and nothing else ([`here`]).
//!
//! # Exit codes
//!
//! `0` success, `1` the command failed (for a tool: the answer is an error
//! object), `2` the command line itself was not understood.

pub mod address;
pub mod agents;
pub mod approve;
pub mod capture;
pub mod connect;
pub mod connections;
pub mod doctor;
mod here;
pub mod hide;
pub mod join;
pub mod keys;
mod local_time;
pub mod ls;
pub mod mcp;
mod said;
pub mod serve;
pub mod setup;
pub mod status;
pub mod tool;
pub mod uninstall;
pub mod window;

use crate::assemble::tool_set;
use crate::channel::Client;
use crate::lang::{Lang, Words, padded};
use crate::process::Process;
use clap::error::ErrorKind;
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::Value;
use std::future::Future;
use std::io::Write;
use tenawa_core::names::{Dirs, PROGRAM};
use tenawa_store::{Settings, load_settings};
use tenawa_tools::ToolSet;

/// The command succeeded.
pub const EXIT_OK: u8 = 0;
/// The command failed; for a tool, its answer is an error object.
pub const EXIT_FAILED: u8 = 1;
/// The command line was not understood.
pub const EXIT_USAGE: u8 = 2;

/// Where a command writes.
pub struct Out<'a> {
    /// Standard output: what was asked for.
    pub out: &'a mut dyn Write,
    /// Standard error: what went wrong, and remarks.
    pub err: &'a mut dyn Write,
}

impl Out<'_> {
    /// One line of what was asked for.
    pub fn say(&mut self, text: &str) {
        let _ = writeln!(self.out, "{text}");
    }

    /// Text that brings its own line breaks.
    pub fn write(&mut self, text: &str) {
        let _ = write!(self.out, "{text}");
        let _ = self.out.flush();
    }

    /// One line about what went wrong.
    pub fn complain(&mut self, text: &str) {
        let _ = writeln!(self.err, "{PROGRAM}: {text}");
    }

    /// A JSON value, readable, on standard output.
    pub fn json(&mut self, value: &Value) {
        let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
        self.say(&text);
    }
}

/// What every command works with.
pub struct App<'a> {
    pub process: &'a Process,
    /// tenawa's folders on this computer.
    pub dirs: Dirs,
    /// The settings, or why they cannot be used.
    pub settings: Result<Settings, String>,
    /// The language of text written for a person.
    pub lang: Lang,
    /// The tools, for their declarations.
    pub tools: ToolSet,
}

impl App<'_> {
    /// The client for the service of these folders.
    pub fn client(&self) -> Client {
        let client = Client::new(&self.dirs);
        match self.process.restart_wait {
            Some(wait) => client.waiting(wait),
            None => client,
        }
    }

    /// Run `work` to its end on a runtime of this command's own.
    pub fn block_on<T>(&self, work: impl Future<Output = T>) -> Result<T, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("the command could not set itself up: {error}"))?;
        let done = runtime.block_on(work);
        // A read of the keyboard or of standard input cannot be interrupted:
        // do not wait for it.
        runtime.shutdown_background();
        Ok(done)
    }

    /// The wording for the chosen language.
    pub fn pick<'t>(&self, en: &'t str, ko: &'t str) -> &'t str {
        self.lang.pick(en, ko)
    }
}

/// One command of the table.
pub struct CommandSpec {
    /// The word after `tenawa`.
    pub name: &'static str,
    /// One line for the help.
    pub about: Words,
    /// Left out of the help (it still runs).
    pub hidden: bool,
    /// Adds the command's own arguments.
    pub args: fn(clap::Command, Lang) -> clap::Command,
    /// Runs the command; the answer is its exit code.
    pub run: fn(&App<'_>, &ArgMatches, &mut Out<'_>) -> u8,
}

/// The command table. A new command is one more line here.
pub fn commands() -> Vec<CommandSpec> {
    vec![
        serve::command(),
        mcp::command(),
        ls::command(),
        window::attach_command(),
        window::run_command(),
        status::command(),
        doctor::command(),
        hide::hide_command(),
        hide::unhide_command(),
        agents::command(),
        capture::command(),
        approve::approve_command(),
        approve::deny_command(),
        approve::pending_command(),
        connect::command(),
        keys::command(),
        connections::command(),
        join::join_command(),
        join::leave_command(),
        setup::command(),
        address::command(),
        uninstall::command(),
    ]
}

/// The commands that change this computer (its folders, start-up files,
/// auto-start entry, engine) or open a terminal window, and the ones that
/// join the service to another computer: none of them can work on Windows yet,
/// and none of them may begin there (decision 0097). (`serve` is not among
/// them: the service runs on Windows, in the shape that only reads, decision
/// 0102.)
const NEEDS_UNIX: [&str; 8] = ["setup", "uninstall", "capture", "address", "join", "leave", "run", "attach"];

/// The commands that manage the outside entrance of the service (its
/// connections, their keys and the requests to log in or join): the service
/// of Windows has no outside entrance (decision 0102), so these would answer
/// that the service cannot be reached or does not know the operation, which is
/// not what is true. They are refused up front too.
const NO_OUTSIDE_ENTRANCE: [&str; 6] = ["approve", "deny", "pending", "connect", "keys", "connections"];

/// Why a command is refused on Windows before its first step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// It needs what only Unix has so far (`NEEDS_UNIX`).
    NeedsUnix,
    /// It is for the outside entrance, which the service of Windows does not have.
    NoOutsideEntrance,
    /// `tenawa mcp --channel`: the channel is fed by the meeting of the full service, which the service of
    /// Windows does not have.
    NoChannel,
}

/// Why the command `name` with the words `args` is refused up front on the operating system `os` (the word
/// `std::env::consts::OS` uses), if it is: on Windows the commands of [`NEEDS_UNIX`] and
/// [`NO_OUTSIDE_ENTRANCE`] are, and `mcp` with `--channel`; everywhere else none is. It is looked at once, before
/// the first step of any command, so that nothing is made or changed first.
pub(crate) fn refusal_on(os: &str, name: &str, args: &[String]) -> Option<Refusal> {
    if os != "windows" {
        return None;
    }
    if NEEDS_UNIX.contains(&name) {
        Some(Refusal::NeedsUnix)
    } else if NO_OUTSIDE_ENTRANCE.contains(&name) {
        Some(Refusal::NoOutsideEntrance)
    } else if name == "mcp" && args.iter().any(|word| word == "--channel" || word.starts_with("--channel=")) {
        Some(Refusal::NoChannel)
    } else {
        None
    }
}

/// [`refusal_on`] for a command by its name alone (`mcp` without `--channel`): what the tests ask.
#[cfg(test)]
pub(crate) fn refused_on(os: &str, name: &str) -> bool {
    refusal_on(os, name, &[]).is_some()
}

/// What is said of a refusal (the command was not started and nothing was changed), in the language of the
/// person. Each sentence claims only what the code knows: what the command is for and what the service of Windows
/// has.
fn refusal_words(refusal: Refusal, name: &str, lang: Lang) -> String {
    let (about, hint) = match refusal {
        Refusal::NeedsUnix => (
            lang.pick(
                &format!("`{PROGRAM} {name}` is not supported on Windows yet. Nothing was changed."),
                &format!(
                    "`{PROGRAM} {name}` 은 윈도우에서 아직 지원하지 않습니다. 아무것도 바꾸지 않았습니다."
                ),
            )
            .to_string(),
            true,
        ),
        Refusal::NoOutsideEntrance => (
            lang.pick(
                &format!(
                    "`{PROGRAM} {name}` is for the outside entrance of the service, and the service on Windows has none: it serves this computer only, and only reads. Nothing was changed."
                ),
                &format!(
                    "`{PROGRAM} {name}` 은 서비스의 바깥 입구를 다루는 명령인데, 윈도우의 서비스에는 바깥 입구가 없습니다. 이 컴퓨터만, 읽기만 합니다. 아무것도 바꾸지 않았습니다."
                ),
            )
            .to_string(),
            true,
        ),
        Refusal::NoChannel => (
            lang.pick(
                &format!(
                    "`{PROGRAM} mcp --channel` takes the alerts of a channel from the meeting of the service, and the service on Windows has no meeting: it serves this computer only, and only reads. `{PROGRAM} mcp` without `--channel` is not refused here. Nothing was started."
                ),
                &format!(
                    "`{PROGRAM} mcp --channel` 은 서비스의 모임에서 채널의 알림을 받는데, 윈도우의 서비스에는 모임이 없습니다. 이 컴퓨터만, 읽기만 합니다. `--channel` 없는 `{PROGRAM} mcp` 는 여기서 거절하지 않습니다. 아무것도 시작하지 않았습니다."
                ),
            )
            .to_string(),
            false,
        ),
    };
    if hint {
        format!(
            "{about} {}",
            lang.pick(
                "Inside WSL2 the Linux build runs: see guide/setup.md.",
                "WSL2 안에서는 리눅스용 빌드가 돕니다: guide/setup.ko.md 를 보세요.",
            )
        )
    } else {
        about
    }
}

/// Run the command line of `process` and return its exit code.
pub fn run(process: &Process, out: &mut Out<'_>) -> u8 {
    run_on(std::env::consts::OS, process, out)
}

/// [`run`] on the operating system `os` (a word of `std::env::consts::OS`).
fn run_on(os: &str, process: &Process, out: &mut Out<'_>) -> u8 {
    // The capture line runs at the start of every shell: nothing is loaded
    // or parsed before it.
    if let Some(code) = capture::fast_path(process, out) {
        return code;
    }
    let dirs = process.dirs();
    let settings = match &dirs {
        Some(dirs) => load_settings(&dirs.config).map_err(|error| error.to_string()),
        None => Ok(Settings::default()),
    };
    // The language of the settings; without one, on Windows the display language of the account (decision 0108).
    // A settings file that could not be read chooses none.
    let lang = Lang::chosen(settings.as_ref().ok(), process.display_language);
    let tools = match tool_set() {
        Ok(tools) => tools,
        Err(error) => {
            out.complain(&format!("this build of tenawa is broken: {error}"));
            return EXIT_FAILED;
        }
    };

    let first = process.args.first().map(String::as_str);
    match first {
        None | Some("help" | "--help" | "-h") => {
            out.write(&help(lang, &tools));
            return EXIT_OK;
        }
        Some("version" | "--version" | "-V") => {
            out.say(&format!("{PROGRAM} {}", env!("CARGO_PKG_VERSION")));
            return EXIT_OK;
        }
        Some(_) => {}
    }
    let name = first.unwrap_or_default();
    if let Some(refusal) = refusal_on(os, name, &process.args) {
        out.complain(&refusal_words(refusal, name, lang));
        return EXIT_FAILED;
    }
    let Some(dirs) = dirs else {
        // On Windows the folders come from `%LOCALAPPDATA%` and `HOME` is not read (decision 0101).
        out.complain(if os == "windows" {
            lang.pick(
                "cannot tell where tenawa keeps its files: LOCALAPPDATA is not set (TENAWA_CONFIG_DIR with TENAWA_DATA_DIR, or XDG_CONFIG_HOME with XDG_DATA_HOME, can name the folders instead)",
                "tenawa 의 폴더 위치를 알 수 없습니다: LOCALAPPDATA 가 설정되어 있지 않습니다 (TENAWA_CONFIG_DIR 와 TENAWA_DATA_DIR, 또는 XDG_CONFIG_HOME 과 XDG_DATA_HOME 으로 폴더를 정할 수도 있습니다)",
            )
        } else {
            lang.pick(
                "cannot tell where tenawa keeps its files: HOME is not set",
                "tenawa 의 폴더 위치를 알 수 없습니다: HOME 이 설정되어 있지 않습니다",
            )
        });
        return EXIT_FAILED;
    };
    let app = App { process, dirs, settings, lang, tools };

    if let Some(spec) = commands().into_iter().find(|spec| spec.name == name) {
        let command =
            localized((spec.args)(clap::Command::new(spec.name), lang), spec.about.pick(lang), lang);
        return match command.try_get_matches_from(&process.args) {
            Ok(matches) => (spec.run)(&app, &matches, out),
            Err(error) => not_understood(&error, out),
        };
    }
    if app.tools.get(name).is_some() {
        return tool::run(&app, name, out);
    }
    let shown: String = name.chars().take(64).collect();
    out.complain(&format!(
        "{} `{shown}`. {}",
        lang.pick("there is no command or tool named", "다음 이름의 명령이나 도구가 없습니다:"),
        lang.pick("See `tenawa --help`.", "`tenawa --help` 를 보세요.")
    ));
    EXIT_USAGE
}

/// What to do with a command line clap did not accept: `--help` is an
/// answer, anything else a usage error.
pub fn not_understood(error: &clap::Error, out: &mut Out<'_>) -> u8 {
    let text = error.render().to_string();
    if matches!(error.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
        out.write(&text);
        EXIT_OK
    } else {
        let _ = write!(out.err, "{text}");
        EXIT_USAGE
    }
}

/// `command` with its description and its help in the chosen language.
pub fn localized(command: clap::Command, about: &str, lang: Lang) -> clap::Command {
    let has_positionals = command.get_positionals().next().is_some();
    let mut template = format!("{{about}}\n\n{} {{usage}}\n", lang.pick("Usage:", "사용법:"));
    if has_positionals {
        template.push_str(&format!("\n{}\n{{positionals}}\n", lang.pick("Arguments:", "인자:")));
    }
    template.push_str(&format!("\n{}\n{{options}}\n", lang.pick("Options:", "옵션:")));
    let bin_name = format!("{PROGRAM} {}", command.get_name());
    command
        .bin_name(bin_name)
        .about(about.to_string())
        .disable_help_flag(true)
        .disable_version_flag(true)
        .arg(
            Arg::new("help")
                .long("help")
                .short('h')
                .action(ArgAction::Help)
                .help(lang.pick("Show this help", "이 도움말을 보여 줍니다").to_string()),
        )
        .help_template(template)
}

/// The help of `tenawa` itself.
pub fn help(lang: Lang, tools: &ToolSet) -> String {
    let mut text = format!(
        "{PROGRAM} {} - {}\n\n{}\n  {PROGRAM} <{}> [{}]\n  {PROGRAM} <{}> [--<key> <value> ...]\n\n{}\n",
        env!("CARGO_PKG_VERSION"),
        lang.pick(
            "see and steer the terminals and agent sessions on your computers",
            "내 컴퓨터들의 터미널과 에이전트 세션을 보고 다룹니다"
        ),
        lang.pick("Usage:", "사용법:"),
        lang.pick("command", "명령"),
        lang.pick("options", "옵션"),
        lang.pick("tool", "도구"),
        lang.pick("Commands:", "명령:"),
    );
    let shown: Vec<CommandSpec> = commands().into_iter().filter(|spec| !spec.hidden).collect();
    let names = shown.iter().map(|spec| spec.name).chain(tools.names());
    let width = names.map(str::len).max().unwrap_or(0) + 2;
    for spec in &shown {
        text.push_str(&format!("  {}{}\n", padded(spec.name, width), spec.about.pick(lang)));
    }
    text.push_str(&format!(
        "\n{}\n",
        lang.pick(
            "Tools (each prints one JSON object; `tenawa <tool> --help` shows its input):",
            "도구 (각각 JSON 객체 하나를 출력합니다. 입력은 `tenawa <도구> --help` 로 봅니다):"
        )
    ));
    for name in tools.names() {
        let about = tools.get(name).map_or("", |tool| tool.about());
        text.push_str(&format!("  {}{}\n", padded(name, width), first_sentence(about)));
    }
    text.push_str(&format!(
        "\n{}\n",
        lang.pick(
            "`tenawa <command> --help` shows a command's options.",
            "`tenawa <명령> --help` 로 명령의 옵션을 봅니다."
        )
    ));
    text
}

/// The first sentence of a description: up to the first `.`, `!` or `?`
/// that is followed by a blank (or ends the text) and stands neither inside
/// parentheses nor inside a code span. So a period in a list of keys such
/// as `(one of , . /)`, or in `` `a. b` ``, ends nothing. A backtick
/// followed by a blank is the backtick key itself, not the start of a
/// code span. Without such an end, the whole text.
fn first_sentence(text: &str) -> &str {
    let mut depth = 0usize;
    let mut in_code = false;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let next = chars.peek().map(|&(_, next)| next);
        match c {
            '`' if in_code => in_code = false,
            '`' if next.is_some_and(|next| !next.is_whitespace()) => in_code = true,
            _ if in_code => {}
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '.' | '!' | '?' if depth == 0 && next.is_none_or(char::is_whitespace) => {
                return &text[..at + c.len_utf8()];
            }
            _ => {}
        }
    }
    text.trim_end()
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::path::PathBuf;

    /// Run a command line in-process and collect what it wrote.
    pub(crate) fn run_line(process: &Process) -> (u8, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(process, &mut Out { out: &mut out, err: &mut err });
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    /// A scratch folder (short, for the socket's path) that is gone when
    /// this is dropped.
    pub(crate) struct Scratch(pub(crate) PathBuf);

    impl Scratch {
        pub(crate) fn new(name: &str) -> Scratch {
            let folder = std::env::temp_dir().join(format!("tw-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(&folder).unwrap();
            Scratch(folder)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A process whose folders are inside `scratch`, and that does not wait
    /// before it asks a starting-over service again.
    pub(crate) fn process_in(scratch: &Scratch, words: &[&str]) -> Process {
        let mut process = process(words);
        process.env = vec![
            ("HOME".to_string(), scratch.0.display().to_string()),
            (tenawa_core::names::ENV_DATA_DIR.to_string(), scratch.0.join("d").display().to_string()),
            (tenawa_core::names::ENV_CONFIG_DIR.to_string(), scratch.0.join("c").display().to_string()),
        ];
        process.restart_wait = Some(std::time::Duration::ZERO);
        process
    }

    /// A stand-in for the service of the folders of `process`: each
    /// connection reads its request line and is answered with the next of
    /// `answers` (the last one again and again). The count is how many
    /// connections it has had.
    #[cfg(unix)]
    pub(crate) fn stand_in_service(
        process: &Process,
        answers: Vec<String>,
    ) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
        use std::io::{BufRead, Write};
        let dirs = process.dirs().unwrap();
        std::fs::create_dir_all(&dirs.data).unwrap();
        let listener =
            std::os::unix::net::UnixListener::bind(dirs.data.join(crate::channel::SOCKET_FILE)).unwrap();
        let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let index = counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut line = String::new();
                let _ = std::io::BufReader::new(&stream).read_line(&mut line);
                let answer = &answers[index.min(answers.len() - 1)];
                // An empty answer: the connection is closed without one.
                if !answer.is_empty() {
                    let _ = writeln!(stream, "{answer}");
                }
            }
        });
        seen
    }

    /// A stand-in for a service on `socket`, on the runtime of the test: the
    /// connections are answered with the lines of `script` in turn (`None`:
    /// closed without an answer). When the script is used up the last line
    /// is given again and again (`repeat_last`), or the listener is gone
    /// (a connection then fails). The count is how many connections were
    /// taken.
    #[cfg(unix)]
    pub(crate) fn async_stand_in(
        socket: &std::path::Path,
        script: Vec<Option<String>>,
        repeat_last: bool,
    ) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let listener = tokio::net::UnixListener::bind(socket).unwrap();
        let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = seen.clone();
        tokio::spawn(async move {
            loop {
                let index = counted.load(std::sync::atomic::Ordering::SeqCst);
                if index >= script.len() && !repeat_last {
                    return;
                }
                let Ok((stream, _)) = listener.accept().await else { return };
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let (read, mut write) = stream.into_split();
                let mut line = String::new();
                let _ = tokio::io::BufReader::new(read).read_line(&mut line).await;
                if let Some(answer) = &script[index.min(script.len() - 1)] {
                    let _ = write.write_all(format!("{answer}\n").as_bytes()).await;
                }
            }
        });
        seen
    }

    /// A process with these words and a scratch home that does not exist
    /// (nothing here needs to read or write it).
    pub(crate) fn process(words: &[&str]) -> Process {
        Process {
            args: words.iter().map(|word| (*word).to_string()).collect(),
            env: vec![("HOME".to_string(), "/nonexistent/tenawa-test-home".to_string())],
            host: "box.local".to_string(),
            pid: 1,
            ..Process::default()
        }
    }
}

/// What Windows refuses on the command line, on every operating system (the refusal is decided by the word of the
/// operating system that is handed in, so the Mac and Linux jobs pin it too).
#[cfg(test)]
mod windows_refusals {
    use super::testing::{Scratch, process_in};
    use super::*;

    /// Every command that Windows refuses up front, by name: the commands that change the computer or open a window
    /// or join, and the ones for the outside entrance. (Named here, not read from the lists: taking a name out of a
    /// list, or putting one in, must fail this.)
    const REFUSED_ON_WINDOWS: [&str; 14] = [
        "approve",
        "attach",
        "address",
        "capture",
        "connect",
        "connections",
        "deny",
        "join",
        "keys",
        "leave",
        "pending",
        "run",
        "setup",
        "uninstall",
    ];

    #[test]
    fn windows_refuses_exactly_these_commands() {
        let table: Vec<&str> = commands().iter().map(|spec| spec.name).collect();
        for name in REFUSED_ON_WINDOWS {
            assert!(table.contains(&name), "`{name}` is no command of the table");
        }
        for name in &table {
            let expected = REFUSED_ON_WINDOWS.contains(name);
            assert_eq!(refused_on("windows", name), expected, "`{name}` on windows");
            assert!(!refused_on("macos", name) && !refused_on("linux", name), "`{name}` elsewhere");
        }
        // The service runs on Windows, in the shape that only reads, and everything that reads is asked of it.
        for name in ["serve", "status", "doctor", "agents", "ls", "mcp", "hide", "unhide"] {
            assert!(table.contains(&name) && !refused_on("windows", name), "`{name}`");
        }
        // The tools are no commands: none is refused by its name.
        for name in ["overview", "look", "my_turn", "whats_new", "history", "say"] {
            assert!(!refused_on("windows", name), "`{name}`");
        }
        // The two groups of reasons.
        for name in ["setup", "uninstall", "capture", "address", "join", "leave", "run", "attach"] {
            assert_eq!(refusal_on("windows", name, &[]), Some(Refusal::NeedsUnix), "{name}");
        }
        for name in ["approve", "deny", "pending", "connect", "keys", "connections"] {
            assert_eq!(refusal_on("windows", name, &[]), Some(Refusal::NoOutsideEntrance), "{name}");
        }
    }

    #[test]
    fn only_the_word_windows_makes_a_system_refuse_anything() {
        // The operating system is decided by the word `std::env::consts::OS` gives; nothing else refuses (a
        // refusal elsewhere would stop a command that works).
        let channel = ["mcp".to_string(), "--channel".to_string(), "work".to_string()];
        for os in
            ["macos", "linux", "freebsd", "netbsd", "android", "ios", "solaris", "Windows", "windows ", ""]
        {
            for spec in commands() {
                assert_eq!(refusal_on(os, spec.name, &[]), None, "{os:?}: {}", spec.name);
            }
            assert_eq!(refusal_on(os, "mcp", &channel), None, "{os:?}: mcp --channel");
        }
        for name in ["setup", "approve"] {
            assert!(refusal_on("windows", name, &[]).is_some(), "windows: {name}");
        }
        assert!(refusal_on("windows", "mcp", &channel).is_some());
    }

    #[test]
    fn mcp_is_refused_on_windows_only_with_a_channel() {
        let words = |list: &[&str]| list.iter().map(|word| (*word).to_string()).collect::<Vec<String>>();
        for line in [&["mcp", "--channel", "work"][..], &["mcp", "--channel=work"], &["mcp", "--channel"]] {
            assert_eq!(refusal_on("windows", "mcp", &words(line)), Some(Refusal::NoChannel), "{line:?}");
            assert_eq!(refusal_on("macos", "mcp", &words(line)), None, "{line:?}");
            assert_eq!(refusal_on("linux", "mcp", &words(line)), None, "{line:?}");
        }
        for line in [&["mcp"][..], &["mcp", "--help"], &["mcp", "--channels-are-not-a-flag"]] {
            assert_eq!(refusal_on("windows", "mcp", &words(line)), None, "{line:?}");
        }
        // Another command that happens to have the word is not `mcp`.
        assert_eq!(refusal_on("windows", "status", &words(&["status", "--channel", "x"])), None);
    }

    /// Run `words` as a command line on the operating system `os` in a scratch home that holds nothing, and say what
    /// it did: its exit code, what it printed, what it complained of, and whether it made anything.
    fn run_in_scratch(os: &str, words: &[&str]) -> (u8, String, String, bool) {
        let scratch = Scratch::new("refusals");
        let process = process_in(&scratch, words);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run_on(os, &process, &mut Out { out: &mut out, err: &mut err });
        let touched = std::fs::read_dir(&scratch.0).unwrap().next().is_some();
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap(), touched)
    }

    #[test]
    fn each_refusal_says_what_the_code_knows_in_both_languages_and_makes_nothing() {
        // The three sentences, pinned in both languages (a person reads them).
        assert_eq!(
            refusal_words(Refusal::NeedsUnix, "setup", Lang::En),
            "`tenawa setup` is not supported on Windows yet. Nothing was changed. Inside WSL2 the Linux build runs: see guide/setup.md."
        );
        assert_eq!(
            refusal_words(Refusal::NeedsUnix, "setup", Lang::Ko),
            "`tenawa setup` 은 윈도우에서 아직 지원하지 않습니다. 아무것도 바꾸지 않았습니다. WSL2 안에서는 리눅스용 빌드가 돕니다: guide/setup.ko.md 를 보세요."
        );
        assert_eq!(
            refusal_words(Refusal::NoOutsideEntrance, "approve", Lang::En),
            "`tenawa approve` is for the outside entrance of the service, and the service on Windows has none: it serves this computer only, and only reads. Nothing was changed. Inside WSL2 the Linux build runs: see guide/setup.md."
        );
        assert_eq!(
            refusal_words(Refusal::NoOutsideEntrance, "approve", Lang::Ko),
            "`tenawa approve` 은 서비스의 바깥 입구를 다루는 명령인데, 윈도우의 서비스에는 바깥 입구가 없습니다. 이 컴퓨터만, 읽기만 합니다. 아무것도 바꾸지 않았습니다. WSL2 안에서는 리눅스용 빌드가 돕니다: guide/setup.ko.md 를 보세요."
        );
        assert_eq!(
            refusal_words(Refusal::NoChannel, "mcp", Lang::En),
            "`tenawa mcp --channel` takes the alerts of a channel from the meeting of the service, and the service on Windows has no meeting: it serves this computer only, and only reads. `tenawa mcp` without `--channel` is not refused here. Nothing was started."
        );
        assert_eq!(
            refusal_words(Refusal::NoChannel, "mcp", Lang::Ko),
            "`tenawa mcp --channel` 은 서비스의 모임에서 채널의 알림을 받는데, 윈도우의 서비스에는 모임이 없습니다. 이 컴퓨터만, 읽기만 합니다. `--channel` 없는 `tenawa mcp` 는 여기서 거절하지 않습니다. 아무것도 시작하지 않았습니다."
        );
        // End to end, for every refused command: the sentence, exit 1, nothing on the standard output, and
        // nothing made in the home (the refusal is before the first step). The refusal is asked of the pure
        // function first: a command that was not refused would run here (some of them read the standard input).
        for name in REFUSED_ON_WINDOWS {
            let refusal =
                refusal_on("windows", name, &[]).unwrap_or_else(|| panic!("`{name}` is not refused"));
            let (code, out, err, touched) = run_in_scratch("windows", &[name]);
            assert_eq!((code, out.as_str()), (EXIT_FAILED, ""), "{name}: {err}");
            assert_eq!(
                err.trim_end(),
                format!("tenawa: {}", refusal_words(refusal, name, Lang::En)),
                "{name}"
            );
            assert!(!touched, "`{name}` made something in the home");
        }
        let channel = ["mcp".to_string(), "--channel".to_string(), "work".to_string()];
        assert_eq!(
            refusal_on("windows", "mcp", &channel),
            Some(Refusal::NoChannel),
            "`mcp --channel` is not refused"
        );
        let (code, out, err, touched) = run_in_scratch("windows", &["mcp", "--channel", "work"]);
        assert_eq!((code, out.as_str()), (EXIT_FAILED, ""), "{err}");
        assert_eq!(err.trim_end(), format!("tenawa: {}", refusal_words(Refusal::NoChannel, "mcp", Lang::En)));
        assert!(!touched);
        // The same words on another system are no refusal (asked, not run: the commands would ask a person).
        for os in ["macos", "linux"] {
            for name in REFUSED_ON_WINDOWS {
                assert_eq!(refusal_on(os, name, &[]), None, "{os}: {name}");
            }
            assert_eq!(refusal_on(os, "mcp", &channel), None, "{os}: mcp --channel");
        }
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::testing::{process, run_line};
    use super::*;

    #[test]
    fn on_windows_the_commands_that_change_the_computer_are_refused_and_nothing_else_is() {
        // (Named here, not read from the list: taking a name out of the list must fail this.)
        for name in ["setup", "uninstall", "capture", "address", "join", "leave", "run", "attach"] {
            assert!(refused_on("windows", name), "{name}");
            assert!(!refused_on("macos", name) && !refused_on("linux", name), "{name}");
        }
        // `serve` runs on Windows (decision 0102), and so does everything that only reads.
        for name in ["serve", "status", "doctor", "agents", "ls", "mcp", "help", "overview", "my_turn"] {
            assert!(!refused_on("windows", name), "{name}");
        }
        // Every command that changes the computer by its own steps is in the list.
        for name in ["setup", "uninstall", "capture", "address"] {
            assert!(commands().iter().any(|spec| spec.name == name), "{name}");
        }
    }

    /// Run `words` as a command line on the operating system `os`, in a scratch
    /// home that holds nothing: what the command did to it, and what it said.
    fn run_in_scratch(os: &str, words: &[&str]) -> (u8, String, String, bool) {
        use super::testing::{Scratch, process_in};
        let scratch = Scratch::new("refused-os");
        let process = process_in(&scratch, words);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run_on(os, &process, &mut Out { out: &mut out, err: &mut err });
        let touched = std::fs::read_dir(&scratch.0).unwrap().next().is_some();
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap(), touched)
    }

    #[test]
    fn on_windows_setup_and_removal_answer_unsupported_before_their_first_step() {
        // `uninstall` is the command run for real here: on a computer where setup never ran it
        // changes nothing, which is what lets the other side of the check be seen too.
        let (code, out, err, touched) = run_in_scratch("windows", &["uninstall", "--purge"]);
        assert_eq!((code, out.as_str()), (EXIT_FAILED, ""), "{err}");
        assert!(
            err.contains("`tenawa uninstall` is not supported on Windows yet. Nothing was changed."),
            "{err}"
        );
        assert!(!touched, "nothing was made in the home");
        // (`setup` itself is not run here, not even by a mutation of this check: it would download
        // the engine. That it is in the list of refused commands is the test above.)
        // Other systems: not refused (the command runs and finds nothing to take away).
        for os in ["macos", "linux"] {
            let (_, _, err, _) = run_in_scratch(os, &["uninstall"]);
            assert!(!err.contains("not supported on Windows yet"), "{os}: {err}");
        }
        // And a command that only reads is not refused on Windows.
        let (_, _, err, _) = run_in_scratch("windows", &["agents"]);
        assert!(!err.contains("not supported on Windows yet"), "{err}");
    }

    #[test]
    fn a_command_speaks_the_language_of_the_settings_then_the_display_language_then_english() {
        use super::testing::{Scratch, process_in, run_line};
        let said = |settings: Option<&str>, display: Option<u16>| {
            let scratch = Scratch::new("language-choice");
            let mut process = process_in(&scratch, &["help"]);
            if let Some(text) = settings {
                let folder = scratch.0.join("c");
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join(tenawa_store::SETTINGS_FILE), text).unwrap();
            }
            process.display_language = display;
            run_line(&process).1
        };
        let (korean, english) = (Some(0x0412), Some(0x0409));
        // The settings win, whatever the display language is.
        assert!(said(Some("language = \"en\"\n"), korean).contains("Usage:"));
        assert!(said(Some("language = \"ko\"\n"), english).contains("사용법:"));
        // No language in the settings, or no settings file: the display language, and English where none was read.
        assert!(said(Some("engine_start = \"self\"\n"), korean).contains("사용법:"));
        assert!(said(None, korean).contains("사용법:"));
        assert!(said(None, english).contains("Usage:"));
        assert!(said(None, None).contains("Usage:"));
        // Settings that cannot be read choose nothing: the display language speaks, as it does without a file.
        assert!(said(Some("this is not [ toml"), korean).contains("사용법:"));
        assert!(said(Some("this is not [ toml"), None).contains("Usage:"));
    }

    #[test]
    fn no_words_and_help_show_the_commands_and_the_tools() {
        for words in [&[][..], &["help"], &["--help"], &["-h"]] {
            let (code, out, err) = run_line(&process(words));
            assert_eq!((code, err.as_str()), (EXIT_OK, ""), "{words:?}");
            for name in ["serve", "mcp", "ls", "attach", "run", "status", "hide", "unhide", "agents"] {
                assert!(out.contains(&format!("\n  {name} ")), "`{name}` missing from:\n{out}");
            }
            for name in tool_set().unwrap().names() {
                assert!(out.contains(&format!("\n  {name} ")), "`{name}` missing from:\n{out}");
            }
        }
    }

    #[test]
    fn the_help_shows_capture_on_and_off_but_not_what_the_capture_line_runs() {
        let (_, out, _) = run_line(&process(&["help"]));
        assert!(out.contains("\n  capture "), "{out}");
        // `capture run` is what the line in a start-up file runs: a person never types it.
        assert!(!out.contains("capture run"), "{out}");
        let (_, capture_help, _) = run_line(&process(&["capture", "--help"]));
        assert!(!capture_help.contains("run"), "{capture_help}");
    }

    #[test]
    fn the_help_shows_the_commands_that_prepare_and_remove() {
        let (_, out, _) = run_line(&process(&["help"]));
        for name in ["setup", "address", "capture", "uninstall"] {
            assert!(out.contains(&format!("\n  {name} ")), "`{name}` missing from:\n{out}");
        }
    }

    #[test]
    fn command_names_are_distinct_and_none_is_a_tool() {
        let names: Vec<&str> = commands().iter().map(|spec| spec.name).collect();
        let mut distinct = names.clone();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(distinct.len(), names.len(), "{names:?}");
        for name in names {
            assert!(tenawa_core::tools::tool(name).is_none(), "`{name}` is a tool's name");
        }
    }

    #[test]
    fn the_version_is_one_line() {
        for words in [&["version"][..], &["--version"], &["-V"]] {
            let (code, out, _) = run_line(&process(words));
            assert_eq!((code, out), (EXIT_OK, format!("tenawa {}\n", env!("CARGO_PKG_VERSION"))));
        }
    }

    #[test]
    fn an_unknown_word_is_a_usage_error() {
        let (code, out, err) = run_line(&process(&["fly"]));
        assert_eq!((code, out.as_str()), (EXIT_USAGE, ""));
        assert!(err.contains("`fly`"), "{err}");
    }

    #[test]
    fn a_command_explains_itself_in_the_chosen_language() {
        let (code, out, _) = run_line(&process(&["ls", "--help"]));
        assert_eq!(code, EXIT_OK);
        assert!(out.contains("Usage: tenawa ls") && out.contains("Options:"), "{out}");
        assert!(out.contains("--json"), "{out}");

        let spec = ls::command();
        let korean = localized(
            (spec.args)(clap::Command::new(spec.name), Lang::Ko),
            spec.about.pick(Lang::Ko),
            Lang::Ko,
        );
        let text = korean.try_get_matches_from(["ls", "--help"]).unwrap_err().render().to_string();
        assert!(text.contains("사용법: tenawa ls") && text.contains("옵션:"), "{text}");
        assert!(!text.contains("Usage:") && !text.contains("Options:"), "{text}");
    }

    #[test]
    fn an_option_a_command_does_not_have_is_a_usage_error() {
        let (code, out, err) = run_line(&process(&["ls", "--colour"]));
        assert_eq!((code, out.as_str()), (EXIT_USAGE, ""));
        assert!(err.contains("--colour"), "{err}");
    }

    #[test]
    fn without_a_home_only_help_and_version_work() {
        let homeless = |words: &[&str]| Process { env: Vec::new(), ..process(words) };
        assert_eq!(run_line(&homeless(&["help"])).0, EXIT_OK);
        assert_eq!(run_line(&homeless(&["version"])).0, EXIT_OK);
        let (code, _, err) = run_line(&homeless(&["agents"]));
        assert_eq!(code, EXIT_FAILED);
        assert!(err.contains("HOME"), "{err}");
    }

    #[test]
    fn on_windows_the_folders_missing_is_said_about_local_app_data_and_not_about_home() {
        let homeless = Process { env: Vec::new(), ..process(&["agents"]) };
        let said = |os: &str| {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = run_on(os, &homeless, &mut Out { out: &mut out, err: &mut err });
            (code, String::from_utf8(err).unwrap())
        };
        let (code, windows) = said("windows");
        assert_eq!(code, EXIT_FAILED);
        assert!(
            windows.contains("LOCALAPPDATA is not set") && !windows.contains("HOME is not set"),
            "{windows}"
        );
        let (_, elsewhere) = said("linux");
        assert!(elsewhere.contains("HOME is not set") && !elsewhere.contains("LOCALAPPDATA"), "{elsewhere}");
    }

    #[test]
    fn the_first_sentence_of_a_description() {
        assert_eq!(first_sentence("List the sessions. Then more."), "List the sessions.");
        assert_eq!(first_sentence("One sentence only."), "One sentence only.");
        assert_eq!(first_sentence("No end at all "), "No end at all");
        assert_eq!(first_sentence(""), "");
        // A question ends a sentence too; a period inside a word or a number does not.
        assert_eq!(first_sentence("Is it there? Then more."), "Is it there?");
        assert_eq!(
            first_sentence("Version 1.5 of terminal.send is used. Then more."),
            "Version 1.5 of terminal.send is used."
        );
    }

    #[test]
    fn a_period_in_a_code_span_ends_no_sentence() {
        assert_eq!(
            first_sentence("Type `a. b` or `c! d`, then Enter. Then more."),
            "Type `a. b` or `c! d`, then Enter."
        );
    }

    /// Whether `text` ends inside a code span. A backtick closes an open
    /// span; one that would open a span but is followed by a blank is the
    /// backtick key, named in a list of keys.
    fn ends_in_code(text: &str) -> bool {
        let chars: Vec<char> = text.chars().collect();
        let mut inside = false;
        for (at, c) in chars.iter().enumerate() {
            if *c == '`' && (inside || chars.get(at + 1).is_some_and(|next| !next.is_whitespace())) {
                inside = !inside;
            }
        }
        inside
    }

    #[test]
    fn every_tools_help_line_is_its_whole_first_sentence() {
        let tools = tool_set().unwrap();
        for lang in [Lang::En, Lang::Ko] {
            let text = help(lang, &tools);
            for name in tools.names() {
                let about = tools.get(name).unwrap().about();
                let start = format!("  {name} ");
                let lines: Vec<&str> = text.lines().filter(|line| line.starts_with(&start)).collect();
                assert_eq!(lines.len(), 1, "{lang:?} `{name}`: {lines:?}");
                let line = lines[0][start.len()..].trim_start();
                // A whole sentence of the description, from its start to a sentence end.
                assert!(about.starts_with(line), "{lang:?} `{name}`: `{line}` is not the start of `{about}`");
                assert!(line.ends_with(['.', '!', '?']), "{lang:?} `{name}` ends mid-sentence: `{line}`");
                assert!(
                    about[line.len()..].chars().next().is_none_or(char::is_whitespace),
                    "{lang:?} `{name}` ends inside a word: `{line}`"
                );
                // Not inside parentheses (a list), not inside a code span.
                assert_eq!(
                    line.matches('(').count(),
                    line.matches(')').count(),
                    "{lang:?} `{name}` ends inside parentheses: `{line}`"
                );
                assert!(!ends_in_code(line), "{lang:?} `{name}` ends inside a code span: `{line}`");
            }
        }
        // The list of keys `press` takes is in its line, whole.
        let press = help(Lang::En, &tools);
        let press = press.lines().find(|line| line.starts_with("  press ")).unwrap();
        assert!(press.ends_with("(a letter, a digit, or one of ` - = [ ] \\ ; ' , . /)."), "{press}");
    }
}
