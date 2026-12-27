//! Where the engine is and how it may be started. Everything is an explicit
//! value; [`EngineConfig::from_env`] derives the defaults from an environment
//! lookup the entry point passes in.

use crate::engine::{ProgramKind, program_kind_by};
use std::collections::BTreeMap;
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
pub use tenawa_core::EngineStart;
use tenawa_core::System;

/// The engine's directory name under the runtime and state folders.
const ENGINE_DIR: &str = "herdr-core";
/// The engine session used when `HC_SESSION` is not set.
const DEFAULT_SESSION: &str = "default";
/// The login shell used when `SHELL` is not set.
const FALLBACK_SHELL: &str = "/bin/sh";
/// The variable that names the user's runtime folder.
const RUNTIME_DIR_KEY: &str = "XDG_RUNTIME_DIR";
/// The engine program on Windows: found in the folders of `PATH`, else in the folder of the engine's own
/// installer ([`find_windows_engine`]), never in the current folder, and run by its absolute path.
pub const WINDOWS_PROGRAM: &str = "herdr-core.exe";
/// The variable that lists the folders the program is looked for in. On an ordinary Windows computer
/// its name is `Path`: it is matched without regard to case.
const PATH_KEY: &str = "PATH";
/// The beginnings of the names of the variables that the engine on Windows never gets: those of
/// tenawa itself and the identity of a terminal the service may be running in (matched without
/// regard to case).
const NOT_FOR_THE_ENGINE: [&str; 2] = ["TENAWA_", "HC_TERMINAL_"];

/// The variables [`EngineConfig::from_env`] hands to the login shell that
/// starts the engine: who and where the person is, and where the engine keeps
/// its socket and state. Everything else comes from the login shell itself.
/// The identity of a terminal the caller may be running in is never among
/// them.
pub const START_ENV_KEYS: [&str; 20] = [
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TZ",
    "TMPDIR",
    "SSH_AUTH_SOCK",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
    "XDG_STATE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "HC_SESSION",
    "HC_SOCKET",
];

/// Everything needed to reach this computer's engine and, when allowed, to
/// start it. No field is read from the process behind the caller's back.
///
/// `Debug` never prints the VALUES of `env` (on Windows it holds the whole environment of the service, which
/// may hold secrets): it names the variables.
#[derive(Clone, PartialEq, Eq)]
pub struct EngineConfig {
    /// The engine's Unix socket.
    pub socket: PathBuf,
    /// The engine program. A bare name (`hc`) is found by the login shell. On Windows it is
    /// [`WINDOWS_PROGRAM`], which is looked for in the folders of the `PATH` in `env`, else in the folder of the
    /// engine's own installer ([`find_windows_engine`]).
    pub program: PathBuf,
    /// The person's login shell; it starts the engine so that the engine gets
    /// the login environment. Windows has none: the field is empty there and nothing reads it.
    pub login_shell: PathBuf,
    /// The complete environment handed to that login shell. On Windows it is the environment the
    /// engine itself is started with ([`environment_for_the_engine`]), and its `PATH` and `LOCALAPPDATA` say
    /// where the engine program is looked for ([`find_windows_engine`]).
    pub env: BTreeMap<String, String>,
    /// Who may start a stopped engine.
    pub start: EngineStart,
}

impl std::fmt::Debug for EngineConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EngineConfig")
            .field("socket", &self.socket)
            .field("program", &self.program)
            .field("login_shell", &self.login_shell)
            .field("env_names", &self.env.keys().collect::<Vec<_>>())
            .field("start", &self.start)
            .finish()
    }
}

impl EngineConfig {
    /// The defaults for this computer, from an environment lookup: the socket
    /// by the engine's own rule ([`socket_path_from`]), the program `hc`, the
    /// login shell from `SHELL` (else `/bin/sh`) and the variables named in
    /// [`START_ENV_KEYS`]. `None` when the socket location cannot be known.
    /// Empty values count as unset.
    ///
    /// Entry points pass a lookup wrapped with [`with_runtime_dir`], so that
    /// the socket is where the engine listens when `XDG_RUNTIME_DIR` is not
    /// set on Linux.
    pub fn from_env(env: impl Fn(&str) -> Option<String>, start: EngineStart) -> Option<EngineConfig> {
        let get = |key: &str| env(key).filter(|value| !value.is_empty());
        let socket = socket_path_from(get)?;
        let login_shell = get("SHELL").map_or_else(|| PathBuf::from(FALLBACK_SHELL), PathBuf::from);
        let env = START_ENV_KEYS
            .iter()
            .filter_map(|key| get(key).map(|value| ((*key).to_string(), value)))
            .collect();
        Some(EngineConfig {
            socket,
            program: PathBuf::from(tenawa_core::engine::PROGRAM),
            login_shell,
            env,
            start,
        })
    }
}

impl EngineConfig {
    /// The configuration on Windows, from the WHOLE environment of the process, which the entry
    /// point hands in (nothing is read from the process here either). Windows has no login shell
    /// to give the engine a login environment, so the engine is started with the environment of
    /// this process less what is tenawa's own ([`environment_for_the_engine`]). The pipe is looked
    /// for by the session of `HC_SESSION`, or named by `HC_SOCKET` ([`windows_socket_path_from`],
    /// which reads no other variable). The program is [`WINDOWS_PROGRAM`]; it is found when the
    /// engine is to be started, in the `PATH` of `env`, and not here.
    ///
    /// `HC_SESSION` and `HC_SOCKET` are looked up by that spelling, as everywhere else, and an empty
    /// value counts as unset for them (it is still handed on to the engine).
    pub fn for_windows(whole: &BTreeMap<String, String>, start: EngineStart) -> EngineConfig {
        EngineConfig {
            socket: windows_socket_path_from(|key| whole.get(key).cloned()),
            program: PathBuf::from(WINDOWS_PROGRAM),
            login_shell: PathBuf::new(),
            env: environment_for_the_engine(whole),
            start,
        }
    }
}

