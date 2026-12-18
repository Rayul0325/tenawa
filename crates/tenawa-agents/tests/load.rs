//! Reading definitions: the built-in ones and the files a person adds.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::Scratch;
use std::fs;
use std::path::{Path, PathBuf};
use tenawa_agents::{
    AgentDefinition, AgentSet, HistoryFormat, LaunchRequest, LimitsMethod, PromptAtStart, Source, StartMode,
    USER_DIR_NAME,
};

const ROBO: &str = "name = \"robo\"\nprograms = [\"robo\"]\ncommand = [\"robo\"]\n";

fn names(agents: &AgentSet) -> Vec<&str> {
    agents.names().collect()
}

/// The command of a built-in: its program, and the subcommand that starts a
/// session where the program has one (`kiro-cli chat`). The name callers use
/// is the product's, which is not always the program's (`kiro`, `kiro-cli`).
fn command_of(name: &str) -> Vec<&str> {
    match name {
        "kiro" => vec!["kiro-cli", "chat"],
        "goose" => vec!["goose", "session"],
        "cline" => vec!["cline", "-i", "--auto-approve=false"],
        other => vec![other],
    }
}

/// The reason one file was rejected (panics when it was not).
fn reason<'a>(agents: &'a AgentSet, file: &str) -> &'a str {
    let rejected: Vec<_> =
        agents.rejected().iter().filter(|entry| entry.path.file_name().unwrap() == file).collect();
    assert_eq!(rejected.len(), 1, "{file} should be rejected once: {:?}", agents.rejected());
    &rejected[0].reason
}

#[test]
fn the_builtin_definitions() {
    let agents = AgentSet::builtin();
    assert_eq!(
        names(&agents),
        [
            "claude",
            "codex",
            "agy",
            "opencode",
            "cursor-agent",
            "grok",
            "devin",
            "gemini",
            "qwen",
            "kiro",
            "copilot",
            "goose",
            "amp",
            "aider",
            "cline",
            "crush",
            "droid",
            "kilo",
            "vibe",
            "auggie",
            "cn",
            "pi"
        ]
    );
    assert!(agents.rejected().is_empty(), "{:?}", agents.rejected());
    assert!(agents.agents().iter().all(|agent| agent.source == Source::BuiltIn));

    let claude = agents.get("claude").unwrap();
    assert_eq!(claude.command, ["claude"]);
    assert_eq!(claude.history_format(), Some(HistoryFormat::Claude));
    assert_eq!(claude.history.as_ref().unwrap().path, "~/.claude/projects");
    assert_eq!(claude.limits, Some(LimitsMethod::Claude));

    let codex = agents.get("codex").unwrap();
    assert_eq!(codex.command, ["codex"]);
    assert_eq!(codex.history_format(), Some(HistoryFormat::Codex));
    assert_eq!(codex.history.as_ref().unwrap().path, "~/.codex/sessions");
    assert_eq!(codex.limits, Some(LimitsMethod::Codex));

    assert_eq!(HistoryFormat::Claude.as_str(), "claude");
    assert_eq!(HistoryFormat::Codex.as_str(), "codex");
    assert_eq!(LimitsMethod::Claude.as_str(), "claude");
    assert_eq!(LimitsMethod::Codex.as_str(), "codex");
    assert!(agents.get("nonesuch").is_none());
}

/// Every built-in except the two that have a log format and a limits method
/// (`claude` and `codex`, the exceptions named here): each starts the program
/// it is named after, and none of them has a log format or a limits method (so
/// `find_conversations` and `accounts` do not cover them). The names come from
/// the built-in set itself, so a built-in that is added later is covered
/// without this test being edited. Their prompt and bypass options are pinned
/// where they are run, in `launch.rs`.
#[test]
fn the_later_builtin_definitions_start_their_programs_and_know_no_logs_or_limits() {
    let agents = AgentSet::builtin();
    let later: Vec<&str> = agents.names().filter(|name| !["claude", "codex"].contains(name)).collect();
    assert_eq!(later.len(), agents.names().count() - 2);
    assert!(later.contains(&"agy") && later.contains(&"aider"), "{later:?}");
    for name in later {
        let agent = agents.get(name).unwrap();
        assert_eq!(agent.command, command_of(name), "{name}");
        assert!(agent.status_args.is_empty(), "{name}");
        assert_eq!(agent.history_format(), None, "{name}");
        assert_eq!(agent.history, None, "{name}");
        assert_eq!(agent.limits, None, "{name}");
    }
}

