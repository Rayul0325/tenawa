//! What the tests of the real `tenawa.exe serve` on Windows (`crates/tenawa/tests/windows_serve.rs`) decide, as pure
//! functions, so that the decisions are tested on every operating system (the tests that use them run on the GitHub
//! runner only).
//!
//! The rule of those tests: a test ends `ok` only when it showed its claim. A line that says `unknown` is for the
//! one thing a test cannot control, named below, and nothing else; every other outcome is a failure whose text says
//! what was seen (an exit code, a fixed word, a count) and never the name or the value of the pipe.
//!
//! - [`judge_serve_shutdown`]: a service that got the break must end with code 0 and say it stopped. Only "the
//!   sender could not send the break" is `unknown`.
//! - [`judge_job_of_a_service_that_started_nothing`]: the job of a service whose settings say `engine_start = self`
//!   holds the service and, at most, console hosts.
//! - [`judge_job_of_a_service_that_started_the_engine`]: the job of a service whose settings say `engine_start =
//!   self` holds the service and the process that serves the engine's pipe (found by its number, not by its image
//!   name: the guard in front of the engine and the engine are both `herdr-core.exe`).
//! - [`judge_planted_pipe`]: a pipe planted under the service's name gets no byte, and the command line says, in the
//!   sentence of the way that the planted end saw, that it met that pipe (refused on opening, or refused after the
//!   check); any other sentence means it never looked at the planted pipe and fails.
//! - [`judge_cli_at_high`]: a command line at the high level talks to the service at the ordinary level.

use crate::rig::{RigError, SenderSaid};

/// What the test of the break decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shutdown {
    /// The service received the break and stopped as it should: the line to print.
    Seen(String),
    /// The sender could not send the break (the rig's own failure): the line to print, `SERVE-SHUTDOWN=unknown ...`.
    Unknown(String),
    /// The service did not do what a service that got the break does: why, for the failure.
    Failed(String),
}

/// The line the service says when it got the break (see `service_windows.rs`), and the one it ends with.
const RECEIVED: &str = "Ctrl+Break received";
const STOPPED: &str = "service stopped";

/// Judge the end of a service that was sent `CTRL_BREAK`. `ended` is what waiting for it gave (its exit code, nothing
/// when it was still there at the limit, or the error of the wait), `said` what the service wrote to its standard error
/// and `sender` what the helper that sends the break reported.
///
/// The service is judged first, by what it said itself (as the stand-in service is, `rig::shutdown_line`): when it
/// says it received the break, or when the sender says it sent it, the service must end with code 0 having said it
/// stopped. When neither says so (the break was never sent), the line is `unknown` and carries the sender's report.
pub fn judge_serve_shutdown(
    ended: &Result<Option<u32>, RigError>,
    said: &str,
    sender: &SenderSaid,
) -> Shutdown {
    let received = said.contains(RECEIVED);
    if !received && !sender.sent {
        return Shutdown::Unknown(format!(
            "SERVE-SHUTDOWN=unknown send: the sender could not send the break and the service did not receive one; {}",
            one_line(&sender.note)
        ));
    }
    match ended {
        Ok(Some(0)) if received && said.contains(STOPPED) => Shutdown::Seen(format!(
            "SERVE-SHUTDOWN=seen exit=0 said-it-stopped a-new-serve-started-and-answered ({})",
            one_line(&sender.note)
        )),
        Ok(Some(0)) => Shutdown::Failed(format!(
            "the service ended with 0 but did not say both `{RECEIVED}` and `{STOPPED}`: it said: {}",
            one_line(said)
        )),
        Ok(Some(code)) => Shutdown::Failed(format!(
            "the service got the break and ended with {code}, not 0; it said: {}",
            one_line(said)
        )),
        Ok(None) => Shutdown::Failed(format!(
            "the service did not end after the break within the limit (the break was {}); it said: {}",
            if received { "received" } else { "sent" },
            one_line(said)
        )),
        Err(error) => Shutdown::Failed(format!(
            "waiting for the service failed ({}: {})",
            error.step,
            one_line(&error.reason)
        )),
    }
}

/// Text on one line, short enough for a line of a log.
fn one_line(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    flat.chars().take(600).collect()
}

/// The image names (file names, lower case) of programs that only host a console window. A service that has a
/// console has one of these next to it in its job; they are not programs the service started on its own account.
pub const CONSOLE_HOSTS: [&str; 2] = ["conhost.exe", "openconsole.exe"];

/// Judge the processes of the job of a service that was told not to start an engine. `own` is the process number
/// of the service, `listed` every process of the job as `(number, image file name when it could be read)`.
/// The service must be there; every other process must be a console host by its image name (the name alone, in
/// lower case: no path and no user name is ever kept). Returns how many console hosts there were; the failure names
/// the images of the others (an engine, for one) and counts the ones that could not be read.
///
/// # Errors
///
/// Why the job does not show that nothing was started.
pub fn judge_job_of_a_service_that_started_nothing(
    own: u32,
    listed: &[(u32, Option<String>)],
) -> Result<usize, String> {
    if !listed.iter().any(|(pid, _)| *pid == own) {
        return Err(format!(
            "the service (process {own}) is not among the {} processes of its job",
            listed.len()
        ));
    }
    let mut hosts = 0usize;
    let mut others: Vec<String> = Vec::new();
    for (pid, image) in listed.iter().filter(|(pid, _)| *pid != own) {
        match image.as_deref().map(str::to_ascii_lowercase) {
            Some(name) if CONSOLE_HOSTS.contains(&name.as_str()) => hosts += 1,
            Some(name) => others.push(format!("process {pid} runs {name}")),
            None => others.push(format!("process {pid} runs an image that could not be read")),
        }
    }
    if others.is_empty() {
        Ok(hosts)
    } else {
        Err(format!("the service started something: {}", others.join("; ")))
    }
}

