//! The computer setup works on, as explicit values.
//!
//! The entry point reads its process once and fills a [`Place`]; a test
//! fills one with a scratch home, a scratch `PATH` and a fake boundary.
//! Nothing in this crate looks at the process environment, the real home
//! folder or the kind of computer by itself.

use crate::boundary::{Boundary, Call, Ran, RunError, find_program_on};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tenawa_core::names::Dirs;

/// The operating systems tenawa runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    MacOs,
    Linux,
    /// Windows: the program compiles for it, and everything that would
    /// change the computer answers "not supported on Windows yet".
    Windows,
}

/// The processors the engine is built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
}

/// What kind of computer this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Platform {
    pub os: Os,
    pub arch: Arch,
}

impl Platform {
    /// The platform for the words the compiler uses (`std::env::consts::OS`
    /// and `ARCH`). `None` for a computer tenawa does not run on.
    pub fn of(os: &str, arch: &str) -> Option<Platform> {
        let os = match os {
            "macos" => Os::MacOs,
            "linux" => Os::Linux,
            "windows" => Os::Windows,
            _ => return None,
        };
        let arch = match arch {
            "x86_64" => Arch::X86_64,
            "aarch64" => Arch::Aarch64,
            _ => return None,
        };
        // The engine publishes a Windows build for x86_64 only.
        if os == Os::Windows && arch != Arch::X86_64 {
            return None;
        }
        Some(Platform { os, arch })
    }

    /// The name the engine's releases use for this platform's build.
    pub fn engine_target(self) -> &'static str {
        match (self.os, self.arch) {
            (Os::MacOs, Arch::X86_64) => "macos-x86_64",
            (Os::MacOs, Arch::Aarch64) => "macos-aarch64",
            (Os::Linux, Arch::X86_64) => "linux-x86_64",
            (Os::Linux, Arch::Aarch64) => "linux-aarch64",
            (Os::Windows, _) => "windows-x86_64",
        }
    }
}

/// The variables a program started by setup gets from the environment
/// setup itself was given (`HOME` is always the home of the [`Place`]).
/// Who and where the person is, and how the user's own services are
/// reached; nothing else.
pub const CHILD_ENV_KEYS: [&str; 14] = [
    "PATH",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TMPDIR",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
];

/// The variables a program of Windows needs besides those above: without
/// `SystemRoot` it cannot open a socket or find the system's own files, and
/// the rest say where the person's folders are.
const CHILD_ENV_KEYS_WINDOWS: [&str; 14] = [
    "SystemRoot",
    "SystemDrive",
    "windir",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramData",
    "ProgramFiles",
    "USERNAME",
    "USERDOMAIN",
];

/// Everything setup works with. See the module documentation.
pub struct Place<'a> {
    /// The person's home folder. Every file setup writes outside tenawa's
    /// own folders is inside it.
    pub home: PathBuf,
    /// The environment setup was started in. An empty value counts as unset.
    pub env: &'a dyn Fn(&str) -> Option<String>,
    /// tenawa's folders.
    pub dirs: Dirs,
    /// The full path of the `tenawa` program: what the capture line and
    /// the auto-start entry run.
    pub program: PathBuf,
    pub platform: Platform,
    /// The person's user id (the auto-start entry of macOS is loaded for it).
    pub uid: u32,
    /// The folder below which the Herdr app is looked for (`/` in real use).
    pub apps_root: PathBuf,
    pub boundary: &'a dyn Boundary,
}

impl Place<'_> {
    /// One variable of the environment; an empty value counts as unset.
    pub fn var(&self, key: &str) -> Option<String> {
        (self.env)(key).filter(|value| !value.is_empty())
    }

    /// The full path of the program `name`, found through the `PATH` of
    /// this place's environment and nowhere else.
    pub fn find(&self, name: &str) -> Option<PathBuf> {
        find_program_on(self.platform.os, &self.path_value().unwrap_or_default(), name)
    }

    /// The `PATH` of this place. On Windows the name of the variable has no
    /// case (an ordinary computer calls it `Path`): every spelling is asked
    /// for, in the order the engine's finder goes through two that are both
    /// there (upper case first), and the first that is set counts.
    pub(crate) fn path_value(&self) -> Option<String> {
        if self.platform.os != Os::Windows {
            return self.var("PATH");
        }
        (0..16u8).find_map(|lower| {
            let spelling: String = ['P', 'A', 'T', 'H']
                .into_iter()
                .enumerate()
                .map(|(at, letter)| if lower & (8 >> at) == 0 { letter } else { letter.to_ascii_lowercase() })
                .collect();
            self.var(&spelling)
        })
    }

    /// The environment of a program setup starts.
    pub fn child_env(&self) -> BTreeMap<String, String> {
        let mut env: BTreeMap<String, String> =
            CHILD_ENV_KEYS.iter().filter_map(|key| Some(((*key).to_string(), self.var(key)?))).collect();
        env.insert("HOME".to_string(), self.home.display().to_string());
        if self.platform.os == Os::Windows {
            if let Some(path) = self.path_value() {
                env.insert("PATH".to_string(), path);
            }
            for key in CHILD_ENV_KEYS_WINDOWS {
                if let Some(value) = self.var(key).or_else(|| self.var(&key.to_ascii_uppercase())) {
                    env.insert(key.to_string(), value);
                }
            }
        }
        env
    }

    /// Run `program` (a full path) with these arguments.
    pub fn run(&self, program: &Path, args: &[&str], limit: Duration) -> Result<Ran, RunError> {
        self.run_with(program, args, &[], limit)
    }

    /// Run `program` with these arguments and these variables added to
    /// its environment.
    pub fn run_with(
        &self,
        program: &Path,
        args: &[&str],
        more_env: &[(&str, String)],
        limit: Duration,
    ) -> Result<Ran, RunError> {
        let mut env = self.child_env();
        env.extend(more_env.iter().map(|(key, value)| ((*key).to_string(), value.clone())));
        self.boundary.run(&Call {
            program: program.to_path_buf(),
            args: args.iter().map(|word| (*word).to_string()).collect(),
            env,
            limit,
            dir: None,
            own_group: false,
        })
    }

    /// Run `program` with these arguments from the folder `dir`, as a
    /// process group of its own: when the limit is reached, it is ended
    /// together with everything it started.
    pub fn run_apart(
        &self,
        program: &Path,
        args: &[&str],
        dir: &Path,
        limit: Duration,
    ) -> Result<Ran, RunError> {
        self.boundary.run(&Call {
            program: program.to_path_buf(),
            args: args.iter().map(|word| (*word).to_string()).collect(),
            env: self.child_env(),
            limit,
            dir: Some(dir.to_path_buf()),
            own_group: true,
        })
    }

    /// A path as it is shown to a person: `~/...` when it is inside the home.
    pub fn shown(&self, path: &Path) -> String {
        match path.strip_prefix(&self.home) {
            Ok(inside) if !inside.as_os_str().is_empty() => format!("~/{}", inside.display()),
            _ => path.display().to_string(),
        }
    }
}
