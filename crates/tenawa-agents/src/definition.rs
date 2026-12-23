//! One agent definition and its TOML file format.

use crate::set::NameRule;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tenawa_session::WaitKind;

/// The text in `prompt_args` that is replaced by the prompt.
pub const PROMPT_PLACEHOLDER: &str = "{prompt}";

/// The longest allowed definition name, in characters.
pub const MAX_NAME_LEN: usize = 32;

/// How many `[[screens]]` tables one definition may hold.
pub const MAX_SCREENS: usize = 8;
/// How many text pieces one `[[screens]]` table may hold in each of its two
/// lists (`all` and `last_line`).
pub const MAX_SCREEN_PIECES: usize = 8;
/// The shortest and the longest text piece, in characters (whitespace
/// runs counted as one space, as pieces are compared).
pub const MIN_PIECE_CHARS: usize = 3;
pub const MAX_PIECE_CHARS: usize = 120;
/// The most `tail_lines` a `[[screens]]` table may name: the number of
/// non-empty lines at the end of the screen in which its pieces of `all`
/// must occur. The least is 1.
pub const MAX_TAIL_LINES: usize = 60;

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
    /// What the agent's first questions look like on the screen, for an
    /// agent that does not report them (see [`ScreenPattern`]). Empty for
    /// most agents: the screen of a session is read only for a definition
    /// that lists patterns.
    pub screens: Vec<ScreenPattern>,
}

/// A question an agent puts on its screen before it reports any status
/// (a folder to trust, a login, a consent), told by its own words.
///
/// The question is on the screen when **every** piece of `all` occurs in the
/// visible screen text **and** every piece of `last_line` occurs in the last
/// non-empty line of it (what a person typed after the prompt on that line
/// does not matter). Pieces are literal text, no pattern language: the
/// question's own words and its option line, never a path, a name or a
/// version. Runs of whitespace (a line break included) count as one space on
/// both sides, so a question that wraps at a word is still the question.
///
/// Both lists exist because a question stays on a screen after it is answered
/// in two different ways. A program that redraws its whole screen when it is
/// answered (a trust box, a menu) puts the question's own words in `all` and
/// must also name the line that carries the active choice, since that line
/// is what changes. A program that prints a prompt and reads one line of
/// answer leaves the prompt behind as scrollback, so the prompt's own text
/// goes in `last_line`: once the program prints anything below it the prompt
/// is no longer the last line. At least one of the two lists is not empty.
///
/// A third way exists, seen with a real program (2026-12-21, Gemini CLI): a
/// program that is answered by restarting itself does not clear the screen but
/// draws its next screen below the old one, so the answered question stays on
/// the visible screen, unchanged, above new content. Neither list can tell
/// that. `tail_lines` can: a question is asked of the program at the end of
/// the screen, so when it is given, every piece of `all` must occur within the
/// last `tail_lines` non-empty lines of the screen, and the old question that
/// has scrolled further up is no longer read. (A `tail_lines` is a number of
/// non-empty lines of the screen as it is wrapped, so a narrow terminal that
/// wraps the question's lines pushes it further from the end: the question is
/// then missed and the session stays `unknown`, the safe side.)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenPattern {
    /// Why the session waits: `permission` (a folder to trust), `auth` (a
    /// login or a key), or `question` (a consent, or any other question).
    pub kind: WaitKind,
    /// The text pieces that must occur anywhere on the screen, each already
    /// in the form they are compared in.
    pub all: Vec<String>,
    /// The text pieces that must occur in the last non-empty line of the
    /// screen, in the same form.
    pub last_line: Vec<String>,
    /// When given (1 to [`MAX_TAIL_LINES`]), the pieces of `all` must occur
    /// within the last that many non-empty lines of the screen; `None` says
    /// that the whole visible screen counts. Only a pattern with `all` has
    /// one.
    pub tail_lines: Option<usize>,
}

