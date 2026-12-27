//! The questions: what setup says before the first one, what each asks and takes for an answer, and
//! [`resolve`], which has every answer before anything is changed.

use super::*;

/// What is done about the outside address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AddressPlan {
    /// Make it this way.
    Make(AddressChoice),
    /// No answer was given and the settings hold one: it stays.
    Keep,
}

/// Every question, answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Answers {
    /// Windows: the engine that is not there is to be downloaded (named to whoever runs `setup`, and said yes
    /// to at a terminal).
    pub(super) install_engine: bool,
    /// `None`: what the settings hold stays; a computer without a choice
    /// gets one picked from whether the Herdr app is there.
    pub(super) engine_start: Option<EngineStart>,
    pub(super) role: Role,
    pub(super) capture: bool,
    pub(super) shell: Option<Shell>,
    /// `None`: stays as it is.
    pub(super) start_mode: Option<StartMode>,
    pub(super) address: AddressPlan,
    pub(super) cloudflare_hostname: Option<String>,
    /// `None`: stays as it is.
    pub(super) language: Option<Language>,
    /// `None`: stays as it is.
    pub(super) default_agent: Option<String>,
    pub(super) main_address: Option<String>,
    pub(super) host: Option<String>,
    pub(super) ca_file: Option<String>,
}

/// Why setup does not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Stop {
    /// Nobody can be asked and these options are missing.
    Missing(Vec<&'static str>),
    /// What was asked for cannot be: `<code>: <sentence>`.
    Refused(String),
    /// Windows: no engine is there and the person said no to downloading one.
    NoEngine,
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
pub(super) struct Known {
    /// Windows: no engine was found, so one is downloaded (a person at the terminal is asked first).
    pub(super) engine_to_install: bool,
    /// "No outside address" was the answer given to an earlier run, and
    /// none was made since.
    pub(super) no_address_chosen: bool,
    /// `tailscale` is on `PATH`.
    pub(super) tailscale: bool,
    /// `cloudflared` is on `PATH`.
    pub(super) cloudflared: bool,
    /// Windows: no Cloudflare tunnel is set up on this kind of computer (decision 0122).
    pub(super) no_cloudflare: bool,
}

/// How often a question is asked again after an answer that is not one.
const TRIES: usize = 3;

/// What `resolve` may show or look at while it asks, and nothing more.
pub(super) struct Looks<'a> {
    /// Printed once, right before the first question is asked of a person
    /// (not at all when nobody is asked): what setup found and what it will do.
    pub(super) intro: Option<String>,
    /// Whether Tailscale's port 443 serves something else (the one
    /// read-only look; the argument is the port of the service). Called
    /// only right before the outside-address question, see [`resolve`].
    pub(super) port_443: &'a dyn Fn(u16) -> Result<bool, String>,
}

#[cfg(test)]
impl Looks<'_> {
    /// Nothing to show, and no look to make (for the tests of `resolve`).
    #[cfg(unix)]
    pub(super) fn none() -> Looks<'static> {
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
pub(super) fn role_question(lang: Lang) -> &'static str {
    lang.pick(
        "Is this the first computer you use tenawa on?\n  1) yes, the first one: it becomes the main computer and gets the outside address\n  2) no, there is a main computer already: this one joins it\nAnswer 1 or 2 (the older words `main` and `member` work too):",
        "tenawa 를 쓰는 첫 번째 컴퓨터입니까?\n  1) 네, 첫 번째입니다: 이 컴퓨터가 대표 컴퓨터가 되고 바깥 주소를 가집니다\n  2) 아니요, 대표 컴퓨터가 이미 있습니다: 이 컴퓨터는 거기에 합류합니다\n1 또는 2 로 답하세요 (옛 낱말 `main`, `member` 도 됩니다):",
    )
}