/// The environment the engine is started with on Windows: everything of `whole` except
///
/// - the variables whose names begin with `TENAWA_` or `HC_TERMINAL_`, in any case (`Tenawa_x` is dropped
///   as well as `TENAWA_X`), and
/// - every spelling of `PATH` but the one that [`find_on_path`] reads (Windows names are not
///   case-sensitive, so an environment that holds both `PATH` and `Path` is one a person built by hand;
///   the engine gets the very variable that was searched for the program, and not the other).
///
/// `HC_SESSION` and `HC_SOCKET` stay: they name the engine's pipe.
///
/// A pure function: the environment is handed in.
pub fn environment_for_the_engine(whole: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let dropped = |name: &str| {
        NOT_FOR_THE_ENGINE
            .iter()
            .any(|prefix| name.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix)))
    };
    let path = path_name(whole);
    whole
        .iter()
        .filter(|(name, _)| !dropped(name))
        .filter(|(name, _)| !name.eq_ignore_ascii_case(PATH_KEY) || Some(*name) == path)
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

/// The name of the variable that lists the folders: the first in the order of the map that is `PATH` in any
/// case. The one rule for which spelling counts: [`find_on_path`] reads it and [`environment_for_the_engine`]
/// keeps it.
fn path_name(env: &BTreeMap<String, String>) -> Option<&String> {
    env.keys().find(|name| name.eq_ignore_ascii_case(PATH_KEY))
}

/// The first `program` that `is_file` says is a file, in the folders of the `PATH` of `env`, in the
/// order they are listed. The `PATH` is read by the rules of Windows on every system (a `;` between
/// entries, a `"` opens and closes a stretch in which a `;` is no separator), so that what is tested on
/// another system is what runs on Windows.
///
/// - The variable is found by its name without regard to case (an ordinary Windows computer calls
///   it `Path`); when two spellings are there, the first in the order of the map ([`path_name`]).
/// - Only ABSOLUTE folders count: `C:\dir` (or `C:/dir`), `\\?\C:\dir`, `\\server\share\dir`. Skipped are an
///   empty entry, a relative one (`bin`, `.`, `..`), one that is relative to a drive (`C:bin`) or to the
///   root of the current drive (`\foo`), and one in quotes (`"C:\dir"`): Windows would look for a bare name in
///   the current folder first, which is where a program that a person did not choose may be, and what is
///   not plainly a place is not looked in.
/// - An entry is a folder and only that: the program is looked for INSIDE it (`<entry>\<program>`), so a
///   folder that is itself named like the program is never the program.
/// - The current folder is never looked at: with no `PATH`, or no folder that holds the program,
///   the answer is `None`, whatever `is_file` would say of the bare name.
///
/// A pure function: whether a file is there is the question `is_file` answers, so that this is
/// tested on every system.
pub fn find_on_path(
    env: &BTreeMap<String, String>,
    program: &str,
    is_file: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    find_on_path_by(env, program, is_windows_absolute, is_file)
}

/// [`find_on_path`] with the question "does this entry name a place by itself" handed in: the one
/// rule for how a Windows `PATH` is read, shared with `tenawa-setup`. The product asks
/// [`is_windows_absolute`]; the setup library asks it too, and only on a computer that is not
/// Windows also takes the full paths of that computer, so that its tests can use real folders.
pub fn find_on_path_by(
    env: &BTreeMap<String, String>,
    program: &str,
    is_full_path: impl Fn(&str) -> bool,
    is_file: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    first_on_path(env, &[program.to_string()], is_full_path, is_file)
}

/// The engine's program of Windows where the service and setup both look for it (decision 0121): first on the
/// `PATH`, by the rules of [`find_on_path`], and only when it is not there, in the folder the engine's
/// installer installs into below `LOCALAPPDATA` ([`tenawa_core::engine::windows_install_dir`]). The one
/// search, so that setup never places an engine the service would not find, nor over one it would. The
/// folder counts only when `LOCALAPPDATA` names a place by itself.
pub fn find_windows_engine(
    env: &BTreeMap<String, String>,
    is_full_path: impl Fn(&str) -> bool,
    is_file: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    find_on_path_by(env, WINDOWS_PROGRAM, &is_full_path, &is_file)
        .or_else(|| official_windows_engine(env, is_full_path, is_file))
}

/// The engine's program in the folder of the engine's installer, when it is there ([`find_windows_engine`]).
pub fn official_windows_engine(
    env: &BTreeMap<String, String>,
    is_full_path: impl Fn(&str) -> bool,
    is_file: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let local =
        env.iter().find(|(name, _)| name.eq_ignore_ascii_case("LOCALAPPDATA")).map(|(_, value)| value)?;
    if !is_full_path(local) {
        return None;
    }
    let program = tenawa_core::engine::windows_install_dir(Path::new(local)).join(WINDOWS_PROGRAM);
    is_file(&program).then_some(program)
}

/// The first of `names` that is a file, folder of the `PATH` by folder: every name is asked for in
/// one folder before the next folder is looked at, as Windows itself does.
fn first_on_path(
    env: &BTreeMap<String, String>,
    names: &[String],
    is_full_path: impl Fn(&str) -> bool,
    is_file: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let folders = env.get(path_name(env)?)?;
    path_entries(folders)
        .into_iter()
        .filter(|entry| is_full_path(entry))
        .flat_map(|entry| {
            let divider = if entry.ends_with(['\\', '/']) { "" } else { "\\" };
            names.iter().map(move |name| PathBuf::from(format!("{entry}{divider}{name}")))
        })
        .find(|candidate| is_file(candidate))
}

/// A file of a program on Windows, by what runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgramFile {
    /// `.exe` or `.com`: Windows runs the file itself.
    Native(PathBuf),
    /// `.cmd` or `.bat`: the command prompt reads the file and, with it, the arguments.
    Batch(PathBuf),
}

