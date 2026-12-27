//! `tenawa attach <id>` and `tenawa run <command...>`: this terminal window
//! on an engine session.
//!
//! Both are terminal relays, not tools: they talk to the engine directly
//! (`tenawa_capture::attach_window`) and are not written to the call
//! history. Neither starts an engine: when it is down they say so and
//! leave.
//!
//! - **attach** shows a running session in this window and types into it.
//!   Ctrl+\ leaves; the session keeps running. A captured session whose own
//!   window is alive keeps that window as its holder: attaching changes
//!   nothing about it, so an attach that is killed costs the window nothing.
//!   Only when the holder is gone (a kept session whose window went away)
//!   does this process become the holder, so that the service does not end
//!   the session under the person looking at it; once this process has left,
//!   the session is without a holder again and, unless it is kept, the
//!   service ends it.
//! - **run** starts a command as an engine session and shows it in this
//!   window, for programs an application starts without a shell (which
//!   capture cannot see). The session is a captured one held by this
//!   process: it gets the window's folder, environment and size, the window
//!   ends with the command's exit code, and when the window goes away the
//!   session is ended unless it is kept. A program named without a folder is
//!   started through the launcher ([`launched`]), as the tools that start an
//!   agent do, so that an engine template of the same name cannot take its
//!   place; a program that is not there is then said by the launcher inside
//!   the window and the command ends with exit code 127, as a shell does.

use super::{App, CommandSpec, EXIT_FAILED, EXIT_OK, Out};
use crate::lang::{Lang, Words};
use crate::upkeep::too_old_sentence;
use clap::{Arg, ArgAction};
use std::collections::BTreeMap;
use std::time::Duration;
use tenawa_capture::{
    Holder, RelayEnd, RelayOptions, Window, attach_window, captured_labels, controlling_terminal,
    exit_code_for, is_captured, is_kept, window_environment,
};
use tenawa_core::engine::LABEL_HOLDER;
use tenawa_engine::{
    Engine, EngineConfig, EngineError, EngineExt, EngineStart, LAUNCHER, ListQuery, ProgramKind, RunRequest,
    SocketEngine, Terminal, program_kind,
};
use tenawa_session::{nfc, qualified_id};

/// The key that leaves an attached session without ending it: Ctrl+\.
pub const DETACH_KEY: u8 = 0x1c;

/// How long tidying up after a window may take.
const TIDY_LIMIT: Duration = Duration::from_secs(3);

pub fn attach_command() -> CommandSpec {
    CommandSpec {
        name: "attach",
        about: Words::new(
            "Show a session in this terminal and type into it (Ctrl+\\ leaves, the session keeps running)",
            "세션을 이 터미널에 띄우고 입력합니다 (Ctrl+\\ 로 나가며, 세션은 계속 돕니다)",
        ),
        hidden: false,
        args: |command, lang: Lang| {
            command.arg(
                Arg::new("id")
                    .value_name("ID")
                    .required(true)
                    .help(lang.pick("The session: its id or its name", "세션의 id 또는 이름").to_string()),
            )
        },
        run: |app, matches, out| {
            let id = matches.get_one::<String>("id").cloned().unwrap_or_default();
            finish(app.block_on(attach(app, &id)), app.lang, out)
        },
    }
}

pub fn run_command() -> CommandSpec {
    CommandSpec {
        name: "run",
        about: Words::new(
            "Start a command as an engine session and show it in this terminal",
            "명령을 엔진 세션으로 띄우고 이 터미널에 보여 줍니다",
        ),
        hidden: false,
        args: |command, lang: Lang| {
            command.arg(
                Arg::new("command")
                    .value_name("COMMAND")
                    .required(true)
                    .num_args(1..)
                    .trailing_var_arg(true)
                    .allow_hyphen_values(true)
                    .action(ArgAction::Append)
                    .help(lang.pick("The program and its arguments", "프로그램과 그 인자").to_string()),
            )
        },
        run: |app, matches, out| {
            let argv: Vec<String> = matches
                .get_many::<String>("command")
                .map(|words| words.cloned().collect())
                .unwrap_or_default();
            finish(app.block_on(run(app, argv)), app.lang, out)
        },
    }
}

