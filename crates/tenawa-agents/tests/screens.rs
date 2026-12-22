//! The first questions an agent puts on its screen: the `[[screens]]` tables
//! of a definition, and the built-in patterns against screens that were
//! captured from the real programs (cut down to the lines of the question,
//! with every path and name replaced by a made-up one).
//!
//! Where the fixtures come from, by folder of `tests/screens`:
//!
//! - `asks/`: captured, the question on the screen. Four of them were seen on
//!   2026-12-21 with real programs (Gemini CLI 0.56.0, Codex 0.174.0, Devin
//!   3000.17.27, signed out, an isolated lab): `gemini-trust-lab.txt`,
//!   `gemini-login-after-trust.txt` (the screen after the trust question was
//!   answered: the sign-in question drawn BELOW the old trust box, which stays),
//!   `codex-login.txt`, `devin-login.txt`. In these four every line of the
//!   program's banner art is replaced by a plain filler line (`[banner art
//!   line]`) so that the number of lines stays the same; the box and menu lines are the captured
//!   ones, with the trailing spaces taken off and the folder names in the
//!   option lines replaced by made-up ones.
//! - `answered/` and `ordinary/`: captured, the screen after the question was
//!   answered (Devin, Cline, Augment) or a later screen of the program
//!   (Codex), or another program's ordinary screen.
//! - `constructed/`: NOT captured. A screen after the answer, built from the
//!   captured question by what the program does when it is answered (a line
//!   prompt keeps its line and prints below it, a step prompt marks the step
//!   as done, a redrawn box is gone), and a made-up command palette. They are
//!   evidence of what the patterns refuse, not of what the programs print:
//!   a capture of each of these screens from the real program is still owed
//!   (Aider, Amp, cn, goose, and the answered form of Gemini's sign-in box).
//!   `gemini-login-then-more.txt` is the real screen of `gemini-login-after-trust.txt`
//!   with nineteen constructed lines below it.
//! - `not_caught/`: captured questions of agents that were left out of the
//!   patterns on purpose (Kiro, Kilo); no agent may read them as a wait.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use tenawa_agents::{AgentDefinition, AgentSet, DefinitionError, ScreenPattern, screen_question};
use tenawa_session::WaitKind;

const ROBO: &str = "name = \"robo\"\nprograms = [\"robo\"]\ncommand = [\"robo\"]\n";

