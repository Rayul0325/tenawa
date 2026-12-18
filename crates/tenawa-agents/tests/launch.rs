#![cfg(unix)]
//! Building the command that starts an agent, proven by really running a
//! harmless stand-in program through the built argument vector.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::Scratch;
use std::path::Path;
use std::process::{Command, Stdio};
use tenawa_agents::{AgentSet, LaunchRequest, MAX_EXTRA_ARGS, StartMode};
use tenawa_core::ErrorCode;

/// Stand-in agent: writes how many arguments it received, then each one,
/// every item followed by a NUL byte. The arguments reach it straight from
/// the operating system; nothing reads them as shell text.
const STAND_IN: &str = "#!/bin/sh\nprintf '%s\\0' \"$#\" \"$@\"\n";

/// Prompts a shell, an option parser or a template would mangle.
const TRICKY_PROMPTS: &[&str] = &[
    "$HOME",
    "`whoami` and $(whoami)",
    "first line\nsecond line\n",
    "-p --dangerously-skip-permissions",
    "--",
    "--help",
    "it's \"quoted\" and back\\slash",
    "; rm -rf / # | & > < * ? ~ !",
    "  padded with spaces  ",
    "{prompt}",
    "한글 지시 글 🙂",
    "resume",
    "\t",
    "100% sure %s %d \\n",
    "-$HOME `id`\n\"'{prompt}",
];

fn request<'a>(
    agent: Option<&'a str>,
    prompt: Option<&'a str>,
    mode: StartMode,
    args: &'a [String],
) -> LaunchRequest<'a> {
    LaunchRequest { agent, default_agent: "claude", prompt, mode, args }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_string()).collect()
}

/// Run an argument vector as given: no shell, an empty environment, and a
/// `PATH` holding only the stand-in folder (a real agent cannot be found).
/// Returns the arguments the program says it received.
fn run(argv: &[String], bin: &Path) -> Vec<String> {
    let output = Command::new(&argv[0])
        .args(&argv[1..])
        .env_clear()
        .env("PATH", bin)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "stand-in failed: {}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8(output.stdout).unwrap();
    let mut items: Vec<String> = text.split('\0').map(str::to_string).collect();
    assert_eq!(items.pop().as_deref(), Some(""), "output ends with a NUL");
    let count: usize = items.remove(0).parse().unwrap();
    assert_eq!(count, items.len(), "the stand-in counted its arguments");
    items
}

fn stand_ins() -> Scratch {
    let bin = Scratch::new("bin");
    bin.program("claude", STAND_IN);
    bin.program("codex", STAND_IN);
    bin.program("cursor-agent", STAND_IN);
    bin.program("devin", STAND_IN);
    bin.program("cline", STAND_IN);
    bin.program("droid", STAND_IN);
    bin.program("vibe", STAND_IN);
    bin.program("auggie", STAND_IN);
    bin.program("cn", STAND_IN);
    bin.program("pi", STAND_IN);
    bin.program("kiro-cli", STAND_IN);
    for (name, _, _) in WITHOUT_PROMPT_ARGS {
        bin.program(name, STAND_IN);
    }
    for name in ATTACHED.iter().map(|(name, _)| *name).chain(AFTER_MARKER.iter().copied().skip(1)) {
        bin.program(name, STAND_IN);
    }
    bin
}

/// Built-ins that take every prompt as the last argument, after `--`.
/// (`claude`, `cursor-agent`, `devin`, `cline`, `droid`, `vibe`, `auggie`, `cn` and `pi` are not among them: they take only a
/// prompt of several words, see
/// `claude_takes_a_prompt_of_several_words_after_the_marker_in_both_start_modes`,
/// `cursor_agent_takes_a_prompt_of_several_words_behind_agent_and_the_marker_in_both_start_modes` and
/// `devin_takes_a_prompt_of_several_words_after_the_marker_in_both_start_modes` and
/// `cline_takes_a_prompt_of_several_words_in_both_start_modes` and
/// `droid_takes_a_prompt_of_several_words_in_both_start_modes` and
/// `vibe_takes_a_prompt_of_several_words_in_both_start_modes` and
/// `auggie_takes_a_prompt_of_several_words_in_both_start_modes` and
/// `cn_takes_a_prompt_of_several_words_in_both_start_modes` and
/// `pi_takes_a_prompt_of_several_words_in_both_start_modes`.)
const AFTER_MARKER: [&str; 2] = ["codex", "grok"];
/// Built-ins whose definition has no prompt arguments: the prompt is never on
/// their command line. `(agent, the command line of the start mode ask, the
/// options added in the start mode bypass)`.
const WITHOUT_PROMPT_ARGS: [(&str, &[&str], &[&str]); 4] = [
    ("goose", &["goose", "session"], &[]),
    ("amp", &["amp"], &[]),
    ("aider", &["aider"], &["--yes-always"]),
    ("crush", &["crush"], &["--yolo"]),
];
/// Built-ins that take the prompt as the value of an option, attached with `=`.
/// (For `gemini`, `qwen` and `copilot` the `=` form was not probed on the real
/// program: its help was read, the program was not started.)
const ATTACHED: [(&str, &str); 6] = [
    ("agy", "--prompt-interactive="),
    ("opencode", "--prompt="),
    ("gemini", "--prompt-interactive="),
    ("qwen", "--prompt-interactive="),
    ("copilot", "--interactive="),
    ("kilo", "--prompt="),
];

#[test]
fn tricky_prompts_reach_the_builtin_programs_as_one_unchanged_argument() {
    let bin = stand_ins();
    let agents = AgentSet::builtin();
    for agent in AFTER_MARKER {
        for mode in [StartMode::Ask, StartMode::Bypass] {
            for &prompt in TRICKY_PROMPTS {
                let launch = agents.launch(&request(Some(agent), Some(prompt), mode, &[])).unwrap();
                assert!(launch.prompt_sent);
                assert_eq!(launch.argv[0], agent);

                let received = run(&launch.argv, bin.path());
                assert_eq!(received, launch.argv[1..], "{agent} {mode:?} {prompt:?}");
                assert_eq!(received.last().map(String::as_str), Some(prompt), "{agent} {prompt:?}");
                // No other argument is the prompt (the marker aside, for a prompt that is `--`).
                if prompt != "--" {
                    let earlier = &received[..received.len() - 1];
                    assert!(!earlier.iter().any(|argument| argument == prompt), "{agent} {prompt:?}");
                }
            }
        }
    }
}

#[test]
fn builtins_pass_the_prompt_after_the_end_of_options_marker() {
    let agents = AgentSet::builtin();
    for agent in AFTER_MARKER {
        for mode in [StartMode::Ask, StartMode::Bypass] {
            let launch = agents.launch(&request(Some(agent), Some("-rf"), mode, &[])).unwrap();
            let tail = &launch.argv[launch.argv.len() - 2..];
            assert_eq!(tail, ["--", "-rf"], "{agent} {mode:?}");
        }
    }
}

