//! Folder inputs: `~/…`, full paths, and whether a folder is there.

use crate::input::invalid;
use std::path::{Path, PathBuf};
use tenawa_core::{ErrorCode, ToolError, ToolResult};

/// The longest folder an input may carry, in characters.
pub(crate) const MAX_FOLDER_CHARS: usize = 4096;

/// The home folder of this computer, when the entry point passed it in.
#[derive(Debug, Clone, Default)]
pub(crate) struct Home(Option<PathBuf>);

impl Home {
    pub(crate) fn unknown() -> Home {
        Home(None)
    }

    pub(crate) fn known(home: PathBuf) -> Home {
        Home(Some(home))
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        self.0.as_deref()
    }

    /// The full path the input `key` names with `text`: a full path as it
    /// is, `~` and `~/…` inside the home folder. Anything else (a relative
    /// path, `~name`) is `invalid_input`, and so is `~/…` when the home
    /// folder is not known.
    pub(crate) fn resolve(&self, key: &str, text: &str) -> ToolResult<PathBuf> {
        if text.contains('\0') {
            return Err(invalid(format!("`{key}` holds a NUL character, which no folder name can carry.")));
        }
        let inside_home = if text == "~" { Some("") } else { text.strip_prefix("~/") };
        let path = match inside_home {
            Some(rest) => match &self.0 {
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

    #[test]
    fn a_full_path_is_taken_as_it_is_without_trailing_separators() {
        for home in [Home::unknown(), Home::known(PathBuf::from("/home/me"))] {
            assert_eq!(home.resolve("folder", "/work/app").unwrap(), PathBuf::from("/work/app"));
            assert_eq!(home.resolve("folder", "/work//app/").unwrap().to_str(), Some("/work/app"));
        }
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
