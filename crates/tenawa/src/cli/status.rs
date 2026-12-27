//! `tenawa status`: how tenawa is set up on this computer and whether its
//! parts are there.
//!
//! It works when the service is down, and says so: the engine is asked
//! directly (connecting to its socket never starts it), the settings and
//! the store are read from their files, and only the service's own facts
//! come from the service. What is not chosen yet is shown as "none"; of
//! anything secret only "present" or "absent" is shown.
//!
//! An alert target whose last delivery failed says so in the text, with
//! the word its record holds and the last delivery that did arrive: an
//! alert that goes nowhere is a silent failure, and this is where a person
//! looks. (`--json` lists the targets as before; `alert_targets` has the
//! record.)

use super::doctor::clean;
use super::local_time::local_time;
use super::{App, CommandSpec, EXIT_OK, Out};
use crate::lang::{Lang, Words, display_width, padded};
use crate::ops::OP_STATUS;
use crate::process::{IntegrityReading, LocalZone};
use crate::remote::address::outside_parts;
use crate::remote::manage::OP_REMOTE;
use crate::upkeep::UPGRADE_HINT;
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Value, json};
use std::time::Duration;
use tenawa_core::ErrorCode;
use tenawa_core::descriptor::Integrity;
use tenawa_engine::{EngineConfig, EngineError, EngineExt, EngineStart, SocketEngine};
use tenawa_store::chrono::{DateTime, Utc};
use tenawa_store::{AlertTarget, Connection, ConnectionKind, DeliveryError, Settings, Store};

/// How long the engine may take to say hello.
const ENGINE_LIMIT: Duration = Duration::from_secs(3);

pub fn command() -> CommandSpec {
    CommandSpec {
        name: "status",
        about: Words::new(
            "Show the engine, the service and how tenawa is set up here",
            "엔진과 서비스, 그리고 이 컴퓨터의 tenawa 설정 상태를 보여 줍니다",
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
    let status = collect(app);
    if matches.get_flag("json") {
        out.json(&status.as_json());
    } else {
        out.write(&status.as_text(app.lang, app.process.local_zone));
    }
    EXIT_OK
}

/// What [`Status`] holds for this computer right now: the one gathering
/// that `tenawa status` and `tenawa doctor` both read. A command that
/// could not even set itself up gives a status that says so as its last
/// error.
pub(super) fn collect(app: &App<'_>) -> Status {
    gathered(app.block_on(gather(app)), choice_file_of(app, cfg!(windows)))
}

/// The settings file where who starts the engine is chosen by a line in it (see [`Status::choice_file`]):
/// `Some` only on Windows (`on_windows`), where the sentences name the file too.
fn choice_file_of(app: &App<'_>, on_windows: bool) -> Option<String> {
    on_windows.then(|| clean(&app.dirs.config.join(tenawa_store::SETTINGS_FILE).display().to_string()))
}

/// What the gathering gave, or, when the command could not even set itself up, a status that says so as its
/// last error. That status still carries `choice_file`: it decides which words say how to start the service
/// and the engine, and those words must be the ones of this computer even when nothing else could be read.
fn gathered(result: Result<Status, String>, choice_file: Option<String>) -> Status {
    match result {
        Ok(status) => status,
        Err(problem) => Status { last_error: Some(problem), choice_file, ..Status::default() },
    }
}

/// What the engine looks like from here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum EngineState {
    /// It answers; this is its version.
    Running(String),
    /// Nothing answers on its socket.
    #[default]
    Down,
    /// It answers, with a version tenawa does not work with.
    TooOld(String),
    /// Windows refused to open its pipe with access denied (nothing is known about who started the engine);
    /// `at_medium` says whether this process runs at the ordinary (medium) integrity level, which the reading of
    /// its token gave. `status --json` says `down` for it, as it always did.
    Denied { at_medium: bool },
    /// It could not be asked, for this reason.
    Unknown(String),
}

/// Everything `tenawa status` shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub engine: EngineState,
    pub engine_start: Option<EngineStart>,
    /// What the service says about itself; `None` when it is not running.
    pub service: Option<Value>,
    pub role: Option<String>,
    /// On a joined computer: the main computer's address.
    pub main_address: Option<String>,
    /// On the main computer: the names of the joined computers.
    pub joined: Vec<String>,
    pub outside_address: Option<String>,
    pub capture: Option<bool>,
    pub start_mode: Option<String>,
    pub connections: usize,
    /// The connections themselves, as the store lists them (read for the
    /// count above; `tenawa status` shows only the count).
    pub connection_list: Vec<Connection>,
    pub targets: Vec<AlertTarget>,
    pub last_error: Option<String>,
    /// The settings file, named where who starts the engine can be chosen by a line in it (Windows):
    /// `Some` only there. It decides which sentences say what to do about an
    /// engine that is down ([`super::doctor::engine_down_advice`]); `status --json` does not carry it.
    pub choice_file: Option<String>,
    /// Whether the outside entrance listens, asked of the running service on Windows only (where no
    /// outside address can be turned on yet, so the report says where the entrance stands): `None`
    /// elsewhere, and when no service said.
    pub entrance: Option<bool>,
}

async fn gather(app: &App<'_>) -> Status {
    let mut status = Status::default();
    match &app.settings {
        Ok(settings) => status.read_settings(settings),
        Err(problem) => status.last_error = Some(problem.clone()),
    }
    status.engine = engine_now(app).await;
    status.choice_file = choice_file_of(app, cfg!(windows));
    match app.client().request(OP_STATUS, json!({})).await {
        Ok(service) => {
            if let Some(message) = service["last_error"]["message"].as_str() {
                status.last_error = Some(message.to_string());
            }
            status.service = Some(service);
        }
        Err(error) if error.code == ErrorCode::ServerUnreachable => {}
        Err(error) => status.last_error = Some(error.message),
    }
    if status.choice_file.is_some() && status.service.is_some() {
        status.entrance = entrance_of(app.client().request(OP_REMOTE, json!({})).await.ok());
    }
    // Nothing is created for a look: a data folder that is not there yet
    // holds no connections and no targets.
    if app.dirs.data.is_dir() {
        match Store::open(&app.dirs) {
            Ok(store) => {
                let read = store.connections().map(|connections| {
                    status.connections = connections.len();
                    status.joined = connections
                        .iter()
                        .filter(|connection| connection.kind == ConnectionKind::Member)
                        .map(|connection| connection.name.clone())
                        .collect();
                    status.connection_list = connections;
                });
                let read = read.and_then(|()| store.alert_targets().map(|targets| status.targets = targets));
                if let Err(error) = read {
                    status.last_error = Some(error.to_string());
                }
            }
            Err(error) => status.last_error = Some(error.to_string()),
        }
    }
    status
}

