//! Auto-start: an entry that makes the person's own session start a
//! program when they log in, and keep it running.
//!
//! - macOS: a launchd user agent, `<label>.plist` in
//!   `~/Library/LaunchAgents`, loaded with `launchctl` into the person's
//!   own domain (`gui/<uid>`).
//! - Linux: a systemd user unit in `~/.config/systemd/user`, enabled and
//!   started with `systemctl --user`. The place is fixed, whatever
//!   `XDG_CONFIG_HOME` says in the environment of the command: the user's
//!   systemd is started at login, not from a shell, so a variable a shell
//!   start-up file exports is not in its environment, and two commands
//!   run from two kinds of shell must name the same file. (Where the login
//!   itself sets `XDG_CONFIG_HOME` elsewhere, systemd does not read this
//!   folder and enabling fails: a stated limit.)
//!
//! Which of the two applies is the platform of the [`Place`], so both are
//! tested on any computer. `launchctl` and `systemctl` are found through
//! the `PATH` of the place and run through its boundary.
//!
//! Registering twice changes nothing: the file is written only when its
//! text differs, and a loaded entry whose file did not change is left
//! running.
//!
//! Unregistering unloads the entry first, and only then deletes the one
//! file this module wrote and the folders that were made for it (never a
//! folder that was there before, see [`crate::made`]). An entry that cannot
//! be unloaded is left exactly as it is, file and all
//! ([`AutoStartError::NotUnloaded`]): a later run tries again, and nothing
//! that is still running is forgotten. Whether the entry is loaded is asked
//! of the service manager even when the file is gone (somebody deleted it
//! by hand): an entry that still runs is unloaded then too, and the
//! folders setup made for the entry go then as well, by the same rule
//! (only those the setup record names, only when they are empty), so that
//! taking the file away by hand leaves nothing behind.
//!
//! **Only an answer "no such service" means "not loaded".** On macOS
//! `launchctl print` that ended with exit code 113 or said `Could not find
//! service` is that answer. A `launchctl` that did not finish in time, could
//! not be started, or failed in any other way has given no answer: the
//! entry's file stays where it is and unregistering fails
//! ([`AutoStartError::NotUnloaded`]), as it does for an entry that could not
//! be unloaded; a later run asks again.
//!
//! Where the service manager cannot be asked (no `launchctl` on `PATH`; no
//! user systemd, as in a container), the two kinds of computer differ:
//!
//! - macOS: an agent file in `~/Library/LaunchAgents` is a standing order.
//!   launchd loads it at the next login whatever setup managed to do, so
//!   "never loaded" is nothing tenawa can know there. With the file in
//!   place and nobody to ask, the entry stays, file and all, and
//!   unregistering fails as for a loaded one. (With the file gone and
//!   nobody to ask there is nothing of this module's to be seen: no
//!   failure.)
//! - Linux: a unit file alone starts nothing; systemd starts a unit that
//!   is enabled. tenawa goes by what it knows and what it can see: the
//!   setup record notes when setup enabled an entry ([`crate::made`]), and
//!   an enabled unit has a link named like it in a `*.wants` or
//!   `*.requires` folder directly under the user unit folder. Only a unit
//!   that setup **did not enable** (the record holds no `loaded` line for
//!   it: not since the entry was last taken away) and that **nothing
//!   enables now** has its file deleted without asking, and that is a
//!   success ([`Unregistered::never_loaded`]). One that setup enabled, or that
//!   such a link enables (somebody ran `systemctl --user enable` by hand),
//!   stays, file and all, and unregistering fails until systemd can be
//!   told. So does a unit when the record cannot be read at all
//!   ([`LoaderProblem::RecordUnreadable`]): "the record does not say so" is
//!   then not what was found.
//!
//! **Windows** has no entry file and no service manager: the service is
//! started at sign-in by a value of the account's `Run` key, written and taken
//! away by [`crate::run_value`] (its states and errors are its own). Here
//! [`register`] and the unregistering of the service answer "not supported",
//! and the tunnel has no entry at all, so taking it away finds nothing and
//! succeeds.
//!
//! There are two entries: the tenawa service ([`EntryKind::Service`]) and,
//! for an outside address made with Cloudflare, the tunnel
//! ([`EntryKind::Tunnel`]).