/// Why no file of a program was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoProgram {
    /// No such file: not in any folder of the `PATH`, or not at the full path named.
    NotFound,
    /// Named with a folder, but not by a full path: which folder it is relative to is not decided.
    NotFullPath,
}

/// The endings tried for a name that has none of them, in Windows' own order.
const TRIED_ENDINGS: [&str; 3] = [".exe", ".cmd", ".bat"];

/// Whether `name` ends with `ending`, whatever the case of its letters.
fn ends_in(name: &str, ending: &str) -> bool {
    name.len() > ending.len()
        && name.as_bytes()[name.len() - ending.len()..].eq_ignore_ascii_case(ending.as_bytes())
}

/// Which file `program` is by the rules of Windows: the file the engine is handed by its full path.
///
/// A bare name is looked for in the folders of the `PATH` of `env` ([`find_on_path`]'s rules: the
/// current folder is never looked at), in each folder as `.exe`, then `.cmd`, then `.bat`. A name
/// with a folder must be a full path. A name that ends in `.exe`, `.com`, `.cmd` or `.bat` is asked
/// for as it is; any other gets the three endings, and the file without one of them is never taken
/// (a package manager puts a shell script of that bare name next to the `.cmd`).
///
/// A pure function: whether a file is there is the question `is_file` answers.
pub fn find_program(
    env: &BTreeMap<String, String>,
    program: &str,
    is_file: impl Fn(&Path) -> bool,
) -> Result<ProgramFile, NoProgram> {
    let ready = [".exe", ".com", ".cmd", ".bat"].iter().any(|ending| ends_in(program, ending));
    let names: Vec<String> = if ready {
        vec![program.to_string()]
    } else {
        TRIED_ENDINGS.iter().map(|ending| format!("{program}{ending}")).collect()
    };
    let found = match program_kind_by(System::Windows, program) {
        ProgramKind::WithFolder if !is_windows_absolute(program) => return Err(NoProgram::NotFullPath),
        ProgramKind::WithFolder => names.iter().map(PathBuf::from).find(|path| is_file(path)),
        _ => first_on_path(env, &names, is_windows_absolute, is_file),
    };
    let path = found.ok_or(NoProgram::NotFound)?;
    let name = path.to_string_lossy();
    let batch = ends_in(&name, ".cmd") || ends_in(&name, ".bat");
    Ok(if batch { ProgramFile::Batch(path) } else { ProgramFile::Native(path) })
}

