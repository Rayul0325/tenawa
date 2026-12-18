//! `tenawa approve <number>`, `tenawa deny <number>` and `tenawa pending`:
//! the requests that wait for a person at the main computer.
//!
//! A request is what somebody outside asked for and what nothing but these
//! commands can grant: an app that wants to become a connection. It shows
//! its asker a confirmation number; here the number is typed back.
//!
//! `approve` first shows what is asked (for a login: the app's name, the
//! address it returns to and the address it asked for), then needs a
//! level. With `--level view|full` it runs without a person, so that an
//! agent can do it; without, it asks on the terminal. There is no default
//! level: no answer, nothing approved. A computer that asks to join has no
//! level: it is approved without one, and a `--level` given for it is
//! refused by the service (nothing is approved).
//!
//! A request to join is approved only as a join. A joined computer is the
//! widest grant there is, so `approve <number>` alone never joins one:
//!
//! - on a terminal (standard input is one, and no `--json`), the command
//!   says what a join grants and asks for a `yes`; any other answer
//!   approves nothing;
//! - where nobody can be asked, the approval needs `--join`. Without it the
//!   service refuses, and its refusal says that this is a request to join,
//!   what a join grants and how to approve it.
//!
//! The rule itself is the service's (it takes a join only from an approval
//! that says `join`), so that no other caller of the operation can skip
//! it; this command passes on what it was told, or what the person
//! answered. `--join` for a request that is no join is refused there too.

use super::connections::{ask, named};
use super::local_time::local_time;
use super::{App, CommandSpec, EXIT_FAILED, EXIT_OK, Out};
use crate::lang::{Lang, Words, display_width, padded};
use crate::process::LocalZone;
use crate::remote::manage::{self, OP_APPROVE, OP_DENY, OP_PENDING};
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Value, json};
use std::io::BufRead;

/// How often the level is asked for before the command gives up.
pub(super) const TRIES: usize = 3;

pub fn approve_command() -> CommandSpec {
    CommandSpec {
        name: "approve",
        about: Words::new(
            "Approve a waiting request by its confirmation number",
            "기다리는 요청을 확인 번호로 승인합니다",
        ),
        hidden: false,
        args: |command, lang: Lang| {
            number_arg(command, lang)
                .arg(
                    Arg::new("level").long("level").value_name("LEVEL").value_parser(["view", "full"]).help(
                        lang.pick(
                            "What the connection may do: view (read only) or full (everything). Left out: asked on the terminal",
                            "연결이 할 수 있는 일: view (읽기만) 또는 full (전부). 안 주면 터미널에서 묻습니다",
                        )
                        .to_string(),
                    ),
                )
                .arg(
                    Arg::new("name").long("name").value_name("NAME").help(
                        lang.pick(
                            "What the connection is called instead of the name the app gave itself",
                            "앱이 스스로 밝힌 이름 대신 쓸 연결 이름",
                        )
                        .to_string(),
                    ),
                )
                .arg(
                    Arg::new("join").long("join").action(ArgAction::SetTrue).help(
                        lang.pick(
                            "Say that the request is another computer's request to join, and approve it. A join is approved only this way where nobody can be asked (no terminal, or --json); on a terminal it is asked about instead",
                            "요청이 다른 컴퓨터의 합류 요청임을 밝히고 승인합니다. 물어볼 사람이 없는 곳(터미널 없음, 또는 --json)에서는 이 옵션으로만 합류를 승인하고, 터미널에서는 대신 물어봅니다",
                        )
                        .to_string(),
                    ),
                )
        },
        run: approve,
    }
}

pub fn deny_command() -> CommandSpec {
    CommandSpec {
        name: "deny",
        about: Words::new(
            "Refuse a waiting request by its confirmation number",
            "기다리는 요청을 확인 번호로 거절합니다",
        ),
        hidden: false,
        args: number_arg,
        run: deny,
    }
}

pub fn pending_command() -> CommandSpec {
    CommandSpec {
        name: "pending",
        about: Words::new("Show the requests that wait for approval", "승인을 기다리는 요청을 보여 줍니다"),
        hidden: false,
        args: json_arg,
        run: pending,
    }
}

fn json_arg(command: clap::Command, lang: Lang) -> clap::Command {
    command.arg(
        Arg::new("json")
            .long("json")
            .action(ArgAction::SetTrue)
            .help(lang.pick("Print JSON instead of text", "글 대신 JSON 으로 출력합니다").to_string()),
    )
}

fn number_arg(command: clap::Command, lang: Lang) -> clap::Command {
    json_arg(command, lang).arg(
        Arg::new("number").value_name("NUMBER").required(true).help(
            lang.pick(
                "The confirmation number the asker was shown (123-456)",
                "요청한 쪽 화면에 나온 확인 번호 (123-456)",
            )
            .to_string(),
        ),
    )
}

fn approve(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    let mut keyboard = std::io::stdin().lock();
    approve_with(app, matches, out, &mut keyboard, app.process.stdin_terminal)
}

/// What is known when `approve` decides whether to ask a person about a
/// request to join.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Asking {
    /// The request is a request to join.
    is_join: bool,
    /// `--join` was given: the caller said that it approves a join.
    says_join: bool,
    /// `--level` was given (which no join takes: the service refuses it).
    level_given: bool,
    /// Standard input is a terminal: somebody can be asked.
    at_terminal: bool,
    /// `--json` was given: standard output is the answer for a program.
    json_wanted: bool,
}

