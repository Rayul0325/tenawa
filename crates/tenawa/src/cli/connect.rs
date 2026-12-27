//! `tenawa connect`: from "tenawa runs here" to "my chat app is connected".
//!
//! It adds nothing to who may approve what. A connection still comes to
//! exist only through the approval of the service of the main computer, for
//! the number a person TYPES, with a level the person CHOOSES, through the
//! same code `tenawa approve` uses ([`approve_shown`]). What it adds is the
//! way there: the address an app is given, where the number comes from, and
//! the two questions (the number, then what to allow) in one place.
//!
//! # What it does
//!
//! At a terminal (standard input is one, and no `--json`):
//!
//! 1. It checks that something can be connected here: the settings can be
//!    read, this is not a joined computer, there is a plain outside address,
//!    the service answers, and it says that its entrance listens
//!    ([`Blocked`]; a service that answers and does not say so yet is asked
//!    again for a few seconds, [`ENTRANCE_WAIT`]). If not, it says so with the way forward, approves
//!    nothing and ends with exit code 1.
//! 2. It shows the address to add in the app, where the menu names of each
//!    app are written, and what to do when a browser on this computer cannot
//!    open the page that shows the number ([`local_port_hint`]).
//! 3. It asks for the number the app's page shows. An empty line cancels.
//! 4. It looks up that one number with the preview of the approval. A
//!    number nobody waits under is asked for again ([`TRIES`] times at
//!    most). The number of a request that is not an app's login (a
//!    computer's request to join) is refused here: nothing is shown, nothing
//!    is asked and nothing is approved. An app's request is shown.
//! 5. It asks what to allow: `view`, `full` or `deny`. There is no default:
//!    an empty line cancels, and the request keeps waiting.
//! 6. It approves the request that was shown (its `id` goes with the
//!    approval, so a number that stands for another request by now approves
//!    nothing), or denies the request that waits under the number (the
//!    service's denial takes a number and nothing else), and says what the
//!    service answered.
//!
//! Before a number is typed nothing about any waiting request is shown:
//! no list, no count, no name, no number. `connect` never asks for the list
//! of waiting requests (`pending`): anyone who can reach the outside address
//! can open requests, and a list with "is this yours?" would let a tired
//! person approve a stranger's (decision 0006).
//!
//! Where nobody can be asked (no terminal, or `--json`) it asks nothing and
//! approves nothing: it prints the address and the next step, with exit code
//! 0, or, when something cannot be connected here, what is wrong, with exit
//! code 1. `--json` prints one object `{"address": ..., "next": ...}`
//! either way (`address` is `null` when there is none to give).
//!
//! What it prints that came from the settings, from a request or from the
//! service's answer passes a helper first: an outside address that is not a
//! plain address is never printed ([`Status::usable_outside_address`]), and
//! the texts of a request, a refusal of the service and what the service
//! answered to the approval or the denial have their control characters
//! replaced ([`clean`]).

use super::approve::{
    Approval, TRIES, already_handled, approve_shown, approved_sentence, denied_sentence, deny_number,
    read_answer, request_text,
};
use super::connections::refusal_text;
use super::doctor::{clean, not_usable_note};
use super::setup::how_to;
use super::status::{Status, service_start_hint};
use super::{App, CommandSpec, EXIT_FAILED, EXIT_OK, Out};
use crate::channel::ending;
use crate::lang::{Lang, Words};
use crate::remote::address::outside_parts;
use crate::remote::manage::{OP_APPROVE, OP_REMOTE, Reason};
use clap::{Arg, ArgAction, ArgMatches};
use serde_json::{Value, json};
use std::future::Future;
use std::io::BufRead;
use std::net::SocketAddr;
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError};

pub fn command() -> CommandSpec {
    CommandSpec {
        name: "connect",
        about: about(),
        hidden: false,
        args: |command, lang: Lang| {
            command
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
                    Arg::new("json").long("json").action(ArgAction::SetTrue).help(
                        lang.pick(
                            "Ask nothing and approve nothing: print the address and the next step as JSON",
                            "아무것도 묻거나 승인하지 않고 주소와 다음 단계를 JSON 으로 출력합니다",
                        )
                        .to_string(),
                    ),
                )
        },
        run: connect,
    }
}

/// The one line of the help.
fn about() -> Words {
    Words::new(
        "Connect a chat app: shows the address to give it, asks for the number it shows and for what to allow",
        "채팅 앱 연결: 앱에 줄 주소를 보여 주고, 앱이 보여 주는 번호와 허락할 범위를 묻습니다",
    )
}

fn connect(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    let mut keyboard = std::io::stdin().lock();
    connect_with(app, matches, out, &mut keyboard, app.process.stdin_terminal)
}

/// What a connection needs to be made here: the address to give an app, the
/// start of the outside address (what a browser on this computer replaces)
/// and where the entrance listens on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Ready {
    address: String,
    origin: String,
    port: u16,
}

/// Why nothing can be connected here, with what the code knows at that
/// point. Each is said with the way forward ([`Blocked::sentence`]).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Blocked {
    /// The settings file could not be read.
    Settings,
    /// This computer is joined to a main computer.
    Member,
    /// The settings name no outside address (and the entrance's port, and whether a Cloudflare
    /// tunnel is set up on this kind of computer, for the way to get one).
    NoAddress { port: u16, cloudflare: bool },
    /// The settings name an outside address that is not a plain address.
    UnusableAddress,
    /// The service did not answer on its inside channel.
    ServiceDown { on_windows: bool },
    /// The service answered, and its answer did not say that the entrance
    /// for outside callers listens.
    NotListening,
    /// Something else refused or went wrong: said as it was.
    Said(String),
}