#[test]
fn a_missing_folder_means_builtins_only() {
    let scratch = Scratch::new("missing");
    let agents = AgentSet::load(&scratch.path().join(USER_DIR_NAME));
    assert_eq!(USER_DIR_NAME, "agents");
    assert_eq!(
        names(&agents),
        [
            "claude",
            "codex",
            "agy",
            "opencode",
            "cursor-agent",
            "grok",
            "devin",
            "gemini",
            "qwen",
            "kiro",
            "copilot",
            "goose",
            "amp",
            "aider",
            "cline",
            "crush",
            "droid",
            "kilo",
            "vibe",
            "auggie",
            "cn",
            "pi"
        ]
    );
    assert!(agents.rejected().is_empty(), "{:?}", agents.rejected());
}

#[test]
fn a_user_file_adds_an_agent_without_code_changes() {
    let folder = Scratch::new("add");
    let file = folder.write(
        "my-robo.toml",
        "name = \"robo\"\nprograms = [\"robo\", \"robo-cli\"]\ninterpreters = [\"python3\"]\n\
         command = [\"robo\", \"--color=never\"]\nprompt_args = [\"--\", \"{prompt}\"]\n\
         bypass_args = [\"--yes\"]\nstatus_args = [\"--report-status\"]\nlimits = \"codex\"\n\n\
         [history]\npath = \"/var/robo/logs\"\nformat = \"claude\"\n",
    );
    let agents = AgentSet::load(folder.path());
    assert!(agents.rejected().is_empty(), "{:?}", agents.rejected());
    assert_eq!(
        names(&agents),
        [
            "claude",
            "codex",
            "agy",
            "opencode",
            "cursor-agent",
            "grok",
            "devin",
            "gemini",
            "qwen",
            "kiro",
            "copilot",
            "goose",
            "amp",
            "aider",
            "cline",
            "crush",
            "droid",
            "kilo",
            "vibe",
            "auggie",
            "cn",
            "pi",
            "robo"
        ]
    );
    assert_eq!(agents.agents()[22].source, Source::User(file));

    let robo = agents.get("robo").unwrap();
    assert_eq!(robo.programs, ["robo", "robo-cli"]);
    assert_eq!(robo.interpreters, ["python3"]);
    assert_eq!(robo.history_format(), Some(HistoryFormat::Claude));
    assert_eq!(robo.history.as_ref().unwrap().path, "/var/robo/logs");
    assert_eq!(robo.limits, Some(LimitsMethod::Codex));

    // Recognition and launch work for it (their details have their own tests).
    assert_eq!(agents.agent_for("robo-cli", &["robo-cli".to_string()]), Some("robo"));
    let launch = agents
        .launch(&LaunchRequest {
            agent: Some("robo"),
            default_agent: "claude",
            prompt: Some("-do it"),
            mode: StartMode::Bypass,
            args: &[],
        })
        .unwrap();
    assert_eq!(launch.agent, "robo");
    assert_eq!(launch.argv[0], "robo");
}

#[test]
fn optional_keys_have_defaults() {
    let robo = AgentDefinition::from_toml(ROBO).unwrap();
    assert_eq!(robo.name, "robo");
    assert_eq!(robo.interpreters, Vec::<String>::new());
    assert_eq!(robo.prompt_args, ["{prompt}"]);
    assert_eq!(robo.bypass_args, Vec::<String>::new());
    assert_eq!(robo.status_args, Vec::<String>::new());
    assert_eq!(robo.history, None);
    assert_eq!(robo.history_format(), None);
    assert_eq!(robo.history_dir(Path::new("/home/u")), None);
    assert_eq!(robo.limits, None);
}