/// What the answer of the service about its entrance says: whether it listens. `None` when it did not say.
fn entrance_of(answer: Option<Value>) -> Option<bool> {
    let answer = answer?;
    let listening = answer.get("listening")?;
    Some(listening.is_string())
}

/// What the engine looks like from here right now: the engine is asked
/// directly, on its own socket (connecting to it never starts it).
pub(super) async fn engine_now(app: &App<'_>) -> EngineState {
    match EngineConfig::from_env(app.process.engine_lookup(), EngineStart::External) {
        Some(config) => {
            let engine = SocketEngine::new(config.socket)
                .with_connect_timeout(ENGINE_LIMIT)
                .with_call_timeout(ENGINE_LIMIT);
            engine_state_at(engine.hello().await.map(|hello| hello.version.clone()), &app.process.integrity)
        }
        None => EngineState::Unknown("nothing says where its socket would be".to_string()),
    }
}

/// [`engine_state`], and a refused open of the pipe (access denied: Windows only) is told apart from an engine that
/// is not there, with whether this process runs at the medium integrity level.
fn engine_state_at(hello: Result<String, EngineError>, integrity: &IntegrityReading) -> EngineState {
    match &hello {
        Err(error) if error.is_access_denied() => {
            EngineState::Denied { at_medium: matches!(integrity, IntegrityReading::Level(Integrity::Medium)) }
        }
        _ => engine_state(hello),
    }
}

/// What an answer to `hello` says about the engine.
fn engine_state(hello: Result<String, EngineError>) -> EngineState {
    match hello {
        Ok(version) => EngineState::Running(version),
        Err(EngineError::Down { .. }) => EngineState::Down,
        Err(EngineError::TooOld { version, .. }) => EngineState::TooOld(version),
        Err(error) => EngineState::Unknown(error.to_string()),
    }
}

/// What the service says about the last request that came in by the outside
/// address's host name (see [`Status::last_outside_request`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OutsideRequest<'a> {
    /// Nobody can tell: no service runs, or it does not say.
    Unknown,
    /// The service says none came in since it started.
    None,
    /// The time of the last one, RFC 3339 in UTC.
    At(&'a str),
}

impl Status {
    pub(super) fn read_settings(&mut self, settings: &Settings) {
        let word = |value: Value| value.as_str().map(str::to_string);
        self.engine_start = settings.engine_start;
        self.role = settings.role.and_then(|role| word(json!(role)));
        self.main_address = settings.main_address.clone().filter(|_| self.role.as_deref() == Some("member"));
        self.outside_address = settings.outside.as_ref().map(|outside| outside.address.clone());
        self.capture = settings.capture.enabled;
        self.start_mode = settings.start_mode.map(|mode| mode.as_str().to_string());
    }

    /// The outside address, when it is one tenawa can use (a plain
    /// `https://host[:port][/path]`). One with a user part, a query or a
    /// fragment may carry a secret, and is shown nowhere: not here, not in
    /// `tenawa doctor`.
    pub(super) fn usable_outside_address(&self) -> Option<&str> {
        self.outside_address.as_deref().filter(|address| outside_parts(address).is_some())
    }

    /// The outside address line of the text: the address, `none`, or, for
    /// an address that is not usable, [`not_usable_address`] instead of it.
    fn outside_address_text(&self, lang: Lang) -> String {
        match (&self.outside_address, self.usable_outside_address()) {
            (None, _) => lang.none().to_string(),
            (Some(_), Some(address)) => address.to_string(),
            (Some(_), None) => not_usable_address(lang).to_string(),
        }
    }

    /// What the running service says about the line between the computers.
    fn link(&self) -> Option<&Value> {
        self.service.as_ref().map(|service| &service["link"]).filter(|link| link.is_object())
    }

    /// How many calls the running service answered but could not write to
    /// the call history, since it started. `None` when no service runs
    /// (nobody can tell), or when it does not say.
    fn unrecorded_calls(&self) -> Option<u64> {
        self.service.as_ref()?["unrecorded_calls"].as_u64()
    }