/// The outside-address question: `y` is `auto`, `n` is `none`. `no_cloudflare`: on this kind of
/// computer no Cloudflare tunnel is set up ([`Known::no_cloudflare`]), so none is named.
pub(super) fn address_question(lang: Lang, no_cloudflare: bool) -> &'static str {
    if no_cloudflare {
        return lang.pick(
            "Set up the MCP address that chat apps (ChatGPT, Claude, Grok) are given?\nIt is an address on the internet (the outside address) that reaches tenawa on this computer. Anyone who reaches it can ask to connect, but a request without a connection you approved is refused.\n  y) yes: with Tailscale, when this computer has it\n  n) no: no outside address\n(The older words `auto`, `tailscale`, `none` and an https:// address work too.)\nAnswer y or n:",
            "챗 앱(ChatGPT·Claude·Grok)에 등록할 MCP 주소를 만들까요?\n인터넷에서 이 컴퓨터의 tenawa 에 닿는 주소(바깥 주소)입니다. 그 주소에 닿는 누구나 연결을 요청할 수 있지만, 내가 승인하지 않은 요청은 거절됩니다.\n  y) 네: 이 컴퓨터에 Tailscale 이 있으면 그것으로 만듭니다\n  n) 아니요: 바깥 주소를 두지 않습니다\n(옛 낱말 `auto`, `tailscale`, `none` 과 https:// 주소도 됩니다.)\ny 또는 n 으로 답하세요:",
        );
    }
    lang.pick(
        "Set up the MCP address that chat apps (ChatGPT, Claude, Grok) are given?\nIt is an address on the internet (the outside address) that reaches tenawa on this computer. Anyone who reaches it can ask to connect, but a request without a connection you approved is refused.\n  y) yes: with Tailscale or Cloudflare, when this computer has one of them\n  n) no: no outside address\n(The older words `auto`, `tailscale`, `cloudflare`, `none` and an https:// address work too.)\nAnswer y or n:",
        "챗 앱(ChatGPT·Claude·Grok)에 등록할 MCP 주소를 만들까요?\n인터넷에서 이 컴퓨터의 tenawa 에 닿는 주소(바깥 주소)입니다. 그 주소에 닿는 누구나 연결을 요청할 수 있지만, 내가 승인하지 않은 요청은 거절됩니다.\n  y) 네: 이 컴퓨터에 Tailscale 이나 Cloudflare 가 있으면 그것으로 만듭니다\n  n) 아니요: 바깥 주소를 두지 않습니다\n(옛 낱말 `auto`, `tailscale`, `cloudflare`, `none` 과 https:// 주소도 됩니다.)\ny 또는 n 으로 답하세요:",
    )
}

/// The capture question.
pub(super) fn capture_question(lang: Lang) -> &'static str {
    lang.pick(
        "Open new terminal windows as sessions tenawa can see? (adds one line to your shell's start file) [y/n]",
        "새 터미널 창을 tenawa 가 볼 수 있는 세션으로 열까요? (셸 시작 파일에 한 줄을 더합니다) [y/n]",
    )
}

/// The start-mode question: `now` is what the settings hold. An empty
/// answer leaves it as it is.
pub(super) fn start_mode_question(lang: Lang, now: Option<StartMode>) -> String {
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
pub(super) fn start_mode_answer(word: &str) -> Option<StartMode> {
    match word {
        "1" => Some(StartMode::Ask),
        "2" => Some(StartMode::Bypass),
        older => StartMode::parse(older),
    }
}

/// The line before the outside-address question about Tailscale's port 443
/// (`taken`: what the look came to), or `None` when there is nothing to
/// say: the port is not taken.
pub(super) fn port_443_line(lang: Lang, taken: &Result<bool, String>) -> Option<String> {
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

/// What setup found on this computer and what it will do whatever is
/// answered: `engine` is where an engine program was found (as shown), if
/// one was; `folder` is where an engine would be put. Made from looks that
/// run nothing.
pub(super) fn intro_text(lang: Lang, engine: Option<&str>, folder: &str, known: Known) -> String {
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
pub(super) fn resolve(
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
    // An engine that is not there, on Windows: with nobody to ask, running `setup` is the consent, as on the
    // other systems, and what is downloaded is named first; a person at the terminal is asked.
    if known.engine_to_install {
        if keyboard.is_none() {
            show_intro(&mut intro, out);
        } else {
            let question = windows::engine_question(lang);
            let asked = ask(&mut keyboard, out, &mut intro, question, false, capture_answer);
            if !matches!(asked, Asked::Answer(true)) {
                return Err(Stop::NoEngine);
            }
        }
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
                let question = address_question(lang, known.no_cloudflare);
                match ask(&mut keyboard, out, &mut intro, question, false, address_answer) {
                    Asked::Answer(choice) => AddressPlan::Make(choice),
                    _ => {
                        no_address = true;
                        AddressPlan::Keep
                    }
                }
            }
        }
    };
    // Typed at the question, too: refused with its reason, before anything is changed.
    if known.no_cloudflare && address == AddressPlan::Make(AddressChoice::Cloudflare) {
        return Err(Stop::Refused(windows::cloudflare_refused(lang)));
    }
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
        install_engine: known.engine_to_install,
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

/// What is said when nobody can be asked and answers are missing.
pub(super) fn missing_sentence(lang: Lang, options: &[&str]) -> String {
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
