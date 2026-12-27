//! Windows: whether a new window will find the command that npm put for this program. `npm install -g`
//! writes `tenawa.cmd` into its global folder, and Node.js does not always put that folder on `PATH`
//! (seen 2026-12-27); `tenawa setup` and `tenawa doctor` say so. Only read: tenawa never writes `PATH`.
//!
//! Silence is the answer wherever the truth is not known: another layout than npm's (no `tenawa.cmd`
//! beside `node_modules`: bun, pnpm, a folder of a project), a value that cannot be read or has a
//! variable this process does not know, an entry that may be the folder and cannot be compared, or any
//! folder of the stored `PATH` that holds a `tenawa` (a shim of a version manager, a link).

use crate::boundary::is_full_windows_entry;
use crate::place::{Os, Place};
use crate::run_value::{NAMED, reg};
use std::path::{Component, Path, PathBuf};

/// The environment of the account and of the machine, where their `Path` is stored.
const STORED: [&str; 2] =
    [r"HKCU\Environment", r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment"];
/// What a new command prompt would start for `tenawa`.
const COMMANDS: [&str; 4] = ["tenawa.com", "tenawa.exe", "tenawa.bat", "tenawa.cmd"];

/// The folder npm put the command of this program in, when a new window will not find `tenawa`: it is in
/// neither the stored `PATH` of the account nor that of the machine, and nothing there is a `tenawa`.
/// `None` when it will, or when that cannot be told. `variable` gives the value of a `%NAME%` and must not
/// care about the case of the name, as Windows does not (the machine's `Path` mixes `%SystemRoot%` and
/// `%SYSTEMROOT%`).
pub fn npm_folder_off_path(place: &Place<'_>, variable: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if place.platform.os != Os::Windows {
        return None;
    }
    let folder = npm_folder(&place.program)?;
    let wanted = folder.to_str()?;
    for key in STORED {
        for (entry, expanded) in stored_entries(place, variable, key)? {
            // `reg.exe` writes in the console's code page: an entry with other letters than ASCII may have
            // arrived as something else, and may then be the folder without comparing equal.
            if !wanted.is_ascii() && !entry.is_ascii() {
                return None;
            }
            if comparable(&expanded) == comparable(wanted) || holds_tenawa(&expanded) {
                return None;
            }
        }
    }
    Some(folder)
}

/// The folder of the command as `setup` and `doctor` write it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandFolder {
    /// In a sentence.
    pub named: String,
    /// In what a person types or pastes: no command prompt reads `~`.
    pub typed: String,
}

/// npm's usual folder is `%APPDATA%\npm`, so that the text a person hands on holds no account name. Another
/// folder below the home is shown as folders are elsewhere (`~/...`), and typed below `%USERPROFILE%`.
pub fn command_folder(
    place: &Place<'_>,
    variable: &dyn Fn(&str) -> Option<String>,
    folder: &Path,
) -> CommandFolder {
    let text = comparable(&folder.to_string_lossy());
    let usual = variable("APPDATA").is_some_and(|appdata| text == format!("{}\\npm", comparable(&appdata)));
    if usual {
        let usual = r"%APPDATA%\npm".to_string();
        return CommandFolder { named: usual.clone(), typed: usual };
    }
    let named = place.shown(folder);
    let typed = match folder.strip_prefix(&place.home) {
        Ok(inside) if !inside.as_os_str().is_empty() => format!(r"%USERPROFILE%\{}", inside.display()),
        _ => named.clone(),
    };
    CommandFolder { named, typed }
}

/// npm's global folder: what lies above the first `node_modules` of the program's path, when npm's command
/// for this program stands there.
fn npm_folder(program: &Path) -> Option<PathBuf> {
    let mut folder = PathBuf::new();
    for part in program.components() {
        if let Component::Normal(name) = part
            && name == "node_modules"
        {
            return folder.join("tenawa.cmd").is_file().then_some(folder);
        }
        folder.push(part);
    }
    None
}

/// The entries of the `Path` stored under `key`, each as `reg.exe` showed it and as Windows would read it.
/// `None` when the value cannot be read or one of its variables is not known.
fn stored_entries(
    place: &Place<'_>,
    variable: &dyn Fn(&str) -> Option<String>,
    key: &str,
) -> Option<Vec<(String, String)>> {
    let ran = reg(place, &["query", key, NAMED, "Path"]).ok()?;
    // A value's line: four spaces, name, four spaces, type, four spaces, data.
    let (kind, data) = ran.stdout.lines().find_map(|line| {
        let mut parts = line.strip_prefix("    ")?.splitn(3, "    ");
        let (name, kind) = (parts.next()?, parts.next()?);
        name.eq_ignore_ascii_case("Path").then(|| (kind, parts.next().unwrap_or_default()))
    })?;
    let expands = match kind {
        "REG_EXPAND_SZ" => true,
        "REG_SZ" => false,
        _ => return None,
    };
    data.split(';')
        .map(|entry| entry.trim().trim_matches('"'))
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let expanded = if expands { expand(variable, entry)? } else { entry.to_string() };
            Some((entry.to_string(), expanded))
        })
        .collect()
}

/// `%NAME%` replaced by the variable of this process, as Windows expands a `REG_EXPAND_SZ`. A `%` without
/// its partner stays. `None` for a name this process has no value for.
fn expand(variable: &dyn Fn(&str) -> Option<String>, text: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        out.push_str(before);
        let Some((name, behind)) = after.split_once('%') else {
            out.push('%');
            rest = after;
            break;
        };
        out.push_str(&variable(name)?);
        rest = behind;
    }
    out.push_str(rest);
    Some(out)
}

/// A folder as Windows compares names: no case, one kind of separator, none at the end.
fn comparable(folder: &str) -> String {
    folder.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// Whether a command prompt would find a `tenawa` in this entry. An entry that does not name a place by
/// itself (relative, a network share) is not looked into.
fn holds_tenawa(entry: &str) -> bool {
    is_full_windows_entry(entry) && COMMANDS.iter().any(|name| Path::new(entry).join(name).is_file())
}
