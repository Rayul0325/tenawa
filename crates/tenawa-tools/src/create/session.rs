//! What the creating tools share: settling how an agent starts, starting a
//! terminal as an `opened` session, ending one this call started, and
//! handing a call over to another computer.

use super::programs::Programs;
use super::words;
use crate::input::invalid;
use crate::{Call, Input, Kind};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;
use tenawa_agents::{Launch, LaunchRequest, MAX_EXTRA_ARGS, MAX_NAME_LEN};
use tenawa_core::engine::{LABEL_ORIGIN, LABEL_SPACE, ORIGIN_OPENED};
use tenawa_core::names::PROGRAM;
use tenawa_core::{ErrorCode, StartMode, System, ToolError, ToolResult};
use tenawa_engine::{
    EngineError, LAUNCHER, NoProgram, ProgramFile, ProgramKind, RunRequest, Terminal, program_kind,
};
use tenawa_session::local_address;

/// The longest prompt an input may carry, in characters.
const MAX_PROMPT_CHARS: usize = 100_000;
/// The longest single extra argument, in characters.
const MAX_ARG_CHARS: usize = 4096;
/// The longest session name an input may carry (the engine's own limit).
const MAX_SESSION_NAME_CHARS: usize = 32;

/// How long the engine may take to start a terminal.
const START_LIMIT: Duration = Duration::from_secs(20);
/// How long the engine watches a program started through the launcher for
/// the launcher giving up (it does so within milliseconds).
const LAUNCH_LOOK: Duration = Duration::from_millis(300);
/// The same for a batch file on Windows: the command prompt has to read it
/// and start what it names before it can end.
const BATCH_LOOK: Duration = Duration::from_secs(2);
/// The command prompt's exit code for a command it does not find.
const NOT_A_COMMAND: i64 = 9009;
/// Set for every batch file that is started: the command prompt then looks for
/// a bare name it is given in the folders of the search path only, not in the
/// current folder first (the folder of the session, which the caller chose).
/// What the started program starts inherits it.
const NO_CURRENT_FOLDER: (&str, &str) = ("NoDefaultCurrentDirectoryInExePath", "1");
/// Added to an engine-side wait so that the engine answers before tenawa
/// stops waiting.
const ANSWER_MARGIN: Duration = Duration::from_secs(5);
/// The launcher's exit code when it found nothing to run: the program, or
/// an interpreter named on the program's first line (`#!/usr/bin/env node`),
/// is not on the search path. A program that itself ends with this code
/// within the short look gives the same code, which tenawa cannot tell apart.
const NOT_FOUND: i64 = 127;
/// The launcher's exit code when what it found cannot be run.
const NOT_RUNNABLE: i64 = 126;
/// How long a call that starts an agent may take: the start, the look at
/// the launcher and ending the terminal again, each at its limit, still fit.
pub(crate) const AGENT_START_TIME: Duration = Duration::from_secs(60);
/// How long each step of ending a terminal again may take.
const UNDO_LIMIT: Duration = Duration::from_secs(10);

/// The `agent` input.
pub(crate) const AGENT: Kind = Kind::text(MAX_NAME_LEN);
/// The `prompt` input. An empty prompt is no prompt.
pub(crate) const PROMPT: Kind = Kind::Text { min: 0, max: MAX_PROMPT_CHARS };
/// The `args` input.
pub(crate) const ARGS: Kind = Kind::Texts { min: 0, max: MAX_EXTRA_ARGS, max_chars: MAX_ARG_CHARS };
/// The `name` input of a session.
pub(crate) const SESSION_NAME: Kind = Kind::text(MAX_SESSION_NAME_CHARS);
/// What the `name` input of a session says about the names that are taken.
/// tenawa has no rule for the characters of a name and checks none before the
/// engine: the rule is the engine's, which says it in its own description of
/// `terminal.run` (`hc schema`: "1-32 of a-z 0-9 - _ .", and its refusal adds: starting with a letter or digit, not shaped like an id) and refuses the rest.
/// The text states no more than `tests/create_real.rs` proves against a real
/// engine (`session_name_form_…`, which also pins this text).
pub(crate) const SESSION_NAME_ABOUT: &str = "A name for the session, unique among running sessions: 1 to 32 characters, each a lowercase letter `a`-`z`, a digit, `-`, `_` or `.`, the first a letter or a digit, and not an address like `t7`. For example `site-link-check`. A name of another form is refused, for instance one with a space or a capital letter.";