impl Blocked {
    /// What is wrong and how to go on, as one text.
    fn sentence(&self, lang: Lang) -> String {
        match self {
            Blocked::Settings => lang
                .pick(
                    "the settings file of this computer could not be read, so tenawa cannot tell which address to give an app. `tenawa status` shows why.",
                    "이 컴퓨터의 설정 파일을 읽을 수 없어서 앱에 줄 주소를 알 수 없습니다. `tenawa status` 가 이유를 보여 줍니다.",
                )
                .to_string(),
            Blocked::Member => lang
                .pick(
                    "this computer is joined to a main computer, and apps are connected on the main computer: run `tenawa connect` there. Nothing was approved.",
                    "이 컴퓨터는 대표 컴퓨터에 합류해 있고, 앱 연결은 대표 컴퓨터에서 합니다. 거기서 `tenawa connect` 를 실행하세요. 아무것도 승인하지 않았습니다.",
                )
                .to_string(),
            Blocked::NoAddress { port, cloudflare } => format!(
                "{} {}",
                lang.pick(
                    "this computer has no outside address yet, and a chat app needs one.",
                    "이 컴퓨터에는 아직 바깥 주소가 없고, 채팅 앱에는 바깥 주소가 필요합니다."
                ),
                how_to(lang, *cloudflare, *port)
            ),
            Blocked::UnusableAddress => format!(
                "{} {}",
                lang.pick(
                    "the outside address in the settings is not one tenawa can use, so it is not shown.",
                    "설정에 적힌 바깥 주소는 tenawa 가 쓸 수 없는 주소라서 보여 주지 않습니다."
                ),
                not_usable_note(lang)
            ),
            Blocked::ServiceDown { on_windows } => format!(
                "{} {}.",
                lang.pick(
                    "the service of this computer did not answer, so nothing can be approved here. To start it:",
                    "이 컴퓨터의 서비스가 답하지 않아서 여기서는 아무것도 승인할 수 없습니다. 켜려면:"
                ),
                service_start_hint(lang, *on_windows)
            ),
            Blocked::NotListening => lang
                .pick(
                    "the service's answer did not say that its entrance for outside callers is listening, so `tenawa connect` stops here and nothing was approved. `tenawa status` shows the last error the service recorded, if there is one.",
                    "서비스의 답이 바깥 호출자를 받는 입구가 열려 있다고 말하지 않아서 `tenawa connect` 는 여기서 멈추고, 아무것도 승인하지 않았습니다. 서비스가 적어 둔 마지막 오류가 있으면 `tenawa status` 가 보여 줍니다.",
                )
                .to_string(),
            Blocked::Said(text) => text.clone(),
        }
    }
}

/// The longest `connect` waits, in all, for a service that answers to say
/// that its entrance listens. The service looks at its settings every two
/// seconds (`remote::http::LOOK_AGAIN`) and was seen to open the entrance two
/// seconds after an address was set, so five seconds is the time it needs and
/// a little more. Then the refusal is said, as before.
const ENTRANCE_WAIT: Duration = Duration::from_secs(5);

/// The variable that shortens that wait, in milliseconds (`0`: ask once). It
/// exists for the test suite and can only shorten the wait.
pub const ENV_ENTRANCE_WAIT_MS: &str = "TENAWA_CONNECT_ENTRANCE_WAIT_MS";

/// `limit`, or the time in milliseconds that `value` says when that is
/// shorter. Anything else is ignored: it never makes `connect` wait longer.
fn shortened_wait(limit: Duration, value: Option<&str>) -> Duration {
    match value.and_then(|value| value.trim().parse::<u64>().ok()) {
        Some(ms) => limit.min(Duration::from_millis(ms)),
        None => limit,
    }
}

/// Ask until the entrance listens (`Some`), a question fails (`Err`, at
/// once: only a service that answers without saying it listens is waited
/// for), or `limit` is used up (`None`). The pause between two asks is a
/// twentieth of the limit, never more than 250 ms and never less than 5 ms,
/// and never past the limit.
async fn entrance_listens<F, Fut>(limit: Duration, mut ask: F) -> Result<Option<SocketAddr>, Blocked>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Option<SocketAddr>, Blocked>>,
{
    let poll = (limit / 20).clamp(Duration::from_millis(5), Duration::from_millis(250));
    let start = tokio::time::Instant::now();
    loop {
        if let Some(listening) = ask().await? {
            return Ok(Some(listening));
        }
        let used = start.elapsed();
        if used >= limit {
            return Ok(None);
        }
        tokio::time::sleep(poll.min(limit - used)).await;
    }
}

/// A refusal of the question where the entrance is, as `connect` says it:
/// [`refusal_text`] with control characters replaced, because a refusal may
/// carry a text from outside. (The refusal of a look is cleaned where it is said.)
fn refusal(error: &ToolError, lang: Lang) -> String {
    clean(&refusal_text(error, lang))
}

