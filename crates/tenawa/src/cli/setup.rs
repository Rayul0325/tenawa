//! `tenawa setup`: everything that prepares this computer, in one run.
//!
//! # The order
//!
//! At a terminal, before the first question, setup prints two short blocks
//! made from looks that run no program and change nothing: what it found
//! on this computer (an engine program, `tailscale`, `cloudflared`) and
//! what it will do whatever is answered. Then it asks, in plain words: the
//! role (is this the first computer tenawa is used on?) → the main
//! computer's address (a computer that joins) → the outside address →
//! the Cloudflare host name (when needed) → capture → the start mode. All
//! questions come before anything is changed. Then it carries things out
//! in this order: the engine (use the one that is there, or install the
//! tested version) → who starts the engine (`engine_start`) → the
//! auto-start entry of the service → the role → capture → the start mode →
//! the outside address, and ends with the report of what was done, how to
//! undo each thing, and one `Next:` line.
//!
//! # Questions and options
//!
//! Every question has an option with the same meaning, so an agent can run
//! setup with nobody there:
//!
//! | Question | Option |
//! |---|---|
//! | who starts the engine (not asked: picked from whether the Herdr app is there, once) | `--engine-start self\|external` |
//! | is this the first computer (main), or does it join one | `--role main\|member` (`--main-address`, `--host`, `--ca-file` for the join) |
//! | capture | `--capture on\|off` (`--shell`) |
//! | start mode | `--start-mode ask\|bypass` |
//! | outside address | `--address auto\|tailscale\|cloudflare\|none\|https://...` (`--cloudflare-hostname`) |
//! | language (not asked: see below) | `--language en\|ko` |
//! | the default agent (not asked) | `--default-agent <name>` |
//!
//! A question is asked only when standard input is a terminal. Otherwise
//! an answer that is missing is taken from what the settings already hold;
//! when they hold none, setup stops before it changes anything and names
//! the missing options. Without a terminal the two blocks are not printed.
//! The start mode is never required: without an answer it stays as it is
//! (it has no built-in default, and setup says when none is chosen). The
//! role, the outside address and capture are required: an empty answer
//! opens nothing.
//!
//! One look runs a program before a question: `tailscale funnel status
//! --json`, read-only, right before the outside-address question, and only
//! when that question is about to be asked of a main computer at a terminal
//! and `tailscale` is there. It tells the person that Tailscale's port 443
//! serves something else already. Nothing else is run, installed or
//! downloaded before the questions.
//!
//! # The language
//!
//! The language is not asked. It is decided once, at the top of `run`: the
//! language of `--language`; else the one the settings hold when they can
//! be read; else the one the environment setup was started in names (the
//! first of `LC_ALL`, `LC_MESSAGES`, `LANG` that is set and not empty:
//! `ko` is Korean, anything else English; settings that cannot be read
//! hold none, so it is the locale then too). In the run that carries
//! things out the decided language is also written into the settings.
//! Only setup looks at the environment; every other command reads the
//! settings.
//!
//! One rule for the whole run: every sentence setup itself writes is in
//! the decided language, also what a helper shared with another command
//! builds for it (the refusal for a shell it cannot tell, the failures
//! about `HOME`, the program file and the kind of computer) and the
//! refusal of settings that cannot be read. The one thing setup does not
//! translate, as no command does, is the text of an error that is passed
//! through: after its code (`tenawa: invalid_input: <message>` for an
//! unusable `--main-address` or `--host`), or after the colon of a
//! sentence that carries one (`the settings cannot be used: <the store's
//! error>`). A run in which EITHER of the two folders of tenawa (settings,
//! data) cannot be named (for example `HOME`, `TENAWA_DATA_DIR` and
//! `XDG_DATA_HOME` unset while the settings folder is named) never reaches
//! setup: the program refuses every command in English before any command
//! starts, whatever `--language` and the settings say.
//!
//! The default agent (the agent definition that starts when a call names
//! none) is never asked: it is set with `--default-agent`, to the name of
//! an agent definition tenawa knows (built in, or a valid file of the
//! person's own), and otherwise stays as it is. A name tenawa does not
//! know is a usage error that changes nothing.
//!
//! # Running it again
//!
//! Every step looks at what is there first: one capture line, one
//! auto-start entry, the same settings, however often setup runs. An
//! answer given before is kept and not asked again.
//!
//! # Joining
//!
//! Setup does not wait for a person at the main computer. For `--role
//! member` it does everything else and ends with the exact `tenawa join`
//! command to run; a computer that is joined already is left joined.

use super::address::{forget_address, keep_address, turn_off_old};
use super::capture::{
    line_and_setting_on, on_text, setting_not_off_sentence, shell_arg, shell_for, still_there_sentence,
};
use super::here::{
    Here, address_not_taken_out, address_not_written, by_hand_text, left_in_account, left_on_sentence,
    maker_word, record_not_written, record_unreadable_sentence, settings_not_written, settings_unusable,
    update_settings,
};
use super::status::{EngineState, engine_now, role_label, shown_main_address, shown_outside_address};
use super::{App, CommandSpec, EXIT_FAILED, EXIT_OK, EXIT_USAGE, Out, said};
use crate::lang::{Lang, Words};
use crate::ops::OP_STATUS;
use crate::upkeep::UPGRADE_HINT;
use clap::{Arg, ArgMatches};
use serde_json::json;
use std::future::Future;
use std::io::BufRead;
use std::time::Duration;
use tenawa_agents::{AgentSet, USER_DIR_NAME};
use tenawa_capture::Shell;
use tenawa_core::engine::TESTED_VERSION;
use tenawa_core::names::PROGRAM;
use tenawa_core::{EngineStart, StartMode};
use tenawa_link::{host_name, main_address};
use tenawa_setup::address::{
    cloudflare_on, hand_made_off_by_hand, has_cloudflared, has_tailscale, off_by_hand, port_443_taken,
    shared_443, tailscale_on_telling, turn_off_again,
};
use tenawa_setup::autostart::{enable_commands, entry_name, linger, register, service_entry, undo_commands};
use tenawa_setup::engine::{RELEASES_URL, install_dir};
use tenawa_setup::made::{
    create_own_folders, engine_start_picked, forget_no_address, no_address_chosen, remember_engine_start,
    remember_linger_turned_on, remember_no_address,
};
use tenawa_setup::{
    AddressError, AutoStartError, EngineError, EntryKind, Linger, Load, Made, NoAddress, OffFailure, Os,
    Place, Registered, Signature, TurnedOff, capture_off, engine_there, ensure_engine, outside_address,
    pick_engine_start,
};
use tenawa_store::{AddressSource, Language, OutsideAddress, Role, Settings, load_settings};

pub fn command() -> CommandSpec {
    CommandSpec {
        name: "setup",
        about: Words::new(
            "Prepare this computer: engine, auto-start, role, capture, start mode, outside address, language",
            "이 컴퓨터를 준비합니다: 엔진, 자동 시작, 역할, 붙잡기, 시작 모드, 바깥 주소, 언어",
        ),
        hidden: false,
        args,
        run,
    }
}

fn args(command: clap::Command, lang: Lang) -> clap::Command {
    let option = |name: &'static str, value: &'static str, en: &'static str, ko: &'static str| {
        Arg::new(name).long(name).value_name(value).help(lang.pick(en, ko).to_string())
    };
    command
        .arg(
            option(
                "engine-start",
                "self|external",
                "Who starts the engine when it is not running: `self` (the tenawa service) or `external` (something else, such as the Herdr app). Without it, what was chosen before stays; a computer without a choice gets `external` when the Herdr app is on it, else `self`",
                "엔진이 꺼져 있을 때 누가 켜는지: `self` (tenawa 서비스) 또는 `external` (Herdr 앱 같은 다른 것). 주지 않으면 전에 고른 값을 그대로 둡니다. 고른 적이 없으면 이 컴퓨터에 Herdr 앱이 있을 때 `external`, 없을 때 `self` 가 됩니다",
            )
            .value_parser(["self", "external"]),
        )
        .arg(
            option(
                "role",
                "main|member",
                "`main`: this is the main computer (the one with the outside address). `member`: it joins a main computer",
                "`main`: 이 컴퓨터가 대표 컴퓨터입니다 (바깥 주소를 가집니다). `member`: 대표 컴퓨터에 합류합니다",
            )
            .value_parser(["main", "member"]),
        )
        .arg(option(
            "main-address",
            "ADDRESS",
            "With `--role member`: the main computer's address (https://...), for the `tenawa join` command setup ends with",
            "`--role member` 일 때: 대표 컴퓨터의 주소 (https://...). 준비가 끝날 때 보여 주는 `tenawa join` 명령에 들어갑니다",
        ))
        .arg(option(
            "host",
            "NAME",
            "With `--role member`: the name this computer is known by among the computers",
            "`--role member` 일 때: 여러 컴퓨터 사이에서 이 컴퓨터를 부를 이름",
        ))
        .arg(option(
            "ca-file",
            "FILE",
            "With `--role member`: a PEM file of certificate authorities trusted for the main address in addition",
            "`--role member` 일 때: 대표 주소에 대해 추가로 믿을 인증 기관 (PEM 파일)",
        ))
        .arg(
            option(
                "capture",
                "on|off",
                "Capture: `on` makes every new terminal window a session (one line in the shell's start-up file), `off` does not",
                "붙잡기: `on` 이면 새 터미널 창이 모두 세션이 됩니다 (셸 시작 파일에 한 줄). `off` 면 그러지 않습니다",
            )
            .value_parser(["on", "off"]),
        )
        .arg(shell_arg(lang))
        .arg(
            option(
                "start-mode",
                "ask|bypass",
                "Whether tenawa starts an agent with the agent's own \"do not ask for permission\" option (`bypass`) or without it (`ask`). There is no default: without it the start mode stays as it is",
                "tenawa 가 에이전트를 시작할 때 그 에이전트 자신의 「권한을 묻지 않는」 옵션을 붙이는지(`bypass`), 붙이지 않는지(`ask`). 기본값은 없습니다: 주지 않으면 지금 그대로 둡니다",
            )
            .value_parser(["ask", "bypass"]),
        )
        .arg(option(
            "address",
            "auto|tailscale|cloudflare|none|ADDRESS",
            "The outside address: `auto` turns on Tailscale Funnel or a Cloudflare tunnel, whichever is there; `tailscale` or `cloudflare` names one; `none` has none (and turns off what setup had turned on); an https:// address is written as it is",
            "바깥 주소: `auto` 는 Tailscale Funnel 이나 Cloudflare 터널 중 있는 것을 켭니다. `tailscale`, `cloudflare` 는 하나를 고릅니다. `none` 은 바깥 주소를 두지 않습니다 (준비 명령이 켠 것은 끕니다). https:// 주소는 그대로 적습니다",
        ))
        .arg(option(
            "cloudflare-hostname",
            "NAME",
            "For a Cloudflare tunnel: the host name of the outside address, in a zone of your Cloudflare account",
            "Cloudflare 터널일 때: 바깥 주소가 될 호스트 이름 (내 Cloudflare 계정의 영역 안에 있어야 합니다)",
        ))
        .arg(
            option(
                "language",
                "en|ko",
                "The language tenawa writes in, written into the settings by this run. Not asked. Without it: the language the settings hold; else the one the locale of the environment setup runs in names (`LC_ALL`, `LC_MESSAGES`, then `LANG`: `ko` is Korean, anything else English). Only setup looks at the environment",
                "tenawa 가 쓰는 언어이고, 이번 실행이 설정에 적습니다. 묻지 않습니다. 주지 않으면 설정에 있는 언어를, 없으면 준비 명령이 실행되는 환경의 로케일(`LC_ALL`, `LC_MESSAGES`, `LANG` 순서)이 가리키는 언어를 씁니다 (`ko` 는 한국어, 그 밖에는 영어). 환경을 보는 것은 준비 명령뿐입니다",
            )
            .value_parser(["en", "ko"]),
        )
        .arg(option(
            "default-agent",
            "NAME",
            "The agent that starts when a call names none: `claude`, `codex`, or the name of an agent definition of your own (`tenawa agents` lists them). Not asked; without it the default agent stays as it is",
            "호출이 에이전트를 정하지 않을 때 시작하는 에이전트: `claude`, `codex`, 또는 직접 만든 에이전트 정의의 이름 (`tenawa agents` 가 보여 줍니다). 묻지 않습니다. 주지 않으면 지금 그대로 둡니다",
        ))
}

/// How the outside address is to be made.
#[derive(Debug, Clone, PartialEq, Eq)]
enum AddressChoice {
    Auto,
    Tailscale,
    Cloudflare,
    None,
    /// An address written by hand (checked: it is `https://`).
    Manual(String),
}

impl AddressChoice {
    /// The choice for a word of the option or of an answer; `Err` is why
    /// the word is no address either.
    fn parse(word: &str) -> Result<AddressChoice, AddressError> {
        match word.trim() {
            "auto" => Ok(AddressChoice::Auto),
            "tailscale" => Ok(AddressChoice::Tailscale),
            "cloudflare" => Ok(AddressChoice::Cloudflare),
            "none" => Ok(AddressChoice::None),
            address => outside_address(address).map(AddressChoice::Manual),
        }
    }
}

/// What is said about a value of `--address` that is none of its words and
/// no address: `<code>: <sentence>`.
fn not_an_address_choice(lang: Lang, error: &AddressError) -> String {
    let why = said::address(lang, error);
    match lang {
        Lang::En => format!(
            "invalid_input: `--address` is `auto`, `tailscale`, `cloudflare`, `none` or an https:// address. {why}"
        ),
        Lang::Ko => format!(
            "invalid_input: `--address` 는 `auto`, `tailscale`, `cloudflare`, `none` 또는 https:// 주소입니다. {why}"
        ),
    }
}

/// What the command line gave.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Options {
    engine_start: Option<EngineStart>,
    role: Option<Role>,
    main_address: Option<String>,
    host: Option<String>,
    ca_file: Option<String>,
    capture: Option<bool>,
    shell: Option<Shell>,
    start_mode: Option<StartMode>,
    address: Option<AddressChoice>,
    cloudflare_hostname: Option<String>,
    language: Option<Language>,
    /// Checked against the agent definitions in [`run`].
    default_agent: Option<String>,
}

impl Options {
    /// The options of a command line, or `<code>: <sentence>` for a value
    /// that cannot be used.
    fn read(matches: &ArgMatches, lang: Lang) -> Result<Options, String> {
        let word = |name: &str| matches.get_one::<String>(name).cloned();
        let main_address = match word("main-address") {
            Some(address) => {
                Some(main_address(&address).map_err(|error| format!("{}: {}", error.code, error.message))?)
            }
            None => None,
        };
        let host = word("host");
        if let Some(name) = &host {
            host_name(name).map_err(|error| format!("{}: {}", error.code, error.message))?;
        }
        Ok(Options {
            engine_start: word("engine-start").and_then(|word| EngineStart::parse(&word)),
            role: word("role").and_then(|word| role_named(&word)),
            main_address,
            host,
            ca_file: word("ca-file"),
            capture: word("capture").map(|word| word == "on"),
            shell: word("shell").and_then(|word| Shell::parse(&word)),
            start_mode: word("start-mode").and_then(|word| StartMode::parse(&word)),
            address: word("address")
                .map(|word| AddressChoice::parse(&word))
                .transpose()
                .map_err(|error| not_an_address_choice(lang, &error))?,
            cloudflare_hostname: word("cloudflare-hostname"),
            language: word("language").and_then(|word| language_named(&word)),
            default_agent: word("default-agent"),
        })
    }
}

/// Whether `name` is an agent definition tenawa knows on this computer
/// (built in, or a valid file in the `agents` folder), or the sentence
/// that says it is not and names the ones there are.
fn known_agent(app: &App<'_>, lang: Lang, name: &str) -> Result<(), String> {
    let agents = AgentSet::load(&app.dirs.config.join(USER_DIR_NAME));
    if agents.get(name).is_some() {
        return Ok(());
    }
    let known = agents.names().collect::<Vec<_>>().join(", ");
    let shown: String = name.chars().take(64).collect();
    Err(match lang {
        Lang::En => format!(
            "`--default-agent {shown}`: tenawa knows no agent definition of that name. It knows: {known} (`tenawa agents` lists them, and says why a file was skipped). Nothing was changed."
        ),
        Lang::Ko => format!(
            "`--default-agent {shown}`: tenawa 는 그런 이름의 에이전트 정의를 모릅니다. 아는 것: {known} (`tenawa agents` 가 목록과 건너뛴 파일의 이유를 보여 줍니다). 아무것도 바꾸지 않았습니다."
        ),
    })
}

fn role_named(word: &str) -> Option<Role> {
    match word.trim() {
        "main" => Some(Role::Main),
        "member" => Some(Role::Member),
        _ => None,
    }
}

fn language_named(word: &str) -> Option<Language> {
    match word.trim() {
        "en" => Some(Language::En),
        "ko" => Some(Language::Ko),
        _ => None,
    }
}

/// The language of the text setup writes for `language`.
fn lang_of(language: Language) -> Lang {
    match language {
        Language::En => Lang::En,
        Language::Ko => Lang::Ko,
    }
}

/// The variables of the environment that name a locale, the first of which
/// that is set and not empty counts.
const LOCALE_VARIABLES: [&str; 3] = ["LC_ALL", "LC_MESSAGES", "LANG"];

/// The language a locale of the environment names: the language part of
/// the first of `LC_ALL`, `LC_MESSAGES`, `LANG` that is set and not empty
/// (the text before the first `_`, `.`, `@` or `-`), compared without
/// regard to case: exactly `ko` is Korean; anything else (`C`, `POSIX`,
/// `en_US.UTF-8`, `kok_IN`, ...), or none, is English.
fn locale_language(var: &dyn Fn(&str) -> Option<String>) -> Language {
    let locale = LOCALE_VARIABLES.iter().find_map(|name| var(name).filter(|value| !value.is_empty()));
    let language = locale.as_deref().and_then(|locale| locale.split(['_', '.', '@', '-']).next());
    if language.is_some_and(|language| language.eq_ignore_ascii_case("ko")) {
        Language::Ko
    } else {
        Language::En
    }
}

/// Where the language of this run came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LanguageFrom {
    /// `--language`.
    Option,
    /// The settings held one.
    Settings,
    /// The settings held none, or could not be read: the locale of the
    /// environment named it.
    Environment,
}

/// The language of this run of setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Spoken {
    lang: Lang,
    /// What is written into the settings when setup carries things out:
    /// `None` leaves the settings as they are.
    write: Option<Language>,
    from: LanguageFrom,
}

/// Decide the language of this run: `--language`, else the one the
/// settings hold, else the one the environment names (the locale rule).
/// Settings that cannot be read hold none, so the locale rule decides then
/// too; the run stops at those settings before it writes anything. The
/// environment is not looked at when `--language` or the settings decide.
fn decide_language(
    option: Option<Language>,
    settings: &Result<Settings, String>,
    var: &dyn Fn(&str) -> Option<String>,
) -> Spoken {
    if let Some(language) = option {
        return Spoken { lang: lang_of(language), write: Some(language), from: LanguageFrom::Option };
    }
    match settings {
        Ok(settings) => match settings.language {
            Some(language) => Spoken { lang: lang_of(language), write: None, from: LanguageFrom::Settings },
            None => {
                let language = locale_language(var);
                Spoken { lang: lang_of(language), write: Some(language), from: LanguageFrom::Environment }
            }
        },
        // Settings that cannot be read hold no language to keep: the locale
        // rule decides, as for settings without one. Nothing is written (the
        // run stops at those settings).
        Err(_) => {
            Spoken { lang: lang_of(locale_language(var)), write: None, from: LanguageFrom::Environment }
        }
    }
}

/// What is done about the outside address.
#[derive(Debug, Clone, PartialEq, Eq)]
enum AddressPlan {
    /// Make it this way.
    Make(AddressChoice),
    /// No answer was given and the settings hold one: it stays.
    Keep,
}

/// Every question, answered.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Answers {
    /// `None`: what the settings hold stays; a computer without a choice
    /// gets one picked from whether the Herdr app is there.
    engine_start: Option<EngineStart>,
    role: Role,
    capture: bool,
    shell: Option<Shell>,
    /// `None`: stays as it is.
    start_mode: Option<StartMode>,
    address: AddressPlan,
    cloudflare_hostname: Option<String>,
    /// `None`: stays as it is.
    language: Option<Language>,
    /// `None`: stays as it is.
    default_agent: Option<String>,
    main_address: Option<String>,
    host: Option<String>,
    ca_file: Option<String>,
}

/// Why setup does not start.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stop {
    /// Nobody can be asked and these options are missing.
    Missing(Vec<&'static str>),
    /// What was asked for cannot be: `<code>: <sentence>`.
    Refused(String),
}

/// What one question came to.
enum Asked<T> {
    Answer(T),
    /// An empty line where the question may be left open.
    Skipped,
    /// Nobody to ask, the input ended, or no answer was understood.
    Nothing,
}

/// What setup knows about this computer before it asks anything.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Known {
    /// "No outside address" was the answer given to an earlier run, and
    /// none was made since.
    no_address_chosen: bool,
    /// `tailscale` is on `PATH`.
    tailscale: bool,
    /// `cloudflared` is on `PATH`.
    cloudflared: bool,
}

/// How often a question is asked again after an answer that is not one.
const TRIES: usize = 3;

/// What `resolve` may show or look at while it asks, and nothing more.
struct Looks<'a> {
    /// Printed once, right before the first question is asked of a person
    /// (not at all when nobody is asked): what setup found and what it will do.
    intro: Option<String>,
    /// Whether Tailscale's port 443 serves something else (the one
    /// read-only look; the argument is the port of the service). Called
    /// only right before the outside-address question, see [`resolve`].
    port_443: &'a dyn Fn(u16) -> Result<bool, String>,
}

#[cfg(test)]
impl Looks<'_> {
    /// Nothing to show, and no look to make (for the tests of `resolve`).
    #[cfg(unix)]
    fn none() -> Looks<'static> {
        Looks { intro: None, port_443: &|_| Err("not looked at".to_string()) }
    }
}

/// Print what setup found and will do, if that is not printed yet.
fn show_intro(intro: &mut Option<String>, out: &mut Out<'_>) {
    if let Some(text) = intro.take() {
        out.write(&text);
    }
}

/// Ask one question on `keyboard` (when there is one). The first question
/// asked of a person is preceded by `intro`.
fn ask<T>(
    keyboard: &mut Option<&mut dyn BufRead>,
    out: &mut Out<'_>,
    intro: &mut Option<String>,
    question: &str,
    may_skip: bool,
    read: impl Fn(&str) -> Option<T>,
) -> Asked<T> {
    let Some(keyboard) = keyboard else { return Asked::Nothing };
    show_intro(intro, out);
    for _ in 0..TRIES {
        out.write(&format!("{question} "));
        let mut line = String::new();
        match keyboard.read_line(&mut line) {
            Ok(count) if count > 0 => {}
            _ => return Asked::Nothing,
        }
        let line = line.trim();
        if line.is_empty() && may_skip {
            return Asked::Skipped;
        }
        if let Some(answer) = read(line) {
            return Asked::Answer(answer);
        }
    }
    Asked::Nothing
}

/// The role question: `1` is the first computer (main), `2` joins one.
fn role_question(lang: Lang) -> &'static str {
    lang.pick(
        "Is this the first computer you use tenawa on?\n  1) yes, the first one: it becomes the main computer and gets the outside address\n  2) no, there is a main computer already: this one joins it\nAnswer 1 or 2 (the older words `main` and `member` work too):",
        "tenawa 를 쓰는 첫 번째 컴퓨터입니까?\n  1) 네, 첫 번째입니다: 이 컴퓨터가 대표 컴퓨터가 되고 바깥 주소를 가집니다\n  2) 아니요, 대표 컴퓨터가 이미 있습니다: 이 컴퓨터는 거기에 합류합니다\n1 또는 2 로 답하세요 (옛 낱말 `main`, `member` 도 됩니다):",
    )
}

