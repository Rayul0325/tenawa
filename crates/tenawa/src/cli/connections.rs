//! `tenawa connections`: who may reach this computer from outside.
//!
//! - `tenawa connections` lists them: id, name, kind, level, created, last
//!   used (the two times in this computer's local time). `--json` prints
//!   the rows as they are, with their times in UTC:
//!   `[{id, name, kind, level, created_at, last_used_at}]`.
//! - `tenawa connections level <id> view|full` changes what one may do; it
//!   holds from that connection's next request on.
//! - `tenawa connections revoke <id>` removes one. A call of it that is
//!   running finishes and is recorded, but its answer is not given to the
//!   revoked connection; its next request is refused.
//!
//! All of it is done by the service of the main computer, over the inside
//! channel.

use super::approve::join_grants;
use super::local_time::local_time;
use super::{App, CommandSpec, EXIT_FAILED, EXIT_OK, EXIT_USAGE, Out};
use crate::lang::{Lang, Words, padded};
use crate::process::LocalZone;
use crate::remote::manage::{OP_CONNECTION_LEVEL, OP_CONNECTION_REVOKE, OP_CONNECTIONS, Reason};
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Value, json};
use tenawa_core::ToolError;

pub fn command() -> CommandSpec {
    CommandSpec {
        name: "connections",
        about: Words::new(
            "List the connections from outside, change a level, or revoke one",
            "바깥 연결을 보여 주고, 단계를 바꾸거나 끊습니다",
        ),
        hidden: false,
        args,
        run,
    }
}

fn args(command: clap::Command, lang: Lang) -> clap::Command {
    command
        .override_usage(
            "tenawa connections [--json]\n       tenawa connections level <ID> <view|full>\n       tenawa connections revoke <ID>",
        )
        .arg(
            Arg::new("action").value_name("ACTION").value_parser(["level", "revoke"]).help(
                lang.pick(
                    "`level` changes a connection's level, `revoke` removes it. Left out: list them",
                    "`level` 은 연결의 단계를 바꾸고 `revoke` 는 끊습니다. 안 주면 목록을 보여 줍니다",
                )
                .to_string(),
            ),
        )
        .arg(
            Arg::new("id")
                .value_name("ID")
                .help(lang.pick("The connection's id (c_...)", "연결의 id (c_...)").to_string()),
        )
        .arg(
            Arg::new("level").value_name("LEVEL").value_parser(["view", "full"]).help(
                lang.pick(
                    "The new level: view (read only) or full (everything)",
                    "새 단계: view (읽기만) 또는 full (전부)",
                )
                .to_string(),
            ),
        )
        .arg(
            Arg::new("json")
                .long("json")
                .action(ArgAction::SetTrue)
                .help(lang.pick("Print JSON instead of text", "글 대신 JSON 으로 출력합니다").to_string()),
        )
}

/// Ask the service of this computer for one operation. A failure is said
/// on standard error ([`refusal_text`]) and gives `None`.
pub(crate) fn ask(app: &App<'_>, op: &'static str, params: Value, out: &mut Out<'_>) -> Option<Value> {
    let client = app.client();
    match app.block_on(async move { client.request(op, params).await }) {
        Ok(Ok(answer)) => Some(answer),
        Ok(Err(error)) => {
            out.complain(&refusal_text(&error, app.lang));
            None
        }
        Err(problem) => {
            out.complain(&problem);
            None
        }
    }
}

/// A refusal of the service for a person: its code, then what it says. In
/// Korean when the refusal names a [`Reason`] this version knows (with the
/// values its sentence needs); otherwise, and in English, the service's
/// own sentence.
pub(crate) fn refusal_text(error: &ToolError, lang: Lang) -> String {
    let said = match lang {
        Lang::En => None,
        Lang::Ko => korean(error),
    };
    format!("{}: {}", error.code, said.unwrap_or_else(|| error.message.clone()))
}