    /// When a request last came in by the outside address's host name,
    /// since the running service started, as the service says it (RFC 3339,
    /// UTC). [`OutsideRequest::Unknown`] when no service runs or it does not
    /// say (nobody can tell), [`OutsideRequest::None`] when it says none has.
    pub(super) fn last_outside_request(&self) -> OutsideRequest<'_> {
        let Some(service) = &self.service else { return OutsideRequest::Unknown };
        match service.get("last_outside_request") {
            Some(Value::String(at)) => OutsideRequest::At(at),
            Some(Value::Null) => OutsideRequest::None,
            _ => OutsideRequest::Unknown,
        }
    }

    /// The main computer's address, when it is one `tenawa join` takes (the
    /// rule is `tenawa_link::main_address`: `https://`, a host, no user part,
    /// no query, no fragment). A hand-edited settings file may hold another,
    /// which may carry a secret: it is shown nowhere, not here, not in
    /// `tenawa doctor`.
    fn usable_main_address(&self) -> Option<&str> {
        self.main_address.as_deref().and_then(shown_main_address)
    }

    /// What the main computer's address is shown as: the address, or, for
    /// one that is not usable, [`not_usable_main_address`] instead of it.
    fn main_address_text(&self, lang: Lang) -> String {
        self.usable_main_address().map_or_else(|| not_usable_main_address(lang).to_string(), str::to_string)
    }

    /// The main computer as a joined computer sees it: `{address, reached,
    /// refused, host}`. `address` is `null` when the address in the settings
    /// is not a usable one ([`Status::usable_main_address`]), `reached` is
    /// `null` when the service is not running (nobody can tell). `null`
    /// itself on a computer that is not joined.
    pub(super) fn main_json(&self) -> Value {
        if self.main_address.is_none() {
            return Value::Null;
        }
        let link = self.link().filter(|link| link["role"] == "member");
        json!({
            "address": self.usable_main_address(),
            "reached": link.map(|link| link["reached"] == true),
            "refused": link.map(|link| link["refused"] == true),
            "host": link.and_then(|link| link["main_host"].as_str()),
        })
    }

    /// The joined computers as the main computer sees them: `[{host,
    /// connected}]`, `connected` being `null` when the service is not
    /// running.
    pub(super) fn computers_json(&self) -> Vec<Value> {
        let said = self.link().and_then(|link| link["computers"].as_array());
        self.joined
            .iter()
            .map(|host| {
                let connected = said.and_then(|said| {
                    said.iter().find(|computer| computer["host"] == json!(host))?["connected"].as_bool()
                });
                json!({"host": host, "connected": connected})
            })
            .collect()
    }

    /// The status as one JSON object. Nothing secret is in it: an alert
    /// target is listed by the shown form of its value and whether it has a
    /// key. `unrecorded_calls` is always there: a number while the service
    /// runs, `null` when it does not. So is `last_outside_request`: the time
    /// (RFC 3339, UTC) of the last request that came in by the outside
    /// address's host name since the service started, `null` when none has
    /// or when no service runs (`service.running` tells which).
    pub fn as_json(&self) -> Value {
        let (state, version) = match &self.engine {
            EngineState::Running(version) => ("running", Some(version.as_str())),
            EngineState::Down | EngineState::Denied { .. } => ("down", None),
            EngineState::TooOld(version) => ("too_old", Some(version.as_str())),
            EngineState::Unknown(_) => ("unknown", None),
        };
        let service = match &self.service {
            Some(service) => json!({"running": true, "pid": service["pid"], "since": service["since"],
                "version": service["version"], "host": service["host"]}),
            None => json!({"running": false}),
        };
        let mut object = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "engine": {
                "state": state,
                "version": version,
                "engine_start": self.engine_start.map(EngineStart::as_str),
            },
            "service": service,
            "role": self.role,
            "main": self.main_json(),
            "computers": self.computers_json(),
            "outside_address": self.usable_outside_address(),
            "capture": self.capture,
            "start_mode": self.start_mode,
            "connections": self.connections,
            "alert_targets": self.targets.iter().map(|target| json!({
                "target_id": target.target_id,
                "kind": json!(target.kind),
                "value_shown": target.value_shown(),
                "has_key": target.has_key,
            })).collect::<Vec<Value>>(),
            "unrecorded_calls": self.unrecorded_calls(),
            "last_outside_request": match self.last_outside_request() {
                OutsideRequest::At(at) => json!(at),
                OutsideRequest::None | OutsideRequest::Unknown => Value::Null,
            },
            "last_error": self.last_error,
        });
        // Only where it was asked (Windows).
        if let Some(listens) = self.entrance {
            object["entrance"] = json!({"listening": listens});
        }
        object
    }

    /// What to do about an engine that is too old, where this runs: `hc update` where there is such a
    /// command, and on Windows ([`Status::choice_file`] is `Some` only there) a newer Windows build to
    /// put in place by hand, without a command to name. (The hint of the tool errors, the service's
    /// last error and `UPGRADE_HINT` itself say `hc update` whatever computer the engine is on: it is
    /// appended on the side of the caller, which does not know that; `docs/tracking/findings.md`.)
    pub(super) fn too_old_hint(&self, lang: Lang) -> &'static str {
        if self.choice_file.is_some() {
            lang.pick(
                "A newer Windows build of the engine has to be put in place by hand.",
                "엔진의 더 새로운 윈도우 빌드를 직접 받아 놓아야 합니다.",
            )
        } else {
            lang.pick(UPGRADE_HINT, "`hc update` 로 엔진을 올려 주세요.")
        }
    }

    /// The status for a person. A time is shown in the local time `zone`.
    pub fn as_text(&self, lang: Lang, zone: LocalZone) -> String {
        let none = || lang.none().to_string();
        let start = self.engine_start.map_or_else(none, |start| start.as_str().to_string());
        let engine = match &self.engine {
            EngineState::Running(version) => {
                format!("{}, {} {version}", lang.pick("running", "실행 중"), lang.pick("version", "버전"))
            }
            EngineState::Down => lang.pick("not running", "꺼져 있음").to_string(),
            EngineState::Denied { .. } => {
                lang.pick("cannot be opened (access denied)", "열 수 없음 (접근 거부)").to_string()
            }
            EngineState::TooOld(version) => format!(
                "{} ({} {version}). {}",
                lang.pick("too old", "버전이 낮음"),
                lang.pick("version", "버전"),
                self.too_old_hint(lang)
            ),
            EngineState::Unknown(reason) => format!("{} ({reason})", lang.pick("unknown", "알 수 없음")),
        };
        let service = match &self.service {
            Some(service) => format!(
                "{} (pid {}, {} {})",
                lang.pick("running", "실행 중"),
                service["pid"],
                lang.pick("since", "시작"),
                service["since"].as_str().map(|since| local_time(since, zone)).unwrap_or_default()
            ),
            None => format!(
                "{} ({})",
                lang.pick("not running", "꺼져 있음"),
                service_start_hint(lang, self.choice_file.is_some())
            ),
        };
        let capture = self.capture.map_or_else(none, |on| {
            if on { lang.pick("on", "켜짐") } else { lang.pick("off", "꺼짐") }.to_string()
        });
        let targets = if self.targets.is_empty() {
            none()
        } else {
            let shown: Vec<String> =
                self.targets.iter().map(|target| target_text(target, lang, zone)).collect();
            format!("{}: {}", self.targets.len(), shown.join(", "))
        };
        let mut lines = vec![
            (lang.pick("Engine", "엔진"), format!("{engine} (engine_start: {start})")),
            (lang.pick("Service", "서비스"), service),
            (role_label(lang), self.role.clone().unwrap_or_else(none)),
        ];
        // An engine that is down where the choice is a line in the settings file: what to do about it.
        if self.engine == EngineState::Down && self.choice_file.is_some() {
            lines.insert(
                1,
                (lang.pick("Engine note", "엔진 안내"), super::doctor::engine_down_advice(self, lang)),
            );
        }
        // Only where there is something to say: the main computer of a
        // joined one, the joined computers of a main one.
        let main = self.main_json();
        if !main.is_null() {
            let reached = match (main["reached"].as_bool(), main["refused"] == true) {
                (Some(true), _) => lang.pick("reached", "닿음"),
                (Some(false), true) => lang.pick(
                    "not reached: this computer was removed there",
                    "안 닿음: 대표에서 이 컴퓨터를 떼어 냈습니다",
                ),
                (Some(false), false) => lang.pick("not reached", "안 닿음"),
                (None, _) => {
                    lang.pick("unknown: the service is not running", "알 수 없음: 서비스가 꺼져 있음")
                }
            };
            lines.push((
                lang.pick("Main computer", "대표 컴퓨터"),
                format!("{} ({reached})", self.main_address_text(lang)),
            ));
        }
        let computers = self.computers_json();
        if !computers.is_empty() {
            let shown: Vec<String> = computers
                .iter()
                .map(|computer| {
                    let state = match computer["connected"].as_bool() {
                        Some(true) => lang.pick("connected", "연결됨"),
                        Some(false) => lang.pick("not connected", "연결 안 됨"),
                        None => lang.pick("unknown", "알 수 없음"),
                    };
                    format!("{} ({state})", computer["host"].as_str().unwrap_or_default())
                })
                .collect();
            lines.push((lang.pick("Joined computers", "합류한 컴퓨터"), shown.join(", ")));
        }
        if let Some(listens) = self.entrance {
            lines
                .push((lang.pick("Outside entrance", "바깥 입구"), entrance_text(listens, lang).to_string()));
        }
        lines.extend([
            (lang.pick("Outside address", "바깥 주소"), self.outside_address_text(lang)),
            (lang.pick("Capture", "붙잡기"), capture),
            (lang.pick("Start mode", "시작 모드"), self.start_mode.clone().unwrap_or_else(none)),
            (lang.pick("Connections", "연결 수"), self.connections.to_string()),
            (lang.pick("Alert targets", "보낼 곳"), targets),
        ]);
        // Where an entrance can have been asked by the outside name: a
        // usable outside address, a service that says, and not a joined
        // computer (its entrance is closed).
        if self.usable_outside_address().is_some() && self.role.as_deref() != Some("member") {
            let shown = match self.last_outside_request() {
                OutsideRequest::At(at) => Some(local_time(at, zone)),
                OutsideRequest::None => Some(
                    lang.pick("none since the service started", "서비스가 켜진 뒤 아직 없음").to_string(),
                ),
                OutsideRequest::Unknown => None,
            };
            if let Some(shown) = shown {
                lines.push((
                    lang.pick("Last request by the address's name", "주소의 이름으로 온 마지막 요청"),
                    shown,
                ));
            }
        }
        // Only when there is something to say: the call history has gaps.
        if let Some(unrecorded) = self.unrecorded_calls().filter(|unrecorded| *unrecorded > 0) {
            let since = lang.pick(
                "not written to the call history since the service started",
                "서비스가 켜진 뒤 호출 기록에 쓰지 못함",
            );
            lines.push((lang.pick("Unrecorded calls", "기록 못 한 호출"), format!("{unrecorded} ({since})")));
        }
        lines.push((
            lang.pick("Last error", "마지막 오류"),
            self.last_error.as_deref().map_or_else(none, clean),
        ));
        let width = lines.iter().map(|(label, _)| display_width(label)).max().unwrap_or(0) + 2;
        let mut text = format!("tenawa {}\n", env!("CARGO_PKG_VERSION"));
        for (label, value) in lines {
            text.push_str(&format!("{}{value}\n", padded(&format!("{label}:"), width + 1)));
        }
        text
    }
}