/// `agy` and `opencode` have no positional prompt: the prompt is the value of
/// an option. Attached with `=` it is one argument whatever it starts with,
/// and the program receives it unchanged behind the option's name.
#[test]
fn tricky_prompts_reach_the_builtins_that_take_them_as_an_option_value_in_one_unchanged_argument() {
    let bin = stand_ins();
    let agents = AgentSet::builtin();
    for (agent, option) in ATTACHED {
        for mode in [StartMode::Ask, StartMode::Bypass] {
            for &prompt in TRICKY_PROMPTS {
                let launch = agents.launch(&request(Some(agent), Some(prompt), mode, &[])).unwrap();
                assert!(launch.prompt_sent);
                assert_eq!(launch.argv[0], agent);

                let received = run(&launch.argv, bin.path());
                assert_eq!(received, launch.argv[1..], "{agent} {mode:?} {prompt:?}");
                let last = received.last().unwrap();
                assert_eq!(last.strip_prefix(option), Some(prompt), "{agent} {prompt:?}");
                // The prompt is in that one argument and in no other.
                let earlier = &received[..received.len() - 1];
                assert!(!earlier.iter().any(|argument| argument.contains(option)), "{agent} {prompt:?}");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// A prompt that is the name of a subcommand
//
// The stand-ins below decide between "a subcommand" and "a prompt" the way
// the real programs were seen to (signed out, without a network, 2026-11-25),
// so that a definition's argument form is proven against that behaviour and
// not only as a list of arguments. They print, each item followed by a NUL
// byte: `started` (no prompt), or `prompt` and what they took as the prompt,
// or `subcommand` and its name.

/// Claude Code, Cursor's agent and Devin CLI: the first argument that is no option is
/// run as a subcommand when it names one, ALSO when it stands after `--`
/// (`claude -- mcp` printed the help of `claude mcp`; `cursor-agent -- status`
/// answered "Not logged in"). A subcommand listed in `nested` (Cursor's
/// `agent`) takes a prompt and has no subcommands of its own. `@FIRST@` is
/// what the program does before it reads anything (nothing for Claude Code).
/// `@VALUED@` lists the options that take the next argument as their value
/// (`--permission-mode` of Devin CLI, by its help); the other stand-ins skip an
/// option only. That Devin CLI runs a subcommand also after `--` is an
/// assumption of this stand-in, the harshest case: it was NOT probed.
const RUNS_A_SUBCOMMAND_ALSO_AFTER_THE_MARKER: &str = r#"#!/bin/sh
subs="@SUBS@"; nested="@NESTED@"; valued="@VALUED@"
@FIRST@
while [ $# -gt 0 ]; do case "$1" in --) shift; break ;;
  -*) skip=1; for o in $valued; do if [ "$o" = "$1" ]; then skip=2; fi; done; shift
      if [ $skip = 2 ] && [ $# -gt 0 ]; then shift; fi ;;
  *) break ;; esac; done
if [ $# -eq 0 ]; then printf 'started\0'; exit 0; fi
for s in $nested; do if [ "$s" = "$1" ]; then shift
  while [ $# -gt 0 ]; do case "$1" in --) shift; break ;; -*) shift ;; *) break ;; esac; done
  printf 'prompt\0'; if [ $# -gt 0 ]; then printf '%s\0' "$@"; fi; exit 0; fi; done
for s in $subs; do if [ "$s" = "$1" ]; then printf 'subcommand\0%s\0' "$1"; exit 0; fi; done
printf 'prompt\0'; printf '%s\0' "$@"
"#;

/// What Cursor's agent was seen to do first (2026-11-25, 2026.10.19, signed
/// out, shut in): with the variable `CURSOR_CLI` in its environment it drops an
/// `agent` that stands right after its own name, and reads what is left as if
/// the user had not typed it. Without the variable it keeps it. (Read in the
/// program's code, not probed: this happens only when the start has no bypass
/// option and no extra argument. The stand-in drops it whenever it stands
/// first, which is the harsher case for a definition.)
const CURSOR_CLI_DROPS_A_LEADING_AGENT: &str =
    r#"if [ -n "${CURSOR_CLI:-}" ] && [ "${1:-}" = agent ]; then shift; fi"#;

/// Codex and Grok Build: after `--` every argument is a positional one, never
/// a subcommand (`codex -- completion` and `grok -- version` started the
/// agent); before it, the first argument that is no option may be one.
const READS_NO_SUBCOMMAND_AFTER_THE_MARKER: &str = r#"#!/bin/sh
subs="@SUBS@"
while [ $# -gt 0 ]; do case "$1" in
  --) shift; printf 'prompt\0'; if [ $# -gt 0 ]; then printf '%s\0' "$@"; fi; exit 0 ;;
  -*) shift ;; *) break ;; esac; done
if [ $# -eq 0 ]; then printf 'started\0'; exit 0; fi
for s in $subs; do if [ "$s" = "$1" ]; then printf 'subcommand\0%s\0' "$1"; exit 0; fi; done
printf 'prompt\0'; printf '%s\0' "$@"
"#;

/// Antigravity CLI and OpenCode: the prompt is the value of an option, and an
/// argument that is no option is a subcommand when it names one
/// (`agy --prompt-interactive=changelog --help` printed the help of `agy`).
/// Gemini CLI, Qwen Code and GitHub Copilot CLI get this stand-in as well: that is an ASSUMPTION
/// about them (the `=` form was not probed), and the stand-in is what the
/// definition is run against.
const TAKES_THE_PROMPT_AS_AN_OPTION_VALUE: &str = r#"#!/bin/sh
subs="@SUBS@"; seen=0; value=
for a in "$@"; do case "$a" in
  @OPTION@*) value=${a#@OPTION@}; seen=1 ;;
  -*) ;;
  *) for s in $subs; do if [ "$s" = "$a" ]; then printf 'subcommand\0%s\0' "$a"; exit 0; fi; done ;;
esac; done
if [ $seen = 1 ]; then printf 'prompt\0%s\0' "$value"; else printf 'started\0'; fi
"#;

/// The subcommand names of each built-in's program, from its own help
/// (Claude Code 2.1.331, codex-cli 0.171.0, Antigravity CLI 1.5.16, OpenCode
/// 1.18.22, cursor-agent 2026.10.19 with the hidden ones its script
/// registers, grok 1.0.70, devin 3000.16.16, gemini 0.56.0, qwen 0.22.0, kiro-cli 3.11.0 (the commands of
/// `kiro-cli --help`; `kiro-cli chat --help` lists none), copilot 1.0.127, goose 1.63.0: the commands of `goose --help`, amp 0.0.1797408042-g74cf27: the
/// top-level commands and their aliases of `amp --help`, not the nested ones;
/// aider 0.86.2: none; hidden commands that the help does not list are in the lists too, each found as the definition's comment says (cline `dashboard`, crush `man` `schema`, droid six, kilo `generate`, auggie `logout` `cosmos` `plugin` `models` `git-credential-helper`, cn `serve`); cline 3.0.77: the commands of `cline --help`, with `help`; crush v1.0.0: the commands of `crush --help`; droid 1.35.0: the commands of `droid --help`, with `help`; kilo 7.9.0: the commands of `kilo --help`; vibe 3.2.4: the commands of `vibe --help`, with `update`; auggie 1.3.0: the commands of `auggie --help`, with `help`; cn 1.5.47: the commands of `cn --help`, with `help`; pi 1.10.0: the commands of `pi --help`, with `help`).
const SUBCOMMANDS: [(&str, &str); 22] = [
    (
        "claude",
        "agents attach auth auto-mode doctor gateway import install logs mcp plugin plugins purge respawn rm \
         setup-token stop kill ultrareview update upgrade help",
    ),
    (
        "codex",
        "agents exec review login logout mcp plugin app-server remote-control app completion update doctor \
         sandbox debug apply resume archive delete unarchive fork cloud exec-server features help",
    ),
    (
        "agy",
        "acp agent agents changelog help install mcp mic-serve models plugin plugins remote-control update",
    ),
    (
        "opencode",
        "completion acp mcp attach run debug providers auth agent upgrade uninstall serve web models stats \
         export import github pr session plugin plug db",
    ),
    (
        "cursor-agent",
        "persist install-shell-integration uninstall-shell-integration login logout mcp plugin worker status \
         whoami models team bedrock about update upgrade install acp create-chat generate-rule rule ls resume \
         opus sonnet gpt5 gpt-5 help",
    ),
    (
        "grok",
        "agent clone completions dashboard doctor du export help inspect leader login logout mcp memory \
         models plugin sessions setup trace update usage version worker worktree wrap",
    ),
    (
        "devin",
        "auth mcp models doctor rules skills plugins cloud desktop list ls rm ssh forward update version \
         completion migrate sandbox setup uninstall acp daemon help",
    ),
    ("gemini", "mcp extensions extension skills skill hooks hook gemma"),
    ("qwen", "auth channel extensions hooks mcp review serve sessions update"),
    (
        "kiro",
        "agent chat login logout whoami profile settings diagnostic issue crew mcp powers update integrations help",
    ),
    (
        "copilot",
        "app login help init config update version workflow sessions memories plugin mcp skill instruction lsp \
         sandbox completion",
    ),
    (
        "goose",
        "configure info doctor mcp acp serve session s run recipe skills plugin schedule sched gateway gw update \
         term local-models lm completion help",
    ),
    (
        "amp",
        "version logout account login orb portal net profile runner clone git-setup files top last l report-bug \
         report diagnostics threads t thread tools tool plugins plugin skill skills permissions permission mcp \
         config domains projects spaces space boxes oauth-clients secrets svc usage models update up completions",
    ),
    // Aider has no subcommands: its help has options and one positional `FILE`.
    ("aider", ""),
    (
        "cline",
        "auth config plugin skill connect mcp doctor history h local hook schedule hub update version kanban dashboard help",
    ),
    (
        "crush",
        "completion dirs help login logout logs models plugin projects run server session stats update-providers \
         usage man schema auth plugins",
    ),
    (
        "droid",
        "resume exec acp daemon search find update mcp plugin computer doctor analytics exit-courier \
         record-triage-input session-index-refresh wiki-read wiki-search wiki-upload dataset evals import loop \
         work-item help",
    ),
    (
        "kilo",
        "completion acp mcp attach run debug auth providers agent upgrade uninstall serve models stats export \
         import github pr session plugin plug db console cloud roll-call profile auto remote daemon config \
         worktree generate account help",
    ),
    ("vibe", "mcp config logout update help"),
    (
        "auggie",
        "install remove uninstall update upgrade list config command commands cloud daemon session mcp auth token \
         tokens model login help logout cosmos plugin models git-credential-helper",
    ),
    ("cn", "ls checks review serve help"),
    ("pi", "install remove uninstall update list config auth mcp help"),
];

fn subcommands_of(agent: &str) -> Vec<&'static str> {
    let (_, names) = SUBCOMMANDS.iter().find(|(name, _)| *name == agent).unwrap();
    names.split_whitespace().collect()
}

/// The file name of the program a built-in starts (not always its name).
fn program_of(agent: &str) -> &str {
    match agent {
        "kiro" => "kiro-cli",
        other => other,
    }
}

/// A folder holding, under each built-in's program name, the stand-in of its parser.
fn parser_stand_ins() -> Scratch {
    let bin = Scratch::new("parsers");
    for (agent, names) in SUBCOMMANDS {
        let names = names.split_whitespace().collect::<Vec<_>>().join(" ");
        let text = match agent {
            "claude" => RUNS_A_SUBCOMMAND_ALSO_AFTER_THE_MARKER
                .replace("@NESTED@", "")
                .replace("@FIRST@", "")
                .replace("@VALUED@", ""),
            // Cline CLI: every option of its command line is written attached (`-i`,
            // `--auto-approve=false`), so no option takes the next argument as its value.
            "cline" => RUNS_A_SUBCOMMAND_ALSO_AFTER_THE_MARKER
                .replace("@NESTED@", "")
                .replace("@FIRST@", "")
                .replace("@VALUED@", ""),
            // Droid: the options of its command line that a start carries take no separate value.
            "droid" => RUNS_A_SUBCOMMAND_ALSO_AFTER_THE_MARKER
                .replace("@NESTED@", "")
                .replace("@FIRST@", "")
                .replace("@VALUED@", ""),
            // Vibe: the options of its start take no separate value (`--auto-approve` is a flag).
            "vibe" => RUNS_A_SUBCOMMAND_ALSO_AFTER_THE_MARKER
                .replace("@NESTED@", "")
                .replace("@FIRST@", "")
                .replace("@VALUED@", ""),
            // Augment CLI: no option of its start takes a separate value.
            "auggie" => RUNS_A_SUBCOMMAND_ALSO_AFTER_THE_MARKER
                .replace("@NESTED@", "")
                .replace("@FIRST@", "")
                .replace("@VALUED@", ""),
            // Continue CLI: no option of its start takes a separate value.
            "cn" => RUNS_A_SUBCOMMAND_ALSO_AFTER_THE_MARKER
                .replace("@NESTED@", "")
                .replace("@FIRST@", "")
                .replace("@VALUED@", ""),
            // pi: no option of its start takes a separate value.
            "pi" => RUNS_A_SUBCOMMAND_ALSO_AFTER_THE_MARKER
                .replace("@NESTED@", "")
                .replace("@FIRST@", "")
                .replace("@VALUED@", ""),
            "devin" => RUNS_A_SUBCOMMAND_ALSO_AFTER_THE_MARKER
                .replace("@NESTED@", "")
                .replace("@FIRST@", "")
                .replace("@VALUED@", "--permission-mode"),
            "cursor-agent" => RUNS_A_SUBCOMMAND_ALSO_AFTER_THE_MARKER
                .replace("@NESTED@", "agent")
                .replace("@FIRST@", CURSOR_CLI_DROPS_A_LEADING_AGENT)
                .replace("@VALUED@", ""),
            // `chat` is the subcommand of Kiro CLI that takes the prompt and has no
            // subcommands of its own (`kiro-cli chat --help`), as Cursor's `agent`.
            "kiro" => RUNS_A_SUBCOMMAND_ALSO_AFTER_THE_MARKER
                .replace("@NESTED@", "chat")
                .replace("@FIRST@", "")
                .replace("@VALUED@", ""),
            "codex" | "grok" => READS_NO_SUBCOMMAND_AFTER_THE_MARKER.to_string(),
            "agy" => TAKES_THE_PROMPT_AS_AN_OPTION_VALUE.replace("@OPTION@", "--prompt-interactive="),
            "opencode" | "kilo" => TAKES_THE_PROMPT_AS_AN_OPTION_VALUE.replace("@OPTION@", "--prompt="),
            "gemini" | "qwen" => {
                TAKES_THE_PROMPT_AS_AN_OPTION_VALUE.replace("@OPTION@", "--prompt-interactive=")
            }
            "copilot" => TAKES_THE_PROMPT_AS_AN_OPTION_VALUE.replace("@OPTION@", "--interactive="),
            // No prompt arguments: there is no way a prompt reaches it, so no stand-in.
            "goose" | "amp" | "aider" | "crush" => continue,
            other => panic!("no parser stand-in for {other}"),
        };
        bin.program(program_of(agent), &text.replace("@SUBS@", &names));
    }
    bin
}

/// Run an argument vector on a parser stand-in and return what it printed.
fn parsed(argv: &[String], bin: &Path) -> Vec<String> {
    parsed_with(argv, bin, &[])
}

/// The same with these variables in the environment (and no other).
fn parsed_with(argv: &[String], bin: &Path, environment: &[(&str, &str)]) -> Vec<String> {
    let output = Command::new(&argv[0])
        .args(&argv[1..])
        .env_clear()
        .env("PATH", bin)
        .envs(environment.iter().copied())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "stand-in failed: {}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8(output.stdout).unwrap();
    let mut items: Vec<String> = text.split('\0').map(str::to_string).collect();
    assert_eq!(items.pop().as_deref(), Some(""), "output ends with a NUL");
    items
}

/// A prompt handed over by a chat app must never be RUN. For every built-in
/// that takes EVERY prompt at its start (`claude`, `cursor-agent`, `devin`, `cline`, `droid`, `vibe`, `auggie`, `cn` and `pi` take
/// only a prompt of several words, tested below): a prompt that is exactly the name
/// of one of the program's subcommands (and a few that look like options)
/// arrives as the prompt, on a stand-in that decides as the real program does.
#[test]
fn a_prompt_that_names_a_subcommand_of_the_program_is_taken_as_a_prompt_and_runs_nothing() {
    let bin = parser_stand_ins();
    let agents = AgentSet::builtin();
    for agent in ["codex", "agy", "opencode", "grok", "gemini", "qwen", "copilot", "kilo"] {
        let mut prompts = subcommands_of(agent);
        prompts.extend(["--", "-x", "--help", "--version", " ", "help me"]);
        for mode in [StartMode::Ask, StartMode::Bypass] {
            for &prompt in &prompts {
                let launch = agents.launch(&request(Some(agent), Some(prompt), mode, &[])).unwrap();
                assert!(launch.prompt_sent, "{agent} {prompt:?}");
                assert_eq!(
                    parsed(&launch.argv, bin.path()),
                    ["prompt", prompt],
                    "{agent} {mode:?} {prompt:?}"
                );
            }
        }
    }
}

// Claude Code has no argument form in which every prompt stays a prompt: it
// runs its first argument as a subcommand when that names one, also after
// `--`, has no option that carries the first prompt and no subcommand that
// only starts a session. So the built-in definition hands over only a prompt
// that cannot be read as a command name (`prompt_at_start = "several_words"`),
// and the caller sends any other prompt with `say`.
//
// For an argument of several words the stand-in decides by the whole
// argument, as the program is believed to: that was read, not seen.

/// Prompts of several words: whitespace between two other characters.
const SEVERAL_WORDS: &[&str] = &[
    "fix the failing test",
    "`whoami` and $(whoami)",
    "first line\nsecond line\n",
    "it's \"quoted\" and back\\slash",
    "; rm -rf / # | & > < * ? ~ !",
    "  padded with spaces  ",
    "한글 지시 글 🙂",
    "100% sure %s %d \\n",
    "$HOME `id`\n\"'{prompt}",
    "a\tb",
    "Update the readme",
    "not -x an option",
];

/// Prompts of one word that is the name of no subcommand of Claude Code or of
/// Cursor's agent. (Whitespace at the ends and U+FEFF are tested by
/// `whitespace_at_the_ends_of_a_prompt_makes_no_word` and
/// `u_feff_stands_between_words_like_whitespace`, each on its own.)
const ONE_WORD: &[&str] =
    &["hello-not-a-command", "$HOME", "--", "-p", "--help", "{prompt}", "한글", "agent", "word"];

/// What the built-in `agent` is started with when the prompt is held back:
/// nothing of the prompt, in both start modes, also with extra arguments.
fn without_a_prompt(agents: &AgentSet, agent: &str, bypass_options: &[&str], prompt: &str) {
    let ask = agents.launch(&request(Some(agent), Some(prompt), StartMode::Ask, &[])).unwrap();
    assert_eq!(ask.argv, [agent], "{agent} {prompt:?}");
    assert!(!ask.prompt_sent, "{agent} {prompt:?}");
    let bypass = agents.launch(&request(Some(agent), Some(prompt), StartMode::Bypass, &[])).unwrap();
    let expected: Vec<&str> = [agent].into_iter().chain(bypass_options.iter().copied()).collect();
    assert_eq!(bypass.argv, expected, "{agent} {prompt:?}");
    assert!(bypass.bypass && !bypass.prompt_sent, "{agent} {prompt:?}");
    let extra = strings(&["--model", "m"]);
    let with_extra = agents.launch(&request(Some(agent), Some(prompt), StartMode::Ask, &extra)).unwrap();
    assert_eq!(with_extra.argv, [agent, "--model", "m"], "{agent} {prompt:?}");
    assert!(!with_extra.prompt_sent, "{agent} {prompt:?}");
}

/// What `claude` is started with when the prompt is held back.
fn claude_without_a_prompt(agents: &AgentSet, prompt: &str) {
    without_a_prompt(agents, "claude", &["--dangerously-skip-permissions"], prompt);
}

/// What `cursor-agent` is started with when the prompt is held back.
fn cursor_agent_without_a_prompt(agents: &AgentSet, prompt: &str) {
    without_a_prompt(agents, "cursor-agent", &["--force"], prompt);
}

/// What `devin` is started with when the prompt is held back.
fn devin_without_a_prompt(agents: &AgentSet, prompt: &str) {
    without_a_prompt(agents, "devin", &["--permission-mode", "dangerous"], prompt);
}

/// A prompt of several words is on the command line of `claude`, behind
/// `--`, unchanged, and a program that decides as Claude Code was seen to
/// takes it as a prompt.
#[test]
fn claude_takes_a_prompt_of_several_words_after_the_marker_in_both_start_modes() {
    let (bin, parsers) = (stand_ins(), parser_stand_ins());
    let agents = AgentSet::builtin();
    assert_eq!(agents.get("claude").unwrap().prompt_args, ["--", "{prompt}"]);
    for &prompt in SEVERAL_WORDS {
        for (mode, fixed) in [
            (StartMode::Ask, vec!["claude"]),
            (StartMode::Bypass, vec!["claude", "--dangerously-skip-permissions"]),
        ] {
            let launch = agents.launch(&request(Some("claude"), Some(prompt), mode, &[])).unwrap();
            assert!(launch.prompt_sent, "{mode:?} {prompt:?}");
            let expected: Vec<&str> = fixed.into_iter().chain(["--", prompt]).collect();
            assert_eq!(launch.argv, expected, "{mode:?} {prompt:?}");
            assert_eq!(run(&launch.argv, bin.path()), launch.argv[1..], "{mode:?} {prompt:?}");
            assert_eq!(parsed(&launch.argv, parsers.path()), ["prompt", prompt], "{mode:?} {prompt:?}");
        }
    }
}

/// A prompt of one word could be the name of a subcommand, of this version
/// of the program or of a later one: it is never on the command line.
#[test]
fn claude_is_started_without_a_prompt_of_one_word() {
    let bin = parser_stand_ins();
    let agents = AgentSet::builtin();
    for &prompt in ONE_WORD.iter().chain(&subcommands_of("claude")) {
        claude_without_a_prompt(&agents, prompt);
    }
    let started = agents.launch(&request(Some("claude"), Some("purge"), StartMode::Ask, &[])).unwrap();
    assert_eq!(parsed(&started.argv, bin.path()), ["started"]);
    // Why: behind `--` that program runs such a word (the real one printed the
    // help of `claude mcp` for `claude -- mcp`).
    let after_marker: Vec<String> = strings(&["claude", "--", "purge"]);
    assert_eq!(parsed(&after_marker, bin.path()), ["subcommand", "purge"]);
    // And the same form is safe where the program does not read a subcommand there.
    let after_marker: Vec<String> = strings(&["codex", "--", "resume"]);
    assert_eq!(parsed(&after_marker, bin.path()), ["prompt", "resume"]);
}

/// A caution, not something that was seen: a prompt of several words whose
/// first word is the name of a subcommand is held back too, for every name
/// the definition lists, and the definition lists every name of the program.
#[test]
fn claude_is_started_without_a_prompt_whose_first_word_names_a_subcommand() {
    let agents = AgentSet::builtin();
    for name in subcommands_of("claude") {
        for prompt in [format!("{name} the thing"), format!("{name}\nand more"), format!("{name}\t-x")] {
            claude_without_a_prompt(&agents, &prompt);
        }
    }
    // Only the first word, and only the name as the program spells it.
    for prompt in ["please update the readme", "Update the readme", "updates are due", "mcp-list now"] {
        let launch = agents.launch(&request(Some("claude"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["claude", "--", prompt]);
    }
}

/// A caution as well: a prompt of several words whose first word starts with
/// `-` is held back, although it would stand behind `--`. That Claude Code
/// reads no option there is what its help says; it was not seen.
#[test]
fn claude_is_started_without_a_prompt_that_starts_with_a_dash() {
    let agents = AgentSet::builtin();
    for prompt in [
        "-p --dangerously-skip-permissions",
        "-$HOME `id`\n\"'{prompt}",
        "-- mcp",
        "- first item\n- second item",
        "--help me",
    ] {
        claude_without_a_prompt(&agents, prompt);
    }
    // Only at the start of the first word.
    for prompt in ["a -x b", "well-known words"] {
        let launch = agents.launch(&request(Some("claude"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["claude", "--", prompt]);
    }
}

/// The composed property, for `claude`, and the reason U+FEFF counts as what
/// stands between words and leading whitespace makes no word: no prompt that a
/// program could read as a command or an option once it has cut whitespace and
/// U+FEFF from the ends of the argument reaches the command line. Each case
/// is held back by two of the rules together, so taking either out fails this
/// test as well as the test of that rule on its own.
#[test]
fn no_prompt_that_trims_to_a_command_or_an_option_reaches_the_command_line_of_claude() {
    let agents = AgentSet::builtin();
    let name = "mcp";
    for prompt in [
        format!("\u{feff}{name}"),
        format!("\u{feff} {name}"),
        format!("{name}\u{feff}"),
        format!("\u{feff}{name} list"),
        format!("  {name}\nand more"),
        "\u{feff}-x now".to_string(),
        "  --help me".to_string(),
        "\u{feff} -p".to_string(),
        format!("\n{name}\t"),
    ] {
        claude_without_a_prompt(&agents, &prompt);
    }
}

// Cursor's agent has the same rule as Claude Code, for a reason of its own.
// Behind its own subcommand `agent --` every word was seen to stay a prompt
// (2026.10.19, signed out and shut in), but with the variable `CURSOR_CLI` in
// the program's environment it drops an `agent` that stands right after its
// own name, and `cursor-agent agent -- status` then ran `status` (seen by an
// independent review on 2026-11-25). Who sets the variable is not known. A
// prompt of one word is therefore never put on the command line, whatever the
// environment holds; a prompt of several words cannot equal a subcommand name
// as a whole argument, which is believed, as for Claude Code, and was not
// probed for this program.

/// A prompt of several words is on the command line of `cursor-agent`, as
/// `agent`, `--` and the prompt unchanged, after the fixed arguments, and a
/// program that decides as Cursor's agent was seen to takes it as a prompt,
/// with the variable in its environment and without it.
#[test]
fn cursor_agent_takes_a_prompt_of_several_words_behind_agent_and_the_marker_in_both_start_modes() {
    let (bin, parsers) = (stand_ins(), parser_stand_ins());
    let agents = AgentSet::builtin();
    assert_eq!(agents.get("cursor-agent").unwrap().prompt_args, ["agent", "--", "{prompt}"]);
    // An option without a value: the stand-ins skip an option, not what follows it.
    let extra = strings(&["--trace"]);
    for &prompt in
        SEVERAL_WORDS.iter().chain(&["please update the readme", "stats of things", "mcp-list now"])
    {
        for (mode, fixed, args) in [
            (StartMode::Ask, vec!["cursor-agent"], &[][..]),
            (StartMode::Bypass, vec!["cursor-agent", "--force"], &[][..]),
            (StartMode::Ask, vec!["cursor-agent", "--trace"], &extra[..]),
        ] {
            let launch = agents.launch(&request(Some("cursor-agent"), Some(prompt), mode, args)).unwrap();
            assert!(launch.prompt_sent, "{mode:?} {prompt:?}");
            let expected: Vec<&str> = fixed.into_iter().chain(["agent", "--", prompt]).collect();
            assert_eq!(launch.argv, expected, "{mode:?} {prompt:?}");
            assert_eq!(run(&launch.argv, bin.path()), launch.argv[1..], "{mode:?} {prompt:?}");
            for environment in [&[][..], &[("CURSOR_CLI", "1")][..]] {
                assert_eq!(
                    parsed_with(&launch.argv, parsers.path(), environment),
                    ["prompt", prompt],
                    "{mode:?} {prompt:?} {environment:?}"
                );
            }
        }
    }
}

/// A prompt of one word is never on the command line of `cursor-agent`: for
/// every name of a subcommand the program has and for an ordinary word.
#[test]
fn cursor_agent_is_started_without_a_prompt_of_one_word() {
    let agents = AgentSet::builtin();
    for &prompt in ONE_WORD.iter().chain(&subcommands_of("cursor-agent")) {
        cursor_agent_without_a_prompt(&agents, prompt);
    }
}

/// A caution, not something that was seen: a prompt of several words whose
/// first word is the name of a subcommand is held back too, for every name
/// the definition lists, and the definition lists every name of the program.
#[test]
fn cursor_agent_is_started_without_a_prompt_whose_first_word_names_a_subcommand() {
    let agents = AgentSet::builtin();
    for name in subcommands_of("cursor-agent") {
        for prompt in [format!("{name} the thing"), format!("{name}\nand more"), format!("{name}\t-x")] {
            cursor_agent_without_a_prompt(&agents, &prompt);
        }
    }
    // Only the first word, and only the name as the program spells it.
    for prompt in ["please login first", "Status of things", "statuses are due", "agent fix the thing"] {
        let launch =
            agents.launch(&request(Some("cursor-agent"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["cursor-agent", "agent", "--", prompt]);
    }
}

/// A caution as well: a prompt of several words whose first word starts with
/// `-` is held back, although it would stand behind `--`.
#[test]
fn cursor_agent_is_started_without_a_prompt_that_starts_with_a_dash() {
    let agents = AgentSet::builtin();
    for prompt in
        ["-p --force", "-$HOME `id`\n\"'{prompt}", "-- status", "- first item\n- second item", "--help me"]
    {
        cursor_agent_without_a_prompt(&agents, prompt);
    }
    // Only at the start of the first word.
    for prompt in ["a -x b", "well-known words"] {
        let launch =
            agents.launch(&request(Some("cursor-agent"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["cursor-agent", "agent", "--", prompt]);
    }
}

/// The composed property, for `cursor-agent`, and the reason U+FEFF counts as what
/// stands between words and leading whitespace makes no word: no prompt that a
/// program could read as a command or an option once it has cut whitespace and
/// U+FEFF from the ends of the argument reaches the command line. Each case
/// is held back by two of the rules together, so taking either out fails this
/// test as well as the test of that rule on its own.
#[test]
fn no_prompt_that_trims_to_a_command_or_an_option_reaches_the_command_line_of_cursor_agent() {
    let agents = AgentSet::builtin();
    let name = "status";
    for prompt in [
        format!("\u{feff}{name}"),
        format!("\u{feff} {name}"),
        format!("{name}\u{feff}"),
        format!("\u{feff}{name} list"),
        format!("  {name}\nand more"),
        "\u{feff}-x now".to_string(),
        "  --help me".to_string(),
        "\u{feff} -p".to_string(),
        format!("\n{name}\t"),
    ] {
        cursor_agent_without_a_prompt(&agents, &prompt);
    }
}

/// The point of the rule for Cursor's agent. A stand-in that behaves as the
/// review saw the program WITH `CURSOR_CLI` (it drops a leading `agent`, then
/// runs a first remaining argument that equals a subcommand name, also after
/// `--`) is given every command line the built-in definition can produce for
/// prompts of every kind, in both start modes, with and without extra
/// arguments, with the variable and without it. It never runs a subcommand.
#[test]
fn no_command_line_of_cursor_agent_runs_a_subcommand_whatever_the_environment_holds() {
    let parsers = parser_stand_ins();
    let agents = AgentSet::builtin();
    let names = subcommands_of("cursor-agent");

    // The stand-in is what makes this test mean something: the form the
    // definition had before the rule (every prompt, `agent --` in front) is
    // run as a subcommand with the variable, and is a prompt without it.
    for name in &names {
        let old_form = strings(&["cursor-agent", "agent", "--", name]);
        assert_eq!(parsed_with(&old_form, parsers.path(), &[("CURSOR_CLI", "1")]), ["subcommand", name]);
        assert_eq!(parsed_with(&old_form, parsers.path(), &[]), ["prompt", name]);
    }

    let mut prompts: Vec<String> = names.iter().map(|name| (*name).to_string()).collect();
    prompts.extend(
        ["agent", "word", "--", "-x", "--help", "--version", "help me", "agent help", "hello there"]
            .map(String::from),
    );
    prompts.extend(SEVERAL_WORDS.iter().map(|prompt| (*prompt).to_string()));
    // Padded with what a program may cut from the ends of an argument.
    prompts.extend(["\u{feff}status", "\u{feff}status list", "  status\nand more"].map(String::from));
    for name in &names {
        prompts.push(format!("{name} the thing"));
        prompts.push(format!("agent {name}"));
    }
    // An option without a value: the stand-in skips an option, not what follows it.
    let extra = strings(&["--trace"]);
    let (mut handed, mut held) = (0, 0);
    for prompt in &prompts {
        for (mode, args) in
            [(StartMode::Ask, &[][..]), (StartMode::Bypass, &[][..]), (StartMode::Ask, &extra[..])]
        {
            let launch = agents.launch(&request(Some("cursor-agent"), Some(prompt), mode, args)).unwrap();
            if prompt.contains("status")
                && prompt.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}').starts_with("status")
            {
                // Cut at its ends, it names a subcommand or starts with one: it is held back.
                assert!(!launch.prompt_sent, "{prompt:?}");
            }
            for environment in [&[][..], &[("CURSOR_CLI", "1")][..]] {
                let seen = parsed_with(&launch.argv, parsers.path(), environment);
                assert_ne!(seen[0], "subcommand", "{prompt:?} {mode:?} {args:?} {environment:?}: {seen:?}");
                if launch.prompt_sent {
                    assert_eq!(seen, ["prompt", prompt.as_str()], "{prompt:?} {mode:?} {environment:?}");
                } else {
                    assert_eq!(seen, ["started"], "{prompt:?} {mode:?} {environment:?}");
                }
            }
            if launch.prompt_sent {
                handed += 1;
            } else {
                held += 1;
            }
        }
    }
    // Both kinds of command line were tried.
    assert!(handed > 0 && held > names.len(), "handed over {handed}, held back {held}");
}

// Devin CLI has the claude rule, for a reason of its own: its usage line is
// `devin [OPTIONS] [PATH]... [-- <PROMPT>...] [COMMAND]`, so the prompt must
// stand behind `--` (before it, an argument is a PATH that opens the desktop
// app). Whether a first argument behind `--` that names a subcommand is run as
// that subcommand was NOT probed (a probe could start a paid session on a
// signed-in computer), so the stand-in for Devin CLI is the harshest one: it
// runs such an argument also behind `--`, and takes `--permission-mode` with
// its separate value. Only a prompt of several words is handed over at the
// start, believed (not seen) to be no command name.

/// A prompt of several words is on the command line of `devin`, behind `--`,
/// unchanged, after the fixed arguments, and the harshest stand-in takes it as
/// a prompt, also behind `--permission-mode dangerous`.
#[test]
fn devin_takes_a_prompt_of_several_words_after_the_marker_in_both_start_modes() {
    let (bin, parsers) = (stand_ins(), parser_stand_ins());
    let agents = AgentSet::builtin();
    assert_eq!(agents.get("devin").unwrap().prompt_args, ["--", "{prompt}"]);
    for &prompt in SEVERAL_WORDS {
        for (mode, fixed) in [
            (StartMode::Ask, vec!["devin"]),
            (StartMode::Bypass, vec!["devin", "--permission-mode", "dangerous"]),
        ] {
            let launch = agents.launch(&request(Some("devin"), Some(prompt), mode, &[])).unwrap();
            assert!(launch.prompt_sent, "{mode:?} {prompt:?}");
            let expected: Vec<&str> = fixed.into_iter().chain(["--", prompt]).collect();
            assert_eq!(launch.argv, expected, "{mode:?} {prompt:?}");
            assert_eq!(run(&launch.argv, bin.path()), launch.argv[1..], "{mode:?} {prompt:?}");
            assert_eq!(parsed(&launch.argv, parsers.path()), ["prompt", prompt], "{mode:?} {prompt:?}");
        }
    }
}

/// A prompt of one word could be the name of a subcommand, of this version of
/// the program or of a later one: it is never on the command line.
#[test]
fn devin_is_started_without_a_prompt_of_one_word() {
    let bin = parser_stand_ins();
    let agents = AgentSet::builtin();
    for &prompt in ONE_WORD.iter().chain(&subcommands_of("devin")) {
        devin_without_a_prompt(&agents, prompt);
    }
    let started = agents.launch(&request(Some("devin"), Some("update"), StartMode::Bypass, &[])).unwrap();
    assert_eq!(parsed(&started.argv, bin.path()), ["started"]);
    // Why: the harshest stand-in runs such a word behind `--`.
    let after_marker = strings(&["devin", "--", "update"]);
    assert_eq!(parsed(&after_marker, bin.path()), ["subcommand", "update"]);
    let valued = strings(&["devin", "--permission-mode", "dangerous", "--", "update"]);
    assert_eq!(parsed(&valued, bin.path()), ["subcommand", "update"]);
}

/// A caution: a prompt of several words whose first word is the name of a
/// subcommand is held back too, for every name the definition lists, and the
/// definition lists every command and alias of the program's help.
#[test]
fn devin_is_started_without_a_prompt_whose_first_word_names_a_subcommand() {
    let agents = AgentSet::builtin();
    for name in subcommands_of("devin") {
        for prompt in [format!("{name} the thing"), format!("{name}\nand more"), format!("{name}\t-x")] {
            devin_without_a_prompt(&agents, &prompt);
        }
    }
    // Only the first word, and only the name as the program spells it.
    for prompt in ["please update the readme", "Update the readme", "updates are due", "list-things now"] {
        let launch = agents.launch(&request(Some("devin"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["devin", "--", prompt]);
    }
}

/// A caution as well: a prompt of several words whose first word starts with
/// `-` is held back, although it would stand behind `--`.
#[test]
fn devin_is_started_without_a_prompt_that_starts_with_a_dash() {
    let agents = AgentSet::builtin();
    for prompt in [
        "-p --permission-mode dangerous",
        "-$HOME `id`\n\"'{prompt}",
        "-- mcp",
        "- first item\n- second item",
        "--help me",
    ] {
        devin_without_a_prompt(&agents, prompt);
    }
    // Only at the start of the first word.
    for prompt in ["a -x b", "well-known words"] {
        let launch = agents.launch(&request(Some("devin"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["devin", "--", prompt]);
    }
}

/// The composed property, for `devin`: no prompt that a program could read as
/// a command or an option once it has cut whitespace and U+FEFF from the ends
/// of the argument reaches the command line.
#[test]
fn no_prompt_that_trims_to_a_command_or_an_option_reaches_the_command_line_of_devin() {
    let agents = AgentSet::builtin();
    let name = "mcp";
    for prompt in [
        format!("\u{feff}{name}"),
        format!("\u{feff} {name}"),
        format!("{name}\u{feff}"),
        format!("\u{feff}{name} list"),
        format!("  {name}\nand more"),
        "\u{feff}-x now".to_string(),
        "  --help me".to_string(),
        "\u{feff} -p".to_string(),
        format!("\n{name}\t"),
    ] {
        devin_without_a_prompt(&agents, &prompt);
    }
}

/// `devin` has no status option and one start option for the mode that does
/// not ask: `--permission-mode dangerous` ("auto-approves all tools", by its
/// help), two arguments in this order, in bypass mode only.
#[test]
fn devin_adds_its_permission_mode_for_bypass_and_nothing_for_ask() {
    let agents = AgentSet::builtin();
    assert_eq!(agents.get("devin").unwrap().status_args, Vec::<String>::new());
    let ask = agents.launch(&request(Some("devin"), None, StartMode::Ask, &[])).unwrap();
    assert_eq!(ask.argv, ["devin"]);
    assert!(!ask.bypass && !ask.prompt_sent);
    let bypass = agents.launch(&request(Some("devin"), None, StartMode::Bypass, &[])).unwrap();
    assert_eq!(bypass.argv, ["devin", "--permission-mode", "dangerous"]);
    assert!(bypass.bypass && !bypass.prompt_sent);
}

// ---------------------------------------------------------------------------
// Cline CLI: `cline -i --auto-approve=false [prompt]`. Without `-i` a prompt is
// a one-shot run in yolo mode (by the help), so `-i` is in every start. The
// default of `--auto-approve` is `true`, so `=false` is in every start too, and
// bypass mode adds nothing: the format only appends, so an appended `=true` would
// leave two contradicting values of one option in the argv (which one the program
// takes is not documented and was not seen). A prompt is a positional argument, not behind
// `--`, and the program is believed to run a first operand that names one of
// its commands (the stand-in is the harsh case), so only a prompt of several
// words is handed over.

/// The start without a prompt: the fixed part, which is also what bypass mode
/// starts (it has no option of its own).
const CLINE_ASK: [&str; 3] = ["cline", "-i", "--auto-approve=false"];

/// What `cline` is started with when the prompt is held back: nothing of the
/// prompt, in both start modes, also with extra arguments.
fn cline_without_a_prompt(agents: &AgentSet, prompt: &str) {
    let ask = agents.launch(&request(Some("cline"), Some(prompt), StartMode::Ask, &[])).unwrap();
    assert_eq!(ask.argv, CLINE_ASK, "{prompt:?}");
    assert!(!ask.prompt_sent && !ask.bypass, "{prompt:?}");
    let bypass = agents.launch(&request(Some("cline"), Some(prompt), StartMode::Bypass, &[])).unwrap();
    assert_eq!(bypass.argv, CLINE_ASK, "{prompt:?}");
    assert!(!bypass.bypass && !bypass.prompt_sent, "{prompt:?}");
    let extra = strings(&["--model", "m"]);
    let with_extra = agents.launch(&request(Some("cline"), Some(prompt), StartMode::Ask, &extra)).unwrap();
    assert_eq!(with_extra.argv, ["cline", "-i", "--auto-approve=false", "--model", "m"], "{prompt:?}");
    assert!(!with_extra.prompt_sent, "{prompt:?}");
}

/// A prompt of several words is the last argument, unchanged, after the fixed
/// options (the same in both start modes), and a program that decides as the
/// stand-in takes it as a prompt.
#[test]
fn cline_takes_a_prompt_of_several_words_in_both_start_modes() {
    let (bin, parsers) = (stand_ins(), parser_stand_ins());
    let agents = AgentSet::builtin();
    assert_eq!(agents.get("cline").unwrap().prompt_args, ["{prompt}"]);
    for &prompt in SEVERAL_WORDS {
        for (mode, fixed) in [(StartMode::Ask, CLINE_ASK.to_vec()), (StartMode::Bypass, CLINE_ASK.to_vec())] {
            let launch = agents.launch(&request(Some("cline"), Some(prompt), mode, &[])).unwrap();
            assert!(launch.prompt_sent, "{mode:?} {prompt:?}");
            let expected: Vec<&str> = fixed.into_iter().chain([prompt]).collect();
            assert_eq!(launch.argv, expected, "{mode:?} {prompt:?}");
            assert_eq!(run(&launch.argv, bin.path()), launch.argv[1..], "{mode:?} {prompt:?}");
            assert_eq!(parsed(&launch.argv, parsers.path()), ["prompt", prompt], "{mode:?} {prompt:?}");
        }
    }
}

/// A prompt of one word could be the name of a command, of this version of the
/// program or of a later one: it is never on the command line.
#[test]
fn cline_is_started_without_a_prompt_of_one_word() {
    let bin = parser_stand_ins();
    let agents = AgentSet::builtin();
    for &prompt in ONE_WORD.iter().chain(&subcommands_of("cline")) {
        cline_without_a_prompt(&agents, prompt);
    }
    let started = agents.launch(&request(Some("cline"), Some("update"), StartMode::Bypass, &[])).unwrap();
    assert_eq!(parsed(&started.argv, bin.path()), ["started"]);
    // Why: the stand-in runs such a word as the command it names.
    let word = strings(&["cline", "-i", "--auto-approve=false", "update"]);
    assert_eq!(parsed(&word, bin.path()), ["subcommand", "update"]);
}

/// A caution: a prompt of several words whose first word is the name of a
/// command is held back too, for every name the definition lists, and the
/// definition lists every command and alias of the program's help and the one
/// command (`dashboard`) that the program registers hidden (its comment says where
/// the name was read).
#[test]
fn cline_is_started_without_a_prompt_whose_first_word_names_a_subcommand() {
    let agents = AgentSet::builtin();
    for name in subcommands_of("cline") {
        for prompt in [format!("{name} the thing"), format!("{name}\nand more"), format!("{name}\t-x")] {
            cline_without_a_prompt(&agents, &prompt);
        }
    }
    // Only the first word, and only the name as the program spells it.
    for prompt in
        ["please update the readme", "Update the readme", "updates are due", "history-of things now"]
    {
        let launch = agents.launch(&request(Some("cline"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["cline", "-i", "--auto-approve=false", prompt]);
    }
}

/// A prompt of several words whose first word starts with `-` is held back: it
/// stands without `--`, so the program could read it as an option.
#[test]
fn cline_is_started_without_a_prompt_that_starts_with_a_dash() {
    let agents = AgentSet::builtin();
    for prompt in [
        "-p --auto-approve true",
        "-$HOME `id`\n\"'{prompt}",
        "-- hub",
        "- first item\n- second item",
        "--help me",
        "-y fix it",
    ] {
        cline_without_a_prompt(&agents, prompt);
    }
    // Only at the start of the first word.
    for prompt in ["a -x b", "well-known words"] {
        let launch = agents.launch(&request(Some("cline"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["cline", "-i", "--auto-approve=false", prompt]);
    }
}

/// The composed property, for `cline`: no prompt that a program could read as
/// a command or an option once it has cut whitespace and U+FEFF from the ends
/// of the argument reaches the command line.
#[test]
fn no_prompt_that_trims_to_a_command_or_an_option_reaches_the_command_line_of_cline() {
    let agents = AgentSet::builtin();
    let name = "hub";
    for prompt in [
        format!("\u{feff}{name}"),
        format!("\u{feff} {name}"),
        format!("{name}\u{feff}"),
        format!("\u{feff}{name} list"),
        format!("  {name}\nand more"),
        "\u{feff}-x now".to_string(),
        "  --help me".to_string(),
        "\u{feff} -p".to_string(),
        format!("\n{name}\t"),
    ] {
        cline_without_a_prompt(&agents, &prompt);
    }
}

/// Every start is interactive (`-i`) and asks (`--auto-approve=false`), with
/// and without a prompt, in both start modes: bypass mode adds nothing and the
/// result says `bypass: false`, so that no argv holds two values of
/// `--auto-approve` (which one the program takes is not documented and was not
/// seen), and the program has no status option.
#[test]
fn cline_always_starts_interactive_and_asking_and_has_no_bypass_option() {
    let agents = AgentSet::builtin();
    assert_eq!(agents.get("cline").unwrap().status_args, Vec::<String>::new());
    let ask = agents.launch(&request(Some("cline"), None, StartMode::Ask, &[])).unwrap();
    assert_eq!(ask.argv, CLINE_ASK);
    assert!(!ask.bypass && !ask.prompt_sent);
    let bypass = agents.launch(&request(Some("cline"), None, StartMode::Bypass, &[])).unwrap();
    assert_eq!(bypass.argv, CLINE_ASK);
    assert!(!bypass.bypass && !bypass.prompt_sent);
    assert_eq!(agents.get("cline").unwrap().bypass_args, Vec::<String>::new());
    // With a prompt of several words and an extra argument: the extra one stands before the prompt.
    let extra = strings(&["--model", "m"]);
    let both = agents
        .launch(&request(Some("cline"), Some("fix the failing test"), StartMode::Bypass, &extra))
        .unwrap();
    assert_eq!(both.argv, ["cline", "-i", "--auto-approve=false", "--model", "m", "fix the failing test"]);
    assert!(!both.bypass && both.prompt_sent);
}

/// In no start mode, with or without a prompt or extra arguments, does the argv
/// hold more than one `--auto-approve=` value.
#[test]
fn cline_argv_holds_exactly_one_auto_approve_value_in_every_start_mode() {
    let agents = AgentSet::builtin();
    let extra = strings(&["--model", "m"]);
    for mode in [StartMode::Ask, StartMode::Bypass] {
        for (prompt, args) in
            [(None, &[][..]), (Some("fix the failing test"), &extra[..]), (Some("update"), &[][..])]
        {
            let launch = agents.launch(&request(Some("cline"), prompt, mode, args)).unwrap();
            let values: Vec<&String> =
                launch.argv.iter().filter(|argument| argument.starts_with("--auto-approve")).collect();
            assert_eq!(values, ["--auto-approve=false"], "{mode:?} {prompt:?}");
            assert!(!launch.bypass, "{mode:?} {prompt:?}");
        }
    }
}

// ---------------------------------------------------------------------------
// Droid (Factory CLI): `droid [options] [command] [prompt...]`. The prompt is the
// last argument, as in the help's own example `droid "review app.tsx"`, and the
// program reads a first word that names one of its commands as that command
// (the stand-in is the harsh case), so only a prompt of several words is handed
// over. No option is added for either start mode: the one option that skips all
// permission checks belongs to `droid exec`.

/// What `droid` is started with when the prompt is held back, in both start modes
/// (the same: it has no bypass option), also with extra arguments.
fn droid_without_a_prompt(agents: &AgentSet, prompt: &str) {
    for mode in [StartMode::Ask, StartMode::Bypass] {
        let launch = agents.launch(&request(Some("droid"), Some(prompt), mode, &[])).unwrap();
        assert_eq!(launch.argv, ["droid"], "{mode:?} {prompt:?}");
        assert!(!launch.prompt_sent && !launch.bypass, "{mode:?} {prompt:?}");
    }
    let extra = strings(&["--auto", "low"]);
    let with_extra = agents.launch(&request(Some("droid"), Some(prompt), StartMode::Ask, &extra)).unwrap();
    assert_eq!(with_extra.argv, ["droid", "--auto", "low"], "{prompt:?}");
    assert!(!with_extra.prompt_sent, "{prompt:?}");
}

#[test]
fn droid_takes_a_prompt_of_several_words_in_both_start_modes() {
    let (bin, parsers) = (stand_ins(), parser_stand_ins());
    let agents = AgentSet::builtin();
    assert_eq!(agents.get("droid").unwrap().prompt_args, ["{prompt}"]);
    for &prompt in SEVERAL_WORDS {
        for mode in [StartMode::Ask, StartMode::Bypass] {
            let launch = agents.launch(&request(Some("droid"), Some(prompt), mode, &[])).unwrap();
            assert!(launch.prompt_sent && !launch.bypass, "{mode:?} {prompt:?}");
            assert_eq!(launch.argv, ["droid", prompt], "{mode:?} {prompt:?}");
            assert_eq!(run(&launch.argv, bin.path()), launch.argv[1..], "{mode:?} {prompt:?}");
            assert_eq!(parsed(&launch.argv, parsers.path()), ["prompt", prompt], "{mode:?} {prompt:?}");
        }
    }
}

#[test]
fn droid_is_started_without_a_prompt_of_one_word() {
    let bin = parser_stand_ins();
    let agents = AgentSet::builtin();
    for &prompt in ONE_WORD.iter().chain(&subcommands_of("droid")) {
        droid_without_a_prompt(&agents, prompt);
    }
    let started = agents.launch(&request(Some("droid"), Some("update"), StartMode::Bypass, &[])).unwrap();
    assert_eq!(parsed(&started.argv, bin.path()), ["started"]);
    // Why: the stand-in runs such a word as the command it names.
    assert_eq!(parsed(&strings(&["droid", "update"]), bin.path()), ["subcommand", "update"]);
}

#[test]
fn droid_is_started_without_a_prompt_whose_first_word_names_a_subcommand() {
    let agents = AgentSet::builtin();
    for name in subcommands_of("droid") {
        for prompt in [format!("{name} the thing"), format!("{name}\nand more"), format!("{name}\t-x")] {
            droid_without_a_prompt(&agents, &prompt);
        }
    }
    for prompt in ["please update the readme", "Update the readme", "updates are due", "exec-like things now"]
    {
        let launch = agents.launch(&request(Some("droid"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["droid", prompt]);
    }
}

#[test]
fn droid_is_started_without_a_prompt_that_starts_with_a_dash() {
    let agents = AgentSet::builtin();
    for prompt in [
        "-p --auto high",
        "-$HOME `id`\n\"'{prompt}",
        "-- exec",
        "- first item\n- second item",
        "--skip-permissions-unsafe now",
    ] {
        droid_without_a_prompt(&agents, prompt);
    }
    for prompt in ["a -x b", "well-known words"] {
        let launch = agents.launch(&request(Some("droid"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["droid", prompt]);
    }
}

#[test]
fn no_prompt_that_trims_to_a_command_or_an_option_reaches_the_command_line_of_droid() {
    let agents = AgentSet::builtin();
    let name = "exec";
    for prompt in [
        format!("\u{feff}{name}"),
        format!("\u{feff} {name}"),
        format!("{name}\u{feff}"),
        format!("\u{feff}{name} list"),
        format!("  {name}\nand more"),
        "\u{feff}-x now".to_string(),
        "  --help me".to_string(),
        "\u{feff} -p".to_string(),
        format!("\n{name}\t"),
    ] {
        droid_without_a_prompt(&agents, &prompt);
    }
}

/// `droid` has no option for the start mode `bypass`: its help lists the option
/// that skips all permission checks (`--skip-permissions-unsafe`) only under
/// `droid exec`, which is the non-interactive command, so the mode starts it as
/// `ask` does and the result says `bypass: false`. Neither mode adds `--auto`.
#[test]
fn droid_has_no_bypass_option_so_bypass_mode_starts_it_as_ask_mode_does_and_says_so() {
    let agents = AgentSet::builtin();
    let definition = agents.get("droid").unwrap();
    assert_eq!(definition.bypass_args, Vec::<String>::new());
    assert_eq!(definition.status_args, Vec::<String>::new());
    let extra = strings(&["--auto", "low"]);
    for (prompt, args) in [(None, &[][..]), (Some("fix the failing test"), &[][..]), (Some("hi"), &extra[..])]
    {
        let ask = agents.launch(&request(Some("droid"), prompt, StartMode::Ask, args)).unwrap();
        let bypass = agents.launch(&request(Some("droid"), prompt, StartMode::Bypass, args)).unwrap();
        assert_eq!(bypass.argv, ask.argv, "{prompt:?} {args:?}");
        assert!(!ask.bypass && !bypass.bypass, "{prompt:?} {args:?}");
        for argument in &bypass.argv {
            assert!(
                argument != "--skip-permissions-unsafe" && argument != "--auto" || args == &extra[..],
                "{argument}"
            );
        }
    }
    assert_eq!(agents.launch(&request(Some("droid"), None, StartMode::Bypass, &[])).unwrap().argv, ["droid"]);
}

// ---------------------------------------------------------------------------
// Mistral Vibe: `vibe [OPTIONS] [INITIAL_PROMPT] [COMMAND]`. The prompt is the
// positional argument, the last one, and the program is assumed (not probed) to
// run a first word that names one of its commands, so only a prompt of several
// words is handed over. Bypass adds `--auto-approve` ("Approves all tool calls
// without prompting"); `ask` adds nothing.

/// What `vibe` is started with when the prompt is held back.
fn vibe_without_a_prompt(agents: &AgentSet, prompt: &str) {
    without_a_prompt(agents, "vibe", &["--auto-approve"], prompt);
}

#[test]
fn vibe_takes_a_prompt_of_several_words_in_both_start_modes() {
    let (bin, parsers) = (stand_ins(), parser_stand_ins());
    let agents = AgentSet::builtin();
    assert_eq!(agents.get("vibe").unwrap().prompt_args, ["{prompt}"]);
    for &prompt in SEVERAL_WORDS {
        for (mode, fixed) in
            [(StartMode::Ask, vec!["vibe"]), (StartMode::Bypass, vec!["vibe", "--auto-approve"])]
        {
            let launch = agents.launch(&request(Some("vibe"), Some(prompt), mode, &[])).unwrap();
            assert!(launch.prompt_sent && launch.bypass == mode.is_bypass(), "{mode:?} {prompt:?}");
            let expected: Vec<&str> = fixed.into_iter().chain([prompt]).collect();
            assert_eq!(launch.argv, expected, "{mode:?} {prompt:?}");
            assert_eq!(run(&launch.argv, bin.path()), launch.argv[1..], "{mode:?} {prompt:?}");
            assert_eq!(parsed(&launch.argv, parsers.path()), ["prompt", prompt], "{mode:?} {prompt:?}");
        }
    }
}

#[test]
fn vibe_is_started_without_a_prompt_of_one_word() {
    let bin = parser_stand_ins();
    let agents = AgentSet::builtin();
    for &prompt in ONE_WORD.iter().chain(&subcommands_of("vibe")) {
        vibe_without_a_prompt(&agents, prompt);
    }
    let started = agents.launch(&request(Some("vibe"), Some("update"), StartMode::Bypass, &[])).unwrap();
    assert_eq!(parsed(&started.argv, bin.path()), ["started"]);
    // Why: the stand-in runs such a word as the command it names.
    assert_eq!(parsed(&strings(&["vibe", "--auto-approve", "update"]), bin.path()), ["subcommand", "update"]);
}

#[test]
fn vibe_is_started_without_a_prompt_whose_first_word_names_a_subcommand() {
    let agents = AgentSet::builtin();
    for name in subcommands_of("vibe") {
        for prompt in [format!("{name} the thing"), format!("{name}\nand more"), format!("{name}\t-x")] {
            vibe_without_a_prompt(&agents, &prompt);
        }
    }
    for prompt in
        ["please update the readme", "Update the readme", "updates are due", "config-like things now"]
    {
        let launch = agents.launch(&request(Some("vibe"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["vibe", prompt]);
    }
}

#[test]
fn vibe_is_started_without_a_prompt_that_starts_with_a_dash() {
    let agents = AgentSet::builtin();
    for prompt in
        ["-p fix the bug", "-$HOME `id`\n\"'{prompt}", "-- mcp", "- first item\n- second item", "--yolo now"]
    {
        vibe_without_a_prompt(&agents, prompt);
    }
    for prompt in ["a -x b", "well-known words"] {
        let launch = agents.launch(&request(Some("vibe"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["vibe", prompt]);
    }
}

#[test]
fn no_prompt_that_trims_to_a_command_or_an_option_reaches_the_command_line_of_vibe() {
    let agents = AgentSet::builtin();
    let name = "mcp";
    for prompt in [
        format!("\u{feff}{name}"),
        format!("\u{feff} {name}"),
        format!("{name}\u{feff}"),
        format!("\u{feff}{name} list"),
        format!("  {name}\nand more"),
        "\u{feff}-x now".to_string(),
        "  --help me".to_string(),
        "\u{feff} -p".to_string(),
        format!("\n{name}\t"),
    ] {
        vibe_without_a_prompt(&agents, &prompt);
    }
}

/// Bypass adds the one option and nothing else, with or without a prompt, and
/// never the `--approval-policy` that would also be a way to say it; `ask` adds
/// no option (its default is the program's own setting) and the program has no
/// status option.
#[test]
fn vibe_adds_auto_approve_for_bypass_only() {
    let agents = AgentSet::builtin();
    assert_eq!(agents.get("vibe").unwrap().status_args, Vec::<String>::new());
    let ask = agents.launch(&request(Some("vibe"), None, StartMode::Ask, &[])).unwrap();
    assert_eq!(ask.argv, ["vibe"]);
    assert!(!ask.bypass && !ask.prompt_sent);
    let bypass = agents.launch(&request(Some("vibe"), None, StartMode::Bypass, &[])).unwrap();
    assert_eq!(bypass.argv, ["vibe", "--auto-approve"]);
    assert!(bypass.bypass && !bypass.prompt_sent);
    let extra = strings(&["--model", "m"]);
    let both = agents
        .launch(&request(Some("vibe"), Some("fix the failing test"), StartMode::Bypass, &extra))
        .unwrap();
    assert_eq!(both.argv, ["vibe", "--auto-approve", "--model", "m", "fix the failing test"]);
}

// ---------------------------------------------------------------------------
// Continue CLI: `cn [options] [command] [prompt]`. The prompt is the
// positional argument, the last one, and the program is assumed (not probed) to
// run a first word that names one of its commands, so only a prompt of several
// words is handed over. Bypass adds `--auto` ("Start in auto mode (all tools
// allowed)"); `ask` adds nothing.

/// What `cn` is started with when the prompt is held back.
fn cn_without_a_prompt(agents: &AgentSet, prompt: &str) {
    without_a_prompt(agents, "cn", &["--auto"], prompt);
}

#[test]
fn cn_takes_a_prompt_of_several_words_in_both_start_modes() {
    let (bin, parsers) = (stand_ins(), parser_stand_ins());
    let agents = AgentSet::builtin();
    assert_eq!(agents.get("cn").unwrap().prompt_args, ["{prompt}"]);
    for &prompt in SEVERAL_WORDS {
        for (mode, fixed) in [(StartMode::Ask, vec!["cn"]), (StartMode::Bypass, vec!["cn", "--auto"])] {
            let launch = agents.launch(&request(Some("cn"), Some(prompt), mode, &[])).unwrap();
            assert!(launch.prompt_sent && launch.bypass == mode.is_bypass(), "{mode:?} {prompt:?}");
            let expected: Vec<&str> = fixed.into_iter().chain([prompt]).collect();
            assert_eq!(launch.argv, expected, "{mode:?} {prompt:?}");
            assert_eq!(run(&launch.argv, bin.path()), launch.argv[1..], "{mode:?} {prompt:?}");
            assert_eq!(parsed(&launch.argv, parsers.path()), ["prompt", prompt], "{mode:?} {prompt:?}");
        }
    }
}

#[test]
fn cn_is_started_without_a_prompt_of_one_word() {
    let bin = parser_stand_ins();
    let agents = AgentSet::builtin();
    for &prompt in ONE_WORD.iter().chain(&subcommands_of("cn")) {
        cn_without_a_prompt(&agents, prompt);
    }
    let started = agents.launch(&request(Some("cn"), Some("ls"), StartMode::Bypass, &[])).unwrap();
    assert_eq!(parsed(&started.argv, bin.path()), ["started"]);
    // Why: the stand-in runs such a word as the command it names.
    assert_eq!(parsed(&strings(&["cn", "--auto", "ls"]), bin.path()), ["subcommand", "ls"]);
}

#[test]
fn cn_is_started_without_a_prompt_whose_first_word_names_a_subcommand() {
    let agents = AgentSet::builtin();
    for name in subcommands_of("cn") {
        for prompt in [format!("{name} the thing"), format!("{name}\nand more"), format!("{name}\t-x")] {
            cn_without_a_prompt(&agents, &prompt);
        }
    }
    for prompt in
        ["please update the readme", "Update the readme", "updates are due", "config-like things now"]
    {
        let launch = agents.launch(&request(Some("cn"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["cn", prompt]);
    }
}

#[test]
fn cn_is_started_without_a_prompt_that_starts_with_a_dash() {
    let agents = AgentSet::builtin();
    for prompt in
        ["-p fix the bug", "-$HOME `id`\n\"'{prompt}", "-- ls", "- first item\n- second item", "--yolo now"]
    {
        cn_without_a_prompt(&agents, prompt);
    }
    for prompt in ["a -x b", "well-known words"] {
        let launch = agents.launch(&request(Some("cn"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["cn", prompt]);
    }
}

#[test]
fn no_prompt_that_trims_to_a_command_or_an_option_reaches_the_command_line_of_cn() {
    let agents = AgentSet::builtin();
    let name = "ls";
    for prompt in [
        format!("\u{feff}{name}"),
        format!("\u{feff} {name}"),
        format!("{name}\u{feff}"),
        format!("\u{feff}{name} list"),
        format!("  {name}\nand more"),
        "\u{feff}-x now".to_string(),
        "  --help me".to_string(),
        "\u{feff} -p".to_string(),
        format!("\n{name}\t"),
    ] {
        cn_without_a_prompt(&agents, &prompt);
    }
}

/// Bypass adds the one option and nothing else, with or without a prompt, and
/// never the `--approval-policy` that would also be a way to say it; `ask` adds
/// no option (its default is the program's own setting) and the program has no
/// status option.
#[test]
fn cn_adds_auto_approve_for_bypass_only() {
    let agents = AgentSet::builtin();
    assert_eq!(agents.get("cn").unwrap().status_args, Vec::<String>::new());
    let ask = agents.launch(&request(Some("cn"), None, StartMode::Ask, &[])).unwrap();
    assert_eq!(ask.argv, ["cn"]);
    assert!(!ask.bypass && !ask.prompt_sent);
    let bypass = agents.launch(&request(Some("cn"), None, StartMode::Bypass, &[])).unwrap();
    assert_eq!(bypass.argv, ["cn", "--auto"]);
    assert!(bypass.bypass && !bypass.prompt_sent);
    let extra = strings(&["--model", "m"]);
    let both =
        agents.launch(&request(Some("cn"), Some("fix the failing test"), StartMode::Bypass, &extra)).unwrap();
    assert_eq!(both.argv, ["cn", "--auto", "--model", "m", "fix the failing test"]);
}

// ---------------------------------------------------------------------------
// Augment CLI: `auggie [options] [@files...] [messages...]`. The prompt is the
// last argument, as in the help's example `auggie "List all .ts files in src/"`,
// and the program is assumed (not probed) to run a first word that names one of
// its commands, so only a prompt of several words is handed over. Its help names
// no option that approves all tool calls, so no option is added for either mode.
// (A prompt that starts with `@` is a known gap: see `definitions/auggie.toml`.)

fn auggie_without_a_prompt(agents: &AgentSet, prompt: &str) {
    for mode in [StartMode::Ask, StartMode::Bypass] {
        let launch = agents.launch(&request(Some("auggie"), Some(prompt), mode, &[])).unwrap();
        assert_eq!(launch.argv, ["auggie"], "{mode:?} {prompt:?}");
        assert!(!launch.prompt_sent && !launch.bypass, "{mode:?} {prompt:?}");
    }
    let extra = strings(&["--model", "m"]);
    let with_extra = agents.launch(&request(Some("auggie"), Some(prompt), StartMode::Ask, &extra)).unwrap();
    assert_eq!(with_extra.argv, ["auggie", "--model", "m"], "{prompt:?}");
    assert!(!with_extra.prompt_sent, "{prompt:?}");
}

#[test]
fn auggie_takes_a_prompt_of_several_words_in_both_start_modes() {
    let (bin, parsers) = (stand_ins(), parser_stand_ins());
    let agents = AgentSet::builtin();
    assert_eq!(agents.get("auggie").unwrap().prompt_args, ["{prompt}"]);
    for &prompt in SEVERAL_WORDS {
        for mode in [StartMode::Ask, StartMode::Bypass] {
            let launch = agents.launch(&request(Some("auggie"), Some(prompt), mode, &[])).unwrap();
            assert!(launch.prompt_sent && !launch.bypass, "{mode:?} {prompt:?}");
            assert_eq!(launch.argv, ["auggie", prompt], "{mode:?} {prompt:?}");
            assert_eq!(run(&launch.argv, bin.path()), launch.argv[1..], "{mode:?} {prompt:?}");
            assert_eq!(parsed(&launch.argv, parsers.path()), ["prompt", prompt], "{mode:?} {prompt:?}");
        }
    }
}

#[test]
fn auggie_is_started_without_a_prompt_of_one_word() {
    let bin = parser_stand_ins();
    let agents = AgentSet::builtin();
    for &prompt in ONE_WORD.iter().chain(&subcommands_of("auggie")) {
        auggie_without_a_prompt(&agents, prompt);
    }
    let started = agents.launch(&request(Some("auggie"), Some("update"), StartMode::Bypass, &[])).unwrap();
    assert_eq!(parsed(&started.argv, bin.path()), ["started"]);
    // Why: the stand-in runs such a word as the command it names.
    assert_eq!(parsed(&strings(&["auggie", "update"]), bin.path()), ["subcommand", "update"]);
}

#[test]
fn auggie_is_started_without_a_prompt_whose_first_word_names_a_subcommand() {
    let agents = AgentSet::builtin();
    for name in subcommands_of("auggie") {
        for prompt in [format!("{name} the thing"), format!("{name}\nand more"), format!("{name}\t-x")] {
            auggie_without_a_prompt(&agents, &prompt);
        }
    }
    for prompt in ["please update the readme", "Update the readme", "updates are due", "listing things now"] {
        let launch = agents.launch(&request(Some("auggie"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["auggie", prompt]);
    }
}

#[test]
fn auggie_is_started_without_a_prompt_that_starts_with_a_dash() {
    let agents = AgentSet::builtin();
    for prompt in
        ["-p fix the bug", "-$HOME `id`\n\"'{prompt}", "-- mcp", "- first item\n- second item", "--print now"]
    {
        auggie_without_a_prompt(&agents, prompt);
    }
    for prompt in ["a -x b", "well-known words"] {
        let launch = agents.launch(&request(Some("auggie"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["auggie", prompt]);
    }
}

#[test]
fn no_prompt_that_trims_to_a_command_or_an_option_reaches_the_command_line_of_auggie() {
    let agents = AgentSet::builtin();
    let name = "mcp";
    for prompt in [
        format!("\u{feff}{name}"),
        format!("\u{feff} {name}"),
        format!("{name}\u{feff}"),
        format!("\u{feff}{name} list"),
        format!("  {name}\nand more"),
        "\u{feff}-x now".to_string(),
        "  --help me".to_string(),
        "\u{feff} -p".to_string(),
        format!("\n{name}\t"),
    ] {
        auggie_without_a_prompt(&agents, &prompt);
    }
}

/// `auggie` has no option for the start mode `bypass` (its help names none that
/// approves all tool calls): the mode starts it as `ask` does and the result
/// says `bypass: false`; neither mode adds `--permission` or anything else.
#[test]
fn auggie_has_no_bypass_option_so_bypass_mode_starts_it_as_ask_mode_does_and_says_so() {
    let agents = AgentSet::builtin();
    let definition = agents.get("auggie").unwrap();
    assert_eq!(definition.bypass_args, Vec::<String>::new());
    assert_eq!(definition.status_args, Vec::<String>::new());
    let extra = strings(&["--model", "m"]);
    for (prompt, args) in [(None, &[][..]), (Some("fix the failing test"), &[][..]), (Some("hi"), &extra[..])]
    {
        let ask = agents.launch(&request(Some("auggie"), prompt, StartMode::Ask, args)).unwrap();
        let bypass = agents.launch(&request(Some("auggie"), prompt, StartMode::Bypass, args)).unwrap();
        assert_eq!(bypass.argv, ask.argv, "{prompt:?} {args:?}");
        assert!(!ask.bypass && !bypass.bypass, "{prompt:?} {args:?}");
        assert!(bypass.argv.iter().all(|argument| argument != "--permission"), "{prompt:?}");
    }
    assert_eq!(
        agents.launch(&request(Some("auggie"), None, StartMode::Bypass, &[])).unwrap().argv,
        ["auggie"]
    );
}

// ---------------------------------------------------------------------------
// pi: `pi [options] [--] [@files...] [messages...]`. The prompt is the
// last argument, as in the help's example `pi "List all .ts files in src/"`,
// and the program is assumed (not probed) to run a first word that names one of
// its commands, so only a prompt of several words is handed over. Its help names
// no option for tool approvals, and the program asks for none, so no option is added for either mode.
// (A prompt that starts with `@` is a known gap: see `definitions/pi.toml`.)

fn pi_without_a_prompt(agents: &AgentSet, prompt: &str) {
    for mode in [StartMode::Ask, StartMode::Bypass] {
        let launch = agents.launch(&request(Some("pi"), Some(prompt), mode, &[])).unwrap();
        assert_eq!(launch.argv, ["pi"], "{mode:?} {prompt:?}");
        assert!(!launch.prompt_sent && !launch.bypass, "{mode:?} {prompt:?}");
    }
    let extra = strings(&["--model", "m"]);
    let with_extra = agents.launch(&request(Some("pi"), Some(prompt), StartMode::Ask, &extra)).unwrap();
    assert_eq!(with_extra.argv, ["pi", "--model", "m"], "{prompt:?}");
    assert!(!with_extra.prompt_sent, "{prompt:?}");
}

#[test]
fn pi_takes_a_prompt_of_several_words_in_both_start_modes() {
    let (bin, parsers) = (stand_ins(), parser_stand_ins());
    let agents = AgentSet::builtin();
    assert_eq!(agents.get("pi").unwrap().prompt_args, ["{prompt}"]);
    for &prompt in SEVERAL_WORDS {
        for mode in [StartMode::Ask, StartMode::Bypass] {
            let launch = agents.launch(&request(Some("pi"), Some(prompt), mode, &[])).unwrap();
            assert!(launch.prompt_sent && !launch.bypass, "{mode:?} {prompt:?}");
            assert_eq!(launch.argv, ["pi", prompt], "{mode:?} {prompt:?}");
            assert_eq!(run(&launch.argv, bin.path()), launch.argv[1..], "{mode:?} {prompt:?}");
            assert_eq!(parsed(&launch.argv, parsers.path()), ["prompt", prompt], "{mode:?} {prompt:?}");
        }
    }
}

#[test]
fn pi_is_started_without_a_prompt_of_one_word() {
    let bin = parser_stand_ins();
    let agents = AgentSet::builtin();
    for &prompt in ONE_WORD.iter().chain(&subcommands_of("pi")) {
        pi_without_a_prompt(&agents, prompt);
    }
    let started = agents.launch(&request(Some("pi"), Some("update"), StartMode::Bypass, &[])).unwrap();
    assert_eq!(parsed(&started.argv, bin.path()), ["started"]);
    // Why: the stand-in runs such a word as the command it names.
    assert_eq!(parsed(&strings(&["pi", "update"]), bin.path()), ["subcommand", "update"]);
}

#[test]
fn pi_is_started_without_a_prompt_whose_first_word_names_a_subcommand() {
    let agents = AgentSet::builtin();
    for name in subcommands_of("pi") {
        for prompt in [format!("{name} the thing"), format!("{name}\nand more"), format!("{name}\t-x")] {
            pi_without_a_prompt(&agents, &prompt);
        }
    }
    for prompt in ["please update the readme", "Update the readme", "updates are due", "listing things now"] {
        let launch = agents.launch(&request(Some("pi"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["pi", prompt]);
    }
}

#[test]
fn pi_is_started_without_a_prompt_that_starts_with_a_dash() {
    let agents = AgentSet::builtin();
    for prompt in
        ["-p fix the bug", "-$HOME `id`\n\"'{prompt}", "-- mcp", "- first item\n- second item", "--print now"]
    {
        pi_without_a_prompt(&agents, prompt);
    }
    for prompt in ["a -x b", "well-known words"] {
        let launch = agents.launch(&request(Some("pi"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["pi", prompt]);
    }
}

#[test]
fn no_prompt_that_trims_to_a_command_or_an_option_reaches_the_command_line_of_pi() {
    let agents = AgentSet::builtin();
    let name = "mcp";
    for prompt in [
        format!("\u{feff}{name}"),
        format!("\u{feff} {name}"),
        format!("{name}\u{feff}"),
        format!("\u{feff}{name} list"),
        format!("  {name}\nand more"),
        "\u{feff}-x now".to_string(),
        "  --help me".to_string(),
        "\u{feff} -p".to_string(),
        format!("\n{name}\t"),
    ] {
        pi_without_a_prompt(&agents, &prompt);
    }
}

/// `pi` has no option for the start mode `bypass` (its help has no option for tool
/// approvals: the program asks for none): the mode starts it as `ask` does and the result
/// says `bypass: false`; neither mode adds `--tools` or anything else.
#[test]
fn pi_has_no_bypass_option_so_bypass_mode_starts_it_as_ask_mode_does_and_says_so() {
    let agents = AgentSet::builtin();
    let definition = agents.get("pi").unwrap();
    assert_eq!(definition.bypass_args, Vec::<String>::new());
    assert_eq!(definition.status_args, Vec::<String>::new());
    let extra = strings(&["--model", "m"]);
    for (prompt, args) in [(None, &[][..]), (Some("fix the failing test"), &[][..]), (Some("hi"), &extra[..])]
    {
        let ask = agents.launch(&request(Some("pi"), prompt, StartMode::Ask, args)).unwrap();
        let bypass = agents.launch(&request(Some("pi"), prompt, StartMode::Bypass, args)).unwrap();
        assert_eq!(bypass.argv, ask.argv, "{prompt:?} {args:?}");
        assert!(!ask.bypass && !bypass.bypass, "{prompt:?} {args:?}");
        assert!(bypass.argv.iter().all(|argument| argument != "--tools"), "{prompt:?}");
    }
    assert_eq!(agents.launch(&request(Some("pi"), None, StartMode::Bypass, &[])).unwrap().argv, ["pi"]);
}

// ---------------------------------------------------------------------------
// The parts of the rule, each on a definition of its own so that taking one
// part out fails exactly one test: the built-ins above are tested without
// whitespace at the ends and without U+FEFF.

/// A definition that hands over only a prompt of several words and knows the
/// subcommand `mcp`, put into a set.
fn careful(folder: &Scratch) -> AgentSet {
    folder.write(
        "careful.toml",
        "name = \"careful\"\nprograms = [\"careful\"]\ncommand = [\"careful\"]\n\
         prompt_args = [\"--\", \"{prompt}\"]\nprompt_at_start = \"several_words\"\nsubcommands = [\"mcp\"]\n",
    );
    let agents = AgentSet::load(folder.path());
    assert!(agents.rejected().is_empty(), "{:?}", agents.rejected());
    agents
}

fn handed_over(agents: &AgentSet, prompt: &str) -> bool {
    agents.launch(&request(Some("careful"), Some(prompt), StartMode::Ask, &[])).unwrap().prompt_sent
}

/// Whitespace at the ends of a prompt makes no word: it is not counted as
/// the first word, nor as a second one.
#[test]
fn whitespace_at_the_ends_of_a_prompt_makes_no_word() {
    let folder = Scratch::new("careful-ends");
    let agents = careful(&folder);
    for prompt in [" ", "\t", " padded ", "word\n", "\n\nword"] {
        assert!(!handed_over(&agents, prompt), "{prompt:?}");
    }
    for prompt in ["  two words  ", "\none two\n"] {
        assert!(handed_over(&agents, prompt), "{prompt:?}");
    }
}

/// U+FEFF is no whitespace to Rust, but a program written in JavaScript cuts
/// it from the ends of an argument, so it stands between words like
/// whitespace does. Only between two words here: at the ends of a prompt it is
/// also nothing, and that case rests on this rule and on the one above, so it
/// is in neither test (a test that fails when either is taken out would not
/// say which). Nor is whitespace at the ends of a prompt together with a first
/// word that names a subcommand or starts with `-`.
#[test]
fn u_feff_stands_between_words_like_whitespace() {
    let folder = Scratch::new("careful-feff");
    let agents = careful(&folder);
    for prompt in ["two\u{feff}words", "a\u{feff}b c"] {
        assert!(handed_over(&agents, prompt), "{prompt:?}");
    }
}

/// A definition file of a person may say the same for another program.
#[test]
fn a_definition_with_an_empty_prompt_list_starts_its_agent_without_the_prompt() {
    let folder = Scratch::new("noprompt");
    folder.write(
        "quiet.toml",
        "name = \"quiet\"\nprograms = [\"quiet\"]\ncommand = [\"quiet\", \"--tui\"]\nprompt_args = []\n\
         bypass_args = [\"--yes\"]\n",
    );
    let agents = AgentSet::load(folder.path());
    assert!(agents.rejected().is_empty(), "{:?}", agents.rejected());
    let extra = strings(&["--model", "m"]);
    let launch = agents.launch(&request(Some("quiet"), Some("do it"), StartMode::Bypass, &extra)).unwrap();
    assert_eq!(launch.argv, ["quiet", "--tui", "--yes", "--model", "m"]);
    assert!(!launch.prompt_sent && launch.bypass);
}

/// What each later built-in is started with in the two modes, without a prompt.
#[test]
fn the_later_builtins_add_their_own_option_for_bypass_and_nothing_for_ask() {
    let agents = AgentSet::builtin();
    let expected = [
        ("agy", "--dangerously-skip-permissions"),
        ("opencode", "--auto"),
        ("kilo", "--auto"),
        ("cursor-agent", "--force"),
        ("grok", "--always-approve"),
        ("gemini", "--yolo"),
        ("copilot", "--allow-all"),
    ];
    for (agent, option) in expected {
        let ask = agents.launch(&request(Some(agent), None, StartMode::Ask, &[])).unwrap();
        assert_eq!(ask.argv, [agent], "{agent}");
        assert!(!ask.bypass && !ask.prompt_sent, "{agent}");
        let bypass = agents.launch(&request(Some(agent), None, StartMode::Bypass, &[])).unwrap();
        assert_eq!(bypass.argv, [agent, option], "{agent}");
        assert!(bypass.bypass, "{agent}");
    }
}

/// `crush` is started interactively with no argument at all, and bypass mode
/// adds `--yolo` once: by its help `-y` stops the questions and still blocks
/// dangerous commands, and `-yy` (the option counts) would allow them too. So
/// the start never carries two of them, whatever the prompt and the extra
/// arguments, and a prompt never reaches the command line (the one command that
/// takes a prompt is `crush run`, a one-shot).
#[test]
fn crush_is_started_bare_and_bypass_adds_one_yolo_and_never_two() {
    let agents = AgentSet::builtin();
    let definition = agents.get("crush").unwrap();
    assert_eq!(definition.command, ["crush"]);
    assert_eq!(definition.bypass_args, ["--yolo"]);
    assert!(definition.prompt_args.is_empty());
    let extra = strings(&["--data-dir", "d"]);
    for prompt in [None, Some("fix the failing test"), Some("run"), Some("-y")] {
        let ask = agents.launch(&request(Some("crush"), prompt, StartMode::Ask, &[])).unwrap();
        assert_eq!(ask.argv, ["crush"], "{prompt:?}");
        assert!(!ask.prompt_sent && !ask.bypass, "{prompt:?}");
        let bypass = agents.launch(&request(Some("crush"), prompt, StartMode::Bypass, &extra)).unwrap();
        assert_eq!(bypass.argv, ["crush", "--yolo", "--data-dir", "d"], "{prompt:?}");
        assert!(bypass.bypass && !bypass.prompt_sent, "{prompt:?}");
        let count =
            bypass.argv.iter().filter(|argument| argument.starts_with("--yolo") || *argument == "-y").count();
        assert_eq!(count, 1, "{prompt:?}");
    }
}

/// The help of `qwen` shows no option that turns permission questions off, so
/// its definition has none and asks tenawa to add nothing. What the start mode
/// `bypass` then does: the program is started exactly as in the mode `ask`
/// (with or without a prompt, with or without extra arguments), and the result
/// says `bypass: false`, which is how a caller learns that nothing was added.
#[test]
fn qwen_has_no_bypass_option_so_bypass_mode_starts_it_as_ask_mode_does_and_says_so() {
    let agents = AgentSet::builtin();
    assert_eq!(agents.get("qwen").unwrap().bypass_args, Vec::<String>::new());
    let extra = strings(&["--model", "m"]);
    for (prompt, args) in [(None, &[][..]), (Some("fix the failing test"), &[][..]), (Some("hi"), &extra[..])]
    {
        let ask = agents.launch(&request(Some("qwen"), prompt, StartMode::Ask, args)).unwrap();
        let bypass = agents.launch(&request(Some("qwen"), prompt, StartMode::Bypass, args)).unwrap();
        assert_eq!(bypass.argv, ask.argv, "{prompt:?} {args:?}");
        assert_eq!(bypass.prompt_sent, ask.prompt_sent, "{prompt:?} {args:?}");
        assert!(!ask.bypass && !bypass.bypass, "{prompt:?} {args:?}");
    }
    let bare = agents.launch(&request(Some("qwen"), None, StartMode::Bypass, &[])).unwrap();
    assert_eq!(bare.argv, ["qwen"]);
    let with_prompt = agents.launch(&request(Some("qwen"), Some("hi"), StartMode::Bypass, &[])).unwrap();
    assert_eq!(with_prompt.argv, ["qwen", "--prompt-interactive=hi"]);
    assert!(with_prompt.prompt_sent && !with_prompt.bypass);
}

// Kiro CLI starts its session with `kiro-cli chat [OPTIONS] [INPUT]`. `chat`
// lists no subcommands of its own, so behind `chat --` no word can be run as
// one, and every prompt is handed over. The top-level program does run a
// command name behind `--` in the stand-in (the harshest case, assumed, not
// probed on the real program), which is why `chat` must stay in the command.

/// Every prompt, among them each top-level command name, reaches `kiro-cli` as
/// one unchanged argument behind `chat` and `--`, in both start modes and with
/// an extra argument, and the harshest stand-in takes it as a prompt.
#[test]
fn kiro_takes_every_prompt_behind_chat_and_the_marker_and_runs_nothing() {
    let (bin, parsers) = (stand_ins(), parser_stand_ins());
    let agents = AgentSet::builtin();
    assert_eq!(agents.get("kiro").unwrap().prompt_args, ["--", "{prompt}"]);
    let mut prompts: Vec<&str> = TRICKY_PROMPTS.to_vec();
    prompts.extend(subcommands_of("kiro"));
    prompts.extend(["--", "-x", "--help", "--version", " ", "help me", "chat -- login"]);
    let extra = strings(&["--trace"]);
    for prompt in prompts {
        for (mode, fixed, args) in [
            (StartMode::Ask, vec!["kiro-cli", "chat"], &[][..]),
            (StartMode::Bypass, vec!["kiro-cli", "chat", "--trust-all-tools"], &[][..]),
            (StartMode::Ask, vec!["kiro-cli", "chat", "--trace"], &extra[..]),
        ] {
            let launch = agents.launch(&request(Some("kiro"), Some(prompt), mode, args)).unwrap();
            assert!(launch.prompt_sent, "{mode:?} {prompt:?}");
            let expected: Vec<&str> = fixed.into_iter().chain(["--", prompt]).collect();
            assert_eq!(launch.argv, expected, "{mode:?} {prompt:?}");
            assert_eq!(run(&launch.argv, bin.path()), launch.argv[1..], "{mode:?} {prompt:?}");
            assert_eq!(parsed(&launch.argv, parsers.path()), ["prompt", prompt], "{mode:?} {prompt:?}");
        }
    }
    // Why `chat` is in the command: without it the harshest stand-in runs the word.
    let without_chat = strings(&["kiro-cli", "--", "login"]);
    assert_eq!(parsed(&without_chat, parsers.path()), ["subcommand", "login"]);
    let with_chat = strings(&["kiro-cli", "chat", "--", "login"]);
    assert_eq!(parsed(&with_chat, parsers.path()), ["prompt", "login"]);
}

/// The start without a prompt is `kiro-cli chat`, with the option of its mode
/// that does not ask in bypass mode.
#[test]
fn kiro_starts_the_chat_subcommand_and_adds_its_trust_option_for_bypass_only() {
    let agents = AgentSet::builtin();
    assert_eq!(agents.get("kiro").unwrap().status_args, Vec::<String>::new());
    let ask = agents.launch(&request(Some("kiro"), None, StartMode::Ask, &[])).unwrap();
    assert_eq!(ask.argv, ["kiro-cli", "chat"]);
    assert!(!ask.bypass && !ask.prompt_sent);
    let bypass = agents.launch(&request(Some("kiro"), None, StartMode::Bypass, &[])).unwrap();
    assert_eq!(bypass.argv, ["kiro-cli", "chat", "--trust-all-tools"]);
    assert!(bypass.bypass && !bypass.prompt_sent);
}

/// A definition without prompt arguments starts its agent without the prompt:
/// whatever the prompt is (also the name of one of the program's subcommands),
/// in both start modes and with extra arguments, the command line holds the
/// fixed arguments and the extra ones only, and `prompt_sent` is `false`. Where
/// the program has a way to hand over a text only through another command (as
/// `goose run --text`), the agent is started as in the table and the caller
/// sends the prompt with `say`.
#[test]
fn builtins_without_prompt_arguments_are_started_without_the_prompt_in_both_start_modes() {
    let (bin, agents) = (stand_ins(), AgentSet::builtin());
    let extra = strings(&["--model", "m"]);
    for (agent, command, bypass_options) in WITHOUT_PROMPT_ARGS {
        assert!(agents.get(agent).unwrap().prompt_args.is_empty(), "{agent}");
        let mut prompts: Vec<&str> = TRICKY_PROMPTS.to_vec();
        prompts.extend(subcommands_of(agent));
        prompts.extend(["fix the failing test", "hi", "-x", "--help"]);
        for prompt in prompts {
            for (mode, args) in
                [(StartMode::Ask, &[][..]), (StartMode::Bypass, &[][..]), (StartMode::Ask, &extra[..])]
            {
                let launch = agents.launch(&request(Some(agent), Some(prompt), mode, args)).unwrap();
                let mut expected: Vec<String> = strings(command);
                if mode.is_bypass() {
                    expected.extend(strings(bypass_options));
                }
                expected.extend(args.iter().cloned());
                assert_eq!(launch.argv, expected, "{agent} {mode:?} {prompt:?}");
                assert!(!launch.prompt_sent, "{agent} {mode:?} {prompt:?}");
                assert_eq!(launch.bypass, mode.is_bypass() && !bypass_options.is_empty(), "{agent}");
                assert_eq!(run(&launch.argv, bin.path()), launch.argv[1..], "{agent} {mode:?} {prompt:?}");
            }
        }
        // And without a prompt it is the plain command, with the option of bypass mode.
        let plain = agents.launch(&request(Some(agent), None, StartMode::Ask, &[])).unwrap();
        assert_eq!(plain.argv, command, "{agent}");
        assert!(!plain.prompt_sent && !plain.bypass, "{agent}");
    }
}

/// What the start mode `bypass` starts the built-ins with when their help shows
/// no option that turns permission questions off (`bypass_args` is empty): the
/// same command line as the mode `ask`, and the result says `bypass: false`.
#[test]
fn builtins_without_a_bypass_option_start_in_bypass_mode_as_in_ask_mode_and_say_so() {
    let agents = AgentSet::builtin();
    for (agent, command, bypass_options) in WITHOUT_PROMPT_ARGS {
        if !bypass_options.is_empty() {
            continue;
        }
        assert!(agents.get(agent).unwrap().bypass_args.is_empty(), "{agent}");
        let ask = agents.launch(&request(Some(agent), None, StartMode::Ask, &[])).unwrap();
        let bypass = agents.launch(&request(Some(agent), None, StartMode::Bypass, &[])).unwrap();
        assert_eq!(ask.argv, command, "{agent}");
        assert_eq!(bypass.argv, ask.argv, "{agent}");
        assert!(!ask.bypass && !bypass.bypass, "{agent}");
    }
}

#[test]
fn a_prompt_reaches_a_plain_binary_unchanged() {
    // No shell anywhere, not even inside the stand-in: `printf` prints its one
    // operand through `%s` and ends it with a unit separator byte. The `--`
    // before the format ends printf's own options: without it the `printf`
    // of Ubuntu 26.04 takes a prompt that is `--` for that marker and prints
    // nothing for it (the fourth run on Linux).
    if !Path::new("/usr/bin/printf").is_file() {
        println!("SKIPPED: /usr/bin/printf is not on this computer");
        return;
    }
    let folder = Scratch::new("printf");
    folder.write(
        "echo.toml",
        "name = \"echo\"\nprograms = [\"printf\"]\ncommand = [\"/usr/bin/printf\", \"--\", '%s\\037']\n",
    );
    let agents = AgentSet::load(folder.path());
    assert!(agents.rejected().is_empty(), "{:?}", agents.rejected());
    for &prompt in TRICKY_PROMPTS {
        let launch = agents.launch(&request(Some("echo"), Some(prompt), StartMode::Ask, &[])).unwrap();
        assert_eq!(launch.argv, ["/usr/bin/printf", "--", "%s\\037", prompt]);
        let output = Command::new(&launch.argv[0])
            .args(&launch.argv[1..])
            .env_clear()
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success(), "{prompt:?}");
        assert_eq!(output.stdout, format!("{prompt}\u{1f}").into_bytes(), "{prompt:?}");
    }
}

#[test]
fn a_prompt_attached_to_an_option_stays_inside_that_one_argument() {
    let (bin, folder) = (Scratch::new("attached-bin"), Scratch::new("attached"));
    let stand_in = bin.program("robo", STAND_IN);
    folder.write(
        "robo.toml",
        &format!(
            "name = \"robo\"\nprograms = [\"robo\"]\ncommand = [{:?}, \"--quiet\"]\n\
             prompt_args = [\"--task={{prompt}}\", \"--end\"]\n",
            stand_in.display().to_string()
        ),
    );
    let agents = AgentSet::load(folder.path());
    assert!(agents.rejected().is_empty(), "{:?}", agents.rejected());
    for &prompt in TRICKY_PROMPTS {
        let launch = agents.launch(&request(Some("robo"), Some(prompt), StartMode::Ask, &[])).unwrap();
        let received = run(&launch.argv, bin.path());
        assert_eq!(received, ["--quiet", &format!("--task={prompt}"), "--end"], "{prompt:?}");
    }
}

#[test]
fn the_bypass_option_is_added_in_bypass_mode_only() {
    let agents = AgentSet::builtin();
    let options = [
        ("claude", "--dangerously-skip-permissions"),
        ("codex", "--dangerously-bypass-approvals-and-sandbox"),
    ];
    for (agent, option) in options {
        for prompt in [None, Some("hi")] {
            let ask = agents.launch(&request(Some(agent), prompt, StartMode::Ask, &[])).unwrap();
            assert!(!ask.argv.iter().any(|argument| argument == option), "{agent} ask: {:?}", ask.argv);
            assert!(!ask.bypass, "{agent} ask");

            let bypass = agents.launch(&request(Some(agent), prompt, StartMode::Bypass, &[])).unwrap();
            let count = bypass.argv.iter().filter(|argument| argument.as_str() == option).count();
            assert_eq!(count, 1, "{agent} bypass: {:?}", bypass.argv);
            assert!(bypass.bypass, "{agent} bypass");
        }
    }
}

#[test]
fn codex_gets_no_daemon_on_every_start_and_claude_gets_no_status_option() {
    let agents = AgentSet::builtin();
    // The definitions hold exactly what the rules fix.
    assert_eq!(agents.get("claude").unwrap().status_args, Vec::<String>::new());
    assert_eq!(agents.get("codex").unwrap().status_args, ["--no-daemon"]);
    // And every start carries it.
    for mode in [StartMode::Ask, StartMode::Bypass] {
        for prompt in [None, Some("hi")] {
            let codex = agents.launch(&request(Some("codex"), prompt, mode, &[])).unwrap();
            let count = codex.argv.iter().filter(|argument| argument.as_str() == "--no-daemon").count();
            assert_eq!(count, 1, "{mode:?} {prompt:?}: {:?}", codex.argv);
            let claude = agents.launch(&request(Some("claude"), prompt, mode, &[])).unwrap();
            assert!(!claude.argv.iter().any(|argument| argument == "--no-daemon"));
        }
    }
}

#[test]
fn without_a_prompt_no_prompt_arguments_are_added() {
    let agents = AgentSet::builtin();
    for prompt in [None, Some("")] {
        let launch = agents.launch(&request(Some("claude"), prompt, StartMode::Ask, &[])).unwrap();
        assert!(!launch.argv.iter().any(|argument| argument == "--" || argument.is_empty()), "{prompt:?}");
        assert!(!launch.prompt_sent, "{prompt:?}");
    }
    // Anything else is a prompt, even a single space.
    let sent = agents.launch(&request(Some("codex"), Some(" "), StartMode::Ask, &[])).unwrap();
    assert_eq!(sent.argv.last().map(String::as_str), Some(" "));
    assert!(sent.prompt_sent);
}

#[test]
fn the_parts_come_in_a_fixed_order_and_extra_arguments_pass_through_unchanged() {
    let (bin, folder) = (Scratch::new("order-bin"), Scratch::new("order"));
    let stand_in = bin.program("robo", STAND_IN);
    folder.write(
        "robo.toml",
        &format!(
            "name = \"robo\"\nprograms = [\"robo\"]\ncommand = [{:?}, \"fixed\"]\n\
             status_args = [\"status\"]\nbypass_args = [\"bypass\"]\nprompt_args = [\"before\", \"{{prompt}}\"]\n",
            stand_in.display().to_string()
        ),
    );
    let agents = AgentSet::load(folder.path());
    assert!(agents.rejected().is_empty(), "{:?}", agents.rejected());
    let args = strings(&["--model", "$HOME `x`", "", "-c", "a b\nc"]);
    let launch = agents.launch(&request(Some("robo"), Some("go"), StartMode::Bypass, &args)).unwrap();
    let received = run(&launch.argv, bin.path());

    // The extra arguments arrive together, each one unchanged.
    assert!(received.windows(args.len()).any(|window| window == args), "{received:?}");
    // Whatever is present keeps this order.
    let order = ["fixed", "status", "bypass", "--model", "$HOME `x`", "", "-c", "a b\nc", "before", "go"];
    let ranks: Vec<usize> = received
        .iter()
        .map(|argument| order.iter().position(|known| known == argument).expect("a known argument"))
        .collect();
    assert!(ranks.is_sorted(), "{received:?}");
}

#[test]
fn at_most_20_extra_arguments() {
    let agents = AgentSet::builtin();
    assert_eq!(MAX_EXTRA_ARGS, 20);
    let twenty: Vec<String> = (0..20).map(|n| format!("a{n}")).collect();
    let launch = agents.launch(&request(Some("claude"), None, StartMode::Ask, &twenty)).unwrap();
    assert!(launch.argv.ends_with(&twenty));

    let twenty_one: Vec<String> = (0..21).map(|n| format!("a{n}")).collect();
    let error = agents.launch(&request(Some("claude"), None, StartMode::Ask, &twenty_one)).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn a_nul_character_cannot_be_passed_and_is_refused() {
    let agents = AgentSet::builtin();
    let error = agents.launch(&request(Some("claude"), Some("a\0b"), StartMode::Ask, &[])).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let args = strings(&["ok", "bad\0"]);
    let error = agents.launch(&request(Some("claude"), None, StartMode::Ask, &args)).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn unknown_agent_and_the_default_agent() {
    let agents = AgentSet::builtin();
    let error = agents.launch(&request(Some("nonesuch"), None, StartMode::Ask, &[])).unwrap_err();
    assert_eq!(error.code, ErrorCode::UnknownAgent);
    assert!(error.message.contains("nonesuch"), "{}", error.message);
    assert!(error.message.contains("claude") && error.message.contains("codex"), "{}", error.message);

    // No name: the caller's default agent.
    let request_default = |default_agent| LaunchRequest {
        agent: None,
        default_agent,
        prompt: None,
        mode: StartMode::Ask,
        args: &[],
    };
    let launch = agents.launch(&request_default("codex")).unwrap();
    assert_eq!((launch.agent.as_str(), launch.argv[0].as_str()), ("codex", "codex"));
    // A given name wins over the default.
    let launch = agents.launch(&LaunchRequest { agent: Some("claude"), ..request_default("codex") }).unwrap();
    assert_eq!((launch.agent.as_str(), launch.argv[0].as_str()), ("claude", "claude"));
    // A default that names no definition is the same error.
    let error = agents.launch(&request_default("gone")).unwrap_err();
    assert_eq!(error.code, ErrorCode::UnknownAgent);
    assert!(error.message.contains("gone"), "{}", error.message);
}

#[test]
fn bypass_is_true_only_when_tenawa_added_the_option_of_the_definition() {
    let folder = Scratch::new("nobypass");
    folder.write("plain.toml", "name = \"plain\"\nprograms = [\"plain\"]\ncommand = [\"plain\"]\n");
    let agents = AgentSet::load(folder.path());
    let launch = agents.launch(&request(Some("plain"), Some("hi"), StartMode::Bypass, &[])).unwrap();
    assert!(!launch.bypass, "no bypass option exists, so tenawa adds none");
}

#[test]
fn start_mode_words() {
    assert_eq!(StartMode::parse("ask"), Some(StartMode::Ask));
    assert_eq!(StartMode::parse("bypass"), Some(StartMode::Bypass));
    assert_eq!(StartMode::parse("yolo"), None);
    assert_eq!(StartMode::Ask.as_str(), "ask");
    assert_eq!(StartMode::Bypass.as_str(), "bypass");
    assert_eq!(StartMode::from_bypass(true), StartMode::Bypass);
    assert_eq!(StartMode::from_bypass(false), StartMode::Ask);
    assert!(StartMode::Bypass.is_bypass());
    assert!(!StartMode::Ask.is_bypass());
}
