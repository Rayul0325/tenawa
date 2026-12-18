//! `tenawa ls`: the session list, for a person.
//!
//! It is the `overview` tool, called through the service like any other
//! tool call of the command line, shown as a table. `--json` prints the
//! session rows as they are.

use super::doctor::clean;
use super::tool::answer;
use super::{App, CommandSpec, EXIT_FAILED, EXIT_OK, Out};
use crate::lang::{Lang, Words, display_width, padded};
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Map, Value, json};
use tenawa_core::{ErrorCode, ToolError};
use tenawa_tools::Caller;

pub fn command() -> CommandSpec {
    CommandSpec {
        name: "ls",
        about: Words::new("List the sessions", "세션 목록을 보여 줍니다"),
        hidden: false,
        args: |command, lang: Lang| {
            command
                .arg(Arg::new("json").long("json").action(ArgAction::SetTrue).help(
                    lang.pick("Print the session rows as JSON", "세션 줄을 JSON 으로 출력합니다").to_string(),
                ))
                .arg(
                    Arg::new("agents").long("agents").action(ArgAction::SetTrue).help(
                        lang.pick(
                            "Only sessions that run an agent (plain terminals are left out)",
                            "에이전트가 도는 세션만 (일반 터미널은 뺍니다)",
                        )
                        .to_string(),
                    ),
                )
                .arg(
                    Arg::new("host")
                        .long("host")
                        .value_name("NAME")
                        .help(lang.pick("Only this computer", "이 컴퓨터만").to_string()),
                )
        },
        run,
    }
}

fn run(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    let mut input = Map::new();
    input.insert("scope".to_string(), json!(if matches.get_flag("agents") { "agents" } else { "all" }));
    if let Some(host) = matches.get_one::<String>("host") {
        input.insert("host".to_string(), json!(host));
    }
    let client = app.client();
    let overview = match app
        .block_on(async move { client.call(&Caller::cli(), "overview", Value::Object(input)).await })
    {
        Ok(overview) => overview,
        Err(problem) => Err(ToolError::new(ErrorCode::Internal, problem)),
    };
    if matches.get_flag("json") {
        return answer(overview.map(|overview| overview["sessions"].clone()), out);
    }
    match overview {
        Ok(overview) => {
            out.write(&table(&overview, app.lang));
            EXIT_OK
        }
        Err(error) => {
            out.complain(&format!("{}: {}", error.code, error.message));
            EXIT_FAILED
        }
    }
}

/// The result of `overview` as a table.
pub fn table(overview: &Value, lang: Lang) -> String {
    let mut text = String::new();
    let hosts = overview["hosts"].as_array().cloned().unwrap_or_default();
    for host in hosts.iter().filter(|host| host["connected"] != true) {
        text.push_str(&format!(
            "{}: {} ({})\n",
            clean(host["host"].as_str().unwrap_or_default()),
            lang.pick("not connected", "연결되지 않음"),
            clean(host["message"].as_str().unwrap_or_default())
        ));
    }
    let rows = overview["sessions"].as_array().cloned().unwrap_or_default();
    if rows.is_empty() {
        text.push_str(lang.pick("No sessions.\n", "세션이 없습니다.\n"));
        return text;
    }
    let several_hosts = hosts.len() > 1;
    let header = [
        lang.pick("ID", "ID"),
        lang.pick("STATE", "상태"),
        lang.pick("AGENT", "에이전트"),
        lang.pick("MARKS", "표시"),
        lang.pick("NAME", "이름"),
        lang.pick("FOLDER", "폴더"),
    ]
    .map(str::to_string);
    let mut lines = vec![header];
    lines.extend(rows.iter().map(|row| cells(row, several_hosts, lang)));
    // The last column is not padded: nothing follows it.
    let widths: Vec<usize> = (0..5)
        .map(|column| lines.iter().map(|line| display_width(&line[column])).max().unwrap_or(0))
        .collect();
    for line in lines {
        let padded_cells: Vec<String> =
            line[..5].iter().zip(&widths).map(|(cell, width)| padded(cell, *width)).collect();
        text.push_str(format!("{}  {}", padded_cells.join("  "), line[5]).trim_end());
        text.push('\n');
    }
    text
}

/// One session row as the cells of the table. Every word is cleaned: a
/// folder, a name and a program are written by whoever started the session,
/// and a computer's own words come from that computer (see [`clean`]).
fn cells(row: &Value, several_hosts: bool, lang: Lang) -> [String; 6] {
    let word = |key: &str| clean(row[key].as_str().unwrap_or_default());
    let id = if several_hosts { format!("{}/{}", word("host"), word("id")) } else { word("id") };
    let state = match row["wait_kind"].as_str() {
        Some(kind) => format!("{} ({})", word("state"), clean(kind)),
        None => word("state"),
    };
    // What runs there: the agent, or else the program's name.
    let agent = row["agent"].as_str().map_or_else(|| word("program"), clean);
    let marks: Vec<&str> = [
        ("hidden", lang.pick("hidden", "숨김")),
        ("muted", lang.pick("muted", "알림 끔")),
        ("kept", lang.pick("kept", "유지")),
    ]
    .iter()
    .filter(|(key, _)| row[*key] == true)
    .map(|(_, shown)| *shown)
    .collect();
    let or_dash = |text: String| if text.is_empty() { "-".to_string() } else { text };
    [id, state, or_dash(agent), or_dash(marks.join(", ")), or_dash(word("name")), word("folder")]
}