/// The outside-address question: `y` is `auto`, `n` is `none`.
fn address_question(lang: Lang) -> &'static str {
    lang.pick(
        "Set up the MCP address that chat apps (ChatGPT, Claude, Grok) are given?\nIt is an address on the internet (the outside address) that reaches tenawa on this computer. Anyone who reaches it can ask to connect, but a request without a connection you approved is refused.\n  y) yes: with Tailscale or Cloudflare, when this computer has one of them\n  n) no: no outside address\n(The older words `auto`, `tailscale`, `cloudflare`, `none` and an https:// address work too.)\nAnswer y or n:",
        "챗 앱(ChatGPT·Claude·Grok)에 등록할 MCP 주소를 만들까요?\n인터넷에서 이 컴퓨터의 tenawa 에 닿는 주소(바깥 주소)입니다. 그 주소에 닿는 누구나 연결을 요청할 수 있지만, 내가 승인하지 않은 요청은 거절됩니다.\n  y) 네: 이 컴퓨터에 Tailscale 이나 Cloudflare 가 있으면 그것으로 만듭니다\n  n) 아니요: 바깥 주소를 두지 않습니다\n(옛 낱말 `auto`, `tailscale`, `cloudflare`, `none` 과 https:// 주소도 됩니다.)\ny 또는 n 으로 답하세요:",
    )
}

/// The capture question.
fn capture_question(lang: Lang) -> &'static str {
    lang.pick(
        "Open new terminal windows as sessions tenawa can see? (adds one line to your shell's start file) [y/n]",
        "새 터미널 창을 tenawa 가 볼 수 있는 세션으로 열까요? (셸 시작 파일에 한 줄을 더합니다) [y/n]",
    )
}

/// The start-mode question: `now` is what the settings hold. An empty
/// answer leaves it as it is.
fn start_mode_question(lang: Lang, now: Option<StartMode>) -> String {
    let head = match (lang, now) {
        (Lang::En, None) => {
            "When a chat app asks tenawa to start an agent (Enter: decide later):".to_string()
        }
        (Lang::En, Some(mode)) => {
            format!("When a chat app asks tenawa to start an agent (Enter: keep {}):", mode.as_str())
        }
        (Lang::Ko, None) => {
            "챗 앱이 tenawa 에게 에이전트를 시작해 달라고 할 때 (Enter: 나중에 정하기):".to_string()
        }
        (Lang::Ko, Some(mode)) => {
            format!(
                "챗 앱이 tenawa 에게 에이전트를 시작해 달라고 할 때 (Enter: {} 그대로 두기):",
                mode.as_str()
            )
        }
    };
    let options = lang.pick(
        "\n  1) start it as you would yourself: it asks for permission as its own settings say (ask)\n  2) add the agent's own \"do not ask for permission\" option, when it has one (bypass)\nAnswer 1 or 2, or Enter:",
        "\n  1) 사람이 직접 시작하는 것과 같게 시작합니다: 에이전트 자신의 설정대로 권한을 묻습니다 (ask)\n  2) 에이전트 자신의 「권한을 묻지 않는」 옵션이 있으면 그것을 붙여 시작합니다 (bypass)\n1 또는 2 로 답하거나 Enter:",
    );
    format!("{head}{options}")
}

/// What a person typed for the role: `1`, `2`, or the older words.
fn role_answer(word: &str) -> Option<Role> {
    match word {
        "1" => Some(Role::Main),
        "2" => Some(Role::Member),
        older => role_named(older),
    }
}

/// What a person typed for the outside address: `y` is `auto`, `n` is
/// `none`; the older words and an address are what `--address` takes.
fn address_answer(word: &str) -> Option<AddressChoice> {
    match word.to_ascii_lowercase().as_str() {
        "y" | "yes" => Some(AddressChoice::Auto),
        "n" | "no" => Some(AddressChoice::None),
        _ => AddressChoice::parse(word).ok(),
    }
}

/// What a person typed for capture: `y` or `n`; `on` and `off` too.
fn capture_answer(word: &str) -> Option<bool> {
    match word.to_ascii_lowercase().as_str() {
        "y" | "yes" | "on" => Some(true),
        "n" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// What a person typed for the start mode: `1` is `ask`, `2` is `bypass`;
/// the older words too.
fn start_mode_answer(word: &str) -> Option<StartMode> {
    match word {
        "1" => Some(StartMode::Ask),
        "2" => Some(StartMode::Bypass),
        older => StartMode::parse(older),
    }
}

/// The line before the outside-address question about Tailscale's port 443
/// (`taken`: what the look came to), or `None` when there is nothing to
/// say: the port is not taken.
fn port_443_line(lang: Lang, taken: &Result<bool, String>) -> Option<String> {
    match taken {
        Ok(true) => Some(format!(
            "! {}\n",
            lang.pick(
                "Tailscale's port 443 already serves something else. Setup will not put an address there by itself.",
                "Tailscale 의 443 포트는 이미 다른 것을 내보내고 있습니다. 준비 명령은 거기에 주소를 스스로 만들지 않습니다."
            )
        ) + &format!("  {}\n", by_hand_pointer(lang))),
        Ok(false) => None,
        Err(_) => Some(format!(
            "· {}\n",
            lang.pick("could not read what Tailscale serves", "Tailscale 이 내보내는 것을 읽지 못했습니다")
        )),
    }
}

/// Where the way to an address by hand, when port 443 is in use, is described.
fn by_hand_pointer(lang: Lang) -> &'static str {
    lang.pick(
        "The way by hand is in guide/connect.md, \"An address under a path, when something else already uses port 443\".",
        "손으로 하는 방법은 guide/connect.ko.md 의 「443 을 다른 서비스가 이미 쓸 때, 경로 아래의 주소」에 있습니다.",
    )
}

/// What the failure sentence of the address step adds for `reason`: for
/// Tailscale's port 443 being in use, where the way by hand is described;
/// for every other reason nothing (the match names each one, so that a new
/// reason has to be placed here).
fn busy_pointer(lang: Lang, reason: &NoAddress) -> String {
    match reason {
        NoAddress::TailscaleBusy => format!(" {}", by_hand_pointer(lang)),
        NoAddress::NotInstalled(_)
        | NoAddress::PortNotFixed
        | NoAddress::TailscaleNotReady(_)
        | NoAddress::TailscaleNotRunning(_)
        | NoAddress::MayBeOn { .. }
        | NoAddress::TailscaleRefused(_)
        | NoAddress::CloudflareNeedsHostname
        | NoAddress::NotAHostName(_)
        | NoAddress::CloudflareNotReady(_)
        | NoAddress::CloudflareRefused(_)
        | NoAddress::CloudflareElsewhere(_)
        | NoAddress::Files(_)
        | NoAddress::Unusable(_)
        | NoAddress::RecordUnreadable(_)
        | NoAddress::OldFunnel { .. }
        | NoAddress::AfterTurnedOn { .. } => String::new(),
    }
}

/// What setup found on this computer and what it will do whatever is
/// answered: `engine` is where an engine program was found (as shown), if
/// one was; `folder` is where an engine would be put. Made from looks that
/// run nothing.
fn intro_text(lang: Lang, engine: Option<&str>, folder: &str, known: Known) -> String {
    let mark = |there: bool| if there { "✔" } else { "·" };
    let mut text = format!(
        "{}\n",
        lang.pick("tenawa setup: looked at this computer first", "tenawa 준비 — 먼저 이 컴퓨터를 살폈습니다")
    );
    text.push_str(&match (engine, lang) {
        (Some(at), Lang::En) => {
            format!(
                "  {} engine: a program was found ({at}); its version is asked after your answers\n",
                mark(true)
            )
        }
        (Some(at), Lang::Ko) => {
            format!("  {} 엔진: 프로그램을 찾았습니다 ({at}). 버전은 답을 받은 뒤에 물어봅니다\n", mark(true))
        }
        (None, Lang::En) => format!("  {} engine: no program was found\n", mark(false)),
        (None, Lang::Ko) => format!("  {} 엔진: 프로그램을 찾지 못했습니다\n", mark(false)),
    });
    for (name, there) in [("tailscale", known.tailscale), ("cloudflared", known.cloudflared)] {
        text.push_str(&match (there, lang) {
            (true, Lang::En) => format!("  {} {name}: found on PATH\n", mark(true)),
            (true, Lang::Ko) => format!("  {} {name}: PATH 에서 찾았습니다\n", mark(true)),
            (false, Lang::En) => format!("  {} {name}: not found on PATH\n", mark(false)),
            (false, Lang::Ko) => format!("  {} {name}: PATH 에서 찾지 못했습니다\n", mark(false)),
        });
    }
    text.push_str(lang.pick(
        "This is what setup will do (how to undo each thing is shown at the end):\n",
        "이렇게 하겠습니다 (되돌리는 법은 끝에 보여 드립니다):\n",
    ));
    if engine.is_none() {
        text.push_str(&match lang {
            Lang::En => format!(
                "  - download the tested engine build (version {TESTED_VERSION}) and put it in {folder}; nothing of it is run before its SHA-256 matches\n"
            ),
            Lang::Ko => format!(
                "  - 시험한 엔진 빌드 (버전 {TESTED_VERSION}) 를 내려받아 {folder} 에 둡니다. SHA-256 이 맞기 전에는 그 빌드의 어떤 것도 실행하지 않습니다\n"
            ),
        });
    }
    text.push_str(lang.pick(
        "  - register the tenawa service to start by itself when you log in\nYour answers below decide the rest.\n\n",
        "  - tenawa 서비스가 로그인하면 스스로 켜지도록 등록합니다\n나머지는 아래 답에 따라 정해집니다.\n\n",
    ));
    text
}

/// Answer every question: from the options, else from what the settings
/// (and for "no outside address" the setup record) hold, else by asking
/// (when `keyboard` is there). Nothing is changed here.
///
/// An answer given once is kept by a later run that does not give that
/// option: after one complete setup, `tenawa setup --<one option>` changes
/// that one thing, with or without a terminal.
///
/// The one look that runs a program (`looks.port_443`) is made at one
/// point only: a person is there, the role is main, the outside-address
/// question is about to be asked (no option and no earlier answer give
/// it), `tailscale` is there, and the service's port is fixed.
fn resolve(
    options: Options,
    settings: &Settings,
    known: Known,
    lang: Lang,
    mut keyboard: Option<&mut dyn BufRead>,
    out: &mut Out<'_>,
    looks: Looks<'_>,
) -> Result<Answers, Stop> {
    // What is missing is named in one fixed order, whatever order it is asked in.
    let (mut no_role, mut no_address, mut no_hostname) = (false, false, false);
    let mut intro = looks.intro;
    let joined = settings.role == Some(Role::Member);

    // What cannot be is said before anything is asked.
    let refusal = |role: Role| {
        if joined && role == Role::Main {
            let main = settings.main_address.as_deref().and_then(shown_main_address);
            return Some(match lang {
                Lang::En => format!(
                    "unsupported: This computer is joined to {}. Run `tenawa leave` first, then `tenawa setup --role main`.",
                    main.unwrap_or("a main computer")
                ),
                Lang::Ko => format!(
                    "unsupported: 이 컴퓨터는 {} 합류해 있습니다. 먼저 `tenawa leave` 를 실행한 다음 `tenawa setup --role main` 을 실행하세요.",
                    main.map_or_else(|| "대표 컴퓨터에".to_string(), |address| format!("{address} 에"))
                ),
            });
        }
        // A joined computer has no outside address of its own.
        let wants_address = options.address.as_ref().is_some_and(|choice| *choice != AddressChoice::None);
        (role == Role::Member && wants_address).then(|| {
            lang.pick(
                "unsupported: A computer that joins a main computer has no outside address of its own; the main computer has it. Leave `--address` out, or give `--address none`.",
                "unsupported: 대표 컴퓨터에 합류하는 컴퓨터는 자기 바깥 주소를 갖지 않습니다. 바깥 주소는 대표 컴퓨터에 있습니다. `--address` 를 빼거나 `--address none` 을 주세요.",
            )
            .to_string()
        })
    };
    let mut role = options.role.or(settings.role);
    if let Some(refusal) = role.and_then(&refusal) {
        return Err(Stop::Refused(refusal));
    }
    if role.is_none() {
        if let Asked::Answer(answer) =
            ask(&mut keyboard, out, &mut intro, role_question(lang), false, role_answer)
        {
            role = Some(answer);
        }
        if let Some(refusal) = role.and_then(&refusal) {
            return Err(Stop::Refused(refusal));
        }
    }
    no_role |= role.is_none();
    let member = role == Some(Role::Member);

    let mut main_address = options.main_address.clone();
    if member && !joined && main_address.is_none() {
        let question = lang.pick(
            "The main computer's address (https://..., Enter to leave it open):",
            "대표 컴퓨터의 주소 (https://..., 비워 두려면 Enter):",
        );
        if let Asked::Answer(address) = ask(&mut keyboard, out, &mut intro, question, true, main_address_of) {
            main_address = Some(address);
        }
    }

    let mut cloudflare_hostname = options.cloudflare_hostname.clone();
    let address = if member {
        // None of its own (anything else was refused above).
        AddressPlan::Make(AddressChoice::None)
    } else {
        match options.address.clone() {
            Some(choice) => AddressPlan::Make(choice),
            // An answer given before stays: the address that was made, or "none".
            None if settings.outside.is_some() || known.no_address_chosen => AddressPlan::Keep,
            None => {
                // The one look: Tailscale's port 443, before the question about the address.
                if keyboard.is_some()
                    && role == Some(Role::Main)
                    && known.tailscale
                    && settings.remote.port != 0
                    && let Some(line) = port_443_line(lang, &(looks.port_443)(settings.remote.port))
                {
                    show_intro(&mut intro, out);
                    out.write(&line);
                }
                match ask(&mut keyboard, out, &mut intro, address_question(lang), false, address_answer) {
                    Asked::Answer(choice) => AddressPlan::Make(choice),
                    _ => {
                        no_address = true;
                        AddressPlan::Keep
                    }
                }
            }
        }
    };
    // A Cloudflare tunnel needs a host name: when it is asked for by name,
    // and when `auto` would take it (`cloudflared` is the only tool there,
    // and no address written by hand is kept instead).
    let by_hand = settings.outside.as_ref().is_some_and(|outside| outside.made_by == AddressSource::Manual);
    let cloudflare = match &address {
        AddressPlan::Make(AddressChoice::Cloudflare) => true,
        AddressPlan::Make(AddressChoice::Auto) => !known.tailscale && known.cloudflared && !by_hand,
        _ => false,
    };
    if cloudflare && cloudflare_hostname.is_none() {
        // A tunnel made before keeps its host name.
        cloudflare_hostname = settings
            .outside
            .as_ref()
            .filter(|outside| outside.made_by == AddressSource::Cloudflare)
            // (Only a plain address: the host name is named in a sentence when it is none.)
            .filter(|outside| crate::remote::address::outside_parts(&outside.address).is_some())
            .and_then(|outside| outside.address.strip_prefix("https://"))
            .map(str::to_string);
    }
    if cloudflare && cloudflare_hostname.is_none() {
        let question = lang.pick(
            "Host name for the Cloudflare tunnel (in a zone of your account):",
            "Cloudflare 터널의 호스트 이름 (내 계정의 영역 안):",
        );
        match ask(&mut keyboard, out, &mut intro, question, false, |line| Some(line.to_string())) {
            Asked::Answer(name) => cloudflare_hostname = Some(name),
            _ => no_hostname = true,
        }
    }

    let capture = options.capture.or(settings.capture.enabled).or_else(|| {
        match ask(&mut keyboard, out, &mut intro, capture_question(lang), false, capture_answer) {
            Asked::Answer(capture) => Some(capture),
            _ => None,
        }
    });

    let start_mode = options.start_mode.or_else(|| {
        let question = start_mode_question(lang, settings.start_mode);
        match ask(&mut keyboard, out, &mut intro, &question, true, start_mode_answer) {
            Asked::Answer(mode) => Some(mode),
            _ => None,
        }
    });

    let missing: Vec<&'static str> = [
        (no_role, "--role"),
        (capture.is_none(), "--capture"),
        (no_address, "--address"),
        (no_hostname, "--cloudflare-hostname"),
    ]
    .into_iter()
    .filter_map(|(is_missing, option)| is_missing.then_some(option))
    .collect();
    let (Some(role), Some(capture), true) = (role, capture, missing.is_empty()) else {
        return Err(Stop::Missing(missing));
    };
    Ok(Answers {
        engine_start: options.engine_start,
        role,
        capture,
        shell: options.shell,
        start_mode,
        address,
        cloudflare_hostname,
        language: options.language,
        default_agent: options.default_agent,
        main_address,
        host: options.host,
        ca_file: options.ca_file,
    })
}

fn main_address_of(word: &str) -> Option<String> {
    main_address(word).ok()
}

fn run(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    // The language of this run is decided first, so that the first line is
    // already in it. Only setup looks at the environment, and only through
    // `Process::var`.
    let var = |name: &str| app.process.var(name);
    let asked_for = matches.get_one::<String>("language").and_then(|word| language_named(word));
    let spoken = decide_language(asked_for, &app.settings, &var);
    let lang = spoken.lang;
    let mut options = match Options::read(matches, lang) {
        Ok(options) => options,
        Err(refusal) => {
            out.complain(&refusal);
            return EXIT_FAILED;
        }
    };
    // What is written into the settings when this run carries things out.
    options.language = spoken.write;
    // A default agent tenawa does not know is refused before anything is done.
    if let Some(name) = &options.default_agent
        && let Err(refusal) = known_agent(app, lang, name)
    {
        out.complain(&refusal);
        return EXIT_USAGE;
    }
    // A settings file with a mistake is never written over: it is fixed first.
    let settings = match &app.settings {
        Ok(settings) => settings,
        Err(problem) => {
            out.complain(&settings_unusable(lang, problem));
            return EXIT_FAILED;
        }
    };
    let here = match Here::of_in(app, lang) {
        Ok(here) => here,
        Err(problem) => {
            out.complain(&problem);
            return EXIT_FAILED;
        }
    };
    // What setup made is remembered in the setup record: when that file is there and cannot
    // be read, nothing is known of what setup turned on, and setup stops before it changes anything.
    if let Err(problem) = here.with(app, |place| {
        tenawa_setup::made::check(place)
            .map_err(|unreadable| record_unreadable_sentence(lang, place, &unreadable))
    }) {
        out.complain(&problem);
        return EXIT_FAILED;
    }
    // (Only looked at: nothing is run or changed for it.)
    let known = here.with(app, |place| Known {
        no_address_chosen: no_address_chosen(place),
        tailscale: has_tailscale(place),
        cloudflared: has_cloudflared(place),
    });
    // What setup found is looked at (nothing is run for it); `ask` shows it
    // right before the first question it puts to a person, so a run with
    // nobody there never shows it.
    let intro = here.with(app, |place| {
        let engine = engine_there(place).map(|program| place.shown(&program));
        intro_text(lang, engine.as_deref(), &place.shown(&install_dir(place)), known)
    });
    let looks =
        Looks { intro: Some(intro), port_443: &|port| here.with(app, |place| port_443_taken(place, port)) };
    let answers = if app.process.stdin_terminal {
        let mut keyboard = std::io::stdin().lock();
        resolve(options, settings, known, lang, Some(&mut keyboard), out, looks)
    } else {
        resolve(options, settings, known, lang, None, out, looks)
    };
    let answers = match answers {
        Ok(answers) => answers,
        Err(Stop::Refused(refusal)) => {
            out.complain(&refusal);
            return EXIT_FAILED;
        }
        Err(Stop::Missing(options)) => {
            out.complain(&missing_sentence(lang, &options));
            return EXIT_USAGE;
        }
    };
    here.with(app, |place| carry_out(app, place, &answers, settings, spoken, out))
}

/// What is said when nobody can be asked and answers are missing.
fn missing_sentence(lang: Lang, options: &[&str]) -> String {
    let options = options.join(", ");
    match lang {
        Lang::En => format!(
            "setup is not attached to a terminal, so nobody can be asked, and there is no answer for: {options}. Give them as options (`tenawa setup --help`). Nothing was changed."
        ),
        Lang::Ko => format!(
            "터미널에 연결되어 있지 않아 물어볼 수 없고, 다음에 대한 답이 없습니다: {options}. 옵션으로 주세요 (`tenawa setup --help`). 아무것도 바꾸지 않았습니다."
        ),
    }
}

/// One thing setup did, and how to undo it.
struct Done {
    what: &'static str,
    did: String,
    undo: Option<String>,
}

/// What setup did, in the order it did it.
struct Report {
    lang: Lang,
    done: Vec<Done>,
    /// Whether a step failed (the others were still carried out).
    failed: bool,
    /// Whether the program file lies inside a `node_modules` folder (`here::in_a_package_folder`).
    in_a_package_folder: bool,
}

impl Report {
    fn add(&mut self, en: &'static str, ko: &'static str, did: String, undo: Option<String>) {
        self.done.push(Done { what: self.lang.pick(en, ko), did, undo });
    }

    fn text(&self) -> String {
        let lang = self.lang;
        let mut text = format!(
            "{}\n",
            lang.pick("What setup did, and how to undo each thing:", "준비 명령이 한 일과 되돌리는 법:")
        );
        for done in &self.done {
            text.push_str(&format!("- {}: {}\n", done.what, done.did));
            if let Some(undo) = &done.undo {
                text.push_str(&format!("    {} {undo}\n", lang.pick("undo:", "되돌리기:")));
            }
        }
        text.push_str(&format!(
            "{} {PROGRAM} uninstall\n",
            lang.pick(
                "To take away everything setup made (the engine and tenawa's own files stay):",
                "준비 명령이 만든 것을 모두 걷어 내려면 (엔진과 tenawa 자료는 남습니다):"
            )
        ));
        if self.in_a_package_folder {
            text.push_str(&format!("{}\n", package_order(lang)));
        }
        text
    }
}

/// The line that says in which order to take tenawa away when the program file lies inside a
/// `node_modules` folder. It says what the path shows (a package manager put it there) and not
/// which one: bun, pnpm and yarn use that folder too, so npm is only the example.
fn package_order(lang: Lang) -> String {
    match lang {
        Lang::En => format!(
            "To take tenawa away later, run `{PROGRAM} uninstall` first, and only then remove the program with the package manager that installed it (with npm: `npm uninstall -g {PROGRAM}`): the program is inside a `node_modules` folder, where a package manager puts what it installs."
        ),
        Lang::Ko => format!(
            "나중에 tenawa 를 지울 때는 `{PROGRAM} uninstall` 을 먼저 실행하고, 그다음에 프로그램을 설치한 패키지 관리자로 프로그램을 지우세요 (npm 이면 `npm uninstall -g {PROGRAM}`). 프로그램이 `node_modules` 폴더 안에 있고, 패키지 관리자는 설치한 것을 그 폴더에 둡니다."
        ),
    }
}