/// One alert target in the status text: the shown form of its value (never
/// the address itself), whether it has a key, and, when the last delivery
/// to it failed, that it did ([`failure_said`]).
///
/// The store keeps a failure (`last_error`) only while it is the last thing
/// that happened to the target: a delivery that arrives clears it. So a
/// target with a failure on record is one whose last delivery, of an alert
/// or of a test message, failed, and of a target without one nothing more
/// is said.
fn target_text(target: &AlertTarget, lang: Lang, zone: LocalZone) -> String {
    let key = if target.has_key {
        lang.pick("key present", "키 있음")
    } else {
        lang.pick("key absent", "키 없음")
    };
    let mut said = vec![key.to_string()];
    if let Some(error) = target.last_error {
        said.push(failure_said(error, target.last_ok_at, lang, zone));
    }
    format!("{} ({})", target.value_shown(), said.join(", "))
}

/// What is said about a target whose last delivery failed: that it failed,
/// with the word the record holds (the one `alert_targets` lists as
/// `last_error`), and the last delivery that arrived (`last_ok_at`, shown in
/// the local time `zone`), or that none has yet. When the failed delivery
/// was is not on record, so it is not said.
fn failure_said(
    error: DeliveryError,
    last_ok_at: Option<DateTime<Utc>>,
    lang: Lang,
    zone: LocalZone,
) -> String {
    let word = json!(error);
    let failed = format!(
        "{}: {}",
        lang.pick("last delivery failed", "마지막 전송 실패"),
        word.as_str().unwrap_or_default()
    );
    let before = match last_ok_at {
        Some(arrived) => {
            format!(
                "{} {}",
                lang.pick("last success", "마지막 성공"),
                local_time(&arrived.to_rfc3339(), zone)
            )
        }
        None => lang.pick("no delivery succeeded yet", "성공한 전송 아직 없음").to_string(),
    };
    format!("{failed}, {before}")
}

/// Where the entrance stands, as `status` and `doctor` say it on Windows. It listens on this computer
/// only, always; no address is said.
pub(crate) fn entrance_text(listens: bool, lang: Lang) -> &'static str {
    if listens {
        lang.pick("listening, on this computer only", "열려 있음, 이 컴퓨터에서만")
    } else {
        lang.pick("closed", "닫혀 있음")
    }
}

/// How a service that is not running is started: now, and for good. The
/// words `tenawa status` puts in brackets behind "not running", and the
/// ones `tenawa doctor` gives as the way to fix it.
///
/// `on_windows`: there the service is started without a window (`tenawa serve --detach`) or runs while
/// `tenawa serve` runs in an ordinary window that stays open, and `tenawa setup` sets it to start at
/// sign-in. (`status` and `doctor` know it from
/// [`Status::choice_file`], which is `Some` only on Windows; `tenawa connect` asks for the system it
/// runs on.) The sentence of the other computers is not changed.
pub(crate) fn service_start_hint(lang: Lang, on_windows: bool) -> &'static str {
    if on_windows {
        return lang.pick(
            "in an ordinary window (not \"Run as administrator\"), `tenawa serve --detach` starts it without a window of its own, and `tenawa serve` runs it for as long as that window stays open; `tenawa setup` sets it to start when you sign in",
            "보통 창(「관리자 권한으로 실행」이 아닌 창)에서 `tenawa serve --detach` 를 치면 서비스가 창 없이 켜지고, `tenawa serve` 는 그 창을 열어 둔 동안 돕니다. `tenawa setup` 은 로그인하면 켜지도록 정합니다",
        );
    }
    lang.pick(
        "`tenawa serve` starts it now, in this terminal; `tenawa setup` registers it to start by itself",
        "`tenawa serve` 는 지금 이 터미널에서 켜고, `tenawa setup` 은 스스로 켜지도록 등록합니다",
    )
}

/// What is said instead of an outside address in the settings that is not a
/// plain address (so that nothing that may be a secret is printed).
pub(crate) fn not_usable_address(lang: Lang) -> &'static str {
    lang.pick(
        "not usable (the address in the settings is not a plain `https://` address, so it is not shown)",
        "쓸 수 없음 (설정에 적힌 주소가 평범한 `https://` 주소가 아니어서 보여 주지 않습니다)",
    )
}

/// An outside address of the settings as it may be printed: itself when it
/// is a plain `https://` address (see `outside_parts`), else
/// [`not_usable_address`]. An address with a user name, a query or a
/// fragment can carry a secret, so every command that names the address of
/// the settings in a sentence takes it from here.
pub(crate) fn shown_outside_address(lang: Lang, address: &str) -> String {
    // (`outside_parts` lets through only letters, digits and a few signs, so no
    // control character can stand in an address it accepts.)
    if outside_parts(address).is_some() { address.to_string() } else { not_usable_address(lang).to_string() }
}

