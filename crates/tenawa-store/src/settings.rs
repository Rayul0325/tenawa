//! The settings file: one TOML file in the config folder, meant to be read
//! and edited by a person.
//!
//! - A missing file means "nothing chosen yet": every adjustable number has
//!   its default and every choice is unset.
//! - A file with a mistake (bad syntax, a wrong value, a number out of range,
//!   an unknown key) is an error that names the problem. It is never replaced
//!   by defaults. **Unknown keys are rejected**, not kept: a mistyped key
//!   would otherwise be silently ignored while the person believes it is set.
//! - When tenawa itself writes the file it writes every value, so the file
//!   shows what is in force. Comments a person added are not kept.

use crate::alerts::AlertKind;
use crate::error::{Result, StoreError};
use crate::{Store, fsio};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
pub use tenawa_core::{EngineStart, StartMode};

/// The settings file inside the config folder.
pub const SETTINGS_FILE: &str = "settings.toml";

/// The longest a login's lifetime may be, in seconds: ten years. A number
/// without an end would not be a lifetime, and it would meet the end of what
/// a time span can hold.
const MAX_LOGIN_TTL_S: u64 = 315_360_000;

const HEADER: &str =
    "# tenawa settings. Edit by hand or with tenawa commands. A key tenawa does not know is refused.\n\n";

/// The language of the text tenawa writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    En,
    Ko,
}

/// What this computer is among several.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The one computer that has the outside address.
    Main,
    /// A computer joined under a main computer.
    Member,
}

/// How the outside address was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AddressSource {
    Tailscale,
    Cloudflare,
    /// Written by the owner (`tenawa address set`).
    Manual,
}

/// The outside address of the main computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutsideAddress {
    pub address: String,
    pub made_by: AddressSource,
}

/// `[capture]`: turning an ordinary terminal window into an engine session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CaptureSettings {
    /// Capture on or off. Unset until chosen; unset behaves as off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The longest capture may take before the usual shell opens instead.
    pub time_limit_ms: u64,
    /// How often the service looks for captured sessions whose holder vanished.
    pub holder_check_s: u64,
}

impl Default for CaptureSettings {
    fn default() -> Self {
        CaptureSettings { enabled: None, time_limit_ms: 1000, holder_check_s: 5 }
    }
}

/// `[login]`: login requests of outside apps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LoginSettings {
    /// How long an unapproved login request lives.
    pub request_ttl_s: u64,
    /// How long an access token of an approved login works before the app
    /// has to renew it.
    pub access_ttl_s: u64,
    /// How long a login that is not used at all stays renewable. Every
    /// renewal starts this time anew.
    pub refresh_ttl_s: u64,
}

impl Default for LoginSettings {
    fn default() -> Self {
        LoginSettings { request_ttl_s: 600, access_ttl_s: 3600, refresh_ttl_s: 30 * 24 * 3600 }
    }
}

/// `[remote]`: the remote MCP entrance. It listens on this computer only
/// (`127.0.0.1`); there is no setting for another interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RemoteSettings {
    /// Whether the entrance listens. Unset until chosen: then it listens
    /// as soon as there is something to serve (an outside address, or a
    /// connection), and not before. `true`: always. `false`: never.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The port on `127.0.0.1`. `0` lets the operating system choose one.
    pub port: u16,
    /// Origins of web pages (`https://app.example`) whose requests are
    /// taken besides the entrance's own. Empty unless an app needs it.
    pub allowed_origins: Vec<String>,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        RemoteSettings { enabled: None, port: 8362, allowed_origins: Vec::new() }
    }
}

/// `[alerts]`: outgoing alerts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AlertSettings {
    /// Batched kinds are collected this long from the first one.
    pub batch_window_s: u64,
    /// A wait that is still the same this long after first delivery is reminded once.
    pub reminder_after_s: u64,
    /// First retry delay of a failed delivery; doubles each time.
    pub retry_start_s: u64,
    /// The longest retry delay.
    pub retry_cap_s: u64,
    /// How long to wait for a webhook's response.
    pub webhook_timeout_s: u64,
    /// Alerts older than this are deleted from the ledger.
    pub retention_days: u32,
    /// The kinds switched on for a new alert target that names none.
    pub default_kinds: BTreeSet<AlertKind>,
}

