//! One agent definition and its TOML file format.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The text in `prompt_args` that is replaced by the prompt.
pub const PROMPT_PLACEHOLDER: &str = "{prompt}";

/// The longest allowed definition name, in characters.
pub const MAX_NAME_LEN: usize = 32;

/// The description of one agent program. Read from a TOML file (see the crate
/// documentation for the format) and checked before it is handed out, so a
/// value of this type always satisfies the rules of the format.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentDefinition {
    /// The name callers use for this agent.
    pub name: String,
    /// File names that identify the running program.
    pub programs: Vec<String>,
    /// Interpreters the agent may run under (`node`, `python3`).
    pub interpreters: Vec<String>,
    /// The program to start and its fixed arguments.
    pub command: Vec<String>,
    /// The arguments that carry the prompt; [`PROMPT_PLACEHOLDER`] appears in
    /// them exactly once. An empty list says that the agent's program has no
    /// argument form in which every prompt stays a prompt: the agent is then
    /// started without the prompt (`prompt_sent: false`), whatever was given.
    pub prompt_args: Vec<String>,
    /// Which prompts go on the command line at all (see [`PromptAtStart`]).
    pub prompt_at_start: PromptAtStart,
    /// Names of the program's subcommands, read only with
    /// [`PromptAtStart::SeveralWords`]: a prompt whose first word is one of
    /// them is not put on the command line either. No name is empty or
    /// holds whitespace.
    pub subcommands: Vec<String>,
    /// Added when the start mode is `bypass`: the arguments of the agent's
    /// "do not ask for permission" mode.
    pub bypass_args: Vec<String>,
    /// Added on every start so that the agent reports its status.
    pub status_args: Vec<String>,
    /// Where the conversation logs are and how they are written.
    pub history: Option<History>,
    /// How the account limits are read.
    pub limits: Option<LimitsMethod>,
}

/// Which prompts a definition with prompt arguments puts on the command line.
///
/// Some programs run a prompt that is the name of one of their subcommands
/// instead of reading it, and have no argument form that prevents it (Claude
/// Code: `claude -- mcp` printed the help of `claude mcp`). A prompt comes
/// from whoever calls tenawa and must never be run, so such a definition
/// hands over only a prompt that cannot be read as a command name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptAtStart {
    /// Every prompt (the default): the argument form of `prompt_args` keeps
    /// every prompt a prompt.
    #[default]
    Any,
    /// Only a prompt of several words: one that, with the whitespace and
    /// U+FEFF at its ends left out, still holds whitespace or U+FEFF (the
    /// `trim` of the language some agent programs are written in cuts U+FEFF
    /// from the ends of an argument, so it counts between words too). A prompt of one word is held
    /// back (`prompt_sent: false`), and so is one whose first word is listed
    /// in `subcommands` or starts with `-`.
    ///
    /// Why this is believed to be enough, and it is belief, not proof: a
    /// program finds a subcommand by comparing one whole argument with the
    /// names it knows, and an argument that holds whitespace is none of those
    /// names. What was seen of Claude Code (2026-11-25, signed out, shut in):
    /// `claude -- mcp` ran the subcommand and `claude -- hello-not-a-command`
    /// went the way of a prompt. Before that day the built-in `claude` handed
    /// every prompt over in the same form, and a prompt was seen to arrive in
    /// real use (which prompts is not written down). An argument of several
    /// words whose first word names a subcommand (`mcp list`) was never
    /// tried, which is the only reason for the `subcommands` list: it is a
    /// caution, not something that was seen to be needed. So is holding
    /// back a prompt whose first word starts with `-`: that a program reads
    /// no option behind `--` is what its help says, and this definition
    /// form may be written without a `--`.
    SeveralWords,
}

impl PromptAtStart {
    /// The word used in definition files.
    pub fn as_str(self) -> &'static str {
        match self {
            PromptAtStart::Any => "any",
            PromptAtStart::SeveralWords => "several_words",
        }
    }
}

/// Where an agent keeps its conversation logs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct History {
    /// The folder as written in the file: absolute, or starting with `~`
    /// for the home folder. Resolve it with [`AgentDefinition::history_dir`].
    pub path: String,
    /// The name of the log format.
    pub format: HistoryFormat,
}