/// What the job of a service that started the engine held, besides the service and the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartedJob {
    /// Console hosts (the service and the engine each have a console).
    pub console_hosts: usize,
    /// Everything else (what the engine runs for a session, for one).
    pub others: usize,
}

/// Judge the processes of the job of a service that started the engine. `own` is the process number of the
/// service, `engine` the process number of the process that serves the engine's pipe (the one the space holds a
/// handle to), `listed` every process of the job as `(number, image file name when it could be read)`.
///
/// The service must be there, and so must the engine: that the process which serves the pipe is inside the job of
/// the service is what shows that the service started it (nothing else of the test ever started an engine of that
/// session). The engine is found by its NUMBER, and its image must be `herdr-core.exe`: the guard in front of the
/// engine has the same image name, so a count of images by name would mix the two up (what is judged is the one
/// process that the caller names, and not that no other `herdr-core.exe` is listed). Nothing else is judged: a
/// console host or a program that the engine runs for a session is no failure, and the job is not asked whether the
/// guard has ended.
///
/// # Errors
///
/// Why the job does not show that the service started the engine.
pub fn judge_job_of_a_service_that_started_the_engine(
    own: u32,
    engine: u32,
    listed: &[(u32, Option<String>)],
) -> Result<StartedJob, String> {
    if !listed.iter().any(|(pid, _)| *pid == own) {
        return Err(format!(
            "the service (process {own}) is not among the {} processes of its job",
            listed.len()
        ));
    }
    if engine == own {
        return Err(format!(
            "the process that serves the engine's pipe is the service itself (process {own})"
        ));
    }
    let Some((_, image)) = listed.iter().find(|(pid, _)| *pid == engine) else {
        return Err(format!(
            "the process that serves the engine's pipe (process {engine}) is not among the {} processes of the job of the service: the service did not start it",
            listed.len()
        ));
    };
    match image.as_deref().map(str::to_ascii_lowercase) {
        Some(name) if name == "herdr-core.exe" => {}
        Some(name) => {
            return Err(format!("the process that serves the engine's pipe (process {engine}) runs {name}"));
        }
        None => {
            return Err(format!(
                "the process that serves the engine's pipe (process {engine}) runs an image that could not be read"
            ));
        }
    }
    let rest = listed.iter().filter(|(pid, _)| *pid != own && *pid != engine);
    let console_hosts = rest
        .clone()
        .filter(|(_, image)| {
            image.as_deref().is_some_and(|name| CONSOLE_HOSTS.contains(&name.to_ascii_lowercase().as_str()))
        })
        .count();
    Ok(StartedJob { console_hosts, others: rest.count() - console_hosts })
}

/// The sentence of the command line when the pipe with the service's name exists and this account may not open it
/// (`channel/pipe.rs`, `may_not_open`): the system refused the opening, nothing was sent.
pub const SAID_MAY_NOT_OPEN: &str = "this account may not open it. Nothing was sent.";

/// The sentence of the command line when it opened a pipe with the service's name, read its security and found it not
/// this account's alone (`channel/pipe.rs`, the refusal after the check): nothing was sent to it.
pub const SAID_NOT_THE_ACCOUNTS_ALONE: &str = "but it is not this account's alone";

/// Judge the planted-pipe part of the test of a name that is taken: `connected` and `bytes` are what the planted end
/// saw (a client opened it; how many bytes that client sent), `exit_code`, `error` and `message` what the command line
/// said. Returns how it went, and only for the two ways that mean the command line really met the planted pipe:
/// `planted=not-opened` (the system refused it the opening: nobody connected, and the sentence is the one of
/// [`SAID_MAY_NOT_OPEN`]) or `planted=refused-after-check` (it opened it, read its security and refused: somebody
/// connected, and the sentence is the one of [`SAID_NOT_THE_ACCOUNTS_ALONE`] with "Nothing was sent to it").
///
/// # Errors
///
/// A byte reached the planted pipe; the command line did not end with the failing exit code and `server_unreachable`;
/// or its sentence is not the one of the way that the planted end saw (a sentence such as "no pipe with its name
/// exists", "no value file" or "busy" would mean that the command line never looked at the planted pipe). The failure
/// says fixed words and lengths, never the sentence.
pub fn judge_planted_pipe(
    connected: bool,
    bytes: usize,
    exit_code: u32,
    error: Option<&str>,
    message: &str,
) -> Result<&'static str, String> {
    if bytes != 0 {
        return Err(format!("the planted pipe received {bytes} bytes"));
    }
    if exit_code != 1 || error != Some("server_unreachable") {
        return Err(format!(
            "the command line ended with {exit_code} and the error code {}, not 1 and `server_unreachable`",
            error.unwrap_or("(none)")
        ));
    }
    let (way, wanted_sentence) = if connected {
        ("planted=refused-after-check", SAID_NOT_THE_ACCOUNTS_ALONE)
    } else {
        ("planted=not-opened", SAID_MAY_NOT_OPEN)
    };
    let sentence_ok =
        message.contains(wanted_sentence) && (!connected || message.contains("Nothing was sent to it"));
    if sentence_ok {
        Ok(way)
    } else {
        Err(format!(
            "the command line did not say what the way `{way}` means: its sentence ({} bytes, not printed; it is the sentence of: {}) is not the one of that way, so it may never have met the planted pipe",
            message.len(),
            kind_of_sentence(message)
        ))
    }
}