/// Carry out the answers, step by step, and say what was done.
fn carry_out(
    app: &App<'_>,
    place: &Place<'_>,
    answers: &Answers,
    before: &Settings,
    spoken: Spoken,
    out: &mut Out<'_>,
) -> u8 {
    let lang = spoken.lang;
    // The shell is known before anything is changed.
    let shell = match answers.capture.then(|| shell_for(lang, place, answers.shell)).transpose() {
        Ok(shell) => shell,
        Err(problem) => {
            out.complain(&format!(
                "{problem}. {}",
                lang.pick("Nothing was changed.", "아무것도 바꾸지 않았습니다.")
            ));
            return EXIT_USAGE;
        }
    };
    let mut report = Report {
        lang,
        done: Vec::new(),
        failed: false,
        in_a_package_folder: super::here::in_a_package_folder(&place.program),
    };

    // 1. The engine. Without one that works, setup stops here.
    let engine = match ensure_engine(place) {
        Ok(engine) => engine,
        Err(error @ EngineError::TooOld { .. }) => {
            out.complain(&format!(
                "engine_too_old: {} {}",
                said::engine(lang, &error),
                lang.pick(UPGRADE_HINT, "엔진을 `hc update` 로 올리세요.")
            ));
            return EXIT_FAILED;
        }
        // Something is there: installing would put another engine next to
        // it or over it, which is not tenawa's to do.
        Err(error) if error.found().is_some() => {
            let program = error.found().map(|program| program.display().to_string()).unwrap_or_default();
            let error = said::engine(lang, &error);
            out.complain(&match lang {
                Lang::En => format!(
                    "{error} tenawa does not install an engine over a program that is there. Look at it (`{program} --version`); if it is not the engine, put the engine's folder before it on PATH. Then run `tenawa setup` again."
                ),
                Lang::Ko => format!(
                    "{error} tenawa 는 이미 있는 프로그램 위에 엔진을 설치하지 않습니다. 그 프로그램을 확인하세요 (`{program} --version`). 엔진이 아니면 PATH 에서 엔진 폴더를 그 앞에 두세요. 그다음 `tenawa setup` 을 다시 실행하세요."
                ),
            });
            return EXIT_FAILED;
        }
        // The build that was downloaded did not pass a check: it is not
        // installed, and no other way to install it is suggested.
        Err(error) if error.failed_check() => {
            out.complain(&format!(
                "{} {}",
                said::engine(lang, &error),
                lang.pick(
                    "The build did not pass this check, so setup stopped before anything of it was run.",
                    "받은 빌드가 이 확인을 통과하지 못해, 빌드의 어떤 것도 실행하지 않고 준비를 멈췄습니다."
                )
            ));
            return EXIT_FAILED;
        }
        // No engine was found: installing it by hand is the way out.
        Err(error) => {
            out.complain(&format!(
                "{} {} `curl -fsSL {RELEASES_URL}/core/install.sh | sh`, {}",
                said::engine(lang, &error),
                lang.pick("To install the engine yourself:", "엔진을 직접 설치하려면:"),
                lang.pick("then run `tenawa setup` again.", "그다음 `tenawa setup` 을 다시 실행하세요.")
            ));
            return EXIT_FAILED;
        }
    };
    let engine_at = place.shown(&engine.program);
    let mut engine_did = match (engine.installed, lang) {
        (false, Lang::En) => {
            format!("version {} is here ({engine_at}); nothing was installed.", engine.version)
        }
        (false, Lang::Ko) => {
            format!("버전 {} 이 있습니다 ({engine_at}). 설치하지 않았습니다.", engine.version)
        }
        (true, Lang::En) => format!(
            "version {} was installed ({engine_at}); the download was checked against its SHA-256 first.",
            engine.version
        ),
        (true, Lang::Ko) => format!(
            "버전 {} 을 설치했습니다 ({engine_at}). 받은 파일은 먼저 SHA-256 으로 확인했습니다.",
            engine.version
        ),
    };
    engine_did.push_str(signature_said(lang, engine.signature));
    if engine.app_bundle {
        engine_did.push_str(lang.pick(
            " It was installed as the app bundle Herdr Core.app, by the build's own program (`herdr-core --hc-install-bundle`), as the engine's installer does.",
            " 빌드에 들어 있는 프로그램으로 (`herdr-core --hc-install-bundle`) 앱 번들 Herdr Core.app 으로 설치했습니다. 엔진의 설치 프로그램이 하는 것과 같습니다.",
        ));
    }
    // Who starts the engine. An option decides, and is remembered as chosen; a
    // choice made before stays; what setup picked before (from whether the
    // Herdr app is here) is picked again. See `decide_engine_start`. It is
    // known before the engine line is written: what that line says about the
    // folder off the PATH depends on it.
    let (picked_now, herdr) = pick_engine_start(place);
    let decided = decide_engine_start(
        answers.engine_start,
        before.engine_start,
        engine_start_picked(place),
        picked_now,
    );
    let engine_start = decided.start;
    if !engine.on_path {
        let folder = place.shown(engine.folder());
        // Off the PATH, the engine is in the folder setup installs into (it is
        // found on the PATH or there, nowhere else). Only when the service
        // starts the engine (`self`) does it look in that folder itself.
        engine_did.push_str(&match (engine_start, lang) {
            (EngineStart::Own, Lang::En) => format!(
                " {folder} is not on PATH. That does not stop the tenawa service from starting the engine (it looks there itself); it matters only for typing `hc` yourself: add {folder} to the PATH of your login shell for that."
            ),
            (EngineStart::Own, Lang::Ko) => format!(
                " {folder} 가 PATH 에 없습니다. 그래도 tenawa 서비스는 엔진을 켤 수 있습니다(그 폴더를 스스로 찾습니다). PATH 에 넣는 것은 `hc` 를 직접 입력하려는 경우에만 필요합니다: 그러려면 로그인 셸의 PATH 에 {folder} 를 넣으세요."
            ),
            (EngineStart::External, Lang::En) => format!(
                " {folder} is not on PATH. That matters only for typing `hc` yourself: add {folder} to the PATH of your login shell for that."
            ),
            (EngineStart::External, Lang::Ko) => format!(
                " {folder} 가 PATH 에 없습니다. `hc` 를 직접 입력하려는 경우에만 필요합니다: 그러려면 로그인 셸의 PATH 에 {folder} 를 넣으세요."
            ),
        });
    }
    let engine_undo =
        engine.installed.then(|| engine_undo(lang, &place.shown(engine.folder()), engine.app_bundle));
    report.add("Engine", "엔진", engine_did, engine_undo);

    // tenawa's own folders, and what is missing above them, are made before
    // anything is written into them, and remembered as setup's: `uninstall
    // --purge` takes away exactly those again.
    if let Err(error) = create_own_folders(place) {
        out.complain(&match lang {
            Lang::En => format!("tenawa's folders could not be made: {error}"),
            Lang::Ko => format!("tenawa 의 폴더를 만들지 못했습니다: {error}"),
        });
        return EXIT_FAILED;
    }

    // 2. Who starts the engine, and the other choices kept in the settings
    // (decided above, before the engine line, which says what it means).
    let found = match (&herdr, lang) {
        (Some(app), Lang::En) => format!("the Herdr app is here: {}", app.display()),
        (Some(app), Lang::Ko) => format!("Herdr 앱이 있습니다: {}", app.display()),
        (None, Lang::En) => "the Herdr app was not found".to_string(),
        (None, Lang::Ko) => "Herdr 앱을 찾지 못했습니다".to_string(),
    };
    let why = match (decided.picked, decided.changed_from, answers.engine_start, lang) {
        (true, Some(was), _, Lang::En) => format!("picked again, it was `{}` before: {found}", was.as_str()),
        (true, Some(was), _, Lang::Ko) => {
            format!("다시 골랐습니다. 전에는 `{}` 였습니다: {found}", was.as_str())
        }
        (true, None, _, _) => found,
        (false, _, Some(_), _) => lang.pick("as asked", "옵션대로").to_string(),
        (false, _, None, _) => lang.pick("as chosen before", "전에 고른 대로").to_string(),
    };
    let written = update_settings(app, |settings| {
        settings.engine_start = Some(engine_start);
        if answers.role == Role::Main {
            settings.role = Some(Role::Main);
        }
        if let Some(mode) = answers.start_mode {
            settings.start_mode = Some(mode);
        }
        if let Some(agent) = &answers.default_agent {
            settings.default_agent = Some(agent.clone());
        }
        if let Some(language) = answers.language {
            settings.language = Some(language);
        }
    });
    let settings = match written {
        Ok(settings) => settings,
        Err(error) => {
            out.complain(&settings_not_written(lang, &error));
            return EXIT_FAILED;
        }
    };
    // How it came about, so that a later run knows whether to pick again.
    if let Err(error) = remember_engine_start(place, decided.picked.then_some(engine_start)) {
        out.complain(&record_not_written(lang, &error));
        return EXIT_FAILED;
    }
    let meaning = match (engine_start, lang) {
        (EngineStart::Own, Lang::En) => {
            "The tenawa service starts the engine when it is not running, through your login shell. It uses the `hc` that your login shell finds on its PATH; when the login shell finds none, it uses the `hc` or `herdr-core` in ~/.local/bin, where the engine is installed."
        }
        (EngineStart::Own, Lang::Ko) => {
            "엔진이 꺼져 있으면 tenawa 서비스가 로그인 셸을 통해 켭니다. 로그인 셸이 PATH 에서 찾은 `hc` 를 쓰고, 로그인 셸이 찾지 못하면 엔진을 설치하는 폴더 ~/.local/bin 의 `hc` 나 `herdr-core` 를 씁니다."
        }
        (EngineStart::External, Lang::En) => {
            "tenawa never starts the engine; until something else (the Herdr app) starts it, tenawa answers `engine_down`."
        }
        (EngineStart::External, Lang::Ko) => {
            "tenawa 는 엔진을 켜지 않습니다. 다른 것(Herdr 앱)이 켤 때까지 tenawa 는 `engine_down` 으로 답합니다."
        }
    };
    let other = match engine_start {
        EngineStart::Own => EngineStart::External,
        EngineStart::External => EngineStart::Own,
    };
    let mut engine_start_did = format!("{} ({why}). {meaning}", engine_start.as_str());
    // A choice of `self` on a computer with the Herdr app, which starts the
    // engine itself: said plainly, every run.
    if let (EngineStart::Own, false, Some(app)) = (engine_start, decided.picked, &herdr) {
        engine_start_did.push_str(&match lang {
            Lang::En => format!(
                " WARNING: the Herdr app is on this computer ({}) and starts the engine itself, yet `self` was chosen: tenawa will start the engine too, on a computer with the Herdr app. To leave it to the Herdr app: `{PROGRAM} setup --engine-start external`.",
                app.display()
            ),
            Lang::Ko => format!(
                " 주의: 이 컴퓨터에는 엔진을 스스로 켜는 Herdr 앱이 있는데 ({}) `self` 를 골랐습니다. Herdr 앱이 있는 컴퓨터에서 tenawa 도 엔진을 켭니다. Herdr 앱에 맡기려면: `{PROGRAM} setup --engine-start external`.",
                app.display()
            ),
        });
    }
    report.add(
        "Engine start",
        "엔진 켜기",
        engine_start_did,
        Some(format!("{PROGRAM} setup --engine-start {}", other.as_str())),
    );

    // 3. The auto-start entry. Lingering is read before the entry is
    // registered and again after the wait for the service (read only: setup
    // never turns it on or off; the engine's own guide says that the
    // engine turns it on when it starts).
    let (registration, linger_seen) = linger_around(place, || {
        let registered = register(place, &service_entry(place))?;
        // Whether it runs is said only when it is known: a service answers.
        let watched = watch_service(app, &registered, engine_start == EngineStart::Own);
        Ok::<_, AutoStartError>((registered, watched))
    });
    match registration {
        Ok((registered, watched)) => {
            autostart_step(
                &mut report,
                place.platform.os,
                &place.shown(&registered.file),
                // (Each can be run alone: where the first cannot be, the second still removes the file.)
                undo_commands(place, EntryKind::Service).join("; "),
                &registered,
                watched,
                linger_seen,
            );
        }
        Err(error) => {
            report.failed = true;
            let did = format!("{} {}", lang.pick("FAILED:", "실패:"), said::auto_start(lang, &error));
            report.add("Auto-start", "자동 시작", did, None);
        }
    }

    // 4. The role.
    let joined = settings.role == Some(Role::Member);
    let (role_did, role_undo) = match (answers.role, joined) {
        (Role::Main, _) => (
            lang.pick(
                "main: this is the main computer. Other computers join it with `tenawa join <its outside address>`.",
                "main: 이 컴퓨터가 대표 컴퓨터입니다. 다른 컴퓨터는 `tenawa join <이 컴퓨터의 바깥 주소>` 로 합류합니다.",
            )
            .to_string(),
            None,
        ),
        (Role::Member, true) => {
            let main = settings.main_address.as_deref().and_then(shown_main_address);
            (
                match lang {
                    Lang::En => format!(
                        "member: already joined to {}; it was not joined again.",
                        main.unwrap_or("a main computer")
                    ),
                    Lang::Ko => format!(
                        "member: 이미 {} 합류해 있습니다. 다시 합류하지 않았습니다.",
                        main.map_or_else(|| "대표 컴퓨터에".to_string(), |address| format!("{address} 에"))
                    ),
                },
                Some(format!("{PROGRAM} leave")),
            )
        }
        (Role::Member, false) => {
            // Nothing was joined, so there is nothing to undo yet.
            (not_joined_said(lang, &join_command(answers)), None)
        }
    };
    report.add("Role", "역할", role_did, role_undo);

    // 5. Capture.
    let captured = match shell {
        // The line and the setting: both, or neither.
        Some(shell) => line_and_setting_on(app, place, shell, lang).map(|done| {
            // (The way back is the report's own line.)
            let did = on_text(lang, place, &done, false).trim_end().replace('\n', "\n   ");
            (did, Some(format!("{PROGRAM} capture off")))
        }),
        None => {
            // The setting first: whatever happens to the files, capture is off.
            let written = update_settings(app, |settings| settings.capture.enabled = Some(false));
            let off = capture_off(place);
            let did = capture_off_did(lang, off.files.len(), !off.left.is_empty());
            let mut left: Vec<String> =
                off.left.iter().map(|problem| still_there_sentence(lang, place, problem)).collect();
            if let Err(error) = written {
                left.insert(0, format!("{}.", setting_not_off_sentence(lang, &error.to_string())));
            }
            if left.is_empty() {
                Ok((did, Some(format!("{PROGRAM} capture on"))))
            } else {
                Err(format!("{did} {}", left.join(" ")))
            }
        }
    };
    match captured {
        Ok((did, undo)) => report.add("Capture", "붙잡기", did, undo),
        Err(problem) => {
            report.failed = true;
            report.add("Capture", "붙잡기", format!("{} {problem}", lang.pick("FAILED:", "실패:")), None);
        }
    }

    // 6. The start mode.
    let (mode_did, mode_undo) = match settings.start_mode {
        Some(mode) => (mode.as_str().to_string(), None),
        None => (
            lang.pick(
                "not chosen. There is no built-in start mode: until one is chosen, `start_session` has to say `bypass` itself in each call, and `new_project` and `new_branch`, which have no such input, are refused.",
                "고르지 않았습니다. 박혀 있는 시작 모드는 없습니다. 고를 때까지 `start_session` 은 호출마다 `bypass` 를 직접 적어야 하고, 그런 입력이 없는 `new_project` 와 `new_branch` 는 거절됩니다.",
            )
            .to_string(),
            Some(format!("{PROGRAM} setup --start-mode ask|bypass")),
        ),
    };
    report.add("Start mode", "시작 모드", mode_did, mode_undo);

    // The default agent (never asked).
    let choose_agent = Some(format!("{PROGRAM} setup --default-agent <name>"));
    let (agent_did, agent_undo) = match &settings.default_agent {
        Some(name) if AgentSet::load(&app.dirs.config.join(USER_DIR_NAME)).get(name).is_some() => {
            (name.clone(), None)
        }
        // Chosen before, but its definition is gone (a file deleted or broken).
        Some(name) => (
            match lang {
                Lang::En => format!(
                    "{name}, but tenawa knows no agent definition of that name now (`tenawa agents` says why): a call that names no agent fails until it is there again or another default is chosen."
                ),
                Lang::Ko => format!(
                    "{name}. 하지만 지금 tenawa 는 그런 이름의 에이전트 정의를 모릅니다 (`tenawa agents` 가 이유를 보여 줍니다). 다시 생기거나 다른 기본 에이전트를 고를 때까지 에이전트를 정하지 않은 호출은 실패합니다."
                ),
            },
            choose_agent,
        ),
        None => (
            lang.pick(
                "not chosen. Until one is chosen, every call that starts an agent has to name it (`agent`).",
                "고르지 않았습니다. 고를 때까지는 에이전트를 시작하는 호출마다 `agent` 를 직접 적어야 합니다.",
            )
            .to_string(),
            choose_agent,
        ),
    };
    report.add("Default agent", "기본 에이전트", agent_did, agent_undo);

    // 7. The outside address.
    let (address_did, address_undo, address_failed) = address_step(app, place, answers, &settings, lang);
    report.failed |= address_failed;
    // Said only where there is an address (read from the settings the step wrote) and the step did
    // not fail: it is the one to give a chat app.
    let address_did = if !address_failed && has_usable_address(app) {
        format!("{address_did}{}", mcp_address_clause(lang))
    } else {
        address_did
    };
    report.add("Outside address", "바깥 주소", address_did, address_undo);

    // 8. The language (not asked: see `decide_language`).
    report.add("Language", "언어", language_said(lang, spoken.from), None);

    out.write(&report.text());
    // Where to go from here: said with and without a terminal, last on
    // standard output. A run that ended early said what to do already.
    let next = next_step(
        report.failed,
        answers.role,
        settings.role == Some(Role::Member),
        &join_command(answers),
        has_usable_address(app),
    );
    out.write(&next.text(lang));
    if report.failed {
        out.complain(lang.pick(
            "a step failed (marked FAILED above); the others were carried out. Run `tenawa setup` again when it is fixed",
            "실패한 단계가 있습니다 (위에 실패로 표시). 나머지는 마쳤습니다. 고친 뒤 `tenawa setup` 을 다시 실행하세요",
        ));
        return EXIT_FAILED;
    }
    EXIT_OK
}

/// What the address line of the report adds where an address is in force:
/// it is the one a chat app is given as its MCP server address.
fn mcp_address_clause(lang: Lang) -> &'static str {
    lang.pick(
        " This is the address to give a chat app as its MCP server address.",
        " 챗 앱에 MCP 서버 주소로 주는 주소가 이것입니다.",
    )
}

/// What the language line of the report says: the language this run used
/// (it is in the settings now), where it came from, and, for one taken from
/// the environment, how to change it. (Changing it is not undoing it:
/// `uninstall` leaves it as it leaves the other settings.)
fn language_said(lang: Lang, from: LanguageFrom) -> String {
    let word = lang.pick("en", "ko");
    match (from, lang) {
        (LanguageFrom::Option, Lang::En) => format!("{word} (as asked)"),
        (LanguageFrom::Option, Lang::Ko) => format!("{word} (옵션대로)"),
        (LanguageFrom::Settings, Lang::En) => format!("{word} (as chosen before)"),
        (LanguageFrom::Settings, Lang::Ko) => format!("{word} (전에 고른 대로)"),
        (LanguageFrom::Environment, Lang::En) => format!(
            "{word}, taken from the locale this run was started in (`LC_ALL`, `LC_MESSAGES` or `LANG`) and written into the settings; the service, the pages and every later command read it from there. To change it: `{PROGRAM} setup --language en|ko`."
        ),
        (LanguageFrom::Environment, Lang::Ko) => format!(
            "{word}. 이 실행이 시작된 환경의 로케일(`LC_ALL`, `LC_MESSAGES`, `LANG`)에서 가져와 설정에 적었습니다. 서비스와 웹 페이지와 이후의 모든 명령이 설정에서 읽습니다. 바꾸려면: `{PROGRAM} setup --language en|ko`."
        ),
    }
}

/// Where to go after setup.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Next {
    /// `tenawa doctor` says what is left and how to fix it.
    Doctor,
    /// A computer that is to join: the join command, then `tenawa doctor`.
    JoinThenDoctor(String),
    /// A main computer with an outside address: connect a chat app.
    Connect,
}

/// The one `Next:` step of a run that went on to its end, the first that
/// holds: a failed step → `tenawa doctor`; a computer that is to join and
/// has not yet → its join command; one that is joined → `tenawa doctor`;
/// a main computer with an outside address `tenawa status` would show →
/// `tenawa connect`; any other main computer → `tenawa doctor`.
fn next_step(failed: bool, role: Role, joined: bool, join: &str, usable_address: bool) -> Next {
    if failed {
        return Next::Doctor;
    }
    match (role, joined) {
        (Role::Member, false) => Next::JoinThenDoctor(join.to_string()),
        (Role::Member, true) => Next::Doctor,
        (Role::Main, _) if usable_address => Next::Connect,
        (Role::Main, _) => Next::Doctor,
    }
}

impl Next {
    /// The last line of what setup writes.
    fn text(&self, lang: Lang) -> String {
        let label = lang.pick("Next:", "다음:");
        match (self, lang) {
            (Next::Doctor, Lang::En) => {
                format!("{label} `{PROGRAM} doctor` (it says what is left and how to fix it)\n")
            }
            (Next::Doctor, Lang::Ko) => {
                format!("{label} `{PROGRAM} doctor` (남은 일과 고치는 법을 알려 줍니다)\n")
            }
            (Next::Connect, Lang::En) => format!("{label} `{PROGRAM} connect` (connect a chat app)\n"),
            (Next::Connect, Lang::Ko) => format!("{label} `{PROGRAM} connect` (챗 앱을 연결합니다)\n"),
            (Next::JoinThenDoctor(join), Lang::En) => format!(
                "{label} run `{join}` (shown above); after the main computer has approved it, run `{PROGRAM} doctor`\n"
            ),
            (Next::JoinThenDoctor(join), Lang::Ko) => format!(
                "{label} `{join}` 을 실행하세요 (위에 보여 드린 명령입니다). 대표 컴퓨터가 승인한 뒤에 `{PROGRAM} doctor` 를 실행하세요\n"
            ),
        }
    }
}

/// Whether the settings now hold an outside address `tenawa status` would
/// show (a plain address). Read again: the address step wrote it.
fn has_usable_address(app: &App<'_>) -> bool {
    load_settings(&app.dirs.config)
        .ok()
        .and_then(|settings| settings.outside)
        .is_some_and(|outside| crate::remote::address::outside_parts(&outside.address).is_some())
}

/// Who starts the engine, and how that came about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EngineStartDecision {
    start: EngineStart,
    /// Picked by setup from whether the Herdr app is here (`picked_now`),
    /// not chosen by the person.
    picked: bool,
    /// What it was before, when picking again changed it.
    changed_from: Option<EngineStart>,
}

/// Decide who starts the engine. `option` is `--engine-start` of this run,
/// `before` the value in the settings, `picked_before` the value setup
/// picked itself last time (from the setup record), `picked_now` what
/// setup picks today.
///
/// - An option decides, and is chosen.
/// - A value setup picked itself, and still in the settings as it was, is
///   picked again: the Herdr app may have come or gone since.
/// - Any other value stays: one given as an option before, one written
///   into the settings file by hand, one the record knows nothing about.
///   Setup never overrides what it does not know it picked itself.
/// - A computer with no value yet gets one picked.
fn decide_engine_start(
    option: Option<EngineStart>,
    before: Option<EngineStart>,
    picked_before: Option<EngineStart>,
    picked_now: EngineStart,
) -> EngineStartDecision {
    let pick = |changed_from| EngineStartDecision { start: picked_now, picked: true, changed_from };
    match (option, before) {
        (Some(chosen), _) => EngineStartDecision { start: chosen, picked: false, changed_from: None },
        (None, None) => pick(None),
        (None, Some(was)) if picked_before == Some(was) => pick((was != picked_now).then_some(was)),
        (None, Some(kept)) => EngineStartDecision { start: kept, picked: false, changed_from: None },
    }
}