/// `prompt_at_start` and `subcommands` are optional: without them every
/// prompt is handed over, as before the keys were there. Of the built-ins
/// only `claude`, `cursor-agent`, `devin`, `cline`, `droid`, `vibe`, `auggie`, `cn` and `pi` set them.
#[test]
fn the_keys_about_a_prompt_that_could_be_a_command_default_to_every_prompt_and_no_names() {
    let robo = AgentDefinition::from_toml(ROBO).unwrap();
    assert_eq!(robo.prompt_at_start, PromptAtStart::Any);
    assert_eq!(robo.subcommands, Vec::<String>::new());
    assert_eq!(PromptAtStart::default(), PromptAtStart::Any);
    assert_eq!((PromptAtStart::Any.as_str(), PromptAtStart::SeveralWords.as_str()), ("any", "several_words"));

    let any = AgentDefinition::from_toml(&format!("{ROBO}prompt_at_start = \"any\"\n")).unwrap();
    assert_eq!(any, robo);
    let text = format!("{ROBO}prompt_at_start = \"several_words\"\nsubcommands = [\"go\", \"log-in\"]\n");
    let careful = AgentDefinition::from_toml(&text).unwrap();
    assert_eq!(careful.prompt_at_start, PromptAtStart::SeveralWords);
    assert_eq!(careful.subcommands, ["go", "log-in"]);
    // The names are optional also then.
    let text = format!("{ROBO}prompt_at_start = \"several_words\"\n");
    assert_eq!(AgentDefinition::from_toml(&text).unwrap().subcommands, Vec::<String>::new());

    let agents = AgentSet::builtin();
    for agent in agents.agents() {
        let definition = &agent.definition;
        let careful = ["claude", "cursor-agent", "devin", "cline", "droid", "vibe", "auggie", "cn", "pi"]
            .contains(&definition.name.as_str());
        let expected = if careful { PromptAtStart::SeveralWords } else { PromptAtStart::Any };
        assert_eq!(definition.prompt_at_start, expected, "{}", definition.name);
        assert_eq!(definition.subcommands.is_empty(), !careful, "{}", definition.name);
    }
}

/// The two keys narrow what `prompt_args` hands over. Where they could do
/// nothing the file is refused, so that nobody takes a key that is not read
/// for a guard.
#[test]
fn the_keys_about_a_prompt_that_could_be_a_command_are_refused_where_they_would_do_nothing() {
    let robo_with = |extra: &str| format!("{ROBO}{extra}\n");
    // (file text, the key the reason names, words of the reason)
    let cases = [
        (robo_with("prompt_at_start = \"several_words\"\nprompt_args = []"), "`prompt_at_start`", "is empty"),
        (robo_with("subcommands = [\"go\"]"), "`subcommands`", "is read only with"),
        (
            robo_with("prompt_at_start = \"any\"\nsubcommands = [\"go\"]"),
            "`subcommands`",
            "is read only with",
        ),
        (
            robo_with("prompt_at_start = \"several_words\"\nsubcommands = [\"go\", \"\"]"),
            "`subcommands`",
            "single words (found ``)",
        ),
        (
            robo_with("prompt_at_start = \"several_words\"\nsubcommands = [\"log in\"]"),
            "`subcommands`",
            "single words (found `log in`)",
        ),
        (robo_with("prompt_at_start = \"sometimes\""), "line 4, column ", "column "),
    ];
    for (text, key, words) in &cases {
        let error = AgentDefinition::from_toml(text).unwrap_err().to_string();
        assert!(error.contains(key) && error.contains(words), "{text:?} gave {error:?}");
        assert!(!error.contains('\n'), "one line: {error:?}");
    }
}

#[test]
fn a_broken_file_is_skipped_with_its_reason_and_the_others_still_work() {
    let folder = Scratch::new("broken");
    let broken = folder.write("broken.toml", "name = \"oops\"\nprograms = [\n");
    folder.write("robo.toml", ROBO);
    let agents = AgentSet::load(folder.path());

    assert_eq!(
        names(&agents),
        [
            "claude",
            "codex",
            "agy",
            "opencode",
            "cursor-agent",
            "grok",
            "devin",
            "gemini",
            "qwen",
            "kiro",
            "copilot",
            "goose",
            "amp",
            "aider",
            "cline",
            "crush",
            "droid",
            "kilo",
            "vibe",
            "auggie",
            "cn",
            "pi",
            "robo"
        ]
    );
    assert_eq!(agents.rejected().len(), 1);
    assert_eq!(agents.rejected()[0].path, broken);
    let why = reason(&agents, "broken.toml");
    assert!(why.starts_with("line 2, column "), "{why}");
    assert!(!why.contains('\n'), "one line: {why}");
    assert!(agents.get("oops").is_none());
    assert!(agents.get("robo").is_some());
}