/// A fixed word for the sentence of the command line, so that a failure says which way the command went without
/// printing the sentence (`channel/pipe.rs` has them all; none holds a name or a value).
pub fn kind_of_sentence(message: &str) -> &'static str {
    const KINDS: [(&str, &str); 10] = [
        ("no pipe with its name exists", "no-pipe-with-the-name"),
        ("the data folder is not there", "no-data-folder"),
        ("has no `service-pipe` file", "no-value-file"),
        ("`service-pipe` file is not this account's alone", "value-file-or-folder-not-the-accounts-alone"),
        ("the file that holds the name of its pipe could not be read", "value-file-unreadable"),
        ("stayed in use", "busy"),
        ("could not be opened", "open-failed"),
        ("could not be checked", "check-failed"),
        ("may not open it", "may-not-open"),
        ("but it is not this account's alone", "pipe-not-the-accounts-alone"),
    ];
    KINDS.iter().find(|(part, _)| message.contains(part)).map_or("another-sentence", |(_, word)| word)
}

/// What a command line at the high level did when it asked the service at the ordinary level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighTalk {
    /// The exit code of `status --json` (`None`: it ended without one).
    pub status_exit: Option<i32>,
    /// Whether `status` said the service runs.
    pub status_running: bool,
    /// What `status` said went wrong, if it said (`last_error`).
    pub status_error: String,
    /// The exit code of `overview`.
    pub overview_exit: Option<i32>,
    /// Whether `overview` answered with a list of sessions.
    pub overview_answered: bool,
    /// Whether the list holds the session that the test opened in the engine of its space (by its id): a list that
    /// answers but lacks it did not come from the engine.
    pub overview_lists_the_session: bool,
    /// What `overview` said when it did not answer (its error sentence).
    pub overview_said: String,
}

/// Judge it: the command line at the high level must talk to the service at the ordinary level (decision 0103), so
/// anything else is a failure whose text has both exit codes and the sentences the commands said (the commands name
/// no pipe).
///
/// # Errors
///
/// The command line did not talk.
pub fn judge_cli_at_high(talk: &HighTalk) -> Result<String, String> {
    if talk.status_exit == Some(0)
        && talk.status_running
        && talk.overview_exit == Some(0)
        && talk.overview_answered
        && talk.overview_lists_the_session
    {
        return Ok("CLI-AT-HIGH=talks status=running overview=listed-the-session".to_string());
    }
    let cut = |text: &str| -> String { one_line(text).chars().take(300).collect() };
    Err(format!(
        "a command line at the high level did not talk to the service at the ordinary level: `status` ended with {:?} (the service {}; it said: {}); `overview` ended with {:?} ({}, the session of the test {} among its rows; it said: {})",
        talk.status_exit,
        if talk.status_running { "runs" } else { "was not reached" },
        cut(&talk.status_error),
        talk.overview_exit,
        if talk.overview_answered { "answered" } else { "gave no list" },
        if talk.overview_lists_the_session { "was" } else { "was not" },
        cut(&talk.overview_said),
    ))
}

/// What the real `tenawa mcp` said over standard input at the ordinary level, as the test read it from the lines it
/// printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StdioSaid {
    /// The names `tools/list` gave, in the order given.
    pub listed: Vec<String>,
    /// The `screen` of the answer to `look` (`None`: no screen in the answer).
    pub look_screen: Option<String>,
    /// The error code of the answer to a changing tool called by its name (`None`: it was not an error).
    pub change_error: Option<String>,
    /// The words of that error.
    pub change_words: String,
    /// The screen of the session as the command line read it before the changing call, and after it.
    pub screen_before: String,
    pub screen_after: String,
}

/// Judge it: `tools/list` names exactly the tools that Windows can do (`expected`, as the table of the
/// tool list says them; no tool twice), `look` answers with the screen that shows `42`, and a tool that changes
/// something, called by its name although it is not listed, is `unsupported` in words that say Windows, and the
/// screen is the same after it. Anything else is a failure whose text says what was seen (names, a code, never a
/// screen). `hide` is applied to every text of the program that a failure quotes, BEFORE it is cut to a line (a path
/// cut in the middle leaves a piece that no hidden form matches).
///
/// # Errors
///
/// What the server did not show.
pub fn judge_stdio_mcp(
    said: &StdioSaid,
    expected: &[&str],
    hide: &dyn Fn(&str) -> String,
) -> Result<String, String> {
    let mut listed: Vec<&str> = said.listed.iter().map(String::as_str).collect();
    let count = listed.len();
    listed.sort_unstable();
    let mut wanted: Vec<&str> = expected.to_vec();
    wanted.sort_unstable();
    if listed != wanted {
        let extra: Vec<&str> = listed.iter().copied().filter(|name| !wanted.contains(name)).collect();
        let missing: Vec<&str> = wanted.iter().copied().filter(|name| !listed.contains(name)).collect();
        return Err(hide(&format!(
            "`tools/list` of the stdio server does not name exactly the tools of the table: {count} listed, {} expected; listed and not expected: {extra:?}; expected and not listed: {missing:?}",
            wanted.len()
        )));
    }
    match said.look_screen.as_deref() {
        Some(screen) if screen.contains("42") => {}
        Some(_) => return Err("`look` over stdio answered with a screen that does not show 42".to_string()),
        None => return Err("`look` over stdio answered without a screen".to_string()),
    }
    match said.change_error.as_deref() {
        Some("unsupported") if said.change_words.contains("Windows") => {}
        Some("unsupported") => {
            return Err(format!(
                "a changing tool called by name over stdio was `unsupported` in words that do not say Windows: {}",
                one_line(&hide(&said.change_words))
            ));
        }
        Some(other) => {
            return Err(format!(
                "a changing tool called by name over stdio was refused as `{other}`, not `unsupported`: {}",
                one_line(&hide(&said.change_words))
            ));
        }
        None => return Err("a changing tool called by name over stdio was not refused".to_string()),
    }
    if said.screen_before.trim_end() != said.screen_after.trim_end() {
        return Err(
            "the screen of the session is not the same after the changing call was refused".to_string()
        );
    }
    Ok(format!(
        "STDIO-MCP=listed {count} tools of the table, look showed 42, a tool outside the table called by name was unsupported and the screen did not change"
    ))
}