impl Asking {
    /// Whether the person is asked to confirm a join: only for a request
    /// to join that was not said to be one, and only where a person can
    /// answer (a terminal, and no `--json`). Everywhere else nothing is
    /// asked, and the approval goes to the service as it was given.
    fn about_the_join(self) -> bool {
        self.is_join && !self.says_join && !self.level_given && self.at_terminal && !self.json_wanted
    }
}

/// `approve`, reading from `keyboard` what a person is asked: the level
/// when no `--level` gives it, and, at a terminal (`at_terminal`), whether
/// a join is meant.
fn approve_with(
    app: &App<'_>,
    matches: &ArgMatches,
    out: &mut Out<'_>,
    keyboard: &mut dyn BufRead,
    at_terminal: bool,
) -> u8 {
    let word = |name: &str| matches.get_one::<String>(name).cloned();
    let (number, json_wanted) = (word("number").unwrap_or_default(), matches.get_flag("json"));
    let says_join = matches.get_flag("join");

    // What is asked, before anything is decided.
    let Some(shown) = ask(app, OP_APPROVE, json!({"number": number, "preview": true}), out) else {
        return EXIT_FAILED;
    };
    if shown["status"] == "already_handled" {
        return already_handled(app, &shown, json_wanted, out);
    }
    let request = &shown["request"];
    // The level is asked for when the request needs one and none was given.
    // (With `--join` nothing is asked: a request that needs a level is no
    // join, and the service says so.)
    let asking = request["needs_level"] == true && word("level").is_none() && !says_join;
    let asking_about_the_join = Asking {
        is_join: request["kind"] == "join",
        says_join,
        level_given: word("level").is_some(),
        at_terminal,
        json_wanted,
    }
    .about_the_join();
    // What is asked is shown before anything is decided; whoever is asked
    // for the level has it in front of them. With `--json` standard output
    // is the answer alone, so it goes to standard error.
    if !json_wanted {
        out.write(&request_text(request, app.lang));
    } else if asking {
        let _ = write!(out.err, "{}", request_text(request, app.lang));
    }
    // A level that was given always goes to the service, also for a request
    // that takes none (a computer that asks to join): the service refuses
    // it, and nothing is approved. Dropping it here would join the computer
    // although `--level view` was said, and a join is the widest grant
    // there is.
    let level = match (asking, word("level")) {
        (_, Some(level)) => Some(level),
        (false, None) => None,
        (true, None) => match choose_level(app.lang, out, keyboard, at_terminal) {
            Some(level) => Some(level),
            None => {
                out.complain(app.pick(
                    "no level was chosen, so nothing was approved (there is no default level; `--level view|full` says it without a question)",
                    "단계를 고르지 않아 아무것도 승인하지 않았습니다 (기본 단계는 없습니다. `--level view|full` 로 묻지 않고 줄 수 있습니다)",
                ));
                return EXIT_FAILED;
            }
        },
    };
    // A join is approved only as a join: said with `--join`, or by the
    // person who is asked here. Where nobody can be asked the approval goes
    // out as it was given, and the service refuses a join that was not
    // said to be one.
    let join = if asking_about_the_join {
        let host = request["host"].as_str().unwrap_or_default();
        if !confirms_join(app.lang, host, out, keyboard, at_terminal) {
            out.complain(&join_not_confirmed_sentence(request, app.lang));
            return EXIT_FAILED;
        }
        true
    } else {
        says_join
    };
    let chosen = Approval { number: &number, request, level: level.as_deref(), name: word("name"), join };
    match approve_shown(app, out, json_wanted, &chosen) {
        Ok(done) => {
            if json_wanted {
                out.json(&done);
            } else {
                out.say(&approved_sentence(&done, app.lang));
            }
            EXIT_OK
        }
        Err(code) => code,
    }
}

/// What an approval of a request that a person was shown says: the number
/// that was typed, the request that was shown under it, and what is
/// decided about it.
pub(super) struct Approval<'a> {
    pub number: &'a str,
    /// The request as the preview showed it: its `id` binds the approval.
    pub request: &'a Value,
    pub level: Option<&'a str>,
    /// What the connection is called instead of the app's own name.
    pub name: Option<String>,
    pub join: bool,
}

/// Approve the request that was shown, through the service. The approval is
/// for the request that was shown (its `id` goes with it), and for no other
/// that may have its number by now. `Ok` is the service's answer of an
/// approval that was made; `Err` is the exit code of one that was not, after
/// it was said (a number handled before, a number that stands for another
/// request by now, a refusal). The one path `approve` and `connect` share.
pub(super) fn approve_shown(
    app: &App<'_>,
    out: &mut Out<'_>,
    json_wanted: bool,
    approval: &Approval<'_>,
) -> Result<Value, u8> {
    let params = json!({"number": approval.number, "request": approval.request["id"],
        "level": approval.level, "name": approval.name, "join": approval.join});
    let Some(done) = ask(app, OP_APPROVE, params, out) else { return Err(EXIT_FAILED) };
    if done["status"] == "already_handled" {
        return Err(already_handled(app, &done, json_wanted, out));
    }
    if done["status"] == "changed" {
        if json_wanted {
            out.json(&done);
        } else {
            out.complain(&changed_sentence(&done, app.lang));
        }
        return Err(EXIT_FAILED);
    }
    Ok(done)
}