/// What starting an agent hands the engine, settled before anything is made.
#[derive(Debug)]
pub(crate) struct Planned {
    /// The agent, the mode and whether the prompt is part of the command.
    pub(crate) launch: Launch,
    /// The argument vector the engine gets.
    argv: Vec<String>,
    /// Variables added to the program's environment.
    env: BTreeMap<String, String>,
    /// What is looked at for a moment after the start, if anything.
    watched: Option<Watched>,
    /// On Windows, the full path tenawa found and the name it was looked for under: what the
    /// engine says about a refused start must not tell the caller where the program is.
    found: Option<(String, String)>,
}

/// A started program whose early end is a start that failed.
#[derive(Debug)]
enum Watched {
    /// The launcher of macOS and Linux, which was to run the program named.
    Launcher(String),
    /// A batch file of Windows.
    Batch(String),
}

/// The command that starts the agent a call asks for, in the mode it asks
/// for. Nothing is started and nothing is guessed: a start mode or an agent
/// that neither the call nor the settings name is `invalid_input`, and on
/// Windows a program that is not found, or may not be given what the call
/// holds, is refused here.
///
/// `has_bypass` says whether the tool has a `bypass` input (only then the
/// message offers it as a way out).
pub(crate) fn planned(
    call: &Call,
    input: &Input,
    has_bypass: bool,
    programs: &Programs,
) -> ToolResult<Planned> {
    let settings = call.settings();
    // Windows has no `tenawa setup`: only the settings file is named there.
    let system = programs.system();
    let mode = match (input.flag("bypass"), settings.start_mode) {
        (Some(bypass), _) => StartMode::from_bypass(bypass),
        (None, Some(mode)) => mode,
        (None, None) => {
            let way_out = if has_bypass { ", or pass `bypass` in the call" } else { "" };
            let choose = match system {
                System::Unix => {
                    "choose it with `tenawa setup --start-mode ask|bypass` (or `start_mode` in the settings file)"
                }
                System::Windows => "set `start_mode` (`ask` or `bypass`) in the settings file",
            };
            return Err(invalid(format!("The start mode has not been chosen yet: {choose}{way_out}.")));
        }
    };
    let agent = input.text("agent");
    if agent.is_none() && settings.default_agent.is_none() {
        let choose = match system {
            System::Unix => {
                "choose a default with `tenawa setup --default-agent <name>` (or `default_agent` in the settings file)"
            }
            System::Windows => "set `default_agent` in the settings file",
        };
        return Err(invalid(format!(
            "No agent was given and no default agent has been chosen yet: pass `agent` in the call, or {choose}."
        )));
    }
    let args: Vec<String> = input.texts("args").unwrap_or_default().into_iter().map(str::to_string).collect();
    let agents = call.agents();
    let request = LaunchRequest {
        agent,
        default_agent: settings.default_agent.as_deref().unwrap_or_default(),
        prompt: input.text("prompt"),
        mode,
        args: &args,
    };
    let launch = agents.launch(&request)?;
    match system {
        System::Unix => through_the_launcher(launch),
        System::Windows => {
            let program = launch.argv.first().cloned().unwrap_or_default();
            let file = match programs.file_of(&program) {
                Some(Ok(file)) => file,
                Some(Err(why)) => return Err(no_program(call, &launch, &program, why)),
                // Only the rules of Windows come here, and they have a search.
                None => return through_the_launcher(launch),
            };
            // The prompt is never an argument of a program on Windows: an `.exe` may be a stand-in that
            // hands its arguments to the command prompt, which tenawa cannot tell from the file. The
            // command is built again without it, and the caller sends it with `say`.
            let launch = agents.launch(&LaunchRequest { prompt: None, ..request })?;
            let mut argv = launch.argv.clone();
            match file {
                ProgramFile::Native(path) => {
                    if args.iter().any(|argument| the_command_prompt_reads(argument)) {
                        return Err(invalid(
                            "On Windows an argument in `args` that holds `&`, `|`, `<`, `>`, `^`, `%`, `!`, a double quote or a line break is refused: the program may hand it to the command prompt, which would read it as a command. Nothing was started.",
                        ));
                    }
                    set_program(&mut argv, &path);
                    let found = Some((path.display().to_string(), program));
                    Ok(Planned { launch, argv, env: BTreeMap::new(), watched: None, found })
                }
                ProgramFile::Batch(path) => {
                    if !args.is_empty() {
                        return Err(invalid(format!(
                            "The program of agent `{}` is a batch file (`.cmd` or `.bat`) on this computer, so `args` are not accepted: the command prompt could read what they hold as commands. Call without `args`.",
                            launch.agent
                        )));
                    }
                    set_program(&mut argv, &path);
                    if argv.iter().any(|argument| the_command_prompt_reads(argument)) {
                        return Err(invalid(format!(
                            "The agent `{}` is not started: its program is a batch file, and the path of that file or one of the fixed arguments of its definition holds a character that the command prompt reads as its own (`&`, `|`, `<`, `>`, `^`, `%`, `!`, a double quote or a line break).",
                            launch.agent
                        )));
                    }
                    let env =
                        BTreeMap::from([(NO_CURRENT_FOLDER.0.to_string(), NO_CURRENT_FOLDER.1.to_string())]);
                    let found = Some((path.display().to_string(), program.clone()));
                    Ok(Planned { launch, argv, env, watched: Some(Watched::Batch(program)), found })
                }
            }
        }
    }
}