#[cfg(test)]
mod tests {
    use super::super::testing::{process, run_line};
    use super::*;

    fn overview() -> Value {
        json!({
            "hosts": [{"host": "box", "connected": true}],
            "sessions": [
                {"id": "t1", "host": "box", "name": "review", "folder": "/work/app", "program": "node",
                 "agent": "claude", "state": "blocked", "wait_kind": "permission", "hidden": true,
                 "muted": false, "kept": true},
                {"id": "t12", "host": "box", "name": null, "folder": "/home/me", "program": "zsh",
                 "agent": null, "state": "none", "wait_kind": null, "hidden": false, "muted": false,
                 "kept": false},
            ],
            "counts": {}
        })
    }

    #[test]
    fn the_table_shows_every_session_with_its_state_and_marks() {
        let text = table(&overview(), Lang::En);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            [
                "ID   STATE                 AGENT   MARKS         NAME    FOLDER",
                "t1   blocked (permission)  claude  hidden, kept  review  /work/app",
                "t12  none                  zsh     -             -       /home/me",
            ]
        );
    }

    #[test]
    fn the_table_is_korean_when_that_is_the_language() {
        let text = table(&overview(), Lang::Ko);
        assert!(text.starts_with("ID   상태"), "{text}");
        assert!(text.contains("숨김, 유지"), "{text}");
        // Wide characters take two columns: the columns still line up.
        let columns: Vec<usize> = text
            .lines()
            .map(|line| {
                display_width(
                    &line[..line.find("/work").or(line.find("/home")).or(line.find("폴더")).unwrap()],
                )
            })
            .collect();
        assert!(columns.windows(2).all(|pair| pair[0] == pair[1]), "{columns:?}\n{text}");
    }

    #[test]
    fn what_a_session_or_a_computer_wrote_does_not_reach_the_terminal_as_a_control_character() {
        // A folder, a name, a program and a computer's own message are written by someone else.
        let overview = json!({
            "hosts": [
                {"host": "box", "connected": true},
                {"host": "mb\u{1b}[2J", "connected": false, "message": "asleep\u{1b}]0;x\u{7}\nsecond line"}
            ],
            "sessions": [
                {"id": "t1", "host": "box", "name": "na\u{1b}[31mme", "folder": "/w\u{1b}[2Jork", "program": "no\u{85}de",
                 "agent": null, "state": "none", "wait_kind": null, "hidden": false, "muted": false,
                 "kept": false},
                // An agent and a kind of waiting are written by the session's program too.
                {"id": "t2", "host": "box", "name": null, "folder": "/work", "program": "node",
                 "agent": "cl\u{1b}[0mde", "state": "blocked", "wait_kind": "perm\u{1b}[1mission",
                 "hidden": false, "muted": false, "kept": false},
            ],
            "counts": {}
        });
        let text = table(&overview, Lang::En);
        assert!(!text.chars().any(|c| c.is_control() && c != '\n'), "{text:?}");
        assert_eq!(text.matches('\n').count(), 4, "one line for the computer, a header, two rows: {text:?}");
        for shown in [
            "na?[31mme",
            "/w?[2Jork",
            "no?de",
            "cl?[0mde",
            "blocked (perm?[1mission)",
            "mb?[2J: not connected (asleep?]0;x??second line)",
        ] {
            assert!(text.contains(shown), "`{shown}` missing from {text:?}");
        }
    }

    #[test]
    fn no_sessions_and_a_computer_that_did_not_answer_are_said_in_words() {
        let empty = json!({"hosts": [{"host": "box", "connected": true}], "sessions": []});
        assert_eq!(table(&empty, Lang::En), "No sessions.\n");
        assert_eq!(table(&empty, Lang::Ko), "세션이 없습니다.\n");

        let mut two = overview();
        two["hosts"] = json!([
            {"host": "box", "connected": true},
            {"host": "mb", "connected": false, "message": "mb is asleep."}
        ]);
        let text = table(&two, Lang::En);
        assert!(text.starts_with("mb: not connected (mb is asleep.)\n"), "{text}");
        // With several computers an id says whose it is.
        assert!(text.contains("\nbox/t1 "), "{text}");
    }

    #[test]
    fn without_the_service_ls_says_so() {
        let (code, out, err) = run_line(&process(&["ls"]));
        assert_eq!((code, out.as_str()), (EXIT_FAILED, ""));
        assert!(err.contains("server_unreachable"), "{err}");

        let (code, out, _) = run_line(&process(&["ls", "--json"]));
        assert_eq!(code, EXIT_FAILED);
        assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["error"], "server_unreachable");
    }
}