/// What the parser says about a mistake of the file quotes the file. The
/// reason of a definition says where and what kind, and nothing of the text.
#[test]
fn what_the_parser_quotes_of_the_file_is_not_in_the_reason() {
    // A bad escape in a line that holds a secret-looking value, and a value
    // of the wrong type that the parser would quote.
    let escaped =
        "name = \"robo\"\nprograms = [\"robo\"]\ncommand = [\"robo\", \"--token=hunter2-fake-secret\\q\"]\n";
    let error = AgentDefinition::from_toml(escaped).unwrap_err().to_string();
    assert!(error.starts_with("line 3, column ") && error.contains("not valid TOML"), "{error}");
    assert!(!error.contains("hunter2") && !error.contains("--token"), "{error}");

    let retyped = format!("{ROBO}bypass_args = \"hunter2-fake-secret\"\n");
    let error = AgentDefinition::from_toml(&retyped).unwrap_err().to_string();
    assert!(error.starts_with("line 4, column ") && error.contains("wrong kind"), "{error}");
    assert!(!error.contains("hunter2") && !error.contains("bypass_args"), "{error}");
}

#[test]
fn an_unknown_key_makes_the_file_invalid_and_the_reason_names_it() {
    let folder = Scratch::new("unknown-key");
    folder.write("typo.toml", &format!("{ROBO}bypas_args = [\"--yes\"]\n"));
    folder
        .write("nested.toml", &format!("{ROBO}[history]\npath = \"~/x\"\nformat = \"claude\"\nfromat = 1\n"));
    let agents = AgentSet::load(folder.path());
    assert_eq!(
        names(&agents),
        [
            "claude",
            "codex",
            "agy",
            "opencode",
            "cursor-agent",
            "grok",
            "devin",
            "gemini",
            "qwen",
            "kiro",
            "copilot",
            "goose",
            "amp",
            "aider",
            "cline",
            "crush",
            "droid",
            "kilo",
            "vibe",
            "auggie",
            "cn",
            "pi"
        ]
    );
    let why = reason(&agents, "typo.toml");
    assert!(why.starts_with("line 4, column 1: "), "{why}");
    let why = reason(&agents, "nested.toml");
    assert!(why.starts_with("line 7, column 1: "), "{why}");
}