/// What the auto-start step says about the service entry `file`, and
/// whether the step failed. Only what is known is said: an entry that is
/// loaded starts the service at login (and was asked to start it now when
/// this run loaded it), which is not the same as a service that runs (one
/// that ended by itself is still loaded); that it runs is said only when a
/// service `answers`, otherwise how to find out. An agent file of macOS
/// that is in place loads at the next login; a unit of Linux that systemd
/// could not read or enable does not start by itself, which is a failed
/// step, with the commands to run by hand.
fn autostart_said(lang: Lang, file: &str, registered: &Registered, watched: Watched) -> (String, bool) {
    let start = format!("systemctl --user start {}", entry_name(Os::Linux, EntryKind::Service));
    // (That the service manager's program is not there is said in the
    // person's language; what it said itself stays as it came.)
    let why = match &registered.load {
        Load::Loaded => String::new(),
        Load::NotLoaded(why) | Load::NotStarted(why) | Load::NotEnabled(why) => {
            said::loader_problem(lang, why)
        }
    };
    let written = match (registered.wrote, lang) {
        (true, Lang::En) => format!("{file} written."),
        (true, Lang::Ko) => format!("{file} 를 썼습니다."),
        (false, Lang::En) => format!("{file} was already as it should be."),
        (false, Lang::Ko) => format!("{file} 는 이미 그대로입니다."),
    };
    match (&registered.load, lang) {
        (Load::Loaded, lang) => {
            let loaded = match (registered.wrote, lang) {
                (true, Lang::En) => {
                    "It is loaded: the service (`tenawa serve`) starts when you log in, and was asked to start now."
                }
                (false, Lang::En) => "It is loaded: the service (`tenawa serve`) starts when you log in.",
                (true, Lang::Ko) => {
                    "등록이 올라가 있습니다. 서비스(`tenawa serve`)는 로그인하면 켜지고, 지금도 켜도록 맡겼습니다."
                }
                (false, Lang::Ko) => "등록이 올라가 있습니다. 서비스(`tenawa serve`)는 로그인하면 켜집니다.",
            };
            let running = match (watched.answers, watched.waited, lang) {
                (true, _, Lang::En) => "The service is running: it answers.".to_string(),
                (false, None, Lang::En) => "Whether it is running now: `tenawa status`.".to_string(),
                (false, Some(waited), Lang::En) => format!(
                    "The service had not answered after {}. Whether it is running now: `tenawa status`.",
                    seconds_said(lang, waited)
                ),
                (true, _, Lang::Ko) => "서비스가 켜져 있습니다 (응답합니다).".to_string(),
                (false, None, Lang::Ko) => "지금 켜져 있는지는 `tenawa status` 로 확인하세요.".to_string(),
                (false, Some(waited), Lang::Ko) => format!(
                    "서비스가 {}가 지나도 응답하지 않았습니다. 지금 켜져 있는지는 `tenawa status` 로 확인하세요.",
                    seconds_said(lang, waited)
                ),
            };
            // The engine is said only when the service answered and the engine was asked about.
            let engine = match (watched.engine, watched.waited, lang) {
                (EngineSeen::Runs, _, Lang::En) => " The engine is running: it answers.".to_string(),
                (EngineSeen::Runs, _, Lang::Ko) => " 엔진도 켜져 있습니다 (응답합니다).".to_string(),
                (EngineSeen::NotYet, waited, Lang::En) => format!(
                    " The engine was not answering yet{}: `tenawa doctor` shows whether it runs.",
                    waited
                        .map_or_else(String::new, |waited| format!(" after {}", seconds_said(lang, waited)))
                ),
                (EngineSeen::NotYet, waited, Lang::Ko) => format!(
                    " 엔진은 {}아직 응답하지 않았습니다. 켜져 있는지는 `tenawa doctor` 로 확인하세요.",
                    waited.map_or_else(String::new, |waited| format!(
                        "{}가 지나도 ",
                        seconds_said(lang, waited)
                    ))
                ),
                (EngineSeen::NotAsked, _, _) => String::new(),
            };
            (format!("{written} {loaded} {running}{engine}"), false)
        }
        (Load::NotLoaded(_), Lang::En) => {
            (format!("{written} It could not be loaded now ({why}); it loads when you log in next."), false)
        }
        (Load::NotLoaded(_), Lang::Ko) => {
            (format!("{written} 지금은 올리지 못했습니다 ({why}). 다음에 로그인할 때 올라갑니다."), false)
        }
        (Load::NotStarted(_), Lang::En) => (
            format!("{written} It is enabled, but could not be started now ({why}): `{start}` starts it."),
            false,
        ),
        (Load::NotStarted(_), Lang::Ko) => (
            format!(
                "{written} 켜지도록 등록했지만 지금은 시작하지 못했습니다 ({why}). `{start}` 로 시작합니다."
            ),
            false,
        ),
        (Load::NotEnabled(_), Lang::En) => (
            format!(
                "FAILED: {written} systemd could not take it ({why}), so the service does not start by itself. Run `{}`, or run `tenawa setup` again.",
                enable_commands(EntryKind::Service).join(" && ")
            ),
            true,
        ),
        (Load::NotEnabled(_), Lang::Ko) => (
            format!(
                "실패: {written} systemd 가 받아들이지 못해 ({why}) 서비스가 스스로 켜지지 않습니다. `{}` 를 실행하거나 `tenawa setup` 을 다시 실행하세요.",
                enable_commands(EntryKind::Service).join(" && ")
            ),
            true,
        ),
    }
}

/// What the capture step says when capture is switched off: the setting
/// is off, and what became of the capture line (`taken_out`: of how many
/// files it was taken out; `left`: a file may still hold it, which is
/// said after this).
fn capture_off_did(lang: Lang, taken_out: usize, left: bool) -> String {
    match (taken_out, left, lang) {
        (0, false, Lang::En) => "off. No start-up file holds the capture line.".to_string(),
        (0, false, Lang::Ko) => "꺼짐. 붙잡기 줄이 있는 시작 파일이 없습니다.".to_string(),
        // Not "no file holds it": one does, or may, and could not be rewritten.
        (0, true, Lang::En) => "off, as far as the setting goes.".to_string(),
        (0, true, Lang::Ko) => "설정은 꺼짐.".to_string(),
        (files, _, Lang::En) => format!("off. The capture line was taken out of {files} file(s)."),
        (files, _, Lang::Ko) => format!("꺼짐. 붙잡기 줄을 파일 {files} 개에서 뺐습니다."),
    }
}

/// Whether a tenawa service answers on this computer right now: its inside
/// channel takes a request. (Asked once, without waiting.)
fn service_answers(app: &App<'_>) -> bool {
    app.block_on(service_up(app)).unwrap_or(false)
}

async fn service_up(app: &App<'_>) -> bool {
    app.client().request(OP_STATUS, json!({})).await.is_ok()
}

/// The longest setup waits, in all, for the service it has just started to
/// answer and, where the service starts the engine, for the engine to
/// answer. The one limit is shared by both: a service that answers late
/// leaves the engine what is left. It was seen to take from 60 ms (a
/// GitHub runner) to a few seconds (a real Mac) after the entry was loaded
/// for both to run.
const SERVICE_WAIT: Duration = Duration::from_secs(10);

/// The variable that shortens how long setup waits for the service it has
/// just started, in milliseconds (`0`: ask once, without waiting). It
/// exists for the test suite, whose stand-in service managers never start a
/// service. It can only shorten the wait: [`shortened_wait`].
pub const ENV_SERVICE_WAIT_MS: &str = "TENAWA_SETUP_SERVICE_WAIT_MS";

/// `limit`, or the time in milliseconds that `value` (the variable above)
/// says when that is shorter. A value that is not a whole number of
/// milliseconds (garbage, a negative number) is ignored, and so is a longer
/// one: it never makes setup wait longer.
fn shortened_wait(limit: Duration, value: Option<&str>) -> Duration {
    match value.and_then(|value| value.trim().parse::<u64>().ok()) {
        Some(ms) => limit.min(Duration::from_millis(ms)),
        None => limit,
    }
}

/// What setup saw of the engine after it started the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EngineSeen {
    /// It was not asked about: the service does not start it (`external`),
    /// or the service did not answer, or nobody was waited for.
    NotAsked,
    /// It answered.
    Runs,
    /// It did not answer in the time that was waited.
    NotYet,
}

/// What setup saw of the service it started, and for how long it looked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Watched {
    /// A service answered on its inside channel.
    pub answers: bool,
    pub engine: EngineSeen,
    /// `Some`: this run waited for the service, up to this long. `None`:
    /// it asked once, without waiting.
    pub waited: Option<Duration>,
}

impl Watched {
    /// One ask, without waiting.
    fn asked_once(answers: bool) -> Watched {
        Watched { answers, engine: EngineSeen::NotAsked, waited: None }
    }
}

/// The pause between two asks while waiting for `limit`: a twentieth of
/// it, never more than 200 ms and never less than 5 ms.
fn poll_of(limit: Duration) -> Duration {
    (limit / 20).clamp(Duration::from_millis(5), Duration::from_millis(200))
}

/// Look at the service the auto-start step has just loaded. When this run
/// loaded the entry and asked the service to start now, wait (up to the one
/// limit) for it to answer, and, where the service starts the engine
/// (`wants_engine`), for the engine to answer too. An entry that was there
/// before, or one that could not be loaded, is asked once without waiting.
fn watch_service(app: &App<'_>, registered: &Registered, wants_engine: bool) -> Watched {
    if registered.load != Load::Loaded {
        return Watched::asked_once(false);
    }
    if !registered.wrote {
        return Watched::asked_once(service_answers(app));
    }
    let limit = shortened_wait(
        app.process.service_wait.unwrap_or(SERVICE_WAIT),
        app.process.var(ENV_SERVICE_WAIT_MS).as_deref(),
    );
    // No time to wait: ask once, as when nothing is waited for.
    if limit.is_zero() {
        return Watched::asked_once(service_answers(app));
    }
    let waited = app.block_on(wait_for(
        limit,
        wants_engine,
        || service_up(app),
        || async { matches!(engine_now(app).await, EngineState::Running(_)) },
    ));
    waited.unwrap_or(Watched::asked_once(false))
}

/// Ask `service` (and, once it answers and `wants_engine`, `engine`) every
/// [`poll_of`] `limit` until both answer or `limit` is up, whichever is
/// first. One limit for both, counted from the first ask. Every ask is held
/// to what is left of the limit, but never to less than one pause (so that
/// the last ask, made when the limit is up, can still be answered). So the
/// wait lasts the limit at the most plus two pauses: a service ask that
/// starts as the limit is up may take one pause, and an engine ask after
/// it another (10.4 s for a limit of 10 s).
async fn wait_for<S, SF, E, EF>(limit: Duration, wants_engine: bool, mut service: S, mut engine: E) -> Watched
where
    S: FnMut() -> SF,
    SF: Future<Output = bool>,
    E: FnMut() -> EF,
    EF: Future<Output = bool>,
{
    let (poll, start) = (poll_of(limit), tokio::time::Instant::now());
    let (mut answers, mut runs) = (false, false);
    loop {
        let left = |start: tokio::time::Instant| limit.saturating_sub(start.elapsed()).max(poll);
        if !answers {
            answers = tokio::time::timeout(left(start), service()).await.unwrap_or(false);
        }
        if answers && wants_engine && !runs {
            runs = tokio::time::timeout(left(start), engine()).await.unwrap_or(false);
        }
        let done = answers && (!wants_engine || runs);
        let used = start.elapsed();
        if done || used >= limit {
            break;
        }
        tokio::time::sleep(poll.min(limit - used)).await;
    }
    let engine = match (answers && wants_engine, runs) {
        (false, _) => EngineSeen::NotAsked,
        (true, true) => EngineSeen::Runs,
        (true, false) => EngineSeen::NotYet,
    };
    Watched { answers, engine, waited: Some(limit) }
}

/// A time to say to a person: `10 seconds`, `1 second`, `0.3 seconds`.
fn seconds_said(lang: Lang, time: Duration) -> String {
    let seconds = time.as_secs_f64();
    let number = if seconds.fract() == 0.0 { format!("{seconds:.0}") } else { format!("{seconds:.1}") };
    match lang {
        Lang::En if number == "1" => "1 second".to_string(),
        Lang::En => format!("{number} seconds"),
        Lang::Ko => format!("{number}초"),
    }
}

/// What setup saw of lingering (Linux): before it registered the service,
/// and after it waited for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LingerSeen {
    pub before: Linger,
    pub now: Linger,
    /// Off before and on now was written into the setup record (`true`
    /// also where there was nothing to write).
    pub recorded: bool,
}

impl LingerSeen {
    /// Nothing known about lingering. (Only the tests of the Unix build use it.)
    #[cfg(test)]
    #[cfg(unix)]
    fn unknown() -> LingerSeen {
        LingerSeen { before: Linger::Unknown, now: Linger::Unknown, recorded: true }
    }
}

/// Run `registering` (registering the service entry and waiting for the
/// service) between two reads of lingering: one before, one after. When it
/// went well and lingering was off before and is on now, that is written into
/// the setup record, so that `uninstall` can say that it stays on. Setup
/// itself never turns lingering on or off.
fn linger_around<T, E>(
    place: &Place<'_>,
    registering: impl FnOnce() -> Result<T, E>,
) -> (Result<T, E>, LingerSeen) {
    let before = linger(place);
    let result = registering();
    let now = linger(place);
    let recorded = result.is_err()
        || before != Linger::Off
        || now != Linger::On
        || remember_linger_turned_on(place).is_ok();
    (result, LingerSeen { before, now, recorded })
}

/// What the auto-start step says about lingering, from what was seen and
/// nothing else. Off before and on now: that it was turned on while setup
/// ran (the engine's own guide says that it turns lingering on when it
/// starts), and how to turn it off. On now: that it is on. Off now, or no
/// answer (`loginctl` is not there, fails or does not answer): the advice
/// to run `loginctl enable-linger`, as before.
fn linger_said(lang: Lang, seen: LingerSeen) -> String {
    match (seen.before, seen.now) {
        (Linger::Off, Linger::On) => {
            let mut said = lang
                .pick(
                    " Lingering for your account was off and is on now (the engine's own guide says that it turns lingering on when it starts), so your services keep running after you log out. To turn it off: `loginctl disable-linger`.",
                    " 계정의 lingering 이 꺼져 있었는데 지금은 켜져 있습니다 (엔진의 안내서에 엔진이 켜질 때 lingering 을 켠다고 적혀 있습니다). 그래서 로그아웃해도 서비스가 계속 돕니다. 끄려면: `loginctl disable-linger`.",
                )
                .to_string();
            if !seen.recorded {
                said.push_str(lang.pick(
                    " Setup could not write this into its record, so `tenawa uninstall` will not mention it.",
                    " 준비 명령이 이것을 준비 기록에 적지 못해서 `tenawa uninstall` 은 이것을 말하지 않습니다.",
                ));
            }
            said
        }
        (_, Linger::On) => lang
            .pick(
                " Lingering for your account is on, so your services keep running after you log out.",
                " 계정의 lingering 이 켜져 있어서 로그아웃해도 서비스가 계속 돕니다.",
            )
            .to_string(),
        // A user's services stop when the user's last session ends.
        (_, Linger::Off | Linger::Unknown) => lang
            .pick(
                " On a computer nobody stays logged in to, also run `loginctl enable-linger`, or the service stops when you log out.",
                " 로그인해 두지 않는 컴퓨터라면 `loginctl enable-linger` 도 실행하세요. 그러지 않으면 로그아웃할 때 서비스가 꺼집니다.",
            )
            .to_string(),
    }
}

/// Put the auto-start step into the report: what registering the service
/// entry `file` came to, and how to undo it (`undo`). A unit systemd could
/// not take makes the report, and so setup, a failed one. `answers`: a
/// service answers on this computer right now.
fn autostart_step(
    report: &mut Report,
    os: Os,
    file: &str,
    undo: String,
    registered: &Registered,
    watched: Watched,
    linger: LingerSeen,
) {
    let lang = report.lang;
    let (mut did, failed) = autostart_said(lang, file, registered, watched);
    if os == Os::Linux && !failed {
        did.push_str(&linger_said(lang, linger));
    }
    report.failed |= failed;
    report.add("Auto-start", "자동 시작", did, (!failed).then_some(undo));
}

/// What the engine step says about the signature of the build it
/// installed: what was checked, and, where no signature covers what was
/// installed, that the install rests on the SHA-256 alone.
fn signature_said(lang: Lang, signature: Signature) -> &'static str {
    match (signature, lang) {
        (Signature::NotChecked, _) => "",
        (Signature::NoneOnLinux, Lang::En) => {
            " On Linux no signature is checked (the engine's own installer checks none there either): this install rests on the SHA-256 alone."
        }
        (Signature::NoneOnLinux, Lang::Ko) => {
            " 리눅스에서는 서명을 확인하지 않습니다 (엔진의 설치 프로그램도 리눅스에서는 서명을 확인하지 않습니다). 이 설치는 SHA-256 확인에만 기대고 있습니다."
        }
        (Signature::Verified, Lang::En) => {
            " The signature of its app bundle was checked too (codesign), as the engine's own installer does."
        }
        (Signature::Verified, Lang::Ko) => {
            " 앱 번들의 서명도 확인했습니다 (codesign). 엔진의 설치 프로그램이 하는 것과 같습니다."
        }
        (Signature::BundleOnly, Lang::En) => {
            " The build's app bundle passed its signature check (codesign), but what was installed is the plain program beside the bundle (as the engine's own installer does for root), and no signature covers that one: this install rests on the SHA-256 alone."
        }
        (Signature::BundleOnly, Lang::Ko) => {
            " 빌드의 앱 번들은 서명 확인(codesign)을 통과했지만, 설치한 것은 번들 옆의 프로그램 파일이고 (엔진의 설치 프로그램이 root 에게 하는 방식입니다) 그 파일에는 서명이 걸려 있지 않습니다. 이 설치는 SHA-256 확인에만 기대고 있습니다."
        }
        (Signature::NoAppBundle, Lang::En) => {
            " It carries no app bundle, so there was no signature to check (the engine's own installer checks none for such a build either): this install rests on the SHA-256 alone."
        }
        (Signature::NoAppBundle, Lang::Ko) => {
            " 앱 번들이 들어 있지 않아 확인할 서명이 없었습니다 (엔진의 설치 프로그램도 이런 빌드의 서명은 확인하지 않습니다). 이 설치는 SHA-256 확인에만 기대고 있습니다."
        }
    }
}

/// The undo line of an engine this run installed into `folder`: tenawa
/// never removes it, and says what it knows about where it is. For an
/// engine installed as the app bundle that is not everything: the bundle
/// was put in place by the engine's own program.
fn engine_undo(lang: Lang, folder: &str, app_bundle: bool) -> String {
    match (app_bundle, lang) {
        (false, Lang::En) => {
            format!(
                "tenawa never removes the engine; to remove it yourself, delete hc and herdr-core in {folder}"
            )
        }
        (false, Lang::Ko) => {
            format!(
                "tenawa 는 엔진을 지우지 않습니다. 직접 지우려면 {folder} 의 hc 와 herdr-core 를 지우세요"
            )
        }
        (true, Lang::En) => format!(
            "tenawa never removes the engine. It was installed as the app bundle by the engine's own program (`herdr-core --hc-install-bundle`): what tenawa knows is that herdr-core (and hc, where tenawa linked it) is in {folder}. Where that program put the bundle Herdr Core.app, and what else it placed, tenawa does not know: follow the engine's own documentation to remove it"
        ),
        (true, Lang::Ko) => format!(
            "tenawa 는 엔진을 지우지 않습니다. 엔진은 엔진 자신의 프로그램이 (`herdr-core --hc-install-bundle`) 앱 번들로 설치했습니다. tenawa 가 아는 것은 {folder} 에 herdr-core 가 (그리고 tenawa 가 링크를 걸었다면 hc 가) 있다는 것까지입니다. 그 프로그램이 앱 번들 Herdr Core.app 을 어디에 두었는지, 그 밖에 무엇을 두었는지는 tenawa 가 알지 못합니다. 지우려면 엔진의 문서를 따르세요"
        ),
    }
}

/// What the role step says on a computer that is to join and has not yet:
/// the command that joins it (`join`), and what its own `tenawa status`
/// shows until the join is approved. The label and the word for "no role"
/// are the ones `tenawa status` prints in that language.
fn not_joined_said(lang: Lang, join: &str) -> String {
    let no_role = format!("{}: {}", role_label(lang), lang.none());
    match lang {
        Lang::En => format!(
            "member: not joined yet. Joining needs a person at the main computer, so setup does not wait for it. Run: {join}  (it shows a confirmation number; on the main computer run `tenawa approve <number>`) Until the join is approved this computer has no role (`tenawa status` shows `{no_role}`); once it is approved, its role is `member`."
        ),
        Lang::Ko => format!(
            "member: 아직 합류하지 않았습니다. 합류에는 대표 컴퓨터 앞의 사람이 필요하므로 준비 명령은 기다리지 않습니다. 실행하세요: {join}  (확인 번호가 나옵니다. 대표 컴퓨터에서 `tenawa approve <번호>` 를 실행합니다) 합류가 승인될 때까지 이 컴퓨터에는 역할이 없습니다 (`tenawa status` 에 `{no_role}`). 승인되면 역할이 `member` 가 됩니다."
        ),
    }
}

/// The exact command that joins this computer to its main computer.
fn join_command(answers: &Answers) -> String {
    let mut command =
        format!("{PROGRAM} join {}", answers.main_address.as_deref().unwrap_or("<main computer's address>"));
    if let Some(host) = &answers.host {
        command.push_str(&format!(" --host {host}"));
    }
    if let Some(file) = &answers.ca_file {
        command.push_str(&format!(" --ca-file {file}"));
    }
    command
}

/// What is added after "`tailscale` was not found on PATH" on a Mac. Setup does not look whether
/// the Tailscale app is there (it finds programs through PATH only), so the sentence is
/// conditional. Nothing is added for another system or when the missing program is not `tailscale`.
/// Source of what it says about the app's command: https://tailscale.com/kb/1080/cli (read 2026-12-16).
pub(super) fn tailscale_app_hint(lang: Lang, os: Os, tailscale_missing: bool) -> &'static str {
    match (os, tailscale_missing, lang) {
        (Os::MacOs, true, Lang::En) => {
            " If the Tailscale app is installed on this Mac: the app does not put the `tailscale` command on PATH by itself. Its settings have a CLI integration section that installs it (the Standalone variant); with the App Store variant the command is inside the app, and guide/connect.md shows the two-line file that puts it on PATH."
        }
        (Os::MacOs, true, Lang::Ko) => {
            " 이 맥에 Tailscale 앱이 깔려 있다면: 앱은 `tailscale` 명령을 PATH 에 스스로 놓지 않습니다. 앱 설정의 CLI integration 에서 설치하거나(Standalone 판), App Store 판이면 명령이 앱 안에 있으니 guide/connect.ko.md 에 있는 두 줄짜리 파일을 PATH 에 두세요."
        }
        _ => "",
    }
}

/// What `none` and a missing tunnel say about getting an outside address.
pub(super) fn how_to(lang: Lang, port: u16) -> String {
    match lang {
        Lang::En => format!(
            "To get one: install Tailscale and run `{PROGRAM} setup --address tailscale`; or install cloudflared, run `cloudflared tunnel login`, then `{PROGRAM} setup --address cloudflare --cloudflare-hostname <name>`; or make a tunnel of your own that forwards to http://127.0.0.1:{port} and run `{PROGRAM} address set https://<its address>`. Callers on this computer work without it."
        ),
        Lang::Ko => format!(
            "바깥 주소를 만들려면: Tailscale 을 설치하고 `{PROGRAM} setup --address tailscale` 을 실행하거나, cloudflared 를 설치하고 `cloudflared tunnel login` 뒤에 `{PROGRAM} setup --address cloudflare --cloudflare-hostname <이름>` 을 실행하거나, http://127.0.0.1:{port} 로 넘겨 주는 터널을 직접 만들고 `{PROGRAM} address set https://<그 주소>` 를 실행하세요. 이 컴퓨터 안의 호출자는 바깥 주소 없이도 그대로 씁니다."
        ),
    }
}