/// Whether the line a question stands on is still open after `answer` was
/// read. A question is written without a line break, so that the answer
/// stands behind it, and the only thing that ends its line is the Enter of
/// a person at a terminal, which the terminal shows. Where the input ended,
/// where the answer came without a line break, and where the input is no
/// terminal (nothing shows what was read), whatever is written next would
/// stand on the question's line.
fn question_line_is_open(answer: &str, at_terminal: bool) -> bool {
    !(at_terminal && answer.ends_with('\n'))
}

/// Read the answer to a question that was just written without a line
/// break, and end the question's line when the answer did not
/// ([`question_line_is_open`]). The end of the input, and an input that
/// cannot be read, leave the answer empty: no answer.
pub(super) fn read_answer(out: &mut Out<'_>, keyboard: &mut dyn BufRead, at_terminal: bool) -> String {
    let _ = out.err.flush();
    let mut answer = String::new();
    let _ = keyboard.read_line(&mut answer);
    if question_line_is_open(&answer, at_terminal) {
        let _ = writeln!(out.err);
    }
    answer
}

/// Ask for the level on the terminal. `None` when no level was given:
/// an empty line, the end of the input, or [`TRIES`] answers that are none.
fn choose_level(
    lang: Lang,
    out: &mut Out<'_>,
    keyboard: &mut dyn BufRead,
    at_terminal: bool,
) -> Option<String> {
    for _ in 0..TRIES {
        let _ = write!(
            out.err,
            "{}",
            lang.pick(
                "Level for this connection - view (read only) or full (everything); empty to cancel: ",
                "이 연결의 단계 - view (읽기만) 또는 full (전부). 그냥 Enter 는 취소: ",
            )
        );
        let line = read_answer(out, keyboard, at_terminal);
        match line.trim() {
            "" => return None,
            level @ ("view" | "full") => return Some(level.to_string()),
            _ => {}
        }
    }
    None
}

/// What approving the request to join of the computer `host` grants, in
/// one sentence. The English one is the service's own, which its refusal
/// of an unconfirmed join carries too.
pub(crate) fn join_grants(lang: Lang, host: &str) -> String {
    match lang {
        Lang::En => manage::join_grants(host),
        Lang::Ko => format!(
            "합류하면 컴퓨터 \"{host}\" 이(가) 내 모든 컴퓨터의 모든 세션을 숨긴 세션까지, 가림 없이 보고 조작합니다."
        ),
    }
}

/// Ask on the terminal whether the join of the computer `host` is meant,
/// after saying what it grants. Only the word `yes` confirms it: any other
/// answer, an empty line and the end of the input do not.
fn confirms_join(
    lang: Lang,
    host: &str,
    out: &mut Out<'_>,
    keyboard: &mut dyn BufRead,
    at_terminal: bool,
) -> bool {
    let _ = write!(
        out.err,
        "{} {}",
        join_grants(lang, host),
        lang.pick(
            "Type yes to approve this join; anything else approves nothing: ",
            "이 합류를 승인하려면 yes 를 입력하세요. 그 밖의 답은 아무것도 승인하지 않습니다: ",
        )
    );
    read_answer(out, keyboard, at_terminal).trim().eq_ignore_ascii_case("yes")
}

fn join_not_confirmed_sentence(request: &Value, lang: Lang) -> String {
    let number = request["number"].as_str().unwrap_or_default();
    match lang {
        Lang::En => format!(
            "the join was not confirmed, so nothing was approved (request {number} still waits; `tenawa approve {number} --join` approves it without a question)"
        ),
        Lang::Ko => format!(
            "합류를 확인하지 않아 아무것도 승인하지 않았습니다 (요청 {number} 은(는) 계속 기다립니다. `tenawa approve {number} --join` 으로 묻지 않고 승인할 수 있습니다)"
        ),
    }
}

fn deny(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    let number = matches.get_one::<String>("number").cloned().unwrap_or_default();
    let json_wanted = matches.get_flag("json");
    match deny_number(app, out, json_wanted, &number) {
        Ok(done) => {
            if json_wanted {
                out.json(&done);
            } else {
                out.say(&denied_sentence(&done["request"], app.lang));
            }
            EXIT_OK
        }
        Err(code) => code,
    }
}

/// Deny the request that waits under `number`, through the service. `Ok` is
/// the service's answer of a denial that was made; `Err` is the exit code of
/// one that was not, after it was said. The one path `deny` and `connect`
/// share.
pub(super) fn deny_number(
    app: &App<'_>,
    out: &mut Out<'_>,
    json_wanted: bool,
    number: &str,
) -> Result<Value, u8> {
    let Some(done) = ask(app, OP_DENY, json!({"number": number}), out) else { return Err(EXIT_FAILED) };
    if done["status"] == "already_handled" {
        return Err(already_handled(app, &done, json_wanted, out));
    }
    Ok(done)
}