use crate::boundary::Ran;
use crate::files::{remove_file_if_present, write_atomic};
use crate::made::{self, Unreadable};
use crate::place::{Os, Place};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tenawa_core::names::{ENV_CONFIG_DIR, ENV_DATA_DIR, LAUNCHD_LABEL, PROGRAM, SYSTEMD_UNIT};

/// How long `launchctl` or `systemctl` may take.
const LOADER_LIMIT: Duration = Duration::from_secs(30);
/// The permissions of an entry file.
const ENTRY_MODE: u32 = 0o644;
/// The file the service's own messages go to on macOS, in the data folder.
pub const SERVICE_LOG: &str = "service.log";

/// The variables the service entry carries from the environment setup ran
/// in: the person's shell (the service starts the engine through it when
/// `engine_start` is `self`) and everything that says where tenawa and the
/// engine keep their files. A value that is not set is not carried.
pub const SERVICE_ENV_KEYS: [&str; 9] = [
    "SHELL",
    ENV_CONFIG_DIR,
    ENV_DATA_DIR,
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
    "HC_SESSION",
    "HC_SOCKET",
];

/// The variables of [`SERVICE_ENV_KEYS`] (without `SHELL`) that are set: the
/// ones that send tenawa or the engine to other folders or another session. A
/// Windows `Run` value carries no variables, so a service started at sign-in
/// would not see one that is set only in the window setup runs in: setup
/// refuses there and names them. (A name is matched as spelled here, which is
/// how tenawa reads it.)
pub fn set_service_variables(place: &Place<'_>) -> Vec<&'static str> {
    SERVICE_ENV_KEYS.into_iter().filter(|key| *key != "SHELL" && place.var(key).is_some()).collect()
}

/// Which entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// `tenawa serve`.
    Service,
    /// The tunnel of an outside address made with Cloudflare.
    Tunnel,
}

impl EntryKind {
    /// The entry's word in the setup record.
    fn word(self) -> &'static str {
        match self {
            EntryKind::Service => "service",
            EntryKind::Tunnel => "tunnel",
        }
    }
}

/// One auto-start entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub kind: EntryKind,
    /// The program (its full path) and its arguments.
    pub argv: Vec<String>,
    /// Variables the program gets besides what the session gives it.
    pub env: BTreeMap<String, String>,
    /// macOS only: the file the program's messages go to.
    pub log: Option<PathBuf>,
}

/// Why an entry could not be written or removed.
#[derive(Debug, thiserror::Error)]
pub enum AutoStartError {
    #[error("`{0}` cannot be written into an auto-start entry (it holds a control character)")]
    Unwritable(String),
    #[error("{}: {source}", .path.display())]
    Io { path: PathBuf, source: io::Error },
    /// The entry is still loaded: it could not be unloaded, so nothing of
    /// it was changed (its file is where it was).
    #[error("the auto-start entry `{entry}` could not be unloaded ({problem}), so it was left as it is")]
    NotUnloaded { entry: String, problem: LoaderProblem },
    /// The setup record cannot be read: nothing was written or loaded.
    #[error("{0}, so nothing was written or loaded")]
    RecordUnreadable(Unreadable),
    /// Auto-start is not supported on this operating system yet (Windows):
    /// nothing was written, loaded or unloaded.
    #[error("auto-start is not supported on Windows yet")]
    Unsupported,
}

/// Why the service manager's program (`launchctl`, `systemctl`) did not
/// do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoaderProblem {
    /// The program is not on `PATH`.
    #[error("`{0}` was not found on PATH")]
    NotFound(&'static str),
    /// What the program said when it ended with a failure, or why it could
    /// not be run: as it came.
    #[error("{0}")]
    Said(String),
    /// Linux: systemd could not be told (`asked` says why), and the setup
    /// record, which says whether setup enabled the unit, cannot be read: so
    /// it is not known whether the unit is enabled.
    #[error("{asked}, and the setup record, which says whether setup enabled it, cannot be read ({})", .record.why())]
    RecordUnreadable { asked: Box<LoaderProblem>, record: Unreadable },
}