impl Default for AlertSettings {
    fn default() -> Self {
        AlertSettings {
            batch_window_s: 20,
            reminder_after_s: 900,
            retry_start_s: 5,
            retry_cap_s: 300,
            webhook_timeout_s: 10,
            retention_days: 30,
            default_kinds: BTreeSet::from([AlertKind::NeedsYou, AlertKind::Error]),
        }
    }
}

/// `[history]`: the call history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HistorySettings {
    /// Calls older than this are deleted from the history.
    pub retention_days: u32,
}

impl Default for HistorySettings {
    fn default() -> Self {
        HistorySettings { retention_days: 30 }
    }
}

/// `[limits]`: the runaway guard, per caller. `0` turns a limit off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LimitSettings {
    pub changes_per_minute: u32,
    pub launches_per_hour: u32,
}

impl Default for LimitSettings {
    fn default() -> Self {
        LimitSettings { changes_per_minute: 120, launches_per_hour: 30 }
    }
}

/// `[redaction]`: hiding secrets in results that leave the computer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RedactionSettings {
    /// Patterns added to the built-in ones (they extend, never replace).
    pub extra_patterns: Vec<String>,
}

/// Everything in the settings file. `None` means "not chosen yet".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Unset until chosen; see [`Settings::language_or_default`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<Language>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<Role>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_start: Option<EngineStart>,
    /// Whether a session tenawa opens also carries the label that makes the
    /// Herdr app show it. Unset until chosen, and then nothing is written to
    /// the file for it (a top-level value, not a section, so that a computer
    /// that never chose does not get a key an older version rejects); see
    /// [`Settings::shows_opened_in_herdr`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub herdr_show_opened: Option<bool>,
    /// There is no built-in start mode: unset until the owner chooses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_mode: Option<StartMode>,
    /// The agent definition used when a call names none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_agent: Option<String>,
    /// Where new projects are created. There is no personal default folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projects_dir: Option<PathBuf>,
    /// An address that answers with account limits as JSON.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits_url: Option<String>,
    /// This computer's host name among several computers (set when joining).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// On a joined computer: the address of the main computer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_address: Option<String>,
    /// On a joined computer: a file with certificate authorities (PEM)
    /// that are trusted for the main computer's address in addition to the
    /// ones this computer trusts anyway. For a main address whose
    /// certificate comes from an authority of the owner's own. Checking
    /// the certificate cannot be switched off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_ca_file: Option<PathBuf>,
    pub capture: CaptureSettings,
    pub login: LoginSettings,
    pub remote: RemoteSettings,
    pub alerts: AlertSettings,
    pub history: HistorySettings,
    pub limits: LimitSettings,
    pub redaction: RedactionSettings,
    /// The outside address: the address itself and how it was made.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outside: Option<OutsideAddress>,
}

impl Settings {
    /// The language to write in: the chosen one, English until one is chosen.
    pub fn language_or_default(&self) -> Language {
        self.language.unwrap_or(Language::En)
    }

    /// Whether capture is on. Not chosen yet behaves as off.
    pub fn capture_enabled(&self) -> bool {
        self.capture.enabled.unwrap_or(false)
    }

    /// Whether sessions tenawa opens are shown in the Herdr app: the chosen
    /// value, and when none is chosen whether `engine_start` is `external`
    /// (setup picks that when the Herdr app runs the engine). No
    /// `engine_start` counts as off. `external` may also have been chosen on
    /// a computer without the app; then the label does nothing.
    pub fn shows_opened_in_herdr(&self) -> bool {
        self.herdr_show_opened.unwrap_or(self.engine_start == Some(EngineStart::External))
    }