/// The Korean sentence for a refusal's reason; `None` without a known
/// reason or without a value the sentence needs.
fn korean(error: &ToolError) -> Option<String> {
    let value = |key: &str| error.extra.get(key).and_then(Value::as_str);
    Some(match Reason::of(error)? {
        Reason::JoinedComputer => {
            let main = value("main_address")
                .and_then(super::status::shown_main_address)
                .map(|address| format!("({address})"))
                .unwrap_or_default();
            format!(
                "이 컴퓨터는 대표 컴퓨터{main}에 합류해 있습니다. 요청 승인, 열쇠 발급, 연결 관리는 대표 컴퓨터에서만 할 수 있으니 거기서 실행하세요."
            )
        }
        Reason::BadNumber => "확인 번호는 123-456 처럼 여섯 자리 숫자입니다.".to_string(),
        Reason::NoRequest => format!(
            "{} 번으로 기다리는 요청이 없습니다. 만료되었을 수 있습니다 (`tenawa pending` 으로 기다리는 요청을 봅니다).",
            value("number")?
        ),
        Reason::EmptyName => "이름에 보여 줄 수 있는 글자가 없습니다.".to_string(),
        Reason::NameTaken => format!(
            "이름이 `{}` 인 연결이 이미 있습니다. 다른 이름을 고르세요 (`tenawa connections` 로 목록을 봅니다).",
            value("name")?
        ),
        Reason::NoConnection => {
            format!("id 가 `{}` 인 연결이 없습니다 (`tenawa connections` 로 목록을 봅니다).", value("id")?)
        }
        Reason::MemberHasNoLevel => "합류한 컴퓨터에는 단계가 없어서 바꿀 것이 없습니다.".to_string(),
        Reason::HostJoined => format!(
            "이름이 \"{}\" 인 컴퓨터가 이미 합류해 있습니다. 아무것도 승인하지 않았습니다.",
            value("host")?
        ),
        Reason::JoinNotConfirmed => {
            let number = value("number")?;
            format!(
                "요청 {number} 은(는) 합류 요청이고, 아무것도 승인하지 않았습니다. {} 승인하려면 합류임을 밝히세요: `tenawa approve {number} --join`.",
                join_grants(Lang::Ko, value("host")?)
            )
        }
        Reason::NotAJoin => {
            let number = value("number")?;
            format!(
                "요청 {number} 은(는) 합류 요청이 아니라 로그인 요청(앱 하나가 이 컴퓨터에 연결하려는 요청)이고, 아무것도 승인하지 않았습니다. 로그인은 단계와 함께 승인합니다: `tenawa approve {number} --level view|full`."
            )
        }
    })
}

fn run(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    let word = |name: &str| matches.get_one::<String>(name).map(String::as_str);
    let json_wanted = matches.get_flag("json");
    let (op, params) = match (word("action"), word("id"), word("level")) {
        (None, None, None) => (OP_CONNECTIONS, json!({})),
        (Some("level"), Some(id), Some(level)) => (OP_CONNECTION_LEVEL, json!({"id": id, "level": level})),
        (Some("revoke"), Some(id), None) => (OP_CONNECTION_REVOKE, json!({"id": id})),
        _ => {
            out.complain(app.pick(
                "say `tenawa connections`, `tenawa connections level <id> view|full` or `tenawa connections revoke <id>`",
                "`tenawa connections`, `tenawa connections level <id> view|full`, `tenawa connections revoke <id>` 중 하나로 적어 주세요",
            ));
            return EXIT_USAGE;
        }
    };
    let Some(answer) = ask(app, op, params, out) else { return EXIT_FAILED };
    match op {
        OP_CONNECTIONS if json_wanted => out.json(&answer["connections"]),
        OP_CONNECTIONS => out.write(&as_text(&answer["connections"], app.lang, app.process.local_zone)),
        _ if json_wanted => out.json(&answer),
        OP_CONNECTION_LEVEL => out.say(&level_sentence(&answer["connection"], app.lang)),
        _ => out.say(&revoked_sentence(&answer["connection"], app.lang)),
    }
    EXIT_OK
}

/// One connection in a few words: `c_1a2b3c4d "name"`.
pub(crate) fn named(connection: &Value) -> String {
    format!(
        "{} \"{}\"",
        connection["id"].as_str().unwrap_or_default(),
        connection["name"].as_str().unwrap_or_default()
    )
}