/// The outside address step: what was done, how to undo it, and whether
/// it failed. With `auto` and neither `tailscale` nor `cloudflared` there,
/// setup says how to get an address and ends well without one. A tool that
/// was asked for by name and is not there, a tool that is there but does
/// not make the address, a tunnel that is made but cannot run, and a
/// tunnel setup turned on that cannot be turned off, are a failed step.
fn address_step(
    app: &App<'_>,
    place: &Place<'_>,
    answers: &Answers,
    settings: &Settings,
    lang: Lang,
) -> (String, Option<String>, bool) {
    let port = settings.remote.port;
    let undo = Some(format!("{PROGRAM} setup --address none"));
    let kept = |outside: &OutsideAddress| {
        let address = shown_outside_address(lang, &outside.address);
        match lang {
            Lang::En => format!("{address} ({}), as before.", maker_word(outside.made_by)),
            Lang::Ko => format!("{address} ({}), 전과 같습니다.", maker_word(outside.made_by)),
        }
    };
    let failed = |problem: String| (format!("{} {problem}", lang.pick("FAILED:", "실패:")), None, true);
    // No tool to make it with. `named`: the tool was asked for by name,
    // which makes this a failed step; with `auto` setup ends well without
    // an address.
    let not_installed = |names: &[&'static str], named: bool| {
        let reasons: Vec<String> =
            names.iter().map(|name| said::no_address(lang, &NoAddress::NotInstalled(name))).collect();
        let reasons = reasons.join("; ");
        let did = match (&settings.outside, lang) {
            // An address made earlier is not thrown away because a tool is
            // not on PATH right now: it stays as it is, and that is said.
            (Some(outside), Lang::En) => format!(
                "{reasons}, so nothing was made and nothing was changed: the outside address stays {} ({}), as it was.",
                shown_outside_address(lang, &outside.address),
                maker_word(outside.made_by)
            ),
            (Some(outside), Lang::Ko) => format!(
                "{reasons}. 아무것도 만들거나 바꾸지 않았습니다. 바깥 주소는 전과 같이 {} ({}) 그대로입니다.",
                shown_outside_address(lang, &outside.address),
                maker_word(outside.made_by)
            ),
            (None, Lang::En) => format!("none was made ({reasons}). {}", how_to(lang, port)),
            (None, Lang::Ko) => format!("만들지 못했습니다 ({reasons}). {}", how_to(lang, port)),
        };
        // A Mac may have the Tailscale app and no `tailscale` command on PATH: said after the reason.
        let did =
            format!("{did}{}", tailscale_app_hint(lang, place.platform.os, names.contains(&"tailscale")));
        if named { failed(did) } else { (did, None, false) }
    };

    let choice = match &answers.address {
        AddressPlan::Keep => {
            return match &settings.outside {
                Some(outside) => (kept(outside), undo, false),
                // "None" was the answer given before.
                None => (
                    lang.pick("none, as chosen before.", "없음. 전에 고른 대로입니다.").to_string(),
                    None,
                    false,
                ),
            };
        }
        AddressPlan::Make(choice) => choice,
    };
    let tool = match choice {
        AddressChoice::None => {
            let was = settings.outside.clone();
            let remarks = match forget_address(app, lang, place, settings) {
                Ok(remarks) => remarks,
                Err(problem) => return failed(problem),
            };
            // The answer of a main computer is kept: a later run that is
            // given none does not ask again. (A computer that joins is
            // never asked.)
            if answers.role == Role::Main
                && let Err(error) = remember_no_address(place)
            {
                return failed(record_not_written(lang, &error));
            }
            let mut did = match (&was, answers.role, lang) {
                (Some(was), _, Lang::En) => {
                    format!("none: {} was taken out of the settings.", shown_outside_address(lang, &was.address))
                }
                (Some(was), _, Lang::Ko) => {
                    format!("없음: {} 를 설정에서 뺐습니다.", shown_outside_address(lang, &was.address))
                }
                // The outside address belongs to the main computer.
                (None, Role::Member, Lang::En) => {
                    "none: a computer that joins a main computer has no outside address of its own; the main computer has it.".to_string()
                }
                (None, Role::Member, Lang::Ko) => {
                    "없음: 대표 컴퓨터에 합류하는 컴퓨터는 자기 바깥 주소를 갖지 않습니다. 바깥 주소는 대표 컴퓨터에 있습니다.".to_string()
                }
                (None, Role::Main, _) => format!("{}. {}", lang.none(), how_to(lang, port)),
            };
            for remark in remarks {
                did.push_str(&format!(" {remark}"));
            }
            return (did, None, false);
        }
        AddressChoice::Manual(address) => {
            let new = OutsideAddress { address: address.clone(), made_by: AddressSource::Manual };
            return match keep_address(app, lang, place, settings, new) {
                Ok(remarks) => {
                    let mut did = match lang {
                        Lang::En => format!(
                            "{address} (written by hand). Your tunnel has to forward to http://127.0.0.1:{port}."
                        ),
                        Lang::Ko => format!(
                            "{address} (직접 적음). 터널이 http://127.0.0.1:{port} 로 넘겨 줘야 합니다."
                        ),
                    };
                    for remark in remarks {
                        did.push_str(&format!(" {remark}"));
                    }
                    (did, undo, false)
                }
                Err(problem) => failed(problem),
            };
        }
        AddressChoice::Tailscale if !has_tailscale(place) => return not_installed(&["tailscale"], true),
        AddressChoice::Tailscale => AddressSource::Tailscale,
        AddressChoice::Cloudflare if !has_cloudflared(place) => {
            return not_installed(&["cloudflared"], true);
        }
        AddressChoice::Cloudflare => AddressSource::Cloudflare,
        AddressChoice::Auto => {
            // An address the person wrote by hand is theirs: it stays.
            if let Some(outside) = settings.outside.as_ref().filter(|o| o.made_by == AddressSource::Manual) {
                return (kept(outside), undo, false);
            }
            if has_tailscale(place) {
                AddressSource::Tailscale
            } else if has_cloudflared(place) {
                AddressSource::Cloudflare
            } else {
                return not_installed(&["tailscale", "cloudflared"], false);
            }
        }
    };

    // What setup turned on for an address of another kind goes first; when
    // it cannot be turned off, nothing changes.
    let mut old = match turn_off_old(lang, place, settings, Some(tool)) {
        Ok(old) => old,
        Err(problem) => return failed(problem),
    };
    if old.gone
        && let Err(error) = update_settings(app, |settings| settings.outside = None)
    {
        return failed(address_not_taken_out(lang, &error));
    }
    let made = match tool {
        AddressSource::Tailscale => {
            // (What it left on because nobody can tell whose it is is said whether the address came out or not.)
            let (made, left_on) = tailscale_on_telling(place, port);
            old.remarks.extend(left_on.map(|left| left_on_sentence(lang, &left)));
            made
        }
        _ => cloudflare_on(place, port, answers.cloudflare_hostname.as_deref(), settings.outside.as_ref()),
    };
    // The tool is there and did not make the address: a failed step.
    let made = match made {
        Ok(made) => made,
        Err(reason) => {
            let mut pointer = busy_pointer(lang, &reason);
            if matches!(reason, NoAddress::TailscaleBusy) {
                // The one more look at the status: which of the three lines
                // for a path are missing, and whether showing them is safe.
                // (Nothing is run but that read-only question; when it cannot
                // be answered, nothing more is said.)
                if let Ok(shared) = shared_443(place, port) {
                    pointer.push_str(&said::shared_lines(lang, &shared));
                }
            }
            let mut problem = not_made_sentence(lang, tool, &reason, &pointer);
            // What happened to the tunnel of before is said all the same.
            for remark in &old.remarks {
                problem.push_str(&format!(" {remark}"));
            }
            return failed(problem);
        }
    };
    // The tunnel is on and recorded as setup's. When its address cannot be
    // kept in the settings, what this run turned on is turned off again
    // right away; when that fails too, the setup record still names it.
    if let Err(error) = update_settings(app, |settings| settings.outside = Some(made.as_setting())) {
        let by_hand = by_hand_text(lang, &off_by_hand(place, &made.as_setting()));
        let again = turn_off_again(place, &made, port);
        return failed(not_kept_sentence(lang, &error.to_string(), made.made_by, again.as_ref(), &by_hand));
    }
    // There is an address now: "none" is no longer the answer that was given.
    forget_no_address(place);
    made_said(lang, port, &made, old.remarks)
}

/// The failed step: no address, and why (`pointer`: what else there is to say). That none was
/// made is claimed only where it is known: not when whether the funnel is on could not be seen.
fn not_made_sentence(lang: Lang, tool: AddressSource, reason: &NoAddress, pointer: &str) -> String {
    let maker = maker_word(tool);
    let unknown = matches!(reason, NoAddress::MayBeOn { .. });
    let reason = said::no_address(lang, reason);
    match (lang, unknown) {
        (Lang::En, false) => format!(
            "{maker} did not make the outside address: {reason}.{pointer} Fix that and run setup again, or give `--address none` to go on without one."
        ),
        (Lang::Ko, false) => format!(
            "{maker} 가 바깥 주소를 만들지 못했습니다: {reason}.{pointer} 고친 뒤 setup 을 다시 실행하거나, 바깥 주소 없이 하려면 `--address none` 을 주세요."
        ),
        (Lang::En, true) => format!(
            "{maker} may or may not have made the outside address: {reason}. Run setup again once Tailscale answers."
        ),
        (Lang::Ko, true) => format!(
            "{maker} 가 바깥 주소를 만들었는지 알 수 없습니다: {reason}. Tailscale 이 답하게 된 뒤 setup 을 다시 실행하세요."
        ),
    }
}

/// What is said when the tunnel is on but its address could not be written
/// to the settings (`error`): what became of the tunnel. `again` is what
/// turning it off again came to (`None`: this run had not turned it on).
fn not_kept_sentence(
    lang: Lang,
    error: &str,
    made_by: AddressSource,
    again: Option<&TurnedOff>,
    by_hand: &str,
) -> String {
    let maker = maker_word(made_by);
    let mut text = format!("{}.", address_not_written(lang, &error));
    text.push_str(&match (again, lang) {
        (None, Lang::En) => format!(" {maker} was not turned on by this run, so it was left as it is."),
        (None, Lang::Ko) => format!(" {maker} 은 이번 실행이 켠 것이 아니어서 그대로 두었습니다."),
        // Its entry is unloaded and only the entry's file is left: it is off.
        (Some(TurnedOff::Failed(why @ OffFailure::EntryFileLeft(_))), Lang::En) => format!(
            " {maker}, which this run had turned on, is off, but could not be taken away completely: the file of its auto-start entry could not be deleted ({}). It stays in the setup record, so that `{PROGRAM} setup --address none` or `{PROGRAM} uninstall` takes it away. To take it away by hand: {by_hand}",
            said::off_failure(lang, why)
        ),
        (Some(TurnedOff::Failed(why @ OffFailure::EntryFileLeft(_))), Lang::Ko) => format!(
            " 이번 실행이 켠 {maker} 은 꺼져 있지만 끝까지 걷어 내지는 못했습니다. 자동 시작 등록의 파일을 지우지 못했습니다 ({}). 준비 기록에 남아 있으므로 `{PROGRAM} setup --address none` 이나 `{PROGRAM} uninstall` 이 걷어 냅니다. 직접 걷어 내려면: {by_hand}",
            said::off_failure(lang, why)
        ),
        // (That it is still on is said only where that is known; otherwise
        // that it may be.)
        (Some(TurnedOff::Failed(why)), Lang::En) => format!(
            " {maker}, which this run had turned on, could not be turned off again ({}): it {}, and stays in the setup record, so that `{PROGRAM} setup --address none` or `{PROGRAM} uninstall` turns it off. To turn it off by hand: {by_hand}",
            said::off_failure(lang, why),
            said::still_on(lang, why)
        ),
        (Some(TurnedOff::Failed(why)), Lang::Ko) => format!(
            " 이번 실행이 켠 {maker} 을 다시 끄지 못했습니다 ({}). {}고 준비 기록에 남아 있으므로 `{PROGRAM} setup --address none` 이나 `{PROGRAM} uninstall` 이 끕니다. 직접 끄려면: {by_hand}",
            said::off_failure(lang, why),
            said::still_on(lang, why)
        ),
        (Some(turned), Lang::En) => {
            let left = match turned {
                TurnedOff::Off { left: Some(left) } => format!(" {}", left_in_account(lang, left)),
                _ => String::new(),
            };
            format!(" {maker}, which this run had turned on, was turned off again.{left}")
        }
        (Some(turned), Lang::Ko) => {
            let left = match turned {
                TurnedOff::Off { left: Some(left) } => format!(" {}", left_in_account(lang, left)),
                _ => String::new(),
            };
            format!(" 이번 실행이 켠 {maker} 을 다시 껐습니다.{left}")
        }
    });
    text
}

