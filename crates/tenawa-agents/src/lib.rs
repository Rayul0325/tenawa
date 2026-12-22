//! tenawa agent definitions: built-in and user-defined agent programs.
//!
//! An agent definition is a settings file that describes one agent program:
//! how to recognize it when it runs, how to start it, and where its
//! conversation logs and account limits are. Two definitions are built in,
//! `claude` (Claude Code) and `codex` (Codex CLI). A person adds another agent
//! by putting a file in the `agents` folder of the tenawa config folder; no
//! code changes.
//!
//! - [`AgentSet::load`] reads the built-ins and the user files. A file that
//!   cannot be used is skipped and listed with its reason; the rest work.
//!   [`AgentSet::follow`] gives a [`LiveAgentSet`] that reads them again
//!   whenever a definition file was added, changed or removed.
//! - [`AgentSet::agent_for`] says which definition a running program belongs to.
//! - [`AgentSet::launch`] builds the argument vector that starts an agent.
//! - [`conversations`], [`search_conversations`] and [`search_across`] read
//!   the conversation logs a definition names (`[history]`), in the two
//!   formats this version knows: Claude Code's and Codex CLI's.
//! - [`read_limits`] reads an agent's account limits by the method its
//!   definition names (`limits`), as far as that can be done from files the
//!   agent leaves on this computer.
//!
//! This crate only reads: the user folder, and the conversation logs. It
//! never writes anywhere and never touches an agent's own settings or
//! sign-in files; what an agent needs in order to report its status is
//! passed as start options only (`status_args`).
//!
//! # The file format
//!
//! One TOML file per agent, named `<anything>.toml`. A complete, commented
//! example is `definitions/example.toml` in this crate; the built-in
//! definitions are `definitions/claude.toml` and `definitions/codex.toml`.
//!
//! ```toml
//! name = "robo"                         # required
//! programs = ["robo"]                   # required
//! interpreters = ["python3"]            # optional
//! command = ["robo", "--color=never"]   # required
//! prompt_args = ["--", "{prompt}"]      # optional, default ["{prompt}"]
//! bypass_args = ["--yes"]               # optional
//! status_args = []                      # optional
//! limits = "claude"                     # optional
//!
//! [history]                             # optional
//! path = "~/.robo/logs"
//! format = "claude"
//! ```
//!
//! | Key | Meaning |
//! |---|---|
//! | `name` | The name callers use. 1-32 characters of a-z, 0-9, `-`, `_`, starting with a letter or digit. The built-in names cannot be used. |
//! | `programs` | File names that identify the running program: the name the OS reports, or the name it was started under. At least one. |
//! | `interpreters` | Interpreters the agent may run under. When the foreground program is one of them, the script it runs is compared with `programs`. |
//! | `command` | The program to start and its fixed arguments, run as given without a shell. |
//! | `prompt_args` | The arguments that carry the prompt, added last and only when there is a prompt. `{prompt}` appears exactly once, as a whole argument or inside one (`--task={prompt}`), and is replaced by the prompt with every character unchanged. An empty list means the agent takes no prompt when it starts (for a program that would run a prompt naming one of its subcommands): it is started without the prompt and `prompt_sent` is false. Use `["--", "{prompt}"]` when the program would read a prompt starting with `-` as an option. |
//! | `prompt_at_start` | Which prompts `prompt_args` hands over: `any` (the default) or `several_words`. With `several_words` a prompt of one word is held back (`prompt_sent` is false), and so is one whose first word starts with `-`: for a program that runs a prompt naming one of its subcommands and has no form that prevents it. |
//! | `subcommands` | Read only with `prompt_at_start = "several_words"`: names of the program's subcommands. A prompt whose first word is one of them is held back too. |
//! | `bypass_args` | Added when the start mode is `bypass`: the arguments of the agent's "do not ask for permission" mode. |
//! | `status_args` | Added on every start so that the agent reports its status. |
//! | `limits` | How account limits are read: `claude` or `codex`. |
//! | `history.path` | The folder of the conversation logs: absolute, or starting with `~` for the home folder. |
//! | `history.format` | The log format: `claude` or `codex`. |
//! | `[[screens]]` | Optional, up to 8 tables. A first question of the agent that it does not report (a folder to trust, a login, a consent), told by its words on the screen: `kind` is `permission`, `auth` or `question`; `all` is a list of up to 8 literal text pieces of 3 to 120 characters that must all occur in the visible screen text, and `last_line` is a list of the same kind that must all occur in the last non-empty line of it (what was typed after the prompt does not matter). At least one of the two lists is not empty. `tail_lines` (optional, a whole number from 1 to 60, only in a table with `all`): the pieces of `all` must then occur within the last that many non-empty lines of the screen, not anywhere on it; for a program that is answered by drawing its next screen below the old one. Runs of whitespace count as one space. No patterns of any other kind. The first matching table wins. A session of the agent that reports no status is read only for these. |
//!
//! A key that is not in this table makes the file invalid, so a typo is
//! reported instead of ignored. An agent without `limits` or `[history]` can
//! still be recognized and started; reading its limits and searching its past
//! conversations are not available.

mod conversations;
mod definition;
mod launch;
mod limits;
mod live;
mod set;

pub use conversations::{
    Clean, Conversation, ConversationHit, Conversations, Found, FoundAcross, HistoryError, LogSource,
    MAX_FIRST_PROMPT_CHARS, MAX_LINE_BYTES, MAX_SNIPPET_CHARS, Search, SourceHit, conversations,
    search_across, search_conversations,
};

pub use definition::{
    AgentDefinition, DefinitionError, History, HistoryFormat, LimitsMethod, MAX_NAME_LEN, MAX_PIECE_CHARS,
    MAX_SCREEN_PIECES, MAX_SCREENS, MAX_TAIL_LINES, MIN_PIECE_CHARS, PROMPT_PLACEHOLDER, PromptAtStart,
    ScreenPattern, screen_question,
};
pub use launch::{Launch, LaunchRequest, MAX_EXTRA_ARGS, StartMode};
pub use limits::{LimitsReading, read_limits};
pub use live::LiveAgentSet;
pub use set::{AgentSet, LoadedAgent, NameRule, RejectedFile, Source, USER_DIR_NAME};