fn level_sentence(connection: &Value, lang: Lang) -> String {
    let level = connection["level"].as_str().unwrap_or_default();
    let mut said = match lang {
        Lang::En => {
            format!("Connection {} is `{level}` now. It holds from its next request on.", named(connection))
        }
        Lang::Ko => {
            format!("연결 {} 의 단계를 `{level}` 로 바꿨습니다. 다음 요청부터 적용됩니다.", named(connection))
        }
    };
    // Raised to `full`: the app may still show the list of tools it took when it connected (tenawa
    // answers the new list at once but sends no notice that it changed). Lowering says nothing more.
    if level == tenawa_core::Level::Full.as_str() {
        said.push('\n');
        said.push_str(lang.pick(
            "If the app still shows the old list of tools, refresh the list of tools in the app.",
            "앱이 옛 도구 목록을 그대로 보여 주면 앱에서 도구 목록을 새로 고치세요.",
        ));
    }
    said
}

/// What is said of a connection that was revoked. A login or a key is an
/// outside connection: a call of it that is running goes on to its end, but
/// its answer is not given to it. A joined computer is not (the line of
/// joined computers is not wrapped): a call that was already handed to it is
/// still answered, and nothing new is handed to it.
fn revoked_sentence(connection: &Value, lang: Lang) -> String {
    let joined = connection["kind"] == "member";
    match (lang, joined) {
        (Lang::En, false) => format!(
            "Connection {} is revoked. A call of it that is running goes on to its end but its answer is not given to it; its next request is refused.",
            named(connection)
        ),
        (Lang::En, true) => format!(
            "Connection {} is revoked. A call already handed to that computer is still answered; nothing new is handed to it.",
            named(connection)
        ),
        (Lang::Ko, false) => format!(
            "연결 {} 을(를) 끊었습니다. 실행 중인 호출은 끝까지 가지만 그 답은 이 연결에 가지 않고, 그 뒤 요청은 거절됩니다.",
            named(connection)
        ),
        (Lang::Ko, true) => format!(
            "연결 {} 을(를) 끊었습니다. 그 컴퓨터에 이미 넘긴 호출의 답은 계속 받고, 새 호출은 넘기지 않습니다.",
            named(connection)
        ),
    }
}