/// The command of macOS and Linux: a program named without a folder goes
/// through the launcher (see [`program_kind`]).
fn through_the_launcher(launch: Launch) -> ToolResult<Planned> {
    match launch.argv.first() {
        Some(program) if program_kind(program) == ProgramKind::Misread => {
            return Err(invalid(format!(
                "The agent `{}` cannot be started: its program is named `{program}`, which the launcher {LAUNCHER} would read as an option or a setting; give the agent's command a full path.",
                launch.agent
            )));
        }
        _ => {}
    }
    let bare = launch.argv.first().filter(|program| program_kind(program) != ProgramKind::WithFolder);
    let watched = bare.map(|program| Watched::Launcher(program.clone()));
    let argv = match bare {
        Some(_) => std::iter::once(LAUNCHER.to_string()).chain(launch.argv.iter().cloned()).collect(),
        None => launch.argv.clone(),
    };
    Ok(Planned { launch, argv, env: BTreeMap::new(), watched, found: None })
}

/// `error` without the folder of the program at `path`, which tenawa found itself: the caller
/// never named it, and the engine's words about a refusal may repeat it. The full path is
/// replaced by `name` (its last step: a definition may name a full path); words that still name
/// the folder, in any spelling of its separators and its letters, are not passed on at all.
/// A `path` without a folder (macOS and Linux) changes nothing.
pub(crate) fn without_the_folder(mut error: ToolError, path: &str, name: &str) -> ToolError {
    let Some((folder, _)) = path.rsplit_once(['\\', '/']) else { return error };
    let name = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let message = error.message.replace(path, name);
    let folded = |text: &str| {
        let mut folded = String::new();
        for character in text.to_lowercase().chars() {
            let character = if character == '\\' { '/' } else { character };
            if !(character == '/' && folded.ends_with('/')) {
                folded.push(character);
            }
        }
        folded
    };
    error.message = if folded(&message).contains(&folded(folder)) {
        format!(
            "cannot start `{name}`: the engine refused it, in words that named the folder the program is in, which are not passed on."
        )
    } else {
        message
    };
    error
}

/// Put the full path of the file that was found where the name of the program was.
fn set_program(argv: &mut [String], path: &Path) {
    if let Some(first) = argv.first_mut() {
        *first = path.display().to_string();
    }
}

/// Whether the command prompt reads a character of `text` as its own, also
/// between the quotes a program's arguments are written with.
pub(crate) fn the_command_prompt_reads(text: &str) -> bool {
    text.contains(['&', '|', '<', '>', '^', '%', '!', '"', '\r', '\n'])
}

/// The refusal of Windows for a program that was not found, before anything
/// is started. It never says a full path: a definition's path may name a
/// folder of the account.
fn no_program(call: &Call, launch: &Launch, program: &str, why: NoProgram) -> ToolError {
    let has_folder = program.contains(['/', '\\']);
    let message = match why {
        NoProgram::NotFullPath => {
            return invalid(format!(
                "The agent `{}` cannot be started: its definition names its program relative to a folder; on Windows give the program's name or its full path.",
                launch.agent
            ));
        }
        NoProgram::NotFound if has_folder => format!(
            "cannot start the program of agent `{}`: there is no `.exe`, `.cmd` or `.bat` file at the full path its definition names.",
            launch.agent
        ),
        NoProgram::NotFound => format!("cannot start `{program}`: it is not on the service's search path."),
    };
    let error =
        ToolError::new(ErrorCode::EngineError, message).with_engine_kind(Some(words::PROGRAM_NOT_FOUND));
    if names_another_than_default(call, launch) { noted(error, DEFAULT_AGENT_WAY_OUT) } else { error }
}

