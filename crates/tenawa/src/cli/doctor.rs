//! `tenawa doctor`: what works, what has to be fixed and how, and what is
//! undecided or cannot be known from this computer.
//!
//! It measures nothing of its own. It reads what `tenawa status` gathers
//! ([`status::collect`]: the engine, the service, the role, the outside
//! address, the start mode, the joined computers, the main computer, the
//! last error), the list of connections, and from the call history the
//! most recent `start_session` line (how it ended and when). It starts no
//! program, opens no terminal and asks nobody outside this computer; with
//! the service down it answers as `status` does.
//!
//! # The three states
//!
//! Every check is in one of three states, and one rule says which:
//!
//! - `ok`: what the check is about works.
//! - `fix`: only when the code itself knows that something is broken: the
//!   engine is not running or too old, the service is not running, a joined
//!   computer is not connected, the main computer is not reached from a
//!   joined one. A `fix` check carries one line that says how to fix it.
//! - `unknown`: what is undecided (no outside address yet, no start mode
//!   chosen) or what this computer cannot know (whether an agent can be
//!   started: the history says only that the last `start_session` call
//!   failed, with its error code, not which agent or why; an outside
//!   address on a port some chat apps do not take; a last error the
//!   service recorded). It never makes the exit code 1.
//!
//! The exit code is `1` when at least one check is `fix`, else `0`. The
//! last line, `Next:`, says how many things there are to fix or, when
//! there is none, the one step that follows from the state.
//!
//! The outside address line may carry one more sentence: when a request
//! last came in by the address's host name since the service started (the
//! service remembers that time, in memory, and nothing else of the
//! request), or that none has. It is only text: the line's state and the
//! exit code are the same without it, and it is absent when there is no
//! usable outside address or no service to say it.
//!
//! It shows no session: no names, no folders, no screen text. A
//! `start_session` line that is about a hidden session, or one that ended
//! hidden, is not counted at all, so what it says cannot be told from
//! outside what hides it. Of a secret nothing is shown.
//!
//! `--json` prints one object: `{checks: [{check, state, text, fix?}],
//! connections: [{name, kind, level, last_used_at}], to_fix, next}`. The
//! words in it are in the language of the settings, and a time in a
//! sentence is in UTC (RFC 3339), as every time in JSON is.

use super::here::Here;
use super::local_time::local_time;
use super::setup::how_to;
use super::status::{self, EngineState, OutsideRequest, Status, collect, service_start_hint};
use super::{App, CommandSpec, EXIT_FAILED, EXIT_OK, Out};
use crate::lang::{Lang, Words, display_width, padded};
use crate::process::LocalZone;
use crate::remote::address::outside_parts;
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Value, json};
use std::path::Path;
use tenawa_core::ErrorCode;
use tenawa_engine::EngineStart;
use tenawa_setup::autostart::registered_service_program;
use tenawa_store::chrono::{DateTime, SecondsFormat, Utc};
use tenawa_store::{Connection, ConnectionKind, HistoryEntry, HistoryQuery, Settings, Store};
use tenawa_tools::HiddenSessions;
use tenawa_tools::create::words::PROGRAM_NOT_FOUND;

pub fn command() -> CommandSpec {
    CommandSpec {
        name: "doctor",
        about: Words::new(
            "Check what works here, what has to be fixed and how, and what is not decided",
            "무엇이 되는지, 무엇을 어떻게 고쳐야 하는지, 무엇이 정해지지 않았는지 점검합니다",
        ),
        hidden: false,
        args: |command, lang: Lang| {
            command.arg(
                Arg::new("json").long("json").action(ArgAction::SetTrue).help(
                    lang.pick("Print JSON instead of text", "글 대신 JSON 으로 출력합니다").to_string(),
                ),
            )
        },
        run,
    }
}

fn run(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    let facts = Facts { status: collect(app), start: last_start(app), registration: registration_of(app) };
    let port = app
        .settings
        .as_ref()
        .map_or_else(|_| Settings::default().remote.port, |settings| settings.remote.port);
    if matches.get_flag("json") {
        let report = report(&facts, port, app.lang, None);
        out.json(&report.as_json());
        report.exit_code()
    } else {
        let report = report(&facts, port, app.lang, Some(app.process.local_zone));
        out.write(&report.as_text(app.lang));
        report.exit_code()
    }
}

/// What was last done to start an agent, as the call history says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    /// No `start_session` call that may be counted is in the history: it
    /// holds none, or only calls aimed at other computers, or only calls
    /// about hidden sessions (one sentence for the three, so that it is true
    /// in each and says nothing about what is hidden).
    Never,
    /// The most recent `start_session` call that may be counted: whether
    /// it succeeded, its error code if it has one, the word the history
    /// kept of why it failed if it has one (a fixed word of the engine or
    /// of tenawa, see decision 0114), and when.
    Seen { ok: bool, error: Option<ErrorCode>, kind: Option<String>, at: DateTime<Utc> },
    /// The history, or what hides lines of it, could not be read.
    Unreadable(String),
}

/// What the registration file of the service says about the program it runs. Only the one case
/// that the code knows to be broken has a value of its own: everything else (no registration of
/// setup's, no file, a file that cannot be read or whose program cannot be told with certainty,
/// a program that is there, Windows, no home) is [`Registration::Silent`], and doctor says nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Registration {
    Silent,
    /// The registration setup made names a program (shown as a person is shown a path) that is
    /// not a file that exists.
    PointsNowhere(String),
}

/// What the checks are made from.
#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    pub status: Status,
    pub start: Start,
    pub registration: Registration,
}

/// Read the registration of the service (never written): the program its file names, when the
/// setup record says that setup registered the service and the program can be told with
/// certainty (`tenawa_setup::autostart::registered_service_program`), and whether that program
/// is gone. A program that cannot be looked at (a permission) is not called gone.
fn registration_of(app: &App<'_>) -> Registration {
    let Ok(here) = Here::of(app) else { return Registration::Silent };
    here.with(app, |place| {
        registered_service_program(place)
            .filter(|program| is_gone(program))
            .map_or(Registration::Silent, |program| Registration::PointsNowhere(place.shown(&program)))
    })
}

/// Whether the path is a file that does not exist: the answer of the file system is "not found"
/// (a link that leads nowhere counts), and nothing else, a refused look included, counts.
fn is_gone(program: &Path) -> bool {
    matches!(std::fs::metadata(program), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
}

/// The most recent `start_session` line of the call history that doctor
/// may count: aimed at this computer, and not about a hidden session. Nothing
/// is created for a look, and what cannot be read is not guessed. A line of
/// the history that is not a valid line is skipped, as everywhere the
/// history is read.
fn last_start(app: &App<'_>) -> Start {
    if !app.dirs.data.is_dir() {
        return Start::Never;
    }
    let unreadable = |error: &dyn std::fmt::Display| Start::Unreadable(error.to_string());
    let store = match Store::open(&app.dirs) {
        Ok(store) => store,
        Err(error) => return unreadable(&error),
    };
    let query = HistoryQuery {
        since: None,
        limit: usize::MAX,
        tool: Some("start_session".to_string()),
        caller: None,
    };
    let lines = match store.history(&query) {
        Ok(lines) => lines,
        Err(error) => return unreadable(&error),
    };
    // Without the marks nobody can tell which line is about a hidden session.
    let hidden = match store.hidden_now() {
        Ok(hidden) => hidden,
        Err(error) => return unreadable(&error),
    };
    let host = app
        .settings
        .as_ref()
        .ok()
        .and_then(|settings| settings.host.clone())
        .unwrap_or_else(|| app.process.short_host());
    let mut sight = HiddenSessions::new();
    sight.add_now(&host, hidden);
    // One rule: the check is about starts on this computer. A line aimed at
    // another computer is not counted, with a session name or without
    // (whether a session of another computer is hidden is that computer's to
    // say, and nobody here can read it). A line about a hidden session of
    // this computer, or one that ended hidden, is not counted either.
    let here =
        |line: &HistoryEntry| line.host.as_deref().is_none_or(|aimed| aimed.eq_ignore_ascii_case(&host));
    match lines.into_iter().filter(here).find(|line| !sight.hides_line(line)) {
        // The word is shown only when it has the shape the history keeps, whatever the file holds.
        Some(HistoryEntry { at, error, ok, kind, .. }) => {
            Start::Seen { ok, error, kind: kind.as_deref().and_then(tenawa_store::kind_word), at }
        }
        None => Start::Never,
    }
}

/// How sure a check is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Ok,
    Fix,
    Unknown,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Ok => "ok",
            State::Fix => "fix",
            State::Unknown => "unknown",
        }
    }

    /// The mark in front of a line of text.
    fn mark(self) -> &'static str {
        match self {
            State::Ok => "✔",
            State::Fix => "✘",
            State::Unknown => "?",
        }
    }
}

/// One check: its id, its state, what it found, and, for a `fix`, how to
/// fix it (for the others, what to know or do about it, when there is
/// something).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub id: &'static str,
    label: &'static str,
    pub state: State,
    pub text: String,
    /// How to fix it: only a `fix` check has one.
    pub fix: Option<String>,
    /// More to know or do about an `ok` or `unknown` check.
    note: Option<String>,
}

impl Check {
    fn ok(id: &'static str, label: &'static str, text: impl Into<String>) -> Check {
        Check { id, label, state: State::Ok, text: text.into(), fix: None, note: None }
    }

