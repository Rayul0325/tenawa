//! `tenawa agents`: the agent definitions that were read, and the files
//! that were skipped with the reason for each.

use super::{App, CommandSpec, EXIT_OK, Out};
use crate::lang::{Lang, Words, padded};
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Value, json};
use tenawa_agents::{AgentSet, Source, USER_DIR_NAME};

pub fn command() -> CommandSpec {
    CommandSpec {
        name: "agents",
        about: Words::new(
            "Show the agent definitions in use and the files that were skipped",
            "쓰이는 에이전트 정의와 건너뛴 파일을 보여 줍니다",
        ),
        hidden: false,
        args: |command, lang: Lang| {
            command.arg(
                Arg::new("json").long("json").action(ArgAction::SetTrue).help(
                    lang.pick("Print JSON instead of text", "글 대신 JSON 으로 출력합니다").to_string(),
                ),
            )
        },
        run,
    }
}

fn run(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    let agents = AgentSet::load(&app.dirs.config.join(USER_DIR_NAME));
    if matches.get_flag("json") {
        out.json(&as_json(&agents));
    } else {
        out.write(&as_text(&agents, app.lang));
    }
    EXIT_OK
}

/// `{agents: [{name, source, file?, programs, command}], rejected: [{file, reason}]}`.
pub fn as_json(agents: &AgentSet) -> Value {
    let loaded: Vec<Value> = agents
        .agents()
        .iter()
        .map(|agent| {
            let (source, file) = match &agent.source {
                Source::BuiltIn => ("built-in", Value::Null),
                Source::User(path) => ("user", json!(path.display().to_string())),
            };
            json!({
                "name": agent.definition.name,
                "source": source,
                "file": file,
                "programs": agent.definition.programs,
                "command": agent.definition.command,
            })
        })
        .collect();
    let rejected: Vec<Value> = agents
        .rejected()
        .iter()
        .map(|skipped| json!({"file": skipped.path.display().to_string(), "reason": skipped.reason}))
        .collect();
    json!({"agents": loaded, "rejected": rejected})
}

/// The same for a person.
pub fn as_text(agents: &AgentSet, lang: Lang) -> String {
    let mut text = format!("{}\n", lang.pick("Agent definitions:", "에이전트 정의:"));
    let width = agents.names().map(str::len).max().unwrap_or(0) + 2;
    for agent in agents.agents() {
        let source = match &agent.source {
            Source::BuiltIn => lang.pick("built-in", "내장").to_string(),
            Source::User(path) => path.display().to_string(),
        };
        text.push_str(&format!("  {}{source}\n", padded(&agent.definition.name, width)));
    }
    if agents.rejected().is_empty() {
        text.push_str(lang.pick("No file was skipped.\n", "건너뛴 파일이 없습니다.\n"));
    } else {
        text.push_str(&format!(
            "\n{}\n",
            lang.pick("Skipped files (the others work):", "건너뛴 파일 (나머지는 정상 동작합니다):")
        ));
        for skipped in agents.rejected() {
            text.push_str(&format!("  {}: {}\n", skipped.path.display(), skipped.reason));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("tenawa-agents-cmd-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn loaded_definitions_and_skipped_files_are_both_shown() {
        let folder = folder("mixed");
        std::fs::write(
            folder.join("robo.toml"),
            "name = \"robo\"\nprograms = [\"robo\"]\ncommand = [\"robo\", \"--plain\"]\n",
        )
        .unwrap();
        std::fs::write(folder.join("broken.toml"), "name = \"broken\"\ncolour = \"red\"\n").unwrap();
        let agents = AgentSet::load(&folder);

        let json = as_json(&agents);
        let names: Vec<&str> =
            json["agents"].as_array().unwrap().iter().map(|agent| agent["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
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
        assert_eq!(json["agents"][0]["source"], "built-in");
        assert_eq!(json["agents"][22]["source"], "user");
        assert!(json["agents"][22]["file"].as_str().unwrap().ends_with("robo.toml"));
        assert_eq!(json["agents"][22]["command"], json!(["robo", "--plain"]));
        assert_eq!(json["rejected"].as_array().unwrap().len(), 1);
        assert!(json["rejected"][0]["file"].as_str().unwrap().ends_with("broken.toml"));
        assert!(!json["rejected"][0]["reason"].as_str().unwrap().is_empty());

        let text = as_text(&agents, Lang::En);
        assert!(text.contains("  claude        built-in\n"), "{text}");
        assert!(text.contains("robo.toml\n"), "{text}");
        assert!(text.contains("Skipped files") && text.contains("broken.toml: "), "{text}");
        let korean = as_text(&agents, Lang::Ko);
        assert!(korean.contains("에이전트 정의:") && korean.contains("내장"), "{korean}");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn nothing_skipped_is_said_in_words() {
        let agents = AgentSet::load(&folder("none").join("missing"));
        assert!(as_text(&agents, Lang::En).ends_with("No file was skipped.\n"));
        assert_eq!(as_json(&agents)["rejected"], json!([]));
    }
}