/// How a relay command ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Ended {
    /// The session's program ended with this exit code.
    Exited(u8),
    /// The session's program had ended before the window was attached to it:
    /// its exit code, and the text it left on its screen, which is to be
    /// shown (a window attached in time shows the same text as it is drawn).
    EndedBeforeTheAttach { code: u8, screen: String },
    /// This side left; the session keeps running.
    Detached(String),
    /// The window went away.
    WindowGone,
    /// It could not be done, or the engine went away.
    Failed(Problem),
}

/// Why a relay command could not do its work.
#[derive(Debug, Clone, PartialEq)]
pub enum Problem {
    /// Nothing says where the engine's socket would be.
    NoEngineLocation,
    Engine(EngineError),
    /// No running session has this id or name.
    NotFound(String),
    /// The session has finished.
    Finished(String),
    /// Several sessions have this name.
    Ambiguous(String, Vec<String>),
    /// This process has no terminal, or it cannot be used.
    NoTerminal(String),
    /// The program is named without a folder, and the launcher it is
    /// started through would read the name as an option or a setting.
    NameMisread(String),
}

impl Problem {
    /// One sentence for the person.
    pub fn sentence(&self, lang: Lang) -> String {
        match (self, lang) {
            (Problem::NoEngineLocation, Lang::En) => {
                "Nothing says where the engine's socket would be (HOME is not set).".to_string()
            }
            (Problem::NoEngineLocation, Lang::Ko) => {
                "엔진 소켓의 위치를 알 수 없습니다 (HOME 이 설정되어 있지 않습니다).".to_string()
            }
            (Problem::Engine(EngineError::Down { .. }), Lang::En) => {
                "The engine is not running. This command never starts it: the tenawa service does when \
                 `engine_start` is `self`, otherwise start the Herdr app."
                    .to_string()
            }
            (Problem::Engine(EngineError::Down { .. }), Lang::Ko) => {
                "엔진이 꺼져 있습니다. 이 명령은 엔진을 켜지 않습니다. `engine_start` 가 `self` 이면 tenawa \
                 서비스가 켜고, 아니면 Herdr 앱을 켜 주세요."
                    .to_string()
            }
            (Problem::Engine(EngineError::TooOld { version, minimum }), Lang::Ko) => {
                format!(
                    "엔진 버전이 {version} 입니다. {minimum} 이상이 필요합니다. `hc update` 로 엔진을 올려 주세요."
                )
            }
            (Problem::Engine(EngineError::TooOld { version, .. }), Lang::En) => too_old_sentence(version),
            (Problem::Engine(error), Lang::En) => format!("The engine refused: {error}."),
            (Problem::Engine(error), Lang::Ko) => format!("엔진이 거절했습니다: {error}."),
            (Problem::NotFound(id), Lang::En) => format!("No running session matches \"{id}\"."),
            (Problem::NotFound(id), Lang::Ko) => format!("\"{id}\" 에 맞는 실행 중인 세션이 없습니다."),
            (Problem::Finished(id), Lang::En) => {
                format!("\"{id}\" has finished; nothing runs there any more.")
            }
            (Problem::Finished(id), Lang::Ko) => format!("\"{id}\" 은(는) 이미 끝난 세션입니다."),
            (Problem::Ambiguous(id, ids), Lang::En) => {
                format!("\"{id}\" matches {} sessions; use one of their ids: {}.", ids.len(), ids.join(", "))
            }
            (Problem::Ambiguous(id, ids), Lang::Ko) => {
                format!(
                    "\"{id}\" 에 맞는 세션이 {}개입니다. id 로 골라 주세요: {}.",
                    ids.len(),
                    ids.join(", ")
                )
            }
            (Problem::NoTerminal(reason), Lang::En) => {
                format!("This command needs a terminal window to show the session in ({reason}).")
            }
            (Problem::NoTerminal(reason), Lang::Ko) => {
                format!("이 명령은 세션을 띄울 터미널 창이 필요합니다 ({reason}).")
            }
            (Problem::NameMisread(program), Lang::En) => format!(
                "`{program}` cannot be started by its name: the launcher {LAUNCHER}, which starts a program given without a folder, would read it as an option or a setting. Give the program's full path."
            ),
            (Problem::NameMisread(program), Lang::Ko) => format!(
                "`{program}` 은(는) 이름만으로 띄울 수 없습니다. 폴더 없는 이름을 띄우는 {LAUNCHER} 가 이 이름을 옵션이나 설정으로 읽습니다. 프로그램의 전체 경로를 주세요."
            ),
        }
    }
}