fn fixture(folder: &str, file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/screens").join(folder).join(file);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// Every captured first question: the agent, the file, and what it asks.
const ASKS: [(&str, &str, WaitKind); 14] = [
    ("codex", "codex-trust.txt", WaitKind::Permission),
    ("devin", "devin-trust.txt", WaitKind::Permission),
    ("gemini", "gemini-trust.txt", WaitKind::Permission),
    ("gemini", "gemini-login.txt", WaitKind::Auth),
    ("gemini", "gemini-trust-lab.txt", WaitKind::Permission),
    ("gemini", "gemini-login-after-trust.txt", WaitKind::Auth),
    ("codex", "codex-login.txt", WaitKind::Auth),
    ("devin", "devin-login.txt", WaitKind::Auth),
    ("goose", "goose-consent.txt", WaitKind::Question),
    ("amp", "amp-login.txt", WaitKind::Auth),
    ("aider", "aider-git.txt", WaitKind::Question),
    ("cline", "cline-trust.txt", WaitKind::Permission),
    ("auggie", "auggie-trust.txt", WaitKind::Permission),
    ("cn", "cn-key.txt", WaitKind::Auth),
];

/// A screen after the question was answered, one at least for every agent
/// that keeps a pattern: the agent, the folder and the file. See the header
/// for which of them were captured and which were constructed.
const NEGATIVES: [(&str, &str, &str); 10] = [
    ("codex", "ordinary", "codex-working.txt"),
    ("devin", "answered", "devin-after-trust.txt"),
    ("gemini", "constructed", "gemini-login-then-more.txt"),
    ("goose", "constructed", "goose-answered.txt"),
    ("amp", "constructed", "amp-answered.txt"),
    ("aider", "constructed", "aider-answered.txt"),
    ("cline", "answered", "cline-after-trust.txt"),
    ("auggie", "answered", "auggie-after-trust.txt"),
    ("cn", "constructed", "cn-answered.txt"),
    ("gemini", "constructed", "command-palette.txt"),
];

/// The screens of ordinary use of the same programs, and of a made-up palette.
const ORDINARY: [(&str, &str); 4] = [
    ("ordinary", "codex-working.txt"),
    ("ordinary", "claude-after-reply.txt"),
    ("ordinary", "cursor-agent-reply.txt"),
    ("constructed", "command-palette.txt"),
];

/// Questions of agents that were left out of the patterns.
const NOT_CAUGHT: [&str; 2] = ["kiro-login.txt", "kilo-provider.txt"];

fn builtin() -> AgentSet {
    AgentSet::builtin()
}

fn question_of(agent: &str, screen: &str) -> Option<WaitKind> {
    builtin().get(agent).unwrap().screen_question(screen)
}

#[test]
fn every_captured_first_question_is_the_wait_it_asks() {
    for (agent, file, kind) in ASKS {
        let screen = fixture("asks", file);
        assert_eq!(question_of(agent, &screen), Some(kind), "{agent}: {file}");
    }
}

#[test]
fn a_question_is_no_other_agents_question() {
    let agents = builtin();
    for (agent, file, _) in ASKS {
        let screen = fixture("asks", file);
        for other in agents.agents() {
            let name = other.definition.name.as_str();
            if name != agent {
                assert_eq!(other.definition.screen_question(&screen), None, "{file} read as {name}'s");
            }
        }
    }
}

#[test]
fn an_ordinary_screen_asks_nothing_of_any_agent() {
    let agents = builtin();
    for (folder, file) in ORDINARY {
        let screen = fixture(folder, file);
        for agent in agents.agents() {
            assert_eq!(
                agent.definition.screen_question(&screen),
                None,
                "{file} read as {}'s",
                agent.definition.name
            );
        }
    }
}

/// The lines of `screen` with whitespace squeezed inside each and `piece`
/// taken out of every one of them: the line structure is kept, so a piece of
/// `last_line` is taken out of the last line only where it is.
fn without_piece(screen: &str, piece: &str) -> String {
    screen
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ").replace(piece, " "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Every piece of a pattern is needed: the question with that piece's words
/// left out is not the question.
#[test]
fn every_piece_of_every_built_in_pattern_is_needed() {
    let agents = builtin();
    let mut pieces = 0;
    for (agent, file, _) in ASKS {
        let screen = fixture("asks", file);
        let definition = agents.get(agent).unwrap();
        let kind = definition.screen_question(&screen).unwrap();
        let pattern = definition
            .screens
            .iter()
            .find(|pattern| {
                pattern.kind == kind && screen_question(std::slice::from_ref(*pattern), &screen) == Some(kind)
            })
            .unwrap();
        for piece in pattern.all.iter().chain(&pattern.last_line) {
            let without = without_piece(&screen, piece);
            assert_eq!(
                screen_question(std::slice::from_ref(pattern), &without),
                None,
                "{agent}: {file} without `{piece}`"
            );
            pieces += 1;
        }
    }
    assert_eq!(pieces, 29, "the pieces of the fourteen captured questions that are kept");
}

/// What a pattern refuses is the screen after the answer. The reviewer's two
/// cases (Aider and goose answered) are among these, and every agent that
/// keeps a pattern has at least one.
#[test]
fn a_question_that_was_answered_is_no_wait() {
    let agents = builtin();
    for (agent, folder, file) in NEGATIVES {
        let screen = fixture(folder, file);
        assert_eq!(question_of(agent, &screen), None, "{agent}: {folder}/{file}");
        for other in agents.agents() {
            assert_eq!(
                other.definition.screen_question(&screen),
                None,
                "{folder}/{file} read as {}'s",
                other.definition.name
            );
        }
    }
    for agent in agents.agents().iter().filter(|agent| !agent.definition.screens.is_empty()) {
        let name = agent.definition.name.as_str();
        assert!(NEGATIVES.iter().any(|(negative, ..)| *negative == name), "{name} has no negative");
    }
    // The question and its answered form side by side, for the two reviewer cases.
    assert_eq!(question_of("aider", &fixture("asks", "aider-git.txt")), Some(WaitKind::Question));
    assert_eq!(question_of("aider", &fixture("constructed", "aider-answered.txt")), None);
    assert_eq!(question_of("goose", &fixture("asks", "goose-consent.txt")), Some(WaitKind::Question));
    assert_eq!(question_of("goose", &fixture("constructed", "goose-answered.txt")), None);
}

/// A menu that stays on the screen when it is answered moves its arrow; the
/// pattern is the unanswered arrow, so the captured answered screen (the box
/// still drawn, the arrow on the other line) is no question.
#[test]
fn a_menu_left_on_the_screen_with_its_arrow_moved_is_answered() {
    let answered = fixture("answered", "auggie-after-trust.txt");
    assert!(answered.contains("Do you trust this folder?"));
    assert!(answered.contains("Trust and continue"));
    assert_eq!(question_of("auggie", &answered), None);
}

/// A line prompt is the question only while it is the last line: what was
/// typed after it on its line does not matter, anything printed below does.
#[test]
fn a_line_prompt_is_the_question_only_while_it_is_the_last_line() {
    let asks = fixture("asks", "aider-git.txt");
    let typed = format!("{}y", asks.trim_end());
    assert_eq!(question_of("aider", &typed), Some(WaitKind::Question));
    assert_eq!(question_of("aider", &format!("{typed}\n\n   \n")), Some(WaitKind::Question));
    assert_eq!(question_of("aider", &format!("{typed}\nAdded .aider* to .gitignore\n")), None);
}

/// The questions of the agents that were left out are nobody's wait.
#[test]
fn the_questions_of_the_agents_that_were_left_out_are_caught_by_no_one() {
    let agents = builtin();
    for file in NOT_CAUGHT {
        let screen = fixture("not_caught", file);
        for agent in agents.agents() {
            assert_eq!(
                agent.definition.screen_question(&screen),
                None,
                "{file} read as {}'s",
                agent.definition.name
            );
        }
    }
}

#[test]
fn only_the_nine_agents_whose_question_can_be_told_from_its_answered_form_have_patterns() {
    let agents = builtin();
    let with: Vec<&str> = agents
        .agents()
        .iter()
        .filter(|agent| !agent.definition.screens.is_empty())
        .map(|agent| agent.definition.name.as_str())
        .collect();
    assert_eq!(with, ["codex", "devin", "gemini", "goose", "amp", "aider", "cline", "auggie", "cn"]);
    // Their first question cannot be told from their screen: they report `idle` while it is on
    // (copilot, crush, pi), or no capture of it was made (claude, droid, vibe), or it was not
    // confirmed to be `unknown` (cursor-agent, grok, qwen, agy, opencode), or the capture shows
    // nothing of what the screen looks like once it is answered (kiro, kilo).
    for silent in [
        "claude",
        "copilot",
        "crush",
        "pi",
        "droid",
        "vibe",
        "cursor-agent",
        "grok",
        "qwen",
        "agy",
        "opencode",
        "kiro",
        "kilo",
    ] {
        assert!(agents.get(silent).unwrap().screens.is_empty(), "{silent}");
    }
}

#[test]
fn a_question_that_wraps_at_a_word_is_still_the_question() {
    let narrow = "  Trust this\nfolder? Codex can read,\n  edit, and run files here\n\n› 1. Trust\nand continue\n  2. Back\n";
    assert_eq!(question_of("codex", narrow), Some(WaitKind::Permission));
    // Case counts, and so does every word.
    assert_eq!(question_of("codex", "trust this folder? trust and continue"), None);
    assert_eq!(question_of("codex", "Trust this folder? Continue"), None);
    // The line of the selection is a piece: the question without it, or with the selection
    // on the other choice, is not the question.
    assert_eq!(question_of("codex", "Trust this folder? 1. Trust and continue"), None);
    assert_eq!(question_of("codex", "Trust this folder?\n  1. Trust and continue\n› 2. Back"), None);
}

fn robo(tables: &str) -> Result<AgentDefinition, DefinitionError> {
    AgentDefinition::from_toml(&format!("{ROBO}{tables}"))
}

fn problem(tables: &str) -> String {
    robo(tables).unwrap_err().to_string()
}

#[test]
fn a_definition_without_screens_asks_nothing_and_a_table_is_read_as_written() {
    assert!(robo("").unwrap().screens.is_empty());
    assert_eq!(robo("").unwrap().screen_question("Trust this folder?"), None);
    let robot = robo("[[screens]]\nkind = \"auth\"\nall = [\"Log in\\tto robo\", \"  Enter  \"]\n").unwrap();
    assert_eq!(robot.screens.len(), 1);
    assert_eq!(robot.screens[0].kind, WaitKind::Auth);
    // Pieces are read in the form they are compared in.
    assert_eq!(robot.screens[0].all, ["Log in to robo", "Enter"]);
    assert_eq!(robot.screen_question("x\nLog in to\nrobo\nEnter\n"), Some(WaitKind::Auth));
}

#[test]
fn the_first_table_that_matches_wins() {
    let robot = robo(
        "[[screens]]\nkind = \"question\"\nall = [\"Continue?\"]\n\n[[screens]]\nkind = \"permission\"\nall = [\"Trust this folder?\", \"Continue?\"]\n",
    )
    .unwrap();
    assert_eq!(robot.screen_question("Trust this folder? Continue?"), Some(WaitKind::Question));
    assert_eq!(robot.screen_question("Trust this folder?"), None);
    assert_eq!(screen_question(&[], "Continue?"), None);
}

#[test]
fn a_table_that_breaks_a_rule_is_refused_with_the_key_at_fault() {
    let table = |kind: &str, all: &str| format!("[[screens]]\nkind = \"{kind}\"\nall = {all}\n");
    // The kind is named in the reason.
    let reason = problem(&table("danger", "[\"Trust this\"]"));
    assert!(reason.contains("screens.kind") && reason.contains("`danger`"), "{reason}");
    assert!(
        reason.contains("permission") && reason.contains("auth") && reason.contains("question"),
        "{reason}"
    );
    // A kind of the engine's words that is no wait of a screen.
    assert!(problem(&table("none", "[\"Trust this\"]")).contains("`none`"));
    // Pieces: one to eight, three to a hundred and twenty characters.
    assert!(problem(&table("auth", "[]")).contains("screens.all"));
    let nine = format!("[{}]", ["\"abcd\""; 9].join(", "));
    assert!(problem(&table("auth", &nine)).contains("at most 8"));
    let eight = format!("[{}]", ["\"abcd\""; 8].join(", "));
    assert!(robo(&table("auth", &eight)).is_ok());
    assert!(problem(&table("auth", "[\"ab\"]")).contains("3 to 120"));
    assert!(
        problem(&table("auth", "[\"a    \"]")).contains("3 to 120"),
        "spaces count once, as they are compared"
    );
    assert!(robo(&table("auth", "[\"abc\"]")).is_ok());
    let long = format!("[\"{}\"]", "x".repeat(121));
    assert!(problem(&table("auth", &long)).contains("3 to 120"));
    let edge = format!("[\"{}\"]", "x".repeat(120));
    assert!(robo(&table("auth", &edge)).is_ok());
    // Characters, not bytes.
    let wide = format!("[\"{}\"]", "한".repeat(120));
    assert!(robo(&table("auth", &wide)).is_ok());
    // Eight tables, not nine.
    let tables = |count: usize| table("auth", "[\"abcd\"]").repeat(count);
    assert!(robo(&tables(8)).is_ok());
    assert!(problem(&tables(9)).contains("at most 8"));
}

#[test]
fn a_typo_in_a_table_is_refused_and_no_pattern_language_is_read() {
    assert!(
        AgentDefinition::from_toml(&format!(
            "{ROBO}[[screens]]\nkind = \"auth\"\nall = [\"Log in\"]\nregex = \"x\"\n"
        ))
        .is_err()
    );
    assert!(AgentDefinition::from_toml(&format!("{ROBO}[[screens]]\nkind = \"auth\"\n")).is_err());
    assert!(AgentDefinition::from_toml(&format!("{ROBO}[[screens]]\nall = [\"Log in\"]\n")).is_err());
    // A piece is text, so a pattern character is only itself.
    let robot = robo("[[screens]]\nkind = \"auth\"\nall = [\"Log (in)? .*\"]\n").unwrap();
    assert_eq!(robot.screen_question("Log in"), None);
    assert_eq!(robot.screen_question("Log (in)? .*"), Some(WaitKind::Auth));
}

#[test]
fn a_table_may_name_the_last_line_alone_or_with_pieces_anywhere() {
    let table = |tables: &str| format!("[[screens]]\nkind = \"auth\"\n{tables}\n");
    // One of the two lists is needed, and it is `all` that is named when neither is.
    assert!(problem(&table("")).contains("screens.all"));
    assert!(problem(&table("all = []\nlast_line = []")).contains("`last_line`"));
    let robot = robo(&table("last_line = [\"Key:\\t \", \" Password:\"]")).unwrap();
    assert!(robot.screens[0].all.is_empty());
    assert_eq!(robot.screens[0].last_line, ["Key:", "Password:"]);
    let both = robo(&table("all = [\"Log in\"]\nlast_line = [\"Enter  key:\"]")).unwrap();
    assert_eq!(both.screens[0].all, ["Log in"]);
    assert_eq!(both.screens[0].last_line, ["Enter key:"]);
    // The limits of `all` hold for `last_line`, and the key at fault is named.
    assert!(problem(&table("last_line = [\"ab\"]")).contains("screens.last_line"));
    let nine = format!("last_line = [{}]", ["\"abcd\""; 9].join(", "));
    let reason = problem(&table(&nine));
    assert!(reason.contains("screens.last_line") && reason.contains("at most 8"), "{reason}");
    let long = format!("last_line = [\"{}\"]", "x".repeat(121));
    assert!(problem(&table(&long)).contains("3 to 120"));
    let edge = format!("last_line = [\"{}\"]", "x".repeat(120));
    assert!(robo(&table(&edge)).is_ok());
    // A typo in the key is refused as ever.
    assert!(AgentDefinition::from_toml(&format!("{ROBO}{}", table("lastline = [\"Key:\"]"))).is_err());
}

#[test]
fn the_last_line_is_the_last_one_that_holds_anything() {
    let robot =
        robo("[[screens]]\nkind = \"auth\"\nall = [\"Log in to robo\"]\nlast_line = [\"Enter key:\"]\n")
            .unwrap();
    let ask = |tail: &str| robot.screen_question(&format!("Log in to\nrobo\n{tail}"));
    assert_eq!(ask("Enter key:"), Some(WaitKind::Auth));
    // Trailing spaces, empty lines below and a typed answer on the line do not matter.
    assert_eq!(ask("Enter  key:   \n\n  \n"), Some(WaitKind::Auth));
    assert_eq!(ask("Enter key: sk-typed"), Some(WaitKind::Auth));
    // A line printed below does.
    assert_eq!(ask("Enter key: x\nthanks\n"), None);
    // `all` is still asked of the whole screen, and the line is not a stand-in for it.
    assert_eq!(robot.screen_question("Enter key:"), None);
    assert_eq!(robot.screen_question("Log in to robo\nEnter key:\nmore"), None);
    // A piece of `last_line` that occurs only above the last line is not enough.
    assert_eq!(robot.screen_question("Log in to robo Enter key:\nsomething else"), None);
    // The last line alone, when `all` is empty.
    let alone = robo("[[screens]]\nkind = \"question\"\nlast_line = [\"Proceed? [y/n]:\"]\n").unwrap();
    assert_eq!(alone.screen_question("log\nlog\nProceed? [y/n]:"), Some(WaitKind::Question));
    assert_eq!(alone.screen_question("Proceed? [y/n]:\nlog"), None);
    assert_eq!(alone.screen_question(""), None);
    assert_eq!(alone.screen_question("  \n \n"), None);
}

/// A pattern that holds no piece asks nothing: it matches no screen (the
/// fields are public, so the matcher cannot rely on the checked path alone).
#[test]
fn a_pattern_without_a_piece_matches_no_screen() {
    let empty =
        ScreenPattern { kind: WaitKind::Auth, all: Vec::new(), last_line: Vec::new(), tail_lines: None };
    assert_eq!(screen_question(std::slice::from_ref(&empty), "any screen at all"), None);
    assert_eq!(screen_question(std::slice::from_ref(&empty), ""), None);
    // With one piece in either list it is a pattern again.
    let one = ScreenPattern { all: vec!["any screen".to_string()], ..empty };
    assert_eq!(screen_question(std::slice::from_ref(&one), "any screen at all"), Some(WaitKind::Auth));
}

/// The table of `agent` that tells `kind`, taken out of the built-in set.
fn table_of(agent: &str, kind: WaitKind) -> ScreenPattern {
    let set = builtin();
    let definition = set.get(agent).unwrap();
    let mut tables = definition.screens.iter().filter(|pattern| pattern.kind == kind);
    let table = tables.next().unwrap_or_else(|| panic!("{agent} has no {kind:?} table"));
    assert!(tables.next().is_none(), "{agent} has two {kind:?} tables");
    table.clone()
}

/// The number of non-empty lines of `screen` from the last one (counted as 1) to the line that
/// holds `piece`, the lowest such line.
fn lines_from_the_end(screen: &str, piece: &str) -> usize {
    let lines: Vec<String> = screen
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect();
    let at = lines.iter().rposition(|line| line.contains(piece)).unwrap_or_else(|| panic!("no `{piece}`"));
    lines.len() - at
}

/// Seen on 2026-12-21 with the real program: before the answer the screen is the trust question.
#[test]
fn the_real_gemini_screen_before_the_answer_is_the_trust_question() {
    let screen = fixture("asks", "gemini-trust-lab.txt");
    assert_eq!(question_of("gemini", &screen), Some(WaitKind::Permission));
    // The numbers `tail_lines` was chosen from, counted on the capture.
    assert_eq!(lines_from_the_end(&screen, "Do you trust the files in this folder?"), 11);
    assert_eq!(lines_from_the_end(&screen, "● 1. Trust folder"), 5);
    assert_eq!(table_of("gemini", WaitKind::Permission).tail_lines, Some(14));
}

/// Seen on 2026-12-21 with the real program: when the trust question is answered the program
/// restarts and draws the sign-in question BELOW the old trust box, which stays on the screen
/// unchanged. The screen is the sign-in question and not the trust question.
#[test]
fn the_real_gemini_screen_after_the_answer_is_the_sign_in_question_and_not_the_trust_question() {
    let screen = fixture("asks", "gemini-login-after-trust.txt");
    // What is true of the capture: the answered trust box is on it, with the selected line as
    // it was drawn unanswered, and the sign-in box is below it.
    assert!(
        screen.contains("Do you trust the files in this folder?") && screen.contains("● 1. Trust folder")
    );
    assert!(screen.contains("Gemini CLI is restarting to apply the trust changes..."));
    assert_eq!(lines_from_the_end(&screen, "Do you trust the files in this folder?"), 42);
    assert_eq!(lines_from_the_end(&screen, "How would you like to authenticate for this project?"), 15);
    assert_eq!(lines_from_the_end(&screen, "● 1. Sign in with Google"), 13);
    // The built-in definition reads the sign-in question.
    assert_eq!(question_of("gemini", &screen), Some(WaitKind::Auth));
    // Each table alone: the sign-in table reads it; the trust table does not, because the old
    // question is further from the end than its `tail_lines`...
    assert_eq!(screen_question(&[table_of("gemini", WaitKind::Auth)], &screen), Some(WaitKind::Auth));
    let trust = table_of("gemini", WaitKind::Permission);
    assert_eq!(screen_question(std::slice::from_ref(&trust), &screen), None);
    // ...and without that `tail_lines` the same table reads the old box as a wait that is over:
    // what the whole-screen form did before this was seen.
    let whole_screen = ScreenPattern { tail_lines: None, ..trust.clone() };
    assert_eq!(screen_question(&[whole_screen], &screen), Some(WaitKind::Permission));
    // The order cannot let the old box win either: the later question's table is first, and the
    // other order reads the same.
    let sign_in = table_of("gemini", WaitKind::Auth);
    assert_eq!(screen_question(&[trust, sign_in], &screen), Some(WaitKind::Auth));
    assert_eq!(builtin().get("gemini").unwrap().screens[0].kind, WaitKind::Auth);
    assert_eq!(table_of("gemini", WaitKind::Auth).tail_lines, Some(18));
}

/// NOT captured: a later screen built by adding lines below the real sign-in box. The question
/// is read while it is within the last `tail_lines` lines (the line itself included) and not
/// once more is printed below it.
#[test]
fn a_gemini_sign_in_box_with_more_than_the_tail_printed_below_it_is_no_wait() {
    let real = fixture("asks", "gemini-login-after-trust.txt");
    let below = |count: usize| {
        let mut screen = real.trim_end().to_string();
        for line in 1..=count {
            screen.push_str(&format!("\n[constructed line {line}]"));
        }
        screen
    };
    // The question line is 15 from the end: three lines below leave it at 18 (the tail), four at 19.
    assert_eq!(question_of("gemini", &below(0)), Some(WaitKind::Auth));
    assert_eq!(question_of("gemini", &below(3)), Some(WaitKind::Auth));
    assert_eq!(question_of("gemini", &below(4)), None);
    // The file of nineteen lines is such a screen: the question is further from the end than the tail.
    let later = fixture("constructed", "gemini-login-then-more.txt");
    assert_eq!(lines_from_the_end(&later, "How would you like to authenticate for this project?"), 34);
    assert_eq!(question_of("gemini", &later), None);
}

/// Seen on 2026-12-21 with the real programs, signed out: the sign-in screens. The answered form
/// of either was not seen, so these say only what the question is and where it stands.
#[test]
fn the_sign_in_screens_of_codex_and_devin_are_the_auth_wait_they_ask() {
    let codex = fixture("asks", "codex-login.txt");
    assert_eq!(question_of("codex", &codex), Some(WaitKind::Auth));
    assert_eq!(lines_from_the_end(&codex, "Choose how you want to use Codex."), 8);
    assert_eq!(lines_from_the_end(&codex, "> 1. Sign in with ChatGPT"), 7);
    assert_eq!(table_of("codex", WaitKind::Auth).tail_lines, Some(11));
    let devin = fixture("asks", "devin-login.txt");
    assert_eq!(question_of("devin", &devin), Some(WaitKind::Auth));
    assert_eq!(lines_from_the_end(&devin, "How would you like to log in?"), 8);
    assert_eq!(lines_from_the_end(&devin, "❭ 1 Log in with browser"), 7);
    assert_eq!(table_of("devin", WaitKind::Auth).tail_lines, Some(11));
    // The sign-in screen is not the trust question of the same program, and the other way round.
    assert_eq!(screen_question(&[table_of("codex", WaitKind::Permission)], &codex), None);
    assert_eq!(screen_question(&[table_of("devin", WaitKind::Permission)], &devin), None);
    assert_eq!(
        screen_question(&[table_of("codex", WaitKind::Auth)], &fixture("asks", "codex-trust.txt")),
        None
    );
    assert_eq!(
        screen_question(&[table_of("devin", WaitKind::Auth)], &fixture("asks", "devin-trust.txt")),
        None
    );
    // The later question's table is first (the trust question comes after a sign-in).
    assert_eq!(builtin().get("codex").unwrap().screens[0].kind, WaitKind::Permission);
    assert_eq!(builtin().get("devin").unwrap().screens[0].kind, WaitKind::Permission);
}

/// A piece the program of the sign-in table of Codex asks is needed: the table without one of
/// its two pieces is not the question (the second one of the mutation checks of the report).
#[test]
fn each_piece_of_the_codex_sign_in_table_is_needed_and_the_tail_is_a_limit() {
    let screen = fixture("asks", "codex-login.txt");
    let table = table_of("codex", WaitKind::Auth);
    assert_eq!(table.all, ["Choose how you want to use Codex.", "> 1. Sign in with ChatGPT"]);
    let one = ScreenPattern { all: table.all[..1].to_vec(), ..table.clone() };
    assert_eq!(screen_question(&[one], &screen), Some(WaitKind::Auth));
    // With the second piece moved off the screen the whole table is no match.
    assert_eq!(
        screen_question(std::slice::from_ref(&table), &screen.replace("> 1. Sign in with ChatGPT", "> 1. x")),
        None
    );
    // The sign-in question with the tail of the screen full of other lines is not read.
    let busy = format!("{}\n{}", screen.trim_end(), "[constructed line]\n".repeat(4));
    assert_eq!(screen_question(std::slice::from_ref(&table), &busy), None);
}

/// The `tail_lines` of a table, as a pure rule of the matcher.
#[test]
fn a_table_with_tail_lines_reads_only_the_last_lines_of_the_screen() {
    let robot =
        robo("[[screens]]\nkind = \"auth\"\nall = [\"Log in to robo\", \"Enter key\"]\ntail_lines = 3\n")
            .unwrap();
    assert_eq!(robot.screens[0].tail_lines, Some(3));
    let ask = |below: usize| {
        let mut screen = "old line\nLog in to robo\nEnter key\n".to_string();
        screen.push_str(&"filler\n".repeat(below));
        robot.screen_question(&screen)
    };
    // The first piece is the 2nd line from the end and the second is the last when nothing is
    // below; one filler line more leaves the first at the edge of the tail, two put it outside.
    assert_eq!(ask(0), Some(WaitKind::Auth));
    assert_eq!(ask(1), Some(WaitKind::Auth));
    assert_eq!(ask(2), None);
    // Empty lines are no lines.
    assert_eq!(robot.screen_question("Log in to robo\n\n \nEnter key\n\n\n"), Some(WaitKind::Auth));
    assert_eq!(robot.screen_question("Log in to robo\nx\nEnter key"), Some(WaitKind::Auth));
    assert_eq!(robot.screen_question("Log in to robo\nx\ny\nEnter key"), None);
    // A piece that wraps over two lines is read when both lines are in the tail.
    assert_eq!(robot.screen_question("old\nLog in\nto robo\nEnter key"), Some(WaitKind::Auth));
    assert_eq!(robot.screen_question("old\nLog in\nto robo\nEnter\nkey"), None);
    // A tail longer than the screen is the whole screen.
    assert_eq!(robot.screen_question("Log in to robo Enter key"), Some(WaitKind::Auth));
    // Without `tail_lines` the whole screen counts, as ever.
    let whole = robo("[[screens]]\nkind = \"auth\"\nall = [\"Log in to robo\"]\n").unwrap();
    assert_eq!(whole.screens[0].tail_lines, None);
    assert_eq!(
        whole.screen_question(&format!("Log in to robo\n{}", "filler\n".repeat(100))),
        Some(WaitKind::Auth)
    );
    // `last_line` keeps its meaning next to it: the last line, and the pieces of `all` in the tail.
    let both = robo(
        "[[screens]]\nkind = \"auth\"\nall = [\"Log in to robo\"]\nlast_line = [\"Key:\"]\ntail_lines = 2\n",
    )
    .unwrap();
    assert_eq!(both.screen_question("old\nLog in to robo\nKey:"), Some(WaitKind::Auth));
    assert_eq!(both.screen_question("Log in to robo\nmiddle\nKey:"), None);
    assert_eq!(both.screen_question("old\nLog in to robo\nKey: typed"), Some(WaitKind::Auth));
    assert_eq!(both.screen_question("old\nLog in to robo\nKey:\nmore"), None);
}

#[test]
fn a_tail_lines_out_of_range_or_without_pieces_in_all_is_refused_with_its_key() {
    let table =
        |tail: &str| format!("[[screens]]\nkind = \"auth\"\nall = [\"Log in\"]\ntail_lines = {tail}\n");
    for good in ["1", "60"] {
        assert!(robo(&table(good)).is_ok(), "{good}");
    }
    for bad in ["0", "61", "-1"] {
        let reason = problem(&table(bad));
        assert!(reason.contains("screens.tail_lines") && reason.contains("1 to 60"), "{bad}: {reason}");
    }
    // A value of the wrong kind is refused as any wrong value is, without quoting it.
    let reason = problem(&table("\"three\""));
    assert!(!reason.contains("three"), "{reason}");
    assert!(robo(&table("2.5")).is_err());
    assert!(robo(&table("1000000000000000000000")).is_err());
    // On its own with `last_line` it would say nothing, so it is refused.
    let reason = problem("[[screens]]\nkind = \"auth\"\nlast_line = [\"Key:\"]\ntail_lines = 3\n");
    assert!(reason.contains("screens.tail_lines") && reason.contains("`all`"), "{reason}");
    // The limit is named in the library too.
    assert_eq!(tenawa_agents::MAX_TAIL_LINES, 60);
}

/// The built-in tables that carry a `tail_lines`, and what each was measured from: the
/// agent, the kind, the number, and whether the program was seen to leave the question on the
/// screen once it was answered (Gemini) or not at all (every other table: not seen, or seen
/// to remove it, in which case there is no number).
#[test]
fn the_built_in_tables_with_a_tail_are_these() {
    let agents = builtin();
    let mut found = Vec::new();
    for agent in agents.agents() {
        for table in &agent.definition.screens {
            if let Some(tail) = table.tail_lines {
                found.push((agent.definition.name.clone(), table.kind, tail));
            }
        }
    }
    assert_eq!(
        found,
        [
            ("codex".to_string(), WaitKind::Auth, 11),
            ("devin".to_string(), WaitKind::Auth, 11),
            ("gemini".to_string(), WaitKind::Auth, 18),
            ("gemini".to_string(), WaitKind::Permission, 14),
            ("goose".to_string(), WaitKind::Question, 7),
            ("amp".to_string(), WaitKind::Auth, 4),
            ("aider".to_string(), WaitKind::Question, 4),
            ("cn".to_string(), WaitKind::Auth, 5),
        ]
    );
    let tables: usize = agents.agents().iter().map(|agent| agent.definition.screens.len()).sum();
    assert_eq!(tables, 12, "twelve tables of nine agents");
}