    fn fix(id: &'static str, label: &'static str, text: impl Into<String>, fix: impl Into<String>) -> Check {
        Check { id, label, state: State::Fix, text: text.into(), fix: Some(fix.into()), note: None }
    }

    fn unknown(id: &'static str, label: &'static str, text: impl Into<String>) -> Check {
        Check { id, label, state: State::Unknown, text: text.into(), fix: None, note: None }
    }

    fn noted(mut self, note: impl Into<String>) -> Check {
        self.note = Some(note.into());
        self
    }

    /// One more sentence after the note this check has, or as its note.
    fn also_noted(mut self, sentence: impl Into<String>) -> Check {
        let sentence = sentence.into();
        self.note = Some(match self.note.take() {
            Some(note) => format!("{note} {sentence}"),
            None => sentence,
        });
        self
    }

    /// What `--json` says: the sentence, with its note when it has one.
    fn as_json(&self) -> Value {
        let text = match &self.note {
            Some(note) => format!("{} {note}", self.text),
            None => self.text.clone(),
        };
        let mut check = json!({"check": self.id, "state": self.state.as_str(), "text": text});
        if let Some(fix) = &self.fix {
            check["fix"] = json!(fix);
        }
        check
    }
}

/// One connection of the list `doctor` shows: who, how it came to be, what
/// it may do and when it was last used. No id, no key, no token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    name: String,
    kind: ConnectionKind,
    level: Option<&'static str>,
    last_used_at: Option<DateTime<Utc>>,
}

impl Row {
    fn of(connection: &Connection) -> Row {
        Row {
            name: connection.name.clone(),
            kind: connection.kind,
            level: connection.level.map(tenawa_core::Level::as_str),
            last_used_at: connection.last_used_at,
        }
    }
}

/// Everything `tenawa doctor` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub checks: Vec<Check>,
    pub connections: Vec<Row>,
    pub to_fix: usize,
    pub next: String,
    /// The time the sentences were made with: local, or UTC for JSON.
    zone: Option<LocalZone>,
}

impl Report {
    /// `1` when at least one check has to be fixed, else `0`.
    pub fn exit_code(&self) -> u8 {
        if self.to_fix > 0 { EXIT_FAILED } else { EXIT_OK }
    }

    pub fn as_json(&self) -> Value {
        let kind = |kind: ConnectionKind| json!(kind);
        json!({
            "checks": self.checks.iter().map(Check::as_json).collect::<Vec<Value>>(),
            "connections": self.connections.iter().map(|row| json!({
                "name": row.name,
                "kind": kind(row.kind),
                "level": row.level,
                "last_used_at": row.last_used_at.map(|at| at.to_rfc3339_opts(SecondsFormat::Secs, true)),
            })).collect::<Vec<Value>>(),
            "to_fix": self.to_fix,
            "next": self.next,
        })
    }

    pub fn as_text(&self, lang: Lang) -> String {
        let zone = self.zone.unwrap_or(LocalZone::Fixed(0));
        let width = self.checks.iter().map(|check| display_width(check.label)).max().unwrap_or(0) + 2;
        let mut text = String::new();
        for check in &self.checks {
            text.push_str(&format!(
                "  {} {}{}\n",
                check.state.mark(),
                padded(check.label, width),
                clean(&check.text)
            ));
            let below = " ".repeat(width + 4);
            if let Some(fix) = &check.fix {
                text.push_str(&format!("{below}{}: {}\n", lang.pick("How to fix", "고치는 법"), clean(fix)));
            }
            if let Some(note) = &check.note {
                text.push_str(&format!("{below}{}\n", clean(note)));
            }
        }
        let label = lang.pick("Connections", "연결");
        if self.connections.is_empty() {
            text.push_str(&format!("  {label}: {}\n", lang.none()));
        } else {
            text.push_str(&format!("  {label}:\n"));
            for row in &self.connections {
                let used = match row.last_used_at {
                    Some(at) => format!(
                        "{} {}",
                        lang.pick("last used", "마지막 사용"),
                        local_time(&at.to_rfc3339(), zone)
                    ),
                    None => lang.pick("never used", "쓴 적 없음").to_string(),
                };
                let level = row.level.map(|level| level_word(level, lang)).unwrap_or_default();
                let level = if level.is_empty() { String::new() } else { format!(", {level}") };
                text.push_str(&format!(
                    "    {} ({}{level}, {used})\n",
                    clean(&row.name),
                    kind_word(row.kind, lang)
                ));
            }
        }
        text.push_str(&format!("{} {}\n", lang.pick("Next:", "다음:"), self.next));
        text
    }
}

/// A name or a word that came from a file or from another program, as one
/// line of the text a person reads: a control character (an escape, a bell,
/// a line break) is replaced, so that it cannot move the cursor, ring or
/// rewrite the screen. (`--json` is escaped by the serializer.)
pub(super) fn clean(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { '?' } else { c }).collect()
}

fn kind_word(kind: ConnectionKind, lang: Lang) -> &'static str {
    match kind {
        ConnectionKind::Login => lang.pick("login", "로그인"),
        ConnectionKind::Key => lang.pick("key", "열쇠"),
        ConnectionKind::Member => lang.pick("joined computer", "합류한 컴퓨터"),
    }
}

fn level_word(level: &str, lang: Lang) -> &'static str {
    match level {
        "view" => lang.pick("view", "보기만"),
        "full" => lang.pick("full", "전부"),
        _ => "",
    }
}

/// Make the report from what was found. `zone` is the local time the
/// sentences show their times in; `None` shows them in UTC, as JSON does.
/// `remote_port` is the port of the entrance on this computer (for the way
/// to get an outside address).
pub fn report(facts: &Facts, remote_port: u16, lang: Lang, zone: Option<LocalZone>) -> Report {
    let status = &facts.status;
    let member = status.role.as_deref() == Some("member");
    let mut checks = vec![engine_check(status, lang), service_check(status, lang)];
    if let Registration::PointsNowhere(program) = &facts.registration {
        checks.push(registration_check(program, lang));
    }
    if let Some(listens) = status.entrance {
        checks.push(entrance_check(status, listens, lang));
    }
    if !member {
        checks.push(address_check(status, lang, zone));
    }
    checks.push(start_session_check(&facts.start, facts.status.choice_file.is_some(), lang, zone));
    if !status.joined.is_empty() {
        checks.push(joined_check(status, lang));
    }
    if status.main_address.is_some() {
        checks.push(main_check(status, lang));
    }
    checks.push(start_mode_check(status, lang));
    checks.push(last_error_check(status, lang));
    let to_fix = checks.iter().filter(|check| check.state == State::Fix).count();
    let next = next_step(facts, to_fix, remote_port, lang);
    Report { checks, connections: status.connection_list.iter().map(Row::of).collect(), to_fix, next, zone }
}

fn engine_check(status: &Status, lang: Lang) -> Check {
    let label = lang.pick("Engine", "엔진");
    match &status.engine {
        EngineState::Running(version) => Check::ok(
            "engine",
            label,
            format!("{}, {} {version}", lang.pick("running", "실행 중"), lang.pick("version", "버전")),
        ),
        EngineState::Down => Check::fix(
            "engine",
            label,
            lang.pick("not running", "꺼져 있음"),
            engine_down_advice(status, lang),
        ),
        EngineState::Denied { at_medium } => Check::fix(
            "engine",
            label,
            lang.pick("cannot be opened (access denied)", "열 수 없음 (접근 거부)"),
            engine_denied_fix(*at_medium, lang),
        ),
        EngineState::TooOld(version) => Check::fix(
            "engine",
            label,
            format!("{} ({} {version})", lang.pick("too old", "버전이 낮음"), lang.pick("version", "버전")),
            status.too_old_hint(lang),
        ),
        EngineState::Unknown(reason) => {
            Check::unknown("engine", label, format!("{} ({reason})", lang.pick("unknown", "알 수 없음")))
        }
    }
}

/// What to say when Windows refused to open the engine's pipe. The code knows that access was denied and at which
/// integrity level this process runs, not who started the engine: at the ordinary (medium) level the likely cause
/// is an engine that was started in an administrator window (a process that is not elevated is kept out of the
/// pipe of one that is), and the way out is to start the engine again from an ordinary window. At any other level
/// (or when it could not be read) the likely cause is not named.
pub(crate) fn engine_denied_fix(at_medium: bool, lang: Lang) -> &'static str {
    if at_medium {
        lang.pick(
            "Windows refused to open the engine's pipe (access denied). This process runs at the ordinary integrity level, so the likely cause is an engine that was started in an administrator window (a process that is not elevated cannot open its pipe). Stop that engine and start it again from an ordinary window (not \"Run as administrator\").",
            "Windows 가 엔진의 파이프를 열어 주지 않았습니다(접근 거부). 이 프로세스는 보통 권한으로 돌고 있으므로, 관리자 창에서 켠 엔진일 가능성이 큽니다(권한을 올리지 않은 프로세스는 그 파이프를 열 수 없습니다). 그 엔진을 끄고 보통 창(「관리자 권한으로 실행」이 아닌 창)에서 다시 켜 주세요.",
        )
    } else {
        lang.pick(
            "Windows refused to open the engine's pipe (access denied). The engine may have been started by another account or at a higher integrity level than this process runs at. Start the engine again from the same kind of window that you run tenawa in.",
            "Windows 가 엔진의 파이프를 열어 주지 않았습니다(접근 거부). 다른 계정이 켰거나 이 프로세스보다 높은 권한으로 켠 엔진일 수 있습니다. tenawa 를 실행하는 창과 같은 종류의 창에서 엔진을 다시 켜 주세요.",
        )
    }
}