/// Say how it ended and turn that into the exit code.
fn finish(ended: Result<Ended, String>, lang: Lang, out: &mut Out<'_>) -> u8 {
    match ended {
        Ok(Ended::Exited(code)) => code,
        Ok(Ended::EndedBeforeTheAttach { code, screen }) => {
            out.write(&screen);
            code
        }
        Ok(Ended::Detached(session)) => {
            out.complain(&format!(
                "{} {session}{}",
                lang.pick("left", "세션"),
                lang.pick("; the session keeps running", " 에서 나왔습니다. 세션은 계속 돕니다")
            ));
            EXIT_OK
        }
        Ok(Ended::WindowGone) => EXIT_FAILED,
        Ok(Ended::Failed(problem)) => {
            out.complain(&problem.sentence(lang));
            EXIT_FAILED
        }
        Err(problem) => {
            out.complain(&problem);
            EXIT_FAILED
        }
    }
}

/// The engine as these commands reach it. Nothing is connected yet, and
/// nothing here ever starts an engine.
fn engine_of(app: &App<'_>) -> Result<SocketEngine, Problem> {
    EngineConfig::from_env(app.process.engine_lookup(), EngineStart::External)
        .map(|config| SocketEngine::new(config.socket))
        .ok_or(Problem::NoEngineLocation)
}

/// This process's terminal as a window whose signals are followed.
fn window() -> Result<Window, Problem> {
    let unusable = |error: std::io::Error| Problem::NoTerminal(error.to_string());
    let mut window = Window::new(controlling_terminal().map_err(unusable)?).map_err(unusable)?;
    window.follow_process_signals().map_err(unusable)?;
    Ok(window)
}

/// The session `id` names among `sessions` (all of this computer's, the
/// finished ones included): its address, `<host>/<address>`, or its name.
pub fn resolve<'a>(sessions: &'a [Terminal], host: &str, id: &str) -> Result<&'a Terminal, Problem> {
    let by_address =
        sessions.iter().find(|session| id == session.address || id == qualified_id(host, &session.address));
    if let Some(session) = by_address {
        return if session.is_finished() { Err(Problem::Finished(id.to_string())) } else { Ok(session) };
    }
    let wanted = nfc(id);
    let named = |session: &&Terminal| session.name.as_deref().is_some_and(|name| nfc(name) == wanted);
    let running: Vec<&Terminal> =
        sessions.iter().filter(|session| !session.is_finished()).filter(named).collect();
    match running.as_slice() {
        [session] => Ok(session),
        [] if sessions.iter().any(|session| named(&session)) => Err(Problem::Finished(id.to_string())),
        [] => Err(Problem::NotFound(id.to_string())),
        several => Err(Problem::Ambiguous(
            id.to_string(),
            several.iter().map(|session| session.address.clone()).collect(),
        )),
    }
}

/// Whether an attach takes a captured session's holder over: only when the
/// holder its labels name is gone (a kept session whose window went away).
/// A holder that is alive is the session's own window and stays the holder:
/// were its label rewritten to the attach, an attach that is killed would
/// leave the label naming a dead process while that window lives, and the
/// service would end a session somebody is using. A session that is not
/// captured, or whose holder label is missing or unreadable, is left alone
/// too (the service never ends such a session).
pub fn takes_holder_over(labels: &BTreeMap<String, String>, alive: impl Fn(&Holder) -> bool) -> bool {
    is_captured(labels) && Holder::from_labels(labels).is_some_and(|holder| !alive(&holder))
}

fn holder_label(holder: Holder) -> BTreeMap<String, String> {
    BTreeMap::from([(LABEL_HOLDER.to_string(), holder.to_string())])
}

async fn attach(app: &App<'_>, id: &str) -> Ended {
    let engine = match engine_of(app) {
        Ok(engine) => engine,
        Err(problem) => return Ended::Failed(problem),
    };
    let host = app.settings.as_ref().ok().and_then(|settings| settings.host.clone());
    let host = host.unwrap_or_else(|| app.process.short_host());
    let sessions = match engine.list(&ListQuery { all: true, ..ListQuery::default() }).await {
        Ok(sessions) => sessions,
        Err(error) => return Ended::Failed(Problem::Engine(error)),
    };
    let session = match resolve(&sessions, &host, id) {
        Ok(session) => session,
        Err(problem) => return Ended::Failed(problem),
    };
    let mut window = match window() {
        Ok(window) => window,
        Err(problem) => return Ended::Failed(problem),
    };
    attach_to(&engine, session, &mut window, Holder::new(app.process.pid)).await
}

