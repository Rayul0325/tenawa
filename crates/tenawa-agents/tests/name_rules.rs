//! The two rules for the name of a program: Unix cuts at `/` and compares as
//! it is; Windows cuts at `/` and `\`, ignores case and a trailing `.exe`.
//! Both are tested on every operating system: the rule is a value.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::Scratch;
use tenawa_agents::{AgentSet, NameRule};

fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_string()).collect()
}

fn found<'a>(agents: &'a AgentSet, rule: NameRule, program: &str, arguments: &[&str]) -> Option<&'a str> {
    agents.agent_for_by(rule, program, &argv(arguments))
}

#[test]
fn an_upper_case_exe_name_is_recognized() {
    let agents = AgentSet::builtin();
    let windows = NameRule::Windows;
    for (program, arguments, expected) in [
        ("CLAUDE.EXE", &[][..], Some("claude")),
        (r"C:\Tools\CLAUDE.EXE", &[], Some("claude")),
        (r"C:\Tools\Codex.Exe", &["codex"], Some("codex")),
        // A path with either kind of slash, and a plain name without `.exe`.
        ("C:/Tools/claude.exe", &[], Some("claude")),
        ("claude", &[], Some("claude")),
        // The name it was started under.
        ("2.1.326", &[r"C:\Users\me\bin\Claude.exe"], Some("claude")),
        // A script run by an interpreter, both spelled the Windows way.
        ("NODE.EXE", &[r"C:\Program Files\nodejs\node.exe", r"C:\x\cn.js"], Some("cn")),
        // What no definition describes stays unknown, and only a trailing
        // `.exe` is taken off.
        ("PING.EXE", &["ping", "-n", "20"], None),
        (r"C:\Tools\claude.exe.bak", &[], None),
        (r"C:\Tools\claude.exe\notes.txt", &[], None),
    ] {
        assert_eq!(found(&agents, windows, program, arguments), expected, "{program} {arguments:?}");
    }
}

#[test]
fn the_names_of_a_definition_are_read_by_the_same_windows_rule() {
    let folder = Scratch::new("names");
    folder.write(
        "robo.toml",
        "name = \"robo\"\nprograms = [\"Robo.EXE\", \"tool.exe\"]\ncommand = [\"robo\"]\n",
    );
    let agents = AgentSet::load(folder.path());
    assert!(agents.rejected().is_empty(), "{:?}", agents.rejected());
    assert_eq!(found(&agents, NameRule::Windows, r"D:\bin\robo.exe", &[]), Some("robo"));
    assert_eq!(found(&agents, NameRule::Windows, "ROBO", &[]), Some("robo"));
    // The Unix rule compares what is written, as it always did.
    assert_eq!(found(&agents, NameRule::Unix, "robo", &[]), None);
    assert_eq!(found(&agents, NameRule::Unix, "Robo.EXE", &[]), Some("robo"));
    assert_eq!(found(&agents, NameRule::Unix, "tool.exe", &[]), Some("robo"), "`.exe` is part of the name");
    assert_eq!(found(&agents, NameRule::Unix, "tool", &[]), None);
    assert_eq!(found(&agents, NameRule::Windows, "tool", &[]), Some("robo"));
}

#[test]
fn the_unix_rule_still_treats_backslash_and_case_as_today() {
    let agents = AgentSet::builtin();
    let unix = NameRule::Unix;
    for (program, arguments, expected) in [
        ("claude", &[][..], Some("claude")),
        ("/usr/local/bin/claude", &[], Some("claude")),
        ("2.1.326", &["/home/me/.local/bin/claude"], Some("claude")),
        ("node", &["/usr/bin/node", "/opt/cn/cn.js"], Some("cn")),
        // `\` is no separator, case counts, and `.exe` is part of the name.
        (r"C:\Tools\claude", &[], None),
        ("CLAUDE", &[], None),
        ("Claude", &[], None),
        ("claude.exe", &[], None),
        ("CLAUDE.EXE", &[], None),
        ("2.1.326", &[r"C:\Users\me\bin\claude.exe"], None),
    ] {
        assert_eq!(found(&agents, unix, program, arguments), expected, "{program} {arguments:?}");
    }
}

#[test]
fn the_rule_of_this_operating_system_is_the_one_agent_for_uses() {
    let agents = AgentSet::builtin();
    let here = if cfg!(windows) { NameRule::Windows } else { NameRule::Unix };
    assert_eq!(NameRule::THIS_OS, here);
    // The one name the two rules answer differently.
    let upper = if cfg!(windows) { Some("claude") } else { None };
    assert_eq!(agents.agent_for("CLAUDE.EXE", &argv(&[])), upper);
    assert_eq!(agents.agent_for("claude", &argv(&[])), Some("claude"));
}