    /// The first value that cannot work, as a sentence naming its key.
    fn problem(&self) -> Option<String> {
        let at_least_one = [
            ("capture.time_limit_ms", self.capture.time_limit_ms),
            ("capture.holder_check_s", self.capture.holder_check_s),
            ("login.request_ttl_s", self.login.request_ttl_s),
            ("login.access_ttl_s", self.login.access_ttl_s),
            ("login.refresh_ttl_s", self.login.refresh_ttl_s),
            ("alerts.retry_start_s", self.alerts.retry_start_s),
            ("alerts.webhook_timeout_s", self.alerts.webhook_timeout_s),
            ("alerts.retention_days", u64::from(self.alerts.retention_days)),
            ("history.retention_days", u64::from(self.history.retention_days)),
        ];
        if let Some((key, _)) = at_least_one.iter().find(|(_, value)| *value == 0) {
            return Some(format!("`{key}` must be at least 1"));
        }
        let logins = [
            ("login.request_ttl_s", self.login.request_ttl_s),
            ("login.access_ttl_s", self.login.access_ttl_s),
            ("login.refresh_ttl_s", self.login.refresh_ttl_s),
        ];
        if let Some((key, _)) = logins.iter().find(|(_, value)| *value > MAX_LOGIN_TTL_S) {
            return Some(format!("`{key}` must be at most {MAX_LOGIN_TTL_S} (ten years)"));
        }
        if self.alerts.retry_cap_s < self.alerts.retry_start_s {
            return Some("`alerts.retry_cap_s` must not be smaller than `alerts.retry_start_s`".to_string());
        }
        None
    }

    fn checked(self, path: &Path) -> Result<Settings> {
        match self.problem() {
            Some(problem) => Err(StoreError::Settings { path: path.to_path_buf(), problem }),
            None => Ok(self),
        }
    }
}

/// Read the settings from a config folder without opening a store: no lock,
/// nothing created, nothing changed. This is what the time-critical capture
/// path calls. A missing file gives the defaults; a file with a mistake is an
/// error naming it.
pub fn load_settings(config_dir: &Path) -> Result<Settings> {
    let path = config_dir.join(SETTINGS_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Settings::default()),
        Err(error) => return Err(fsio::io_error(&path, error)),
    };
    let settings: Settings = toml::from_str(&text)
        .map_err(|error| StoreError::Settings { path: path.clone(), problem: unreadable(&text, &error) })?;
    settings.checked(&path)
}

/// Describe a failure to read the settings text by kind and position only,
/// in tenawa's own words. The parser's message and its display both quote
/// the file (the whole offending line, or the value of the wrong type), and
/// a settings file can hold a secret (a webhook address, a pattern). The
/// parser does not tell a syntax error from a value of the wrong shape, so
/// the text is read once more as plain TOML to tell them apart; that second
/// error is never shown. The agents' definition files do the same in
/// `tenawa-agents` (`definition.rs`).
fn unreadable(text: &str, error: &toml::de::Error) -> String {
    let (what, at) = match toml::from_str::<toml::Table>(text) {
        Err(syntax) => ("not valid TOML", syntax.span()),
        Ok(_) => ("a key is unknown or missing, or a value is of the wrong kind", error.span()),
    };
    match at {
        Some(span) => {
            let (line, column) = position(text, span.start);
            format!("{what} at line {line}, column {column}")
        }
        None => what.to_string(),
    }
}

/// The 1-based line and column (in characters) of a byte offset.
fn position(text: &str, offset: usize) -> (usize, usize) {
    let before = &text.as_bytes()[..offset.min(text.len())];
    let line = before.iter().filter(|byte| **byte == b'\n').count() + 1;
    let start = before.iter().rposition(|byte| *byte == b'\n').map_or(0, |at| at + 1);
    (line, String::from_utf8_lossy(&before[start..]).chars().count() + 1)
}

fn write_settings(config_dir: &Path, settings: &Settings) -> Result<()> {
    let path = config_dir.join(SETTINGS_FILE);
    let settings = settings.clone().checked(&path)?;
    let body = toml::to_string(&settings)
        .map_err(|error| StoreError::Settings { path: path.clone(), problem: error.to_string() })?;
    fsio::write_atomic(&path, format!("{HEADER}{body}").as_bytes())
}

impl Store {
    /// The settings file of this store.
    pub fn settings_path(&self) -> PathBuf {
        self.config_dir().join(SETTINGS_FILE)
    }

    /// Read the settings. See [`load_settings`].
    pub fn settings(&self) -> Result<Settings> {
        load_settings(self.config_dir())
    }