/// Attach `window` to `session` until the session ends or this side leaves.
/// `me` becomes the session's holder only when [`takes_holder_over`] says so.
pub async fn attach_to<E: Engine + ?Sized>(
    engine: &E,
    session: &Terminal,
    window: &mut Window,
    me: Holder,
) -> Ended {
    let address = session.address.clone();
    if takes_holder_over(&session.labels, Holder::is_alive) {
        // Best effort: without it the attach still works, only unprotected.
        let _ = engine.label(&address, &holder_label(me)).await;
    }
    let options = RelayOptions { detach_key: Some(DETACH_KEY) };
    let end = attach_window(engine, &address, window, &options).await;
    match end {
        Ok(RelayEnd::Exited { exit_code, .. }) => Ended::Exited(exit_code),
        Ok(RelayEnd::Detached) => Ended::Detached(address),
        Ok(RelayEnd::WindowGone) => Ended::WindowGone,
        Ok(RelayEnd::Lost { error }) => Ended::Failed(Problem::Engine(error)),
        Err(tenawa_capture::RelayError::Engine(error)) => Ended::Failed(Problem::Engine(error)),
        Err(tenawa_capture::RelayError::Window(error)) => {
            Ended::Failed(Problem::NoTerminal(error.to_string()))
        }
    }
}

/// The program and arguments `tenawa run` hands the engine for the words it
/// was given, as the name of the first word reads ([`program_kind`]).
fn launched_by_name(argv: Vec<String>) -> Result<Vec<String>, Problem> {
    let kind = argv.first().map_or(ProgramKind::WithFolder, |program| program_kind(program));
    launched(argv, kind)
}

/// The program and arguments for `argv`, whose first word is of this `kind`:
/// a program named without a folder gets the launcher in front (the engine
/// would take such a name for one of its templates, when it has one of that
/// name), the rest unchanged; a program named with a folder is handed over
/// as it is; a name that the launcher would read as an option or a setting
/// is refused.
fn launched(argv: Vec<String>, kind: ProgramKind) -> Result<Vec<String>, Problem> {
    match kind {
        ProgramKind::Misread => Err(Problem::NameMisread(argv.first().cloned().unwrap_or_default())),
        ProgramKind::Bare => Ok(std::iter::once(LAUNCHER.to_string()).chain(argv).collect()),
        ProgramKind::WithFolder => Ok(argv),
    }
}

async fn run(app: &App<'_>, argv: Vec<String>) -> Ended {
    // A name that cannot be started is the person's to fix, engine or not.
    let argv = match launched_by_name(argv) {
        Ok(argv) => argv,
        Err(problem) => return Ended::Failed(problem),
    };
    let engine = match engine_of(app) {
        Ok(engine) => engine,
        Err(problem) => return Ended::Failed(problem),
    };
    // Ask the engine first: when it is down, or too old, the window is not
    // even touched.
    if let Err(error) = engine.hello().await {
        return Ended::Failed(Problem::Engine(error));
    }
    let mut window = match window() {
        Ok(window) => window,
        Err(problem) => return Ended::Failed(problem),
    };
    let mut request = RunRequest::new(argv);
    request.cwd = app.process.cwd.as_ref().map(|cwd| cwd.display().to_string());
    request.env = window_environment(app.process.env.iter().cloned());
    request.labels = captured_labels(Holder::new(app.process.pid));
    request.no_parent = true;
    run_in(&engine, request, &mut window).await
}

