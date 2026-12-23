//! Folder inputs: `~/…`, full paths, and whether a folder is there.

use crate::input::invalid;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use tenawa_core::{ErrorCode, System, ToolError, ToolResult};

/// The longest folder an input may carry, in characters.
pub(crate) const MAX_FOLDER_CHARS: usize = 4096;

/// Whether `name` is one folder name by the rules of Windows: no separator of
/// either kind and no `:` (a drive or a stream), not a name of a device
/// whatever its case and ending, and not ending in a dot or a space (which the
/// file system drops).
pub(crate) fn windows_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ').to_ascii_uppercase();
    let numbered = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")).is_some_and(|number| {
        let mut characters = number.chars();
        matches!((characters.next(), characters.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
    });
    let device = numbered || matches!(stem.as_str(), "NUL" | "CON" | "PRN" | "AUX" | "CONIN$" | "CONOUT$");
    !name.is_empty() && !name.contains(['\\', '/', ':']) && !name.ends_with(['.', ' ']) && !device
}

/// Whether `folder`, built from `root` and `name`, is the folder of that name
/// directly inside `root`.
pub(crate) fn directly_under(root: &Path, folder: &Path, name: &str) -> bool {
    folder.parent() == Some(root) && folder.file_name() == Some(OsStr::new(name))
}

/// Why a folder that a caller named is not looked at, on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotLookedAt {
    /// It starts with two separators: a share of another computer, or a path
    /// that goes round the usual reading (`\\?\`, `\\.\`).
    TwoSeparators,
    /// It is not a path from a drive letter and its root, nor `~/`.
    NoDrive,
}