/// Whether the main computer's address of the settings can be printed at
/// all: a control character (an escape, a bell, a line break) in it is never
/// shown, whatever else the address is. (A URL parser drops a tab or a line
/// break and writes an escape as `%1B`, so the `Ok` of `tenawa join`'s test
/// says nothing of the text that is printed.) The main address of `status`,
/// `doctor` and the sentences goes through this one test; the outside
/// address is kept from control characters by the character set of
/// `outside_parts`.
pub(crate) fn may_be_shown(address: &str) -> bool {
    !address.chars().any(char::is_control)
}

/// The main computer's address of the settings, when it may be printed: the
/// test `tenawa join` applies (an address with a user part or a query, which
/// can only be there through a hand-edited file, may carry a secret). A
/// sentence that names the main computer takes its address from here and
/// names no address at all when this gives none.
pub(crate) fn shown_main_address(address: &str) -> Option<&str> {
    (may_be_shown(address) && tenawa_link::main_address(address).is_ok()).then_some(address)
}

/// What is said instead of a main computer's address in the settings that
/// `tenawa join` would not take (so that nothing that may be a secret is
/// printed).
pub(crate) fn not_usable_main_address(lang: Lang) -> &'static str {
    lang.pick(
        "an address that is not shown (the one in the settings is not a plain `https://` address)",
        "보여 주지 않는 주소 (설정에 적힌 주소가 평범한 `https://` 주소가 아닙니다)",
    )
}

/// The label of the line that says this computer's role. Whoever tells a
/// person what `tenawa status` shows there takes the word from here.
pub(crate) fn role_label(lang: Lang) -> &'static str {
    lang.pick("Role", "역할")
}

#[cfg(test)]
mod tests {
    use super::super::testing::{process, run_line};
    use super::*;
    use std::collections::BTreeSet;
    use tenawa_core::StartMode;
    use tenawa_store::{AddressSource, OutsideAddress, Role, TargetKind};

    /// The local times the tests show: UTC, and nine hours east of it.
    const UTC: LocalZone = LocalZone::Fixed(0);
    const KST: LocalZone = LocalZone::Fixed(9 * 3600);

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    fn target() -> AlertTarget {
        AlertTarget {
            target_id: "t_1".to_string(),
            kind: TargetKind::Webhook,
            value: "https://hooks.example.com/in/s3cr3t-path-abcd".to_string(),
            kinds: BTreeSet::new(),
            has_key: true,
            added_at: at("2026-03-01T10:00:00Z"),
            added_by: "cli".to_string(),
            last_ok_at: None,
            last_error: None,
        }
    }

    #[test]
    fn what_is_not_chosen_yet_is_none() {
        let text = Status::default().as_text(Lang::En, UTC);
        assert_eq!(
            text.lines().skip(1).collect::<Vec<_>>(),
            [
                "Engine:           not running (engine_start: none)",
                "Service:          not running (`tenawa serve` starts it now, in this terminal; `tenawa setup` registers it to start by itself)",
                "Role:             none",
                "Outside address:  none",
                "Capture:          none",
                "Start mode:       none",
                "Connections:      0",
                "Alert targets:    none",
                "Last error:       none",
            ]
        );
        let korean = Status::default().as_text(Lang::Ko, UTC);
        for expected in [
            "엔진:",
            "꺼져 있음",
            "역할:",
            "바깥 주소:",
            "붙잡기:",
            "시작 모드:",
            "연결 수:",
            "보낼 곳:",
            "마지막 오류:",
            "없음",
        ] {
            assert!(korean.contains(expected), "`{expected}` missing from:\n{korean}");
        }
        let json = Status::default().as_json();
        assert_eq!(json["engine"], json!({"state": "down", "version": null, "engine_start": null}));
        assert_eq!(json["service"], json!({"running": false}));
        for key in ["role", "outside_address", "capture", "start_mode", "last_error"] {
            assert_eq!(json[key], Value::Null, "{key}");
        }
    }

    #[test]
    fn on_windows_the_not_running_line_says_the_ways_of_windows() {
        // Windows (`choice_file` is `Some` only there): the sentence pinned in both languages. The other
        // computers' sentence is pinned in `what_is_not_chosen_yet_is_none`, letter for letter.
        let windows = Status { choice_file: Some("a-folder/settings.toml".to_string()), ..Status::default() };
        let en = windows.as_text(Lang::En, UTC);
        assert!(
            en.lines().any(|line| line
                == "Service:          not running (in an ordinary window (not \"Run as administrator\"), `tenawa serve --detach` starts it without a window of its own, and `tenawa serve` runs it for as long as that window stays open; `tenawa setup` sets it to start when you sign in)"),
            "{en}"
        );
        let ko = windows.as_text(Lang::Ko, UTC);
        assert!(
            ko.lines().any(|line| line.ends_with(
                "꺼져 있음 (보통 창(「관리자 권한으로 실행」이 아닌 창)에서 `tenawa serve --detach` 를 치면 서비스가 창 없이 켜지고, `tenawa serve` 는 그 창을 열어 둔 동안 돕니다. `tenawa setup` 은 로그인하면 켜지도록 정합니다)"
            )),
            "{ko}"
        );
        // Where the service runs, the Windows words are not said.
        assert!(!Status::default().as_text(Lang::En, UTC).contains("without a window of its own"));
    }

    #[test]
    fn a_status_that_could_not_be_gathered_still_says_the_words_of_this_computer() {
        let failed = || Err("the command could not set itself up: no runtime".to_string());
        // Windows: the fallback carries the settings file, so the service line is the Windows one.
        let windows = gathered(failed(), Some("a-folder/settings.toml".to_string()));
        assert_eq!(windows.last_error.as_deref(), Some("the command could not set itself up: no runtime"));
        let text = windows.as_text(Lang::En, UTC);
        assert!(text.contains("`tenawa serve --detach` starts it without a window of its own"), "{text}");
        assert!(!text.contains("registers it to start by itself"), "{text}");
        // Elsewhere: the sentence that has always been said.
        let elsewhere = gathered(failed(), None).as_text(Lang::En, UTC);
        assert!(elsewhere.contains("`tenawa setup` registers it to start by itself"), "{elsewhere}");
        assert!(!elsewhere.contains("without a window of its own"), "{elsewhere}");
        // A gathering that worked is returned as it is.
        let done = Status { connections: 3, ..Status::default() };
        assert_eq!(gathered(Ok(done.clone()), Some("x".to_string())), done);
    }

