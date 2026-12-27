//! What tenawa knows about the engine (herdr-core) without talking to it:
//! its program name, the versions tenawa supports, and the label keys tenawa
//! reads and writes on engine terminals.
//!
//! The engine is used as-is through its public socket API. Its code is never
//! copied into this repository.

/// The engine's command-line program.
pub const PROGRAM: &str = "hc";

/// The other file name the engine's program goes by: what the `hc` link
/// points at, and so what shows in a launch argument vector.
pub const PROGRAM_BINARY: &str = "herdr-core";

/// The folder under the home where the engine's own installer puts the
/// engine, and where `tenawa setup` puts it when there is none. The one
/// definition: setup installs and looks there, the service starts the engine
/// from there when the login shell does not find `hc`.
pub fn install_dir(home: &std::path::Path) -> std::path::PathBuf {
    home.join(".local").join("bin")
}

/// The folder the engine's installer of Windows installs into (`install.ps1`), below the folder of
/// `%LOCALAPPDATA%`, and where `tenawa setup` puts the engine when there is none (decision 0121). The one
/// definition: setup places and looks there, and the service looks there when `PATH` holds no engine.
pub fn windows_install_dir(local_app_data: &std::path::Path) -> std::path::PathBuf {
    local_app_data.join("Programs").join("herdr-core")
}

/// [`windows_install_dir`] as a person is told about it.
pub const WINDOWS_INSTALL_DIR_SHOWN: &str = r"%LOCALAPPDATA%\Programs\herdr-core";

/// [`install_dir`] as a person is told about it.
pub const INSTALL_DIR_SHOWN: &str = "~/.local/bin";

/// The engine's program files in [`install_dir`], in the order they are
/// looked at: the `hc` link, then the file it points at.
pub const INSTALLED_PROGRAMS: [&str; 2] = [PROGRAM, PROGRAM_BINARY];

/// The engine command that shows another terminal inside the one that runs
/// it (`hc attach <address>`).
pub const ATTACH_COMMAND: &str = "attach";

/// The lowest engine version tenawa works with. Lower means `engine_too_old`.
pub const MIN_VERSION: &str = "0.1.21";

/// The engine version tenawa is tested against and installs when none exists.
pub const TESTED_VERSION: &str = "0.1.21";

/// The SHA-256 of the engine's Windows build of [`TESTED_VERSION`]
/// (`herdr-core-windows-x86_64.zip`, the engine's release list gives the same
/// value). The one place it is written: `cargo run -p xtask -- engine-windows-sha256`
/// prints it, the automatic check reads it there, and a test finds every copy
/// in the workflows and says when one differs. A new engine version changes
/// this value together with [`TESTED_VERSION`].
pub const TESTED_WINDOWS_SHA256: &str = "a8984634c35b58ba82d0aec078d5a5e6004da01d5a25b3daf822ab5e31c7312b";

/// The size in bytes of that same file. It only tells a person how large the download is (the SHA-256 above
/// is what decides); a new engine version changes it together with [`TESTED_VERSION`].
pub const TESTED_WINDOWS_ZIP_BYTES: u64 = 3_862_941;

/// How to upgrade an engine that is too old. tenawa says it, with every
/// `engine_too_old`, and never does it.
pub const UPGRADE_HINT: &str = "Upgrade the engine with `hc update`.";

/// Engine label: how a session came to be (`captured` or `opened`).
/// A session without this label is an `engine` session.
pub const LABEL_ORIGIN: &str = "tenawa.origin";

/// Engine label: `true` when a captured session should outlive its window.
pub const LABEL_KEPT: &str = "tenawa.kept";

/// Engine label shared with the Herdr app: the turn number last answered.
pub const LABEL_SEEN: &str = "herdr.seen";

/// Engine label on a captured session: identifies the process that holds the
/// window attached to it. When that process is gone and the session is not
/// kept, the service ends the session.
pub const LABEL_HOLDER: &str = "tenawa.holder";