/// A terminal that was not started, as far as anybody knows.
#[derive(Debug)]
pub(crate) struct NotStarted {
    pub(crate) error: ToolError,
    /// The engine did not answer in time, or answered with something
    /// unreadable: a terminal may be running all the same.
    pub(crate) may_run: bool,
}

impl NotStarted {
    fn from_engine(error: &EngineError) -> NotStarted {
        let may_run = matches!(error, EngineError::Timeout { .. } | EngineError::Protocol(_));
        NotStarted { error: error.to_tool_error(), may_run }
    }
}

/// Start the agent of `planned` in `folder` as a session tenawa opened, and
/// aim the call at it.
///
/// Where the engine starts something that goes on to start the program (the
/// launcher, or on Windows the command prompt that reads a batch file), it
/// cannot say that the program is missing: the terminal is watched for a
/// moment instead, and when that gave up the terminal is removed again and
/// the start has failed, as it does when the engine cannot start a program.
pub(crate) async fn agent_started(
    call: &Call,
    planned: &Planned,
    folder: &Path,
    name: Option<&str>,
) -> Result<Terminal, NotStarted> {
    let terminal = run(call, planned.argv.clone(), planned.env.clone(), Some(folder), name).await.map_err(
        |mut not_started| {
            if let Some((path, name)) = &planned.found {
                not_started.error = without_the_folder(not_started.error, path, name);
            }
            not_started
        },
    )?;
    let gave_up = match &planned.watched {
        Some(Watched::Launcher(program)) => launcher_gave_up(call, &terminal.address, program).await,
        Some(Watched::Batch(program)) => batch_gave_up(call, &terminal.address, program).await,
        None => None,
    };
    if let Some(mut error) = gave_up {
        if error.engine_kind() == Some(words::PROGRAM_NOT_FOUND)
            && names_another_than_default(call, &planned.launch)
        {
            error = noted(error, DEFAULT_AGENT_WAY_OUT);
        }
        if !ended(call, &terminal.address).await {
            error = noted(error, &format!("The terminal {} could not be removed again.", terminal.address));
        }
        return Err(NotStarted { error, may_run: false });
    }
    call.aim_at(Some(call.host()), Some(&terminal.address));
    Ok(terminal)
}

/// The way out that a start the launcher gave up on ("not found") gets as one more
/// sentence when the computer has a default agent other than the one the call asked
/// for. It says what leaving `agent` out DOES (asks for the default), not what will
/// happen: the default's own program may be missing too, or `default_agent` may name a
/// definition that is gone (the retry then gets `unknown_agent`). The default is not
/// named: which definition is the default is not exposed before a start (the definition
/// names are: `unknown_agent` lists them), and that a default exists is no news to a
/// `full` caller either, so the sentence only says what leaving `agent` out does.
pub(crate) const DEFAULT_AGENT_WAY_OUT: &str =
    "This computer has a default agent: a call that leaves `agent` out asks for that one.";

/// Whether the call asked for an agent whose name is not the computer's default.
/// A call that left `agent` out always started the default, so a launch whose
/// agent differs from the default had its agent named by the call.
fn names_another_than_default(call: &Call, launch: &Launch) -> bool {
    call.settings().default_agent.as_deref().is_some_and(|default| default != launch.agent)
}

/// The exit code of the program in the terminal `id`, when it has ended
/// within `look`. A look the engine does not answer says nothing.
async fn ended_with(call: &Call, id: &str, look: Duration) -> Option<i64> {
    let params = json!({"terminal": id, "timeout": look.as_secs_f64()});
    let limit = Some(look + ANSWER_MARGIN);
    let waited = call.engine().call("terminal.wait", params, limit).await.ok()?;
    waited.get("exit_code").and_then(Value::as_i64)
}