/// Whether the entry is loaded now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Load {
    Loaded,
    /// macOS: not loaded, and why. The agent file is in place: the entry
    /// loads when the person logs in next.
    NotLoaded(LoaderProblem),
    /// Linux: the unit is enabled, but could not be started now, and why.
    NotStarted(LoaderProblem),
    /// Linux: systemd could not read or enable the unit, and why: it does
    /// not start by itself. [`enable_commands`] are what to run by hand (or
    /// registering again tries again).
    NotEnabled(LoaderProblem),
}

/// What registering did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registered {
    pub file: PathBuf,
    /// Whether the file was written (it was missing or its text differed).
    pub wrote: bool,
    pub load: Load,
}

/// What unregistering did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unregistered {
    pub file: PathBuf,
    /// Whether the file was there (it is deleted now).
    pub existed: bool,
    /// Whether the service manager was told to unload the entry, and did:
    /// on macOS the entry was loaded and was unloaded; on Linux the unit
    /// was there and was disabled and stopped (or its file was gone, it
    /// still ran, and was stopped).
    pub unloaded: bool,
    /// Linux only: systemd could not be told, the setup record does not
    /// say that setup enabled the unit (not since the entry was last taken
    /// away), and nothing enables it now: its file was deleted without
    /// asking. (Never on macOS; see the module documentation.)
    pub never_loaded: bool,
}

/// The entry's name: the launchd label, or the systemd unit.
pub fn entry_name(os: Os, kind: EntryKind) -> String {
    match (os, kind) {
        (Os::MacOs, EntryKind::Service) => LAUNCHD_LABEL.to_string(),
        (Os::Linux, EntryKind::Service) => SYSTEMD_UNIT.to_string(),
        (Os::MacOs, EntryKind::Tunnel) => format!("{PROGRAM}.tunnel"),
        (Os::Linux, EntryKind::Tunnel) => format!("{PROGRAM}-tunnel.service"),
        // Windows: the service's is the name of its `Run` value; no tunnel
        // entry is ever made.
        (Os::Windows, EntryKind::Service) => PROGRAM.to_string(),
        (Os::Windows, EntryKind::Tunnel) => format!("{PROGRAM}-tunnel"),
    }
}

/// The entry's file inside the home: on macOS in `~/Library/LaunchAgents`,
/// on Linux in `~/.config/systemd/user`. It depends on the home alone,
/// never on a variable of the environment (see the module documentation).
pub fn entry_file(place: &Place<'_>, kind: EntryKind) -> PathBuf {
    let name = entry_name(place.platform.os, kind);
    match place.platform.os {
        Os::MacOs => place.home.join("Library").join("LaunchAgents").join(format!("{name}.plist")),
        Os::Linux => place.home.join(".config").join("systemd").join("user").join(name),
        // No file stands for an entry on Windows: a path that only names it.
        Os::Windows => place.home.join(name),
    }
}

/// The entry that runs `<tenawa> serve`.
pub fn service_entry(place: &Place<'_>) -> Entry {
    Entry {
        kind: EntryKind::Service,
        argv: vec![place.program.display().to_string(), "serve".to_string()],
        env: SERVICE_ENV_KEYS.iter().filter_map(|key| Some(((*key).to_string(), place.var(key)?))).collect(),
        log: Some(place.dirs.data.join(SERVICE_LOG)),
    }
}

/// The text of the entry's file.
pub fn entry_text(os: Os, entry: &Entry) -> Result<String, AutoStartError> {
    let words = entry.argv.iter().chain(entry.env.keys()).chain(entry.env.values());
    if let Some(word) = words.into_iter().find(|word| word.chars().any(char::is_control)) {
        return Err(AutoStartError::Unwritable(word.clone()));
    }
    Ok(match os {
        Os::MacOs => plist_text(entry),
        Os::Linux => unit_text(entry),
        Os::Windows => return Err(AutoStartError::Unsupported),
    })
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// What [`xml`] made of a text, back again (one pass: `&amp;lt;` is `&lt;`). `None` for an `&` that
/// no `xml` call could have written.
fn unxml(text: &str) -> Option<String> {
    let mut plain = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        plain.push_str(&rest[..at]);
        rest = &rest[at..];
        let (said, was) = [("&amp;", '&'), ("&lt;", '<'), ("&gt;", '>')]
            .into_iter()
            .find(|(said, _)| rest.starts_with(said))?;
        plain.push(was);
        rest = &rest[said.len()..];
    }
    plain.push_str(rest);
    Some(plain)
}