/// How to fix an engine that does not answer, on the computer this runs on: where the person chooses by
/// a line in the settings file ([`Status::choice_file`]: Windows, which has no setup command for it) the
/// sentences of [`engine_down_fix_by_a_line`], elsewhere those of [`engine_down_fix`].
pub(super) fn engine_down_advice(status: &Status, lang: Lang) -> String {
    match &status.choice_file {
        Some(file) => engine_down_fix_by_a_line(status, file, lang),
        None => engine_down_fix(status, lang).to_string(),
    }
}

/// [`engine_down_fix`] where the choice is a line in the settings file `file`: the engine program is
/// found in the folders of the `PATH` that `tenawa serve` was started with (not by a login shell), and
/// `tenawa setup` is not there to choose with. Only what the code knows is said: who starts the
/// engine, whether the service runs, where the program is looked for, and that the service's own
/// words about a start that failed are in `Last error` of `tenawa status`.
fn engine_down_fix_by_a_line(status: &Status, file: &str, lang: Lang) -> String {
    match (status.engine_start, status.service.is_some()) {
        (Some(EngineStart::Own), true) => lang.pick(
            "`engine_start` is `self`: the service starts the engine, and tries again after a wait that doubles from 5 seconds up to 5 minutes. It looks for `herdr-core.exe` in the folders of the PATH that `tenawa serve` was started with (only folders written with their full path; the current folder is not looked in). If it stays down, `Last error` of `tenawa status` may say why, for example that the program was not found.",
            "`engine_start` 가 `self` 라서 서비스가 엔진을 켭니다. 켜지 못하면 5 초부터 두 배씩, 최대 5 분까지 기다렸다가 다시 켭니다. `herdr-core.exe` 는 `tenawa serve` 를 켤 때의 PATH 에 있는 폴더에서 찾습니다(전체 경로로 적힌 폴더만 보고, 현재 폴더는 보지 않습니다). 계속 꺼져 있으면 `tenawa status` 의 `마지막 오류` 가 이유를 말해 줄 수 있습니다. 예를 들면 프로그램을 찾지 못했다는 말입니다.",
        )
        .to_string(),
        (Some(EngineStart::Own), false) => engine_down_fix(status, lang).to_string(),
        (Some(EngineStart::External) | None, _) => match lang {
            Lang::En => format!(
                "tenawa does not start the engine here (`engine_start` is `external` or not chosen): start it yourself from an ordinary window (not \"Run as administrator\"), or set `engine_start` to `\"self\"` in the settings file `{file}` (add the line `engine_start = \"self\"` if there is none; the line stands at the top of the file, before any `[section]`) so that the service (`tenawa serve`) starts it. `tenawa setup --engine-start self` is not available on Windows."
            ),
            Lang::Ko => format!(
                "여기서는 tenawa 가 엔진을 켜지 않습니다(`engine_start` 가 `external` 이거나 정하지 않음). 직접 보통 창(「관리자 권한으로 실행」이 아닌 창)에서 켜거나, 설정 파일 `{file}` 에서 `engine_start` 를 `\"self\"` 로 정하세요(그 줄이 없으면 `engine_start = \"self\"` 한 줄을 더하세요. 그 줄은 파일의 맨 위, `[section]` 같은 구역 줄보다 앞에 둡니다). 그러면 서비스(`tenawa serve`)가 켭니다. `tenawa setup --engine-start self` 는 윈도우에서 쓸 수 없습니다."
            ),
        },
    }
}

/// How to fix an engine that does not answer: only what the code knows at
/// this point (who starts the engine, and whether the service runs).
fn engine_down_fix(status: &Status, lang: Lang) -> &'static str {
    match (status.engine_start, status.service.is_some()) {
        (Some(EngineStart::Own), true) => lang.pick(
            "`engine_start` is `self`: the service starts the engine, and tries again after a wait that doubles from 5 seconds up to 5 minutes. It looks for `hc` on the PATH of your login shell, and then in ~/.local/bin. If it stays down, `Last error` of `tenawa status` may say why.",
            "`engine_start` 가 `self` 라서 서비스가 엔진을 켭니다. 켜지 못하면 5 초부터 두 배씩, 최대 5 분까지 기다렸다가 다시 켭니다. `hc` 는 로그인 셸의 PATH 에서 찾고, 없으면 ~/.local/bin 에서 찾습니다. 계속 꺼져 있으면 `tenawa status` 의 `마지막 오류` 가 이유를 말해 줄 수 있습니다.",
        ),
        (Some(EngineStart::Own), false) => lang.pick(
            "`engine_start` is `self`: the service starts the engine once it runs, and the service is not running (see the line for it).",
            "`engine_start` 가 `self` 라서 서비스가 돌면 엔진을 켭니다. 지금 서비스가 꺼져 있습니다(서비스 줄을 보세요).",
        ),
        (Some(EngineStart::External) | None, _) => lang.pick(
            "tenawa does not start the engine here (`engine_start` is `external` or not chosen): start it the way you started it before, or run `tenawa setup --engine-start self` so that the service starts it.",
            "여기서는 tenawa 가 엔진을 켜지 않습니다(`engine_start` 가 `external` 이거나 정하지 않음). 전에 켜던 방법으로 켜거나, `tenawa setup --engine-start self` 로 서비스가 켜게 하세요.",
        ),
    }
}

/// The service's registration (the file that starts it at login) names a program that is not
/// there. Said only for what the code knows: the file names it, and no such file exists.
fn registration_check(program: &str, lang: Lang) -> Check {
    Check::fix(
        "registration",
        lang.pick("Registration", "등록"),
        match lang {
            Lang::En => format!("the service's registration names a program that is not there ({program})"),
            Lang::Ko => format!("서비스 등록이 없는 프로그램을 가리킵니다 ({program})"),
        },
        lang.pick(
            "Run `tenawa setup` again: it registers the service again with the program that runs it.",
            "`tenawa setup` 을 다시 실행하세요. 그 명령을 실행하는 프로그램으로 서비스 등록이 다시 만들어집니다.",
        ),
    )
}

fn service_check(status: &Status, lang: Lang) -> Check {
    let label = lang.pick("Service", "서비스");
    match &status.service {
        Some(service) => Check::ok(
            "service",
            label,
            format!("{} (pid {})", lang.pick("running", "실행 중"), service["pid"]),
        ),
        None => Check::fix(
            "service",
            label,
            lang.pick("not running", "꺼져 있음"),
            service_start_hint(lang, status.choice_file.is_some()),
        ),
    }
}

/// The entrance line, on Windows only ([`Status::entrance`]): where it stands, and that tenawa cannot
/// turn an outside address on there yet.
fn entrance_check(status: &Status, listens: bool, lang: Lang) -> Check {
    let label = lang.pick("Outside entrance", "바깥 입구");
    let text = status::entrance_text(listens, lang);
    let check = if listens {
        Check::ok("outside_entrance", label, text)
    } else {
        Check::unknown("outside_entrance", label, text).noted(lang.pick(
            "It opens when the settings turn it on (`enabled = true` under `[remote]`), or when a key or an approved login exists; `enabled = false` keeps it closed.",
            "설정에서 켜거나(`[remote]` 아래의 `enabled = true`), 열쇠나 승인한 로그인이 있으면 열립니다. `enabled = false` 면 닫혀 있습니다.",
        ))
    };
    let cannot = lang.pick(
        "tenawa on Windows cannot turn an outside address on yet.",
        "윈도우의 tenawa 는 아직 바깥 주소를 켤 수 없습니다.",
    );
    let check = check.also_noted(cannot);
    if status.outside_address.is_some() {
        return check;
    }
    check.also_noted(lang.pick(
        "So a chat app outside this computer cannot reach it.",
        "그래서 이 컴퓨터 밖의 채팅 앱은 닿을 수 없습니다.",
    ))
}

/// The outside address line: its state is the address's own (see
/// [`address_state`]); when the running service says so, one sentence is
/// added about the last request that came in by the address's name. The
/// sentence never changes the state.
fn address_check(status: &Status, lang: Lang, zone: Option<LocalZone>) -> Check {
    let check = address_state(status, lang);
    let usable = status.usable_outside_address().is_some();
    let sentence = match status.last_outside_request() {
        OutsideRequest::At(at) if usable => {
            let when = zone.map_or_else(|| at.to_string(), |zone| local_time(at, zone));
            format!(
                "{}: {when}",
                lang.pick(
                    "The last request under this address's name since the service started",
                    "서비스가 켜진 뒤 이 주소의 이름으로 온 마지막 요청"
                )
            )
        }
        OutsideRequest::None if usable => lang
            .pick(
                "No request has come in under this address's name since the service started. If an app has already tried to connect, see the steps in guide/connect.md, \"When no request has come in by the address's name\".",
                "서비스가 켜진 뒤 이 주소의 이름으로 온 요청이 아직 없습니다. 앱에서 이미 연결을 시도했다면 guide/connect.ko.md 의 \"주소의 이름으로 온 요청이 없을 때\" 의 순서를 보세요.",
            )
            .to_string(),
        _ => return check,
    };
    check.also_noted(sentence)
}

