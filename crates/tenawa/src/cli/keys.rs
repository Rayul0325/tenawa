//! `tenawa keys new --name <name> --level view|full`: a key for an agent or
//! an automation that cannot use a login page.
//!
//! The key is printed once, alone on standard output (so that a script can
//! take it), and tenawa keeps no copy: only a form of it that cannot be
//! turned back. A name and a level are both required; there is no default
//! level.

use super::connections::{ask, named};
use super::{App, CommandSpec, EXIT_FAILED, EXIT_OK, Out};
use crate::lang::{Lang, Words};
use crate::remote::manage::OP_KEY_NEW;
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Value, json};

pub fn command() -> CommandSpec {
    CommandSpec {
        name: "keys",
        about: Words::new(
            "Issue a key for an agent or an automation (shown once)",
            "에이전트·자동화용 열쇠를 발급합니다 (한 번만 보여 줍니다)",
        ),
        hidden: false,
        args,
        run,
    }
}

fn args(command: clap::Command, lang: Lang) -> clap::Command {
    command
        .arg(
            Arg::new("action")
                .value_name("ACTION")
                .required(true)
                .value_parser(["new"])
                .help(lang.pick("`new` issues a key", "`new` 는 열쇠를 발급합니다").to_string()),
        )
        .arg(
            Arg::new("name").long("name").value_name("NAME").required(true).help(
                lang.pick(
                    "What the connection is called (in `tenawa connections` and in the history)",
                    "연결의 이름 (`tenawa connections` 와 기록에 나옵니다)",
                )
                .to_string(),
            ),
        )
        .arg(
            Arg::new("level")
                .long("level")
                .value_name("LEVEL")
                .required(true)
                .value_parser(["view", "full"])
                .help(
                    lang.pick(
                        "What the key may do: view (read only) or full (everything). There is no default",
                        "열쇠로 할 수 있는 일: view (읽기만) 또는 full (전부). 기본값은 없습니다",
                    )
                    .to_string(),
                ),
        )
        .arg(
            Arg::new("json").long("json").action(ArgAction::SetTrue).help(
                lang.pick(
                    "Print `{connection, key, address}` as JSON instead of the key alone (`address`: the MCP address the key opens; null while the remote MCP entrance is not listening)",
                    "열쇠만 출력하는 대신 `{connection, key, address}` 를 JSON 으로 출력합니다 (`address`: 이 열쇠로 여는 MCP 주소. 원격 MCP 입구가 열려 있지 않으면 null)",
                )
                .to_string(),
            ),
        )
}

fn run(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    let word = |name: &str| matches.get_one::<String>(name).cloned().unwrap_or_default();
    let params = json!({"name": word("name"), "level": word("level")});
    let Some(answer) = ask(app, OP_KEY_NEW, params, out) else { return EXIT_FAILED };
    if matches.get_flag("json") {
        out.json(&answer);
        return EXIT_OK;
    }
    let Some(key) = answer["key"].as_str() else {
        out.complain("the service answered without a key");
        return EXIT_FAILED;
    };
    out.say(key);
    let _ = writeln!(out.err, "{}", remark(&answer, app.lang));
    EXIT_OK
}