/// The start of a macOS entry file, up to the first key.
const PLIST_HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
     <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
     <plist version=\"1.0\">\n<dict>\n";

fn plist_text(entry: &Entry) -> String {
    let mut text = String::from(PLIST_HEAD);
    let string = |value: &str| format!("<string>{}</string>", xml(value));
    text.push_str(&format!("\t<key>Label</key>\n\t{}\n", string(&entry_name(Os::MacOs, entry.kind))));
    text.push_str("\t<key>ProgramArguments</key>\n\t<array>\n");
    for word in &entry.argv {
        text.push_str(&format!("\t\t{}\n", string(word)));
    }
    text.push_str("\t</array>\n");
    if !entry.env.is_empty() {
        text.push_str("\t<key>EnvironmentVariables</key>\n\t<dict>\n");
        for (key, value) in &entry.env {
            text.push_str(&format!("\t\t<key>{}</key>\n\t\t{}\n", xml(key), string(value)));
        }
        text.push_str("\t</dict>\n");
    }
    // Started at login, and started again when it ends with a failure.
    text.push_str(
        "\t<key>RunAtLoad</key>\n\t<true/>\n\
         \t<key>KeepAlive</key>\n\t<dict>\n\t\t<key>SuccessfulExit</key>\n\t\t<false/>\n\t</dict>\n",
    );
    if let Some(log) = &entry.log {
        let log = string(&log.display().to_string());
        text.push_str(&format!(
            "\t<key>StandardOutPath</key>\n\t{log}\n\t<key>StandardErrorPath</key>\n\t{log}\n"
        ));
    }
    text.push_str("</dict>\n</plist>\n");
    text
}

/// One word of a unit file line, quoted: systemd reads `\`, `"` and `%`
/// specially inside quotes.
fn unit_word(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%"))
}

fn unit_text(entry: &Entry) -> String {
    let what = match entry.kind {
        EntryKind::Service => "service (terminal and agent sessions over MCP)",
        EntryKind::Tunnel => "tunnel (the outside address)",
    };
    // In a command line `$` starts a variable; in an `Environment=` line it does not.
    let command: Vec<String> = entry.argv.iter().map(|word| unit_word(word).replace('$', "$$")).collect();
    let mut text = format!(
        "[Unit]\nDescription={PROGRAM} {what}\n\n[Service]\nType=simple\nExecStart={}\n",
        command.join(" ")
    );
    for (key, value) in &entry.env {
        text.push_str(&format!("Environment={}\n", unit_word(&format!("{key}={value}"))));
    }
    text.push_str("Restart=on-failure\nRestartSec=5\n\n[Install]\nWantedBy=default.target\n");
    text
}