/// What the outside address step says once the tunnel is made and its
/// address is in the settings: what was done, how to undo it, and whether
/// the step failed all the same (Linux: systemd could not take the
/// tunnel's unit, so the tunnel does not run). `old_remarks` is what
/// happened to the tunnel of before.
fn made_said(lang: Lang, port: u16, made: &Made, old_remarks: Vec<String>) -> (String, Option<String>, bool) {
    let undo = Some(format!("{PROGRAM} setup --address none"));
    let maker = maker_word(made.made_by);
    // (That the service manager's program is not there is said in the
    // person's language; what it said itself stays as it came.)
    let not_enabled = made.not_enabled.as_ref().map(|why| said::loader_problem(lang, why));
    let mut did = match (&not_enabled, made.setups, made.turned_on, lang) {
        (Some(why), _, _, Lang::En) => format!(
            "FAILED: {} is kept as the outside address and the tunnel's files are in place, but systemd could not take the tunnel's unit ({why}), so the tunnel does not run. Run `{}`, or run `{PROGRAM} setup` again (it takes the unit again). `{PROGRAM} uninstall` takes away what was made.",
            made.address,
            enable_commands(EntryKind::Tunnel).join(" && ")
        ),
        (Some(why), _, _, Lang::Ko) => format!(
            "실패: {} 를 바깥 주소로 적었고 터널의 파일도 자리에 있지만, systemd 가 터널의 유닛을 받아들이지 못해 ({why}) 터널이 돌지 않습니다. `{}` 를 실행하거나 `{PROGRAM} setup` 을 다시 실행하세요 (유닛을 다시 올립니다). 만든 것은 `{PROGRAM} uninstall` 이 걷어 냅니다.",
            made.address,
            enable_commands(EntryKind::Tunnel).join(" && ")
        ),
        (None, true, true, Lang::En) => {
            format!("{} ({maker} turned on, forwarding to http://127.0.0.1:{port}).", made.address)
        }
        (None, true, true, Lang::Ko) => {
            format!("{} ({maker} 을 켰습니다. http://127.0.0.1:{port} 로 넘겨 줍니다).", made.address)
        }
        (None, true, false, Lang::En) => format!("{} ({maker} was already on).", made.address),
        (None, true, false, Lang::Ko) => format!("{} ({maker} 은 이미 켜져 있습니다).", made.address),
        (None, false, _, Lang::En) if made.hand_made_set => format!(
            "{} (the three {maker} lines under that path, each forwarding to tenawa, that setup has no record of turning on: they are used as they are, and setup never turns them off; to turn them off yourself, run each of `{}`).",
            made.address,
            hand_made_off_by_hand(&made.address).join("`, `")
        ),
        (None, false, _, Lang::Ko) if made.hand_made_set => format!(
            "{} (그 경로의 {maker} 줄 셋이 각각 tenawa 로 넘겨 주고 있고, 준비 명령이 켠 것으로 기록돼 있지 않아 그대로 씁니다. 준비 명령은 이것을 끄지 않습니다. 직접 끄려면 `{}` 를 하나씩 실행하세요).",
            made.address,
            hand_made_off_by_hand(&made.address).join("`, `")
        ),
        (None, false, _, Lang::En) => format!(
            "{} (a {maker} that was there before setup and forwards to tenawa: it is used as it is, and tenawa never turns it off).",
            made.address
        ),
        (None, false, _, Lang::Ko) => format!(
            "{} (준비 명령 전부터 있던 {maker} 가 tenawa 로 넘겨 주고 있어 그대로 씁니다. tenawa 는 이것을 끄지 않습니다).",
            made.address
        ),
    };
    for remark in old_remarks {
        did.push_str(&format!(" {remark}"));
    }
    if let Some(why) = &made.not_started {
        let why = said::loader_problem(lang, why);
        did.push_str(&match lang {
            Lang::En => format!(" The tunnel is not running yet ({why})."),
            Lang::Ko => format!(" 터널이 아직 돌고 있지 않습니다 ({why})."),
        });
    }
    (did, undo, made.not_enabled.is_some())
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::super::testing::{process, run_line};
    use super::*;
    use std::io::Cursor;
    use tenawa_setup::LoaderProblem;

    fn resolved(
        options: Options,
        settings: &Settings,
        typed: Option<&str>,
    ) -> (Result<Answers, Stop>, String) {
        resolved_knowing(options, settings, Known::default(), typed)
    }

    fn resolved_knowing(
        options: Options,
        settings: &Settings,
        known: Known,
        typed: Option<&str>,
    ) -> (Result<Answers, Stop>, String) {
        resolved_looking(options, settings, known, typed, Looks::none())
    }

    fn resolved_looking(
        options: Options,
        settings: &Settings,
        known: Known,
        typed: Option<&str>,
        looks: Looks<'_>,
    ) -> (Result<Answers, Stop>, String) {
        let (mut shown, mut err) = (Vec::new(), Vec::new());
        let mut out = Out { out: &mut shown, err: &mut err };
        let answers = match typed {
            Some(typed) => {
                let mut keyboard = Cursor::new(typed.as_bytes().to_vec());
                resolve(options, settings, known, Lang::En, Some(&mut keyboard), &mut out, looks)
            }
            None => resolve(options, settings, known, Lang::En, None, &mut out, looks),
        };
        (answers, String::from_utf8(shown).unwrap())
    }

    fn every_option() -> Options {
        Options {
            role: Some(Role::Main),
            capture: Some(true),
            address: Some(AddressChoice::None),
            ..Options::default()
        }
    }

    #[test]
    fn with_nobody_to_ask_a_missing_answer_stops_setup_and_is_named() {
        let (stopped, shown) = resolved(Options::default(), &Settings::default(), None);
        assert_eq!(stopped, Err(Stop::Missing(vec!["--role", "--capture", "--address"])));
        assert_eq!(shown, "", "nothing is asked when nobody is there");
        // One answer short names that one.
        let short = Options { capture: None, ..every_option() };
        assert_eq!(resolved(short, &Settings::default(), None).0, Err(Stop::Missing(vec!["--capture"])));
        // Cloudflare needs its host name.
        let cloudflare = Options { address: Some(AddressChoice::Cloudflare), ..every_option() };
        assert_eq!(
            resolved(cloudflare, &Settings::default(), None).0,
            Err(Stop::Missing(vec!["--cloudflare-hostname"]))
        );
        let sentence = missing_sentence(Lang::En, &["--role", "--capture"]);
        assert!(
            sentence.contains("--role, --capture") && sentence.contains("Nothing was changed"),
            "{sentence}"
        );
        assert!(missing_sentence(Lang::Ko, &["--role"]).contains("--role"));
    }

    #[test]
    fn options_alone_answer_every_question() {
        let (answers, shown) = resolved(every_option(), &Settings::default(), None);
        let answers = answers.unwrap();
        assert_eq!(shown, "");
        assert_eq!((answers.role, answers.capture), (Role::Main, true));
        assert_eq!(answers.address, AddressPlan::Make(AddressChoice::None));
        // The start mode has no default, and the language is not required.
        assert_eq!((answers.start_mode, answers.language, answers.engine_start), (None, None, None));
    }

    #[test]
    fn what_the_settings_hold_answers_for_a_missing_option() {
        let chosen = Settings {
            role: Some(Role::Main),
            capture: tenawa_store::CaptureSettings { enabled: Some(false), ..Default::default() },
            outside: Some(OutsideAddress {
                address: "https://me.example".to_string(),
                made_by: AddressSource::Manual,
            }),
            ..Settings::default()
        };
        let answers = resolved(Options::default(), &chosen, None).0.unwrap();
        assert_eq!((answers.role, answers.capture), (Role::Main, false));
        assert_eq!(answers.address, AddressPlan::Keep);
        // An option wins over the settings.
        let answers =
            resolved(Options { capture: Some(true), ..Options::default() }, &chosen, None).0.unwrap();
        assert!(answers.capture);
    }

    #[test]
    fn a_person_at_a_terminal_is_asked_what_no_option_says_in_this_order() {
        // The role, the outside address, capture, the start mode: the numbers and letters.
        let typed = "1\nauto\noff\n2\n";
        let (answers, shown) = resolved(Options::default(), &Settings::default(), Some(typed));
        let answers = answers.unwrap();
        assert_eq!((answers.role, answers.capture), (Role::Main, false));
        assert_eq!(answers.start_mode, Some(StartMode::Bypass));
        assert_eq!(answers.address, AddressPlan::Make(AddressChoice::Auto));
        // Each question once, in the order of the plan, and the language never.
        let questions = [
            "Is this the first computer you use tenawa on?",
            "Set up the MCP address that chat apps (ChatGPT, Claude, Grok) are given?",
            "Open new terminal windows as sessions tenawa can see?",
            "When a chat app asks tenawa to start an agent",
        ];
        let at: Vec<usize> = questions.iter().map(|question| shown.find(question).expect(question)).collect();
        assert!(at.windows(2).all(|pair| pair[0] < pair[1]), "{at:?} in:\n{shown}");
        for question in questions {
            assert_eq!(shown.matches(question).count(), 1, "`{question}` in:\n{shown}");
        }
        assert!(!shown.contains("Language") && !shown.contains("언어"), "{shown}");
        // The start mode by its number or by its older word.
        assert_eq!(
            [
                start_mode_answer("1"),
                start_mode_answer("2"),
                start_mode_answer("bypass"),
                start_mode_answer("")
            ],
            [Some(StartMode::Ask), Some(StartMode::Bypass), Some(StartMode::Bypass), None]
        );
        // The older words are still taken; `n` of the outside address is `none`; `2` is a joining computer.
        let (answers, _) = resolved(Options::default(), &Settings::default(), Some("main\nnone\non\nask\n"));
        let answers = answers.unwrap();
        assert_eq!(
            (answers.role, answers.capture, answers.start_mode),
            (Role::Main, true, Some(StartMode::Ask))
        );
        assert_eq!(answers.address, AddressPlan::Make(AddressChoice::None));
        let (answers, _) = resolved(Options::default(), &Settings::default(), Some("n\n"));
        assert!(answers.is_err());
        let (answers, shown) = resolved(Options::default(), &Settings::default(), Some("2\n\nn\n\n"));
        let answers = answers.unwrap();
        assert_eq!(
            (answers.role, answers.address.clone()),
            (Role::Member, AddressPlan::Make(AddressChoice::None))
        );
        assert!(
            !shown.contains("MCP address that chat apps"),
            "a joining computer is not asked for an address: {shown}"
        );
        // An option is not asked again; an answer that is none is asked again. (What an empty
        // line at the start mode leaves is pinned by the tests of the command, onboarding.rs.)
        let (answers, shown) = resolved(every_option(), &Settings::default(), Some("perhaps\n1\n"));
        assert_eq!(answers.unwrap().start_mode, Some(StartMode::Ask));
        assert!(!shown.contains("first computer") && !shown.contains("Open new terminal"), "{shown}");
        assert_eq!(shown.matches("When a chat app asks tenawa").count(), 2, "{shown}");
        // The input ends: what is still open is missing.
        let (stopped, _) = resolved(Options::default(), &Settings::default(), Some("1\n"));
        assert!(matches!(stopped, Err(Stop::Missing(_))), "{stopped:?}");
    }

    /// A look at port 443 that notes the port it was asked about.
    fn counting(
        calls: &std::cell::RefCell<Vec<u16>>,
        said: Result<bool, String>,
    ) -> impl Fn(u16) -> Result<bool, String> + '_ {
        move |port| {
            calls.borrow_mut().push(port);
            said.clone()
        }
    }

    fn knowing_tailscale() -> Known {
        Known { tailscale: true, ..Known::default() }
    }

    #[test]
    fn the_look_at_port_443_is_made_only_for_a_role_that_is_main() {
        // The role was not answered (three answers that are none, then the input goes on): the
        // address question is still asked, and nothing is looked at for a computer whose role
        // is not known to be main.
        let calls = std::cell::RefCell::new(Vec::new());
        let look = counting(&calls, Ok(true));
        let looks = Looks { intro: None, port_443: &look };
        let (stopped, shown) = resolved_looking(
            Options::default(),
            &Settings::default(),
            knowing_tailscale(),
            Some("x\nx\nx\nauto\n"),
            looks,
        );
        assert!(matches!(stopped, Err(Stop::Missing(_))), "{stopped:?}");
        assert!(shown.contains("MCP address that chat apps"), "{shown}");
        assert_eq!(*calls.borrow(), Vec::<u16>::new(), "{shown}");
        // A role that is main: one look, for the port of the service, before the question.
        let looks = Looks { intro: None, port_443: &look };
        let (answers, shown) = resolved_looking(
            every_option_but_address(),
            &Settings::default(),
            knowing_tailscale(),
            Some("none\n"),
            looks,
        );
        assert_eq!(answers.unwrap().address, AddressPlan::Make(AddressChoice::None));
        assert_eq!(*calls.borrow(), [8362], "{shown}");
    }

    fn every_option_but_address() -> Options {
        Options { address: None, ..every_option() }
    }

    #[test]
    fn the_look_at_port_443_is_not_made_when_the_service_has_no_fixed_port() {
        let calls = std::cell::RefCell::new(Vec::new());
        let look = counting(&calls, Ok(true));
        let looks = Looks { intro: None, port_443: &look };
        let mut settings = Settings::default();
        settings.remote.port = 0;
        let (answers, shown) = resolved_looking(
            every_option_but_address(),
            &settings,
            knowing_tailscale(),
            Some("none\n"),
            looks,
        );
        assert!(answers.is_ok());
        assert_eq!(*calls.borrow(), Vec::<u16>::new(), "{shown}");
        assert!(!shown.contains("port 443"), "{shown}");
    }

    /// (The English lines are pinned by the tests of the command, onboarding.rs.)
    #[test]
    fn what_the_look_at_port_443_came_to_is_said_in_korean_too() {
        let said = port_443_line(Lang::Ko, &Ok(true)).unwrap();
        assert!(said.starts_with("! Tailscale 의 443 포트는 이미 다른 것을 내보내고 있습니다."), "{said}");
        assert!(
            said.contains("guide/connect.ko.md 의 「443 을 다른 서비스가 이미 쓸 때, 경로 아래의 주소」"),
            "{said}"
        );
        assert_eq!(
            port_443_line(Lang::Ko, &Err("stopped".to_string())).as_deref(),
            Some("· Tailscale 이 내보내는 것을 읽지 못했습니다\n")
        );
    }

    #[test]
    fn what_setup_found_and_will_do_is_shown_once_before_the_first_question_and_only_to_a_person() {
        let intro = || Looks { intro: Some("FOUND\n".to_string()), ..Looks::none() };
        // A person is asked: it comes first, once.
        let (_, shown) = resolved_looking(
            Options::default(),
            &Settings::default(),
            Known::default(),
            Some("1\nn\nn\n\n"),
            intro(),
        );
        assert!(shown.starts_with("FOUND\nIs this the first computer"), "{shown}");
        assert_eq!(shown.matches("FOUND").count(), 1, "{shown}");
        // Nobody is asked: it is not shown.
        let (_, shown) =
            resolved_looking(Options::default(), &Settings::default(), Known::default(), None, intro());
        assert_eq!(shown, "");
        // Every question answered by an option: no question, no blocks.
        let (_, shown) = resolved_looking(
            Options { start_mode: Some(StartMode::Ask), ..every_option() },
            &Settings::default(),
            Known::default(),
            Some(""),
            intro(),
        );
        assert_eq!(shown, "");
    }

    /// (The English questions are pinned by the tests of the command, onboarding.rs.)
    #[test]
    fn the_questions_are_in_korean_too_with_the_same_choices() {
        let role = role_question(Lang::Ko);
        assert!(role.starts_with("tenawa 를 쓰는 첫 번째 컴퓨터입니까?\n  1) 네, 첫 번째입니다: 이 컴퓨터가 대표 컴퓨터가 되고 바깥 주소를 가집니다\n  2) 아니요, 대표 컴퓨터가 이미 있습니다: 이 컴퓨터는 거기에 합류합니다\n"), "{role}");
        assert!(role.ends_with("`main`, `member` 도 됩니다):"), "{role}");
        let address = address_question(Lang::Ko);
        assert!(address.starts_with("챗 앱(ChatGPT·Claude·Grok)에 등록할 MCP 주소를 만들까요?\n인터넷에서 이 컴퓨터의 tenawa 에 닿는 주소(바깥 주소)입니다. 그 주소에 닿는 누구나 연결을 요청할 수 있지만, 내가 승인하지 않은 요청은 거절됩니다.\n  y) 네: 이 컴퓨터에 Tailscale 이나 Cloudflare 가 있으면 그것으로 만듭니다\n  n) 아니요: 바깥 주소를 두지 않습니다\n"), "{address}");
        assert!(
            address.contains("`auto`, `tailscale`, `cloudflare`, `none` 과 https:// 주소도 됩니다"),
            "{address}"
        );
        assert_eq!(
            capture_question(Lang::Ko),
            "새 터미널 창을 tenawa 가 볼 수 있는 세션으로 열까요? (셸 시작 파일에 한 줄을 더합니다) [y/n]"
        );
        let mode = start_mode_question(Lang::Ko, None);
        assert!(mode.starts_with("챗 앱이 tenawa 에게 에이전트를 시작해 달라고 할 때 (Enter: 나중에 정하기):\n  1) 사람이 직접 시작하는 것과 같게 시작합니다: 에이전트 자신의 설정대로 권한을 묻습니다 (ask)\n  2) 에이전트 자신의 「권한을 묻지 않는」 옵션이 있으면 그것을 붙여 시작합니다 (bypass)\n"), "{mode}");
        assert!(start_mode_question(Lang::Ko, Some(StartMode::Ask)).contains("(Enter: ask 그대로 두기):"));
    }

    /// (The English blocks are pinned by the tests of the command, onboarding.rs.)
    #[test]
    fn the_blocks_say_what_was_found_and_what_will_be_done_in_korean_too() {
        let tailscale = Known { tailscale: true, ..Known::default() };
        let ko = intro_text(Lang::Ko, None, "~/.local/bin", tailscale);
        assert!(ko.starts_with("tenawa 준비 — 먼저 이 컴퓨터를 살폈습니다\n"), "{ko}");
        for line in [
            "  · 엔진: 프로그램을 찾지 못했습니다\n",
            "  ✔ tailscale: PATH 에서 찾았습니다\n",
            "  · cloudflared: PATH 에서 찾지 못했습니다\n",
            "이렇게 하겠습니다 (되돌리는 법은 끝에 보여 드립니다):\n",
            "  - tenawa 서비스가 로그인하면 스스로 켜지도록 등록합니다\n",
        ] {
            assert!(ko.contains(line), "`{line}` missing from:\n{ko}");
        }
        assert!(
            ko.contains(&format!(
                "  - 시험한 엔진 빌드 (버전 {TESTED_VERSION}) 를 내려받아 ~/.local/bin 에 둡니다."
            )),
            "{ko}"
        );
        let found = intro_text(Lang::Ko, Some("~/.local/bin/hc"), "~/.local/bin", tailscale);
        assert!(
            found.contains(
                "  ✔ 엔진: 프로그램을 찾았습니다 (~/.local/bin/hc). 버전은 답을 받은 뒤에 물어봅니다\n"
            ),
            "{found}"
        );
    }

    #[test]
    fn the_language_part_of_a_locale_decides_and_the_first_variable_that_is_set_counts() {
        let only = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| pairs.iter().find(|(key, _)| *key == name).map(|(_, value)| value.to_string())
        };
        for (pairs, wanted) in [
            (&[("LANG", "ko_KR.UTF-8")][..], Language::Ko),
            (&[("LANG", "KO_kr")], Language::Ko),
            (&[("LANG", "ko")], Language::Ko),
            (&[("LANG", "ko@euro")], Language::Ko),
            (&[("LANG", "ko-KR")], Language::Ko),
            // Each of the four marks ends the language part where it is the only one there.
            (&[("LANG", "ko.UTF-8")], Language::Ko),
            (&[("LANG", "kok.UTF-8")], Language::En),
            // An empty variable counts as not set, whatever the lookup says (the
            // lookup of the program, `Process::var`, drops it too: this rule is the
            // function's own, and only this case can tell it).
            (&[("LC_ALL", ""), ("LANG", "ko_KR")], Language::Ko),
            (&[("LC_ALL", "en_US"), ("LC_MESSAGES", ""), ("LANG", "ko_KR")], Language::En),
            (&[("LC_MESSAGES", ""), ("LANG", "ko_KR")], Language::Ko),
            (&[("LC_ALL", "ko_KR"), ("LC_MESSAGES", "en_US"), ("LANG", "en_US")], Language::Ko),
            (&[("LC_ALL", "en_US"), ("LC_MESSAGES", "ko_KR"), ("LANG", "ko_KR")], Language::En),
            (&[("LC_MESSAGES", "ko_KR"), ("LANG", "en_US")], Language::Ko),
            (&[("LC_MESSAGES", "en_US"), ("LANG", "ko_KR")], Language::En),
            (&[("LC_ALL", "C"), ("LANG", "ko_KR")], Language::En),
            (&[("LANG", "kok_IN.UTF-8")], Language::En),
            (&[("LANG", "C")], Language::En),
            (&[("LANG", "POSIX")], Language::En),
            (&[("LANG", "")], Language::En),
            (&[], Language::En),
        ] {
            assert_eq!(locale_language(&only(pairs)), wanted, "{pairs:?}");
        }
    }

    #[test]
    fn the_pointer_to_the_guide_is_for_the_busy_reason_alone_every_other_reason_gets_none() {
        use tenawa_setup::OffAgain;
        // Every reason the tunnels can give but the busy one (a new reason has to be named
        // in this match, which has no wildcard, and so in the list below).
        let others = [
            NoAddress::NotInstalled("tailscale"),
            NoAddress::PortNotFixed,
            NoAddress::TailscaleNotReady("stopped".to_string()),
            NoAddress::TailscaleNotRunning("Stopped".to_string()),
            NoAddress::MayBeOn { command: None, status: "no".to_string(), by_hand: "tailscale".to_string() },
            NoAddress::TailscaleRefused("no".to_string()),
            NoAddress::CloudflareNeedsHostname,
            NoAddress::NotAHostName("x".to_string()),
            NoAddress::CloudflareNotReady("not logged in".to_string()),
            NoAddress::CloudflareRefused("no".to_string()),
            NoAddress::CloudflareElsewhere("id".to_string()),
            NoAddress::Files("no".to_string()),
            NoAddress::Unusable("x".to_string()),
            NoAddress::AfterTurnedOn { reason: Box::new(NoAddress::TailscaleBusy), funnel: OffAgain::Off },
            NoAddress::RecordUnreadable(tenawa_setup::Unreadable::because("Permission denied")),
            NoAddress::OldFunnel {
                problem: tenawa_setup::OffFailure::NotTurnedOff("no".to_string()),
                by_hand: "tailscale funnel --https=443 off".to_string(),
            },
        ];
        for reason in &others {
            match reason {
                NoAddress::TailscaleBusy => unreachable!("the busy reason is not in the list"),
                NoAddress::NotInstalled(_)
                | NoAddress::PortNotFixed
                | NoAddress::TailscaleNotReady(_)
                | NoAddress::TailscaleNotRunning(_)
                | NoAddress::MayBeOn { .. }
                | NoAddress::TailscaleRefused(_)
                | NoAddress::CloudflareNeedsHostname
                | NoAddress::NotAHostName(_)
                | NoAddress::CloudflareNotReady(_)
                | NoAddress::CloudflareRefused(_)
                | NoAddress::CloudflareElsewhere(_)
                | NoAddress::Files(_)
                | NoAddress::Unusable(_)
                | NoAddress::RecordUnreadable(_)
                | NoAddress::OldFunnel { .. }
                | NoAddress::AfterTurnedOn { .. } => {}
            }
            for lang in [Lang::En, Lang::Ko] {
                assert_eq!(busy_pointer(lang, reason), "", "{reason:?}");
            }
        }
    }

    /// The sentence setup says when it cannot tell where the tenawa program is, in the
    /// language it decided for its run (a process that says no program file stands in).
    fn program_sentence(locale: &str, settings_language: Option<&str>) -> String {
        let root = std::env::temp_dir().join(format!("tenawa-setup-words-{}-{locale}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let config = root.join("config");
        std::fs::create_dir_all(&config).unwrap();
        if let Some(language) = settings_language {
            std::fs::write(config.join(tenawa_store::SETTINGS_FILE), format!("language = \"{language}\"\n"))
                .unwrap();
        }
        let mut process = process(&[
            "setup",
            "--role",
            "main",
            "--capture",
            "off",
            "--address",
            "none",
            "--engine-start",
            "external",
            "--start-mode",
            "ask",
        ]);
        // No program file, said here and not left to a default: setup stops at that sentence,
        // before any step that runs or downloads anything could be reached.
        process.program = None;
        process.env = vec![
            ("HOME".to_string(), root.display().to_string()),
            ("TENAWA_CONFIG_DIR".to_string(), config.display().to_string()),
            ("TENAWA_DATA_DIR".to_string(), root.join("data").display().to_string()),
            ("LANG".to_string(), locale.to_string()),
        ];
        let (_, out, err) = run_line(&process);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(out, "");
        err
    }

    #[test]
    fn a_program_file_that_cannot_be_told_is_said_in_the_language_setup_decided_and_in_that_one_alone() {
        assert_eq!(program_sentence("ko", None), "tenawa: tenawa 프로그램 파일의 위치를 알 수 없습니다\n");
        assert_eq!(
            program_sentence("en_US.UTF-8", None),
            "tenawa: cannot tell where the tenawa program file is\n"
        );
        // The language of the settings wins over the locale, for this sentence too.
        assert_eq!(
            program_sentence("en_US.UTF-8", Some("ko")),
            "tenawa: tenawa 프로그램 파일의 위치를 알 수 없습니다\n"
        );
    }

    #[test]
    fn the_order_to_take_tenawa_away_in_is_said_only_for_a_program_in_a_package_folder_in_both_languages() {
        let report = |lang: Lang, in_a_package_folder: bool| Report {
            lang,
            done: Vec::new(),
            failed: false,
            in_a_package_folder,
        };
        for (lang, line) in [
            (
                Lang::En,
                "To take tenawa away later, run `tenawa uninstall` first, and only then remove the program with the package manager that installed it (with npm: `npm uninstall -g tenawa`): the program is inside a `node_modules` folder, where a package manager puts what it installs.",
            ),
            (
                Lang::Ko,
                "나중에 tenawa 를 지울 때는 `tenawa uninstall` 을 먼저 실행하고, 그다음에 프로그램을 설치한 패키지 관리자로 프로그램을 지우세요 (npm 이면 `npm uninstall -g tenawa`). 프로그램이 `node_modules` 폴더 안에 있고, 패키지 관리자는 설치한 것을 그 폴더에 둡니다.",
            ),
        ] {
            let with = report(lang, true).text();
            let without = report(lang, false).text();
            assert_eq!(with, format!("{without}{line}\n"), "{lang:?}");
            assert!(!without.contains("node_modules"), "{without}");
        }
    }

    /// (What the next step is, and its English line, are pinned by the tests of the command.)
    #[test]
    fn the_next_step_is_one_line_in_korean_too() {
        let join = "tenawa join https://main.example";
        for next in [Next::Doctor, Next::Connect, Next::JoinThenDoctor(join.to_string())] {
            let text = next.text(Lang::Ko);
            assert!(text.starts_with("다음: `tenawa ") && text.ends_with('\n'), "{text}");
            assert_eq!(text.matches('\n').count(), 1, "one line: {text}");
        }
        assert!(
            Next::JoinThenDoctor(join.to_string())
                .text(Lang::Ko)
                .contains(&format!("`{join}` 을 실행하세요"))
        );
    }

    #[test]
    fn a_computer_that_joins_has_no_outside_address() {
        let member = Options { role: Some(Role::Member), address: None, ..every_option() };
        let answers = resolved(member.clone(), &Settings::default(), None).0.unwrap();
        assert_eq!(answers.address, AddressPlan::Make(AddressChoice::None), "not asked for, and none");
        for asked in
            [AddressChoice::Auto, AddressChoice::Tailscale, AddressChoice::Manual("https://x.example".into())]
        {
            let stopped =
                resolved(Options { address: Some(asked), ..member.clone() }, &Settings::default(), None).0;
            assert!(
                matches!(&stopped, Err(Stop::Refused(why)) if why.starts_with("unsupported:") && why.contains("--address none")),
                "{stopped:?}"
            );
        }
        // One that is joined already cannot be made a main computer by setup.
        let joined = Settings {
            role: Some(Role::Member),
            main_address: Some("https://main.example".to_string()),
            ..Settings::default()
        };
        let stopped = resolved(every_option(), &joined, None).0;
        assert!(
            matches!(&stopped, Err(Stop::Refused(why)) if why.contains("https://main.example") && why.contains("tenawa leave")),
            "{stopped:?}"
        );
        // Asked for nothing, it stays what it is.
        let answers =
            resolved(Options { capture: Some(false), ..Options::default() }, &joined, None).0.unwrap();
        assert_eq!(answers.role, Role::Member);
    }

    #[test]
    fn the_address_option_takes_its_words_or_an_address() {
        assert_eq!(AddressChoice::parse("auto"), Ok(AddressChoice::Auto));
        assert_eq!(AddressChoice::parse(" tailscale "), Ok(AddressChoice::Tailscale));
        assert_eq!(AddressChoice::parse("cloudflare"), Ok(AddressChoice::Cloudflare));
        assert_eq!(AddressChoice::parse("none"), Ok(AddressChoice::None));
        assert_eq!(
            AddressChoice::parse("https://Me.Example/"),
            Ok(AddressChoice::Manual("https://me.example".to_string()))
        );
    }

    #[test]
    fn the_main_address_for_the_join_must_be_encrypted_too() {
        let (code, out, err) =
            run_line(&process(&["setup", "--role", "member", "--main-address", "http://main.example"]));
        assert_eq!((code, out.as_str()), (EXIT_FAILED, ""));
        assert!(err.contains("invalid_input") && err.contains("https://"), "{err}");
        let (code, _, err) = run_line(&process(&["setup", "--role", "member", "--host", "two words"]));
        assert_eq!(code, EXIT_FAILED);
        assert!(err.contains("invalid_input"), "{err}");
    }

    #[test]
    fn the_auto_start_step_says_only_what_is_true() {
        let said = |load: Load| {
            let registered = Registered { file: "/h/entry".into(), wrote: true, load };
            autostart_said(Lang::En, "~/entry", &registered, Watched::asked_once(false))
        };
        let told = |words: &str| LoaderProblem::Said(words.to_string());
        // macOS: an agent file in place loads at the next login.
        let (text, failed) = said(Load::NotLoaded(told("launchctl said no")));
        assert!(!failed && text.contains("it loads when you log in next"), "{text}");
        // Linux, enabled but not started: no word about the next login, the command that starts it.
        let (text, failed) = said(Load::NotStarted(told("Job failed")));
        assert!(!failed && !text.contains("log in"), "{text}");
        assert!(text.contains("`systemctl --user start tenawa.service`"), "{text}");
        // Linux, systemd could not take the unit: a failed step, with what to run by hand.
        let (text, failed) = said(Load::NotEnabled(told("Failed to connect to bus")));
        assert!(failed && text.starts_with("FAILED:") && !text.contains("log in"), "{text}");
        assert!(
            text.contains("`systemctl --user daemon-reload && systemctl --user enable --now tenawa.service`"),
            "{text}"
        );
        assert!(!said(Load::Loaded).1);
    }

    #[test]
    fn a_service_manager_that_is_not_there_is_said_in_the_persons_language() {
        let said = |lang: Lang, load: Load| {
            let registered = Registered { file: "/h/entry".into(), wrote: true, load };
            autostart_said(lang, "~/entry", &registered, Watched::asked_once(false)).0
        };
        let (launchctl, systemctl) =
            (LoaderProblem::NotFound("launchctl"), LoaderProblem::NotFound("systemctl"));
        assert_eq!(
            said(Lang::En, Load::NotLoaded(launchctl.clone())),
            "~/entry written. It could not be loaded now (`launchctl` was not found on PATH); it loads when you log in next."
        );
        assert_eq!(
            said(Lang::Ko, Load::NotLoaded(launchctl.clone())),
            "~/entry 를 썼습니다. 지금은 올리지 못했습니다 (PATH 에서 `launchctl` 을 찾지 못했습니다). 다음에 로그인할 때 올라갑니다."
        );
        for load in [Load::NotStarted(systemctl.clone()), Load::NotEnabled(systemctl.clone())] {
            let korean = said(Lang::Ko, load.clone());
            assert!(korean.contains("(PATH 에서 `systemctl` 을 찾지 못했습니다)"), "{korean}");
            assert!(!korean.contains("was not found"), "{korean}");
            let english = said(Lang::En, load);
            assert!(english.contains("(`systemctl` was not found on PATH)"), "{english}");
        }
        // What the program said itself stays as it came, in either language.
        let refused = Load::NotLoaded(LoaderProblem::Said("Bootstrap failed: 5".to_string()));
        assert!(said(Lang::Ko, refused).contains("지금은 올리지 못했습니다 (Bootstrap failed: 5)."));

        // The same for the tunnel's entry.
        let tunnel = |not_started: Option<LoaderProblem>, not_enabled: Option<LoaderProblem>| Made {
            address: "https://t.example.com".to_string(),
            made_by: AddressSource::Cloudflare,
            turned_on: true,
            setups: true,
            not_started,
            not_enabled,
            hand_made_set: false,
        };
        let not_started = tunnel(Some(launchctl), None);
        assert!(
            made_said(Lang::Ko, 8362, &not_started, Vec::new())
                .0
                .ends_with(" 터널이 아직 돌고 있지 않습니다 (PATH 에서 `launchctl` 을 찾지 못했습니다)."),
        );
        assert!(
            made_said(Lang::En, 8362, &not_started, Vec::new())
                .0
                .ends_with(" The tunnel is not running yet (`launchctl` was not found on PATH)."),
        );
        let not_enabled = tunnel(None, Some(systemctl));
        let korean = made_said(Lang::Ko, 8362, &not_enabled, Vec::new()).0;
        assert!(
            korean.contains(
                "systemd 가 터널의 유닛을 받아들이지 못해 (PATH 에서 `systemctl` 을 찾지 못했습니다)"
            ),
            "{korean}"
        );
        let english = made_said(Lang::En, 8362, &not_enabled, Vec::new()).0;
        assert!(
            english.contains("systemd could not take the tunnel's unit (`systemctl` was not found on PATH)"),
            "{english}"
        );
    }

    #[test]
    fn a_loaded_entry_is_said_to_run_only_when_a_service_answers() {
        let said = |lang: Lang, wrote: bool, answers: bool| {
            let registered = Registered { file: "/h/entry".into(), wrote, load: Load::Loaded };
            autostart_said(lang, "~/entry", &registered, Watched::asked_once(answers)).0
        };
        // Loaded by this run: it starts at login and was asked to start now. Whether it runs
        // is not known from that (a job that ended by itself is loaded too).
        let loaded = said(Lang::En, true, false);
        assert_eq!(
            loaded,
            "~/entry written. It is loaded: the service (`tenawa serve`) starts when you log in, and was asked to start now. Whether it is running now: `tenawa status`."
        );
        assert!(!loaded.contains("is running:"), "{loaded}");
        // A service answers: only then is it said to run.
        let running = said(Lang::En, true, true);
        assert!(
            running.ends_with("was asked to start now. The service is running: it answers."),
            "{running}"
        );
        // Loaded before this run: nothing was asked to start now.
        let before = said(Lang::En, false, true);
        assert_eq!(
            before,
            "~/entry was already as it should be. It is loaded: the service (`tenawa serve`) starts when you log in. The service is running: it answers."
        );
        // The same in Korean.
        assert!(said(Lang::Ko, true, false).ends_with("지금 켜져 있는지는 `tenawa status` 로 확인하세요."));
        assert!(said(Lang::Ko, true, true).ends_with("서비스가 켜져 있습니다 (응답합니다)."));
        assert!(
            said(Lang::Ko, false, false)
                .contains("등록이 올라가 있습니다. 서비스(`tenawa serve`)는 로그인하면 켜집니다.")
        );
    }

    /// What `wait_for` made of asks that are answered when the clock says
    /// so: `service_at` and `engine_at` are the moments (from the start of
    /// the wait) from which each one answers (`None`: never). The clock is
    /// the paused one of the test, so nothing really waits. Also how many
    /// asks of each were made, and how long the wait lasted.
    async fn waited(
        limit: Duration,
        wants_engine: bool,
        service_at: Option<Duration>,
        engine_at: Option<Duration>,
    ) -> (Watched, (usize, usize), Duration) {
        let start = tokio::time::Instant::now();
        let asks = std::cell::Cell::new((0, 0));
        let answering = |at: Option<Duration>| at.is_some_and(|at| start.elapsed() >= at);
        // A wait that does not end (its guard on the limit is gone) would ask for ever, and on the
        // paused clock a pause of nothing never lets time pass, so the outer timeout below is never
        // reached: the asks are counted, and a count no honest wait comes near fails the test.
        const MOST_ASKS: usize = 1_000;
        let watched = tokio::time::timeout(
            Duration::from_secs(60),
            wait_for(
                limit,
                wants_engine,
                || {
                    asks.set((asks.get().0 + 1, asks.get().1));
                    assert!(asks.get().0 < MOST_ASKS, "the wait asked {MOST_ASKS} times and did not end");
                    std::future::ready(answering(service_at))
                },
                || {
                    asks.set((asks.get().0, asks.get().1 + 1));
                    assert!(asks.get().1 < MOST_ASKS, "the wait asked {MOST_ASKS} times and did not end");
                    std::future::ready(answering(engine_at))
                },
            ),
        )
        .await
        .expect("the wait ends at its limit");
        (watched, asks.get(), start.elapsed())
    }

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[tokio::test(start_paused = true)]
    async fn a_service_that_answers_after_a_moment_is_said_to_run_without_waiting_out_the_limit() {
        let (watched, _, lasted) = waited(SERVICE_WAIT, false, Some(MS(1300)), None).await;
        assert_eq!(
            watched,
            Watched { answers: true, engine: EngineSeen::NotAsked, waited: Some(SERVICE_WAIT) }
        );
        // It was asked again and again until it answered, and no longer.
        assert!(lasted >= MS(1300) && lasted < MS(1300) + poll_of(SERVICE_WAIT), "{lasted:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_service_that_never_answers_ends_the_wait_at_the_limit_and_is_not_said_to_run() {
        let (watched, (service_asks, engine_asks), lasted) = waited(SERVICE_WAIT, true, None, None).await;
        assert_eq!(
            watched,
            Watched { answers: false, engine: EngineSeen::NotAsked, waited: Some(SERVICE_WAIT) }
        );
        assert_eq!(lasted, SERVICE_WAIT);
        assert!(service_asks > 10, "{service_asks} asks");
        // The engine is not asked about before the service has answered.
        assert_eq!(engine_asks, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn the_last_pause_is_cut_so_that_the_wait_never_lasts_past_a_limit_that_is_not_a_multiple_of_it() {
        // 10.1 s with a pause of 200 ms: the pauses reach 10.0 s, and what is left is 100 ms.
        let limit = Duration::from_millis(10_100);
        assert_eq!(poll_of(limit), MS(200));
        let (watched, _, lasted) = waited(limit, false, None, None).await;
        assert!(!watched.answers);
        assert_eq!(lasted, limit);
    }

    #[tokio::test(start_paused = true)]
    async fn an_ask_that_never_ends_cannot_hold_the_wait_past_its_limit() {
        let start = tokio::time::Instant::now();
        let watched = tokio::time::timeout(
            Duration::from_secs(60),
            wait_for(SERVICE_WAIT, true, std::future::pending::<bool>, std::future::pending::<bool>),
        )
        .await
        .expect("the wait ends at its limit");
        assert!(!watched.answers);
        assert!(start.elapsed() <= SERVICE_WAIT + poll_of(SERVICE_WAIT), "{:?}", start.elapsed());
    }

    #[tokio::test(start_paused = true)]
    async fn an_engine_that_comes_up_after_the_service_is_said_to_run_where_the_service_starts_it() {
        let (watched, _, lasted) = waited(SERVICE_WAIT, true, Some(MS(400)), Some(MS(3100))).await;
        assert_eq!(watched, Watched { answers: true, engine: EngineSeen::Runs, waited: Some(SERVICE_WAIT) });
        assert!(lasted >= MS(3100) && lasted < MS(3100) + poll_of(SERVICE_WAIT), "{lasted:?}");
        // An engine that is down when the service answers, and up at the next ask.
        let (watched, (_, engine_asks), _) = waited(SERVICE_WAIT, true, Some(MS(0)), Some(MS(250))).await;
        assert_eq!(watched.engine, EngineSeen::Runs);
        assert!(engine_asks >= 2, "{engine_asks}");
    }

    #[tokio::test(start_paused = true)]
    async fn an_engine_that_does_not_come_up_is_said_not_to_have_answered_yet() {
        let (watched, _, lasted) = waited(SERVICE_WAIT, true, Some(MS(0)), None).await;
        assert_eq!(
            watched,
            Watched { answers: true, engine: EngineSeen::NotYet, waited: Some(SERVICE_WAIT) }
        );
        assert_eq!(lasted, SERVICE_WAIT);
    }

    #[tokio::test(start_paused = true)]
    async fn where_the_service_does_not_start_the_engine_the_engine_is_not_asked_about() {
        let (watched, (_, engine_asks), _) = waited(SERVICE_WAIT, false, Some(MS(0)), None).await;
        assert_eq!(
            watched,
            Watched { answers: true, engine: EngineSeen::NotAsked, waited: Some(SERVICE_WAIT) }
        );
        assert_eq!(engine_asks, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn the_service_and_the_engine_share_one_limit() {
        // The service answers after 6 s, the engine never: the engine gets what is left of the
        // 10 s, not 10 s of its own.
        let (watched, _, lasted) = waited(SERVICE_WAIT, true, Some(Duration::from_secs(6)), None).await;
        assert_eq!(
            watched,
            Watched { answers: true, engine: EngineSeen::NotYet, waited: Some(SERVICE_WAIT) }
        );
        assert_eq!(lasted, SERVICE_WAIT);
        // An engine that comes up after the service has used most of the limit is not seen.
        let (watched, _, _) =
            waited(SERVICE_WAIT, true, Some(Duration::from_secs(6)), Some(Duration::from_secs(11))).await;
        assert_eq!(watched.engine, EngineSeen::NotYet);
    }

    #[test]
    fn the_variable_can_only_shorten_the_wait_and_garbage_is_ignored() {
        let limit = SERVICE_WAIT;
        assert_eq!(shortened_wait(limit, None), limit);
        // A shorter value wins; zero means no wait at all.
        assert_eq!(shortened_wait(limit, Some("300")), MS(300));
        assert_eq!(shortened_wait(limit, Some(" 250 ")), MS(250));
        assert_eq!(shortened_wait(limit, Some("0")), Duration::ZERO);
        // A longer one does not lengthen it.
        assert_eq!(shortened_wait(limit, Some("60000")), limit);
        assert_eq!(shortened_wait(limit, Some("10000")), limit);
        // What is not a whole number of milliseconds is ignored.
        for garbage in ["", "soon", "-5", "1.5", "10s", "18446744073709551616"] {
            assert_eq!(shortened_wait(limit, Some(garbage)), limit, "{garbage:?}");
        }
    }

    #[test]
    fn a_wait_of_no_time_asks_once_like_an_entry_that_was_there_before() {
        use super::super::testing::Scratch;
        let scratch = Scratch::new("setup-wait-zero");
        let mut process = super::super::testing::process_in(&scratch, &["setup"]);
        process.env.push((ENV_SERVICE_WAIT_MS.to_string(), "0".to_string()));
        let watched = watch_service(&app_of(&process), &loaded(true), true);
        assert_eq!(watched, Watched { answers: false, engine: EngineSeen::NotAsked, waited: None });
        // The variable does not lengthen what a test said: a short limit stays short.
        let mut process = super::super::testing::process_in(&scratch, &["setup"]);
        process.service_wait = Some(MS(100));
        process.env.push((ENV_SERVICE_WAIT_MS.to_string(), "60000".to_string()));
        let started = std::time::Instant::now();
        let watched = watch_service(&app_of(&process), &loaded(true), false);
        assert_eq!(watched.waited, Some(MS(100)));
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    }

    #[test]
    fn the_address_question_leads_with_the_mcp_address_and_says_plainly_that_it_is_on_the_internet() {
        let english = address_question(Lang::En);
        // The lead, then the one plain line, then the choices, in that order.
        let at =
            |text: &str| english.find(text).unwrap_or_else(|| panic!("`{text}` missing from:\n{english}"));
        let order = [
            at("Set up the MCP address that chat apps (ChatGPT, Claude, Grok) are given?"),
            at(
                "It is an address on the internet (the outside address) that reaches tenawa on this computer.",
            ),
            at(
                "Anyone who reaches it can ask to connect, but a request without a connection you approved is refused.",
            ),
            at("  y) yes: with Tailscale or Cloudflare, when this computer has one of them"),
            at("  n) no: no outside address"),
            at(
                "(The older words `auto`, `tailscale`, `cloudflare`, `none` and an https:// address work too.)",
            ),
        ];
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
        let korean = address_question(Lang::Ko);
        let at = |text: &str| korean.find(text).unwrap_or_else(|| panic!("`{text}` missing from:\n{korean}"));
        let order = [
            at("챗 앱(ChatGPT·Claude·Grok)에 등록할 MCP 주소를 만들까요?"),
            at("인터넷에서 이 컴퓨터의 tenawa 에 닿는 주소(바깥 주소)입니다."),
            at("그 주소에 닿는 누구나 연결을 요청할 수 있지만, 내가 승인하지 않은 요청은 거절됩니다."),
            at("  y) 네: 이 컴퓨터에 Tailscale 이나 Cloudflare 가 있으면 그것으로 만듭니다"),
            at("  n) 아니요: 바깥 주소를 두지 않습니다"),
            at("(옛 낱말 `auto`, `tailscale`, `cloudflare`, `none` 과 https:// 주소도 됩니다.)"),
        ];
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
        // No stronger claim than the one the README makes.
        for text in [english, korean] {
            for stronger in ["safe", "secure", "nothing can", "안전", "아무 일도"] {
                assert!(!text.contains(stronger), "`{stronger}` in {text}");
            }
        }
    }

    #[test]
    fn the_address_line_says_that_it_is_the_address_to_give_a_chat_app() {
        assert_eq!(
            mcp_address_clause(Lang::En),
            " This is the address to give a chat app as its MCP server address."
        );
        assert_eq!(mcp_address_clause(Lang::Ko), " 챗 앱에 MCP 서버 주소로 주는 주소가 이것입니다.");
    }

    #[test]
    fn a_mac_is_told_how_to_get_the_tailscale_command_on_path() {
        let mac_en = tailscale_app_hint(Lang::En, Os::MacOs, true);
        assert_eq!(
            mac_en,
            " If the Tailscale app is installed on this Mac: the app does not put the `tailscale` command on PATH by itself. Its settings have a CLI integration section that installs it (the Standalone variant); with the App Store variant the command is inside the app, and guide/connect.md shows the two-line file that puts it on PATH."
        );
        let mac_ko = tailscale_app_hint(Lang::Ko, Os::MacOs, true);
        assert_eq!(
            mac_ko,
            " 이 맥에 Tailscale 앱이 깔려 있다면: 앱은 `tailscale` 명령을 PATH 에 스스로 놓지 않습니다. 앱 설정의 CLI integration 에서 설치하거나(Standalone 판), App Store 판이면 명령이 앱 안에 있으니 guide/connect.ko.md 에 있는 두 줄짜리 파일을 PATH 에 두세요."
        );
        // Conditional: setup does not look whether the app is there.
        assert!(mac_en.contains("If the Tailscale app is installed") && mac_ko.contains("깔려 있다면"));
    }

    #[test]
    fn another_system_and_another_missing_program_get_no_tailscale_app_sentence() {
        // Nothing for Linux, and nothing when the program that is missing is not `tailscale`.
        for lang in [Lang::En, Lang::Ko] {
            assert_eq!(tailscale_app_hint(lang, Os::Linux, true), "", "{lang:?}");
            assert_eq!(tailscale_app_hint(lang, Os::MacOs, false), "", "{lang:?}");
        }
    }

    #[test]
    fn the_pause_between_two_asks_is_a_twentieth_of_the_limit_between_5_and_200_ms() {
        assert_eq!(poll_of(SERVICE_WAIT), MS(200));
        assert_eq!(poll_of(MS(1000)), MS(50));
        assert_eq!(poll_of(MS(20)), MS(5));
        assert_eq!(poll_of(Duration::ZERO), MS(5));
    }

    /// The App of a scratch computer, for `watch_service`.
    fn watching(
        scratch: &super::super::testing::Scratch,
        limit: Duration,
    ) -> (crate::process::Process, Duration) {
        let mut process = super::super::testing::process_in(scratch, &["setup"]);
        process.service_wait = Some(limit);
        (process, limit)
    }

    fn app_of(process: &crate::process::Process) -> App<'_> {
        App {
            process,
            dirs: process.dirs().unwrap(),
            settings: Ok(Settings::default()),
            lang: Lang::En,
            tools: crate::assemble::tool_set().unwrap(),
        }
    }

    fn loaded(wrote: bool) -> Registered {
        Registered { file: "/h/entry".into(), wrote, load: Load::Loaded }
    }

    #[test]
    fn a_service_that_starts_answering_while_setup_waits_is_found() {
        use super::super::testing::Scratch;
        let scratch = Scratch::new("setup-wait-late");
        let (process, limit) = watching(&scratch, Duration::from_secs(5));
        let socket = process.dirs().unwrap().data.join(crate::channel::SOCKET_FILE);
        std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
        // The service opens its channel 150 ms after the entry was loaded.
        let late = std::thread::spawn(move || {
            std::thread::sleep(MS(150));
            let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
            // (One ask is all the wait makes once it is answered.)
            for stream in listener.incoming().take(1) {
                use std::io::{BufRead, Write};
                let mut stream = stream.unwrap();
                let mut line = String::new();
                let _ = std::io::BufReader::new(&stream).read_line(&mut line);
                let _ = writeln!(stream, "{{\"ok\":true,\"result\":{{}}}}");
            }
        });
        let started = std::time::Instant::now();
        let watched = watch_service(&app_of(&process), &loaded(true), false);
        assert_eq!(watched, Watched { answers: true, engine: EngineSeen::NotAsked, waited: Some(limit) });
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        late.join().unwrap();
    }

    #[test]
    fn a_service_that_never_answers_returns_setup_within_the_limit() {
        use super::super::testing::Scratch;
        let scratch = Scratch::new("setup-wait-never");
        let (process, limit) = watching(&scratch, MS(300));
        let started = std::time::Instant::now();
        let watched = watch_service(&app_of(&process), &loaded(true), true);
        assert_eq!(watched, Watched { answers: false, engine: EngineSeen::NotAsked, waited: Some(limit) });
        assert!(started.elapsed() >= limit, "{:?}", started.elapsed());
        assert!(started.elapsed() < limit + Duration::from_secs(2), "{:?}", started.elapsed());
    }

    #[test]
    fn an_entry_that_was_already_there_is_asked_once_and_not_waited_for() {
        use super::super::testing::Scratch;
        let scratch = Scratch::new("setup-wait-before");
        // A limit that would be felt, and no service.
        let (process, _) = watching(&scratch, Duration::from_secs(30));
        let started = std::time::Instant::now();
        let watched = watch_service(&app_of(&process), &loaded(false), true);
        assert_eq!(watched, Watched { answers: false, engine: EngineSeen::NotAsked, waited: None });
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        // A service that answers is found by the one ask.
        let scratch = Scratch::new("setup-wait-before-up");
        let (process, _) = watching(&scratch, Duration::from_secs(30));
        let answered =
            crate::cli::testing::stand_in_service(&process, vec!["{\"ok\":true,\"result\":{}}".to_string()]);
        let watched = watch_service(&app_of(&process), &loaded(false), true);
        assert_eq!(watched, Watched { answers: true, engine: EngineSeen::NotAsked, waited: None });
        assert_eq!(answered.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn an_entry_that_could_not_be_loaded_is_not_waited_for() {
        use super::super::testing::Scratch;
        let scratch = Scratch::new("setup-wait-notloaded");
        let (process, _) = watching(&scratch, Duration::from_secs(30));
        let registered = Registered {
            file: "/h/entry".into(),
            wrote: true,
            load: Load::NotLoaded(LoaderProblem::NotFound("launchctl")),
        };
        let started = std::time::Instant::now();
        let watched = watch_service(&app_of(&process), &registered, true);
        assert_eq!(watched, Watched { answers: false, engine: EngineSeen::NotAsked, waited: None });
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    }

    #[test]
    fn what_setup_saw_while_it_waited_is_said_in_both_languages_and_claims_no_more() {
        let said = |lang: Lang, watched: Watched| {
            let registered = Registered { file: "/h/entry".into(), wrote: true, load: Load::Loaded };
            autostart_said(lang, "~/entry", &registered, watched).0
        };
        let limit = Some(SERVICE_WAIT);
        let (up, down) = (true, false);
        let watched = |answers, engine| Watched { answers, engine, waited: limit };
        // The service did not answer in the time: said so, with how to look. Not a failed step.
        let en = said(Lang::En, watched(down, EngineSeen::NotAsked));
        assert!(
            en.ends_with(
                "The service had not answered after 10 seconds. Whether it is running now: `tenawa status`."
            ),
            "{en}"
        );
        assert!(!en.contains("is running:"), "{en}");
        let ko = said(Lang::Ko, watched(down, EngineSeen::NotAsked));
        assert!(
            ko.ends_with("서비스가 10초가 지나도 응답하지 않았습니다. 지금 켜져 있는지는 `tenawa status` 로 확인하세요."),
            "{ko}"
        );
        let registered = Registered { file: "/h/entry".into(), wrote: true, load: Load::Loaded };
        assert!(!autostart_said(Lang::En, "~/entry", &registered, watched(down, EngineSeen::NotAsked)).1);
        // The service answered, and the engine did too.
        assert!(
            said(Lang::En, watched(up, EngineSeen::Runs))
                .ends_with("The service is running: it answers. The engine is running: it answers.")
        );
        assert!(
            said(Lang::Ko, watched(up, EngineSeen::Runs))
                .ends_with("서비스가 켜져 있습니다 (응답합니다). 엔진도 켜져 있습니다 (응답합니다).")
        );
        // The engine did not answer in the time: not said to run, and not said that it will.
        let en = said(Lang::En, watched(up, EngineSeen::NotYet));
        assert!(
            en.ends_with(
                "The service is running: it answers. The engine was not answering yet after 10 seconds: `tenawa doctor` shows whether it runs."
            ),
            "{en}"
        );
        assert!(!en.contains("engine is running") && !en.contains("will"), "{en}");
        let ko = said(Lang::Ko, watched(up, EngineSeen::NotYet));
        assert!(
            ko.ends_with(
                "엔진은 10초가 지나도 아직 응답하지 않았습니다. 켜져 있는지는 `tenawa doctor` 로 확인하세요."
            ),
            "{ko}"
        );
        // Where the engine is not asked about, nothing is said of it.
        assert!(
            said(Lang::En, watched(up, EngineSeen::NotAsked))
                .ends_with("The service is running: it answers.")
        );
        // Times as they are said.
        assert_eq!(seconds_said(Lang::En, Duration::from_secs(1)), "1 second");
        assert_eq!(seconds_said(Lang::En, MS(300)), "0.3 seconds");
        assert_eq!(seconds_said(Lang::Ko, Duration::from_secs(10)), "10초");
    }

    #[test]
    fn an_answer_given_once_is_kept_by_a_later_run_without_that_option() {
        // A main computer that was set up with `--address none`: the settings hold the role
        // and capture, the setup record that "none" was the answer.
        let chosen = Settings {
            role: Some(Role::Main),
            capture: tenawa_store::CaptureSettings { enabled: Some(false), ..Default::default() },
            ..Settings::default()
        };
        let one = Options { start_mode: Some(StartMode::Ask), ..Options::default() };
        let known = Known { no_address_chosen: true, ..Known::default() };
        let (answers, shown) = resolved_knowing(one.clone(), &chosen, known, None);
        let answers = answers.unwrap();
        assert_eq!((answers.address, answers.start_mode), (AddressPlan::Keep, Some(StartMode::Ask)));
        assert_eq!(shown, "");
        // Without that answer on record the address is still missing.
        assert_eq!(resolved(one, &chosen, None).0, Err(Stop::Missing(vec!["--address"])));
        // An option of this run wins over what was answered before.
        let tailscale = Options { address: Some(AddressChoice::Tailscale), ..Options::default() };
        let answers = resolved_knowing(tailscale, &chosen, known, None).0.unwrap();
        assert_eq!(answers.address, AddressPlan::Make(AddressChoice::Tailscale));
    }

    #[test]
    fn auto_asks_for_the_host_name_when_it_would_take_cloudflare() {
        let auto = || Options { address: Some(AddressChoice::Auto), ..every_option() };
        let only_cloudflared = Known { cloudflared: true, ..Known::default() };
        // `cloudflared` is the only tool there and no host name is known: a missing answer,
        // as when Cloudflare is asked for by name.
        assert_eq!(
            resolved_knowing(auto(), &Settings::default(), only_cloudflared, None).0,
            Err(Stop::Missing(vec!["--cloudflare-hostname"]))
        );
        // With a terminal it is asked.
        let (answers, shown) =
            resolved_knowing(auto(), &Settings::default(), only_cloudflared, Some("t.example.com\n\n"));
        assert_eq!(answers.unwrap().cloudflare_hostname.as_deref(), Some("t.example.com"));
        assert!(shown.contains("Host name for the Cloudflare tunnel"), "{shown}");
        // Given as an option, or kept from the tunnel made before, it is not missing.
        let named = Options { cloudflare_hostname: Some("t.example.com".into()), ..auto() };
        assert!(resolved_knowing(named, &Settings::default(), only_cloudflared, None).0.is_ok());
        let made = Settings {
            outside: Some(OutsideAddress {
                address: "https://t.example.com".to_string(),
                made_by: AddressSource::Cloudflare,
            }),
            ..Settings::default()
        };
        let answers = resolved_knowing(auto(), &made, only_cloudflared, None).0.unwrap();
        assert_eq!(answers.cloudflare_hostname.as_deref(), Some("t.example.com"));
        // `auto` does not take Cloudflare when Tailscale is there, when neither is, or when an
        // address written by hand is kept: no host name is needed then.
        let by_hand = Settings {
            outside: Some(OutsideAddress {
                address: "https://me.example".into(),
                made_by: AddressSource::Manual,
            }),
            ..Settings::default()
        };
        for (known, settings) in [
            (Known { tailscale: true, cloudflared: true, ..Known::default() }, Settings::default()),
            (Known::default(), Settings::default()),
            (only_cloudflared, by_hand),
        ] {
            assert!(resolved_knowing(auto(), &settings, known, None).0.is_ok(), "{known:?}");
        }
    }

    #[test]
    fn switching_capture_off_never_says_no_file_holds_the_line_when_one_may() {
        for lang in [Lang::En, Lang::Ko] {
            let none = capture_off_did(lang, 0, false);
            let left = capture_off_did(lang, 0, true);
            assert_ne!(none, left);
            assert!(!left.contains("No start-up file") && !left.contains("없습니다"), "{left}");
        }
        assert_eq!(capture_off_did(Lang::En, 0, false), "off. No start-up file holds the capture line.");
        assert_eq!(capture_off_did(Lang::En, 0, true), "off, as far as the setting goes.");
        assert_eq!(capture_off_did(Lang::En, 2, true), "off. The capture line was taken out of 2 file(s).");
    }

    #[test]
    fn a_unit_systemd_cannot_take_makes_the_report_a_failed_one() {
        let step = |os: Os, load: Load| {
            let mut report =
                Report { lang: Lang::En, done: Vec::new(), failed: false, in_a_package_folder: false };
            let registered = Registered { file: "/h/entry".into(), wrote: true, load };
            autostart_step(
                &mut report,
                os,
                "~/entry",
                "undo it".to_string(),
                &registered,
                Watched::asked_once(false),
                LingerSeen::unknown(),
            );
            let done = report.done.pop().unwrap();
            (report.failed, done.did, done.undo)
        };
        // Linux, systemd could not take the unit: the step, and so setup, has failed, and
        // there is nothing to undo yet.
        let told = |words: &str| LoaderProblem::Said(words.to_string());
        let (failed, did, undo) = step(Os::Linux, Load::NotEnabled(told("Failed to connect to bus")));
        assert!(failed, "{did}");
        assert!(did.starts_with("FAILED:") && !did.contains("enable-linger"), "{did}");
        assert_eq!(undo, None);
        // Loaded, or to be loaded at the next login: no failure, and the way to undo it.
        for (os, load) in [
            (Os::Linux, Load::Loaded),
            (Os::Linux, Load::NotStarted(told("Job failed"))),
            (Os::MacOs, Load::Loaded),
            (Os::MacOs, Load::NotLoaded(told("launchctl said no"))),
        ] {
            let (failed, did, undo) = step(os, load);
            assert!(!failed, "{did}");
            assert_eq!(undo.as_deref(), Some("undo it"));
            assert_eq!(did.contains("loginctl enable-linger"), os == Os::Linux, "{did}");
        }
    }

    /// The sentence the auto-start step says about lingering, for what was seen.
    fn linger_line(lang: Lang, before: Linger, now: Linger, recorded: bool) -> String {
        linger_said(lang, LingerSeen { before, now, recorded })
    }

    #[test]
    fn what_the_auto_start_step_says_of_lingering_is_what_was_seen_in_both_languages() {
        let advice = |lang: Lang| {
            lang.pick(
                " On a computer nobody stays logged in to, also run `loginctl enable-linger`, or the service stops when you log out.",
                " 로그인해 두지 않는 컴퓨터라면 `loginctl enable-linger` 도 실행하세요. 그러지 않으면 로그아웃할 때 서비스가 꺼집니다.",
            )
            .to_string()
        };
        for lang in [Lang::En, Lang::Ko] {
            // Off before and on now: that it was turned on while setup ran, and how to turn it off.
            let turned_on = linger_line(lang, Linger::Off, Linger::On, true);
            assert_eq!(
                turned_on,
                lang.pick(
                    " Lingering for your account was off and is on now (the engine's own guide says that it turns lingering on when it starts), so your services keep running after you log out. To turn it off: `loginctl disable-linger`.",
                    " 계정의 lingering 이 꺼져 있었는데 지금은 켜져 있습니다 (엔진의 안내서에 엔진이 켜질 때 lingering 을 켠다고 적혀 있습니다). 그래서 로그아웃해도 서비스가 계속 돕니다. 끄려면: `loginctl disable-linger`.",
                )
            );
            assert!(turned_on.contains("loginctl disable-linger") && !turned_on.contains("enable-linger"));
            // When the record could not be written, that is said as well.
            let not_noted = linger_line(lang, Linger::Off, Linger::On, false);
            assert!(not_noted.starts_with(&turned_on) && not_noted.len() > turned_on.len(), "{not_noted}");
            // On before and now, or on now without knowing before: one short clause that it is on.
            let on = lang.pick(
                " Lingering for your account is on, so your services keep running after you log out.",
                " 계정의 lingering 이 켜져 있어서 로그아웃해도 서비스가 계속 돕니다.",
            );
            for before in [Linger::On, Linger::Unknown] {
                assert_eq!(linger_line(lang, before, Linger::On, true), on, "{before:?}");
            }
            // Off now, or no answer: the advice, unchanged, whatever was seen before.
            for before in [Linger::On, Linger::Off, Linger::Unknown] {
                for now in [Linger::Off, Linger::Unknown] {
                    assert_eq!(linger_line(lang, before, now, true), advice(lang), "{before:?} {now:?}");
                }
            }
        }
    }

    #[test]
    fn the_step_says_something_of_lingering_on_linux_only_and_not_when_the_unit_could_not_be_taken() {
        let seen = LingerSeen { before: Linger::Off, now: Linger::On, recorded: true };
        let step = |os: Os, load: Load| {
            let mut report =
                Report { lang: Lang::En, done: Vec::new(), failed: false, in_a_package_folder: false };
            let registered = Registered { file: "/h/entry".into(), wrote: true, load };
            autostart_step(
                &mut report,
                os,
                "~/entry",
                "undo".to_string(),
                &registered,
                Watched::asked_once(false),
                seen,
            );
            report.done.pop().unwrap().did
        };
        assert!(step(Os::Linux, Load::Loaded).contains("Lingering for your account was off and is on now"));
        assert!(!step(Os::MacOs, Load::Loaded).contains("ingering"));
        let not_taken = step(Os::Linux, Load::NotEnabled(LoaderProblem::Said("no bus".to_string())));
        assert!(!not_taken.contains("ingering"), "{not_taken}");
    }

    /// A `loginctl` that answers the reads in turn, and notes the order of
    /// its calls and of the work between them.
    struct Loginctl<'a> {
        answers: std::cell::RefCell<Vec<&'static str>>,
        noted: &'a std::cell::RefCell<Vec<String>>,
    }

    impl tenawa_setup::Boundary for Loginctl<'_> {
        fn run(&self, call: &tenawa_setup::Call) -> Result<tenawa_setup::Ran, tenawa_setup::RunError> {
            self.noted.borrow_mut().push(format!("read {}", call.args.join(" ")));
            let stdout = self.answers.borrow_mut().remove(0).to_string();
            Ok(tenawa_setup::Ran { code: Some(0), stdout, stderr: String::new() })
        }

        fn fetch(&self, _: &str, _: usize) -> Result<Vec<u8>, tenawa_setup::FetchError> {
            panic!("nothing is fetched");
        }
    }

    #[test]
    fn lingering_is_read_before_and_after_the_registration_and_noted_only_when_it_went_from_off_to_on() {
        use super::super::testing::Scratch;
        use tenawa_setup::made::linger_turned_on;
        let run = |os: &str, answers: Vec<&'static str>, registering_fails: bool| {
            let scratch = Scratch::new("linger-around");
            let bin = scratch.0.join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            let program = bin.join("loginctl");
            tenawa_testkit::write_program(&program, "#!/bin/sh\n").unwrap();
            let noted = std::cell::RefCell::new(Vec::new());
            let boundary = Loginctl { answers: std::cell::RefCell::new(answers), noted: &noted };
            let path = bin.display().to_string();
            let env = move |key: &str| (key == "PATH").then(|| path.clone());
            let place = Place {
                home: scratch.0.join("home"),
                env: &env,
                dirs: tenawa_core::names::Dirs {
                    config: scratch.0.join("config"),
                    data: scratch.0.join("data"),
                },
                program: std::path::PathBuf::from("/opt/tenawa"),
                platform: tenawa_setup::Platform::of(os, "x86_64").unwrap(),
                uid: 1000,
                apps_root: std::path::PathBuf::from("/"),
                boundary: &boundary,
            };
            let (result, seen) = linger_around(&place, || {
                noted.borrow_mut().push("registered".to_string());
                if registering_fails { Err("no") } else { Ok(7) }
            });
            let notes = noted.borrow().clone();
            (result, seen, notes, linger_turned_on(&place))
        };
        let read = "read show-user 1000 -p Linger".to_string();
        // Off before and on now: read, register, read; and noted in the record.
        let (result, seen, notes, noted) = run("linux", vec!["Linger=no\n", "Linger=yes\n"], false);
        assert_eq!(result, Ok(7));
        assert_eq!(seen, LingerSeen { before: Linger::Off, now: Linger::On, recorded: true });
        assert_eq!(notes, [read.clone(), "registered".to_string(), read.clone()]);
        assert!(noted);
        // On before and now: nothing noted.
        let (_, seen, _, noted) = run("linux", vec!["Linger=yes\n", "Linger=yes\n"], false);
        assert_eq!((seen.before, seen.now), (Linger::On, Linger::On));
        assert!(!noted);
        // Off before and still off: nothing noted.
        let (_, seen, _, noted) = run("linux", vec!["Linger=no\n", "Linger=no\n"], false);
        assert_eq!((seen.before, seen.now), (Linger::Off, Linger::Off));
        assert!(!noted);
        // A registration that failed notes nothing, whatever lingering did.
        let (result, _, _, noted) = run("linux", vec!["Linger=no\n", "Linger=yes\n"], true);
        assert_eq!(result, Err("no"));
        assert!(!noted);
        // macOS: no read at all.
        let (_, seen, notes, noted) = run("macos", vec![], false);
        assert_eq!((seen.before, seen.now), (Linger::Unknown, Linger::Unknown));
        assert_eq!(notes, ["registered".to_string()]);
        assert!(!noted);
    }

    #[test]
    fn the_undo_line_of_an_engine_installed_as_the_app_bundle_says_where_tenawas_knowledge_ends() {
        let plain = engine_undo(Lang::En, "~/.local/bin", false);
        assert_eq!(
            plain,
            "tenawa never removes the engine; to remove it yourself, delete hc and herdr-core in ~/.local/bin"
        );
        for lang in [Lang::En, Lang::Ko] {
            let bundle = engine_undo(lang, "~/.local/bin", true);
            // Not "delete hc and herdr-core": the bundle was placed by the engine's own program.
            assert!(
                bundle.contains("herdr-core --hc-install-bundle") && bundle.contains("~/.local/bin"),
                "{bundle}"
            );
            assert!(bundle.contains("Herdr Core.app"), "{bundle}");
            assert!(
                !bundle.contains("delete hc and herdr-core")
                    && !bundle.contains("의 hc 와 herdr-core 를 지우세요"),
                "{bundle}"
            );
        }
        let bundle = engine_undo(Lang::En, "~/.local/bin", true);
        assert!(bundle.contains("Where that program put the bundle Herdr Core.app, and what else it placed, tenawa does not know"), "{bundle}");
    }

    #[test]
    fn an_install_no_signature_covers_is_said_to_rest_on_the_sha256_alone() {
        for (lang, alone) in
            [(Lang::En, "this install rests on the SHA-256 alone"), (Lang::Ko, "SHA-256 확인에만")]
        {
            // A build without the app bundle, the plain program installed beside a
            // bundle that passed, and any install on Linux: no signature covers what
            // was installed.
            for signature in [Signature::NoAppBundle, Signature::BundleOnly, Signature::NoneOnLinux] {
                let said = signature_said(lang, signature);
                assert!(said.contains(alone), "{signature:?}: {said}");
            }
            // The bundle was installed and its signature covers it; or nothing was installed.
            for signature in [Signature::Verified, Signature::NotChecked] {
                let said = signature_said(lang, signature);
                assert!(!said.contains(alone), "{signature:?}: {said}");
            }
        }
        assert!(signature_said(Lang::En, Signature::Verified).contains("was checked too (codesign)"));
        assert!(signature_said(Lang::En, Signature::BundleOnly).contains("no signature covers that one"));
        assert!(
            signature_said(Lang::En, Signature::NoneOnLinux).starts_with(" On Linux no signature is checked")
        );
        assert!(
            signature_said(Lang::Ko, Signature::NoneOnLinux)
                .starts_with(" 리눅스에서는 서명을 확인하지 않습니다")
        );
        assert_eq!(signature_said(Lang::En, Signature::NotChecked), "");
    }

    /// The sentence names what `tenawa status` prints, in the language of
    /// both: the label and the word come from where status takes them.
    #[test]
    fn a_computer_that_is_to_join_is_told_what_its_own_status_shows_until_then() {
        use super::super::status::Status;
        for lang in [Lang::En, Lang::Ko] {
            // The role line of a computer that has no role yet, as status prints it.
            let status = Status::default().as_text(lang, Default::default());
            let label = format!("{}:", role_label(lang));
            let line = status.lines().find(|line| line.starts_with(&label)).expect("status has a role line");
            let shown = format!("`{label} {}`", line[label.len()..].trim());
            let said = not_joined_said(lang, "tenawa join https://main.example --host mb");
            assert!(said.contains(&shown), "{lang:?}: `{said}` does not name {shown}");
            assert!(said.contains("tenawa join https://main.example --host mb"), "{said}");
        }
        let korean = not_joined_said(Lang::Ko, "tenawa join https://main.example");
        assert!(korean.contains("(`tenawa status` 에 `역할: 없음`)"), "{korean}");
        assert!(!korean.contains("Role") && !korean.contains("none"), "no English label in it: {korean}");
        let english = not_joined_said(Lang::En, "tenawa join https://main.example");
        assert!(english.contains("(`tenawa status` shows `Role: none`)"), "{english}");
    }

    #[test]
    fn a_tunnel_that_is_made_but_cannot_run_is_a_failed_step_with_the_commands_to_run() {
        let made = |not_enabled: Option<&str>| Made {
            address: "https://t.example.com".to_string(),
            made_by: AddressSource::Cloudflare,
            turned_on: true,
            setups: true,
            not_started: None,
            not_enabled: not_enabled.map(|words| LoaderProblem::Said(words.to_string())),
            hand_made_set: false,
        };
        // Linux: systemd could not take the tunnel's unit. Not a remark on a step that went well.
        let (did, undo, failed) =
            made_said(Lang::En, 8362, &made(Some("Failed to connect to bus")), vec!["Before.".to_string()]);
        assert!(failed, "{did}");
        assert!(did.starts_with("FAILED: https://t.example.com is kept as the outside address"), "{did}");
        assert!(did.contains("(Failed to connect to bus), so the tunnel does not run"), "{did}");
        assert!(
            did.contains(
                "`systemctl --user daemon-reload && systemctl --user enable --now tenawa-tunnel.service`"
            ),
            "{did}"
        );
        assert!(did.contains("run `tenawa setup` again") && did.ends_with(" Before."), "{did}");
        // What was made is recorded: it can be taken away.
        assert_eq!(undo.as_deref(), Some("tenawa setup --address none"));
        assert!(made_said(Lang::Ko, 8362, &made(Some("x")), Vec::new()).2);

        let (did, undo, failed) = made_said(Lang::En, 8362, &made(None), Vec::new());
        assert!(!failed, "{did}");
        assert_eq!(
            did,
            "https://t.example.com (Cloudflare Tunnel turned on, forwarding to http://127.0.0.1:8362)."
        );
        assert_eq!(undo.as_deref(), Some("tenawa setup --address none"));
    }

    #[test]
    fn what_became_of_the_tunnel_is_said_when_its_address_cannot_be_kept() {
        let said = |again: Option<&TurnedOff>| {
            let by_hand = by_hand_text(Lang::En, &["tailscale funnel --https=443 off".to_string()]);
            not_kept_sentence(Lang::En, "disk full", AddressSource::Tailscale, again, &by_hand)
        };
        let off = said(Some(&TurnedOff::Off { left: None }));
        assert_eq!(
            off,
            "the outside address could not be written to the settings: disk full. Tailscale Funnel, which this run had turned on, was turned off again."
        );
        let stopped = tenawa_setup::OffFailure::NotTurnedOff("Tailscale is stopped.".to_string());
        let still_on = said(Some(&TurnedOff::Failed(stopped)));
        for words in [
            "could not be turned off again (Tailscale did not turn Funnel off: Tailscale is stopped)",
            "stays in the setup record",
            "`tenawa setup --address none` or `tenawa uninstall` turns it off",
            "`tailscale funnel --https=443 off`",
        ] {
            assert!(still_on.contains(words), "`{words}` missing from: {still_on}");
        }
        // Tailscale said that the funnel is on and did not turn it off: it is on. Where the
        // tunnel's entry could not be taken away, that is not known: it may be.
        assert!(
            still_on.contains("): it is still on, and stays in the setup record, so that "),
            "{still_on}"
        );
        let entry_left = TurnedOff::Failed(tenawa_setup::OffFailure::EntryNotUnloaded {
            entry: "tenawa.tunnel".to_string(),
            problem: LoaderProblem::NotFound("launchctl"),
        });
        let may_be_on =
            not_kept_sentence(Lang::En, "disk full", AddressSource::Cloudflare, Some(&entry_left), "x");
        assert!(
            may_be_on.contains("): it may still be on, and stays in the setup record, so that ")
                && !may_be_on.contains("is still on"),
            "{may_be_on}"
        );
        let stopped = TurnedOff::Failed(tenawa_setup::OffFailure::NotTurnedOff("stopped".to_string()));
        let korean = |again: &TurnedOff| {
            not_kept_sentence(Lang::Ko, "disk full", AddressSource::Cloudflare, Some(again), "x")
        };
        assert!(
            korean(&stopped).contains("). 아직 켜져 있고 준비 기록에 남아 있으므로"),
            "{}",
            korean(&stopped)
        );
        assert!(
            korean(&entry_left).contains("). 아직 켜져 있을 수 있고 준비 기록에 남아 있으므로"),
            "{}",
            korean(&entry_left)
        );
        // The entry is unloaded and only its file could not be deleted: it is off.
        let file_left =
            TurnedOff::Failed(OffFailure::EntryFileLeft("/h/x.plist: Permission denied".to_string()));
        assert_eq!(
            not_kept_sentence(Lang::En, "disk full", AddressSource::Cloudflare, Some(&file_left), "x"),
            "the outside address could not be written to the settings: disk full. Cloudflare Tunnel, which this run had turned on, is off, but could not be taken away completely: the file of its auto-start entry could not be deleted (/h/x.plist: Permission denied). It stays in the setup record, so that `tenawa setup --address none` or `tenawa uninstall` takes it away. To take it away by hand: x"
        );
        assert!(
            korean(&file_left).ends_with(
                " 이번 실행이 켠 Cloudflare Tunnel 은 꺼져 있지만 끝까지 걷어 내지는 못했습니다. 자동 시작 등록의 파일을 지우지 못했습니다 (/h/x.plist: Permission denied). 준비 기록에 남아 있으므로 `tenawa setup --address none` 이나 `tenawa uninstall` 이 걷어 냅니다. 직접 걷어 내려면: x"
            ),
            "{}",
            korean(&file_left)
        );
        let not_ours = said(None);
        assert!(not_ours.contains("was not turned on by this run, so it was left as it is"), "{not_ours}");
        // What stays in the person's Cloudflare account is said as well.
        let left = TurnedOff::Off { left: Some("The tunnel `tenawa` stays in your account.".to_string()) };
        let cloudflare =
            not_kept_sentence(Lang::En, "disk full", AddressSource::Cloudflare, Some(&left), "x");
        assert!(
            cloudflare.ends_with("was turned off again. The tunnel `tenawa` stays in your account."),
            "{cloudflare}"
        );
    }

    #[test]
    fn who_starts_the_engine_is_picked_again_only_when_setup_picked_it() {
        use EngineStart::{External, Own};
        let decided = |option, before, picked_before, now| {
            let decision = decide_engine_start(option, before, picked_before, now);
            (decision.start, decision.picked, decision.changed_from)
        };
        // An option decides, whatever was there.
        assert_eq!(decided(Some(Own), Some(External), Some(External), External), (Own, false, None));
        // Nothing yet: picked.
        assert_eq!(decided(None, None, None, External), (External, true, None));
        // Picked by setup, and still as picked: picked again. (That a change is said: the
        // command's test.)
        assert_eq!(decided(None, Some(External), Some(External), External), (External, true, None));
        // Chosen, of unknown origin, or changed by hand since setup picked it: it stays.
        assert_eq!(decided(None, Some(Own), None, External), (Own, false, None));
        assert_eq!(decided(None, Some(Own), Some(External), External), (Own, false, None));
    }

    #[test]
    fn a_funnel_that_could_not_be_looked_at_is_not_said_to_be_missing() {
        let reason = NoAddress::MayBeOn {
            command: None,
            status: "stopped".to_string(),
            by_hand: "tailscale x".to_string(),
        };
        for (lang, claim, unknown) in [
            (Lang::En, "did not make", "may or may not have made"),
            (Lang::Ko, "만들지 못했습니다", "만들었는지 알 수 없습니다"),
        ] {
            let said = not_made_sentence(lang, AddressSource::Tailscale, &reason, "");
            assert!(said.contains(unknown) && !said.contains(claim), "{said}");
            let seen = not_made_sentence(lang, AddressSource::Tailscale, &NoAddress::PortNotFixed, "");
            assert!(seen.contains(claim), "{seen}");
        }
    }

    #[test]
    fn the_join_command_is_the_exact_one_to_run() {
        let answers = |main: Option<&str>, host: Option<&str>, ca: Option<&str>| Answers {
            engine_start: None,
            role: Role::Member,
            capture: false,
            shell: None,
            start_mode: None,
            address: AddressPlan::Make(AddressChoice::None),
            cloudflare_hostname: None,
            language: None,
            default_agent: None,
            main_address: main.map(str::to_string),
            host: host.map(str::to_string),
            ca_file: ca.map(str::to_string),
        };
        assert_eq!(
            join_command(&answers(Some("https://main.example"), Some("mb"), Some("/etc/ca.pem"))),
            "tenawa join https://main.example --host mb --ca-file /etc/ca.pem"
        );
        assert_eq!(join_command(&answers(None, None, None)), "tenawa join <main computer's address>");
    }

    #[test]
    fn every_question_has_its_option_in_both_languages() {
        for lang in [Lang::En, Lang::Ko] {
            let spec = command();
            let command = super::super::localized(
                (spec.args)(clap::Command::new(spec.name), lang),
                spec.about.pick(lang),
                lang,
            );
            let help = command.try_get_matches_from(["setup", "--help"]).unwrap_err().render().to_string();
            for option in [
                "--engine-start",
                "--role",
                "--main-address",
                "--capture",
                "--shell",
                "--start-mode",
                "--address",
                "--cloudflare-hostname",
                "--language",
                "--default-agent",
            ] {
                assert!(help.contains(option), "`{option}` missing from:\n{help}");
            }
        }
    }
}