/// What `tenawa mcp` did in the thirty seconds after its input was closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StdioEnd {
    /// It ended, with this exit code.
    Ended(u32),
    /// It was still running when the wait was over (the job ended it).
    StillRunning,
    /// The wait itself failed (the rig could not ask the handle): what the rig said.
    WaitFailed(String),
}

/// The word that the line says when the server did not end within the wait.
pub const STDIO_STILL_RUNNING: &str = "still-running-after-its-input-closed";

/// Judge how the stdio server ended when its input closed, in fixed words. It ended with 0: the good line. It ended
/// with another code: a failure (the sources leave only a defect of the server for that). It was still running: a
/// failure that says [`STDIO_STILL_RUNNING`]. A wait that failed is its own failure. `disconnect` is the kind of the
/// error that closing the input gave, if it gave one: it is in the line, whatever the outcome.
///
/// Strict since run 50120745509 (2026-12-18), which showed the good line on a Windows runner; before it, a server
/// that was still running after the wait only said its word and did not fail the test (the earlier run, 50100158028,
/// had seen it still running, which was the fault of the way the test closed its end of the pipe). Making it strict
/// removes an outcome that the last run did not take.
///
/// # Errors
///
/// An exit code other than 0, a server that was still running after the wait, or a wait that failed.
pub fn judge_stdio_end(end: &StdioEnd, disconnect: Option<&str>) -> Result<String, String> {
    let note = disconnect.map_or_else(String::new, |kind| format!("; the-disconnect-failed kind={kind}"));
    match end {
        StdioEnd::Ended(0) => Ok(format!("the server ended with 0 when its input closed{note}")),
        StdioEnd::Ended(code) => Err(format!(
            "the server ended with {code} when its input closed (only a defect of the server ends it with another code than 0){note}"
        )),
        StdioEnd::StillRunning => Err(format!("{STDIO_STILL_RUNNING} (30 s; the job ended it){note}")),
        StdioEnd::WaitFailed(why) => {
            Err(format!("the wait for the end of the server failed: {}{note}", one_line(why)))
        }
    }
}

/// The state that `tenawa doctor` says for an engine whose pipe Windows refused to open, and the two parts of the
/// sentence that follows (`cli/doctor.rs` has them; `crates/tenawa/src/cli/doctor.rs` pins them there, where both
/// are visible).
pub const DOCTOR_STATE: &str = "cannot be opened (access denied)";
pub const DOCTOR_LIKELY: &str = "the likely cause is an engine that was started in an administrator window";
pub const DOCTOR_WAY_OUT: &str = "start it again from an ordinary window";