/// What `connect` says of settings without an outside address: the way to get one, which on
/// Windows names no Cloudflare tunnel (decision 0122).
fn no_address(on_windows: bool, port: u16) -> Blocked {
    Blocked::NoAddress { port, cloudflare: !on_windows }
}

/// Whether something can be connected here, from the settings and the
/// service. Nothing is asked of a person and nothing is changed.
fn readiness(app: &App<'_>) -> Result<Ready, Blocked> {
    let settings = app.settings.as_ref().map_err(|_| Blocked::Settings)?;
    let mut status = Status::default();
    status.read_settings(settings);
    if status.role.as_deref() == Some("member") {
        return Err(Blocked::Member);
    }
    let address = match (&status.outside_address, status.usable_outside_address()) {
        (None, _) => {
            return Err(no_address(app.process.os() == "windows", settings.remote.port));
        }
        (Some(_), None) => return Err(Blocked::UnusableAddress),
        (Some(_), Some(address)) => address.to_string(),
    };
    // The service opens its entrance for outside callers when it next looks
    // at the settings after an address was written (every couple of
    // seconds), not at the moment the address is written: what `tenawa setup`
    // tells a person to do next can come first. So a service that answers and
    // does not yet say that the entrance listens is asked again for a short,
    // fixed time ([`ENTRANCE_WAIT`]) before it is said not to.
    let limit = shortened_wait(ENTRANCE_WAIT, app.process.var(ENV_ENTRANCE_WAIT_MS).as_deref());
    let asked = app.block_on(entrance_listens(limit, || async {
        let client = app.client();
        match client.request_through_restart(OP_REMOTE, json!({})).await {
            Ok(answer) => Ok(answer["listening"].as_str().and_then(|bound| bound.parse::<SocketAddr>().ok())),
            // A service that refuses in words is no service that is down: what
            // it said is shown.
            Err(error) if error.code == ErrorCode::ServerUnreachable && ending(&error).is_none() => {
                Err(Blocked::ServiceDown { on_windows: app.process.os() == "windows" })
            }
            Err(error) => Err(Blocked::Said(refusal(&error, app.lang))),
        }
    }));
    let listening = match asked {
        Ok(Ok(Some(listening))) => listening,
        Ok(Ok(None)) => return Err(Blocked::NotListening),
        Ok(Err(blocked)) => return Err(blocked),
        Err(problem) => return Err(Blocked::Said(problem)),
    };
    // A plain address (checked above): its host is what a browser on this
    // computer replaces.
    let origin = outside_parts(&address).map(|(authority, _)| format!("https://{authority}"));
    Ok(Ready { address, origin: origin.unwrap_or_default(), port: listening.port() })
}

/// `connect`, reading from `keyboard` what a person is asked, at a terminal
/// (`at_terminal`).
fn connect_with(
    app: &App<'_>,
    matches: &ArgMatches,
    out: &mut Out<'_>,
    keyboard: &mut dyn BufRead,
    at_terminal: bool,
) -> u8 {
    let json_wanted = matches.get_flag("json");
    let lang = app.lang;
    let ready = match readiness(app) {
        Ok(ready) => ready,
        Err(blocked) => {
            if json_wanted {
                out.json(&json!({"address": null, "next": blocked.sentence(lang)}));
            } else {
                out.complain(&blocked.sentence(lang));
            }
            return EXIT_FAILED;
        }
    };
    // Somebody can be asked only at a terminal, and not when standard output
    // is the answer for a program.
    if !(at_terminal && !json_wanted) {
        if json_wanted {
            out.json(&json!({"address": ready.address, "next": next_step(lang)}));
        } else {
            out.say(&format!(
                "{}: {}",
                lang.pick("Address for the chat app", "채팅 앱에 줄 주소"),
                ready.address
            ));
            out.say(&format!("{} {}", lang.pick("Next:", "다음:"), next_step(lang)));
        }
        return EXIT_OK;
    }

    out.write(&steps_text(lang, &ready));
    let Some((typed, request)) = take_number(app, out, keyboard, at_terminal) else {
        return EXIT_FAILED;
    };
    // What the request says of itself is shown, and named, with its control
    // characters replaced. The request as it came goes with the approval:
    // its `id` is what binds it.
    let shown = cleaned(&request);
    let number = shown["number"].as_str().unwrap_or_default();
    if request["kind"] != "login" {
        out.complain(&not_an_app_sentence(number, lang));
        return EXIT_FAILED;
    }
    out.write(&request_text(&shown, lang));
    let Some(choice) = ask_choice(lang, out, keyboard, at_terminal) else {
        out.complain(&not_chosen_sentence(number, lang));
        return EXIT_FAILED;
    };
    // The denial and the approval are the ones of `deny` and `approve`. What
    // that path says when it makes nothing (a refusal of the service, a
    // number handled or given again in the meantime) is said here with its
    // control characters replaced.
    let made = said_cleaned(out, |out| match choice {
        Choice::Deny => deny_number(app, out, false, &typed).map(|done| denied_text(&done, lang)),
        Choice::Grant(level) => {
            let approval = Approval {
                number: &typed,
                request: &request,
                level: Some(level),
                name: matches.get_one::<String>("name").cloned(),
                join: false,
            };
            approve_shown(app, out, false, &approval).map(|done| approved_text(&done, lang))
        }
    });
    match made {
        Ok(text) => {
            out.write(&text);
            EXIT_OK
        }
        Err(code) => code,
    }
}