/// Start `request` as a session the size of `window`, show it there until
/// it ends, and tidy up when the window goes away first.
pub async fn run_in<E: Engine + ?Sized>(engine: &E, mut request: RunRequest, window: &mut Window) -> Ended {
    match window.size() {
        Ok((cols, rows)) if cols > 0 && rows > 0 => request.size = Some((u32::from(cols), u32::from(rows))),
        Ok(_) => return Ended::Failed(Problem::NoTerminal("it has no size".to_string())),
        Err(error) => return Ended::Failed(Problem::NoTerminal(error.to_string())),
    }
    let address = match engine.run(&request).await {
        Ok(started) => started.address.clone(),
        Err(error) => return Ended::Failed(Problem::Engine(error)),
    };
    // The window is the session: every key goes into it, none leaves it.
    match attach_window(engine, &address, window, &RelayOptions::default()).await {
        Ok(RelayEnd::Exited { exit_code, .. }) => {
            // Its record is of no use any more and still holds its screen.
            // Best effort: the service removes a record that was left.
            let _ = tokio::time::timeout(TIDY_LIMIT, engine.remove(&address)).await;
            Ended::Exited(exit_code)
        }
        Ok(RelayEnd::Detached) => Ended::Detached(address),
        Ok(RelayEnd::WindowGone) => {
            end_unless_kept(engine, &address).await;
            Ended::WindowGone
        }
        // The session may still run; its holder is about to be gone, so the
        // service ends it unless it is kept.
        Ok(RelayEnd::Lost { error }) => Ended::Failed(Problem::Engine(error)),
        Err(error) => {
            // A program quicker than the attach has ended by the time the engine
            // is asked to attach: the engine refuses with "finished". That is
            // an end like any other, not a failure.
            if let tenawa_capture::RelayError::Engine(refusal) = &error
                && refusal.is_finished()
                && let Some(ended) = ended_before_the_attach(engine, &address).await
            {
                return ended;
            }
            // It was started and cannot be shown: do not leave it behind.
            let _ = tokio::time::timeout(TIDY_LIMIT, async {
                let _ = engine.kill(&address).await;
                let _ = engine.remove(&address).await;
            })
            .await;
            Ended::Failed(match error {
                tenawa_capture::RelayError::Engine(error) => Problem::Engine(error),
                tenawa_capture::RelayError::Window(error) => Problem::NoTerminal(error.to_string()),
            })
        }
    }
}

/// How many lines of what the ended session left are read back.
const LEFT_LINES: u32 = 200;

/// The end of a session that ended before the window was attached: its exit
/// code from its ended record and the text it left on its screen, and the
/// record is removed as after any other end (best effort). `None` when the
/// record cannot be read or holds no exit code: the caller then reports the
/// failure it has.
async fn ended_before_the_attach<E: Engine + ?Sized>(engine: &E, address: &str) -> Option<Ended> {
    let record = tokio::time::timeout(TIDY_LIMIT, engine.get(address)).await.ok()?.ok()?;
    record.exit_code?;
    let code = exit_code_for(record.exit_code, record.signal);
    let left = tokio::time::timeout(TIDY_LIMIT, engine.read(address, LEFT_LINES)).await;
    let text = left.ok().and_then(Result::ok).map(|screen| screen.text.clone()).unwrap_or_default();
    let _ = tokio::time::timeout(TIDY_LIMIT, engine.remove(address)).await;
    Some(Ended::EndedBeforeTheAttach { code, screen: as_lines(&text) })
}

/// Text left on a screen, as lines for a window: no control characters (what
/// a program printed is not to move the person's terminal), no empty lines at
/// the end, and a line end after the last line.
fn as_lines(text: &str) -> String {
    let plain: String = text.chars().filter(|c| *c == '\n' || !c.is_control()).collect();
    let trimmed = plain.trim_end();
    if trimmed.is_empty() { String::new() } else { format!("{trimmed}\n") }
}