/// Which folder texts of a caller are not looked at, by the rules of `system`
/// (none on macOS and Linux). On Windows looking at a share of another computer
/// makes it sign in to that computer with the account's credentials: only a
/// drive letter with `:\` or `:/`, `~` and `~/` are taken. A pure function:
/// nothing is asked of the file system.
fn not_looked_at(system: System, text: &str) -> Option<NotLookedAt> {
    if system == System::Unix {
        return None;
    }
    let two_separators = |text: &str| matches!(text.as_bytes(), [b'\\' | b'/', b'\\' | b'/', ..]);
    if text == "~" {
        return None;
    }
    if let Some(rest) = text.strip_prefix("~/") {
        return two_separators(rest).then_some(NotLookedAt::TwoSeparators);
    }
    if two_separators(text) {
        return Some(NotLookedAt::TwoSeparators);
    }
    let from_a_drive =
        matches!(text.as_bytes(), [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic());
    (!from_a_drive).then_some(NotLookedAt::NoDrive)
}

/// The home folder of this computer, when the entry point passed it in, and
/// the rules by which what follows `~/` is read.
#[derive(Debug, Clone)]
pub(crate) struct Home {
    folder: Option<PathBuf>,
    system: System,
}

impl Home {
    pub(crate) fn unknown() -> Home {
        Home { folder: None, system: System::Unix }
    }

    pub(crate) fn known(home: PathBuf) -> Home {
        Home { folder: Some(home), system: System::Unix }
    }

    /// The same, read by the rules of `system`.
    pub(crate) fn by(self, system: System) -> Home {
        Home { system, ..self }
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        self.folder.as_deref()
    }

    /// The full path a caller's input `key` names with `text`: a full path as it
    /// is, `~` and `~/…` inside the home folder. Anything else (a relative
    /// path, `~name`) is `invalid_input`, and so is `~/…` when the home
    /// folder is not known. On Windows some full paths are refused too, before
    /// anything asks the file system about them ([`not_looked_at`]).
    pub(crate) fn resolve(&self, key: &str, text: &str) -> ToolResult<PathBuf> {
        if let Some(why) = not_looked_at(self.system, text) {
            return Err(invalid(match why {
                NotLookedAt::TwoSeparators => format!(
                    "`{key}` starts with two separators: to look at such a path Windows may sign in to another computer with this account's credentials, so it is refused. Give a path from a drive letter (`C:\\…`) or `~/…`."
                ),
                NotLookedAt::NoDrive => format!(
                    "`{key}` must be a full path from a drive letter (`C:\\…` or `C:/…`), or start with `~/`."
                ),
            }));
        }
        self.resolve_own(key, text)
    }

    /// [`Home::resolve`] for a folder that the owner of this computer wrote in
    /// the settings: theirs may be on another computer.
    pub(crate) fn resolve_own(&self, key: &str, text: &str) -> ToolResult<PathBuf> {
        if text.contains('\0') {
            return Err(invalid(format!("`{key}` holds a NUL character, which no folder name can carry.")));
        }
        let inside_home = if text == "~" { Some("") } else { text.strip_prefix("~/") };
        let path = match inside_home {
            Some(rest) => match &self.folder {
                Some(home) if self.system == System::Windows => inside(key, home, rest)?,
                Some(home) => home.join(rest.trim_start_matches('/')),
                None => {
                    return Err(invalid(format!(
                        "`{key}` starts with `~`, but this tenawa was not told the home folder of this computer; give the full path."
                    )));
                }
            },
            None => PathBuf::from(text),
        };
        if !path.is_absolute() {
            return Err(invalid(format!("`{key}` must be a full path, or start with `~/`.")));
        }
        // The same path without doubled or trailing separators.
        Ok(path.components().collect())
    }
}

/// The folder `rest` names inside `home` by the rules of Windows: every step is
/// one folder name, so that nothing names another drive or goes up.
fn inside(key: &str, home: &Path, rest: &str) -> ToolResult<PathBuf> {
    let mut path = home.to_path_buf();
    for step in rest.split(['/', '\\']).filter(|step| !step.is_empty()) {
        let next = path.join(step);
        // The second condition is a second line of defence that no input reaches, kept on
        // purpose: a step that passes `windows_name` has no separator and is not `..`, so
        // the joined path is always directly under.
        if !windows_name(step) || !directly_under(&path, &next, step) {
            return Err(invalid(format!(
                "`{key}`: what follows `~/` must be folder names inside the home folder: no `:`, no `..`, not a device name of Windows, none ending in a dot or a space."
            )));
        }
        path = next;
    }
    Ok(path)
}

/// A path as results and messages show it.
pub(crate) fn shown(path: &Path) -> String {
    path.display().to_string()
}

/// Whether anything is at `path`: a folder, a file, or a link, even one that
/// points nowhere.
pub(crate) fn taken(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// `folder_missing` unless `path` is a folder.
pub(crate) fn must_be_there(path: &Path) -> ToolResult<()> {
    if path.is_dir() {
        return Ok(());
    }
    Err(ToolError::new(ErrorCode::FolderMissing, format!("There is no folder {}.", shown(path))))
}

/// `folder_exists` for something that is already at `path`.
pub(crate) fn already_there(path: &Path) -> ToolError {
    ToolError::new(ErrorCode::FolderExists, format!("{} is already there; nothing was made.", shown(path)))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Unix only: `/home/me` has no drive, so it is not a full path on Windows.
    #[cfg(unix)]
    #[test]
    fn a_tilde_is_the_home_folder() {
        let home = Home::known(PathBuf::from("/home/me"));
        assert_eq!(home.resolve("folder", "~").unwrap(), PathBuf::from("/home/me"));
        assert_eq!(home.resolve("folder", "~/").unwrap(), PathBuf::from("/home/me"));
        assert_eq!(home.resolve("folder", "~/a/b").unwrap(), PathBuf::from("/home/me/a/b"));
        // What follows `~/` stays inside the home folder's text: no second root.
        assert_eq!(home.resolve("folder", "~//etc").unwrap(), PathBuf::from("/home/me/etc"));
        assert_eq!(home.path(), Some(Path::new("/home/me")));
    }

    // Unix only: `/work/app` is not a full path on Windows.
    #[cfg(unix)]
    #[test]
    fn a_full_path_is_taken_as_it_is_without_trailing_separators() {
        for home in [Home::unknown(), Home::known(PathBuf::from("/home/me"))] {
            assert_eq!(home.resolve("folder", "/work/app").unwrap(), PathBuf::from("/work/app"));
            assert_eq!(home.resolve("folder", "/work//app/").unwrap().to_str(), Some("/work/app"));
        }
    }

    #[test]
    fn by_the_rules_of_windows_what_follows_the_tilde_stays_inside_the_home_folder() {
        // The home folder is written the way of the system the test runs on; the steps after
        // `~/` are read by the rules of Windows.
        let home = std::env::temp_dir().join("h");
        let windows = Home::known(home.clone()).by(System::Windows);
        for text in ["~", "~/", "~/a/b", r"~/a\b", "~//a/b"] {
            let expected = if text.len() > 2 { home.join("a").join("b") } else { home.clone() };
            assert_eq!(windows.resolve("folder", text).unwrap(), expected, "{text}");
        }
        for text in ["~/C:\\x", r"~/..\x", "~/a/../../x", "~/NUL", "~/a./b", "~/a /b", "~/C:x"] {
            let error = windows.resolve("folder", text).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput, "{text:?}");
        }
    }

    #[test]
    fn by_the_rules_of_windows_only_a_drive_or_the_home_folder_is_looked_at() {
        use NotLookedAt::{NoDrive, TwoSeparators};
        // Plain texts and the rules as a value: the same result on every system.
        let windows = |text| not_looked_at(System::Windows, text);
        for text in [r"C:\work", "c:/work", "Z:\\", "~", "~/", "~/a", "~//a"] {
            assert_eq!(windows(text), None, "{text:?}");
        }
        for text in [
            r"\\server\share",
            "//server/share",
            r"\/server\share",
            r"/\server\share",
            r"\\?\C:\work",
            r"\\.\pipe\x",
            r"~/\\server\share",
            "~///x",
        ] {
            assert_eq!(windows(text), Some(TwoSeparators), "{text:?}");
            assert_eq!(not_looked_at(System::Unix, text), None, "{text:?}");
        }
        for text in ["", "work", r"\work", "/work", "C:", "C:work", r"1:\x", r"\??\C:\x", "~someone/x"] {
            assert_eq!(windows(text), Some(NoDrive), "{text:?}");
            assert_eq!(not_looked_at(System::Unix, text), None, "{text:?}");
        }
    }

    #[test]
    fn a_port_numbered_with_a_superscript_digit_is_a_device_name_too() {
        for name in ["COM¹", "com²", "COM³", "LPT¹", "lpt²", "LPT³", "COM¹.txt"] {
            assert!(!windows_name(name), "{name:?}");
        }
        // Only those three: other raised digits make ordinary names.
        assert!(windows_name("COM⁴") && windows_name("LPT⁰"));
    }

    #[test]
    fn a_device_name_with_spaces_before_its_extension_is_still_a_device_name() {
        for name in ["NUL .txt", "con  .log", "Aux .tar.gz", "lpt1 .x", "con.", "nul..x"] {
            assert!(!windows_name(name), "{name:?}");
        }
        assert!(windows_name("nul x.txt") && windows_name("con sole"));
    }

    #[test]
    fn only_a_folder_of_that_name_directly_inside_is_directly_under() {
        let root = std::env::temp_dir().join("r");
        assert!(directly_under(&root, &root.join("x"), "x"));
        let (up, deeper) = ("../x", "a/x");
        assert!(!directly_under(&root, &root.join(up), up));
        assert!(!directly_under(&root, &root.join(deeper), deeper));
        // A name that is a path of its own replaces the root.
        let elsewhere = std::env::temp_dir().join("x");
        let name = elsewhere.display().to_string();
        assert!(!directly_under(&root, &root.join(&name), &name));
    }

    #[test]
    fn anything_else_is_refused_by_name() {
        let home = Home::known(PathBuf::from("/home/me"));
        for text in ["work/app", ".", "~someone/x", "", "a\0b", "/a\0b"] {
            let error = home.resolve("root", text).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput, "{text:?}");
            assert!(error.message.contains("`root`"), "{error}");
        }
        let error = Home::unknown().resolve("folder", "~/x").unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message.contains("home folder"), "{error}");
        assert_eq!(Home::unknown().path(), None);
    }
}
