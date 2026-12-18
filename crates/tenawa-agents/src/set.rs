//! The loaded set of definitions: built-in ones plus the valid user files,
//! and the files that were skipped. Also recognition of running programs.

use crate::definition::AgentDefinition;
use crate::live::LiveAgentSet;
use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};

/// The folder, inside the tenawa config folder, that holds user definitions.
pub const USER_DIR_NAME: &str = tenawa_core::names::AGENTS_DIR;

/// The definitions shipped inside the program: `(file name, text)`.
const BUILTIN: [(&str, &str); 22] = [
    ("claude.toml", include_str!("../definitions/claude.toml")),
    ("codex.toml", include_str!("../definitions/codex.toml")),
    ("agy.toml", include_str!("../definitions/agy.toml")),
    ("opencode.toml", include_str!("../definitions/opencode.toml")),
    ("cursor-agent.toml", include_str!("../definitions/cursor-agent.toml")),
    ("grok.toml", include_str!("../definitions/grok.toml")),
    ("devin.toml", include_str!("../definitions/devin.toml")),
    ("gemini.toml", include_str!("../definitions/gemini.toml")),
    ("qwen.toml", include_str!("../definitions/qwen.toml")),
    ("kiro.toml", include_str!("../definitions/kiro.toml")),
    ("copilot.toml", include_str!("../definitions/copilot.toml")),
    ("goose.toml", include_str!("../definitions/goose.toml")),
    ("amp.toml", include_str!("../definitions/amp.toml")),
    ("aider.toml", include_str!("../definitions/aider.toml")),
    ("cline.toml", include_str!("../definitions/cline.toml")),
    ("crush.toml", include_str!("../definitions/crush.toml")),
    ("droid.toml", include_str!("../definitions/droid.toml")),
    ("kilo.toml", include_str!("../definitions/kilo.toml")),
    ("vibe.toml", include_str!("../definitions/vibe.toml")),
    ("auggie.toml", include_str!("../definitions/auggie.toml")),
    ("cn.toml", include_str!("../definitions/cn.toml")),
    ("pi.toml", include_str!("../definitions/pi.toml")),
];

/// Where a definition came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// Shipped inside tenawa.
    BuiltIn,
    /// A file a person added.
    User(PathBuf),
}

/// One usable definition and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedAgent {
    pub definition: AgentDefinition,
    pub source: Source,
}

/// A file (or the folder itself) that was skipped, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedFile {
    pub path: PathBuf,
    /// One line naming what is wrong.
    pub reason: String,
}

/// Every agent definition in use: built-ins first, then user files in file
/// name order. Names are unique.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSet {
    agents: Vec<LoadedAgent>,
    rejected: Vec<RejectedFile>,
}

impl AgentSet {
    /// The built-in definitions only (`claude`, `codex`, `agy`, `opencode`,
    /// `cursor-agent`, `grok`, `devin`, `gemini`, `qwen`, `kiro`, `copilot`, `goose`, `amp`, `aider`, `cline`, `crush`, `droid`, `kilo`, `vibe`, `auggie`, `cn`, `pi`).
    pub fn builtin() -> AgentSet {
        let mut set = AgentSet { agents: Vec::new(), rejected: Vec::new() };
        for (file, text) in BUILTIN {
            match AgentDefinition::from_toml(text) {
                Ok(definition) => set.agents.push(LoadedAgent { definition, source: Source::BuiltIn }),
                // Cannot happen in a released build: a test reads every file.
                Err(error) => set
                    .rejected
                    .push(RejectedFile { path: Path::new("built-in").join(file), reason: error.to_string() }),
            }
        }
        set
    }

    /// The built-in definitions plus every `*.toml` file directly inside
    /// `user_dir` (the `agents` folder of the tenawa config folder; the caller
    /// resolves it). Reads the folder once, synchronously, and writes nothing.
    ///
    /// Never fails: a missing folder means no user definitions; a file that
    /// cannot be used is skipped and listed in [`AgentSet::rejected`] with the
    /// reason, and every other definition still works. Files whose name
    /// starts with `.` or does not end in `.toml` are not definitions. A user
    /// file cannot use the name of a built-in definition, and of two user
    /// files with one name the first in file name order is used.
    pub fn load(user_dir: &Path) -> AgentSet {
        let mut set = AgentSet::builtin();
        let files = match definition_files(user_dir) {
            Ok(files) => files,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return set,
            Err(error) => {
                set.reject(user_dir.to_path_buf(), format!("cannot read the folder: {error}"));
                return set;
            }
        };
        for path in files {
            match set.read_user_file(&path) {
                Ok(definition) => set.agents.push(LoadedAgent { definition, source: Source::User(path) }),
                Err(reason) => set.reject(path, reason),
            }
        }
        set
    }

    /// The definitions of `user_dir` as they are at each use: [`AgentSet::load`]
    /// now, and again whenever a definition file was added, changed or
    /// removed since (see [`LiveAgentSet`]).
    pub fn follow(user_dir: impl Into<PathBuf>) -> LiveAgentSet {
        LiveAgentSet::following(user_dir.into())
    }

    fn read_user_file(&self, path: &Path) -> Result<AgentDefinition, String> {
        let text = fs::read_to_string(path).map_err(|error| format!("cannot read the file: {error}"))?;
        let definition = AgentDefinition::from_toml(&text).map_err(|error| error.to_string())?;
        match self.agents.iter().find(|agent| agent.definition.name == definition.name) {
            None => Ok(definition),
            Some(LoadedAgent { source: Source::BuiltIn, .. }) => Err(format!(
                "`name` is `{}`, a built-in agent; built-in definitions cannot be replaced, choose another name",
                definition.name
            )),
            Some(LoadedAgent { source: Source::User(first), .. }) => Err(format!(
                "`name` is `{}`, which {} already uses",
                definition.name,
                first
                    .file_name()
                    .map_or_else(|| first.display().to_string(), |name| name.to_string_lossy().into())
            )),
        }
    }