/// Why the batch file `program` in the terminal `id` is a start that failed:
/// it ended with another code than 0 within the look. What that code means is
/// the command prompt's and the file's own, so no cause is claimed beyond its
/// code for a command it does not find.
async fn batch_gave_up(call: &Call, id: &str, program: &str) -> Option<ToolError> {
    let code = ended_with(call, id, BATCH_LOOK).await.filter(|code| *code != 0)?;
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let message = format!(
        "cannot start `{name}`: it is a batch file, and it ended at once with code {code}: something it needs may not be on the engine's search path, or it failed by itself."
    );
    let word = (code == NOT_A_COMMAND).then_some(words::PROGRAM_NOT_FOUND);
    Some(ToolError::new(ErrorCode::EngineError, message).with_engine_kind(word))
}

/// Why the launcher in the terminal `id` could not start `program`, when it
/// has given up by now.
async fn launcher_gave_up(call: &Call, id: &str, program: &str) -> Option<ToolError> {
    let (why, word) = match ended_with(call, id, LAUNCH_LOOK).await? {
        NOT_FOUND => (
            "the program, or an interpreter it needs, was not found on the engine's search path",
            words::PROGRAM_NOT_FOUND,
        ),
        NOT_RUNNABLE => {
            ("what the search path has under that name cannot be run", words::PROGRAM_NOT_RUNNABLE)
        }
        _ => return None,
    };
    Some(
        ToolError::new(ErrorCode::EngineError, format!("cannot start `{program}`: {why}."))
            .with_engine_kind(Some(word)),
    )
}

/// Start `argv` (empty: this computer's own shell) in `folder` as a session
/// tenawa opened: labelled `opened`, without a parent. Where the settings say
/// that the Herdr app shows what tenawa opens, it also gets the app's space
/// label, so that the app lists it.
pub(crate) async fn started(
    call: &Call,
    argv: Vec<String>,
    folder: Option<&Path>,
    name: Option<&str>,
) -> Result<Terminal, NotStarted> {
    run(call, argv, BTreeMap::new(), folder, name).await
}

/// [`started`] with variables added to the program's environment.
async fn run(
    call: &Call,
    argv: Vec<String>,
    env: BTreeMap<String, String>,
    folder: Option<&Path>,
    name: Option<&str>,
) -> Result<Terminal, NotStarted> {
    let mut request = RunRequest::new(argv);
    request.env = env;
    request.cwd = folder.map(|folder| folder.display().to_string());
    request.labels.insert(LABEL_ORIGIN.to_string(), ORIGIN_OPENED.to_string());
    if call.settings().shows_opened_in_herdr() {
        request.labels.insert(LABEL_SPACE.to_string(), PROGRAM.to_string());
    }
    request.name = name.map(str::to_string);
    request.no_parent = true;
    let answer = call
        .engine()
        .call("terminal.run", request.to_params(), Some(START_LIMIT))
        .await
        .map_err(|error| NotStarted::from_engine(&error))?;
    Terminal::from_raw(answer).map_err(|error| NotStarted::from_engine(&error))
}

/// The session object of a started agent: `{id, host, folder, agent,
/// bypass, prompt_sent}`. `bypass` says only whether tenawa added the agent's
/// "do not ask for permission" option; the agent's own settings are not read.
pub(crate) fn session_json(call: &Call, terminal: &Terminal, launch: &Launch, folder: &Path) -> Value {
    json!({
        "id": terminal.address,
        "host": call.host(),
        "folder": folder.display().to_string(),
        "agent": launch.agent,
        "bypass": launch.bypass,
        "prompt_sent": launch.prompt_sent,
    })
}

/// End and remove a terminal this call started. Whether it is gone: the
/// engine removes only a terminal whose program has ended.
pub(crate) async fn ended(call: &Call, id: &str) -> bool {
    let target = json!({"terminal": id});
    let _ = call.engine().call("terminal.kill", target.clone(), Some(UNDO_LIMIT)).await;
    call.engine().call("terminal.rm", target, Some(UNDO_LIMIT)).await.is_ok()
}

/// The error of a start nobody knows the outcome of, saying what was left
/// in place because a session may be running in it.
pub(crate) fn left_in_place(error: ToolError, what: &str) -> ToolError {
    noted(error, &format!("{what} was left in place: a session may be running in it."))
}

/// `error` with a second sentence after its own (the engine's reasons often
/// end without a full stop).
pub(crate) fn noted(mut error: ToolError, note: &str) -> ToolError {
    error.message = format!("{} {note}", sentence(&error.message));
    error
}

