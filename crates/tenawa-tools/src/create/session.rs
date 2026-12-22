//! What the creating tools share: settling how an agent starts, starting a
//! terminal as an `opened` session, ending one this call started, and
//! handing a call over to another computer.

use super::words;
use crate::input::invalid;
use crate::{Call, Input, Kind};
use serde_json::{Map, Value, json};
use std::path::Path;
use std::time::Duration;
use tenawa_agents::{Launch, LaunchRequest, MAX_EXTRA_ARGS, MAX_NAME_LEN};
use tenawa_core::engine::{LABEL_ORIGIN, LABEL_SPACE, ORIGIN_OPENED};
use tenawa_core::names::PROGRAM;
use tenawa_core::{ErrorCode, StartMode, ToolError, ToolResult};
use tenawa_engine::{EngineError, LAUNCHER, ProgramKind, RunRequest, Terminal, program_kind};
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

/// The command that starts the agent a call asks for, in the mode it asks
/// for. Nothing is started and nothing is guessed: a start mode or an agent
/// that neither the call nor the settings name is `invalid_input`.
///
/// `has_bypass` says whether the tool has a `bypass` input (only then the
/// message offers it as a way out).
pub(crate) fn planned(call: &Call, input: &Input, has_bypass: bool) -> ToolResult<Launch> {
    let settings = call.settings();
    let mode = match (input.flag("bypass"), settings.start_mode) {
        (Some(bypass), _) => StartMode::from_bypass(bypass),
        (None, Some(mode)) => mode,
        (None, None) => {
            let way_out = if has_bypass { ", or pass `bypass` in the call" } else { "" };
            return Err(invalid(format!(
                "The start mode has not been chosen yet: choose it with `tenawa setup --start-mode ask|bypass` (or `start_mode` in the settings file){way_out}."
            )));
        }
    };
    let agent = input.text("agent");
    if agent.is_none() && settings.default_agent.is_none() {
        return Err(invalid(
            "No agent was given and no default agent has been chosen yet: pass `agent` in the call, or choose a default with `tenawa setup --default-agent <name>` (or `default_agent` in the settings file).",
        ));
    }
    let args: Vec<String> = input.texts("args").unwrap_or_default().into_iter().map(str::to_string).collect();
    let launch = call.agents().launch(&LaunchRequest {
        agent,
        default_agent: settings.default_agent.as_deref().unwrap_or_default(),
        prompt: input.text("prompt"),
        mode,
        args: &args,
    })?;
    match launch.argv.first() {
        Some(program) if program_kind(program) == ProgramKind::Misread => Err(invalid(format!(
            "The agent `{}` cannot be started: its program is named `{program}`, which the launcher {LAUNCHER} would read as an option or a setting; give the agent's command a full path.",
            launch.agent
        ))),
        _ => Ok(launch),
    }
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

/// Start the agent of `launch` in `folder` as a session tenawa opened, and
/// aim the call at it.
///
/// A program named without a folder is started through the launcher (see
/// [`program_kind`]). The engine then starts the launcher, not the program,
/// so it cannot say that the program is missing: the launcher is watched for
/// a moment instead, and when it gave up the terminal is removed again and
/// the start has failed, as it does when the engine cannot start a program.
pub(crate) async fn agent_started(
    call: &Call,
    launch: &Launch,
    folder: &Path,
    name: Option<&str>,
) -> Result<Terminal, NotStarted> {
    let bare = launch.argv.first().filter(|program| program_kind(program) != ProgramKind::WithFolder);
    let argv = match bare {
        Some(_) => std::iter::once(LAUNCHER.to_string()).chain(launch.argv.iter().cloned()).collect(),
        None => launch.argv.clone(),
    };
    let terminal = started(call, argv, Some(folder), name).await?;
    if let Some(program) = bare
        && let Some(mut error) = launcher_gave_up(call, &terminal.address, program).await
    {
        if error.engine_kind() == Some(words::PROGRAM_NOT_FOUND) && names_another_than_default(call, launch) {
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

/// Why the launcher in the terminal `id` could not start `program`, when it
/// has given up by now. A look the engine does not answer says nothing.
async fn launcher_gave_up(call: &Call, id: &str, program: &str) -> Option<ToolError> {
    let params = json!({"terminal": id, "timeout": LAUNCH_LOOK.as_secs_f64()});
    let limit = Some(LAUNCH_LOOK + ANSWER_MARGIN);
    let waited = call.engine().call("terminal.wait", params, limit).await.ok()?;
    let (why, word) = match waited.get("exit_code").and_then(Value::as_i64)? {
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
    let mut request = RunRequest::new(argv);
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