/// Judge `tenawa doctor` at the ordinary level against an engine that was started at the high level (what an
/// administrator window gives): the line of the engine says the state, the sentence names the likely cause and the
/// way out, nothing of the pipe is printed, and the same engine is running as far as the high level can tell (the
/// `doctor` of this process, which is at the high level, says it runs). `hide` is applied to every text of `doctor` that
/// a failure quotes, before it is cut to a line.
///
/// # Errors
///
/// What `doctor` did not say.
pub fn judge_doctor_at_medium(
    medium_exit: Option<u32>,
    medium: &str,
    high: &str,
    hide: &dyn Fn(&str) -> String,
) -> Result<String, String> {
    let engine_line =
        |text: &str| text.lines().find(|line| line.contains("Engine")).unwrap_or("").to_string();
    let ordinary = engine_line(medium);
    if medium_exit.is_none() {
        return Err("`doctor` at the ordinary level ended without an exit code".to_string());
    }
    if medium.contains("herdr-core") || medium.contains(r"\\.\pipe") {
        return Err("`doctor` at the ordinary level printed the name of a pipe".to_string());
    }
    if !ordinary.contains(DOCTOR_STATE) {
        return Err(format!(
            "the line of the engine in `doctor` at the ordinary level does not say `{DOCTOR_STATE}`: {}",
            one_line(&hide(&ordinary))
        ));
    }
    if !medium.contains(DOCTOR_LIKELY) || !medium.contains(DOCTOR_WAY_OUT) {
        return Err(format!(
            "`doctor` at the ordinary level does not name the likely cause and the way out (it said: {})",
            one_line(&hide(medium))
        ));
    }
    let raised = engine_line(high);
    if !raised.contains("running") || raised.contains("not running") || raised.contains(DOCTOR_STATE) {
        return Err(format!(
            "`doctor` at the high level does not say the engine runs, so the refusal at the ordinary level is not shown to be about its level: {}",
            one_line(&hide(&raised))
        ));
    }
    Ok(format!(
        "DOCTOR-AT-MEDIUM=named exit={} engine=cannot-be-opened likely-cause=administrator-window way-out=ordinary-window same-engine-at-high=running",
        medium_exit.unwrap_or_default()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::step;

    fn sent() -> SenderSaid {
        SenderSaid::from_output(Some(0), "BREAK=sent\n", "", "")
    }

    fn not_sent() -> SenderSaid {
        SenderSaid::from_output(Some(1), "", "", "no console")
    }

    const GOOD: &str =
        "tenawa: service ready\ntenawa: Ctrl+Break received, shutting down\ntenawa: service stopped\n";

    #[test]
    fn a_service_that_got_the_break_and_ended_with_0_having_said_so_is_seen() {
        let judged = judge_serve_shutdown(&Ok(Some(0)), GOOD, &sent());
        assert!(
            matches!(&judged, Shutdown::Seen(line) if line.starts_with("SERVE-SHUTDOWN=seen exit=0 ")),
            "{judged:?}"
        );
        // The service's own words decide even when the sender reported nothing.
        let judged = judge_serve_shutdown(&Ok(Some(0)), GOOD, &not_sent());
        assert!(matches!(judged, Shutdown::Seen(_)), "{judged:?}");
    }

    #[test]
    fn a_service_that_got_the_break_and_ended_with_another_code_is_a_failure_not_unknown() {
        for sender in [sent(), not_sent()] {
            let judged = judge_serve_shutdown(&Ok(Some(1)), GOOD, &sender);
            assert!(
                matches!(&judged, Shutdown::Failed(why) if why.contains("ended with 1, not 0")),
                "{judged:?}"
            );
        }
        // Sent, not said: still a failure.
        let judged = judge_serve_shutdown(&Ok(Some(3)), "tenawa: service ready\n", &sent());
        assert!(matches!(judged, Shutdown::Failed(_)), "{judged:?}");
    }

    #[test]
    fn a_service_that_does_not_end_or_ends_without_its_words_is_a_failure() {
        let judged = judge_serve_shutdown(&Ok(None), GOOD, &sent());
        assert!(matches!(&judged, Shutdown::Failed(why) if why.contains("did not end")), "{judged:?}");
        let judged = judge_serve_shutdown(&Ok(Some(0)), "tenawa: service ready\n", &sent());
        assert!(matches!(&judged, Shutdown::Failed(why) if why.contains("did not say both")), "{judged:?}");
        let judged =
            judge_serve_shutdown(&Ok(Some(0)), "tenawa: Ctrl+Break received, shutting down\n", &sent());
        assert!(matches!(judged, Shutdown::Failed(_)), "{judged:?}");
        let judged = judge_serve_shutdown(&Err(RigError::new(step::WAIT, "no handle")), GOOD, &sent());
        assert!(
            matches!(&judged, Shutdown::Failed(why) if why.contains("waiting for the service failed")),
            "{judged:?}"
        );
    }

    #[test]
    fn only_a_break_that_was_never_sent_is_unknown() {
        for ended in [Ok(None), Ok(Some(0)), Ok(Some(5)), Err(RigError::new(step::WAIT, "x"))] {
            let judged = judge_serve_shutdown(&ended, "tenawa: service ready\n", &not_sent());
            assert!(
                matches!(&judged, Shutdown::Unknown(line) if line.starts_with("SERVE-SHUTDOWN=unknown send: ") && !line.contains('\n')),
                "{ended:?}: {judged:?}"
            );
        }
        // The sender said it did not run at all.
        let judged = judge_serve_shutdown(&Ok(None), "", &SenderSaid::did_not_run("no helper"));
        assert!(matches!(judged, Shutdown::Unknown(_)), "{judged:?}");
    }

    fn job(list: &[(u32, Option<&str>)]) -> Vec<(u32, Option<String>)> {
        list.iter().map(|(pid, image)| (*pid, image.map(str::to_string))).collect()
    }

    #[test]
    fn a_job_of_the_service_alone_or_with_console_hosts_shows_that_nothing_was_started() {
        assert_eq!(judge_job_of_a_service_that_started_nothing(7, &job(&[(7, Some("tenawa.exe"))])), Ok(0));
        let with_hosts =
            job(&[(7, Some("tenawa.exe")), (8, Some("conhost.exe")), (9, Some("OpenConsole.EXE"))]);
        assert_eq!(judge_job_of_a_service_that_started_nothing(7, &with_hosts), Ok(2));
        // The service itself may be any image: it is found by its number.
        assert_eq!(judge_job_of_a_service_that_started_nothing(7, &job(&[(7, None)])), Ok(0));
    }

    #[test]
    fn a_job_with_an_engine_or_an_unreadable_image_or_without_the_service_does_not() {
        let engine = job(&[(7, Some("tenawa.exe")), (8, Some("herdr-core.exe"))]);
        let why = judge_job_of_a_service_that_started_nothing(7, &engine).unwrap_err();
        assert!(why.contains("process 8 runs herdr-core.exe"), "{why}");
        let unreadable = job(&[(7, Some("tenawa.exe")), (8, None)]);
        let why = judge_job_of_a_service_that_started_nothing(7, &unreadable).unwrap_err();
        assert!(why.contains("could not be read"), "{why}");
        let missing = job(&[(8, Some("conhost.exe"))]);
        let why = judge_job_of_a_service_that_started_nothing(7, &missing).unwrap_err();
        assert!(why.contains("not among"), "{why}");
        // A name that only contains a console host's name is not one.
        let lookalike = job(&[(7, Some("tenawa.exe")), (8, Some("not-conhost.exe"))]);
        assert!(judge_job_of_a_service_that_started_nothing(7, &lookalike).is_err());
        // A path is never kept: only the name that was given is said.
        assert!(!why.contains('\\'));
    }

    #[test]
    fn the_engine_is_found_in_the_job_of_the_service_by_its_number_and_not_by_the_name_of_its_image() {
        // The guard ran first and has ended (it is not listed); the engine is the process that serves the pipe.
        let started = job(&[(7, Some("tenawa.exe")), (8, Some("conhost.exe")), (9, Some("herdr-core.exe"))]);
        assert_eq!(
            judge_job_of_a_service_that_started_the_engine(7, 9, &started),
            Ok(StartedJob { console_hosts: 1, others: 0 })
        );
        // What the engine runs for a session is no failure, and is counted apart from the hosts.
        let with_session = job(&[
            (7, Some("tenawa.exe")),
            (9, Some("Herdr-Core.exe")),
            (10, Some("cmd.exe")),
            (11, Some("OpenConsole.exe")),
            (12, None),
        ]);
        assert_eq!(
            judge_job_of_a_service_that_started_the_engine(7, 9, &with_session),
            Ok(StartedJob { console_hosts: 1, others: 2 })
        );
    }

    #[test]
    fn a_job_without_the_engine_that_serves_the_pipe_does_not_show_that_the_service_started_it() {
        // A second process with the same image name is no engine: the one that serves the pipe is not in the job.
        let guard_left_behind = job(&[(7, Some("tenawa.exe")), (8, Some("herdr-core.exe"))]);
        let why = judge_job_of_a_service_that_started_the_engine(7, 9, &guard_left_behind).unwrap_err();
        assert!(why.contains("process 9") && why.contains("did not start it"), "{why}");
        let why = judge_job_of_a_service_that_started_the_engine(7, 8, &job(&[(8, Some("herdr-core.exe"))]))
            .unwrap_err();
        assert!(why.contains("not among"), "{why}");
        let why = judge_job_of_a_service_that_started_the_engine(7, 7, &job(&[(7, Some("tenawa.exe"))]))
            .unwrap_err();
        assert!(why.contains("the service itself"), "{why}");
        let other_image = job(&[(7, Some("tenawa.exe")), (9, Some("cmd.exe"))]);
        let why = judge_job_of_a_service_that_started_the_engine(7, 9, &other_image).unwrap_err();
        assert!(why.contains("runs cmd.exe"), "{why}");
        let unreadable = job(&[(7, Some("tenawa.exe")), (9, None)]);
        let why = judge_job_of_a_service_that_started_the_engine(7, 9, &unreadable).unwrap_err();
        assert!(why.contains("could not be read"), "{why}");
        // A name that only contains the engine's is not it.
        let lookalike = job(&[(7, Some("tenawa.exe")), (9, Some("not-herdr-core.exe"))]);
        assert!(judge_job_of_a_service_that_started_the_engine(7, 9, &lookalike).is_err());
    }

    const NOT_OPENED: &str = "A pipe with the name of the tenawa service exists and this account may not open it. Nothing was sent. If it is not yours, delete the `service-pipe` file";
    const REFUSED: &str = "A pipe with the name of the tenawa service exists, but it is not this account's alone (its access list is wider). Nothing was sent to it. If it is not yours";
    const NOT_RUNNING: &str =
        "The tenawa service is not running: no pipe with its name exists. Start it with `tenawa serve`.";

    #[test]
    fn a_planted_pipe_is_judged_by_the_way_the_command_line_met_it_and_says_so() {
        assert_eq!(
            judge_planted_pipe(false, 0, 1, Some("server_unreachable"), NOT_OPENED),
            Ok("planted=not-opened")
        );
        assert_eq!(
            judge_planted_pipe(true, 0, 1, Some("server_unreachable"), REFUSED),
            Ok("planted=refused-after-check")
        );
    }

    #[test]
    fn a_sentence_that_means_the_planted_pipe_was_never_met_is_a_failure_in_either_way() {
        let others = [
            NOT_RUNNING,
            "The tenawa service cannot be reached: the data folder has no `service-pipe` file, so the name of its pipe is not known.",
            "The tenawa service is busy: every instance of its pipe stayed in use for 3 seconds. Nothing was sent; try again in a moment.",
            "The pipe of the tenawa service could not be opened: some error. Nothing was sent.",
            "A pipe with the name of the tenawa service exists, but its security could not be checked (why). Nothing was sent to it.",
            "",
        ];
        for connected in [false, true] {
            for sentence in others {
                let why =
                    judge_planted_pipe(connected, 0, 1, Some("server_unreachable"), sentence).unwrap_err();
                assert!(why.contains("did not say what the way"), "{connected}: {why}");
                assert!(
                    !why.contains("exists") && !why.contains("service-pipe"),
                    "the sentence is not printed: {why}"
                );
            }
        }
        // The failure names the kind of the sentence, in a fixed word.
        let why = judge_planted_pipe(false, 0, 1, Some("server_unreachable"), NOT_RUNNING).unwrap_err();
        assert!(why.contains("sentence of: no-pipe-with-the-name"), "{why}");
        let why = judge_planted_pipe(true, 0, 1, Some("server_unreachable"), NOT_OPENED).unwrap_err();
        assert!(why.contains("sentence of: may-not-open"), "{why}");
        // Each way needs its own sentence: the sentence of the other way is no good either.
        assert!(judge_planted_pipe(false, 0, 1, Some("server_unreachable"), REFUSED).is_err());
        assert!(judge_planted_pipe(true, 0, 1, Some("server_unreachable"), NOT_OPENED).is_err());
        // The refusal after the check must also say that nothing was sent to it.
        let weak = "A pipe exists, but it is not this account's alone.";
        assert!(judge_planted_pipe(true, 0, 1, Some("server_unreachable"), weak).is_err());
    }

    #[test]
    fn a_planted_pipe_that_got_a_byte_or_a_command_line_that_ended_otherwise_is_a_failure() {
        for (connected, sentence) in [(false, NOT_OPENED), (true, REFUSED)] {
            let why = judge_planted_pipe(connected, 1, 1, Some("server_unreachable"), sentence).unwrap_err();
            assert!(why.contains("received 1 bytes"), "{why}");
            assert!(judge_planted_pipe(connected, 0, 0, Some("server_unreachable"), sentence).is_err());
            assert!(judge_planted_pipe(connected, 0, 1, Some("timeout"), sentence).is_err());
            assert!(judge_planted_pipe(connected, 0, 1, None, sentence).is_err());
        }
    }

    fn talk() -> HighTalk {
        HighTalk {
            status_exit: Some(0),
            status_running: true,
            status_error: String::new(),
            overview_exit: Some(0),
            overview_answered: true,
            overview_lists_the_session: true,
            overview_said: String::new(),
        }
    }

    #[test]
    fn a_command_line_at_high_that_talks_is_judged_good_and_any_other_is_a_failure_with_its_words() {
        assert_eq!(
            judge_cli_at_high(&talk()).unwrap(),
            "CLI-AT-HIGH=talks status=running overview=listed-the-session"
        );
        for broken in [
            HighTalk { status_exit: Some(1), ..talk() },
            HighTalk { status_exit: None, ..talk() },
            HighTalk {
                status_running: false,
                status_error: "the service cannot be reached".into(),
                ..talk()
            },
            HighTalk {
                overview_exit: Some(1),
                overview_answered: false,
                overview_said: "server_unreachable".into(),
                ..talk()
            },
            HighTalk { overview_answered: false, ..talk() },
            // A list that answers but lacks the session that the test opened: not the engine's list.
            HighTalk { overview_lists_the_session: false, ..talk() },
            // `engine_down` is the service's honest answer when the space has no engine: not a list.
            HighTalk {
                overview_exit: Some(1),
                overview_answered: false,
                overview_lists_the_session: false,
                overview_said: "engine_down The engine on this computer cannot be reached.".into(),
                ..talk()
            },
            HighTalk { overview_exit: Some(2), ..talk() },
        ] {
            let why = judge_cli_at_high(&broken).unwrap_err();
            assert!(why.starts_with("a command line at the high level did not talk"), "{why}");
            assert!(why.contains("`status` ended with") && why.contains("`overview` ended with"), "{why}");
            assert!(!why.contains('\n'));
        }
        let long = HighTalk { overview_answered: false, overview_said: "x".repeat(2000), ..talk() };
        assert!(judge_cli_at_high(&long).unwrap_err().len() < 900);
    }

    /// A `hide` that hides nothing.
    fn same(text: &str) -> String {
        text.to_string()
    }

    fn good_stdio() -> StdioSaid {
        StdioSaid {
            listed: ["overview", "look", "file_link"].iter().map(|name| (*name).to_string()).collect(),
            look_screen: Some("6*7\n42\n".to_string()),
            change_error: Some("unsupported".to_string()),
            change_words: "`say` is not supported on Windows yet".to_string(),
            screen_before: "42\n".to_string(),
            screen_after: "42  \n".to_string(),
        }
    }

    #[test]
    fn a_stdio_server_that_lists_the_table_and_answers_look_and_refuses_a_change_is_seen() {
        let line = judge_stdio_mcp(&good_stdio(), &["file_link", "look", "overview"], &same).unwrap();
        assert!(line.starts_with("STDIO-MCP=listed 3 tools of the table, look showed 42"), "{line}");
    }

    #[test]
    fn every_other_stdio_outcome_is_a_failure_that_says_what_was_seen() {
        let table = ["overview", "look", "file_link"];
        let mut more = good_stdio();
        more.listed.push("say".to_string());
        let why = judge_stdio_mcp(&more, &table, &same).unwrap_err();
        assert!(why.contains("listed and not expected: [\"say\"]"), "{why}");
        let mut fewer = good_stdio();
        fewer.listed.pop();
        let why = judge_stdio_mcp(&fewer, &table, &same).unwrap_err();
        assert!(why.contains("expected and not listed: [\"file_link\"]"), "{why}");
        let mut twice = good_stdio();
        twice.listed.push("look".to_string());
        assert!(judge_stdio_mcp(&twice, &table, &same).is_err(), "a name listed twice");
        let mut no_look = good_stdio();
        no_look.look_screen = None;
        assert!(judge_stdio_mcp(&no_look, &table, &same).unwrap_err().contains("without a screen"));
        no_look.look_screen = Some("no number here".to_string());
        assert!(judge_stdio_mcp(&no_look, &table, &same).unwrap_err().contains("does not show 42"));
        let mut not_refused = good_stdio();
        not_refused.change_error = None;
        assert!(judge_stdio_mcp(&not_refused, &table, &same).unwrap_err().contains("was not refused"));
        not_refused.change_error = Some("not_found".to_string());
        assert!(
            judge_stdio_mcp(&not_refused, &table, &same)
                .unwrap_err()
                .contains("`not_found`, not `unsupported`")
        );
        not_refused.change_error = Some("unsupported".to_string());
        not_refused.change_words = "no".to_string();
        assert!(judge_stdio_mcp(&not_refused, &table, &same).unwrap_err().contains("do not say Windows"));
        let mut changed = good_stdio();
        changed.screen_after = "42\nx\n".to_string();
        assert!(judge_stdio_mcp(&changed, &table, &same).unwrap_err().contains("not the same after"));
    }

    const MEDIUM_SAID: &str = "  \u{2718} Engine           cannot be opened (access denied)\n                     How to fix: Windows refused to open the engine's pipe (access denied). This process runs at the ordinary integrity level, so the likely cause is an engine that was started in an administrator window (a process that is not elevated cannot open its pipe). Stop that engine and start it again from an ordinary window (not \"Run as administrator\").\n";
    const HIGH_SAID: &str = "  \u{2714} Engine           running, version 0.1.21\n";

    #[test]
    fn doctor_that_names_the_cause_at_the_ordinary_level_while_the_engine_runs_at_the_high_level_is_seen() {
        let line = judge_doctor_at_medium(Some(1), MEDIUM_SAID, HIGH_SAID, &same).unwrap();
        assert!(line.starts_with("DOCTOR-AT-MEDIUM=named exit=1 "), "{line}");
    }

    #[test]
    fn doctor_that_says_less_or_more_than_it_knows_is_a_failure() {
        let why = judge_doctor_at_medium(None, MEDIUM_SAID, HIGH_SAID, &same).unwrap_err();
        assert!(why.contains("without an exit code"), "{why}");
        let why =
            judge_doctor_at_medium(Some(1), "  \u{2718} Engine           not running\n", HIGH_SAID, &same)
                .unwrap_err();
        assert!(why.contains("does not say `cannot be opened (access denied)`"), "{why}");
        let no_cause = MEDIUM_SAID
            .replace("so the likely cause is an engine that was started in an administrator window", "so");
        assert!(
            judge_doctor_at_medium(Some(1), &no_cause, HIGH_SAID, &same)
                .unwrap_err()
                .contains("likely cause")
        );
        let no_way = MEDIUM_SAID.replace("start it again from an ordinary window", "do something");
        assert!(judge_doctor_at_medium(Some(1), &no_way, HIGH_SAID, &same).unwrap_err().contains("way out"));
        let with_pipe = format!("{MEDIUM_SAID}herdr-core-x-y.sock\n");
        assert!(
            judge_doctor_at_medium(Some(1), &with_pipe, HIGH_SAID, &same)
                .unwrap_err()
                .contains("name of a pipe")
        );
        for high in ["  \u{2718} Engine           not running\n", MEDIUM_SAID, ""] {
            assert!(
                judge_doctor_at_medium(Some(1), MEDIUM_SAID, high, &same)
                    .unwrap_err()
                    .contains("at the high level"),
                "{high}"
            );
        }
    }

    #[test]
    fn what_the_program_said_is_hidden_before_a_failure_cuts_it_to_a_line() {
        // A path that the cut would split: the piece before the cut must not be left over.
        let hide = |text: &str| text.replace("/secret/folder/name", "<space>");
        let long = format!("{} /secret/folder/name tail", "a".repeat(585));
        let mut said = good_stdio();
        said.change_error = Some("unsupported".to_string());
        said.change_words = long.clone();
        let why = judge_stdio_mcp(&said, &["overview", "look", "file_link"], &hide).unwrap_err();
        assert!(why.contains("<space>") && !why.contains("/secr"), "{why}");
        let mut odd = good_stdio();
        odd.listed.push("/secret/folder/name".to_string());
        let why = judge_stdio_mcp(&odd, &["overview", "look", "file_link"], &hide).unwrap_err();
        assert!(why.contains("<space>") && !why.contains("/secret"), "{why}");
        let engine = format!("Engine {long}");
        let why = judge_doctor_at_medium(Some(1), &engine, HIGH_SAID, &hide).unwrap_err();
        assert!(why.contains("<space>") && !why.contains("/secr"), "{why}");
        // The state is said but the cause is not: the failure quotes the whole of what `doctor` said.
        let pad = "a".repeat(585 - 8 - DOCTOR_STATE.len());
        let no_cause = format!("Engine {DOCTOR_STATE} {pad} /secret/folder/name tail");
        let why = judge_doctor_at_medium(Some(1), &no_cause, HIGH_SAID, &hide).unwrap_err();
        assert!(why.contains("<space>") && !why.contains("/secr"), "{why}");
        // The engine does not run at the high level: the failure quotes the line of the high level.
        let not_running = format!("Engine {} /secret/folder/name tail", "a".repeat(585 - 7));
        let why = judge_doctor_at_medium(Some(1), MEDIUM_SAID, &not_running, &hide).unwrap_err();
        assert!(why.contains("<space>") && !why.contains("/secr"), "{why}");
    }

    #[test]
    fn a_server_that_ends_with_0_when_its_input_closes_says_so() {
        assert_eq!(
            judge_stdio_end(&StdioEnd::Ended(0), None).unwrap(),
            "the server ended with 0 when its input closed"
        );
    }

    #[test]
    fn a_server_that_ends_with_another_code_is_a_failure() {
        let why = judge_stdio_end(&StdioEnd::Ended(1), None).unwrap_err();
        assert!(why.starts_with("the server ended with 1 when its input closed"), "{why}");
        // The kind of the error of the disconnect is in the text of this arm too.
        let noted = judge_stdio_end(&StdioEnd::Ended(1), Some("BrokenPipe")).unwrap_err();
        assert_eq!(noted, format!("{why}; the-disconnect-failed kind=BrokenPipe"));
    }

    #[test]
    fn a_server_that_is_still_running_after_the_wait_is_a_failure_that_says_the_word() {
        let why = judge_stdio_end(&StdioEnd::StillRunning, None).unwrap_err();
        assert!(why.starts_with(STDIO_STILL_RUNNING), "{why}");
        assert!(!why.contains("ended with 0"), "{why}");
        // The kind of the error of the disconnect is in the text of this arm too.
        let noted = judge_stdio_end(&StdioEnd::StillRunning, Some("BrokenPipe")).unwrap_err();
        assert_eq!(noted, format!("{why}; the-disconnect-failed kind=BrokenPipe"));
    }

    #[test]
    fn a_wait_that_failed_is_its_own_failure() {
        let why = judge_stdio_end(&StdioEnd::WaitFailed("WaitForSingleObject failed (code 6)".into()), None)
            .unwrap_err();
        assert!(why.starts_with("the wait for the end of the server failed: WaitForSingleObject"), "{why}");
        assert!(!why.contains("ended with"), "{why}");
        // The kind of the error of the disconnect is in the text of this arm too.
        let noted = judge_stdio_end(
            &StdioEnd::WaitFailed("WaitForSingleObject failed (code 6)".into()),
            Some("BrokenPipe"),
        )
        .unwrap_err();
        assert_eq!(noted, format!("{why}; the-disconnect-failed kind=BrokenPipe"));
    }

    #[test]
    fn a_disconnect_that_failed_is_in_the_line_whatever_the_outcome() {
        // (The failing arms are pinned by their own tests above, one each.)
        let note = judge_stdio_end(&StdioEnd::Ended(0), Some("BrokenPipe")).unwrap();
        let bare = judge_stdio_end(&StdioEnd::Ended(0), None).unwrap();
        assert_eq!(note, format!("{bare}; the-disconnect-failed kind=BrokenPipe"));
    }
}