/// Engine label that the Herdr app reads: the id of the space (a group of
/// tabs) it shows a terminal in. A terminal that carries it is shown by the
/// app, also when the app did not start it. Its value for what tenawa opens
/// is the product name ([`crate::names::PROGRAM`]), so that the app shows one
/// space of that name.
pub const LABEL_SPACE: &str = "herdr.space";

/// Value of [`LABEL_ORIGIN`] for a window turned into a session by capture.
pub const ORIGIN_CAPTURED: &str = "captured";

/// Value of [`LABEL_ORIGIN`] for a session tenawa opened itself.
pub const ORIGIN_OPENED: &str = "opened";

/// Compare two dotted numeric versions (`0.1.21`). Returns `None` when either
/// is not made of dot-separated numbers (a leading `v` is ignored).
pub fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    fn parts(version: &str) -> Option<Vec<u64>> {
        let trimmed = version.trim().trim_start_matches('v');
        if trimmed.is_empty() {
            return None;
        }
        trimmed.split('.').map(|part| part.parse::<u64>().ok()).collect()
    }
    let (mut left, mut right) = (parts(a)?, parts(b)?);
    let len = left.len().max(right.len());
    left.resize(len, 0);
    right.resize(len, 0);
    Some(left.cmp(&right))
}

/// Whether an engine reporting `version` is new enough. Only the leading
/// dotted numbers of the version count: what follows them (`-rc1`,
/// `+build5`) is not looked at, so `0.2.0-rc1` counts as `0.2.0`. A version
/// that does not begin with such numbers cannot be read and counts as too
/// old.
pub fn version_supported(version: &str) -> bool {
    let trimmed = version.trim().trim_start_matches('v');
    let end = trimmed.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(trimmed.len());
    matches!(
        compare_versions(&trimmed[..end], MIN_VERSION),
        Some(std::cmp::Ordering::Equal | std::cmp::Ordering::Greater)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn the_engine_is_installed_into_dot_local_bin_of_the_home_as_hc_then_herdr_core() {
        assert_eq!(install_dir(std::path::Path::new("/h")), std::path::PathBuf::from("/h/.local/bin"));
        assert_eq!(INSTALL_DIR_SHOWN, "~/.local/bin");
        assert_eq!(INSTALLED_PROGRAMS, ["hc", "herdr-core"]);
    }

    #[test]
    fn versions_compare_numerically() {
        assert_eq!(compare_versions("0.1.21", "0.1.21"), Some(Ordering::Equal));
        assert_eq!(compare_versions("0.1.9", "0.1.21"), Some(Ordering::Less));
        assert_eq!(compare_versions("0.2", "0.1.21"), Some(Ordering::Greater));
        assert_eq!(compare_versions("v1.0.0", "1"), Some(Ordering::Equal));
        assert_eq!(compare_versions("abc", "0.1.21"), None);
        assert_eq!(compare_versions("", "0.1.21"), None);
    }

    #[test]
    fn an_engine_version_with_a_suffix_counts_as_the_version_before_the_suffix() {
        assert!(version_supported("0.2.0-rc1"), "a pre-release of a newer engine is new enough");
        assert!(version_supported("0.1.21-rc1"));
        assert!(version_supported("0.1.22+build.7"));
        assert!(version_supported("v0.1.21 (9f2c1a)"));
        assert!(!version_supported("0.1.20-rc1"), "a suffix does not lift a version that is too low");
        // The numbers come first and are whole: nothing is read out of the middle.
        for unreadable in ["rc1-0.2.0", "0.2.-rc1", "-rc1", "0.2.0.-1"] {
            assert!(!version_supported(unreadable), "{unreadable}");
        }
        // Two versions are still compared as wholes: whoever asks whether a
        // version is exactly another (the release list setup reads) is not
        // told that `0.1.21-rc1` is `0.1.21`.
        assert_eq!(compare_versions("0.1.21-rc1", "0.1.21"), None);
    }

    #[test]
    fn support_boundary() {
        assert!(version_supported(MIN_VERSION));
        assert!(version_supported(TESTED_VERSION));
        assert!(version_supported("0.1.22"));
        assert!(!version_supported("0.1.20"));
        assert!(!version_supported("garbage"));
    }
}