fn pending(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    let Some(answer) = ask(app, OP_PENDING, json!({}), out) else { return EXIT_FAILED };
    if matches.get_flag("json") {
        out.json(&answer);
    } else {
        out.write(&pending_text(&answer["requests"], app.lang, app.process.local_zone));
    }
    EXIT_OK
}

/// A number that was decided before: said, and not a success, because this
/// command changed nothing.
pub(super) fn already_handled(app: &App<'_>, answer: &Value, json_wanted: bool, out: &mut Out<'_>) -> u8 {
    if json_wanted {
        out.json(answer);
    } else {
        out.complain(&already_handled_sentence(answer, app.lang));
    }
    EXIT_FAILED
}

fn already_handled_sentence(answer: &Value, lang: Lang) -> String {
    let number = answer["number"].as_str().unwrap_or_default();
    let approved = answer["outcome"] == "approved";
    match (lang, approved) {
        (Lang::En, true) => format!("request {number} was already handled: it was approved"),
        (Lang::En, false) => format!("request {number} was already handled: it was denied"),
        (Lang::Ko, true) => format!("요청 {number} 은(는) 이미 처리됨: 승인되었습니다"),
        (Lang::Ko, false) => format!("요청 {number} 은(는) 이미 처리됨: 거절되었습니다"),
    }
}

fn changed_sentence(answer: &Value, lang: Lang) -> String {
    let number = answer["number"].as_str().unwrap_or_default();
    match lang {
        Lang::En => format!(
            "the request under {number} changed: it is no longer the one that was shown, and nothing was approved. Look again (`tenawa pending`)"
        ),
        Lang::Ko => format!(
            "{number} 번의 요청이 바뀌었습니다: 보여 드린 요청이 아니므로 아무것도 승인하지 않았습니다. 다시 확인하세요 (`tenawa pending`)"
        ),
    }
}

/// What kind of request this is, in words. A kind this version does not
/// know is named as it is.
fn kind_words(kind: &str, lang: Lang) -> String {
    match (kind, lang) {
        ("login", Lang::En) => "Login request: an app asks to become a connection".to_string(),
        ("login", Lang::Ko) => "로그인 요청: 앱 하나가 이 컴퓨터에 연결하려고 합니다".to_string(),
        ("join", Lang::En) => "Join request: another computer asks to join this one".to_string(),
        ("join", Lang::Ko) => "합류 요청: 다른 컴퓨터가 이 컴퓨터에 합류하려고 합니다".to_string(),
        (other, Lang::En) => format!("Request of the kind `{other}`"),
        (other, Lang::Ko) => format!("`{other}` 종류의 요청"),
    }
}

/// One request for a person: which kind it is and what it asks for. A
/// login names its app and its addresses; a request to join names the
/// computer that asks.
pub fn request_text(request: &Value, lang: Lang) -> String {
    request_text_with(request, lang, Vec::new())
}

/// [`request_text`] with `more` labelled lines after the request's own.
/// All labels of the request share one column, measured in terminal
/// columns: a Korean label takes two per character.
fn request_text_with(request: &Value, lang: Lang, more: Vec<(&str, String)>) -> String {
    let field = |key: &str| request[key].as_str().unwrap_or(lang.none()).to_string();
    let mut lines = if request["kind"] == "join" {
        vec![(lang.pick("Computer", "컴퓨터"), field("host"))]
    } else {
        vec![
            (lang.pick("App", "앱"), field("app")),
            (lang.pick("Returns to", "돌아갈 주소"), field("return_to")),
            (lang.pick("Asked for", "요청 주소"), field("asked_for")),
        ]
    };
    lines.extend(more);
    let width = lines.iter().map(|(label, _)| display_width(label)).max().unwrap_or(0) + 2;
    let mut text =
        format!("{} ({})\n", kind_words(request["kind"].as_str().unwrap_or_default(), lang), field("number"));
    for (label, value) in lines {
        text.push_str(&format!("  {}{value}\n", padded(label, width)));
    }
    if request["kind"] == "join" {
        text.push_str(&format!(
            "  {}\n",
            lang.pick(
                "Approving lets that computer do everything on every computer, and this one do everything on it.",
                "승인하면 그 컴퓨터가 모든 컴퓨터에서 무엇이든 할 수 있고, 이 컴퓨터도 그 컴퓨터에서 무엇이든 할 수 있습니다.",
            )
        ));
    }
    text
}

pub(super) fn approved_sentence(done: &Value, lang: Lang) -> String {
    let connection = &done["connection"];
    if connection["kind"] == "member" {
        let host = connection["name"].as_str().unwrap_or_default();
        let id = connection["id"].as_str().unwrap_or_default();
        return match lang {
            Lang::En => format!(
                "Approved: the computer \"{host}\" is joined (connection {id}). It connects by itself."
            ),
            Lang::Ko => {
                format!("승인했습니다: 컴퓨터 \"{host}\" 이(가) 합류했습니다 (연결 {id}). 스스로 연결합니다.")
            }
        };
    }
    let level = connection["level"].as_str().unwrap_or(lang.none());
    match lang {
        Lang::En => format!(
            "Approved: connection {} ({level}). The page that showed the number continues by itself.",
            named(connection)
        ),
        Lang::Ko => format!(
            "승인했습니다: 연결 {} ({level}). 번호를 보여 준 페이지가 저절로 넘어갑니다.",
            named(connection)
        ),
    }
}