/// The entries of a `PATH` value, split as Windows does: at each `;` outside a quoted stretch. The quotes
/// stay in the entry (an entry that has one is not looked in: [`is_windows_absolute`]).
fn path_entries(value: &str) -> Vec<&str> {
    let mut entries = Vec::new();
    let (mut start, mut quoted) = (0, false);
    for (at, character) in value.char_indices() {
        match character {
            '"' => quoted = !quoted,
            ';' if !quoted => {
                entries.push(&value[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    entries.push(&value[start..]);
    entries
}

/// Whether an entry of `PATH` plainly names a place whatever the current folder and drive are.
pub fn is_windows_absolute(entry: &str) -> bool {
    fn drive_absolute(text: &str) -> bool {
        let bytes = text.as_bytes();
        bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/')
    }
    if entry.contains('"') {
        return false;
    }
    if let Some(rest) = entry.strip_prefix(r"\\?\") {
        return drive_absolute(rest) || rest.get(..4).is_some_and(|head| head.eq_ignore_ascii_case(r"UNC\"));
    }
    if let Some(rest) = entry.strip_prefix(r"\\") {
        // `\\server\share`: a name for the server and one for the share (`\\.\` and the like are devices).
        let mut names = rest.split('\\');
        return names.next().is_some_and(|server| !server.is_empty() && server != "." && server != "?")
            && names.next().is_some_and(|share| !share.is_empty());
    }
    drive_absolute(entry)
}

/// The engine socket, by the engine's own rule: `$HC_SOCKET`, else
/// `$XDG_RUNTIME_DIR/herdr-core/<session>.sock`, else
/// `${XDG_STATE_HOME:-$HOME/.local/state}/herdr-core/<session>/<session>.sock`,
/// where `<session>` is `$HC_SESSION` or `default`. Empty values count as
/// unset. `None` when none of these is known.
///
/// On Linux the engine also uses `/run/user/<uid>` when `XDG_RUNTIME_DIR` is
/// not set. This function stays a pure function of the lookup: wrap the
/// lookup with [`with_runtime_dir`] to take that into account.
pub fn socket_path_from(env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if cfg!(windows) {
        return Some(windows_socket_path_from(env));
    }
    let get = |key: &str| env(key).filter(|value| !value.is_empty());
    if let Some(socket) = get("HC_SOCKET") {
        return Some(PathBuf::from(socket));
    }
    let session = get("HC_SESSION").unwrap_or_else(|| DEFAULT_SESSION.to_string());
    let file = format!("{session}.sock");
    if let Some(runtime) = get(RUNTIME_DIR_KEY) {
        return Some(PathBuf::from(runtime).join(ENGINE_DIR).join(file));
    }
    let state = get("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| get("HOME").map(|home| PathBuf::from(home).join(".local").join("state")))?;
    Some(state.join(ENGINE_DIR).join(&session).join(file))
}

/// What stands for the engine's socket on Windows (decision 0100): `HC_SOCKET`
/// when it is set (a pipe name, seen honoured by the engine), otherwise the
/// path that means "look for the pipe `herdr-core-<anything>-<session>.sock`
/// of this session" (`HC_SESSION` or `default`). The pipe's name is never
/// computed (the engine drops characters of the account's name), and nothing
/// of the environment but these two variables matters. Used by
/// [`socket_path_from`] on Windows; a pure function, so it is tested everywhere.
pub fn windows_socket_path_from(env: impl Fn(&str) -> Option<String>) -> PathBuf {
    let get = |key: &str| env(key).filter(|value| !value.is_empty());
    if let Some(socket) = get("HC_SOCKET") {
        return PathBuf::from(socket);
    }
    let session = get("HC_SESSION").unwrap_or_else(|| DEFAULT_SESSION.to_string());
    PathBuf::from(crate::pipe_trust::session_pipe_path(&session))
}

/// The runtime folder the engine uses when `XDG_RUNTIME_DIR` is not set, or
/// `None` where it would use its state folder instead.
///
/// The engine's documented rule: "On Unix, sockets live under
/// `$XDG_RUNTIME_DIR/herdr-core/` when set. Otherwise core uses
/// `/run/user/<uid>/herdr-core/` if that runtime directory exists, then falls
/// back to the session's state directory." So this answers `/run/user/<uid>`
/// when that folder exists, and nothing otherwise (always nothing on macOS,
/// which has no such folder).
///
/// This is the one function here that looks at the computer itself. `root`
/// is the filesystem root, `/` outside tests: the user id is the owner of
/// `<root>/proc/self` (this process, as Linux shows it), and the folder
/// probed is `<root>/run/user/<uid>`. An entry point calls it once and hands
/// the answer to [`with_runtime_dir`].
#[cfg(unix)]
pub fn assumed_runtime_dir(root: &Path) -> Option<PathBuf> {
    // `metadata` follows the `/proc/self` link to the process's own folder,
    // which belongs to the process's user (the link itself belongs to root).
    let uid = fs::metadata(root.join("proc").join("self")).ok()?.uid();
    let runtime = root.join("run").join("user").join(uid.to_string());
    runtime.is_dir().then_some(runtime)
}

/// On Windows there is no such folder: the engine's rule there is not known,
/// so nothing is assumed.
#[cfg(windows)]
pub fn assumed_runtime_dir(_root: &Path) -> Option<PathBuf> {
    None
}

/// An environment lookup that answers `XDG_RUNTIME_DIR` with `runtime_dir`
/// when the variable is unset or empty, and is `env` in every other respect.
///
/// Entry points use it so that [`EngineConfig::from_env`] and
/// [`socket_path_from`] find the engine where it really listens:
/// `EngineConfig::from_env(with_runtime_dir(env, assumed_runtime_dir(Path::new("/"))), start)`.
/// With `None` the lookup is unchanged.
pub fn with_runtime_dir<F>(env: F, runtime_dir: Option<PathBuf>) -> impl Fn(&str) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    let assumed = runtime_dir.and_then(|folder| folder.to_str().map(str::to_string));
    move |key| {
        let value = env(key);
        if key == RUNTIME_DIR_KEY && value.as_deref().is_none_or(str::is_empty) {
            return assumed.clone().or(value);
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The file of `program` on a computer whose search path is `search` and whose files are `files`.
    fn found(search: &str, files: &[&str], program: &str) -> Result<ProgramFile, NoProgram> {
        let env = BTreeMap::from([("Path".to_string(), search.to_string())]);
        find_program(&env, program, |path| files.iter().any(|file| path.to_str() == Some(file)))
    }

    #[test]
    fn an_earlier_folder_of_the_path_wins_over_a_later_one_whatever_the_ending() {
        let files = [r"C:\a\x.bat", r"C:\b\x.exe", r"C:\b\x.cmd"];
        let first = ProgramFile::Batch(PathBuf::from(r"C:\a\x.bat"));
        assert_eq!(found(r"C:\a;C:\b", &files, "x"), Ok(first));
    }

    #[test]
    fn in_one_folder_an_exe_is_taken_before_a_cmd_and_a_cmd_before_a_bat() {
        let files = [r"C:\a\x.bat", r"C:\a\x.cmd", r"C:\a\x.exe"];
        let native = ProgramFile::Native(PathBuf::from(r"C:\a\x.exe"));
        assert_eq!(found(r"C:\a", &files, "x"), Ok(native));
        let command = ProgramFile::Batch(PathBuf::from(r"C:\a\x.cmd"));
        assert_eq!(found(r"C:\a", &files[..2], "x"), Ok(command));
        let batch = ProgramFile::Batch(PathBuf::from(r"C:\a\x.bat"));
        assert_eq!(found(r"C:\a", &files[..1], "x"), Ok(batch));
        assert_eq!(found(r"C:\a", &[], "x"), Err(NoProgram::NotFound));
    }
    use std::collections::HashMap;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> =
            pairs.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect();
        move |key| map.get(key).cloned()
    }

    #[cfg(unix)]
    fn socket(pairs: &[(&str, &str)]) -> Option<PathBuf> {
        socket_path_from(lookup(pairs))
    }

    #[cfg(unix)]
    #[test]
    fn socket_rule_in_order() {
        let all = [
            ("HC_SOCKET", "/x/explicit.sock"),
            ("XDG_RUNTIME_DIR", "/run/u"),
            ("XDG_STATE_HOME", "/state"),
            ("HOME", "/h"),
            ("HC_SESSION", "work"),
        ];
        assert_eq!(socket(&all), Some(PathBuf::from("/x/explicit.sock")));
        assert_eq!(socket(&all[1..]), Some(PathBuf::from("/run/u/herdr-core/work.sock")));
        assert_eq!(socket(&all[2..]), Some(PathBuf::from("/state/herdr-core/work/work.sock")));
        assert_eq!(socket(&all[3..]), Some(PathBuf::from("/h/.local/state/herdr-core/work/work.sock")));
    }

    #[cfg(unix)]
    #[test]
    fn session_defaults_and_empty_counts_as_unset() {
        assert_eq!(
            socket(&[("HOME", "/h")]),
            Some(PathBuf::from("/h/.local/state/herdr-core/default/default.sock"))
        );
        assert_eq!(
            socket(&[("HC_SOCKET", ""), ("XDG_RUNTIME_DIR", ""), ("HC_SESSION", ""), ("HOME", "/h")]),
            Some(PathBuf::from("/h/.local/state/herdr-core/default/default.sock"))
        );
        assert_eq!(socket(&[]), None);
        assert_eq!(socket(&[("HOME", "")]), None);
    }

    #[cfg(unix)]
    #[test]
    fn defaults_from_an_environment_lookup() {
        let config = EngineConfig::from_env(
            lookup(&[
                ("HOME", "/h"),
                ("SHELL", "/bin/zsh"),
                ("PATH", "/usr/bin"),
                ("HC_SESSION", "work"),
                ("HC_TERMINAL_ID", "t7"),
                ("HC_TERMINAL_SOCKET", "/real/engine.sock"),
                ("SOME_SECRET", "s3cret"),
            ]),
            EngineStart::Own,
        )
        .unwrap();
        assert_eq!(config.socket, PathBuf::from("/h/.local/state/herdr-core/work/work.sock"));
        assert_eq!(config.program, PathBuf::from("hc"));
        assert_eq!(config.login_shell, PathBuf::from("/bin/zsh"));
        assert_eq!(config.start, EngineStart::Own);
        let keys: Vec<&str> = config.env.keys().map(String::as_str).collect();
        // Only the named variables travel: never a terminal identity or anything else.
        assert_eq!(keys, ["HC_SESSION", "HOME", "PATH", "SHELL"]);
    }

    #[cfg(unix)]
    #[test]
    fn login_shell_falls_back_and_unknown_socket_is_none() {
        let config = EngineConfig::from_env(lookup(&[("HOME", "/h")]), EngineStart::External).unwrap();
        assert_eq!(config.login_shell, PathBuf::from("/bin/sh"));
        // An empty value counts as unset here too.
        let config =
            EngineConfig::from_env(lookup(&[("HOME", "/h"), ("SHELL", ""), ("LANG", "")]), EngineStart::Own)
                .unwrap();
        assert_eq!(config.login_shell, PathBuf::from("/bin/sh"));
        assert_eq!(config.env.keys().map(String::as_str).collect::<Vec<_>>(), ["HOME"]);
        assert_eq!(EngineConfig::from_env(lookup(&[("SHELL", "/bin/zsh")]), EngineStart::Own), None);
    }

    /// A scratch folder standing in for the filesystem root; removed on drop.
    #[cfg(unix)]
    struct Root(PathBuf);

    #[cfg(unix)]
    impl Root {
        fn new(name: &str) -> Root {
            let root = std::env::temp_dir().join(format!("tenawa-rt-{}-{name}", std::process::id()));
            fs::create_dir_all(&root).unwrap();
            Root(root)
        }

        /// This process as `/proc/self` shows it: a folder owned by its user.
        fn with_process(self) -> Root {
            fs::create_dir_all(self.0.join("proc").join("self")).unwrap();
            self
        }

        fn uid(&self) -> u32 {
            fs::metadata(&self.0).unwrap().uid()
        }

        fn runtime_dir(&self, uid: u32) -> PathBuf {
            self.0.join("run").join("user").join(uid.to_string())
        }
    }

    #[cfg(unix)]
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_runtime_folder_is_assumed_only_where_the_engine_would_use_it() {
        // The user's runtime folder exists: the engine puts its sockets there.
        let root = Root::new("exists").with_process();
        let uid = root.uid();
        fs::create_dir_all(root.runtime_dir(uid)).unwrap();
        assert_eq!(assumed_runtime_dir(&root.0), Some(root.runtime_dir(uid)));

        // It does not exist: the engine falls back to the state folder.
        let root = Root::new("absent").with_process();
        fs::create_dir_all(root.0.join("run").join("user")).unwrap();
        assert_eq!(assumed_runtime_dir(&root.0), None);

        // Only this user's folder counts, not a neighbour's.
        let root = Root::new("neighbour").with_process();
        fs::create_dir_all(root.runtime_dir(root.uid() + 1)).unwrap();
        assert_eq!(assumed_runtime_dir(&root.0), None);

        // Something of that name that is not a folder is not a runtime folder.
        let root = Root::new("file").with_process();
        fs::create_dir_all(root.0.join("run").join("user")).unwrap();
        fs::write(root.runtime_dir(root.uid()), "").unwrap();
        assert_eq!(assumed_runtime_dir(&root.0), None);

        // The user cannot be told (no /proc/self, as on macOS): nothing is assumed.
        let root = Root::new("nobody");
        fs::create_dir_all(root.runtime_dir(root.uid())).unwrap();
        assert_eq!(assumed_runtime_dir(&root.0), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn nothing_is_assumed_on_macos() {
        assert_eq!(assumed_runtime_dir(Path::new("/")), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_adapter_fills_only_a_missing_runtime_dir() {
        let assumed = || Some(PathBuf::from("/run/user/1000"));
        let base = [("HOME", "/h"), ("HC_SESSION", "work"), ("LANG", "")];
        let get = |pairs: &[(&str, &str)], key: &str| with_runtime_dir(lookup(pairs), assumed())(key);

        // Unset or empty: answered with the assumed folder.
        assert_eq!(get(&base, "XDG_RUNTIME_DIR").as_deref(), Some("/run/user/1000"));
        let empty = [("XDG_RUNTIME_DIR", ""), ("HOME", "/h")];
        assert_eq!(get(&empty, "XDG_RUNTIME_DIR").as_deref(), Some("/run/user/1000"));
        // Set: left alone.
        let set = [("XDG_RUNTIME_DIR", "/custom/run"), ("HOME", "/h")];
        assert_eq!(get(&set, "XDG_RUNTIME_DIR").as_deref(), Some("/custom/run"));
        // Every other variable is answered exactly as before.
        assert_eq!(get(&base, "HOME").as_deref(), Some("/h"));
        assert_eq!(get(&base, "LANG").as_deref(), Some(""));
        assert_eq!(get(&base, "XDG_STATE_HOME"), None);
        // Nothing to assume: the lookup is unchanged.
        assert_eq!(with_runtime_dir(lookup(&base), None)("XDG_RUNTIME_DIR"), None);
        assert_eq!(with_runtime_dir(lookup(&empty), None)("XDG_RUNTIME_DIR").as_deref(), Some(""));
        // A folder that cannot be written as text is not offered.
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let odd = PathBuf::from(std::ffi::OsStr::from_bytes(b"/run/user/\xff"));
            assert_eq!(with_runtime_dir(lookup(&base), Some(odd))("XDG_RUNTIME_DIR"), None);
        }

        // The socket then is where the engine listens, and HC_SOCKET still wins.
        assert_eq!(
            socket_path_from(with_runtime_dir(lookup(&base), assumed())),
            Some(PathBuf::from("/run/user/1000/herdr-core/work.sock"))
        );
        assert_eq!(
            socket_path_from(with_runtime_dir(lookup(&set), assumed())),
            Some(PathBuf::from("/custom/run/herdr-core/default.sock"))
        );
        let explicit = [("HC_SOCKET", "/x/explicit.sock"), ("HOME", "/h")];
        assert_eq!(
            socket_path_from(with_runtime_dir(lookup(&explicit), assumed())),
            Some(PathBuf::from("/x/explicit.sock"))
        );
        // The same lookup gives the whole configuration, start environment included.
        let config =
            EngineConfig::from_env(with_runtime_dir(lookup(&base), assumed()), EngineStart::Own).unwrap();
        assert_eq!(config.socket, PathBuf::from("/run/user/1000/herdr-core/work.sock"));
        assert_eq!(config.env.get("XDG_RUNTIME_DIR").map(String::as_str), Some("/run/user/1000"));
    }

    #[test]
    fn on_windows_the_socket_is_a_pipe_name_or_a_look_for_the_session() {
        let path = |pairs: &[(&str, &str)]| windows_socket_path_from(lookup(pairs));
        assert_eq!(
            path(&[("HC_SOCKET", r"\\.\pipe\tnw-probe-hcsock"), ("HC_SESSION", "work")]),
            PathBuf::from(r"\\.\pipe\tnw-probe-hcsock")
        );
        assert_eq!(path(&[("HC_SESSION", "work")]), PathBuf::from(r"\\.\pipe\herdr-core-*-work.sock"));
        assert_eq!(path(&[]), PathBuf::from(r"\\.\pipe\herdr-core-*-default.sock"));
        // Empty counts as unset, and HOME, the runtime folder and the state folder do not matter.
        assert_eq!(
            path(&[("HC_SOCKET", ""), ("HC_SESSION", ""), ("HOME", "/h"), ("XDG_RUNTIME_DIR", "/run/u")]),
            PathBuf::from(r"\\.\pipe\herdr-core-*-default.sock")
        );
    }

    #[cfg(windows)]
    #[test]
    fn on_windows_the_configuration_needs_no_home() {
        let config =
            EngineConfig::from_env(lookup(&[("HC_SESSION", "tw1a2b3c4d")]), EngineStart::External).unwrap();
        assert_eq!(config.socket, PathBuf::from(r"\\.\pipe\herdr-core-*-tw1a2b3c4d.sock"));
    }

    // ---- the engine program and its environment on Windows (pure, so they run everywhere)

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect()
    }

    /// A `PATH` value of Windows listing `entries`.
    fn path_of(entries: &[&str]) -> String {
        entries.join(";")
    }

    /// The program is there in exactly these files (whole paths, as `find_on_path` builds them).
    fn files<'a>(there: &'a [&'a str]) -> impl Fn(&Path) -> bool + 'a {
        move |file: &Path| there.iter().any(|known| file == Path::new(known))
    }

    #[test]
    fn the_program_is_found_when_the_variable_is_named_path_in_any_case() {
        let value = path_of(&[r"C:\elsewhere", r"C:\tools\engine"]);
        let is_file = files(&[r"C:\tools\engine\herdr-core.exe"]);
        for name in ["PATH", "Path", "path", "pAtH"] {
            let env = map(&[(name, &value), ("OTHER", "x")]);
            assert_eq!(
                find_on_path(&env, "herdr-core.exe", &is_file),
                Some(PathBuf::from(r"C:\tools\engine\herdr-core.exe")),
                "{name}"
            );
        }
    }

    #[test]
    fn relative_and_empty_entries_are_skipped() {
        let skipped = ["", ".", "..", "bin", r"tools\bin", "bin/x"];
        // Every file is "there" except the bare name (which stands for the current folder, see the next test): only
        // the rule about the entries keeps the relative ones out.
        let is_file = |file: &Path| file != Path::new("herdr-core.exe");
        let only_those = path_of(&skipped);
        assert_eq!(find_on_path(&map(&[("PATH", &only_those)]), "herdr-core.exe", is_file), None);
        // An absolute entry after them is still found: the skipped ones do not end the search.
        let mut entries = skipped.to_vec();
        entries.push(r"C:\tools");
        assert_eq!(
            find_on_path(&map(&[("PATH", &path_of(&entries))]), "herdr-core.exe", is_file),
            Some(PathBuf::from(r"C:\tools\herdr-core.exe"))
        );
    }

    #[test]
    fn an_entry_that_is_relative_to_a_drive_or_to_the_root_or_in_quotes_is_not_a_folder_to_look_in() {
        // Every file is there: only the shape of the entry decides. (`C:bin` is the folder `bin` of the current
        // folder of the drive C, `\foo` is `foo` at the root of the current drive, and an entry in quotes is not plainly a
        // place.)
        let is_file = |_: &Path| true;
        for entry in [
            "C:bin",
            "C:",
            r"\foo",
            r"\",
            "/foo",
            r#""C:\tools""#,
            r#""C:\tools"#,
            r#"C:\to"ols"#,
            r"%SystemRoot%\system32",
            r"\\.\pipe",
            r"\\server",
            r"\\",
        ] {
            let env = map(&[("PATH", entry)]);
            assert_eq!(find_on_path(&env, "herdr-core.exe", is_file), None, "{entry}");
        }
        // What is absolute is found, in each of its forms.
        for (entry, expected) in [
            (r"C:\tools", r"C:\tools\herdr-core.exe"),
            ("c:/tools", r"c:/tools\herdr-core.exe"),
            (r"C:\tools\", r"C:\tools\herdr-core.exe"),
            (r"D:\", r"D:\herdr-core.exe"),
            (r"\\?\C:\tools", r"\\?\C:\tools\herdr-core.exe"),
            (r"\\server\share\tools", r"\\server\share\tools\herdr-core.exe"),
        ] {
            let env = map(&[("PATH", entry)]);
            assert_eq!(
                find_on_path(&env, "herdr-core.exe", is_file),
                Some(PathBuf::from(expected)),
                "{entry}"
            );
        }
        // A `;` inside quotes does not separate: the stretch is one entry, which has a quote, so it is skipped
        // (the folder that stands between the `;` is not looked in); the entry after it is found.
        let env = map(&[("PATH", r#""x;C:\inquotes;y""#)]);
        assert_eq!(find_on_path(&env, "herdr-core.exe", is_file), None);
        let env = map(&[("PATH", r#""C:\a;C:\b";C:\c"#)]);
        assert_eq!(
            find_on_path(&env, "herdr-core.exe", is_file),
            Some(PathBuf::from(r"C:\c\herdr-core.exe"))
        );
    }

    #[test]
    fn a_folder_that_is_named_like_the_program_is_not_the_program() {
        // `C:\x\herdr-core.exe` is a folder here (it is on the PATH as an entry): the program is looked for inside
        // it, and the entry itself is never asked about.
        let asked = std::cell::RefCell::new(Vec::new());
        let is_file = |file: &Path| {
            asked.borrow_mut().push(file.to_path_buf());
            file == Path::new(r"C:\y\herdr-core.exe")
        };
        let env = map(&[("PATH", r"C:\x\herdr-core.exe;C:\y")]);
        assert_eq!(
            find_on_path(&env, "herdr-core.exe", is_file),
            Some(PathBuf::from(r"C:\y\herdr-core.exe"))
        );
        assert_eq!(
            *asked.borrow(),
            [PathBuf::from(r"C:\x\herdr-core.exe\herdr-core.exe"), PathBuf::from(r"C:\y\herdr-core.exe")]
        );
        // With nothing in the other folders the answer is none, not the folder.
        let env = map(&[("PATH", r"C:\x\herdr-core.exe")]);
        assert_eq!(find_on_path(&env, "herdr-core.exe", files(&[r"C:\x\herdr-core.exe"])), None);
    }

    #[test]
    fn the_current_folder_is_never_looked_at() {
        // The bare name is a file (it would be one in the current folder), and no folder of the
        // variable holds the program: the answer is none. With no variable at all, the same.
        let is_file = |file: &Path| file == Path::new("herdr-core.exe");
        assert_eq!(find_on_path(&BTreeMap::new(), "herdr-core.exe", is_file), None);
        assert_eq!(find_on_path(&map(&[("PATH", r"C:\elsewhere")]), "herdr-core.exe", is_file), None);
    }

    #[test]
    fn the_first_folder_that_holds_the_program_wins() {
        let env = map(&[("PATH", r"C:\empty;C:\one;C:\two")]);
        let there = files(&[r"C:\one\herdr-core.exe", r"C:\two\herdr-core.exe"]);
        assert_eq!(
            find_on_path(&env, "herdr-core.exe", there),
            Some(PathBuf::from(r"C:\one\herdr-core.exe"))
        );
    }

    #[test]
    fn no_folder_with_the_program_is_none() {
        let env = map(&[("PATH", r"C:\one;C:\two")]);
        assert_eq!(find_on_path(&env, "herdr-core.exe", |_| false), None);
    }

    #[test]
    fn the_variable_that_is_searched_is_the_one_the_engine_gets() {
        // Two spellings, which only a hand-built environment has: the first in the order of the map is read, and the
        // engine's environment keeps that one and not the other, so that the two agree whichever is asked.
        let whole =
            map(&[("Path", r"C:\second"), ("PATH", r"C:\first"), ("path", r"C:\third"), ("HOME", "h")]);
        let there =
            files(&[r"C:\first\herdr-core.exe", r"C:\second\herdr-core.exe", r"C:\third\herdr-core.exe"]);
        let found = find_on_path(&whole, "herdr-core.exe", &there);
        assert_eq!(found, Some(PathBuf::from(r"C:\first\herdr-core.exe")));
        let engine = environment_for_the_engine(&whole);
        assert_eq!(engine, map(&[("PATH", r"C:\first"), ("HOME", "h")]));
        assert_eq!(find_on_path(&engine, "herdr-core.exe", &there), found);
        // Whatever the spelling, one is kept and it is the one that is read.
        for name in ["Path", "path", "pAtH"] {
            let whole = map(&[(name, r"C:\only"), ("OTHER", "o")]);
            assert_eq!(environment_for_the_engine(&whole), whole, "{name}");
        }
    }

    #[test]
    fn the_debug_of_the_configuration_never_prints_a_value_of_the_environment() {
        let whole = map(&[
            ("HC_SESSION", "work"),
            ("API_TOKEN", "value-that-must-not-show-1"),
            ("Path", r"C:\value-that-must-not-show-2"),
            ("TENAWA_X", "value-that-must-not-show-3"),
        ]);
        for config in [
            EngineConfig::for_windows(&whole, EngineStart::Own),
            EngineConfig::from_env(
                |key| match key {
                    "HOME" => Some("/home/h".to_string()),
                    "SSH_AUTH_SOCK" => Some("value-that-must-not-show-4".to_string()),
                    other => whole.get(other).cloned(),
                },
                EngineStart::Own,
            )
            .unwrap(),
        ] {
            assert!(!config.env.is_empty());
            for shown in [format!("{config:?}"), format!("{config:#?}"), format!("{:?}", Some(&config))] {
                assert!(!shown.contains("must-not-show"), "{shown}");
                assert!(shown.contains("EngineConfig") && shown.contains("env_names"), "{shown}");
            }
        }
        // The names are said (they are no secret), and the other fields are as they were.
        let shown = format!("{:?}", EngineConfig::for_windows(&whole, EngineStart::External));
        assert!(shown.contains("API_TOKEN") && shown.contains("External"), "{shown}");
    }

    #[test]
    fn the_engine_gets_the_environment_less_what_is_tenawas_and_a_terminals() {
        let whole = map(&[
            ("tenawa_x", "1"),
            ("TENAWA_CONFIG_DIR", "2"),
            ("Tenawa_Data_Dir", "3"),
            ("Hc_Terminal_y", "4"),
            ("HC_TERMINAL_ID", "5"),
            ("hc_terminal_socket", "6"),
        ]);
        assert_eq!(environment_for_the_engine(&whole), BTreeMap::new());
    }

    #[test]
    fn everything_else_of_the_environment_goes_to_the_engine_as_it_is() {
        let kept = map(&[
            ("Path", r"C:\Windows"),
            ("SystemRoot", r"C:\Windows"),
            ("HC_SESSION", "work"),
            ("HC_SOCKET", r"\\.\pipe\x"),
            ("HC_TERMINALS", "a name that only starts like one of them"),
            ("TENAWA", "no underscore"),
            ("MY_TENAWA_X", "inside, not at the start"),
            ("APPDATA", "a"),
            ("EMPTY", ""),
            ("ünï", "not ascii"),
        ]);
        assert_eq!(environment_for_the_engine(&kept), kept);
    }

    #[test]
    fn the_configuration_on_windows_names_the_pipe_and_hands_the_engine_its_environment() {
        let whole = map(&[
            ("Path", r"C:\tools"),
            ("HC_SESSION", "work"),
            ("TENAWA_DATA_DIR", r"C:\data"),
            ("HC_TERMINAL_ID", "t1"),
        ]);
        let config = EngineConfig::for_windows(&whole, EngineStart::Own);
        assert_eq!(config.socket, PathBuf::from(r"\\.\pipe\herdr-core-*-work.sock"));
        assert_eq!(config.program, PathBuf::from("herdr-core.exe"));
        assert_eq!(config.start, EngineStart::Own);
        // The environment is the one the function makes (what it drops is tested above), and not the whole one.
        assert_eq!(config.env, environment_for_the_engine(&whole));
        assert_ne!(config.env, whole);
        assert_eq!(config.env.get("Path").map(String::as_str), Some(r"C:\tools"));
        // A named pipe wins, and nothing is looked up in the environment of the process: the only
        // variables read are the two that name the pipe.
        let named = map(&[("HC_SOCKET", r"\\.\pipe\mine"), ("HC_SESSION", "work")]);
        assert_eq!(
            EngineConfig::for_windows(&named, EngineStart::External).socket,
            PathBuf::from(r"\\.\pipe\mine")
        );
        assert_eq!(
            EngineConfig::for_windows(&BTreeMap::new(), EngineStart::External).socket,
            PathBuf::from(r"\\.\pipe\herdr-core-*-default.sock")
        );
    }

    #[test]
    fn setting_words() {
        assert_eq!(EngineStart::parse("self"), Some(EngineStart::Own));
        assert_eq!(EngineStart::parse("external"), Some(EngineStart::External));
        assert_eq!(EngineStart::parse("auto"), None);
        for start in [EngineStart::Own, EngineStart::External] {
            assert_eq!(EngineStart::parse(start.as_str()), Some(start));
            assert_eq!(serde_json::to_value(start).unwrap(), serde_json::json!(start.as_str()));
        }
    }
}

/// The one search of the service and of setup for the engine of Windows (decision 0121). Its own module, run on
/// every operating system.
#[cfg(test)]
mod windows_engine_search {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(name, value)| ((*name).to_string(), (*value).to_string())).collect()
    }

    fn full(entry: &str) -> bool {
        is_windows_absolute(entry) || entry.starts_with('/')
    }

    #[test]
    fn the_path_comes_first_and_the_installers_folder_only_after_it() {
        let official = tenawa_core::engine::windows_install_dir(Path::new("/local")).join("herdr-core.exe");
        let on_path = PathBuf::from("/tools/herdr-core.exe");
        let both = env(&[("Path", "/tools/"), ("LocalAppData", "/local")]);
        let either = |file: &Path| file == on_path || file == official;
        assert_eq!(find_windows_engine(&both, full, either), Some(on_path.clone()));
        let only_the_folder = |file: &Path| file == official;
        assert_eq!(find_windows_engine(&both, full, only_the_folder), Some(official.clone()));
        assert_eq!(find_windows_engine(&both, full, |_| false), None);
        assert_eq!(find_windows_engine(&env(&[("PATH", "/tools/")]), full, only_the_folder), None);
    }

    #[test]
    fn a_folder_of_the_application_data_that_is_not_a_full_path_is_not_looked_in() {
        for value in ["", "local", r"C:local", r"\local"] {
            let with = env(&[("LOCALAPPDATA", value)]);
            assert_eq!(official_windows_engine(&with, is_windows_absolute, |_| true), None, "{value:?}");
        }
        assert!(
            official_windows_engine(&env(&[("LOCALAPPDATA", r"C:\Data")]), is_windows_absolute, |_| true)
                .is_some()
        );
    }
}
