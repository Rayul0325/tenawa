//! The one place that names the program and its folders.
//!
//! Renaming the product is a change to this file only.

use std::path::PathBuf;

/// The program (and binary) name.
pub const PROGRAM: &str = "tenawa";

/// Leaf folder name used under the config and data roots.
pub const DIR_NAME: &str = "tenawa";

/// Overrides the config folder (settings, agent definitions).
pub const ENV_CONFIG_DIR: &str = "TENAWA_CONFIG_DIR";

/// Overrides the data folder (connections, ledgers, marks, keys).
pub const ENV_DATA_DIR: &str = "TENAWA_DATA_DIR";

/// The label of the macOS auto-start entry (a launchd user agent). Its file
/// is `<label>.plist` under `~/Library/LaunchAgents`.
pub const LAUNCHD_LABEL: &str = "tenawa.service";

/// The name of the Linux auto-start entry (a systemd user unit) under
/// `~/.config/systemd/user` (a fixed place, whatever `XDG_CONFIG_HOME` says).
pub const SYSTEMD_UNIT: &str = "tenawa.service";

/// Where tenawa keeps its files on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    /// Settings and user agent definitions.
    pub config: PathBuf,
    /// Everything tenawa stores (owner-only).
    pub data: PathBuf,
}

/// The folder of the person's own agent definition files, inside the config folder (the store
/// checks it and the files in it like the folders it makes, decision 0101).
pub const AGENTS_DIR: &str = "agents";

/// Where Windows keeps the files of one account's programs that stay on the computer.
pub const ENV_LOCAL_APP_DATA: &str = "LOCALAPPDATA";

/// Resolve the folders from an environment lookup.
///
/// Order: the tenawa override, then the XDG variable, then the default of the
/// operating system. On macOS and Linux that is the home folder
/// (`~/.config/tenawa`, `~/.local/share/tenawa`). On Windows it is
/// `%LOCALAPPDATA%\tenawa\config` and `%LOCALAPPDATA%\tenawa\data`, and `HOME` is
/// not read at all (decision 0101; `%APPDATA%` is not used because a company
/// setup can carry it to other computers). Returns `None` when neither an
/// override nor the default's variable is known. Empty values count as unset.
///
/// Libraries take the lookup as a parameter and never read the process
/// environment themselves; only the outermost entry point passes
/// `|k| std::env::var(k).ok()`.
pub fn dirs_from(env: impl Fn(&str) -> Option<String>) -> Option<Dirs> {
    dirs_for(cfg!(windows), env)
}

/// [`dirs_from`] for the rule of one kind of operating system, so that both rules are tested
/// wherever the tests run.
pub fn dirs_for(windows: bool, env: impl Fn(&str) -> Option<String>) -> Option<Dirs> {
    let get = |key: &str| env(key).filter(|v| !v.is_empty());
    let fallback = |unix: &[&str], windows_leaf: &str| -> Option<PathBuf> {
        if windows {
            get(ENV_LOCAL_APP_DATA).map(|base| PathBuf::from(base).join(DIR_NAME).join(windows_leaf))
        } else {
            let home = PathBuf::from(get("HOME")?);
            Some(unix.iter().fold(home, |path, part| path.join(part)).join(DIR_NAME))
        }
    };
    let config = get(ENV_CONFIG_DIR)
        .map(PathBuf::from)
        .or_else(|| get("XDG_CONFIG_HOME").map(|v| PathBuf::from(v).join(DIR_NAME)))
        .or_else(|| fallback(&[".config"], "config"))?;
    let data = get(ENV_DATA_DIR)
        .map(PathBuf::from)
        .or_else(|| get("XDG_DATA_HOME").map(|v| PathBuf::from(v).join(DIR_NAME)))
        .or_else(|| fallback(&[".local", "share"], "data"))?;
    Some(Dirs { config, data })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> =
            pairs.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn home_defaults() {
        let dirs = dirs_for(false, lookup(&[("HOME", "/h")])).unwrap();
        assert_eq!(dirs.config, PathBuf::from("/h/.config/tenawa"));
        assert_eq!(dirs.data, PathBuf::from("/h/.local/share/tenawa"));
    }

    #[test]
    fn xdg_beats_home_and_override_beats_xdg() {
        let dirs = dirs_for(
            false,
            lookup(&[
                ("HOME", "/h"),
                ("XDG_CONFIG_HOME", "/x/c"),
                ("XDG_DATA_HOME", "/x/d"),
                (ENV_DATA_DIR, "/o/data"),
            ]),
        )
        .unwrap();
        assert_eq!(dirs.config, PathBuf::from("/x/c/tenawa"));
        assert_eq!(dirs.data, PathBuf::from("/o/data"));
    }

    #[test]
    fn nothing_known_is_none_and_empty_counts_as_unset() {
        assert_eq!(dirs_for(false, lookup(&[])), None);
        assert_eq!(dirs_for(false, lookup(&[("HOME", "")])), None);
    }

    #[test]
    fn dirs_from_uses_the_rule_of_the_system_the_test_runs_on() {
        // Both variables are there: which of them is read says which rule is wired.
        let both = lookup(&[("HOME", "/h"), (ENV_LOCAL_APP_DATA, "C:/L")]);
        let dirs = dirs_from(both).unwrap();
        if cfg!(windows) {
            assert_eq!(dirs.data, PathBuf::from("C:/L").join("tenawa").join("data"));
            assert_eq!(dirs_from(lookup(&[("HOME", "/h")])), None, "HOME is not read on Windows");
        } else {
            assert_eq!(dirs.data, PathBuf::from("/h/.local/share/tenawa"));
            assert_eq!(dirs_from(lookup(&[(ENV_LOCAL_APP_DATA, "C:/L")])), None, "LOCALAPPDATA is not read");
        }
    }

    #[test]
    fn the_windows_rule_puts_the_folders_under_local_app_data_and_reads_no_home() {
        let windows = |pairs: &[(&str, &str)]| dirs_for(true, lookup(pairs));
        let dirs = windows(&[(ENV_LOCAL_APP_DATA, "C:/L"), ("HOME", "/h")]).unwrap();
        assert_eq!(dirs.config, PathBuf::from("C:/L").join("tenawa").join("config"));
        assert_eq!(dirs.data, PathBuf::from("C:/L").join("tenawa").join("data"));
        // HOME alone names nothing on Windows, and an empty value is no value.
        assert_eq!(windows(&[("HOME", "/h")]), None);
        assert_eq!(windows(&[(ENV_LOCAL_APP_DATA, "")]), None);
        // The override and the XDG variable still come first, as everywhere.
        let dirs = windows(&[
            (ENV_LOCAL_APP_DATA, "C:/L"),
            ("XDG_CONFIG_HOME", "D:/x"),
            (ENV_DATA_DIR, "D:/o/data"),
        ])
        .unwrap();
        assert_eq!(dirs.config, PathBuf::from("D:/x").join("tenawa"));
        assert_eq!(dirs.data, PathBuf::from("D:/o/data"));
        // And on the other systems %LOCALAPPDATA% names nothing.
        assert_eq!(dirs_for(false, lookup(&[(ENV_LOCAL_APP_DATA, "C:/L")])), None);
    }
}