pub(super) fn denied_sentence(request: &Value, lang: Lang) -> String {
    let number = request["number"].as_str().unwrap_or_default();
    // Whoever asked: an app, or a computer.
    let asker = request["app"].as_str().or(request["host"].as_str()).unwrap_or_default();
    match lang {
        Lang::En => format!("Denied: request {number} of \"{asker}\". Nothing was allowed."),
        Lang::Ko => format!("거절했습니다: \"{asker}\" 의 요청 {number}. 아무것도 허락되지 않았습니다."),
    }
}

/// The waiting requests for a person. Until when each waits is shown in
/// the local time `zone`.
pub fn pending_text(requests: &Value, lang: Lang, zone: LocalZone) -> String {
    let rows = requests.as_array().map(Vec::as_slice).unwrap_or_default();
    if rows.is_empty() {
        return format!("{}\n", lang.pick("No request is waiting.", "기다리는 요청이 없습니다."));
    }
    let mut text = String::new();
    for request in rows {
        let expires = request["expires_at"]
            .as_str()
            .map_or_else(|| lang.none().to_string(), |expires| local_time(expires, zone));
        text.push_str(&request_text_with(
            request,
            lang,
            vec![(lang.pick("Waits until", "대기 기한"), expires)],
        ));
    }
    text.push_str(&format!(
        "\n{}\n",
        lang.pick(
            "`tenawa approve <number>` approves one, `tenawa deny <number>` refuses it.",
            "`tenawa approve <번호>` 로 승인하고 `tenawa deny <번호>` 로 거절합니다.",
        )
    ));
    text
}

#[cfg(test)]
mod tests {
    use super::super::EXIT_USAGE;
    use super::super::testing::{process, run_line};
    use super::*;

    /// The local time the tests show: nine hours east of UTC.
    const KST: LocalZone = LocalZone::Fixed(9 * 3600);

    fn request() -> Value {
        json!({"number": "123-456", "kind": "login", "needs_level": true, "app": "Chat App",
            "return_to": "https://chat.example/back", "asked_for": "https://box.example.ts.net",
            "created_at": "2026-03-01T10:00:00Z", "expires_at": "2026-03-01T10:10:00Z"})
    }

    /// The question for the level, as it is written: no line break after it.
    const LEVEL_QUESTION: &str =
        "Level for this connection - view (read only) or full (everything); empty to cancel: ";
    const LEVEL_QUESTION_KO: &str = "이 연결의 단계 - view (읽기만) 또는 full (전부). 그냥 Enter 는 취소: ";

    /// Ask for the level with `typed` as the input, at a terminal or not:
    /// the level, and what was written to standard error.
    fn chosen_in(lang: Lang, typed: &str, at_terminal: bool) -> (Option<String>, String) {
        let (mut sink, mut prompts) = (Vec::new(), Vec::new());
        let mut out = Out { out: &mut sink, err: &mut prompts };
        let level = choose_level(lang, &mut out, &mut typed.as_bytes(), at_terminal);
        assert!(sink.is_empty(), "the question is no part of the answer on standard output");
        (level, String::from_utf8(prompts).unwrap())
    }

    /// A person at a terminal types `typed`.
    fn chosen(typed: &str) -> (Option<String>, String) {
        chosen_in(Lang::En, typed, true)
    }

    #[test]
    fn the_level_is_what_the_person_types_and_nothing_when_they_type_nothing() {
        assert_eq!(chosen("view\n").0.as_deref(), Some("view"));
        assert_eq!(chosen("  full  \n").0.as_deref(), Some("full"));
        assert_eq!(chosen("admin\nfull\n").0.as_deref(), Some("full"), "asked again after a wrong word");
        // No answer is no level: there is no default.
        assert_eq!(chosen("").0, None, "the input ended");
        assert_eq!(chosen("\n").0, None, "an empty line cancels");
        assert_eq!(chosen("yes\ny\nok\nview\n").0, None, "three wrong words and it gives up");
        let (_, prompts) = chosen("admin\nfull\n");
        assert_eq!(prompts.matches("Level for this connection").count(), 2, "{prompts}");
    }

    /// A person at a terminal (a join is asked about nowhere else) types
    /// `typed`.
    fn asked_about_a_join(typed: &str, lang: Lang) -> (bool, String) {
        let (mut sink, mut prompts) = (Vec::new(), Vec::new());
        let mut out = Out { out: &mut sink, err: &mut prompts };
        let confirmed = confirms_join(lang, "mb", &mut out, &mut typed.as_bytes(), true);
        assert!(sink.is_empty(), "the question is no part of the answer on standard output");
        (confirmed, String::from_utf8(prompts).unwrap())
    }

    #[test]
    fn a_join_is_confirmed_by_the_word_yes_and_by_nothing_else() {
        for typed in ["yes\n", "  yes  \n", "YES\n", "Yes", "yes\r\n"] {
            assert!(asked_about_a_join(typed, Lang::En).0, "{typed:?}");
        }
        // No answer, another answer, and what merely starts like one.
        for typed in ["", "\n", "y\n", "no\n", "yes please\n", "ok\n", "예\n", "view\n", "\nyes\n"] {
            assert!(!asked_about_a_join(typed, Lang::En).0, "{typed:?}");
            assert!(!asked_about_a_join(typed, Lang::Ko).0, "{typed:?}");
        }
        // Before it asks, it says which computer and what a join grants.
        let (_, asked) = asked_about_a_join("no\n", Lang::En);
        assert_eq!(asked, JOIN_QUESTION);
        let (_, asked) = asked_about_a_join("no\n", Lang::Ko);
        assert_eq!(asked, JOIN_QUESTION_KO);
        // The English sentence about what a join grants is the service's own.
        assert_eq!(join_grants(Lang::En, "mb"), manage::join_grants("mb"));
    }