/// What a person who cannot be asked is told: the next step, in one text.
/// The person chooses the level; nothing here does.
fn next_step(lang: Lang) -> String {
    lang.pick(
        "in the chat app, add a custom connector (MCP server) with this address; the app then shows a number. On this computer, run `tenawa approve <number> --level view|full`: you choose the level (view may only read, full may do everything).",
        "채팅 앱에서 이 주소로 사용자 지정 커넥터(MCP 서버)를 추가하세요. 그러면 앱이 번호를 보여 줍니다. 이 컴퓨터에서 `tenawa approve <번호> --level view|full` 을 실행하세요. 단계는 사람이 고릅니다 (view 는 읽기만, full 은 전부).",
    )
    .to_string()
}

/// The first two steps: the address, and the page with the number.
fn steps_text(lang: Lang, ready: &Ready) -> String {
    format!(
        "{}\n\n  {}\n\n{}\n\n{}\n  {}\n\n",
        lang.pick(
            "Step 1. In the chat app's settings, add a custom connector (MCP server) with this address:",
            "1단계. 채팅 앱의 설정에서 사용자 지정 커넥터(MCP 서버)를 추가하고, 주소에 이것을 넣으세요:"
        ),
        ready.address,
        lang.pick(
            "The menu names of each app are in guide/connect.md, under \"The way through each app's menus\".",
            "앱마다 메뉴 이름은 guide/connect.ko.md 의 \"앱마다 메뉴에서 찾아가는 길\" 에 있습니다."
        ),
        lang.pick(
            "Step 2. The app then opens a page with a number.",
            "2단계. 그러면 앱이 번호가 적힌 페이지를 엽니다."
        ),
        local_port_hint(lang, &ready.origin, ready.port),
    )
}

/// What a person does when the browser on this computer cannot open the page
/// of the outside address. It says what `connect_the_local_port_reaches...`
/// (tests/onboarding.rs) measured against the service: the page of an app's
/// request is served at `http://127.0.0.1:<port>` as well, but the address
/// the app opens answers by sending the browser on to the outside address
/// again, and so does the page with the number when it reloads itself; once
/// the request is approved, that page, loaded through the local port, goes
/// back to the app.
fn local_port_hint(lang: Lang, origin: &str, port: u16) -> String {
    match lang {
        Lang::En => format!(
            "If the browser on this computer cannot open a page, replace the start of its address, `{origin}`, with `http://127.0.0.1:{port}` and press Enter. Do it again each time a page does not open: the address the app opens sends the browser on to the outside address again, and so does the page with the number when it reloads itself. After you approve, load that page through `http://127.0.0.1:{port}` once more and it goes back to the app."
        ),
        Lang::Ko => format!(
            "이 컴퓨터의 브라우저가 페이지를 열지 못하면, 주소 앞부분(`{origin}`)을 `http://127.0.0.1:{port}` 로 바꾸고 Enter 를 누르세요. 페이지가 안 열릴 때마다 다시 바꿉니다. 앱이 여는 주소는 브라우저를 다시 바깥 주소로 보내고, 번호가 적힌 페이지도 스스로 새로 고칠 때 그렇게 합니다. 승인한 뒤에는 그 페이지를 `http://127.0.0.1:{port}` 로 한 번 더 열면 앱으로 돌아갑니다."
        ),
    }
}

/// The question for the number, as it is written: no line break after it.
fn number_question(lang: Lang) -> &'static str {
    lang.pick("Type the number from that page: ", "그 페이지에 나온 번호를 입력하세요: ")
}

fn no_number_sentence(lang: Lang) -> &'static str {
    lang.pick(
        "no number was typed, so nothing was approved (a request the app opened keeps waiting until it expires or is decided with `tenawa approve <number>` or `tenawa deny <number>`)",
        "번호를 입력하지 않아 아무것도 승인하지 않았습니다 (앱이 연 요청은 만료되거나 `tenawa approve <번호>`·`tenawa deny <번호>` 로 정할 때까지 계속 기다립니다)",
    )
}

fn no_request_sentence(lang: Lang) -> &'static str {
    lang.pick(
        "there is no request with that number; look at the number on the page again",
        "그 번호의 요청이 없습니다. 페이지에 나온 번호를 다시 확인하세요",
    )
}

fn bad_number_sentence(lang: Lang) -> &'static str {
    lang.pick(
        "a confirmation number has six digits, like 123-456; look at the number on the page again",
        "확인 번호는 123-456 처럼 여섯 자리 숫자입니다. 페이지에 나온 번호를 다시 확인하세요",
    )
}

fn none_waits_sentence(lang: Lang) -> &'static str {
    lang.pick(
        "no request waits under the numbers that were typed, so nothing was approved",
        "입력한 번호로 기다리는 요청이 없어서 아무것도 승인하지 않았습니다",
    )
}

