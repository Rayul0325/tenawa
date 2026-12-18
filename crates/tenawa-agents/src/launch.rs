//! Building the command that starts an agent.

use crate::definition::{AgentDefinition, PROMPT_PLACEHOLDER, PromptAtStart};
use crate::set::AgentSet;
pub use tenawa_core::StartMode;
use tenawa_core::{ErrorCode, ToolError};

/// The most extra arguments one start may carry.
pub const MAX_EXTRA_ARGS: usize = 20;

/// What to start. The caller has already resolved the start mode (from the
/// setting or the per-call value) and the default agent (from the settings).
#[derive(Debug, Clone, Copy)]
pub struct LaunchRequest<'a> {
    /// The definition name the caller asked for; `None` means `default_agent`.
    pub agent: Option<&'a str>,
    /// The settings' default agent, used when `agent` is `None`.
    pub default_agent: &'a str,
    /// The prompt. `None` and the empty text both mean "no prompt".
    pub prompt: Option<&'a str>,
    /// The start mode to use.
    pub mode: StartMode,
    /// Extra arguments, at most [`MAX_EXTRA_ARGS`], passed through unchanged.
    pub args: &'a [String],
}

/// A command ready to be started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    /// The name of the definition that was used.
    pub agent: String,
    /// The program and its arguments. Run it as given, without a shell: one
    /// element is one argument.
    pub argv: Vec<String>,
    /// Whether tenawa added the definition's "do not ask for permission"
    /// arguments: bypass was asked for and the definition has an option for
    /// it. What the agent then does is its own: its settings are not read.
    pub bypass: bool,
    /// Whether the prompt is part of `argv`. False when there was none, when
    /// the definition has no prompt arguments, and when the definition hands
    /// over only a prompt that cannot be read as a command name and this one
    /// could be (the caller then sends the prompt to the running agent
    /// itself).
    pub prompt_sent: bool,
}

/// Whether `definition` puts this prompt on the command line.
///
/// With [`PromptAtStart::SeveralWords`] only a prompt that cannot be read as
/// the name of a command is: it has several words (whitespace or U+FEFF between two
/// other characters), its first word is none of the definition's
/// `subcommands`, and its first word does not start with `-`. The first
/// check is the rule; the other two are cautions for cases that were never
/// tried (see [`PromptAtStart::SeveralWords`]).
fn handed_over(definition: &AgentDefinition, prompt: &str) -> bool {
    match definition.prompt_at_start {
        PromptAtStart::Any => true,
        PromptAtStart::SeveralWords => {
            let mut words = prompt.split(between_words).filter(|word| !word.is_empty());
            let first = words.next().unwrap_or_default();
            let several = words.next().is_some();
            let names_a_subcommand = definition.subcommands.iter().any(|name| name == first);
            let looks_like_an_option = first.starts_with('-');
            several && !names_a_subcommand && !looks_like_an_option
        }
    }
}

/// What stands between two words of a prompt: whitespace, and U+FEFF, which
/// is no whitespace to Rust but is cut from the ends of a text by the
/// `trim` of the language some agent programs are written in. Counting it
/// here keeps a word behind it from being taken for the second word.
fn between_words(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

impl AgentSet {
    /// Build the argument vector that starts an agent:
    /// `command`, `status_args`, `bypass_args` (bypass mode only), the extra
    /// arguments, then `prompt_args` with the prompt in place (only when
    /// there is a prompt, the definition has prompt arguments, and the
    /// definition hands this prompt over: see [`PromptAtStart`]).
    ///
    /// The prompt and the extra arguments are data: each lands in the vector
    /// with every character unchanged and is never read as shell text.
    ///
    /// Errors: `unknown_agent` when no definition has the name;
    /// `invalid_input` for more than [`MAX_EXTRA_ARGS`] extra arguments or a
    /// NUL character (no program argument can carry one).
    pub fn launch(&self, request: &LaunchRequest<'_>) -> Result<Launch, ToolError> {
        let name = request.agent.unwrap_or(request.default_agent);
        let Some(definition) = self.get(name) else {
            let known: Vec<&str> = self.names().collect();
            let subject = if request.agent.is_some() { "agent" } else { "default agent" };
            return Err(ToolError::new(
                ErrorCode::UnknownAgent,
                format!("No definition for {subject} `{name}`; known agents: {}.", known.join(", ")),
            ));
        };
        if request.args.len() > MAX_EXTRA_ARGS {
            return Err(ToolError::new(
                ErrorCode::InvalidInput,
                format!("At most {MAX_EXTRA_ARGS} extra arguments are allowed, got {}.", request.args.len()),
            ));
        }
        let prompt = request.prompt.filter(|prompt| !prompt.is_empty());
        if prompt.is_some_and(|prompt| prompt.contains('\0'))
            || request.args.iter().any(|argument| argument.contains('\0'))
        {
            return Err(ToolError::new(
                ErrorCode::InvalidInput,
                "A NUL character cannot be passed to a program in the prompt or an argument.",
            ));
        }

        let mut argv = definition.command.clone();
        argv.extend(definition.status_args.iter().cloned());
        if request.mode.is_bypass() {
            argv.extend(definition.bypass_args.iter().cloned());
        }
        argv.extend(request.args.iter().cloned());
        // A definition without prompt arguments starts its agent without the
        // prompt: its program has no form in which every prompt stays one.
        // A definition may also hand over only some prompts.
        let prompt =
            prompt.filter(|prompt| !definition.prompt_args.is_empty() && handed_over(definition, prompt));
        if let Some(prompt) = prompt {
            // The placeholder appears exactly once in the definition; the
            // prompt's own text is never searched or replaced.
            argv.extend(
                definition.prompt_args.iter().map(|part| part.replacen(PROMPT_PLACEHOLDER, prompt, 1)),
            );
        }
        Ok(Launch {
            agent: definition.name.clone(),
            argv,
            bypass: request.mode.is_bypass() && !definition.bypass_args.is_empty(),
            prompt_sent: prompt.is_some(),
        })
    }
}