/// The connections as a table for a person. The two times of a row are
/// shown in the local time `zone`.
pub fn as_text(connections: &Value, lang: Lang, zone: LocalZone) -> String {
    let rows = connections.as_array().map(Vec::as_slice).unwrap_or_default();
    if rows.is_empty() {
        return format!(
            "{}\n",
            lang.pick(
                "No connection yet. `tenawa keys new --name <name> --level view|full` issues a key; an app's login is approved with `tenawa approve <number>`.",
                "아직 연결이 없습니다. `tenawa keys new --name <이름> --level view|full` 로 열쇠를 발급하고, 앱의 로그인은 `tenawa approve <번호>` 로 승인합니다.",
            )
        );
    }
    let none = lang.none();
    // Only the two columns that hold a time are shown as one: a name that
    // happens to read like a time is a name.
    let cell = |row: &Value, key: &str, is_time: bool| match row[key].as_str() {
        Some(time) if is_time => local_time(time, zone),
        Some(text) => text.to_string(),
        None => none.to_string(),
    };
    let heads = [
        ("id", "ID", false),
        ("name", lang.pick("NAME", "이름"), false),
        ("kind", lang.pick("KIND", "종류"), false),
        ("level", lang.pick("LEVEL", "단계"), false),
        ("created_at", lang.pick("CREATED", "만든 때"), true),
        ("last_used_at", lang.pick("LAST USED", "마지막 사용"), true),
    ];
    let table: Vec<Vec<String>> =
        std::iter::once(heads.iter().map(|(_, head, _)| (*head).to_string()).collect())
            .chain(
                rows.iter()
                    .map(|row| heads.iter().map(|(key, _, is_time)| cell(row, key, *is_time)).collect()),
            )
            .collect();
    let widths: Vec<usize> = (0..heads.len())
        .map(|column| table.iter().map(|line| crate::lang::display_width(&line[column])).max().unwrap_or(0))
        .collect();
    let mut text = String::new();
    for line in table {
        let cells: Vec<String> = line.iter().zip(&widths).map(|(cell, width)| padded(cell, *width)).collect();
        text.push_str(cells.join("  ").trim_end());
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::super::testing::{process, run_line};
    use super::*;
    use tenawa_core::ErrorCode;

    /// The local time the tests show: nine hours east of UTC.
    const KST: LocalZone = LocalZone::Fixed(9 * 3600);

    fn rows() -> Value {
        json!([
            {"id": "c_1a2b3c4d", "name": "Chat App", "kind": "login", "level": "view",
             "created_at": "2026-03-01T10:00:00Z", "last_used_at": "2026-03-02T08:30:00Z"},
            {"id": "c_5e6f7a8b", "name": "studio", "kind": "member", "level": null,
             "created_at": "2026-03-01T11:00:00Z", "last_used_at": null},
        ])
    }

    #[test]
    fn the_list_has_the_six_fields_and_says_none_where_there_is_none() {
        let text = as_text(&rows(), Lang::En, KST);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[0].split_whitespace().collect::<Vec<_>>(),
            ["ID", "NAME", "KIND", "LEVEL", "CREATED", "LAST", "USED"]
        );
        // The two times in the local time that was given; no time is "none".
        assert_eq!(
            lines[1],
            "c_1a2b3c4d  Chat App  login   view   2026-03-01 19:00:00 +09:00  2026-03-02 17:30:00 +09:00"
        );
        assert_eq!(lines[2], "c_5e6f7a8b  studio    member  none   2026-03-01 20:00:00 +09:00  none");
        assert_eq!(lines.len(), 3);
        // The same rows on the clock of UTC.
        let utc = as_text(&rows(), Lang::En, LocalZone::Fixed(0));
        assert!(utc.contains("2026-03-01 10:00:00 +00:00  2026-03-02 08:30:00 +00:00"), "{utc}");

        let korean = as_text(&rows(), Lang::Ko, KST);
        let lines: Vec<&str> = korean.lines().collect();
        assert_eq!(
            lines[0].split_whitespace().collect::<Vec<_>>(),
            ["ID", "이름", "종류", "단계", "만든", "때", "마지막", "사용"]
        );
        assert_eq!(
            lines[1],
            "c_1a2b3c4d  Chat App  login   view  2026-03-01 19:00:00 +09:00  2026-03-02 17:30:00 +09:00"
        );
        assert_eq!(lines[2], "c_5e6f7a8b  studio    member  없음  2026-03-01 20:00:00 +09:00  없음");
    }

    #[test]
    fn only_the_two_times_of_a_row_are_shown_as_times() {
        // A connection may be named anything, also like a time: its name is
        // shown as it was given.
        let rows = json!([{"id": "c_1a2b3c4d", "name": "2026-03-01T10:00:00Z", "kind": "key",
            "level": "full", "created_at": "2026-03-01T10:00:00Z", "last_used_at": null}]);
        let text = as_text(&rows, Lang::En, KST);
        assert_eq!(
            text.lines().nth(1).unwrap(),
            "c_1a2b3c4d  2026-03-01T10:00:00Z  key   full   2026-03-01 19:00:00 +09:00  none"
        );
    }

    #[test]
    fn an_empty_list_says_how_a_connection_comes_about() {
        for empty in [json!([]), Value::Null] {
            let text = as_text(&empty, Lang::En, KST);
            assert!(text.contains("tenawa keys new") && text.contains("tenawa approve"), "{text}");
        }
    }

    #[test]
    fn words_that_do_not_fit_are_a_usage_error_and_ask_nothing() {
        for words in [
            &["connections", "level"][..],
            &["connections", "level", "c_1"],
            &["connections", "revoke"],
            &["connections", "revoke", "c_1", "view"],
        ] {
            let (code, out, err) = run_line(&process(words));
            assert_eq!((code, out.as_str()), (EXIT_USAGE, ""), "{words:?}");
            assert!(err.contains("tenawa connections level"), "{err}");
        }
        // Words clap itself refuses: an action or a level that does not exist.
        for words in [&["connections", "delete", "c_1"][..], &["connections", "level", "c_1", "admin"]] {
            let (code, out, _) = run_line(&process(words));
            assert_eq!((code, out.as_str()), (EXIT_USAGE, ""), "{words:?}");
        }
    }

    #[test]
    fn without_the_service_nothing_is_listed_or_changed() {
        for words in [
            &["connections"][..],
            &["connections", "level", "c_1", "full"],
            &["connections", "revoke", "c_1"],
        ] {
            let (code, out, err) = run_line(&process(words));
            assert_eq!((code, out.as_str()), (EXIT_FAILED, ""), "{words:?}");
            assert!(err.contains("server_unreachable"), "{err}");
        }
    }

    /// A refusal for `reason` with every value a sentence may name.
    fn refused(reason: Reason) -> ToolError {
        ToolError::new(ErrorCode::InvalidInput, "The service's own sentence.")
            .with("reason", reason.as_str())
            .with("main_address", "https://main.example")
            .with("number", "123-456")
            .with("name", "bot")
            .with("id", "c_1a2b3c4d")
            .with("host", "mb")
    }

    #[test]
    fn a_refusal_of_a_joined_computer_does_not_name_a_main_address_that_is_not_plain() {
        let error = refused(Reason::JoinedComputer)
            .with("main_address", "https://user:fake-pass-word@main.example/?key=fake-key-word");
        let said = refusal_text(&error, Lang::Ko);
        assert!(!said.contains("fake-") && !said.contains("main.example") && !said.contains("()"), "{said}");
        assert!(said.contains("대표 컴퓨터에 합류해 있습니다"), "{said}");
    }

    #[test]
    fn a_refusal_for_a_known_reason_is_said_in_the_chosen_language() {
        for reason in Reason::ALL {
            let error = refused(reason);
            assert_eq!(refusal_text(&error, Lang::En), "invalid_input: The service's own sentence.");
            let korean = refusal_text(&error, Lang::Ko);
            assert!(korean.starts_with("invalid_input: "), "{reason:?}: {korean}");
            assert!(!korean.contains("service's own"), "{reason:?}: {korean}");
            assert!(korean.chars().any(|c| ('가'..='힣').contains(&c)), "{reason:?}: {korean}");
        }
        // With the values its sentence names.
        let said = |reason| refusal_text(&refused(reason), Lang::Ko);
        assert!(said(Reason::JoinedComputer).contains("대표 컴퓨터(https://main.example)에 합류해"));
        assert!(said(Reason::NoRequest).contains("123-456 번으로 기다리는 요청이 없습니다"));
        assert!(said(Reason::NameTaken).contains("이름이 `bot` 인 연결이 이미 있습니다"));
        assert!(said(Reason::NoConnection).contains("id 가 `c_1a2b3c4d` 인 연결이 없습니다"));
        assert!(said(Reason::HostJoined).contains("이름이 \"mb\" 인 컴퓨터가 이미 합류해"));
        // A join that was not said to be one: what it is, what a join grants, and how to say it.
        let not_confirmed = said(Reason::JoinNotConfirmed);
        assert!(not_confirmed.contains("요청 123-456 은(는) 합류 요청이고, 아무것도 승인하지 않았습니다."));
        assert!(
            not_confirmed.contains(
                "컴퓨터 \"mb\" 이(가) 내 모든 컴퓨터의 모든 세션을 숨긴 세션까지, 가림 없이 보고 조작합니다."
            ),
            "{not_confirmed}"
        );
        assert!(not_confirmed.ends_with("`tenawa approve 123-456 --join`."), "{not_confirmed}");
        let not_a_join = said(Reason::NotAJoin);
        assert!(
            not_a_join.contains(
                "요청 123-456 은(는) 합류 요청이 아니라 로그인 요청(앱 하나가 이 컴퓨터에 연결하려는 요청)이고, 아무것도 승인하지 않았습니다."
            ),
            "{not_a_join}"
        );
        assert!(not_a_join.ends_with("`tenawa approve 123-456 --level view|full`."), "{not_a_join}");
        // A joined computer whose settings name no main address.
        let bare = ToolError::new(ErrorCode::Unsupported, "x").with("reason", "joined_computer");
        assert!(refusal_text(&bare, Lang::Ko).starts_with("unsupported: 이 컴퓨터는 대표 컴퓨터에 합류해"));
    }

    #[test]
    fn a_refusal_without_a_known_reason_is_said_as_the_service_said_it() {
        let plain =
            ToolError::new(ErrorCode::Internal, "tenawa could not use its own files on this computer.");
        // A reason of a later version, and a known one without the value its sentence needs.
        let later =
            ToolError::new(ErrorCode::InvalidInput, "Something new.").with("reason", "a_later_reason");
        let unvalued = ToolError::new(ErrorCode::NotFound, "No request waits under the number 123-456.")
            .with("reason", Reason::NoRequest.as_str());
        for error in [plain, later, unvalued] {
            for lang in [Lang::En, Lang::Ko] {
                assert_eq!(
                    refusal_text(&error, lang),
                    format!("{}: {}", error.code, error.message),
                    "{lang:?}"
                );
            }
        }
    }

    #[test]
    fn what_was_done_is_said_in_one_sentence() {
        let connection = &rows()[0];
        assert_eq!(
            level_sentence(connection, Lang::En),
            "Connection c_1a2b3c4d \"Chat App\" is `view` now. It holds from its next request on."
        );
        assert!(
            revoked_sentence(connection, Lang::En)
                .starts_with("Connection c_1a2b3c4d \"Chat App\" is revoked.")
        );
        assert!(level_sentence(connection, Lang::Ko).contains("바꿨습니다"));
        assert!(revoked_sentence(connection, Lang::Ko).contains("끊었습니다"));
    }

    #[test]
    fn raising_a_level_to_full_adds_the_line_about_the_list_of_tools_and_lowering_it_does_not() {
        let rows = rows();
        let view = &rows[0];
        let full = json!({"id": "c_1a2b3c4d", "name": "Chat App", "level": "full"});
        assert_eq!(
            level_sentence(&full, Lang::En),
            "Connection c_1a2b3c4d \"Chat App\" is `full` now. It holds from its next request on.\nIf the app still shows the old list of tools, refresh the list of tools in the app."
        );
        assert_eq!(
            level_sentence(&full, Lang::Ko),
            "연결 c_1a2b3c4d \"Chat App\" 의 단계를 `full` 로 바꿨습니다. 다음 요청부터 적용됩니다.\n앱이 옛 도구 목록을 그대로 보여 주면 앱에서 도구 목록을 새로 고치세요."
        );
        for lang in [Lang::En, Lang::Ko] {
            assert_eq!(view["level"], "view");
            assert!(!level_sentence(view, lang).contains('\n'), "{lang:?}");
        }
    }

    #[test]
    fn the_revoke_of_a_joined_computer_says_what_is_true_of_it_and_not_that_its_answer_is_not_given() {
        let (outside, joined) = (&rows()[0], &rows()[1]);
        // An outside connection: the running call goes on, its answer is not given.
        assert!(revoked_sentence(outside, Lang::En).contains("its answer is not given to it"));
        assert!(revoked_sentence(outside, Lang::Ko).contains("그 답은 이 연결에 가지 않고"));
        // A joined computer: what was handed to it is still answered, nothing new goes.
        assert_eq!(
            revoked_sentence(joined, Lang::En),
            "Connection c_5e6f7a8b \"studio\" is revoked. A call already handed to that computer is still answered; nothing new is handed to it."
        );
        assert_eq!(
            revoked_sentence(joined, Lang::Ko),
            "연결 c_5e6f7a8b \"studio\" 을(를) 끊었습니다. 그 컴퓨터에 이미 넘긴 호출의 답은 계속 받고, 새 호출은 넘기지 않습니다."
        );
    }
}