fn address_state(status: &Status, lang: Lang) -> Check {
    let label = lang.pick("Outside address", "바깥 주소");
    let Some(address) = &status.outside_address else {
        return Check::unknown("outside_address", label, lang.pick("none yet", "아직 없음"));
    };
    // Only a plain address is ever shown: one with a user part, a query or
    // a fragment may carry a secret, and the entrance does not use it.
    let Some((authority, _)) = outside_parts(address) else {
        return Check::unknown("outside_address", label, status::not_usable_address(lang))
            .noted(not_usable_note_here(status, lang));
    };
    match port_of(&authority) {
        Some(443) => {
            Check::ok("outside_address", label, format!("{address} ({} 443)", lang.pick("port", "포트")))
        }
        Some(port) => Check::unknown(
            "outside_address",
            label,
            format!("{address} ({} {port})", lang.pick("port", "포트")),
        )
        .noted(not_443(lang)),
        None => Check::unknown(
            "outside_address",
            label,
            format!("{address} ({})", lang.pick("its port could not be read", "포트를 읽을 수 없음")),
        )
        .noted(not_443(lang)),
    }
}

/// What to do about an outside address in the settings that tenawa cannot use.
pub(super) fn not_usable_note(lang: Lang) -> &'static str {
    lang.pick(
        "It has to be a plain `https://host[:port][/path]` address; `tenawa address set https://<its address>` writes one.",
        "`https://호스트[:포트][/경로]` 꼴의 평범한 주소여야 합니다. `tenawa address set https://<그 주소>` 로 적습니다.",
    )
}

/// [`not_usable_note`] for the computer this runs on: where there is no `tenawa address` (Windows, known from
/// [`Status::choice_file`]) no command is offered, because there is none.
fn not_usable_note_here(status: &Status, lang: Lang) -> &'static str {
    if status.choice_file.is_some() {
        lang.pick(
            "It has to be a plain `https://host[:port][/path]` address; tenawa on Windows has no command that writes one yet.",
            "`https://호스트[:포트][/경로]` 꼴의 평범한 주소여야 합니다. 윈도우의 tenawa 에는 아직 그것을 적는 명령이 없습니다.",
        )
    } else {
        not_usable_note(lang)
    }
}

/// What to know about an outside address that is not on port 443.
fn not_443(lang: Lang) -> &'static str {
    lang.pick(
        "Some chat apps do not take an address on a port other than 443; see guide/connect.md, \"Get an outside address\".",
        "채팅 앱 중에는 443 이 아닌 포트의 주소를 받지 않는 것이 있습니다. guide/connect.ko.md 의 \"바깥 주소 마련하기\" 를 보세요.",
    )
}

/// The port the authority of a plain outside address names (what
/// [`outside_parts`] gives): `443` when it names none (`https` has that
/// one), `None` when what stands where the port is cannot be read.
fn port_of(authority: &str) -> Option<u16> {
    match authority.rsplit_once(':') {
        None => Some(443),
        Some((_, port)) => port.parse().ok(),
    }
}

/// `windows`: known from [`Status::choice_file`], as everywhere in this report.
fn start_session_check(start: &Start, windows: bool, lang: Lang, zone: Option<LocalZone>) -> Check {
    let label = lang.pick("Starting agents", "에이전트 띄우기");
    let when = |at: &DateTime<Utc>| {
        let utc = at.to_rfc3339_opts(SecondsFormat::Secs, true);
        zone.map_or(utc.clone(), |zone| local_time(&utc, zone))
    };
    match start {
        Start::Seen { ok: true, at, .. } => Check::ok(
            "start_session",
            label,
            format!(
                "{} ({})",
                lang.pick(
                    "the last `start_session` call counted succeeded",
                    "센 `start_session` 호출 가운데 마지막 것이 성공했습니다"
                ),
                when(at)
            ),
        ),
        Start::Seen { ok: false, error, kind, at } => Check::unknown(
            "start_session",
            label,
            format!(
                "{}: {} ({})",
                lang.pick(
                    "the last `start_session` call counted failed",
                    "센 `start_session` 호출 가운데 마지막 것이 실패했습니다"
                ),
                match (error, kind) {
                    (Some(code), Some(word)) => format!("{code}, {word}"),
                    (Some(code), None) => code.to_string(),
                    (None, Some(word)) => word.clone(),
                    (None, None) => lang.pick("no error code", "오류 코드 없음").to_string(),
                },
                when(at)
            ),
        )
        .noted(match kind.as_deref() {
            // Windows has no launcher and so no code 127.
            Some(PROGRAM_NOT_FOUND) if windows => lang.pick(
                "A program was not found: tenawa found no `.exe`, `.cmd` or `.bat` file for it on the service's search path or at the full path a definition names, and started nothing; or a batch file ended at once with code 9009, the command prompt's code for a command it does not find. The history does not say which. A definition file that names the full path of the program helps (guide/tools.md, \"Agent definition files\").",
                "프로그램을 찾지 못했습니다. 서비스의 검색 경로에도, 정의에 적힌 전체 경로에도 그 프로그램의 `.exe`, `.cmd`, `.bat` 파일이 없어 아무것도 띄우지 않았거나, 배치 파일이 곧바로 코드 9009(명령 프롬프트가 명령을 찾지 못했을 때의 코드)로 끝난 것입니다. 어느 쪽인지는 기록에 없습니다. 프로그램의 전체 경로를 적은 정의 파일을 더합니다 (guide/tools.md 의 \"Agent definition files\").",
            ),
            Some(PROGRAM_NOT_FOUND) => lang.pick(
                "The launcher ended with code 127: the program, or an interpreter it needs (the program named on its first line, such as `node`), was not found on the engine's search path; often it is on the search path of your own shell only. The history does not say which agent. A definition file that names the full path of the program and of its interpreter helps (guide/tools.md, \"Agent definition files\").",
                "런처가 종료 코드 127 로 끝났습니다. 프로그램이나 그것이 필요로 하는 인터프리터(프로그램의 첫 줄이 가리키는 프로그램, 예: `node`)를 엔진의 검색 경로에서 찾지 못한 것으로, 사용자 셸의 검색 경로에만 있는 경우가 흔합니다. 기록에는 어느 에이전트인지가 없습니다. 프로그램과 그 인터프리터의 전체 경로를 적은 정의 파일을 더합니다 (guide/tools.md 의 \"Agent definition files\").",
            ),
            Some(_) => lang.pick(
                "The word is the one reason the history keeps of this failure; the history does not say which agent, and holds no text.",
                "이 낱말이 기록에 남는 이 실패의 이유의 전부입니다. 기록에는 어느 에이전트인지가 없고 글도 없습니다.",
            ),
            None => lang.pick(
                "The history does not say which agent or why. If the engine did not find the agent's program, a definition file that names its full path helps (guide/tools.md, \"Agent definition files\").",
                "기록에는 어느 에이전트인지, 왜 실패했는지가 없습니다. 엔진이 에이전트 프로그램을 찾지 못한 것이면, 전체 경로를 적은 정의 파일을 더합니다 (guide/tools.md 의 \"Agent definition files\").",
            ),
        }),
        Start::Never => Check::unknown(
            "start_session",
            label,
            lang.pick(
                "no `start_session` call for this computer that doctor counts (calls for other computers and for hidden sessions are not counted)",
                "이 컴퓨터에 대해 doctor 가 세는 `start_session` 호출이 없습니다 (다른 컴퓨터에 대한 호출과 숨긴 세션에 대한 호출은 세지 않습니다)",
            ),
        ),
        Start::Unreadable(reason) => Check::unknown(
            "start_session",
            label,
            format!("{}: {reason}", lang.pick("the call history could not be read", "호출 기록을 읽을 수 없습니다")),
        ),
    }
}

fn joined_check(status: &Status, lang: Lang) -> Check {
    let label = lang.pick("Joined computers", "합류한 컴퓨터");
    let computers = status.computers_json();
    let state = |computer: &Value| computer["connected"].as_bool();
    let shown: Vec<String> = computers
        .iter()
        .map(|computer| {
            let said = match state(computer) {
                Some(true) => lang.pick("connected", "연결됨"),
                Some(false) => lang.pick("not connected", "연결 안 됨"),
                None => cannot_tell(status, lang),
            };
            format!("{} ({said})", computer["host"].as_str().unwrap_or_default())
        })
        .collect();
    let text = shown.join(", ");
    if computers.iter().any(|computer| state(computer) == Some(false)) {
        Check::fix(
            "joined_computers",
            label,
            text,
            lang.pick(
                "On the computer that is not connected, run `tenawa doctor` and follow what it says there.",
                "연결 안 된 컴퓨터에서 `tenawa doctor` 를 실행하고 거기서 알려 주는 대로 하세요.",
            ),
        )
    } else if computers.iter().any(|computer| state(computer).is_none()) {
        Check::unknown("joined_computers", label, text)
    } else {
        Check::ok("joined_computers", label, text)
    }
}