/// Ask for the number the app's page shows until a request waits under one,
/// and give that number as it was typed with the request the preview
/// showed, of whatever kind it is. `None`: there is no request to decide
/// about, and why was said (an empty line, a number that nobody waits under
/// [`TRIES`] times, a number handled before, a refusal of the service).
fn take_number(
    app: &App<'_>,
    out: &mut Out<'_>,
    keyboard: &mut dyn BufRead,
    at_terminal: bool,
) -> Option<(String, Value)> {
    let lang = app.lang;
    for _ in 0..TRIES {
        let _ = write!(out.err, "{}", number_question(lang));
        let line = read_answer(out, keyboard, at_terminal);
        if line.trim().is_empty() {
            out.complain(no_number_sentence(lang));
            return None;
        }
        let typed = line.trim().to_string();
        let client = app.client();
        let params = json!({"number": typed, "preview": true});
        let shown = match app.block_on(async move { client.request(OP_APPROVE, params).await }) {
            Ok(Ok(shown)) => shown,
            Ok(Err(error)) => match Reason::of(&error) {
                Some(Reason::NoRequest) => {
                    out.complain(no_request_sentence(lang));
                    continue;
                }
                Some(Reason::BadNumber) => {
                    out.complain(bad_number_sentence(lang));
                    continue;
                }
                _ => {
                    out.complain(&clean(&refusal_text(&error, lang)));
                    return None;
                }
            },
            Err(problem) => {
                out.complain(&problem);
                return None;
            }
        };
        if shown["status"] == "already_handled" {
            already_handled(app, &shown, false, out);
            return None;
        }
        return Some((typed, shown["request"].clone()));
    }
    out.complain(none_waits_sentence(lang));
    None
}

fn not_an_app_sentence(number: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!(
            "request {number} is not an app's login request, and this command connects apps only; nothing was approved and the request keeps waiting. A computer's request to join is approved with `tenawa approve {number} --join`"
        ),
        Lang::Ko => format!(
            "요청 {number} 은(는) 앱의 로그인 요청이 아니고 이 명령은 앱 연결만 합니다. 아무것도 승인하지 않았고 요청은 계속 기다립니다. 컴퓨터의 합류 요청은 `tenawa approve {number} --join` 으로 승인합니다"
        ),
    }
}

/// What a person may answer to the question of what to allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    /// Allow this level.
    Grant(&'static str),
    /// Refuse the request.
    Deny,
}

/// The choice an answer names. Nothing else is one: there is no default.
fn parse_choice(answer: &str) -> Option<Choice> {
    match answer.trim() {
        "view" | "v" => Some(Choice::Grant("view")),
        "full" | "f" => Some(Choice::Grant("full")),
        "deny" | "n" => Some(Choice::Deny),
        _ => None,
    }
}

/// The question of what to allow, as it is written: no line break after it.
fn choice_question(lang: Lang) -> &'static str {
    lang.pick(
        "What may this app do? view (read only), full (everything, including running any command on your computers) or deny; empty to cancel: ",
        "이 앱이 무엇을 할 수 있게 할까요? view (읽기만), full (전부, 이 컴퓨터들에서 어떤 명령이든 실행하는 것 포함) 또는 deny (거절). 그냥 Enter 는 취소: ",
    )
}

/// Ask what to allow. `None` when no choice was made: an empty line, the end
/// of the input, or [`TRIES`] answers that are none.
fn ask_choice(
    lang: Lang,
    out: &mut Out<'_>,
    keyboard: &mut dyn BufRead,
    at_terminal: bool,
) -> Option<Choice> {
    for _ in 0..TRIES {
        let _ = write!(out.err, "{}", choice_question(lang));
        let line = read_answer(out, keyboard, at_terminal);
        if line.trim().is_empty() {
            return None;
        }
        if let Some(choice) = parse_choice(&line) {
            return Some(choice);
        }
    }
    None
}

fn not_chosen_sentence(number: &str, lang: Lang) -> String {
    match lang {
        Lang::En => format!(
            "nothing was chosen, so nothing was approved (there is no default level; request {number} keeps waiting)"
        ),
        Lang::Ko => format!(
            "아무것도 고르지 않아 아무것도 승인하지 않았습니다 (기본 단계는 없습니다. 요청 {number} 은(는) 계속 기다립니다)"
        ),
    }
}

/// Run `work`, which says what goes wrong as `approve` and `deny` say it
/// (one line on standard error at most), and say that line with its control
/// characters replaced.
fn said_cleaned<T>(out: &mut Out<'_>, work: impl FnOnce(&mut Out<'_>) -> T) -> T {
    let mut held = Vec::new();
    let done = work(&mut Out { out: &mut *out.out, err: &mut held });
    let said = String::from_utf8_lossy(&held);
    if !said.is_empty() {
        let _ = writeln!(out.err, "{}", clean(said.strip_suffix('\n').unwrap_or(&said)));
    }
    done
}

/// What is said after the approval was made: what `approve` says of it
/// ([`approved_sentence`]: the connection as the service answered it, and
/// no more), one line to try it, and what an app may ask on its own side.
fn approved_text(done: &Value, lang: Lang) -> String {
    format!(
        "{}\n{}\n{}\n",
        clean(&approved_sentence(done, lang)),
        lang.pick(
            "To try it, ask the app to list your sessions with tenawa.",
            "써 보려면 앱에게 tenawa 로 세션 목록을 보여 달라고 하세요."
        ),
        lang.pick(
            "An app may ask you before every tool call; that is changed in the app, not in tenawa.",
            "앱은 도구를 부를 때마다 먼저 물을 수 있습니다. 그것은 tenawa 가 아니라 앱에서 바꿉니다."
        ),
    )
}