    #[test]
    fn a_main_address_with_a_control_character_is_never_shown() {
        // A URL parser takes a tab or a line break out of an address and writes an escape as `%1B`,
        // so `tenawa join` would take these; what is printed is the raw text.
        for address in [
            "https://main.example/\u{1b}[2J",
            "https://main.example/a\tb",
            "https://main.example/a\nb",
            "https://main.example/a\u{85}b",
        ] {
            assert_eq!(shown_main_address(address), None, "{address:?}");
            for lang in [Lang::En, Lang::Ko] {
                let status = Status { main_address: Some(address.to_string()), ..Status::default() };
                assert_eq!(status.main_address_text(lang), not_usable_main_address(lang), "{address:?}");
            }
        }
        assert_eq!(shown_main_address("https://main.example"), Some("https://main.example"));
    }

    #[test]
    fn a_last_error_does_not_reach_the_terminal_as_a_control_character() {
        let status = Status {
            last_error: Some("the engine said \u{1b}[2J\u{7}gone\nsecond line".to_string()),
            ..Status::default()
        };
        let text = status.as_text(Lang::En, UTC);
        assert!(text.contains("Last error:       the engine said ?[2J?gone?second line\n"), "{text:?}");
        assert!(!text.chars().any(|c| c.is_control() && c != '\n'), "{text:?}");
        // (`--json` is escaped by the serializer and keeps the words as they came.)
        assert_eq!(status.as_json()["last_error"], "the engine said \u{1b}[2J\u{7}gone\nsecond line");
    }