fn main_check(status: &Status, lang: Lang) -> Check {
    let label = lang.pick("Main computer", "대표 컴퓨터");
    let main = status.main_json();
    // Only an address `tenawa join` takes is shown (a hand-edited settings
    // file may hold one with a user part or a query, which may be a secret).
    let address = status
        .main_address
        .as_deref()
        .and_then(status::shown_main_address)
        .map_or_else(|| status::not_usable_main_address(lang).to_string(), str::to_string);
    match (main["reached"].as_bool(), main["refused"] == true) {
        (Some(true), _) => Check::ok("main_computer", label, format!("{address} ({})", lang.pick("reached", "닿음"))),
        (Some(false), true) => Check::fix(
            "main_computer",
            label,
            format!(
                "{address} ({})",
                lang.pick(
                    "not reached: this computer was removed there",
                    "안 닿음: 대표에서 이 컴퓨터를 떼어 냈습니다"
                )
            ),
            lang.pick(
                "Run `tenawa leave` here, then join again with `tenawa join <main address>`.",
                "여기서 `tenawa leave` 를 실행한 뒤 `tenawa join <대표 주소>` 로 다시 합류하세요.",
            ),
        ),
        (Some(false), false) => Check::fix(
            "main_computer",
            label,
            format!("{address} ({})", lang.pick("not reached", "안 닿음")),
            lang.pick(
                "On the main computer run `tenawa doctor`; if its outside address changed, run `tenawa leave` here, revoke this computer's row there (`tenawa connections revoke <id>`), then `tenawa join <new main address>`.",
                "대표 컴퓨터에서 `tenawa doctor` 를 실행하세요. 바깥 주소가 바뀐 것이면 여기서 `tenawa leave` 를 실행하고, 대표에서 이 컴퓨터의 연결을 끊은 뒤(`tenawa connections revoke <id>`) `tenawa join <새 대표 주소>` 를 실행하세요.",
            ),
        ),
        (None, _) => Check::unknown(
            "main_computer",
            label,
            format!("{address} ({})", cannot_tell(status, lang)),
        ),
    }
}

/// Why nobody can tell whether a computer is connected: the service is not
/// running, or it runs and does not say (its answer has no line to the
/// computer in question).
fn cannot_tell(status: &Status, lang: Lang) -> &'static str {
    if status.service.is_some() {
        lang.pick("unknown: the service does not say", "알 수 없음: 서비스가 알려 주지 않음")
    } else {
        lang.pick("unknown: the service is not running", "알 수 없음: 서비스가 꺼져 있음")
    }
}

fn start_mode_check(status: &Status, lang: Lang) -> Check {
    let label = lang.pick("Start mode", "시작 모드");
    match &status.start_mode {
        Some(mode) => Check::ok("start_mode", label, mode.clone()),
        // Where there is no `tenawa setup` (Windows, known from `choice_file`) the settings file is named.
        None => {
            let note = match (&status.choice_file, lang) {
                (Some(file), Lang::En) => format!(
                    "To choose it: add the line `start_mode = \"ask\"` or `start_mode = \"bypass\"` to the settings file `{file}`, above any `[section]`."
                ),
                (Some(file), Lang::Ko) => format!(
                    "정하려면 설정 파일 `{file}` 에 `start_mode = \"ask\"` 또는 `start_mode = \"bypass\"` 줄을 어떤 `[section]` 보다 위에 더하세요."
                ),
                (None, _) => lang
                    .pick(
                        "To choose it: `tenawa setup --start-mode ask|bypass`.",
                        "정하려면 `tenawa setup --start-mode ask|bypass` 를 실행하세요.",
                    )
                    .to_string(),
            };
            Check::unknown("start_mode", label, lang.pick("not chosen yet", "아직 정하지 않음")).noted(note)
        }
    }
}

fn last_error_check(status: &Status, lang: Lang) -> Check {
    let label = lang.pick("Last error", "마지막 오류");
    match &status.last_error {
        Some(message) => Check::unknown("last_error", label, message.clone()),
        None => Check::ok("last_error", label, lang.none()),
    }
}

/// What the last line says: how many things there are to fix or, when
/// there is none, the one step that follows from the state.
fn next_step(facts: &Facts, to_fix: usize, remote_port: u16, lang: Lang) -> String {
    let status = &facts.status;
    if to_fix > 0 {
        return match lang {
            Lang::En if to_fix == 1 => "1 thing to fix (the lines marked ✘).".to_string(),
            Lang::En => format!("{to_fix} things to fix (the lines marked ✘)."),
            Lang::Ko => format!("고칠 것이 {to_fix}개 있습니다 (✘ 줄)."),
        };
    }
    if status.role.as_deref() == Some("member") {
        return nothing_to_fix(lang);
    }
    if status.outside_address.as_deref().is_some_and(|address| outside_parts(address).is_none()) {
        return format!(
            "{} {}",
            lang.pick(
                "the outside address in the settings is not one tenawa can use.",
                "설정에 적힌 바깥 주소는 tenawa 가 쓸 수 없는 주소입니다."
            ),
            not_usable_note_here(status, lang)
        );
    }
    // Windows (known from `choice_file`): tenawa cannot turn an outside address on there, so none is
    // offered; what works there is said instead.
    if status.choice_file.is_some() {
        return format!("{} {}", nothing_to_fix(lang), what_works_on_windows(lang));
    }
    if status.outside_address.is_none() {
        return format!(
            "{} {}",
            lang.pick(
                "this computer has no outside address yet.",
                "이 컴퓨터에는 아직 바깥 주소가 없습니다."
            ),
            how_to(lang, remote_port)
        );
    }
    if !status.connection_list.iter().any(|connection| connection.kind == ConnectionKind::Login) {
        return chat_app_hint(lang).to_string();
    }
    nothing_to_fix(lang)
}

fn nothing_to_fix(lang: Lang) -> String {
    lang.pick("nothing is left to fix.", "고칠 것이 더는 없습니다.").to_string()
}

/// What there is to do on Windows when nothing is left to fix: only commands that Windows does not refuse.
fn what_works_on_windows(lang: Lang) -> &'static str {
    lang.pick(
        "On Windows tenawa cannot turn an outside address on yet; the commands that read a session or write to one, such as `tenawa ls`, `tenawa look` and `tenawa say`, work on this computer, and so does `tenawa start_session`, which starts an agent.",
        "윈도우의 tenawa 는 아직 바깥 주소를 켤 수 없습니다. `tenawa ls`, `tenawa look`, `tenawa say` 처럼 세션을 읽거나 세션에 글을 넣는 명령은 이 컴퓨터에서 됩니다. 에이전트를 띄우는 `tenawa start_session` 도 됩니다.",
    )
}