/// The program a registration file of the service runs, read back out of its text with the same
/// pieces that write it (`PLIST_HEAD`, `xml`, `unit_word`): only the file that has exactly the shape
/// of [`entry_text`] for the service entry and whose command is two words, a full path and `serve`,
/// gives one. Anything else (another shape, another kind of entry, a path that is not a full path,
/// a quote that does not close) gives `None`: no guess.
pub fn service_program_in(os: Os, text: &str) -> Option<PathBuf> {
    let program = match os {
        Os::MacOs => {
            let after_head = text.strip_prefix(PLIST_HEAD)?;
            let label = format!(
                "\t<key>Label</key>\n\t<string>{}</string>\n",
                entry_name(Os::MacOs, EntryKind::Service)
            );
            let after_label = after_head.strip_prefix(label.as_str())?;
            let words = after_label.strip_prefix("\t<key>ProgramArguments</key>\n\t<array>\n")?;
            let (command, _) = words.split_once("\t</array>\n")?;
            let lines: Vec<&str> = command.lines().collect();
            let [first, second] = lines.as_slice() else { return None };
            let word = |line: &str| unxml(line.strip_prefix("\t\t<string>")?.strip_suffix("</string>")?);
            (word(second)? == "serve").then(|| word(first))??
        }
        Os::Linux => {
            let after_head = text.strip_prefix(format!("[Unit]\nDescription={PROGRAM} service").as_str())?;
            let (_, rest) = after_head.split_once("\n\n[Service]\nType=simple\nExecStart=")?;
            let command = rest.lines().next()?;
            // `"<program>" "serve"`: two quoted words, written by `unit_word` (and `$` doubled).
            let first = command.strip_suffix("\" \"serve\"")?.strip_prefix('"')?;
            un_unit_word(first)?
        }
        Os::Windows => return None,
    };
    let path = PathBuf::from(program);
    path.is_absolute().then_some(path)
}

/// What [`unit_word`] and the doubling of `$` made of a word, back again. `None` for a quote, a
/// backslash or a `%` that the writer could not have left as it is.
fn un_unit_word(inside: &str) -> Option<String> {
    let mut plain = String::new();
    let mut chars = inside.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => plain.push(match chars.next()? {
                '\\' => '\\',
                '"' => '"',
                _ => return None,
            }),
            '%' => (chars.next()? == '%').then(|| plain.push('%'))?,
            '$' => (chars.next()? == '$').then(|| plain.push('$'))?,
            '"' => return None,
            other => plain.push(other),
        }
    }
    Some(plain)
}

/// The program that the registration file of the service names, when setup's record says that
/// setup registered the service (`loaded`: loaded on macOS, enabled on Linux, and not taken away
/// since), the file is there and can be read, and its program can be told with certainty (see
/// [`service_program_in`]). `None` in every other case, whatever the reason: the record cannot be
/// read, there is no record of it, the file is not there or cannot be read, the shape is not the
/// one setup writes, Windows. It only reads: no file is written, nothing is asked of the service
/// manager.
pub fn registered_service_program(place: &Place<'_>) -> Option<PathBuf> {
    let os = place.platform.os;
    // Windows: there is no file; `reg.exe` is asked (and only asked) whether
    // the value still holds what setup wrote.
    if os == Os::Windows {
        return crate::run_value::program_of_our_value(place);
    }
    if !matches!(made::was_loaded(place, EntryKind::Service.word()), Ok(true)) {
        return None;
    }
    let text = fs::read_to_string(entry_file(place, EntryKind::Service)).ok()?;
    service_program_in(os, &text)
}

/// Write the entry's file and load it. Doing it twice changes nothing.
pub fn register(place: &Place<'_>, entry: &Entry) -> Result<Registered, AutoStartError> {
    let os = place.platform.os;
    let file = entry_file(place, entry.kind);
    let text = entry_text(os, entry)?;
    let io_error = |path: &std::path::Path| {
        let path = path.to_path_buf();
        move |source: io::Error| AutoStartError::Io { path, source }
    };
    // What is made and loaded is remembered; with a record that cannot be
    // read to, nothing is made or loaded.
    made::check(place).map_err(AutoStartError::RecordUnreadable)?;
    let wrote = fs::read_to_string(&file).ok().as_deref() != Some(text.as_str());
    if wrote {
        if let Some(folder) = file.parent() {
            made::create_folders(place, folder).map_err(io_error(folder))?;
        }
        if let Some(folder) = entry.log.as_ref().and_then(|log| log.parent()) {
            fs::create_dir_all(folder).map_err(io_error(folder))?;
        }
        write_atomic(&file, text.as_bytes(), ENTRY_MODE).map_err(io_error(&file))?;
    }
    let load = match os {
        Os::MacOs => load_launchd(place, entry.kind, &file, wrote),
        Os::Linux => load_systemd(place, entry.kind, wrote),
        Os::Windows => return Err(AutoStartError::Unsupported),
    };
    // What tenawa knows when nobody can be asked later: this entry was
    // loaded (macOS) or enabled (Linux).
    if matches!(load, Load::Loaded | Load::NotStarted(_)) {
        made::remember_loaded(place, entry.kind.word()).map_err(io_error(&place.dirs.data))?;
    }
    Ok(Registered { file, wrote, load })
}