    #[test]
    fn an_engine_that_is_down_gets_a_note_only_where_the_choice_is_a_line_in_the_settings_file() {
        let down = |choice: Option<&str>, engine: EngineState| Status {
            engine,
            engine_start: Some(EngineStart::Own),
            service: Some(json!({"pid": 1})),
            choice_file: choice.map(str::to_string),
            ..Status::default()
        };
        // Where the choice is a line: the note says what to do, in the language asked for, next to the engine line.
        let status = down(Some("a-folder/settings.toml"), EngineState::Down);
        let text = status.as_text(Lang::En, UTC);
        assert!(
            text.contains("Engine note:")
                && text.contains("It looks for `herdr-core.exe` in the folders of the PATH"),
            "{text}"
        );
        let text = status.as_text(Lang::Ko, UTC);
        assert!(
            text.contains("엔진 안내:")
                && text.contains("`herdr-core.exe` 는 `tenawa serve` 를 켤 때의 PATH"),
            "{text}"
        );
        // The engine line comes first, and the note directly after it.
        let text = status.as_text(Lang::En, UTC);
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[1].starts_with("Engine:") && lines[2].starts_with("Engine note:"), "{lines:?}");
        // Everywhere else, and for an engine that is not down, the text is what it was.
        for status in [
            down(None, EngineState::Down),
            down(Some("a-folder/settings.toml"), EngineState::Running("0.1.21".to_string())),
            down(Some("a-folder/settings.toml"), EngineState::Denied { at_medium: true }),
        ] {
            let text = status.as_text(Lang::En, UTC);
            assert!(!text.contains("Engine note"), "{text}");
        }
        // And `--json` does not carry the file.
        assert!(!status.as_json().to_string().contains("settings.toml"), "{}", status.as_json());
    }

    #[test]
    fn what_is_chosen_is_shown() {
        let mut status = Status {
            engine: EngineState::Running("0.1.21".to_string()),
            service: Some(
                json!({"pid": 4242, "since": "2026-03-01T10:00:00Z", "version": "0.1.0", "host": "box"}),
            ),
            connections: 2,
            // A target that delivered before and has no failure on record:
            // of its deliveries nothing is said.
            targets: vec![AlertTarget { last_ok_at: Some(at("2026-03-01T11:00:00Z")), ..target() }],
            last_error: Some("The engine could not be started.".to_string()),
            ..Status::default()
        };
        status.read_settings(&Settings {
            engine_start: Some(EngineStart::Own),
            role: Some(Role::Main),
            outside: Some(OutsideAddress {
                address: "https://me.example".to_string(),
                made_by: AddressSource::Manual,
            }),
            start_mode: Some(StartMode::Ask),
            capture: tenawa_store::CaptureSettings { enabled: Some(true), ..Default::default() },
            ..Settings::default()
        });
        let text = status.as_text(Lang::En, KST);
        for expected in [
            "Engine:           running, version 0.1.21 (engine_start: self)",
            "Service:          running (pid 4242, since 2026-03-01 19:00:00 +09:00)",
            "Role:             main",
            "Outside address:  https://me.example",
            "Capture:          on",
            "Start mode:       ask",
            "Connections:      2",
            "Alert targets:    1: hooks.example.com…abcd (key present)",
            "Last error:       The engine could not be started.",
        ] {
            assert!(text.contains(expected), "`{expected}` missing from:\n{text}");
        }
        // Since when the service runs is a time: in the local time that was
        // given, in both languages. In JSON it stays as the service said it.
        assert!(status.as_text(Lang::En, UTC).contains("(pid 4242, since 2026-03-01 10:00:00 +00:00)"));
        let korean = status.as_text(Lang::Ko, KST);
        assert!(
            korean.contains("서비스:       실행 중 (pid 4242, 시작 2026-03-01 19:00:00 +09:00)"),
            "{korean}"
        );
        let json = status.as_json();
        assert_eq!(json["engine"], json!({"state": "running", "version": "0.1.21", "engine_start": "self"}));
        assert_eq!(json["service"]["running"], true);
        assert_eq!(json["service"]["pid"], 4242);
        assert_eq!(json["service"]["since"], "2026-03-01T10:00:00Z");
        assert_eq!(json["role"], "main");
        assert_eq!(json["capture"], true);
        assert_eq!(json["connections"], 2);
    }

    #[test]
    fn a_joined_computer_shows_its_main_computer_and_whether_it_is_reached() {
        let mut status = Status::default();
        status.read_settings(&Settings {
            role: Some(Role::Member),
            host: Some("mb".to_string()),
            main_address: Some("https://main.example".to_string()),
            ..Settings::default()
        });
        // The service is not running: nobody can tell.
        let text = status.as_text(Lang::En, UTC);
        assert!(text.contains("Role:             member"), "{text}");
        assert!(
            text.contains("Main computer:    https://main.example (unknown: the service is not running)"),
            "{text}"
        );
        assert_eq!(
            status.as_json()["main"],
            json!({"address": "https://main.example", "reached": null, "refused": null, "host": null})
        );
        let service =
            |link: Value| Some(json!({"pid": 1, "since": "x", "version": "0", "host": "mb", "link": link}));
        status.service =
            service(json!({"role": "member", "reached": true, "refused": false, "main_host": "studio"}));
        assert!(status.as_text(Lang::En, UTC).contains("https://main.example (reached)"));
        assert_eq!(status.as_json()["main"]["host"], "studio");
        status.service = service(json!({"role": "member", "reached": false, "refused": false}));
        assert!(status.as_text(Lang::En, UTC).contains("https://main.example (not reached)"));
        assert_eq!(status.as_json()["main"]["reached"], false);
        status.service = service(json!({"role": "member", "reached": false, "refused": true}));
        assert!(status.as_text(Lang::En, UTC).contains("not reached: this computer was removed there"));
        assert!(status.as_text(Lang::Ko, UTC).contains("대표 컴퓨터:"));
        // A main address left in the settings of a computer that is not joined says nothing.
        let mut left = Status::default();
        left.read_settings(&Settings {
            main_address: Some("https://main.example".to_string()),
            ..Settings::default()
        });
        assert_eq!(left.as_json()["main"], Value::Null);
        assert!(!left.as_text(Lang::En, UTC).contains("Main computer"));
    }

    #[test]
    fn the_main_computer_shows_the_joined_computers_and_whether_each_is_connected() {
        let mut status = Status { joined: vec!["mb".to_string(), "air".to_string()], ..Status::default() };
        assert!(status.as_text(Lang::En, UTC).contains("Joined computers:  mb (unknown), air (unknown)"));
        assert_eq!(
            status.as_json()["computers"],
            json!([{"host": "mb", "connected": null}, {"host": "air", "connected": null}])
        );
        status.service = Some(json!({"pid": 1, "since": "x", "version": "0", "host": "studio",
            "link": {"role": "main", "computers": [{"host": "mb", "connected": true}, {"host": "air", "connected": false}]}}));
        let text = status.as_text(Lang::En, UTC);
        assert!(text.contains("Joined computers:  mb (connected), air (not connected)"), "{text}");
        assert_eq!(
            status.as_json()["computers"],
            json!([{"host": "mb", "connected": true}, {"host": "air", "connected": false}])
        );
        assert!(status.as_text(Lang::Ko, UTC).contains("합류한 컴퓨터:"));
        // Nobody joined: nothing is said about it.
        assert!(!Status::default().as_text(Lang::En, UTC).contains("Joined computers"));
        assert_eq!(Status::default().as_json()["computers"], json!([]));
    }

    #[test]
    fn calls_that_could_not_be_recorded_are_always_counted_in_json_and_said_in_text_only_when_there_are_some()
    {
        let with = |unrecorded: u64| Status {
            service: Some(json!({"pid": 1, "since": "x", "version": "0", "host": "box",
                "unrecorded_calls": unrecorded})),
            ..Status::default()
        };
        // None: the count is there, and no line says anything about it.
        let none = with(0);
        assert_eq!(none.as_json()["unrecorded_calls"], json!(0));
        for lang in [Lang::En, Lang::Ko] {
            let text = none.as_text(lang, UTC);
            assert!(!text.contains("Unrecorded calls") && !text.contains("기록 못 한 호출"), "{text}");
        }
        // Some: the count, and one line, just above the last error.
        let some = with(3);
        assert_eq!(some.as_json()["unrecorded_calls"], json!(3));
        let last_two = |lang: Lang| {
            let text = some.as_text(lang, UTC);
            let lines: Vec<String> = text.lines().map(str::to_string).collect();
            lines[lines.len() - 2..].to_vec()
        };
        assert_eq!(
            last_two(Lang::En),
            [
                "Unrecorded calls:  3 (not written to the call history since the service started)",
                "Last error:        none",
            ]
        );
        assert_eq!(
            last_two(Lang::Ko),
            ["기록 못 한 호출:  3 (서비스가 켜진 뒤 호출 기록에 쓰지 못함)", "마지막 오류:      없음"]
        );
        // No service runs: nobody can tell. The key is there all the same.
        let down = Status::default().as_json();
        assert!(down.as_object().unwrap().contains_key("unrecorded_calls"), "{down}");
        assert_eq!(down["unrecorded_calls"], Value::Null);
        // And so is it when the service that runs does not say.
        let silent = Status { service: Some(json!({"pid": 1})), ..Status::default() };
        assert_eq!(silent.as_json()["unrecorded_calls"], Value::Null);
        assert!(!silent.as_text(Lang::En, UTC).contains("Unrecorded calls"));
    }

    #[test]
    fn a_failed_delivery_is_said_with_the_word_on_record_and_the_last_one_that_arrived() {
        // Nothing ever arrived: the receiver was down from the start.
        assert_eq!(
            failure_said(DeliveryError::Refused, None, Lang::En, KST),
            "last delivery failed: refused, no delivery succeeded yet"
        );
        assert_eq!(
            failure_said(DeliveryError::Refused, None, Lang::Ko, KST),
            "마지막 전송 실패: refused, 성공한 전송 아직 없음"
        );
        // One arrived before: when, to the second, in the local time that was given.
        let arrived = Some(at("2026-03-01T11:00:00.519235Z"));
        assert_eq!(
            failure_said(DeliveryError::Http5xx, arrived, Lang::En, KST),
            "last delivery failed: http_5xx, last success 2026-03-01 20:00:00 +09:00"
        );
        assert_eq!(
            failure_said(DeliveryError::Http5xx, arrived, Lang::Ko, KST),
            "마지막 전송 실패: http_5xx, 마지막 성공 2026-03-01 20:00:00 +09:00"
        );
        assert_eq!(
            failure_said(DeliveryError::Timeout, arrived, Lang::En, UTC),
            "last delivery failed: timeout, last success 2026-03-01 11:00:00 +00:00"
        );
        // The word is the one `alert_targets` lists as `last_error`, whichever it is.
        for (error, word) in [
            (DeliveryError::Refused, "refused"),
            (DeliveryError::Http4xx, "http_4xx"),
            (DeliveryError::Http5xx, "http_5xx"),
            (DeliveryError::Timeout, "timeout"),
            (DeliveryError::Unreachable, "unreachable"),
            (DeliveryError::Blocked, "blocked"),
            (DeliveryError::Gone, "gone"),
            (DeliveryError::Failed, "failed"),
        ] {
            let said = failure_said(error, None, Lang::En, KST);
            assert_eq!(said, format!("last delivery failed: {word}, no delivery succeeded yet"));
        }
    }

    #[test]
    fn of_a_secret_only_present_or_absent_is_shown() {
        let status = Status { targets: vec![target()], ..Status::default() };
        let shown =
            format!("{}{}{}", status.as_text(Lang::En, UTC), status.as_text(Lang::Ko, UTC), status.as_json());
        assert!(!shown.contains("s3cr3t"), "{shown}");
        assert!(shown.contains("key present") && shown.contains("키 있음"), "{shown}");
        assert_eq!(status.as_json()["alert_targets"][0]["has_key"], true);
        let keyless =
            Status { targets: vec![AlertTarget { has_key: false, ..target() }], ..Status::default() };
        assert!(keyless.as_text(Lang::En, UTC).contains("key absent"));
    }

    #[test]
    fn an_engine_that_is_too_old_comes_with_the_way_to_upgrade() {
        let too_old = engine_state(Err(EngineError::TooOld {
            version: "0.1.2".to_string(),
            minimum: "0.1.21".to_string(),
        }));
        assert_eq!(too_old, EngineState::TooOld("0.1.2".to_string()));
        let status = Status { engine: too_old, ..Status::default() };
        let text = status.as_text(Lang::En, UTC);
        assert!(text.contains("too old (version 0.1.2). Upgrade the engine with `hc update`."), "{text}");
        let korean = status.as_text(Lang::Ko, UTC);
        assert!(korean.contains("버전이 낮음 (버전 0.1.2). `hc update` 로 엔진을 올려 주세요."), "{korean}");
        // On Windows (`choice_file` is `Some` only there) there is no `hc update` to name.
        let windows = Status { choice_file: Some("a-folder/settings.toml".to_string()), ..status.clone() };
        let said = windows.as_text(Lang::En, UTC);
        assert!(
            said.contains(
                "too old (version 0.1.2). A newer Windows build of the engine has to be put in place by hand."
            ),
            "{said}"
        );
        let said = windows.as_text(Lang::Ko, UTC);
        assert!(
            said.contains(
                "버전이 낮음 (버전 0.1.2). 엔진의 더 새로운 윈도우 빌드를 직접 받아 놓아야 합니다."
            ),
            "{said}"
        );
        for lang in [Lang::En, Lang::Ko] {
            assert!(!windows.as_text(lang, UTC).contains("hc update"));
        }
        assert_eq!(status.as_json()["engine"]["state"], "too_old");
        assert_eq!(engine_state(Ok("0.1.21".to_string())), EngineState::Running("0.1.21".to_string()));
        assert_eq!(engine_state(Err(EngineError::Down { reason: "x".to_string() })), EngineState::Down);
        assert!(matches!(
            engine_state(Err(EngineError::Protocol("odd".to_string()))),
            EngineState::Unknown(_)
        ));
    }

    #[test]
    fn a_pipe_that_windows_refused_to_open_is_told_apart_from_an_engine_that_is_not_there() {
        use tenawa_engine::pipe_trust::{exact_pipe_denied_reason, no_pipe_usable_reason};
        let medium = IntegrityReading::Level(Integrity::Medium);
        let high = IntegrityReading::Level(Integrity::High);
        let denied = || Err(EngineError::Down { reason: exact_pipe_denied_reason("p") });
        assert_eq!(engine_state_at(denied(), &medium), EngineState::Denied { at_medium: true });
        for reading in [
            &high,
            &IntegrityReading::Level(Integrity::Low),
            &IntegrityReading::NotApplicable,
            &IntegrityReading::Unreadable("x".to_string()),
        ] {
            assert_eq!(engine_state_at(denied(), reading), EngineState::Denied { at_medium: false });
        }
        let among = Err(EngineError::Down { reason: no_pipe_usable_reason("s", "", 0, 1) });
        assert_eq!(engine_state_at(among, &medium), EngineState::Denied { at_medium: true });
        // Every other answer is what `engine_state` makes of it, at every level.
        assert_eq!(
            engine_state_at(
                Err(EngineError::Down { reason: "no pipe named `p` exists".to_string() }),
                &medium
            ),
            EngineState::Down
        );
        assert_eq!(
            engine_state_at(Ok("0.1.21".to_string()), &medium),
            EngineState::Running("0.1.21".to_string())
        );
        assert!(matches!(
            engine_state_at(Err(EngineError::Protocol(exact_pipe_denied_reason("p"))), &medium),
            EngineState::Unknown(_)
        ));
        // `status` keeps its words for the state of the JSON and says what is known in the text.
        let status = Status { engine: EngineState::Denied { at_medium: true }, ..Status::default() };
        assert_eq!(status.as_json()["engine"]["state"], "down");
        assert!(status.as_text(Lang::En, UTC).contains("cannot be opened (access denied)"));
        assert!(status.as_text(Lang::Ko, UTC).contains("열 수 없음 (접근 거부)"));
    }

    #[test]
    fn status_works_with_nothing_running_and_creates_nothing() {
        let root = std::env::temp_dir().join(format!("tenawa-status-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut alone = process(&["status", "--json"]);
        alone.env = vec![("HOME".to_string(), root.display().to_string())];
        if cfg!(windows) {
            // Windows names the folders by LOCALAPPDATA, not HOME, and the engine's pipe is one name for the
            // whole computer: a name that nobody serves keeps this look off a real engine.
            alone.env.push(("LOCALAPPDATA".to_string(), root.display().to_string()));
            let nobody = format!(r"\\.\pipe\tnw-test-no-engine-status-{}", std::process::id());
            alone.env.push(("HC_SOCKET".to_string(), nobody));
        }
        let (code, out, err) = run_line(&alone);
        assert_eq!((code, err.as_str()), (EXIT_OK, ""));
        let json: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(json["engine"]["state"], "down");
        assert_eq!(json["service"], json!({"running": false}));
        assert_eq!(json["connections"], 0);
        assert!(!root.exists(), "a look must not create tenawa's folders");
    }

    #[test]
    fn the_entrance_is_said_only_where_the_service_was_asked() {
        assert_eq!(entrance_of(None), None);
        assert_eq!(entrance_of(Some(json!({}))), None);
        assert_eq!(entrance_of(Some(json!({"listening": null}))), Some(false));
        assert_eq!(entrance_of(Some(json!({"listening": "127.0.0.1:8362"}))), Some(true));
        let silent = Status::default();
        assert!(!silent.as_text(Lang::En, UTC).contains("Outside entrance"));
        assert!(silent.as_json().get("entrance").is_none(), "a key that no other system had");
        for (listens, en, ko) in [
            (true, "listening, on this computer only", "열려 있음, 이 컴퓨터에서만"),
            (false, "closed", "닫혀 있음"),
        ] {
            let asked = Status { entrance: Some(listens), ..Status::default() };
            let line = |lang: Lang, label: &str| {
                let text = asked.as_text(lang, UTC);
                let line = text.lines().find(|line| line.starts_with(label)).map(str::to_string);
                line.unwrap_or_else(|| panic!("no `{label}` in {text}"))
            };
            assert!(line(Lang::En, "Outside entrance:").ends_with(en));
            assert!(line(Lang::Ko, "바깥 입구:").ends_with(ko));
            assert_eq!(asked.as_json()["entrance"], json!({"listening": listens}));
        }
    }
}