/// How a chat app is connected: the command that does it. The one place
/// that says so.
fn chat_app_hint(lang: Lang) -> &'static str {
    lang.pick(
        "to connect a chat app to this computer, run `tenawa connect`.",
        "이 컴퓨터에 채팅 앱을 연결하려면 `tenawa connect` 를 실행하세요.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tenawa_core::Level;

    /// The last line of a computer with nothing to fix, as `tenawa doctor`
    /// gives it (`to_fix` is a number the checks make; here it is 0).
    fn next(status: Status, lang: Lang) -> String {
        next_step(&Facts { status, start: Start::Never, registration: Registration::Silent }, 0, 8362, lang)
    }

    fn connection(kind: ConnectionKind) -> Connection {
        let at = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        Connection {
            id: "c_1".to_string(),
            name: "x".to_string(),
            kind,
            level: Some(Level::View),
            created_at: at,
            last_used_at: None,
        }
    }

    fn main_with(address: Option<&str>, connections: Vec<Connection>) -> Status {
        Status {
            role: Some("main".to_string()),
            outside_address: address.map(str::to_string),
            connection_list: connections,
            ..Status::default()
        }
    }

    #[test]
    fn an_engine_the_service_cannot_start_is_told_where_the_service_looks_for_it_in_both_languages() {
        let status = Status {
            engine_start: Some(EngineStart::Own),
            service: Some(serde_json::json!({"pid": 1})),
            ..Status::default()
        };
        let en = engine_down_fix(&status, Lang::En);
        assert!(
            en.contains("It looks for `hc` on the PATH of your login shell, and then in ~/.local/bin."),
            "{en}"
        );
        let ko = engine_down_fix(&status, Lang::Ko);
        assert!(
            ko.contains("`hc` 는 로그인 셸의 PATH 에서 찾고, 없으면 ~/.local/bin 에서 찾습니다."),
            "{ko}"
        );
    }

    #[test]
    fn a_service_that_is_down_where_nothing_registers_it_is_not_sent_to_setup() {
        let windows = Status { choice_file: Some("a-folder/settings.toml".to_string()), ..Status::default() };
        let en = service_check(&windows, Lang::En).fix.unwrap_or_default();
        assert_eq!(
            en,
            "on Windows there is no `tenawa setup` and nothing that starts the service by itself: it runs while `tenawa serve` runs in an ordinary window (not \"Run as administrator\") that stays open"
        );
        let ko = service_check(&windows, Lang::Ko).fix.unwrap_or_default();
        assert_eq!(
            ko,
            "윈도우에는 `tenawa setup` 도, 서비스를 스스로 켜 주는 것도 없습니다. 서비스는 보통 창(「관리자 권한으로 실행」이 아닌 창)에서 `tenawa serve` 를 켜 두고 그 창을 열어 둔 동안 돕니다"
        );
        // The other computers: the sentence is the one that has always been said.
        let elsewhere = Status::default();
        assert_eq!(
            service_check(&elsewhere, Lang::En).fix.unwrap_or_default(),
            "`tenawa serve` starts it now, in this terminal; `tenawa setup` registers it to start by itself"
        );
        assert_eq!(
            service_check(&elsewhere, Lang::Ko).fix.unwrap_or_default(),
            "`tenawa serve` 는 지금 이 터미널에서 켜고, `tenawa setup` 은 스스로 켜지도록 등록합니다"
        );
    }

    #[test]
    fn an_engine_that_is_down_where_the_choice_is_a_line_says_what_the_code_knows_in_both_languages() {
        let file = "a-folder/settings.toml";
        let down = |start: Option<EngineStart>, service: bool, choice: Option<&str>| Status {
            engine_start: start,
            service: service.then(|| serde_json::json!({"pid": 1})),
            choice_file: choice.map(str::to_string),
            ..Status::default()
        };
        let advice = |status: &Status, lang: Lang| engine_down_advice(status, lang);
        // The service starts it: where the program is looked for, and where the reason is read.
        let en = "`engine_start` is `self`: the service starts the engine, and tries again after a wait that doubles from 5 seconds up to 5 minutes. It looks for `herdr-core.exe` in the folders of the PATH that `tenawa serve` was started with (only folders written with their full path; the current folder is not looked in). If it stays down, `Last error` of `tenawa status` may say why, for example that the program was not found.";
        let ko = "`engine_start` 가 `self` 라서 서비스가 엔진을 켭니다. 켜지 못하면 5 초부터 두 배씩, 최대 5 분까지 기다렸다가 다시 켭니다. `herdr-core.exe` 는 `tenawa serve` 를 켤 때의 PATH 에 있는 폴더에서 찾습니다(전체 경로로 적힌 폴더만 보고, 현재 폴더는 보지 않습니다). 계속 꺼져 있으면 `tenawa status` 의 `마지막 오류` 가 이유를 말해 줄 수 있습니다. 예를 들면 프로그램을 찾지 못했다는 말입니다.";
        let status = down(Some(EngineStart::Own), true, Some(file));
        assert_eq!(advice(&status, Lang::En), en);
        assert_eq!(advice(&status, Lang::Ko), ko);
        // Nothing of a login shell, of `hc` or of a folder under the home folder.
        for said in [en, ko] {
            assert!(
                !said.contains("login shell") && !said.contains("로그인 셸") && !said.contains("`hc`"),
                "{said}"
            );
            assert!(!said.contains("~/"), "{said}");
        }
        // The service does not run: the sentence that is true everywhere.
        let status = down(Some(EngineStart::Own), false, Some(file));
        assert_eq!(advice(&status, Lang::En), engine_down_fix(&status, Lang::En));
        assert_eq!(advice(&status, Lang::Ko), engine_down_fix(&status, Lang::Ko));
        // Not chosen, or `external`, with or without a service: start it by hand or write the one line; the
        // setup command is not named as the way (it is not there).
        let en = "tenawa does not start the engine here (`engine_start` is `external` or not chosen): start it yourself from an ordinary window (not \"Run as administrator\"), or set `engine_start` to `\"self\"` in the settings file `a-folder/settings.toml` (add the line `engine_start = \"self\"` if there is none; the line stands at the top of the file, before any `[section]`) so that the service (`tenawa serve`) starts it. `tenawa setup --engine-start self` is not available on Windows.";
        let ko = "여기서는 tenawa 가 엔진을 켜지 않습니다(`engine_start` 가 `external` 이거나 정하지 않음). 직접 보통 창(「관리자 권한으로 실행」이 아닌 창)에서 켜거나, 설정 파일 `a-folder/settings.toml` 에서 `engine_start` 를 `\"self\"` 로 정하세요(그 줄이 없으면 `engine_start = \"self\"` 한 줄을 더하세요. 그 줄은 파일의 맨 위, `[section]` 같은 구역 줄보다 앞에 둡니다). 그러면 서비스(`tenawa serve`)가 켭니다. `tenawa setup --engine-start self` 는 윈도우에서 쓸 수 없습니다.";
        for start in [None, Some(EngineStart::External)] {
            for service in [false, true] {
                let status = down(start, service, Some(file));
                assert_eq!(advice(&status, Lang::En), en);
                assert_eq!(advice(&status, Lang::Ko), ko);
            }
        }
        // Where the choice is not a line (everywhere else) the sentences are the ones that were always there.
        for start in [None, Some(EngineStart::External), Some(EngineStart::Own)] {
            for service in [false, true] {
                let status = down(start, service, None);
                assert_eq!(advice(&status, Lang::En), engine_down_fix(&status, Lang::En));
                assert_eq!(advice(&status, Lang::Ko), engine_down_fix(&status, Lang::Ko));
            }
        }
        // The report carries it as the fix of the engine line, in the language asked for.
        let status = down(None, false, Some(file));
        for (lang, said) in [
            (Lang::En, "set `engine_start` to `\"self\"` in the settings file"),
            (Lang::Ko, "`engine_start` 를 `\"self\"` 로 정하세요"),
        ] {
            let text = report(
                &Facts { status: status.clone(), start: Start::Never, registration: Registration::Silent },
                8362,
                lang,
                None,
            )
            .as_text(lang);
            assert!(text.contains(said) && text.contains("a-folder/settings.toml"), "{text}");
        }
    }

    #[test]
    fn an_engine_that_refuses_to_be_opened_names_the_likely_cause_only_at_the_medium_level() {
        let said = |at_medium: bool, lang: Lang| {
            let status = Status { engine: EngineState::Denied { at_medium }, ..Status::default() };
            report(
                &Facts { status, start: Start::Never, registration: Registration::Silent },
                8362,
                lang,
                None,
            )
            .as_text(lang)
        };
        let medium_en = "Windows refused to open the engine's pipe (access denied). This process runs at the ordinary integrity level, so the likely cause is an engine that was started in an administrator window (a process that is not elevated cannot open its pipe). Stop that engine and start it again from an ordinary window (not \"Run as administrator\").";
        let medium_ko = "Windows 가 엔진의 파이프를 열어 주지 않았습니다(접근 거부). 이 프로세스는 보통 권한으로 돌고 있으므로, 관리자 창에서 켠 엔진일 가능성이 큽니다(권한을 올리지 않은 프로세스는 그 파이프를 열 수 없습니다). 그 엔진을 끄고 보통 창(「관리자 권한으로 실행」이 아닌 창)에서 다시 켜 주세요.";
        let other_en = "Windows refused to open the engine's pipe (access denied). The engine may have been started by another account or at a higher integrity level than this process runs at. Start the engine again from the same kind of window that you run tenawa in.";
        let other_ko = "Windows 가 엔진의 파이프를 열어 주지 않았습니다(접근 거부). 다른 계정이 켰거나 이 프로세스보다 높은 권한으로 켠 엔진일 수 있습니다. tenawa 를 실행하는 창과 같은 종류의 창에서 엔진을 다시 켜 주세요.";
        assert_eq!(engine_denied_fix(true, Lang::En), medium_en);
        assert_eq!(engine_denied_fix(true, Lang::Ko), medium_ko);
        assert_eq!(engine_denied_fix(false, Lang::En), other_en);
        assert_eq!(engine_denied_fix(false, Lang::Ko), other_ko);
        // The report carries the line and the sentence, in the language of the settings, and the state is a thing to fix.
        let text = said(true, Lang::En);
        assert!(text.contains("cannot be opened (access denied)") && text.contains(medium_en), "{text}");
        assert!(!text.contains("Engine           not running"), "{text}");
        let text = said(true, Lang::Ko);
        assert!(text.contains("열 수 없음 (접근 거부)") && text.contains(medium_ko), "{text}");
        let text = said(false, Lang::En);
        assert!(text.contains(other_en) && !text.contains("administrator window"), "{text}");
        let text = said(false, Lang::Ko);
        assert!(text.contains(other_ko) && !text.contains("관리자 창"), "{text}");
        // The judge of the test kit (the runner test of `doctor` at the ordinary level) looks for these words: they are
        // pinned here, where both are visible, so that rewording fails on the Mac.
        {
            use tenawa_testkit::serve_judge::{
                DOCTOR_LIKELY, DOCTOR_STATE, DOCTOR_WAY_OUT, judge_doctor_at_medium,
            };
            let at_medium = said(true, Lang::En);
            assert!(at_medium.contains(DOCTOR_STATE) && at_medium.contains(DOCTOR_LIKELY), "{at_medium}");
            assert!(at_medium.contains(DOCTOR_WAY_OUT), "{at_medium}");
            let running = Status { engine: EngineState::Running("0.1.21".to_string()), ..Status::default() };
            let at_high = report(
                &Facts { status: running, start: Start::Never, registration: Registration::Silent },
                8362,
                Lang::En,
                None,
            )
            .as_text(Lang::En);
            assert!(
                judge_doctor_at_medium(Some(1), &at_medium, &at_high, &str::to_string).is_ok(),
                "{at_medium}\n{at_high}"
            );
            // The sentence for another level does not pass for the likely cause.
            assert!(
                judge_doctor_at_medium(Some(1), &said(false, Lang::En), &at_high, &str::to_string).is_err()
            );
        }
        // What the code does not know is not said: who started the engine.
        for sentence in [medium_en, other_en] {
            assert!(!sentence.contains("was started by an administrator"), "{sentence}");
            assert!(sentence.contains("likely") || sentence.contains("may have"), "{sentence}");
        }
    }

    #[test]
    fn a_main_computer_without_an_outside_address_is_told_how_to_get_one() {
        let said = next(main_with(None, Vec::new()), Lang::En);
        assert!(
            said.starts_with("this computer has no outside address yet. To get one: install Tailscale"),
            "{said}"
        );
        assert!(
            said.contains("tenawa setup --address tailscale") && said.contains("http://127.0.0.1:8362"),
            "{said}"
        );
        let said = next(main_with(None, Vec::new()), Lang::Ko);
        assert!(said.starts_with("이 컴퓨터에는 아직 바깥 주소가 없습니다. 바깥 주소를 만들려면"), "{said}");
        assert!(said.contains("tenawa setup --address tailscale"), "{said}");
    }

    #[test]
    fn a_connection_name_with_control_characters_is_cleaned_in_the_text_and_kept_in_json() {
        let name = "k\u{1b}[2Jx\u{7}y\nz";
        let status = Status {
            connection_list: vec![Connection { name: name.to_string(), ..connection(ConnectionKind::Key) }],
            ..main_with(Some("https://h.example"), Vec::new())
        };
        let report = report(
            &Facts { status, start: Start::Never, registration: Registration::Silent },
            8362,
            Lang::En,
            None,
        );
        let text = report.as_text(Lang::En);
        assert!(text.contains("    k?[2Jx?y?z (key, view, never used)\n"), "{text:?}");
        assert!(!text.chars().any(|c| c.is_control() && c != '\n') && !text.contains("\nz"), "{text:?}");
        // The serializer escapes it, and the name is as it was.
        let out = report.as_json().to_string();
        assert!(!out.contains('\u{1b}') && !out.contains('\u{7}'), "{out:?}");
        assert_eq!(report.as_json()["connections"][0]["name"], name);
    }

    #[test]
    fn an_address_tenawa_cannot_use_is_not_the_way_to_a_chat_app() {
        let said = next(main_with(Some("https://user:pw@h.example/x"), Vec::new()), Lang::En);
        assert!(said.starts_with("the outside address in the settings is not one tenawa can use."), "{said}");
        assert!(!said.contains("pw") && !said.contains("h.example"), "{said}");
        let said = next(main_with(Some("https://user:pw@h.example/x"), Vec::new()), Lang::Ko);
        assert!(said.starts_with("설정에 적힌 바깥 주소는 tenawa 가 쓸 수 없는 주소입니다."), "{said}");
    }

    #[test]
    fn with_an_address_and_no_login_the_next_step_is_the_command_that_connects_a_chat_app() {
        let chat = "to connect a chat app to this computer, run `tenawa connect`.";
        assert_eq!(next(main_with(Some("https://h.example"), Vec::new()), Lang::En), chat);
        // A key is no chat app's login, and neither is a joined computer.
        let others = vec![connection(ConnectionKind::Key), connection(ConnectionKind::Member)];
        assert_eq!(next(main_with(Some("https://h.example"), others), Lang::En), chat);
    }

    #[test]
    fn with_an_address_and_a_login_nothing_is_left_to_fix() {
        let login = vec![connection(ConnectionKind::Login)];
        assert_eq!(next(main_with(Some("https://h.example"), login), Lang::En), "nothing is left to fix.");
    }

    /// What Windows looks like to the report: `choice_file` is `Some` only there.
    fn on_windows(status: Status) -> Status {
        Status { choice_file: Some("a-folder/settings.toml".to_string()), ..status }
    }

    #[test]
    fn an_engine_that_is_too_old_is_fixed_with_hc_update_where_there_is_one_and_by_hand_on_windows() {
        let fix_of = |status: Status, lang: Lang| {
            let facts = Facts { status, start: Start::Never, registration: Registration::Silent };
            let report = report(&facts, 8362, lang, None);
            let engine = report.checks.iter().find(|check| check.id == "engine").unwrap().clone();
            assert_eq!(engine.state, State::Fix);
            engine.fix.unwrap()
        };
        let old = Status { engine: EngineState::TooOld("0.0.1".to_string()), ..Status::default() };
        assert_eq!(fix_of(old.clone(), Lang::En), "Upgrade the engine with `hc update`.");
        assert_eq!(fix_of(old.clone(), Lang::Ko), "`hc update` 로 엔진을 올려 주세요.");
        assert_eq!(
            fix_of(on_windows(old.clone()), Lang::En),
            "A newer Windows build of the engine has to be put in place by hand."
        );
        assert_eq!(
            fix_of(on_windows(old), Lang::Ko),
            "엔진의 더 새로운 윈도우 빌드를 직접 받아 놓아야 합니다."
        );
    }

    #[test]
    fn a_registration_that_names_a_program_that_is_not_there_is_a_fix_in_both_languages_and_in_json() {
        let said = |lang: Lang, registration: Registration| {
            let facts = Facts { status: Status::default(), start: Start::Never, registration };
            report(&facts, 8362, lang, None)
        };
        let silent = said(Lang::En, Registration::Silent);
        assert!(silent.checks.iter().all(|check| check.id != "registration"));
        let gone = Registration::PointsNowhere("~/gone/tenawa".to_string());
        for (lang, text, fix) in [
            (
                Lang::En,
                "the service's registration names a program that is not there (~/gone/tenawa)",
                "Run `tenawa setup` again: it registers the service again with the program that runs it.",
            ),
            (
                Lang::Ko,
                "서비스 등록이 없는 프로그램을 가리킵니다 (~/gone/tenawa)",
                "`tenawa setup` 을 다시 실행하세요. 그 명령을 실행하는 프로그램으로 서비스 등록이 다시 만들어집니다.",
            ),
        ] {
            let report = said(lang, gone.clone());
            let check = report.checks.iter().find(|check| check.id == "registration").unwrap();
            assert_eq!(
                (check.state, check.text.as_str(), check.fix.as_deref()),
                (State::Fix, text, Some(fix))
            );
            assert_eq!(report.to_fix, silent.to_fix + 1);
            let json = report.as_json();
            let entry =
                json["checks"].as_array().unwrap().iter().find(|c| c["check"] == "registration").unwrap();
            assert_eq!(entry, &json!({"check": "registration", "state": "fix", "text": text, "fix": fix}));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_program_is_gone_only_when_the_file_system_says_it_is_not_found() {
        let folder = std::env::temp_dir().join(format!("tnw-gone-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let there = folder.join("tenawa");
        std::fs::write(&there, "x").unwrap();
        assert!(!is_gone(&there));
        assert!(!is_gone(&folder), "a folder is something that exists");
        assert!(is_gone(&folder.join("missing")));
        // A link that leads nowhere leads to no file.
        let link = folder.join("link");
        std::os::unix::fs::symlink(folder.join("missing"), &link).unwrap();
        assert!(is_gone(&link));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn on_windows_the_start_mode_is_not_sent_to_setup_but_to_the_settings_file() {
        let said = |status: &Status, lang: Lang| start_mode_check(status, lang);
        let windows = on_windows(Status::default());
        let en = said(&windows, Lang::En);
        assert_eq!(en.text, "not chosen yet");
        assert_eq!(
            en.note.as_deref(),
            Some(
                "To choose it: add the line `start_mode = \"ask\"` or `start_mode = \"bypass\"` to the settings file `a-folder/settings.toml`, above any `[section]`."
            )
        );
        let ko = said(&windows, Lang::Ko);
        assert_eq!(ko.text, "아직 정하지 않음");
        assert_eq!(
            ko.note.as_deref(),
            Some(
                "정하려면 설정 파일 `a-folder/settings.toml` 에 `start_mode = \"ask\"` 또는 `start_mode = \"bypass\"` 줄을 어떤 `[section]` 보다 위에 더하세요."
            )
        );
        // The check is still there, and still unknown (the contract: it is always one of the eight).
        assert_eq!((en.id, en.state), ("start_mode", State::Unknown));
        // A mode that is set is said as it always was.
        let set = on_windows(Status { start_mode: Some("ask".to_string()), ..Status::default() });
        assert_eq!(said(&set, Lang::En), Check::ok("start_mode", "Start mode", "ask"));
        // The other computers: the sentence that has always been said.
        let elsewhere = said(&Status::default(), Lang::En);
        assert_eq!(elsewhere.note.as_deref(), Some("To choose it: `tenawa setup --start-mode ask|bypass`."));
        let elsewhere = said(&Status::default(), Lang::Ko);
        assert_eq!(
            elsewhere.note.as_deref(),
            Some("정하려면 `tenawa setup --start-mode ask|bypass` 를 실행하세요.")
        );
    }

    #[test]
    fn on_windows_a_program_that_was_not_found_is_not_blamed_on_a_launcher() {
        let start = Start::Seen {
            ok: false,
            error: Some(ErrorCode::EngineError),
            kind: Some(PROGRAM_NOT_FOUND.to_string()),
            at: Utc::now(),
        };
        for lang in [Lang::En, Lang::Ko] {
            let windows = start_session_check(&start, true, lang, None).note.unwrap();
            assert!(!windows.contains("127") && windows.contains("9009"), "{windows}");
            let elsewhere = start_session_check(&start, false, lang, None).note.unwrap();
            assert!(elsewhere.contains("127") && !elsewhere.contains("9009"), "{elsewhere}");
        }
    }

    #[test]
    fn on_windows_with_nothing_to_fix_the_next_step_says_what_works_and_offers_no_address_or_chat_app() {
        let en = "nothing is left to fix. On Windows tenawa cannot turn an outside address on yet; the commands that read a session or write to one, such as `tenawa ls`, `tenawa look` and `tenawa say`, work on this computer, and so does `tenawa start_session`, which starts an agent.";
        let ko = "고칠 것이 더는 없습니다. 윈도우의 tenawa 는 아직 바깥 주소를 켤 수 없습니다. `tenawa ls`, `tenawa look`, `tenawa say` 처럼 세션을 읽거나 세션에 글을 넣는 명령은 이 컴퓨터에서 됩니다. 에이전트를 띄우는 `tenawa start_session` 도 됩니다.";
        let login = vec![connection(ConnectionKind::Login)];
        for status in [
            main_with(None, Vec::new()),
            main_with(Some("https://h.example"), Vec::new()),
            main_with(Some("https://h.example"), login),
            Status::default(),
        ] {
            assert_eq!(next(on_windows(status.clone()), Lang::En), en, "{status:?}");
            assert_eq!(next(on_windows(status), Lang::Ko), ko);
        }
        // A joined computer says what it always said.
        let member = Status { role: Some("member".to_string()), ..Status::default() };
        assert_eq!(next(on_windows(member), Lang::En), "nothing is left to fix.");
        // The count of what is to fix is said as it always was.
        let windows = on_windows(Status::default());
        let said = next_step(
            &Facts { status: windows, start: Start::Never, registration: Registration::Silent },
            2,
            8362,
            Lang::En,
        );
        assert_eq!(said, "2 things to fix (the lines marked ✘).");
        // Every command the sentence names is one that Windows does not refuse, and exists.
        for name in ["ls", "look"] {
            assert_eq!(super::super::refusal_on("windows", name, &[]), None, "{name}");
        }
        assert!(super::super::commands().iter().any(|spec| spec.name == "ls"));
        assert!(crate::assemble::tool_set().unwrap().get("look").is_some());
    }

    #[test]
    fn on_windows_an_outside_address_tenawa_cannot_use_is_not_sent_to_the_address_command() {
        let en = "It has to be a plain `https://host[:port][/path]` address; tenawa on Windows has no command that writes one yet.";
        let ko = "`https://호스트[:포트][/경로]` 꼴의 평범한 주소여야 합니다. 윈도우의 tenawa 에는 아직 그것을 적는 명령이 없습니다.";
        let hand_written = "https://user:pw@h.example/x";
        let status = on_windows(main_with(Some(hand_written), Vec::new()));
        // The address line carries it as its note ...
        let check = address_check(&status, Lang::En, None);
        assert_eq!(check.note.as_deref(), Some(en));
        assert_eq!(address_check(&status, Lang::Ko, None).note.as_deref(), Some(ko));
        // ... and the last line says it after what it always says first.
        assert_eq!(
            next(status.clone(), Lang::En),
            format!("the outside address in the settings is not one tenawa can use. {en}")
        );
        assert_eq!(
            next(status, Lang::Ko),
            format!("설정에 적힌 바깥 주소는 tenawa 가 쓸 수 없는 주소입니다. {ko}")
        );
        // The other computers: the sentence that has always been said, in the line and in the last line.
        let elsewhere = main_with(Some(hand_written), Vec::new());
        assert_eq!(
            address_check(&elsewhere, Lang::En, None).note.as_deref(),
            Some(not_usable_note(Lang::En))
        );
        assert!(next(elsewhere, Lang::En).ends_with(not_usable_note(Lang::En)));
    }

    /// Every string of a JSON value.
    fn strings_of(value: &Value, into: &mut Vec<String>) {
        match value {
            Value::String(text) => into.push(text.clone()),
            Value::Array(items) => items.iter().for_each(|item| strings_of(item, into)),
            Value::Object(fields) => fields.values().for_each(|item| strings_of(item, into)),
            _ => {}
        }
    }

    /// The `<name>` of every backticked `tenawa <name>` in `text`.
    fn commands_named(text: &str) -> Vec<String> {
        let parts: Vec<&str> = text.split('`').collect();
        assert!(parts.len() % 2 == 1, "an odd number of backticks: {text}");
        parts
            .iter()
            .skip(1)
            .step_by(2)
            .filter_map(|quoted| quoted.strip_prefix("tenawa "))
            .map(|rest| rest.split_whitespace().next().unwrap_or_default().to_string())
            .collect()
    }

    #[test]
    fn on_windows_no_report_in_any_state_recommends_a_command_windows_refuses_or_names_the_local_address() {
        let engines = [
            EngineState::Running("0.1.21".to_string()),
            EngineState::Down,
            EngineState::TooOld("0.0.1".to_string()),
            EngineState::Denied { at_medium: true },
            EngineState::Denied { at_medium: false },
            EngineState::Unknown("no answer".to_string()),
        ];
        let starts = [None, Some(EngineStart::External), Some(EngineStart::Own)];
        let addresses = [None, Some("https://h.example"), Some("https://user:pw@h.example/x")];
        // The two sentences that say, correctly, that `tenawa setup` is not there: the way a service that is down is
        // said to be started, and the last sentence of the way an engine that is down is said to be started. Both are
        // pinned word for word by their own tests; nothing else is taken out.
        let said_not_there: Vec<String> = [Lang::En, Lang::Ko]
            .into_iter()
            .flat_map(|lang| {
                let last = match lang {
                    Lang::En => "`tenawa setup --engine-start self` is not available on Windows.",
                    Lang::Ko => "`tenawa setup --engine-start self` 는 윈도우에서 쓸 수 없습니다.",
                };
                [service_start_hint(lang, true).to_string(), last.to_string()]
            })
            .collect();
        let (mut saw_service_sentence, mut saw_engine_sentence) = (false, false);
        let (mut states, mut named) = (0, std::collections::BTreeSet::new());
        for engine in &engines {
            for start in starts {
                for service in [false, true] {
                    for address in addresses {
                        for logged_in in [false, true] {
                            let connection_list =
                                if logged_in { vec![connection(ConnectionKind::Login)] } else { Vec::new() };
                            let status = on_windows(Status {
                                engine: engine.clone(),
                                engine_start: start,
                                service: service.then(|| serde_json::json!({"pid": 1})),
                                role: Some("main".to_string()),
                                outside_address: address.map(str::to_string),
                                connection_list,
                                ..Status::default()
                            });
                            let facts =
                                Facts { status, start: Start::Never, registration: Registration::Silent };
                            for lang in [Lang::En, Lang::Ko] {
                                let report = report(&facts, 8362, lang, None);
                                let mut shown = vec![report.as_text(lang)];
                                strings_of(&report.as_json(), &mut shown);
                                for text in shown {
                                    states += 1;
                                    saw_service_sentence |=
                                        text.contains(&said_not_there[if lang == Lang::En { 0 } else { 2 }]);
                                    saw_engine_sentence |=
                                        text.contains(&said_not_there[if lang == Lang::En { 1 } else { 3 }]);
                                    let mut text = text;
                                    for sentence in &said_not_there {
                                        text = text.replace(sentence.as_str(), "");
                                    }
                                    assert!(!text.contains("127.0.0.1"), "{text}");
                                    for name in commands_named(&text) {
                                        assert_eq!(
                                            super::super::refusal_on("windows", &name, &[]),
                                            None,
                                            "`tenawa {name}` is recommended on Windows in: {text}"
                                        );
                                        named.insert(name);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // The matrix is not empty, and it really holds the states that show the two sentences taken out.
        assert!(states > 1000, "{states}");
        assert!(saw_service_sentence && saw_engine_sentence, "{saw_service_sentence} {saw_engine_sentence}");
        // And the commands it does name are the ones it should (a sweep that finds none finds nothing).
        for name in ["serve", "status", "ls", "look"] {
            assert!(named.contains(name), "{named:?}");
        }
    }

    #[test]
    fn on_windows_the_entrance_line_says_where_it_stands_and_that_no_outside_address_can_be_turned_on() {
        let line = |entrance: Option<bool>, address: Option<&str>, lang: Lang| {
            let status = on_windows(Status {
                role: Some("main".to_string()),
                outside_address: address.map(str::to_string),
                entrance,
                ..Status::default()
            });
            let facts = Facts { status, start: Start::Never, registration: Registration::Silent };
            let report = report(&facts, 8362, lang, None);
            let check = report.checks.into_iter().find(|check| check.id == "outside_entrance");
            check.map(|check| (check.state, check.text, check.note.unwrap_or_default()))
        };
        let (state, text, note) = line(Some(true), None, Lang::En).unwrap();
        assert_eq!((state, text.as_str()), (State::Ok, "listening, on this computer only"));
        assert_eq!(
            note,
            "tenawa on Windows cannot turn an outside address on yet. So a chat app outside this computer cannot reach it."
        );
        let (_, text, note) = line(Some(true), None, Lang::Ko).unwrap();
        assert_eq!(text, "열려 있음, 이 컴퓨터에서만");
        assert_eq!(
            note,
            "윈도우의 tenawa 는 아직 바깥 주소를 켤 수 없습니다. 그래서 이 컴퓨터 밖의 채팅 앱은 닿을 수 없습니다."
        );
        // An address that a person wrote into the settings by hand: nothing is claimed about what reaches it.
        let (_, _, note) = line(Some(true), Some("https://h.example"), Lang::En).unwrap();
        assert_eq!(note, "tenawa on Windows cannot turn an outside address on yet.");
        let (state, text, note) = line(Some(false), None, Lang::En).unwrap();
        assert_eq!((state, text.as_str()), (State::Unknown, "closed"));
        assert!(note.starts_with("It opens when the settings turn it on"), "{note}");
        assert!(!note.contains("127.0.0.1"), "{note}");
        // Where nobody was asked there is no line.
        assert_eq!(line(None, None, Lang::En), None);
    }
}