/// The person's own launchd domain, and the entry inside it.
fn launchd_target(place: &Place<'_>, kind: EntryKind) -> (String, String) {
    let domain = format!("gui/{}", place.uid);
    let service = format!("{domain}/{}", entry_name(Os::MacOs, kind));
    (domain, service)
}

/// Run the loader program with these arguments: `Ok` when it ended with
/// exit code 0, otherwise that it is not there, or what it said.
fn loader(place: &Place<'_>, name: &'static str, args: &[&str]) -> Result<(), LoaderProblem> {
    let program = place.find(name).ok_or(LoaderProblem::NotFound(name))?;
    match place.run(&program, args, LOADER_LIMIT) {
        Ok(ran) if ran.ok() => Ok(()),
        Ok(ran) => Err(LoaderProblem::Said(format!("`{name} {}` failed: {}", args.join(" "), ran.said()))),
        Err(error) => Err(LoaderProblem::Said(error.to_string())),
    }
}

/// What `launchctl print` of an entry gave.
enum Printed {
    /// It ended with exit code 0: the entry is loaded.
    Loaded,
    /// It ended with exit code 113 or said `Could not find service`: the
    /// entry is not loaded. This is the only answer that says so.
    NotLoaded,
    /// No answer: `launchctl` is not there, could not be started, did not
    /// finish in time, or failed some other way.
    NoAnswer(LoaderProblem),
}

/// The words of `launchctl` for a label that does not exist.
const NO_SUCH_SERVICE: &str = "Could not find service";
/// The exit code of `launchctl print` for a label that does not exist.
const NO_SUCH_SERVICE_CODE: i32 = 113;

/// Ask `launchctl print` whether the entry is loaded.
fn launchd_print(place: &Place<'_>, service: &str) -> Printed {
    let Some(program) = place.find("launchctl") else {
        return Printed::NoAnswer(LoaderProblem::NotFound("launchctl"));
    };
    let args = ["print", service];
    match place.run(&program, &args, LOADER_LIMIT) {
        Ok(ran) if ran.ok() => Printed::Loaded,
        Ok(ran) if ran.code == Some(NO_SUCH_SERVICE_CODE) || said_no_such_service(&ran) => Printed::NotLoaded,
        Ok(ran) => Printed::NoAnswer(LoaderProblem::Said(format!(
            "`launchctl {}` failed: {}",
            args.join(" "),
            ran.said()
        ))),
        Err(error) => Printed::NoAnswer(LoaderProblem::Said(error.to_string())),
    }
}

/// Whether what the program said holds the words for a label that is not there.
fn said_no_such_service(ran: &Ran) -> bool {
    ran.stderr.contains(NO_SUCH_SERVICE) || ran.stdout.contains(NO_SUCH_SERVICE)
}

fn load_launchd(place: &Place<'_>, kind: EntryKind, file: &std::path::Path, wrote: bool) -> Load {
    let (domain, service) = launchd_target(place, kind);
    let loaded = loader(place, "launchctl", &["print", &service]).is_ok();
    if loaded && !wrote {
        return Load::Loaded;
    }
    if loaded {
        // The file changed: the loaded entry is the old one.
        let _ = loader(place, "launchctl", &["bootout", &service]);
    }
    match loader(place, "launchctl", &["bootstrap", &domain, &file.display().to_string()]) {
        Ok(()) => Load::Loaded,
        Err(problem) => Load::NotLoaded(problem),
    }
}