/// The conversation-log formats this version can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HistoryFormat {
    /// Claude Code's logs.
    Claude,
    /// Codex CLI's logs.
    Codex,
}

impl HistoryFormat {
    /// The word used in definition files.
    pub fn as_str(self) -> &'static str {
        match self {
            HistoryFormat::Claude => "claude",
            HistoryFormat::Codex => "codex",
        }
    }
}

/// The ways of reading account limits this version knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LimitsMethod {
    /// Claude Code's account limits.
    Claude,
    /// Codex CLI's account limits.
    Codex,
}

impl LimitsMethod {
    /// The word used in definition files.
    pub fn as_str(self) -> &'static str {
        match self {
            LimitsMethod::Claude => "claude",
            LimitsMethod::Codex => "codex",
        }
    }
}

/// Why a definition file is not usable. Its text is one line. For a rule of
/// the format it names the key at fault; for a mistake the parser found it
/// says the kind and the position and never quotes the file.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DefinitionError {
    /// The file is not TOML, or a key is unknown, missing or of the wrong
    /// type. `what` is one of tenawa's own words for the kind; the parser's
    /// message is not carried, because it can quote a value of the file.
    #[error("line {line}, column {column}: {what}")]
    Format { line: usize, column: usize, what: &'static str },
    /// The same, for a mistake the parser gave no position for. (No input
    /// is known that does this: every kind of error of the parser and of
    /// serde that was tried carries one.)
    #[error("{what}")]
    Unplaced { what: &'static str },
    /// A value breaks a rule of the format.
    #[error("`{key}` {problem}")]
    Invalid { key: &'static str, problem: String },
}

/// The file as written. Unknown keys are refused so that a typo is reported.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDefinition {
    name: String,
    programs: Vec<String>,
    #[serde(default)]
    interpreters: Vec<String>,
    command: Vec<String>,
    #[serde(default = "default_prompt_args")]
    prompt_args: Vec<String>,
    #[serde(default)]
    prompt_at_start: PromptAtStart,
    #[serde(default)]
    subcommands: Vec<String>,
    #[serde(default)]
    bypass_args: Vec<String>,
    #[serde(default)]
    status_args: Vec<String>,
    history: Option<History>,
    limits: Option<LimitsMethod>,
}

/// A failure to read the text, by kind and position only. The parser's
/// message quotes a value of the file for a value of the wrong type or an
/// unknown variant, and its display quotes the whole line. The parser does
/// not tell a syntax error from a value of the wrong shape, so the text is
/// read once more as plain TOML to tell them apart; that second error is
/// never shown. The settings file does the same in `tenawa-store`
/// (`settings.rs`).
fn format_error(text: &str, error: &toml::de::Error) -> DefinitionError {
    let (what, at) = match toml::from_str::<toml::Table>(text) {
        Err(syntax) => ("not valid TOML", syntax.span()),
        Ok(_) => ("a key is unknown or missing, or a value is of the wrong kind", error.span()),
    };
    // A mistake without a position says its kind and no place.
    let Some(span) = at else { return DefinitionError::Unplaced { what } };
    let before = &text.as_bytes()[..span.start.min(text.len())];
    let line = before.iter().filter(|byte| **byte == b'\n').count() + 1;
    let start = before.iter().rposition(|byte| *byte == b'\n').map_or(0, |at| at + 1);
    let column = String::from_utf8_lossy(&before[start..]).chars().count() + 1;
    DefinitionError::Format { line, column, what }
}

fn default_prompt_args() -> Vec<String> {
    vec![PROMPT_PLACEHOLDER.to_string()]
}

impl AgentDefinition {
    /// Read and check one definition file's text.
    pub fn from_toml(text: &str) -> Result<AgentDefinition, DefinitionError> {
        let raw: RawDefinition = toml::from_str(text).map_err(|error| format_error(text, &error))?;

        if !valid_name(&raw.name) {
            return Err(invalid(
                "name",
                format!(
                    "must be 1-{MAX_NAME_LEN} characters of a-z, 0-9, `-` and `_`, starting with a letter or a digit"
                ),
            ));
        }
        file_names("programs", &raw.programs)?;
        if raw.programs.is_empty() {
            return Err(invalid("programs", "must list at least one program file name"));
        }
        file_names("interpreters", &raw.interpreters)?;
        if raw.command.first().is_none_or(String::is_empty) {
            return Err(invalid("command", "must start with the program to run"));
        }
        for (key, arguments) in [
            ("command", &raw.command),
            ("prompt_args", &raw.prompt_args),
            ("bypass_args", &raw.bypass_args),
            ("status_args", &raw.status_args),
        ] {
            if arguments.iter().any(|argument| argument.contains('\0')) {
                return Err(invalid(key, "holds a NUL character, which no program argument can carry"));
            }
        }
        let placeholders: usize =
            raw.prompt_args.iter().map(|argument| argument.matches(PROMPT_PLACEHOLDER).count()).sum();
        // An empty list is a statement of its own: this agent takes no prompt
        // on its command line (see `AgentDefinition::prompt_args`).
        if !raw.prompt_args.is_empty() && placeholders != 1 {
            return Err(invalid(
                "prompt_args",
                format!(
                    "must contain {PROMPT_PLACEHOLDER} exactly once (found {placeholders}), or be an empty list for an agent that takes no prompt when it starts"
                ),
            ));
        }
        let several_words = raw.prompt_at_start == PromptAtStart::SeveralWords;
        // The two keys below narrow what `prompt_args` hands over. Alone they
        // would be read and do nothing, which a person could take for a guard.
        if several_words && raw.prompt_args.is_empty() {
            return Err(invalid(
                "prompt_at_start",
                "is `several_words`, but `prompt_args` is empty, so no prompt is handed over at the start at all",
            ));
        }
        if !several_words && !raw.subcommands.is_empty() {
            return Err(invalid("subcommands", "is read only with `prompt_at_start = \"several_words\"`"));
        }
        // A name is compared with the first word of a prompt.
        if let Some(name) =
            raw.subcommands.iter().find(|name| name.is_empty() || name.contains(char::is_whitespace))
        {
            return Err(invalid("subcommands", format!("must hold single words (found `{name}`)")));
        }
        if let Some(history) = &raw.history
            && !(history.path == "~" || history.path.starts_with("~/") || history.path.starts_with('/'))
        {
            return Err(invalid("history.path", "must be an absolute path or start with `~/`"));
        }

        Ok(AgentDefinition {
            name: raw.name,
            programs: raw.programs,
            interpreters: raw.interpreters,
            command: raw.command,
            prompt_args: raw.prompt_args,
            prompt_at_start: raw.prompt_at_start,
            subcommands: raw.subcommands,
            bypass_args: raw.bypass_args,
            status_args: raw.status_args,
            history: raw.history,
            limits: raw.limits,
        })
    }

    /// The folder holding this agent's conversation logs, with `~` replaced
    /// by `home` (the home folder of the computer the logs are on). `None`
    /// when the definition names no logs.
    pub fn history_dir(&self, home: &Path) -> Option<PathBuf> {
        let path = self.history.as_ref()?.path.as_str();
        Some(match path.strip_prefix('~') {
            Some(rest) => home.join(rest.trim_start_matches('/')),
            None => PathBuf::from(path),
        })
    }

    /// The name of this agent's conversation-log format, when it has one.
    pub fn history_format(&self) -> Option<HistoryFormat> {
        self.history.as_ref().map(|history| history.format)
    }
}

fn invalid(key: &'static str, problem: impl Into<String>) -> DefinitionError {
    DefinitionError::Invalid { key, problem: problem.into() }
}

fn valid_name(name: &str) -> bool {
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_';
    name.len() <= MAX_NAME_LEN
        && name.chars().all(allowed)
        && name.chars().next().is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
}

/// Every entry must be a bare file name: recognition compares file names, so
/// an empty entry or a path could never match.
fn file_names(key: &'static str, entries: &[String]) -> Result<(), DefinitionError> {
    match entries.iter().find(|entry| entry.is_empty() || entry.contains('/')) {
        Some(entry) => Err(invalid(key, format!("must hold file names without a folder (found `{entry}`)"))),
        None => Ok(()),
    }
}