/// `text` ending like a sentence.
pub(crate) fn sentence(text: &str) -> String {
    if text.ends_with(['.', '!', '?']) { text.to_string() } else { format!("{text}.") }
}

/// Hand the call, without its `host`, over to the computer `host`, and aim
/// the call at the session that was made there.
pub(crate) async fn handed_over(call: &Call, host: &str, input: &Input) -> ToolResult {
    let mut handed = match input.to_json() {
        Value::Object(fields) => fields,
        _ => Map::new(),
    };
    handed.remove("host");
    let result = call.forward(host, Value::Object(handed)).await?;
    let made = result.get("session").unwrap_or(&result);
    // The answer names the session as this computer shows it
    // (`<host>/<address>`); the history gets the address next to the host.
    let address = made.get("id").and_then(Value::as_str).map(|id| local_address(host, id));
    if let Some(id) = address.filter(|id| is_address(id)) {
        call.aim_at(Some(host), Some(id));
    }
    Ok(result)
}

/// Whether `text` has the shape of an engine address (`t7`). Only such a
/// text is written to the history as a session: never a name or anything
/// else a caller (or another computer) made up.
pub(crate) use crate::context::is_address;

/// `internal` for a folder of this computer that could not be made or removed.
pub(crate) fn disk_failure(what: &str, path: &Path, error: &std::io::Error) -> ToolError {
    ToolError::new(ErrorCode::Internal, format!("Could not {what} {}: {error}.", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_that_starts_an_agent_has_time_for_every_step() {
        assert!(AGENT_START_TIME > START_LIMIT + LAUNCH_LOOK + ANSWER_MARGIN + 2 * UNDO_LIMIT);
        assert!(AGENT_START_TIME > START_LIMIT + BATCH_LOOK + ANSWER_MARGIN + 2 * UNDO_LIMIT);
    }

    #[test]
    fn a_full_path_in_a_refusal_gives_way_to_the_name_and_the_rest_of_the_words_stays() {
        let said = |path: &str, name: &str, message: &str| {
            without_the_folder(ToolError::new(ErrorCode::EngineError, message), path, name).message
        };
        // Plain texts: the same on every system.
        assert_eq!(
            said(r"C:\tools\native.exe", "native", r"cannot start C:\tools\native.exe: access denied"),
            "cannot start native: access denied"
        );
        // A definition that names a full path: its last step is the name.
        assert_eq!(
            said(r"C:\npm\agent.cmd", r"C:\npm\agent", r"C:\npm\agent.cmd was not run"),
            "agent was not run"
        );
        // A program without a folder (macOS and Linux): nothing changes.
        assert_eq!(said("git", "git.exe", "git failed"), "git failed");
    }

    #[test]
    fn only_engine_addresses_are_addresses() {
        for text in ["t1", "t42", "t18446744073709551615"] {
            assert!(is_address(text), "{text}");
        }
        for text in ["", "t", "review", "t1x", "T1", "mb/t1", "t-1", "t 1", "t123456789012345678901"] {
            assert!(!is_address(text), "{text}");
        }
    }

    #[test]
    fn only_an_unanswered_or_unreadable_start_may_be_running() {
        let timeout = EngineError::Timeout { method: "terminal.run".into(), limit: START_LIMIT };
        assert!(NotStarted::from_engine(&timeout).may_run);
        assert!(NotStarted::from_engine(&EngineError::Protocol("bad".into())).may_run);
        let down = EngineError::Down { reason: "no socket".into() };
        let not_started = NotStarted::from_engine(&down);
        assert!(!not_started.may_run);
        assert_eq!(not_started.error.code, ErrorCode::EngineDown);
    }

    #[test]
    fn what_was_left_is_named_in_the_message() {
        let error = left_in_place(ToolError::new(ErrorCode::Timeout, "No answer."), "The folder /w/app");
        assert_eq!(error.code, ErrorCode::Timeout);
        assert_eq!(
            error.message,
            "No answer. The folder /w/app was left in place: a session may be running in it."
        );
        // The engine's reasons often end without a full stop.
        let error = noted(ToolError::new(ErrorCode::EngineError, "t6 is still running"), "It was left.");
        assert_eq!(error.message, "t6 is still running. It was left.");
        assert_eq!(sentence("really?"), "really?");
    }
}