    fn reject(&mut self, path: PathBuf, reason: String) {
        self.rejected.push(RejectedFile { path, reason });
    }

    /// Every usable definition with its source: built-ins first, then user
    /// files in file name order.
    pub fn agents(&self) -> &[LoadedAgent] {
        &self.agents
    }

    /// The files that were skipped, with the reason for each.
    pub fn rejected(&self) -> &[RejectedFile] {
        &self.rejected
    }

    /// The names of the usable definitions, in the order of [`AgentSet::agents`].
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.agents.iter().map(|agent| agent.definition.name.as_str())
    }

    /// The definition with this name.
    pub fn get(&self, name: &str) -> Option<&AgentDefinition> {
        self.agents.iter().map(|agent| &agent.definition).find(|definition| definition.name == name)
    }

    /// Which definition the foreground program of a terminal belongs to.
    ///
    /// `program` is the program's file name as the OS reports it and `argv`
    /// its full argument vector, element 0 being the name it was started
    /// under: exactly the `name` and `argv` of the engine's `foreground`
    /// object. Returns the definition's name, or `None` for a program no
    /// definition describes.
    ///
    /// A definition matches when one of its `programs` is
    /// 1. the OS name, or
    /// 2. the file name of `argv[0]` (the OS cuts long names short, and on
    ///    macOS names a linked program after the file the link points at), or
    /// 3. the file name of the script being run, when the OS name or
    ///    `argv[0]` is one of the definition's `interpreters`. The script is
    ///    the first argument after `argv[0]` that does not start with `-`.
    ///
    /// Rules 1 and 2 are tried on every definition before rule 3. When
    /// several definitions match, the first in the order of
    /// [`AgentSet::agents`] wins (built-ins first).
    pub fn agent_for(&self, program: &str, argv: &[String]) -> Option<&str> {
        self.agent_for_by(NameRule::THIS_OS, program, argv)
    }

    /// [`AgentSet::agent_for`] with the rule for names given instead of the
    /// one of this operating system: for the tests of the rule of the other
    /// one.
    pub fn agent_for_by(&self, rule: NameRule, program: &str, argv: &[String]) -> Option<&str> {
        let os_name = rule.file_name(program);
        let started_as = argv.first().map(|argument| rule.file_name(argument));
        let script = argv.iter().skip(1).find(|argument| !argument.starts_with('-'));
        let script = script.map(|argument| rule.file_name(argument));
        let listed = |names: &[String], candidate: Option<&str>| {
            candidate.is_some_and(|candidate| names.iter().any(|name| rule.same(name, candidate)))
        };

        let definitions = || self.agents.iter().map(|agent| &agent.definition);
        definitions()
            .find(|definition| {
                listed(&definition.programs, Some(os_name.as_ref()))
                    || listed(&definition.programs, started_as.as_deref())
            })
            .or_else(|| {
                definitions().find(|definition| {
                    (listed(&definition.interpreters, Some(os_name.as_ref()))
                        || listed(&definition.interpreters, started_as.as_deref()))
                        && listed(&definition.programs, script.as_deref())
                })
            })
            .map(|definition| definition.name.as_str())
    }
}

/// How the name of a program is cut out of a path and compared: a rule of
/// the operating system, passed in where the programs are looked at.
///
/// Unix: the part after the last `/`, as it is. Windows: the part after the
/// last `/` or `\`, in lower case, without a trailing `.exe`: the engine
/// there reports names like `PING.EXE` and paths like `C:\Tools\CLAUDE.EXE`.
/// A definition's own names are read by the same rule when they are
/// compared, so `programs = ["Robo.exe"]` is `robo` there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameRule {
    Unix,
    Windows,
}

impl NameRule {
    /// The rule of the operating system this was built for.
    pub const THIS_OS: NameRule = if cfg!(windows) { NameRule::Windows } else { NameRule::Unix };

    /// The name of the program that `path` points at.
    fn file_name(self, path: &str) -> Cow<'_, str> {
        match self {
            NameRule::Unix => Cow::Borrowed(path.rsplit('/').next().unwrap_or(path)),
            NameRule::Windows => {
                let last = path.rsplit(['/', '\\']).next().unwrap_or(path);
                let lower = last.to_ascii_lowercase();
                match lower.strip_suffix(".exe") {
                    Some(stem) => Cow::Owned(stem.to_string()),
                    None => Cow::Owned(lower),
                }
            }
        }
    }

    /// Whether a name written in a definition is the name `candidate`, which
    /// [`NameRule::file_name`] already cut out.
    fn same(self, listed: &str, candidate: &str) -> bool {
        match self {
            NameRule::Unix => listed == candidate,
            NameRule::Windows => {
                let lower = listed.to_ascii_lowercase();
                lower.strip_suffix(".exe").unwrap_or(&lower) == candidate
            }
        }
    }
}

/// The definition files directly inside `user_dir`, in file name order:
/// every `*.toml` file whose name does not start with `.`.
pub(crate) fn definition_files(user_dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = fs::read_dir(user_dir)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|extension| extension == "toml"))
        .filter(|path| path.file_name().is_some_and(|name| !name.to_string_lossy().starts_with('.')))
        .collect();
    files.sort();
    Ok(files)
}
