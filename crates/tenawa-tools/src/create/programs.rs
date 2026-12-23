//! How this computer starts a program (decision 0117): a value the entry point hands to the
//! creating tools, so that the rules of each system are tested on every system.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use tenawa_core::System;
use tenawa_engine::{NoProgram, ProgramFile, find_program};

/// Whether a file is there: what the search asks.
type IsFile = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// How this computer starts a program.
#[derive(Clone)]
pub struct Programs(Kind);

#[derive(Clone)]
enum Kind {
    /// macOS and Linux: a bare name goes through the launcher, which finds it.
    Unix,
    /// Windows: tenawa finds the file itself in the service's search path.
    Windows { search: BTreeMap<String, String>, is_file: IsFile },
}

/// Never the value of a variable.
impl std::fmt::Debug for Programs {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("Programs").field(&self.system()).finish()
    }
}

impl Programs {
    /// The rules of macOS and Linux.
    pub fn unix() -> Programs {
        Programs(Kind::Unix)
    }

    /// The rules of `system`; `env` is the environment of the service, of which only the search
    /// path is kept (and only Windows reads it).
    pub fn of(system: System, env: &BTreeMap<String, String>) -> Programs {
        match system {
            System::Unix => Programs::unix(),
            System::Windows => Programs::windows_with(env, |path: &Path| path.is_file()),
        }
    }

    /// The rules of Windows, asking `is_file` whether a file is there.
    pub fn windows_with(
        env: &BTreeMap<String, String>,
        is_file: impl Fn(&Path) -> bool + Send + Sync + 'static,
    ) -> Programs {
        let search = env
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("PATH"))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        Programs(Kind::Windows { search, is_file: Arc::new(is_file) })
    }

    /// Whose rules these are.
    pub(crate) fn system(&self) -> System {
        match self.0 {
            Kind::Unix => System::Unix,
            Kind::Windows { .. } => System::Windows,
        }
    }

    /// The file `program` is on Windows. `None` on the other systems: there the launcher finds
    /// the program when it is started.
    pub(crate) fn file_of(&self, program: &str) -> Option<Result<ProgramFile, NoProgram>> {
        match &self.0 {
            Kind::Unix => None,
            Kind::Windows { search, is_file } => Some(find_program(search, program, |path| is_file(path))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_service_takes_as_a_program_is_a_file_and_not_a_folder_of_that_name() {
        let base = std::env::temp_dir().join(format!("tenawa-programs-test-{}", std::process::id()));
        let (folder, file) = (base.join("named.exe"), base.join("real.exe"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&file, "x").unwrap();
        let programs = Programs::of(System::Windows, &BTreeMap::new());
        let Kind::Windows { is_file, .. } = &programs.0 else { panic!("not the rules of Windows") };
        let seen = (is_file(&folder), is_file(&file));
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!(seen, (false, true));
    }
}