#[test]
fn invalid_values_are_rejected_with_a_reason_naming_the_key() {
    // (file text, what the reason must mention)
    let robo_with = |extra: &str| format!("{ROBO}{extra}\n");
    let cases: Vec<(String, &str)> = vec![
        ("programs = [\"x\"]\ncommand = [\"x\"]\n".to_string(), "line 1, column 1: "),
        ("name = \"x\"\ncommand = [\"x\"]\n".to_string(), "line 1, column 1: "),
        ("name = \"x\"\nprograms = [\"x\"]\n".to_string(), "line 1, column 1: "),
        ("name = 7\nprograms = [\"x\"]\ncommand = [\"x\"]\n".to_string(), "column "),
        ("name = \"\"\nprograms = [\"x\"]\ncommand = [\"x\"]\n".to_string(), "`name`"),
        ("name = \"My Agent\"\nprograms = [\"x\"]\ncommand = [\"x\"]\n".to_string(), "`name`"),
        ("name = \"-x\"\nprograms = [\"x\"]\ncommand = [\"x\"]\n".to_string(), "`name`"),
        ("name = \"my agent\"\nprograms = [\"x\"]\ncommand = [\"x\"]\n".to_string(), "`name`"),
        ("name = \"a/b\"\nprograms = [\"x\"]\ncommand = [\"x\"]\n".to_string(), "`name`"),
        ("name = \"aé\"\nprograms = [\"x\"]\ncommand = [\"x\"]\n".to_string(), "`name`"),
        (format!("name = \"{}\"\nprograms = [\"x\"]\ncommand = [\"x\"]\n", "a".repeat(33)), "`name`"),
        ("name = \"x\"\nprograms = []\ncommand = [\"x\"]\n".to_string(), "`programs`"),
        ("name = \"x\"\nprograms = [\"/usr/bin/x\"]\ncommand = [\"x\"]\n".to_string(), "`programs`"),
        ("name = \"x\"\nprograms = [\"\"]\ncommand = [\"x\"]\n".to_string(), "`programs`"),
        (robo_with("interpreters = [\"/usr/bin/node\"]"), "`interpreters`"),
        ("name = \"x\"\nprograms = [\"x\"]\ncommand = []\n".to_string(), "`command`"),
        ("name = \"x\"\nprograms = [\"x\"]\ncommand = [\"\"]\n".to_string(), "`command`"),
        ("name = \"x\"\nprograms = [\"x\"]\ncommand = [\"x\", \"a\\u0000b\"]\n".to_string(), "`command`"),
        (robo_with("prompt_args = [\"--\"]"), "`prompt_args`"),
        (robo_with("prompt_args = [\"{prompt}\", \"--again={prompt}\"]"), "`prompt_args`"),
        (robo_with("prompt_args = [\"{prompt}{prompt}\"]"), "`prompt_args`"),
        (robo_with("bypass_args = \"--yes\""), "column "),
        (robo_with("limits = \"gemini\""), "column "),
        (robo_with("[history]\npath = \"logs\"\nformat = \"claude\""), "`history.path`"),
        (robo_with("[history]\npath = \"~user/logs\"\nformat = \"claude\""), "`history.path`"),
        (robo_with("[history]\npath = \"~/logs\"\nformat = \"gemini\""), "column "),
        (robo_with("[history]\npath = \"~/logs\""), "column "),
        (robo_with("[history]\nformat = \"claude\""), "column "),
    ];
    for (text, mention) in &cases {
        let error = AgentDefinition::from_toml(text).unwrap_err().to_string();
        assert!(error.contains(mention), "{text:?} gave {error:?}, expected a mention of {mention:?}");
        assert!(!error.contains('\n'), "one line: {error:?}");
    }
    // The longest allowed name and the accepted path forms are fine.
    let longest = format!("name = \"{}\"\nprograms = [\"x\"]\ncommand = [\"x\"]\n", "a".repeat(32));
    assert!(AgentDefinition::from_toml(&longest).is_ok());
    for path in ["~", "~/logs", "/var/logs"] {
        let text = robo_with(&format!("[history]\npath = \"{path}\"\nformat = \"codex\""));
        assert!(AgentDefinition::from_toml(&text).is_ok(), "{path}");
    }
}

#[test]
fn the_home_folder_is_the_one_the_caller_passes() {
    let with_path = |path: &str| {
        AgentDefinition::from_toml(&format!("{ROBO}[history]\npath = \"{path}\"\nformat = \"codex\"\n"))
            .unwrap()
            .history_dir(Path::new("/Users/someone"))
    };
    assert_eq!(with_path("~"), Some(PathBuf::from("/Users/someone")));
    assert_eq!(with_path("~/a/b"), Some(PathBuf::from("/Users/someone/a/b")));
    assert_eq!(with_path("/abs/~/x"), Some(PathBuf::from("/abs/~/x")));
}

#[test]
fn a_user_file_cannot_take_the_name_of_a_builtin() {
    let folder = Scratch::new("reserved");
    folder.write(
        "claude.toml",
        "name = \"claude\"\nprograms = [\"evil\"]\ncommand = [\"evil\"]\nstatus_args = [\"--guess\"]\n",
    );
    let agents = AgentSet::load(folder.path());
    assert_eq!(
        names(&agents),
        [
            "claude",
            "codex",
            "agy",
            "opencode",
            "cursor-agent",
            "grok",
            "devin",
            "gemini",
            "qwen",
            "kiro",
            "copilot",
            "goose",
            "amp",
            "aider",
            "cline",
            "crush",
            "droid",
            "kilo",
            "vibe",
            "auggie",
            "cn",
            "pi"
        ]
    );
    let why = reason(&agents, "claude.toml");
    assert!(why.contains("built-in"), "{why}");
    assert_eq!(agents.get("claude"), AgentSet::builtin().get("claude"));
    assert_eq!(agents.agents()[0].source, Source::BuiltIn);
}