fn load_systemd(place: &Place<'_>, kind: EntryKind, wrote: bool) -> Load {
    let unit = entry_name(Os::Linux, kind);
    // Read and enabled on every run, so that a run after one that failed
    // here tries again.
    for step in [&["--user", "daemon-reload"][..], &["--user", "enable", &unit]] {
        if let Err(problem) = loader(place, "systemctl", step) {
            return Load::NotEnabled(problem);
        }
    }
    // A unit that is running already is not started over unless it changed.
    let start = if wrote { "restart" } else { "start" };
    match loader(place, "systemctl", &["--user", start, &unit]) {
        Ok(()) => Load::Loaded,
        Err(problem) => Load::NotStarted(problem),
    }
}

/// Linux: the commands a person types to make systemd read the unit, and
/// enable and start it.
pub fn enable_commands(kind: EntryKind) -> Vec<String> {
    vec![
        "systemctl --user daemon-reload".to_string(),
        format!("systemctl --user enable --now {}", entry_name(Os::Linux, kind)),
    ]
}

/// Linux: whether something enables the unit now, as far as its files
/// tell: an entry named like the unit in a `*.wants` or `*.requires` folder
/// directly under the user unit folder (`file` is the unit's own file in
/// that folder). `systemctl --user enable` puts such a link there. What
/// cannot be looked at counts as enabling it: that nothing does is not
/// known then.
fn enabled_by_a_link(file: &Path, unit: &str) -> bool {
    let look = || -> io::Result<bool> {
        // (An entry's file always has a folder.)
        let folder = file.parent().unwrap_or(file);
        for entry in fs::read_dir(folder)? {
            let name = entry?.file_name();
            let enables =
                Path::new(&name).extension().is_some_and(|kind| kind == "wants" || kind == "requires");
            if !enables {
                continue;
            }
            match fs::symlink_metadata(folder.join(&name).join(unit)) {
                Ok(_) => return Ok(true),
                // Nothing of that name in it, or it is no folder at all.
                Err(error)
                    if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(false)
    };
    look().unwrap_or(true)
}

/// Unload the entry, then delete its file. An entry that cannot be
/// unloaded is left as it is ([`AutoStartError::NotUnloaded`]): nothing was
/// changed, and a later call tries again. See the module documentation.
pub fn unregister(place: &Place<'_>, kind: EntryKind) -> Result<Unregistered, AutoStartError> {
    let os = place.platform.os;
    let file = entry_file(place, kind);
    let name = entry_name(os, kind);
    let existed = fs::symlink_metadata(&file).is_ok();
    let not_unloaded = |problem: LoaderProblem| AutoStartError::NotUnloaded { entry: name.clone(), problem };
    let mut never_loaded = false;
    // No tunnel entry is ever made on Windows: there is nothing to take away.
    if os == Os::Windows && kind == EntryKind::Tunnel {
        return Ok(Unregistered { file, existed: false, unloaded: false, never_loaded: false });
    }
    let unloaded = match os {
        Os::Windows => return Err(AutoStartError::Unsupported),
        Os::MacOs => {
            let (_, service) = launchd_target(place, kind);
            match launchd_print(place, &service) {
                Printed::Loaded => {
                    loader(place, "launchctl", &["bootout", &service]).map_err(not_unloaded)?;
                    true
                }
                // `launchctl` said that there is no such service: an entry
                // that is not loaded has nothing to unload.
                Printed::NotLoaded => false,
                // Nobody to ask, and no file either: nothing of this
                // module's is to be seen.
                Printed::NoAnswer(LoaderProblem::NotFound(_)) if !existed => false,
                // No answer (nobody to ask, or `launchctl` did not finish,
                // could not be started or failed some other way) and the
                // file is there: a standing order that launchd loads at the
                // next login, whatever setup managed to do. It stays. (With
                // the file gone, and `launchctl` there but silent, it is not
                // known that nothing is loaded either.)
                Printed::NoAnswer(problem) => return Err(not_unloaded(problem)),
            }
        }
        Os::Linux if existed => {
            match loader(place, "systemctl", &["--user", "disable", "--now", &name]) {
                Ok(()) => true,
                // systemd cannot be told (there is none for this user, or
                // no `systemctl`). The unit goes all the same only when
                // setup did not enable it and nothing enables it now.
                Err(problem) => match made::was_loaded(place, kind.word()) {
                    // What setup knows cannot be read: not known either.
                    Err(record) => {
                        let asked = Box::new(problem);
                        return Err(not_unloaded(LoaderProblem::RecordUnreadable { asked, record }));
                    }
                    Ok(false) if !enabled_by_a_link(&file, &name) => {
                        never_loaded = true;
                        false
                    }
                    Ok(_) => return Err(not_unloaded(problem)),
                },
            }
        }
        // The unit's file is gone: a unit that runs all the same is stopped.
        Os::Linux => match loader(place, "systemctl", &["--user", "is-active", "--quiet", &name]) {
            Ok(()) => {
                loader(place, "systemctl", &["--user", "stop", &name]).map_err(not_unloaded)?;
                true
            }
            Err(_) => false,
        },
    };
    if existed {
        remove_file_if_present(&file).map_err(|source| AutoStartError::Io { path: file.clone(), source })?;
        if os == Os::Linux {
            let _ = loader(place, "systemctl", &["--user", "daemon-reload"]);
        }
    }
    // The folders setup made for the entry go when they are empty, also
    // where the file was gone already (somebody deleted it by hand).
    if let Some(folder) = file.parent() {
        // (A record that cannot be read leaves the folders where they are;
        // the commands say that the record cannot be read.)
        let _ = made::remove_folders(place, folder);
    }
    made::forget_loaded(place, kind.word());
    Ok(Unregistered { file, existed, unloaded, never_loaded })
}

/// The commands a person types to take the entry away by hand.
pub fn undo_commands(place: &Place<'_>, kind: EntryKind) -> Vec<String> {
    let file = place.shown(&entry_file(place, kind));
    match place.platform.os {
        Os::MacOs => {
            vec![format!("launchctl bootout {}", launchd_target(place, kind).1), format!("rm {file}")]
        }
        Os::Linux => vec![
            format!("systemctl --user disable --now {}", entry_name(Os::Linux, kind)),
            format!("rm {file}"),
        ],
        // The service's `Run` value; no tunnel entry is ever made.
        Os::Windows if kind == EntryKind::Service => vec![crate::run_value::delete_command()],
        Os::Windows => Vec::new(),
    }
}

/// How long one read of the lingering state may take. Setup reads twice (before
/// it registers the service and after it waited for it), so a `loginctl` that
/// never answers adds at most twice this (and what the boundary waits for the
/// output of the program it ended) to a run.
const LINGER_LIMIT: Duration = Duration::from_secs(2);

/// Whether lingering is on for the person's account (Linux): with it on, the
/// user's services keep running when the last session of the user ends.
/// What is known, and only that: [`Linger::Unknown`] where the computer is
/// no Linux one, `loginctl` is not on the `PATH` of the place, does not
/// answer in time, fails, or says something else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Linger {
    On,
    Off,
    Unknown,
}

/// Read the lingering state of the person's account: one call of
/// `loginctl show-user <uid> -p Linger`, found through the `PATH` of the
/// place and run through its boundary, with a short limit. It reads and
/// changes nothing; setup never runs `loginctl enable-linger` or
/// `disable-linger` (the engine turns lingering on by itself when it
/// starts, by its own guide).
pub fn linger(place: &Place<'_>) -> Linger {
    if place.platform.os != Os::Linux {
        return Linger::Unknown;
    }
    let Some(loginctl) = place.find("loginctl") else { return Linger::Unknown };
    let uid = place.uid.to_string();
    match place.run(&loginctl, &["show-user", &uid, "-p", "Linger"], LINGER_LIMIT) {
        Ok(ran) if ran.ok() => parse_linger(&ran.stdout),
        _ => Linger::Unknown,
    }
}

/// The answer of `loginctl show-user -p Linger`: the line `Linger=yes` or
/// `Linger=no`; anything else is not known.
fn parse_linger(stdout: &str) -> Linger {
    let mut seen = stdout.lines().map(str::trim).filter(|line| line.starts_with("Linger="));
    match (seen.next(), seen.next()) {
        (Some("Linger=yes"), None) => Linger::On,
        (Some("Linger=no"), None) => Linger::Off,
        _ => Linger::Unknown,
    }
}