    /// The question about a join, as it is written: no line break after it.
    const JOIN_QUESTION: &str = "Once it has joined, the computer \"mb\" sees and steers every session on every computer of yours, hidden ones included, with nothing redacted. Type yes to approve this join; anything else approves nothing: ";
    const JOIN_QUESTION_KO: &str = "합류하면 컴퓨터 \"mb\" 이(가) 내 모든 컴퓨터의 모든 세션을 숨긴 세션까지, 가림 없이 보고 조작합니다. 이 합류를 승인하려면 yes 를 입력하세요. 그 밖의 답은 아무것도 승인하지 않습니다: ";

    #[test]
    fn a_question_that_no_enter_of_a_person_ended_has_its_line_ended_by_the_command() {
        // At a terminal. The input ended (Ctrl-D), or what was typed came
        // without a line break: what is written next would stand behind the
        // question, so its line is ended.
        for typed in ["", "view"] {
            assert_eq!(chosen(typed).1, format!("{LEVEL_QUESTION}\n"), "{typed:?}");
            assert_eq!(chosen_in(Lang::Ko, typed, true).1, format!("{LEVEL_QUESTION_KO}\n"), "{typed:?}");
        }
        for typed in ["", "yes", "no"] {
            assert_eq!(asked_about_a_join(typed, Lang::En).1, format!("{JOIN_QUESTION}\n"), "{typed:?}");
            assert_eq!(asked_about_a_join(typed, Lang::Ko).1, format!("{JOIN_QUESTION_KO}\n"), "{typed:?}");
        }
        // The person pressed Enter: the terminal showed it, the line is
        // over, and no empty line is added.
        for typed in ["view\n", "full\n", "\n", "  view  \r\n"] {
            assert_eq!(chosen(typed).1, LEVEL_QUESTION, "{typed:?}");
        }
        for typed in ["yes\n", "no\n", "\n"] {
            assert_eq!(asked_about_a_join(typed, Lang::En).1, JOIN_QUESTION, "{typed:?}");
        }
        // Asked again after a word that is no level: each question on its
        // own line, the last one ended because the input ended there.
        assert_eq!(chosen("admin\n").1, format!("{LEVEL_QUESTION}{LEVEL_QUESTION}\n"));
    }

    #[test]
    fn an_answer_that_no_terminal_showed_ends_no_line_so_the_command_does() {
        // Standard input is a pipe or a file: its line break was read, and
        // shown nowhere.
        assert_eq!(
            chosen_in(Lang::En, "view\n", false),
            (Some("view".to_string()), format!("{LEVEL_QUESTION}\n"))
        );
        assert_eq!(
            chosen_in(Lang::En, "admin\nfull\n", false),
            (Some("full".to_string()), format!("{LEVEL_QUESTION}\n{LEVEL_QUESTION}\n"))
        );
        assert_eq!(chosen_in(Lang::Ko, "\n", false), (None, format!("{LEVEL_QUESTION_KO}\n")));
    }

    #[test]
    fn a_person_is_asked_about_a_join_only_where_one_can_answer() {
        let join_at_a_terminal = Asking {
            is_join: true,
            says_join: false,
            level_given: false,
            at_terminal: true,
            json_wanted: false,
        };
        assert!(join_at_a_terminal.about_the_join());
        // Each of these alone means: nothing is asked.
        let not_asked = [
            ("no terminal", Asking { at_terminal: false, ..join_at_a_terminal }),
            ("--json", Asking { json_wanted: true, ..join_at_a_terminal }),
            ("--join was said", Asking { says_join: true, ..join_at_a_terminal }),
            ("--level was given", Asking { level_given: true, ..join_at_a_terminal }),
            ("a login request", Asking { is_join: false, ..join_at_a_terminal }),
        ];
        for (why, asking) in not_asked {
            assert!(!asking.about_the_join(), "{why}");
        }
    }

    #[test]
    fn a_join_that_was_not_confirmed_is_said_to_wait_on() {
        let english = join_not_confirmed_sentence(&join_request(), Lang::En);
        assert_eq!(
            english,
            "the join was not confirmed, so nothing was approved (request 654-321 still waits; `tenawa approve 654-321 --join` approves it without a question)"
        );
        let korean = join_not_confirmed_sentence(&join_request(), Lang::Ko);
        assert_eq!(
            korean,
            "합류를 확인하지 않아 아무것도 승인하지 않았습니다 (요청 654-321 은(는) 계속 기다립니다. `tenawa approve 654-321 --join` 으로 묻지 않고 승인할 수 있습니다)"
        );
    }