/// The window is gone: end its session, unless it is kept right now, and
/// remove what it leaves in the engine (best effort: the service removes a
/// record that was left). A session whose labels cannot be read is left to
/// the service.
async fn end_unless_kept<E: Engine + ?Sized>(engine: &E, address: &str) {
    let Ok(Ok(now)) = tokio::time::timeout(TIDY_LIMIT, engine.get(address)).await else { return };
    if now.is_live() && !is_kept(&now.labels) {
        let ended = tokio::time::timeout(TIDY_LIMIT, engine.kill(address)).await;
        if matches!(ended, Ok(Ok(_))) {
            let _ = tokio::time::timeout(TIDY_LIMIT, engine.remove(address)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    // (Only the Unix tests run a command line.)
    #[cfg(unix)]
    use super::super::testing::{process, run_line};
    use super::*;
    use serde_json::json;

    fn session(address: &str, name: Option<&str>, state: &str) -> Terminal {
        Terminal::from_raw(json!({"address": address, "name": name, "state": state})).unwrap()
    }

    #[test]
    fn a_session_is_found_by_address_qualified_address_or_name() {
        let sessions = [
            session("t1", Some("review"), "live"),
            session("t2", Some("build"), "live"),
            session("t3", Some("build"), "live"),
            session("t4", Some("old"), "finished"),
            session("t5", Some("한글"), "live"),
        ];
        let found = |id: &str| resolve(&sessions, "box", id).map(|session| session.address.clone());
        assert_eq!(found("t1").unwrap(), "t1");
        assert_eq!(found("box/t2").unwrap(), "t2");
        assert_eq!(found("review").unwrap(), "t1");
        // A name typed decomposed still matches the composed one.
        assert_eq!(found("\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}").unwrap(), "t5");
        assert_eq!(
            found("build"),
            Err(Problem::Ambiguous("build".to_string(), vec!["t2".into(), "t3".into()]))
        );
        assert_eq!(found("t4"), Err(Problem::Finished("t4".to_string())));
        assert_eq!(found("old"), Err(Problem::Finished("old".to_string())));
        assert_eq!(found("t9"), Err(Problem::NotFound("t9".to_string())));
        assert_eq!(found("elsewhere/t1"), Err(Problem::NotFound("elsewhere/t1".to_string())));
    }

    #[test]
    fn an_attach_takes_the_holder_over_only_from_one_that_is_gone() {
        let labels = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
            pairs.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect()
        };
        let captured = labels(&[("tenawa.origin", "captured"), ("tenawa.holder", "41")]);
        let asked = std::cell::RefCell::new(Vec::new());
        let gone = |holder: &Holder| {
            asked.borrow_mut().push(holder.pid);
            false
        };
        // Its window is gone: the attach holds it now.
        assert!(takes_holder_over(&captured, gone));
        assert_eq!(*asked.borrow(), [41], "the holder asked about is the one the label names");
        // Its window is alive: the label is left alone.
        assert!(!takes_holder_over(&captured, |_| true));
        // Kept or not makes no difference to who holds it.
        let kept = labels(&[("tenawa.origin", "captured"), ("tenawa.holder", "41"), ("tenawa.kept", "true")]);
        assert!(takes_holder_over(&kept, |_| false) && !takes_holder_over(&kept, |_| true));
        // Not captured, or no holder that can be read: never.
        for other in [
            labels(&[("tenawa.holder", "41")]),
            labels(&[("tenawa.origin", "opened"), ("tenawa.holder", "41")]),
            labels(&[("tenawa.origin", "captured")]),
            labels(&[("tenawa.origin", "captured"), ("tenawa.holder", "who knows")]),
            labels(&[]),
        ] {
            assert!(!takes_holder_over(&other, |_| false), "{other:?}");
        }
    }

    #[test]
    fn every_problem_is_one_sentence_in_both_languages() {
        let down = Problem::Engine(EngineError::Down { reason: "no socket".to_string() });
        assert!(
            down.sentence(Lang::En).starts_with("The engine is not running. This command never starts it")
        );
        assert!(down.sentence(Lang::Ko).contains("엔진이 꺼져 있습니다"));
        let too_old = Problem::Engine(EngineError::TooOld {
            version: "0.1.2".to_string(),
            minimum: "0.1.21".to_string(),
        });
        assert!(too_old.sentence(Lang::En).contains("hc update"));
        assert!(too_old.sentence(Lang::Ko).contains("hc update"));
        for problem in [
            Problem::NoEngineLocation,
            Problem::NotFound("x".to_string()),
            Problem::Finished("x".to_string()),
            Problem::Ambiguous("x".to_string(), vec!["t1".to_string(), "t2".to_string()]),
            Problem::NoTerminal("not a terminal".to_string()),
            Problem::NameMisread("-x".to_string()),
            Problem::Engine(EngineError::Protocol("odd".to_string())),
        ] {
            for lang in [Lang::En, Lang::Ko] {
                assert!(!problem.sentence(lang).is_empty(), "{problem:?}");
            }
        }
    }

    fn words(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_string()).collect()
    }

    #[test]
    fn a_program_named_with_a_folder_is_started_as_it_is() {
        // The kind is given, not read from the name: how names are read is the engine's.
        let argv = words(&["tool", "--go", "a b"]);
        assert_eq!(launched(argv.clone(), ProgramKind::WithFolder), Ok(argv));
    }

    #[test]
    fn the_refusal_of_a_name_the_launcher_would_misread_says_to_give_the_full_path_in_both_languages() {
        let refused = Problem::NameMisread("-x".to_string());
        assert!(
            refused.sentence(Lang::En).contains("`-x`") && refused.sentence(Lang::En).contains("full path")
        );
        assert!(
            refused.sentence(Lang::Ko).contains("`-x`") && refused.sentence(Lang::Ko).contains("전체 경로")
        );
    }

    #[test]
    #[cfg(unix)]
    fn run_refuses_a_name_the_launcher_would_misread_before_it_asks_the_engine() {
        // The scratch home has no engine socket: were the engine asked first,
        // the answer would be that it is not running.
        let (code, out, err) = run_line(&process(&["run", "-x", "rest"]));
        assert_eq!((code, out.as_str()), (EXIT_FAILED, ""));
        assert!(err.contains("`-x`"), "{err}");
        assert!(!err.contains("engine is not running"), "{err}");
    }

    #[test]
    fn what_an_ended_session_left_is_shown_as_plain_lines_with_one_line_end() {
        assert_eq!(as_lines("one\n\u{1b}[31mtwo\u{7}\n\n  \n\n"), "one\n[31mtwo\n");
        // A carriage return, a tab and an escape in the middle of a line.
        assert_eq!(as_lines("a\rb\tc\u{1b}d\n"), "abcd\n");
        assert_eq!(as_lines("quick"), "quick\n");
        assert_eq!(as_lines("\n  \n\t\n"), "");
        assert_eq!(as_lines(""), "");
    }

    #[test]
    fn what_an_ended_session_left_goes_to_standard_output_and_nothing_to_standard_error() {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let ended = Ended::EndedBeforeTheAttach { code: 3, screen: "quick\n".to_string() };
        finish(Ok(ended), Lang::En, &mut Out { out: &mut out, err: &mut err });
        assert!(err.is_empty(), "{}", String::from_utf8_lossy(&err));
    }

    #[tokio::test]
    async fn an_ended_record_is_read_for_two_hundred_lines_and_gives_way_when_it_cannot_be_read() {
        use serde_json::json;
        use tenawa_engine::fake::FakeEngine;
        let record = |exit_code: serde_json::Value| json!({"address": "t1", "state": "finished", "exit_code": exit_code});
        let screen = json!({"terminal": "t1", "text": "left\n", "complete": true, "how": "screen"});

        // The screen is asked for with a limit of 200 lines.
        let engine = FakeEngine::new();
        engine.answer_next("terminal.get", record(json!(0)));
        engine.answer_next("terminal.read", screen);
        assert!(ended_before_the_attach(&engine, "t1").await.is_some());
        assert_eq!(engine.calls_of("terminal.read")[0]["lines"], 200);

        // A record without an exit code is no end this function can show.
        let engine = FakeEngine::new();
        engine.answer_next("terminal.get", record(serde_json::Value::Null));
        assert_eq!(ended_before_the_attach(&engine, "t1").await, None);

        // A screen that cannot be read leaves an end with no text.
        let engine = FakeEngine::new();
        engine.answer_next("terminal.get", record(json!(0)));
        engine.fail_next("terminal.read", EngineError::Protocol("odd".to_string()));
        assert!(matches!(
            ended_before_the_attach(&engine, "t1").await,
            Some(Ended::EndedBeforeTheAttach { screen, .. }) if screen.is_empty()
        ));
    }

    #[test]
    #[cfg(unix)]
    fn with_the_engine_down_both_commands_say_so_and_leave() {
        // The scratch home has no engine socket: nothing can answer, and
        // nothing may be started.
        for line in [&["attach", "t1"][..], &["run", "sh", "-c", "exit 3"]] {
            let (code, out, err) = run_line(&process(line));
            assert_eq!((code, out.as_str()), (EXIT_FAILED, ""), "{line:?}");
            assert!(err.contains("The engine is not running"), "{line:?}: {err}");
        }
        let (code, _, err) = run_line(&process(&["attach"]));
        assert_eq!(code, super::super::EXIT_USAGE);
        assert!(err.contains("<ID>"), "{err}");
        assert_eq!(run_line(&process(&["run"])).0, super::super::EXIT_USAGE);
    }
}