/// What is said after the denial was made: what `deny` says of it, about
/// the request the service answered that it denied.
fn denied_text(done: &Value, lang: Lang) -> String {
    format!("{}\n", clean(&denied_sentence(&done["request"], lang)))
}

/// `request` with every text in it made safe to print: a control character
/// (an escape, a bell, a line break) is replaced, so that what an app named
/// itself cannot move the cursor or rewrite the screen.
fn cleaned(request: &Value) -> Value {
    match request {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, value)| match value {
                    Value::String(text) => (key.clone(), json!(clean(text))),
                    other => (key.clone(), other.clone()),
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::super::testing::{Scratch, process_in, run_line, stand_in_service};
    use crate::channel::{Ending, refusal};
    use std::sync::atomic::Ordering;
    use tenawa_store::{AddressSource, OutsideAddress, Store};

    /// A computer with an outside address in `scratch`, so that `connect`
    /// gets as far as asking the service.
    fn with_an_address(scratch: &Scratch) {
        let store = Store::open(&process_in(scratch, &[]).dirs().unwrap()).unwrap();
        store
            .update_settings(|settings| {
                settings.outside = Some(OutsideAddress {
                    address: "https://tenawa.test".to_string(),
                    made_by: AddressSource::Manual,
                });
            })
            .unwrap();
    }

    fn refused_line(ending: Ending) -> String {
        crate::channel::answer_line(Err(refusal(ending)))
    }

    #[test]
    fn a_service_that_refuses_in_words_is_said_as_it_spoke_and_is_not_called_down() {
        for (ending, word, asks) in
            [(Ending::Stopping, "stopping", 1), (Ending::StartingOver, "together anew", 2)]
        {
            let scratch = Scratch::new("connect-refused");
            with_an_address(&scratch);
            let words = process_in(&scratch, &["connect", "--json"]);
            let seen = stand_in_service(&words, vec![refused_line(ending)]);
            let (code, out, err) = run_line(&words);
            assert_eq!(code, EXIT_FAILED, "{out}{err}");
            assert!(out.contains(word) && out.contains("was not run"), "{out}{err}");
            assert!(!out.contains("did not answer"), "a refusal was called a service that is down: {out}");
            assert_eq!(seen.load(Ordering::SeqCst), asks, "{word}");
        }
    }

    #[test]
    fn no_service_at_all_is_a_service_that_is_down() {
        let scratch = Scratch::new("connect-down");
        with_an_address(&scratch);
        let (code, out, err) = run_line(&process_in(&scratch, &["connect", "--json"]));
        assert_eq!(code, EXIT_FAILED, "{err}");
        assert!(out.contains("did not answer"), "{out}");
    }

    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    fn bound() -> SocketAddr {
        "127.0.0.1:8362".parse().unwrap()
    }

    /// `entrance_listens` against a service that says `listening` from
    /// `at` on (never when `None`): what it came to, how often it was asked,
    /// and how long it lasted on the paused clock.
    async fn waited(
        limit: Duration,
        at: Option<Duration>,
    ) -> (Result<Option<SocketAddr>, Blocked>, usize, Duration) {
        const MOST_ASKS: usize = 1_000;
        let start = tokio::time::Instant::now();
        let asks = std::cell::Cell::new(0usize);
        let came = tokio::time::timeout(
            Duration::from_secs(60),
            entrance_listens(limit, || {
                asks.set(asks.get() + 1);
                assert!(asks.get() < MOST_ASKS, "the wait asked {MOST_ASKS} times and did not end");
                let says = at.is_some_and(|at| start.elapsed() >= at);
                std::future::ready(Ok(says.then(bound)))
            }),
        )
        .await
        .expect("the wait ends at its limit");
        (came, asks.get(), start.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn an_entrance_that_opens_after_a_moment_is_found_without_waiting_out_the_limit() {
        let (came, asks, lasted) = waited(ENTRANCE_WAIT, Some(MS(2100))).await;
        assert_eq!(came, Ok(Some(bound())));
        assert!(asks > 1, "{asks}");
        assert!(lasted >= MS(2100) && lasted < MS(2100) + MS(250), "{lasted:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn an_entrance_that_never_opens_is_asked_for_the_limit_and_no_longer() {
        let (came, asks, lasted) = waited(ENTRANCE_WAIT, None).await;
        assert_eq!(came, Ok(None));
        assert_eq!(lasted, ENTRANCE_WAIT);
        assert!(asks > 1 && asks < 200, "{asks}");
    }

    #[tokio::test(start_paused = true)]
    async fn no_time_to_wait_is_one_ask() {
        let (came, asks, lasted) = waited(MS(0), None).await;
        assert_eq!((came, asks, lasted), (Ok(None), 1, MS(0)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_question_that_fails_is_not_waited_for() {
        let asks = std::cell::Cell::new(0);
        let came = entrance_listens(ENTRANCE_WAIT, || {
            asks.set(asks.get() + 1);
            std::future::ready(Err(Blocked::ServiceDown { on_windows: false }))
        })
        .await;
        assert_eq!((came, asks.get()), (Err(Blocked::ServiceDown { on_windows: false }), 1));
    }

    #[test]
    fn the_variable_only_shortens_the_wait() {
        assert_eq!(shortened_wait(ENTRANCE_WAIT, None), ENTRANCE_WAIT);
        assert_eq!(shortened_wait(ENTRANCE_WAIT, Some("0")), MS(0));
        assert_eq!(shortened_wait(ENTRANCE_WAIT, Some(" 300 ")), MS(300));
        assert_eq!(shortened_wait(ENTRANCE_WAIT, Some("60000")), ENTRANCE_WAIT);
        assert_eq!(shortened_wait(ENTRANCE_WAIT, Some("soon")), ENTRANCE_WAIT);
        assert_eq!(shortened_wait(ENTRANCE_WAIT, Some("-1")), ENTRANCE_WAIT);
    }

    #[test]
    fn the_hint_names_the_start_of_the_address_to_replace_and_the_local_port() {
        assert_eq!(
            local_port_hint(Lang::En, "https://box.example", 8362),
            "If the browser on this computer cannot open a page, replace the start of its address, `https://box.example`, with `http://127.0.0.1:8362` and press Enter. Do it again each time a page does not open: the address the app opens sends the browser on to the outside address again, and so does the page with the number when it reloads itself. After you approve, load that page through `http://127.0.0.1:8362` once more and it goes back to the app."
        );
        assert_eq!(
            local_port_hint(Lang::Ko, "https://box.example", 8362),
            "이 컴퓨터의 브라우저가 페이지를 열지 못하면, 주소 앞부분(`https://box.example`)을 `http://127.0.0.1:8362` 로 바꾸고 Enter 를 누르세요. 페이지가 안 열릴 때마다 다시 바꿉니다. 앱이 여는 주소는 브라우저를 다시 바깥 주소로 보내고, 번호가 적힌 페이지도 스스로 새로 고칠 때 그렇게 합니다. 승인한 뒤에는 그 페이지를 `http://127.0.0.1:8362` 로 한 번 더 열면 앱으로 돌아갑니다."
        );
    }

    /// What the service answers to an approval that made a connection.
    fn approved(name: &str) -> Value {
        json!({"status": "approved",
            "connection": {"id": "c_1a2b3c4d", "name": name, "kind": "login", "level": "view"}})
    }

    #[test]
    fn what_is_said_of_an_approval_is_what_approve_says_with_control_characters_replaced() {
        // The connection is the one of the service's answer: its id, its
        // name, its level. Then the two lines that follow.
        assert_eq!(
            approved_text(&approved("Evil\u{1b}[2J\nApp"), Lang::En),
            "Approved: connection c_1a2b3c4d \"Evil?[2J?App\" (view). The page that showed the number continues by itself.\n\
             To try it, ask the app to list your sessions with tenawa.\n\
             An app may ask you before every tool call; that is changed in the app, not in tenawa.\n"
        );
    }

    #[test]
    fn what_is_said_of_a_denial_is_what_deny_says_with_control_characters_replaced() {
        let done = json!({"status": "denied", "request": {"number": "123-456", "app": "Evil\u{1b}[2J\nApp"}});
        assert_eq!(
            denied_text(&done, Lang::En),
            "Denied: request 123-456 of \"Evil?[2J?App\". Nothing was allowed.\n"
        );
    }

    /// The commands and words in backticks of a sentence, without the
    /// placeholders that are translated (`<number>` and the like).
    fn code_spans(text: &str) -> Vec<String> {
        text.split('`')
            .skip(1)
            .step_by(2)
            .filter(|span| !span.contains(['<', '[']))
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn what_is_said_in_english_is_said_in_korean_with_the_same_commands() {
        let (en, ko) = (Lang::En, Lang::Ko);
        let ready = Ready {
            address: "https://box.example/mcp".to_string(),
            origin: "https://box.example".to_string(),
            port: 8362,
        };
        let done = approved("Chat App");
        let denied = json!({"request": {"number": "123-456", "app": "Chat App"}});
        let pairs = [
            (about().pick(en).to_string(), about().pick(ko).to_string()),
            (next_step(en), next_step(ko)),
            (steps_text(en, &ready), steps_text(ko, &ready)),
            (
                local_port_hint(en, "https://box.example", 8362),
                local_port_hint(ko, "https://box.example", 8362),
            ),
            (number_question(en).to_string(), number_question(ko).to_string()),
            (no_number_sentence(en).to_string(), no_number_sentence(ko).to_string()),
            (no_request_sentence(en).to_string(), no_request_sentence(ko).to_string()),
            (bad_number_sentence(en).to_string(), bad_number_sentence(ko).to_string()),
            (none_waits_sentence(en).to_string(), none_waits_sentence(ko).to_string()),
            (not_an_app_sentence("654-321", en), not_an_app_sentence("654-321", ko)),
            (choice_question(en).to_string(), choice_question(ko).to_string()),
            (not_chosen_sentence("123-456", en), not_chosen_sentence("123-456", ko)),
            (approved_text(&done, en), approved_text(&done, ko)),
            (denied_text(&denied, en), denied_text(&denied, ko)),
            (Blocked::Settings.sentence(en), Blocked::Settings.sentence(ko)),
            (Blocked::Member.sentence(en), Blocked::Member.sentence(ko)),
            (no_address(false, 8362).sentence(en), no_address(false, 8362).sentence(ko)),
            (no_address(true, 8362).sentence(en), no_address(true, 8362).sentence(ko)),
            (Blocked::UnusableAddress.sentence(en), Blocked::UnusableAddress.sentence(ko)),
            (
                Blocked::ServiceDown { on_windows: false }.sentence(en),
                Blocked::ServiceDown { on_windows: false }.sentence(ko),
            ),
            (
                Blocked::ServiceDown { on_windows: true }.sentence(en),
                Blocked::ServiceDown { on_windows: true }.sentence(ko),
            ),
            (Blocked::NotListening.sentence(en), Blocked::NotListening.sentence(ko)),
        ];
        for (english, korean) in pairs {
            assert_ne!(english, korean, "{english}");
            assert!(korean.chars().any(|c| ('\u{ac00}'..='\u{d7a3}').contains(&c)), "{korean}");
            assert_eq!(code_spans(&english), code_spans(&korean), "{english}\n{korean}");
        }
    }

    #[test]
    fn connect_on_a_windows_computer_without_an_address_names_no_cloudflare_tunnel() {
        let computer = crate::cli::fake_windows::Computer::new("connect-none");
        let (code, said, complained) = computer.line(&["connect"]);
        assert_eq!(code, EXIT_FAILED, "{said}{complained}");
        assert!(complained.contains("setup --address tailscale"), "{complained}");
        assert!(!complained.contains("cloudflare"), "{complained}");
    }

    #[test]
    fn on_windows_a_computer_without_an_outside_address_is_told_how_to_get_one_without_cloudflare() {
        for lang in [Lang::En, Lang::Ko] {
            let windows = no_address(true, 8362).sentence(lang);
            let elsewhere = no_address(false, 8362).sentence(lang);
            for part in ["setup --address tailscale", "address set", "127.0.0.1:8362"] {
                assert!(windows.contains(part) && elsewhere.contains(part), "{part}: {windows}");
            }
            assert!(!windows.contains("cloudflare") && elsewhere.contains("cloudflare"), "{windows}");
        }
    }
}

/// What `connect` says on a Windows computer whose settings record an outside address: a beginner
/// reads exactly these. Run on every system, Windows too (the computer is made up). And, beside
/// them, what a computer that is not Windows is told where the two differ.
#[cfg(test)]
mod on_windows {
    use super::*;
    use crate::cli::fake_windows::Computer;
    use crate::cli::testing::run_line;
    use crate::process::Pretend;

    /// `tenawa connect` in `language` on a made-up computer whose settings hold `address` and
    /// whose service does not run.
    fn connect(name: &str, language: &str, address: &str) -> (u8, String, String) {
        let computer = Computer::new(name);
        let config = computer.process(&["connect"]).dirs().unwrap().config;
        std::fs::create_dir_all(&config).unwrap();
        let settings = format!(
            "language = \"{language}\"\n\n[outside]\naddress = \"{address}\"\nmade_by = \"tailscale\"\n"
        );
        std::fs::write(config.join(tenawa_store::SETTINGS_FILE), settings).unwrap();
        computer.line(&["connect"])
    }

    #[test]
    fn with_a_recorded_address_and_no_service_it_says_how_to_start_the_service_on_windows() {
        for (language, down, start) in [
            ("en", "the service of this computer did not answer", "`tenawa serve --detach`"),
            ("ko", "이 컴퓨터의 서비스가 답하지 않아서", "`tenawa serve --detach`"),
        ] {
            let (code, said, complained) = connect("connect-down", language, "https://box.tail1234.ts.net");
            assert_eq!((code, said.as_str()), (EXIT_FAILED, ""), "{complained}");
            assert!(complained.contains(down) && complained.contains(start), "{complained}");
            assert!(!complained.contains("outside address"), "{complained}");
        }
    }

    #[test]
    fn on_a_computer_that_is_not_windows_the_start_it_names_is_that_systems() {
        for (language, down, start) in [
            ("en", "the service of this computer did not answer", "`tenawa serve` starts it now"),
            ("ko", "이 컴퓨터의 서비스가 답하지 않아서", "`tenawa serve` 는 지금 이 터미널에서 켜고"),
        ] {
            let computer = Computer::new("connect-down-elsewhere");
            let mut process = computer.process(&["connect"]);
            process.computer = Some(Pretend { os: "linux", ..computer.pretend() });
            let config = process.dirs().unwrap().config;
            std::fs::create_dir_all(&config).unwrap();
            let settings = format!(
                "language = \"{language}\"\n\n[outside]\naddress = \"https://box.tail1234.ts.net\"\nmade_by = \"tailscale\"\n"
            );
            std::fs::write(config.join(tenawa_store::SETTINGS_FILE), settings).unwrap();
            let (code, said, complained) = run_line(&process);
            assert_eq!((code, said.as_str()), (EXIT_FAILED, ""), "{complained}");
            assert!(complained.contains(down) && complained.contains(start), "{complained}");
            assert!(!complained.contains("--detach"), "{complained}");
        }
    }

    #[test]
    fn with_a_recorded_address_that_is_not_plain_it_names_the_command_that_writes_one() {
        for language in ["en", "ko"] {
            let (code, said, complained) =
                connect("connect-unusable", language, "https://user:fake-word@box.example");
            assert_eq!((code, said.as_str()), (EXIT_FAILED, ""), "{complained}");
            assert!(complained.contains("tenawa address set"), "{complained}");
            assert!(!complained.contains("fake-word") && !complained.contains("box.example"), "{complained}");
        }
    }
}