    #[test]
    fn the_help_of_approve_names_the_option_that_approves_a_join() {
        for (lang, said) in [
            (Lang::En, "Say that the request is another computer's request to join, and approve it."),
            (Lang::Ko, "요청이 다른 컴퓨터의 합류 요청임을 밝히고 승인합니다."),
        ] {
            let spec = approve_command();
            let command = (spec.args)(clap::Command::new("approve"), lang);
            let help = command.clone().render_long_help().to_string();
            assert!(help.contains("--join"), "{help}");
            assert!(help.split_whitespace().collect::<Vec<_>>().join(" ").contains(said), "{lang:?}: {help}");
            // It takes no value.
            assert!(command.clone().try_get_matches_from(["approve", "123456", "--join"]).is_ok());
            assert!(command.try_get_matches_from(["approve", "123456", "--join=yes"]).is_err());
        }
    }

    #[test]
    fn a_request_is_shown_with_its_kind_and_what_it_asks_for() {
        let text = request_text(&request(), Lang::En);
        assert_eq!(
            text,
            "Login request: an app asks to become a connection (123-456)\n  \
             App         Chat App\n  \
             Returns to  https://chat.example/back\n  \
             Asked for   https://box.example.ts.net\n"
        );
        assert_eq!(
            request_text(&request(), Lang::Ko),
            "로그인 요청: 앱 하나가 이 컴퓨터에 연결하려고 합니다 (123-456)\n  \
             앱           Chat App\n  \
             돌아갈 주소  https://chat.example/back\n  \
             요청 주소    https://box.example.ts.net\n"
        );
        // The other kind says so, and names the computer that asks.
        let join = json!({"number": "654-321", "kind": "join", "needs_level": false, "host": "mb",
            "app": null, "return_to": null, "asked_for": null});
        let text = request_text(&join, Lang::En);
        assert!(
            text.starts_with("Join request: another computer asks to join this one (654-321)\n"),
            "{text}"
        );
        assert!(text.contains("  Computer  mb\n"), "{text}");
        assert!(!text.contains("App  ") && !text.contains("Returns to"), "{text}");
        assert!(text.contains("everything on every computer"), "what approving means is said: {text}");
        // In Korean the two kinds are said alike: who wants what of this computer.
        assert!(
            request_text(&join, Lang::Ko)
                .starts_with("합류 요청: 다른 컴퓨터가 이 컴퓨터에 합류하려고 합니다 (654-321)\n"),
            "{}",
            request_text(&join, Lang::Ko)
        );
    }

    #[test]
    fn the_waiting_list_names_every_request_or_says_there_is_none() {
        assert_eq!(pending_text(&json!([]), Lang::En, KST), "No request is waiting.\n");
        // What each line says, in order: a label and its value, or a sentence
        // (how the columns line up is the next test's).
        let said = |text: &str| -> Vec<(String, String)> {
            let labels = ["App", "Returns to", "Asked for", "Computer", "Waits until", "대기 기한"];
            text.lines()
                .map(|line| {
                    let line = line.trim();
                    // A label, not the start of a word such as "Approving".
                    let labelled = |label: &&&str| {
                        line.strip_prefix(**label)
                            .is_some_and(|rest| rest.chars().next().is_none_or(|next| !next.is_lowercase()))
                    };
                    match labels.iter().find(labelled) {
                        Some(label) => (label.to_string(), line[label.len()..].trim().to_string()),
                        None => (String::new(), line.to_string()),
                    }
                })
                .collect()
        };
        let pair = |label: &str, value: &str| (label.to_string(), value.to_string());
        assert_eq!(
            said(&pending_text(&json!([request()]), Lang::En, KST)),
            [
                pair("", "Login request: an app asks to become a connection (123-456)"),
                pair("App", "Chat App"),
                pair("Returns to", "https://chat.example/back"),
                pair("Asked for", "https://box.example.ts.net"),
                pair("Waits until", "2026-03-01 19:10:00 +09:00"),
                pair("", ""),
                pair("", "`tenawa approve <number>` approves one, `tenawa deny <number>` refuses it."),
            ]
        );
        // A request to join: its labels first, then what approving means.
        let join = said(&pending_text(&json!([join_request()]), Lang::En, KST));
        assert_eq!(
            join[1..3],
            [pair("Computer", "studio-mb"), pair("Waits until", "2026-03-01 19:12:00 +09:00")]
        );
        assert!(join[3].1.starts_with("Approving lets that computer"), "{join:?}");
        let korean = said(&pending_text(&json!([request()]), Lang::Ko, KST));
        assert_eq!(korean[4], pair("대기 기한", "2026-03-01 19:10:00 +09:00"), "{korean:?}");
    }

