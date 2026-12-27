//! The options of `tenawa setup`: what each is called and says, and what a command line holds.

use super::*;

pub(super) fn args(command: clap::Command, lang: Lang) -> clap::Command {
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
pub(super) enum AddressChoice {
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
    pub(super) fn parse(word: &str) -> Result<AddressChoice, AddressError> {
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
fn not_an_address_choice(lang: Lang, error: &AddressError, cloudflare: bool) -> String {
    let why = said::address(lang, error);
    // (A Cloudflare tunnel is not a choice where none is set up.)
    let named = if cloudflare { " `cloudflare`," } else { "" };
    match lang {
        Lang::En => {
            format!(
                "invalid_input: `--address` is `auto`, `tailscale`,{named} `none` or an https:// address. {why}"
            )
        }
        Lang::Ko => format!(
            "invalid_input: `--address` 는 `auto`, `tailscale`,{named} `none` 또는 https:// 주소입니다. {why}"
        ),
    }
}

/// What the command line gave.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Options {
    pub(super) engine_start: Option<EngineStart>,
    pub(super) role: Option<Role>,
    pub(super) main_address: Option<String>,
    pub(super) host: Option<String>,
    pub(super) ca_file: Option<String>,
    pub(super) capture: Option<bool>,
    pub(super) shell: Option<Shell>,
    pub(super) start_mode: Option<StartMode>,
    pub(super) address: Option<AddressChoice>,
    pub(super) cloudflare_hostname: Option<String>,
    pub(super) language: Option<Language>,
    /// Checked against the agent definitions in [`run`].
    pub(super) default_agent: Option<String>,
}

impl Options {
    /// The options of a command line, or `<code>: <sentence>` for a value
    /// that cannot be used.
    pub(super) fn read(matches: &ArgMatches, lang: Lang, cloudflare: bool) -> Result<Options, String> {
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
                .map_err(|error| not_an_address_choice(lang, &error, cloudflare))?,
            cloudflare_hostname: word("cloudflare-hostname"),
            language: word("language").and_then(|word| language_named(&word)),
            default_agent: word("default-agent"),
        })
    }
}

/// Whether `name` is an agent definition tenawa knows on this computer
/// (built in, or a valid file in the `agents` folder), or the sentence
/// that says it is not and names the ones there are.
pub(super) fn known_agent(app: &App<'_>, lang: Lang, name: &str) -> Result<(), String> {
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

pub(super) fn role_named(word: &str) -> Option<Role> {
    match word.trim() {
        "main" => Some(Role::Main),
        "member" => Some(Role::Member),
        _ => None,
    }
}