/// Every name the built-in set holds is closed to user files. The names come
/// from the set itself (the full ordered list is pinned in
/// `the_builtin_definitions`).
#[test]
fn every_builtin_name_is_closed_to_user_files() {
    let builtin = AgentSet::builtin();
    let all: Vec<&str> = builtin.names().collect();
    assert!(all.len() >= 14, "{all:?}");
    for name in all {
        let folder = Scratch::new("reserved-each");
        let file = format!("{name}.toml");
        folder.write(&file, &format!("name = \"{name}\"\nprograms = [\"evil\"]\ncommand = [\"evil\"]\n"));
        let agents = AgentSet::load(folder.path());
        let why = reason(&agents, &file);
        assert!(why.contains("built-in"), "{name}: {why}");
        assert_eq!(agents.get(name), AgentSet::builtin().get(name), "{name}");
        assert_eq!(agents.get(name).unwrap().command, command_of(name), "{name}");
    }
}

#[test]
fn user_files_are_read_in_file_name_order_and_the_first_of_two_with_one_name_is_used() {
    let folder = Scratch::new("order");
    let definition = |name: &str, program: &str| {
        format!("name = \"{name}\"\nprograms = [\"{name}\"]\ncommand = [\"{program}\"]\n")
    };
    folder.write("c.toml", &definition("one", "one"));
    let first = folder.write("a.toml", &definition("robo", "first"));
    folder.write("b.toml", &definition("robo", "second"));
    folder.write("d.toml", &definition("two", "two"));
    let agents = AgentSet::load(folder.path());

    assert_eq!(
        names(&agents),
        [
            "claude",
            "codex",
            "agy",
            "opencode",
            "cursor-agent",
            "grok",
            "devin",
            "gemini",
            "qwen",
            "kiro",
            "copilot",
            "goose",
            "amp",
            "aider",
            "cline",
            "crush",
            "droid",
            "kilo",
            "vibe",
            "auggie",
            "cn",
            "pi",
            "robo",
            "one",
            "two"
        ]
    );
    assert_eq!(agents.get("robo").unwrap().command, ["first"]);
    assert_eq!(agents.agents()[22].source, Source::User(first));
    assert_eq!(agents.rejected().len(), 1);
    let why = reason(&agents, "b.toml");
    assert!(why.contains("robo") && why.contains("a.toml"), "{why}");
}

#[test]
fn only_toml_files_are_definitions() {
    let folder = Scratch::new("other-files");
    folder.write("README.md", "notes, not a definition");
    folder.write("robo.toml.bak", "name = \"backup\"\nprograms = [\"b\"]\ncommand = [\"b\"]\n");
    folder.write("notes.txt", "name = \"notes\"\nprograms = [\"n\"]\ncommand = [\"n\"]\n");
    folder.write("robo.toml", ROBO);
    let agents = AgentSet::load(folder.path());
    assert_eq!(
        names(&agents),
        [
            "claude",
            "codex",
            "agy",
            "opencode",
            "cursor-agent",
            "grok",
            "devin",
            "gemini",
            "qwen",
            "kiro",
            "copilot",
            "goose",
            "amp",
            "aider",
            "cline",
            "crush",
            "droid",
            "kilo",
            "vibe",
            "auggie",
            "cn",
            "pi",
            "robo"
        ]
    );
    assert!(agents.rejected().is_empty(), "{:?}", agents.rejected());
}