    #[test]
    fn until_when_a_request_waits_is_shown_in_the_local_time_that_is_given() {
        // The same moment on two clocks; a fraction of a second is left out.
        let request = json!({"number": "123-456", "kind": "login", "app": "Chat App",
            "expires_at": "2026-11-20T03:58:49.519235Z"});
        let waits = |zone: LocalZone, lang: Lang| {
            let text = pending_text(&json!([request.clone()]), lang, zone);
            let label = lang.pick("Waits until", "대기 기한");
            let line = text.lines().find(|line| line.trim_start().starts_with(label)).unwrap().trim();
            line[label.len()..].trim().to_string()
        };
        assert_eq!(waits(KST, Lang::En), "2026-11-20 12:58:49 +09:00");
        assert_eq!(waits(KST, Lang::Ko), "2026-11-20 12:58:49 +09:00");
        assert_eq!(waits(LocalZone::Fixed(0), Lang::En), "2026-11-20 03:58:49 +00:00");
        assert_eq!(waits(LocalZone::Fixed(-5 * 3600), Lang::En), "2026-11-19 22:58:49 -05:00");
        // A request that names no time says "none", as before.
        let timeless = json!([{"number": "123-456", "kind": "login", "app": "Chat App"}]);
        assert!(pending_text(&timeless, Lang::En, KST).contains("  Waits until  none\n"));
        assert!(pending_text(&timeless, Lang::Ko, KST).contains("  대기 기한    없음\n"));
    }

    fn join_request() -> Value {
        json!({"number": "654-321", "kind": "join", "needs_level": false, "host": "studio-mb",
            "app": null, "return_to": null, "asked_for": null,
            "created_at": "2026-03-01T10:02:00Z", "expires_at": "2026-03-01T10:12:00Z"})
    }

    /// The terminal column at which `value` starts on the line that has it.
    fn column_of(text: &str, value: &str) -> usize {
        let line =
            text.lines().find(|line| line.contains(value)).unwrap_or_else(|| panic!("no `{value}`:\n{text}"));
        display_width(&line[..line.find(value).unwrap()])
    }

    #[test]
    fn the_labels_of_a_waiting_request_line_up_in_both_languages() {
        for lang in [Lang::En, Lang::Ko] {
            let login = pending_text(&json!([request()]), lang, KST);
            let values = [
                "Chat App",
                "https://chat.example/back",
                "https://box.example.ts.net",
                "2026-03-01 19:10:00 +09:00",
            ];
            let columns: Vec<usize> = values.iter().map(|value| column_of(&login, value)).collect();
            assert!(columns.iter().all(|column| *column == columns[0]), "{lang:?} {columns:?}:\n{login}");
            let join = pending_text(&json!([join_request()]), lang, KST);
            assert_eq!(
                column_of(&join, "studio-mb"),
                column_of(&join, "2026-03-01 19:12:00 +09:00"),
                "{lang:?}:\n{join}"
            );
        }
    }

    #[test]
    fn a_number_handled_before_is_said_to_be_already_handled() {
        let approved = json!({"status": "already_handled", "number": "123-456", "outcome": "approved"});
        assert_eq!(
            already_handled_sentence(&approved, Lang::En),
            "request 123-456 was already handled: it was approved"
        );
        let denied = json!({"status": "already_handled", "number": "123-456", "outcome": "denied"});
        assert!(already_handled_sentence(&denied, Lang::En).ends_with("it was denied"));
        assert!(already_handled_sentence(&approved, Lang::Ko).contains("이미 처리됨"));
    }

    #[test]
    fn a_number_that_stands_for_another_request_by_now_is_said_to_have_changed() {
        let changed = json!({"status": "changed", "number": "123-456"});
        let said = changed_sentence(&changed, Lang::En);
        assert!(
            said.contains("123-456") && said.contains("changed") && said.contains("Look again"),
            "{said}"
        );
        assert!(said.contains("nothing was approved"), "{said}");
        assert!(changed_sentence(&changed, Lang::Ko).contains("바뀌었습니다"));
    }

    #[test]
    fn what_was_done_is_said_in_one_sentence() {
        let done = json!({"status": "approved", "connection": {"id": "c_1a2b3c4d", "name": "Chat App", "level": "view"}});
        assert_eq!(
            approved_sentence(&done, Lang::En),
            "Approved: connection c_1a2b3c4d \"Chat App\" (view). The page that showed the number continues by itself."
        );
        assert_eq!(
            denied_sentence(&request(), Lang::En),
            "Denied: request 123-456 of \"Chat App\". Nothing was allowed."
        );
        let joined = json!({"status": "approved",
            "connection": {"id": "c_9", "name": "mb", "kind": "member", "level": null}});
        assert_eq!(
            approved_sentence(&joined, Lang::En),
            "Approved: the computer \"mb\" is joined (connection c_9). It connects by itself."
        );
        let join = json!({"number": "654-321", "kind": "join", "host": "mb", "app": null});
        assert_eq!(
            denied_sentence(&join, Lang::En),
            "Denied: request 654-321 of \"mb\". Nothing was allowed."
        );
    }

    #[test]
    fn a_number_is_required_and_a_level_is_view_or_full() {
        for words in [
            &["approve"][..],
            &["deny"],
            &["approve", "123456", "--level", "admin"],
            &["approve", "123456", "--level"],
        ] {
            let (code, out, _) = run_line(&process(words));
            assert_eq!((code, out.as_str()), (EXIT_USAGE, ""), "{words:?}");
        }
    }

    #[test]
    fn without_the_service_nothing_is_decided() {
        for words in [
            &["approve", "123456", "--level", "view"][..],
            &["approve", "123456", "--join"],
            &["deny", "123456"],
            &["pending"],
        ] {
            let (code, out, err) = run_line(&process(words));
            assert_eq!((code, out.as_str()), (EXIT_FAILED, ""), "{words:?}");
            assert!(err.contains("server_unreachable"), "{err}");
        }
    }
}