    /// Replace the settings file. Values that cannot work are refused and the
    /// file stays as it was.
    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        let _lock = self.lock()?;
        write_settings(self.config_dir(), settings)
    }

    /// Read, change and write the settings as one step. When the file has a
    /// mistake nothing is written: the person's file is never overwritten
    /// with defaults. `change` runs while the store is locked, so it must not
    /// call the store itself.
    pub fn update_settings(&self, change: impl FnOnce(&mut Settings)) -> Result<Settings> {
        let _lock = self.lock()?;
        let mut settings = load_settings(self.config_dir())?;
        change(&mut settings);
        write_settings(self.config_dir(), &settings)?;
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Scratch;

    fn write(scratch: &Scratch, text: &str) -> PathBuf {
        let path = scratch.store().settings_path();
        fs::write(&path, text).unwrap();
        path
    }

    fn mistake(scratch: &Scratch) -> String {
        match scratch.store().settings() {
            Err(StoreError::Settings { problem, .. }) => problem,
            other => panic!("expected a settings mistake, got {other:?}"),
        }
    }

    #[test]
    fn defaults_are_the_numbers_the_rules_state_and_choices_are_unset() {
        let scratch = Scratch::new();
        let settings = scratch.store().settings().unwrap();
        assert_eq!(settings, Settings::default());

        assert_eq!(settings.language, None);
        assert_eq!(settings.language_or_default(), Language::En);
        assert_eq!(settings.role, None);
        assert_eq!(settings.engine_start, None);
        assert_eq!(
            settings.herdr_show_opened, None,
            "whether the Herdr app shows opened sessions is not chosen"
        );
        assert_eq!(settings.start_mode, None, "there is no built-in start mode");
        assert_eq!(settings.default_agent, None);
        assert_eq!(settings.projects_dir, None, "there is no personal default folder");
        assert_eq!(settings.limits_url, None);
        assert_eq!(settings.host, None);
        assert_eq!(settings.main_address, None);
        assert_eq!(settings.outside, None);
        assert_eq!(settings.capture.enabled, None);
        assert!(!settings.capture_enabled());

        assert_eq!(settings.capture.time_limit_ms, 1000);
        assert_eq!(settings.capture.holder_check_s, 5);
        assert_eq!(settings.login.request_ttl_s, 600);
        assert_eq!(settings.login.access_ttl_s, 3600);
        assert_eq!(settings.login.refresh_ttl_s, 2_592_000);
        assert_eq!(settings.remote.port, 8362);
        assert!(settings.remote.allowed_origins.is_empty());
        assert_eq!(settings.remote.enabled, None, "the entrance is not switched on or off until chosen");
        assert!(![3041, 3042, 3043, 8040, 8043].contains(&settings.remote.port));
        assert_eq!(settings.alerts.batch_window_s, 20);
        assert_eq!(settings.alerts.reminder_after_s, 900);
        assert_eq!(settings.alerts.retry_start_s, 5);
        assert_eq!(settings.alerts.retry_cap_s, 300);
        assert_eq!(settings.alerts.webhook_timeout_s, 10);
        assert_eq!(settings.alerts.retention_days, 30);
        assert_eq!(settings.alerts.default_kinds, BTreeSet::from([AlertKind::NeedsYou, AlertKind::Error]));
        assert_eq!(settings.history.retention_days, 30);
        assert_eq!(settings.limits.changes_per_minute, 120);
        assert_eq!(settings.limits.launches_per_hour, 30);
        assert!(settings.redaction.extra_patterns.is_empty());
    }

    fn engine_start(settings: &mut Settings, how: Option<EngineStart>) {
        settings.engine_start = how;
    }

    #[test]
    fn a3_with_no_key_chosen_the_herdr_app_shows_opened_sessions_where_it_runs_the_engine() {
        let mut settings = Settings::default();
        assert_eq!(settings.herdr_show_opened, None);
        assert!(!settings.shows_opened_in_herdr(), "no `engine_start` counts as off");
        engine_start(&mut settings, Some(EngineStart::External));
        assert!(settings.shows_opened_in_herdr());
        engine_start(&mut settings, Some(EngineStart::Own));
        assert!(!settings.shows_opened_in_herdr(), "tenawa starts the engine: no app is assumed");
    }

    #[test]
    fn a4_a_key_that_is_chosen_comes_before_engine_start() {
        let mut settings = Settings { herdr_show_opened: Some(false), ..Settings::default() };
        engine_start(&mut settings, Some(EngineStart::External));
        assert!(!settings.shows_opened_in_herdr(), "off although the app runs the engine");
        settings.herdr_show_opened = Some(true);
        engine_start(&mut settings, Some(EngineStart::Own));
        assert!(settings.shows_opened_in_herdr(), "on although tenawa starts the engine");
        engine_start(&mut settings, None);
        assert!(settings.shows_opened_in_herdr(), "on with no `engine_start` at all");
    }

    #[test]
    fn a5_a_computer_that_chose_nothing_gets_no_herdr_key_in_its_file() {
        // An older version rejects a file that holds a key it does not know,
        // so the key is written only where somebody chose it.
        let scratch = Scratch::new();
        scratch.store().save_settings(&Settings::default()).unwrap();
        let text = fs::read_to_string(scratch.store().settings_path()).unwrap();
        assert!(!text.contains("herdr"), "{text}");
        scratch
            .store()
            .update_settings(|settings| {
                settings.language = Some(Language::Ko);
                settings.engine_start = Some(EngineStart::External);
            })
            .unwrap();
        let text = fs::read_to_string(scratch.store().settings_path()).unwrap();
        assert!(!text.contains("herdr"), "{text}");
        assert!(text.contains("engine_start = \"external\""), "{text}");
        // A chosen `false` is written, and read back as a choice.
        scratch.store().update_settings(|settings| settings.herdr_show_opened = Some(false)).unwrap();
        let text = fs::read_to_string(scratch.store().settings_path()).unwrap();
        assert!(text.contains("herdr_show_opened = false"), "{text}");
        assert_eq!(scratch.store().settings().unwrap().herdr_show_opened, Some(false));
    }

    #[test]
    fn reading_creates_nothing() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.settings().unwrap();
        load_settings(store.config_dir()).unwrap();
        assert!(!store.settings_path().exists());
    }

    #[test]
    fn every_value_survives_a_write_and_a_reopen() {
        let scratch = Scratch::new();
        let chosen = Settings {
            language: Some(Language::Ko),
            role: Some(Role::Member),
            engine_start: Some(EngineStart::Own),
            herdr_show_opened: Some(true),
            start_mode: Some(StartMode::Bypass),
            default_agent: Some("codex".to_string()),
            projects_dir: Some(PathBuf::from("/work/projects")),
            limits_url: Some("https://limits.example/now".to_string()),
            host: Some("studio".to_string()),
            main_address: Some("https://main.example".to_string()),
            main_ca_file: Some(PathBuf::from("/etc/tenawa/own-ca.pem")),
            capture: CaptureSettings { enabled: Some(true), time_limit_ms: 750, holder_check_s: 9 },
            login: LoginSettings { request_ttl_s: 60, access_ttl_s: 120, refresh_ttl_s: 7200 },
            remote: RemoteSettings {
                enabled: Some(false),
                port: 0,
                allowed_origins: vec!["https://app.example".to_string()],
            },
            alerts: AlertSettings {
                batch_window_s: 0,
                reminder_after_s: 60,
                retry_start_s: 2,
                retry_cap_s: 40,
                webhook_timeout_s: 3,
                retention_days: 7,
                default_kinds: BTreeSet::from([AlertKind::Done]),
            },
            history: HistorySettings { retention_days: 3 },
            limits: LimitSettings { changes_per_minute: 0, launches_per_hour: 0 },
            redaction: RedactionSettings { extra_patterns: vec!["corp_[a-z0-9]+".to_string()] },
            outside: Some(OutsideAddress {
                address: "https://me.example".to_string(),
                made_by: AddressSource::Cloudflare,
            }),
        };
        scratch.store().save_settings(&chosen).unwrap();
        assert_eq!(scratch.store().settings().unwrap(), chosen);

        let text = fs::read_to_string(scratch.store().settings_path()).unwrap();
        for line in [
            "language = \"ko\"",
            "role = \"member\"",
            "engine_start = \"self\"",
            "herdr_show_opened = true",
            "start_mode = \"bypass\"",
            "made_by = \"cloudflare\"",
            "default_kinds = [\"done\"]",
            "changes_per_minute = 0",
        ] {
            assert!(text.contains(line), "`{line}` missing from:\n{text}");
        }
    }

    #[test]
    fn a_hand_written_file_sets_only_what_it_names() {
        let scratch = Scratch::new();
        write(
            &scratch,
            "# my settings\nlanguage = \"ko\"\nengine_start = \"external\"\n\n[alerts]\nbatch_window_s = 5\n\n[outside]\naddress = \"https://x.example\"\nmade_by = \"manual\"\n",
        );
        let settings = scratch.store().settings().unwrap();
        assert_eq!(settings.language, Some(Language::Ko));
        assert_eq!(settings.engine_start, Some(EngineStart::External));
        assert_eq!(settings.alerts.batch_window_s, 5);
        assert_eq!(settings.alerts.retry_cap_s, 300);
        assert_eq!(settings.outside.unwrap().made_by, AddressSource::Manual);
        assert_eq!(settings.start_mode, None);
    }

    #[test]
    fn a_key_that_is_unknown_or_missing_or_a_value_of_the_wrong_kind_is_said_so_with_its_line() {
        // The kind of every typed failure (the text is valid TOML) is one sentence, and it says
        // where; the mistake is never on the first line, so that the line is proven.
        let scratch = Scratch::new();
        let cases = [
            ("language = \"ko\"\nrole = \"main\"\nlangauge = \"ko\"\n", 3),
            ("# mine\n\n[capture]\nenabled = true\nenabeld = true\n", 5),
            ("[capture]\nenabled = true\n\n[login]\nrequest_ttl = 5\n", 5),
            ("[remote]\nport = 1\nbind = \"0.0.0.0\"\n", 3),
            ("[remote]\nport = 1\nhost = \"0.0.0.0\"\n", 3),
            ("[alerts]\nretry_start_s = 5\nbatch_windows = 5\n", 3),
            ("[history]\nretention_days = 5\nretention = 5\n", 3),
            ("[limits]\nlaunches_per_hour = 1\nchanges_per_min = 5\n", 3),
            ("[redaction]\nextra_patterns = []\npatterns = []\n", 3),
            ("[outside]\naddress = \"https://x.example\"\nmade_by = \"manual\"\nport = 1\n", 4),
            ("language = \"ko\"\n\n[colours]\nfront = \"red\"\n", 3),
            // A key that is missing: the table that lacks it.
            ("language = \"ko\"\nrole = \"main\"\n\n[outside]\naddress = \"https://x.example\"\n", 4),
            // A value of the wrong kind.
            ("[alerts]\nbatch_window_s = 5\nretry_start_s = \"x\"\n", 3),
            ("role = \"main\"\nlanguage = \"fr\"\n", 2),
        ];
        for (text, line) in cases {
            write(&scratch, text);
            let problem = mistake(&scratch);
            assert!(
                problem.contains(&format!(
                    "a key is unknown or missing, or a value is of the wrong kind at line {line}, column "
                )),
                "{text:?}: {problem}"
            );
        }
    }

    #[test]
    fn a_mistake_is_given_by_its_line() {
        let scratch = Scratch::new();
        for (text, line) in [
            ("language = \"ko\"\nrole = \"main\"\nstart_mode = \"nonsense\"\n", 3),
            ("[limits]\nlaunches_per_hour = 1\nchanges_per_minute = \"many\"\n", 3),
            ("[alerts]\nbatch_window_s = 5\nretry_start_s = -5\n", 3),
            // Not TOML at all.
            ("language = \"ko\"\nrole = \"main\"\nstart_mode = \"ask\n", 3),
            ("# mine\n\nlanguage = \"ko\"\nlanguage = \"en\"\n", 4),
        ] {
            write(&scratch, text);
            let problem = mistake(&scratch);
            assert!(problem.contains(&format!("at line {line}, column ")), "{text:?}: {problem}");
        }
    }

    #[test]
    fn what_the_parser_quotes_of_the_file_is_not_in_the_error() {
        // A bad escape inside a line that holds a secret-looking value, and a
        // value of the wrong type: the error says where and what kind, and
        // nothing of what the file says there.
        let scratch = Scratch::new();
        write(&scratch, "language = \"ko\"\n[remote]\nallowed_origins = [\"hunter2-fake-secret\\q\"]\n");
        let problem = mistake(&scratch);
        assert!(problem.contains("not valid TOML at line 3, column "), "{problem}");
        assert!(!problem.contains("hunter2") && !problem.contains("allowed_origins"), "{problem}");

        write(&scratch, "[alerts]\nbatch_window_s = \"hunter2-fake-secret\"\n");
        let problem = mistake(&scratch);
        assert!(problem.contains("at line 2, column "), "{problem}");
        assert!(!problem.contains("hunter2") && !problem.contains("batch_window_s"), "{problem}");
    }

    #[test]
    fn numbers_that_cannot_work_are_refused_by_key() {
        let cases = [
            ("[capture]\ntime_limit_ms = 0\n", "capture.time_limit_ms"),
            ("[capture]\nholder_check_s = 0\n", "capture.holder_check_s"),
            ("[login]\nrequest_ttl_s = 0\n", "login.request_ttl_s"),
            ("[login]\naccess_ttl_s = 0\n", "login.access_ttl_s"),
            ("[login]\nrefresh_ttl_s = 0\n", "login.refresh_ttl_s"),
            ("[alerts]\nretry_start_s = 0\n", "alerts.retry_start_s"),
            ("[alerts]\nwebhook_timeout_s = 0\n", "alerts.webhook_timeout_s"),
            ("[alerts]\nretention_days = 0\n", "alerts.retention_days"),
            ("[alerts]\nretry_start_s = 10\nretry_cap_s = 9\n", "alerts.retry_cap_s"),
        ];
        for (text, key) in cases {
            let scratch = Scratch::new();
            write(&scratch, text);
            let problem = mistake(&scratch);
            assert!(problem.contains(key), "`{key}` not named in: {problem}");
        }
        // (`history.retention_days` is checked where values are written, below.)
        // The limits may be 0 (off), and equal retry values are fine.
        let scratch = Scratch::new();
        write(
            &scratch,
            "[limits]\nchanges_per_minute = 0\nlaunches_per_hour = 0\n[alerts]\nretry_start_s = 7\nretry_cap_s = 7\n",
        );
        scratch.store().settings().unwrap();
    }

    #[test]
    fn a_login_lifetime_above_ten_years_is_refused_by_key() {
        for key in ["request_ttl_s", "access_ttl_s", "refresh_ttl_s"] {
            let scratch = Scratch::new();
            write(&scratch, &format!("[login]\n{key} = 315360000\n"));
            scratch.store().settings().unwrap();
            for too_long in ["315360001", "18446744073709551615"] {
                write(&scratch, &format!("[login]\n{key} = {too_long}\n"));
                let problem = mistake(&scratch);
                assert!(problem.contains(&format!("`login.{key}` must be at most 315360000")), "{problem}");
            }
        }
        // Written the same way: the file stays as it was.
        let scratch = Scratch::new();
        let mut bad = Settings::default();
        bad.login.refresh_ttl_s = u64::MAX;
        assert!(matches!(scratch.store().save_settings(&bad), Err(StoreError::Settings { .. })));
    }

    #[test]
    fn a_file_with_a_mistake_is_never_overwritten() {
        let scratch = Scratch::new();
        let broken = "# mine\nlanguage = \"korean\"\nstart_mode = \"bypass\"\n";
        let path = write(&scratch, broken);
        let store = scratch.store();

        let result = store.update_settings(|settings| settings.role = Some(Role::Main));
        assert!(matches!(result, Err(StoreError::Settings { .. })), "{result:?}");
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);
    }

    #[test]
    fn values_that_cannot_work_are_not_written() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.update_settings(|settings| settings.start_mode = Some(StartMode::Ask)).unwrap();
        let before = fs::read_to_string(store.settings_path()).unwrap();

        let mut bad = Settings::default();
        bad.history.retention_days = 0;
        let named = |result: &StoreError| matches!(result, StoreError::Settings { problem, .. } if problem.contains("history.retention_days"));
        let saved = store.save_settings(&bad).unwrap_err();
        assert!(named(&saved), "{saved:?}");
        let updated = store.update_settings(|settings| settings.history.retention_days = 0).unwrap_err();
        assert!(named(&updated), "{updated:?}");
        assert_eq!(fs::read_to_string(store.settings_path()).unwrap(), before);
    }

    #[test]
    fn update_changes_one_thing_and_keeps_the_rest() {
        let scratch = Scratch::new();
        let store = scratch.store();
        store.update_settings(|settings| settings.start_mode = Some(StartMode::Ask)).unwrap();
        let after = store.update_settings(|settings| settings.limits.launches_per_hour = 5).unwrap();
        assert_eq!(after.start_mode, Some(StartMode::Ask));
        assert_eq!(after.limits.launches_per_hour, 5);
        assert_eq!(scratch.store().settings().unwrap(), after);
    }
}