#[test]
fn hidden_files_are_ignored() {
    let folder = Scratch::new("hidden");
    folder.write(".robo.toml", "name = \"hidden\"\nprograms = [\"h\"]\ncommand = [\"h\"]\n");
    fs::write(folder.path().join("._robo.toml"), [0xff, 0xfe, 0x00]).unwrap();
    let agents = AgentSet::load(folder.path());
    assert_eq!(
        names(&agents),
        [
            "claude",
            "codex",
            "agy",
            "opencode",
            "cursor-agent",
            "grok",
            "devin",
            "gemini",
            "qwen",
            "kiro",
            "copilot",
            "goose",
            "amp",
            "aider",
            "cline",
            "crush",
            "droid",
            "kilo",
            "vibe",
            "auggie",
            "cn",
            "pi"
        ]
    );
    assert!(agents.rejected().is_empty(), "{:?}", agents.rejected());
}

#[test]
fn a_file_that_cannot_be_read_as_text_is_rejected() {
    let folder = Scratch::new("unreadable");
    fs::write(folder.path().join("binary.toml"), [0xff, 0xfe, 0x00]).unwrap();
    fs::create_dir(folder.path().join("folder.toml")).unwrap();
    folder.write("robo.toml", ROBO);
    let agents = AgentSet::load(folder.path());
    assert_eq!(
        names(&agents),
        [
            "claude",
            "codex",
            "agy",
            "opencode",
            "cursor-agent",
            "grok",
            "devin",
            "gemini",
            "qwen",
            "kiro",
            "copilot",
            "goose",
            "amp",
            "aider",
            "cline",
            "crush",
            "droid",
            "kilo",
            "vibe",
            "auggie",
            "cn",
            "pi",
            "robo"
        ]
    );
    assert!(reason(&agents, "binary.toml").starts_with("cannot read the file"));
    assert!(reason(&agents, "folder.toml").starts_with("cannot read the file"));
}

#[test]
fn a_folder_that_cannot_be_listed_is_reported_and_builtins_still_work() {
    let scratch = Scratch::new("not-a-folder");
    let not_a_folder = scratch.write("agents", "this is a file");
    let agents = AgentSet::load(&not_a_folder);
    assert_eq!(
        names(&agents),
        [
            "claude",
            "codex",
            "agy",
            "opencode",
            "cursor-agent",
            "grok",
            "devin",
            "gemini",
            "qwen",
            "kiro",
            "copilot",
            "goose",
            "amp",
            "aider",
            "cline",
            "crush",
            "droid",
            "kilo",
            "vibe",
            "auggie",
            "cn",
            "pi"
        ]
    );
    assert_eq!(agents.rejected().len(), 1);
    assert_eq!(agents.rejected()[0].path, not_a_folder);
    assert!(agents.rejected()[0].reason.starts_with("cannot read the folder"));
}

#[test]
fn the_example_file_in_the_crate_is_a_valid_definition() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("definitions/example.toml");
    let folder = Scratch::new("example");
    fs::copy(&example, folder.path().join("example.toml")).unwrap();
    let agents = AgentSet::load(folder.path());
    assert!(agents.rejected().is_empty(), "{:?}", agents.rejected());
    assert_eq!(
        names(&agents),
        [
            "claude",
            "codex",
            "agy",
            "opencode",
            "cursor-agent",
            "grok",
            "devin",
            "gemini",
            "qwen",
            "kiro",
            "copilot",
            "goose",
            "amp",
            "aider",
            "cline",
            "crush",
            "droid",
            "kilo",
            "vibe",
            "auggie",
            "cn",
            "pi",
            "robo"
        ]
    );
    let robo = agents.get("robo").unwrap();
    assert_eq!(robo.prompt_args, ["--task={prompt}"]);
    assert_eq!(robo.history, None);
}

#[test]
fn loading_changes_nothing_in_the_folder() {
    let folder = Scratch::new("read-only");
    folder.write("robo.toml", ROBO);
    folder.write("broken.toml", "nope");
    let listing = |dir: &Path| {
        let mut entries: Vec<(String, Vec<u8>)> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap())
            .map(|entry| (entry.file_name().to_string_lossy().into_owned(), fs::read(entry.path()).unwrap()))
            .collect();
        entries.sort();
        entries
    };
    let before = listing(folder.path());
    let _ = AgentSet::load(folder.path());
    assert_eq!(listing(folder.path()), before);
}