/// `text` with every run of whitespace turned into one space and the ends
/// trimmed: the form pieces and screens are compared in.
fn squeezed(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl ScreenPattern {
    /// Whether every piece of `all` occurs in the screen, or in its last
    /// `tail_lines` lines when that is given, and every piece of `last_line`
    /// occurs in the last line. `lines` are the squeezed non-empty lines of
    /// one screen (see [`squeezed_lines`]); `whole` is the same lines joined
    /// by one space, the form a piece is compared in.
    fn matches_squeezed(&self, lines: &[String], whole: &str) -> bool {
        if self.all.is_empty() && self.last_line.is_empty() {
            return false;
        }
        let last_line = lines.last().map_or("", String::as_str);
        let tail;
        let searched = match self.tail_lines {
            Some(count) if count < lines.len() => {
                tail = lines[lines.len() - count..].join(" ");
                tail.as_str()
            }
            _ => whole,
        };
        self.all.iter().all(|piece| searched.contains(piece.as_str()))
            && self.last_line.iter().all(|piece| last_line.contains(piece.as_str()))
    }
}

/// The lines of `screen` that hold anything but whitespace, each with its
/// whitespace squeezed (so trailing spaces are gone).
fn squeezed_lines(screen: &str) -> Vec<String> {
    screen.lines().map(squeezed).filter(|line| !line.is_empty()).collect()
}

/// The kind of the first pattern of `patterns` that `screen` matches, if any.
///
/// A pure function of the two: nothing is read, kept or logged.
pub fn screen_question(patterns: &[ScreenPattern], screen: &str) -> Option<WaitKind> {
    if patterns.is_empty() {
        return None;
    }
    let lines = squeezed_lines(screen);
    let whole = lines.join(" ");
    patterns.iter().find(|pattern| pattern.matches_squeezed(&lines, &whole)).map(|pattern| pattern.kind)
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
    /// The folder as written in the file: a full path of this system, or starting with `~`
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
    #[serde(default)]
    screens: Vec<RawScreen>,
}

/// One `[[screens]]` table as written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawScreen {
    kind: String,
    #[serde(default)]
    all: Vec<String>,
    #[serde(default)]
    last_line: Vec<String>,
    /// Read as a signed number so that a value out of range is named by its key.
    tail_lines: Option<i64>,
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
            && !names_logs(NameRule::THIS_OS, &history.path)
        {
            return Err(invalid("history.path", "must be an absolute path or start with `~/`"));
        }

        let screens = screen_patterns(&raw.screens)?;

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
            screens,
        })
    }

    /// What the visible `screen` of a session of this agent asks, when it
    /// shows one of this definition's first questions ([`screen_question`]).
    pub fn screen_question(&self, screen: &str) -> Option<WaitKind> {
        screen_question(&self.screens, screen)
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

/// The `[[screens]]` tables, checked: at most [`MAX_SCREENS`] of them, a
/// `kind` of the three words, and in `all` and `last_line` together at least
/// one piece (each list at most [`MAX_SCREEN_PIECES`]) of [`MIN_PIECE_CHARS`]
/// to [`MAX_PIECE_CHARS`] characters each, and a `tail_lines` that is absent or
/// from 1 to [`MAX_TAIL_LINES`].
fn screen_patterns(raw: &[RawScreen]) -> Result<Vec<ScreenPattern>, DefinitionError> {
    if raw.len() > MAX_SCREENS {
        return Err(invalid(
            "screens",
            format!("holds {} tables; at most {MAX_SCREENS} are allowed", raw.len()),
        ));
    }
    let mut patterns = Vec::with_capacity(raw.len());
    for table in raw {
        let Some(kind) = WaitKind::parse(&table.kind) else {
            let shown: String = table.kind.chars().take(40).collect();
            return Err(invalid(
                "screens.kind",
                format!("must be `permission`, `auth` or `question` (found `{shown}`)"),
            ));
        };
        if table.all.is_empty() && table.last_line.is_empty() {
            return Err(invalid("screens.all", "a table needs `all` or `last_line` to hold a text piece"));
        }
        let all = screen_pieces("screens.all", &table.all)?;
        let last_line = screen_pieces("screens.last_line", &table.last_line)?;
        let tail_lines = tail_lines(table)?;
        patterns.push(ScreenPattern { kind, all, last_line, tail_lines });
    }
    Ok(patterns)
}

/// The `tail_lines` of a `[[screens]]` table: absent, or a whole number from 1
/// to [`MAX_TAIL_LINES`] in a table that has pieces in `all` (it narrows where
/// they may occur, and alone it would be read and do nothing).
fn tail_lines(table: &RawScreen) -> Result<Option<usize>, DefinitionError> {
    let Some(count) = table.tail_lines else { return Ok(None) };
    match usize::try_from(count) {
        Ok(count) if (1..=MAX_TAIL_LINES).contains(&count) => {
            if table.all.is_empty() {
                return Err(invalid(
                    "screens.tail_lines",
                    "is read only with `all`: it says in which last lines its pieces must occur",
                ));
            }
            Ok(Some(count))
        }
        _ => Err(invalid("screens.tail_lines", format!("must be a whole number from 1 to {MAX_TAIL_LINES}"))),
    }
}

/// One list of pieces of a `[[screens]]` table: at most [`MAX_SCREEN_PIECES`],
/// each of [`MIN_PIECE_CHARS`] to [`MAX_PIECE_CHARS`] characters once its
/// whitespace is squeezed.
fn screen_pieces(key: &'static str, raw: &[String]) -> Result<Vec<String>, DefinitionError> {
    if raw.len() > MAX_SCREEN_PIECES {
        return Err(invalid(
            key,
            format!("must hold at most {MAX_SCREEN_PIECES} text pieces (found {})", raw.len()),
        ));
    }
    let mut pieces = Vec::with_capacity(raw.len());
    for piece in raw {
        let piece = squeezed(piece);
        let length = piece.chars().count();
        if !(MIN_PIECE_CHARS..=MAX_PIECE_CHARS).contains(&length) {
            return Err(invalid(
                key,
                format!(
                    "must hold pieces of {MIN_PIECE_CHARS} to {MAX_PIECE_CHARS} characters (found one of {length})"
                ),
            ));
        }
        pieces.push(piece);
    }
    Ok(pieces)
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

/// Whether a definition may name `path` for its conversation logs, by the rule of `system`.
///
/// Everywhere: `~`, `~/…` and a path from the root, `/…`. On Windows also a full path with its drive (`C:\…`,
/// `C:/…`; a drive without its root, `C:logs`, is not one). On Windows a path that begins with two separators is
/// refused, also behind `~/`, where it would take the place of the home folder: it names another computer (or a
/// device), and reading it would sign in to that computer with the credentials of the account.
fn names_logs(system: NameRule, path: &str) -> bool {
    let separator = |byte: Option<&u8>| matches!(byte, Some(b'/' | b'\\'));
    let elsewhere = |text: &str| {
        system == NameRule::Windows && separator(text.as_bytes().first()) && separator(text.as_bytes().get(1))
    };
    if let Some(rest) = path.strip_prefix("~/") {
        return !elsewhere(rest.trim_start_matches('/'));
    }
    if path == "~" {
        return true;
    }
    if path.starts_with('/') {
        return !elsewhere(path);
    }
    let bytes = path.as_bytes();
    system == NameRule::Windows
        && bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
        && separator(bytes.get(2))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERYWHERE: [&str; 4] = ["~", "~/logs", "~/.codex/sessions", "/var/logs/robo"];

    #[test]
    fn a_log_folder_is_named_from_the_home_or_from_the_root_on_every_system() {
        for system in [NameRule::Unix, NameRule::Windows] {
            for path in EVERYWHERE {
                assert!(names_logs(system, path), "{system:?} {path}");
            }
            for path in ["", "logs", "./logs", "../logs", "~user/logs", "~logs", r"~\logs", r"logs\x"] {
                assert!(!names_logs(system, path), "{system:?} {path}");
            }
        }
    }

    #[test]
    fn windows_takes_a_full_path_with_its_drive_and_unix_does_not() {
        for path in [r"C:\Users\me\logs", "C:/Users/me/logs", r"d:\logs", r"C:\", "Z:/"] {
            assert!(names_logs(NameRule::Windows, path), "{path}");
            assert!(!names_logs(NameRule::Unix, path), "{path}");
        }
        // A drive without its root is a folder of wherever the program happens to be, and so is a path from the root
        // of no drive written with a backslash.
        for path in ["C:", "C:logs", r"\logs", r"1:\logs", r"CC:\logs", "é:/logs"] {
            assert!(!names_logs(NameRule::Windows, path), "{path}");
        }
    }

    /// On Windows a path that begins with two separators names another computer, and reading it signs in there as the
    /// account. Behind `~/` it would take the place of the home folder.
    #[test]
    fn windows_takes_no_folder_of_another_computer() {
        for path in [
            r"\\server\share\logs",
            "//server/share/logs",
            r"/\server\share",
            r"\/server/share",
            r"\\?\C:\logs",
            r"\\.\pipe\x",
            r"~/\\server\share",
            r"~/\/server/share",
            r"~///\\server\share",
        ] {
            assert!(!names_logs(NameRule::Windows, path), "{path}");
        }
        // Unix is as it was: two slashes are one there.
        assert!(names_logs(NameRule::Unix, "//server/share/logs"));
        assert!(names_logs(NameRule::Unix, r"~/\\server"));
    }
}