/// What is said about a key next to it: whose it is, that it is shown
/// once, and the address it opens.
fn remark(answer: &Value, lang: Lang) -> String {
    let connection = &answer["connection"];
    let level = connection["level"].as_str().unwrap_or_default();
    let id = connection["id"].as_str().unwrap_or_default();
    let whose = match lang {
        Lang::En => format!(
            "This is the key of connection {} ({level}). It is shown this once: tenawa keeps no copy. Revoke it with `tenawa connections revoke {id}`.",
            named(connection)
        ),
        Lang::Ko => format!(
            "연결 {} ({level}) 의 열쇠입니다. 지금 한 번만 보여 주며 tenawa 는 사본을 두지 않습니다. 끊으려면 `tenawa connections revoke {id}`.",
            named(connection)
        ),
    };
    let opens = match (answer["address"].as_str(), lang) {
        (Some(address), Lang::En) => format!("It opens the MCP address {address} (as a bearer token)."),
        (Some(address), Lang::Ko) => format!("MCP 주소 {address} 를 엽니다 (bearer 토큰으로 보냅니다)."),
        (None, Lang::En) => {
            "The remote MCP entrance is not listening right now; `tenawa status` shows what is wrong."
                .to_string()
        }
        (None, Lang::Ko) => {
            "지금은 원격 MCP 입구가 열려 있지 않습니다. `tenawa status` 로 문제를 볼 수 있습니다.".to_string()
        }
    };
    format!("{whose}\n{opens}")
}

#[cfg(test)]
mod tests {
    use super::super::EXIT_USAGE;
    use super::super::testing::{process, run_line};
    use super::*;

    #[test]
    fn a_key_needs_a_name_and_a_level_and_there_is_no_default_level() {
        for words in [
            &["keys"][..],
            &["keys", "new"],
            &["keys", "new", "--name", "bot"],
            &["keys", "new", "--level", "view"],
            &["keys", "new", "--name", "bot", "--level", "admin"],
            &["keys", "new", "--name", "bot", "--level"],
            &["keys", "old", "--name", "bot", "--level", "view"],
        ] {
            let (code, out, err) = run_line(&process(words));
            assert_eq!((code, out.as_str()), (EXIT_USAGE, ""), "{words:?}");
            assert!(!err.contains("server_unreachable"), "the service was asked for {words:?}: {err}");
        }
    }

    #[test]
    fn the_help_names_every_field_json_prints_in_both_languages() {
        for lang in [Lang::En, Lang::Ko] {
            let spec = command();
            let command = super::super::localized(
                (spec.args)(clap::Command::new(spec.name), lang),
                spec.about.pick(lang),
                lang,
            );
            let help = command.try_get_matches_from(["keys", "--help"]).unwrap_err().render().to_string();
            let line = help.lines().find(|line| line.contains("--json")).unwrap();
            let named = &line[line.find("`{").unwrap() + 2..line.find("}`").unwrap()];
            assert_eq!(named, "connection, key, address", "{lang:?}: {help}");
            // And what `address` is: the MCP address, or null while the entrance is closed.
            assert!(
                line.contains("`address`") && line.contains("MCP") && line.contains("null"),
                "{lang:?}: {help}"
            );
        }
    }

    #[test]
    fn without_the_service_no_key_is_issued() {
        let (code, out, err) = run_line(&process(&["keys", "new", "--name", "bot", "--level", "view"]));
        assert_eq!((code, out.as_str()), (EXIT_FAILED, ""));
        assert!(err.contains("server_unreachable"), "{err}");
    }

    #[test]
    fn the_remark_names_the_connection_how_to_revoke_it_and_the_address_it_opens() {
        let answer = json!({"connection": {"id": "c_1a2b3c4d", "name": "bot", "level": "view"},
            "key": "tnw_secret", "address": "https://box.example.ts.net"});
        let said = remark(&answer, Lang::En);
        assert!(said.contains("c_1a2b3c4d \"bot\" (view)"), "{said}");
        assert!(
            said.contains("shown this once") && said.contains("tenawa connections revoke c_1a2b3c4d"),
            "{said}"
        );
        assert!(said.contains("It opens the MCP address https://box.example.ts.net"), "{said}");
        assert!(!said.contains("tnw_secret"), "the remark does not repeat the key");
        assert!(remark(&answer, Lang::Ko).contains("한 번만"));

        let closed =
            json!({"connection": {"id": "c_1a2b3c4d", "name": "bot", "level": "view"}, "address": null});
        assert!(
            remark(&closed, Lang::En).contains("not listening right now"),
            "{}",
            remark(&closed, Lang::En)
        );
    }
}
