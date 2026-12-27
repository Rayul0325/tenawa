//! What `tenawa-setup` reports, said in the person's language.
//!
//! The library returns typed reasons; the setup commands (`setup`,
//! `capture on|off`, `address set`, `uninstall`) say them here, in English
//! and in Korean. English is the library's own wording, except for a
//! start-up file, whose path is shown the way the rest of the message shows
//! it (`~/...`).
//!
//! What stays as it came: the words of another program (`tailscale`,
//! `cloudflared`, `launchctl`, `systemctl`, `codesign`, `tar`), of the
//! operating system, and of the store, which stand inside these sentences.

use crate::lang::Lang;
use tenawa_core::engine::MIN_VERSION;
use tenawa_setup::{
    AddressError, AutoStartError, EngineError, Harm, LoaderProblem, NoAddress, OffAgain, OffFailure, Place,
    PurgeError, Shared443, ShellFileError, Unreadable, UnreadableWhy, Withheld, ended,
};

/// Why the setup record cannot be read: a clause without a period at its end
/// (what the system said stands as it came).
pub(crate) fn unreadable(lang: Lang, record: &Unreadable) -> String {
    match lang {
        Lang::En => record.to_string(),
        Lang::Ko => format!(
            "준비 기록 (tenawa 자료 폴더의 `setup-made`) 을 읽을 수 없습니다: {}",
            unreadable_why(record.why())
        ),
    }
}

/// Why the record cannot be read, in Korean; what the system said stands as it came.
fn unreadable_why(why: &UnreadableWhy) -> String {
    match why {
        UnreadableWhy::NotText => "글이 아닌 바이트가 들어 있습니다".to_string(),
        UnreadableWhy::System(said) => said.clone(),
        UnreadableWhy::Line(number) => format!("{number}번째 줄을 알아들을 수 없습니다"),
    }
}

/// Why a text is not an outside address.
pub(crate) fn address(lang: Lang, error: &AddressError) -> String {
    match (lang, error) {
        (Lang::En, error) => error.to_string(),
        (Lang::Ko, AddressError::NotEncrypted) => {
            "바깥 주소는 암호화된 주소(https://...)여야 합니다. 암호화되지 않은 주소는 받지 않습니다."
                .to_string()
        }
        (Lang::Ko, AddressError::NotPlain) => {
            "바깥 주소는 `https://<호스트>[:포트][/경로]` 뿐입니다. 사용자 이름, `?`, `#` 는 쓸 수 없습니다."
                .to_string()
        }
        (Lang::Ko, AddressError::BadHost(host)) => {
            format!("바깥 주소의 `{host}` 는 호스트 이름도 IPv4 주소도 아닙니다.")
        }
        (Lang::Ko, AddressError::BadPort(port)) => {
            format!("바깥 주소의 `{port}` 는 포트가 아닙니다 (1 부터 65535 까지의 숫자).")
        }
        (Lang::Ko, AddressError::NotOutside(host)) => format!(
            "`{host}` 는 이 컴퓨터 자신입니다. 바깥 주소는 바깥에서 닿을 수 있어야 합니다. 이 컴퓨터로 넘겨 주는 터널의 주소를 적으세요."
        ),
    }
}

/// Whether an address is a plain `https://` one that may be printed.
fn plain(address: &str) -> bool {
    crate::remote::address::outside_parts(address).is_some()
}

/// Why turning a tunnel on gave no address: a clause without a period at
/// its end, to go on with in a sentence.
pub(crate) fn no_address(lang: Lang, reason: &NoAddress) -> String {
    let said = match (lang, reason) {
        (_, NoAddress::AfterTurnedOn { reason, funnel }) => {
            format!("{}. {}", no_address(lang, reason), off_again(lang, funnel))
        }
        // The address is what the tunnel reported (Tailscale's own status can
        // hold a path with a query): only a plain one is printed.
        (Lang::En, NoAddress::Unusable(address)) => match plain(address) {
            true => format!("the address the tunnel reported (`{address}`) cannot be used as an outside address"),
            false => "the address the tunnel reported cannot be used as an outside address (it is not a plain `https://` address, so it is not shown)".to_string(),
        },
        (Lang::Ko, NoAddress::Unusable(address)) => match plain(address) {
            true => format!("터널이 알려 준 주소 (`{address}`) 는 바깥 주소로 쓸 수 없습니다"),
            false => "터널이 알려 준 주소는 바깥 주소로 쓸 수 없습니다 (평범한 `https://` 주소가 아니어서 보여 주지 않습니다)".to_string(),
        },
        (Lang::En, reason) => reason.to_string(),
        (Lang::Ko, NoAddress::NotInstalled(name)) => format!("PATH 에서 `{name}` 을 찾지 못했습니다"),
        (Lang::Ko, NoAddress::PortNotFixed) => {
            "원격 입구에 고정 포트가 없어 (설정의 `[remote] port = 0`) 넘겨 줄 곳이 없습니다".to_string()
        }
        (Lang::Ko, NoAddress::TailscaleNotReady(said)) => format!("Tailscale 에 물어볼 수 없었습니다: {said}"),
        (Lang::Ko, NoAddress::TailscaleNotRunning(state)) => {
            format!("Tailscale 이 실행 중이 아닙니다 (상태 `{state}`). 켜고 로그인한 뒤 다시 실행하세요")
        }
        (Lang::Ko, NoAddress::MayBeOn { command, status, by_hand }) => {
            let command = command.as_ref().map(|said| format!(" (명령: {})", ended(said))).unwrap_or_default();
            format!(
                "Tailscale 이 Funnel 을 켰는지 알 수 없습니다{command}: 그 뒤에 물어볼 수 없었습니다 ({}). 그 funnel 은 준비 기록에 적어 두었으므로 나중에 `tenawa setup` 이나 `tenawa uninstall` 이 정리합니다. 확인: `tailscale funnel status`. 직접 끄려면: `{by_hand}`",
                ended(status)
            )
        }
        (Lang::Ko, NoAddress::TailscaleBusy) => {
            "Tailscale 이 이 컴퓨터의 443 포트로 이미 다른 것을 내보내고 있습니다. tenawa 는 그것을 바꾸지 않습니다"
                .to_string()
        }
        (Lang::Ko, NoAddress::TailscaleRefused(said)) => format!("Tailscale 이 Funnel 을 켜지 않았습니다: {said}"),
        (Lang::Ko, NoAddress::CloudflareNeedsHostname) => {
            "Cloudflare 터널에는 내 영역 안의 호스트 이름이 필요합니다 (`--cloudflare-hostname <이름>`)".to_string()
        }
        (Lang::Ko, NoAddress::NotAHostName(name)) => format!("`{name}` 는 호스트 이름이 아닙니다"),
        (Lang::Ko, NoAddress::CloudflareNotReady(said)) => format!(
            "cloudflared 가 로그인되어 있지 않거나 터널 목록을 읽지 못했습니다 (`cloudflared tunnel login` 을 실행하세요): {said}"
        ),
        (Lang::Ko, NoAddress::CloudflareRefused(said)) => {
            format!("cloudflared 가 터널을 만들지 못했습니다: {said}")
        }
        (Lang::Ko, NoAddress::CloudflareElsewhere(id)) => format!(
            "`tenawa` 라는 Cloudflare 터널이 계정에 이미 있지만 ({id}) 그 인증 파일이 이 컴퓨터에 없습니다 (~/.cloudflared/{id}.json). 다른 컴퓨터에서 만든 터널입니다. 그 터널을 쓰는 컴퓨터가 더 없다면 지우고 (`cloudflared tunnel delete tenawa`) 준비 명령을 다시 실행하세요. 아니면 여기서는 Tailscale 을 쓰거나 주소를 직접 적으세요 (`tenawa address set https://...`)"
        ),
        (Lang::Ko, NoAddress::Files(problem)) => format!("터널의 파일을 쓰지 못했습니다: {problem}"),
        (Lang::Ko, NoAddress::RecordUnreadable(record)) => {
            format!("{}. 그래서 아무것도 켜지 않았습니다", unreadable(lang, record))
        }
        (Lang::Ko, NoAddress::OldFunnel { problem, by_hand }) => format!(
            "준비 명령은 새 funnel 을 켜기 전에 이전에 켠 자기 funnel 을 끄려고 `{by_hand}` 를 실행했지만 실패했습니다 ({}). 그래서 아무것도 켜지 않았고, 준비 기록에는 그 funnel 이 그대로 적혀 있습니다. 그 명령을 직접 실행한 뒤 준비 명령을 다시 실행하세요",
            ended(&why_not_off(lang, problem))
        ),
    };
    ended(&said).to_string()
}

/// What follows the sentence about Tailscale's port 443 being in use, from
/// what the status says about the three lines tenawa needs under a path
/// (`shared`): the lines that are missing, for the person to run, or why
/// none are shown. Starts with a space; empty where there is nothing to say.
/// Setup never runs these lines, and says so: Funnel is switched on per host
/// and port, not per path. That the commands worked is claimed no wider
/// than it is known: by hand, once, on one Mac.
pub(crate) fn shared_lines(lang: Lang, shared: &Shared443) -> String {
    match shared {
        Shared443::NothingToAdd => String::new(),
        Shared443::Lines { host, present, commands } => {
            let lines: String = commands.iter().map(|command| format!("\n  {command}")).collect();
            let found = match (present.is_empty(), lang) {
                (true, Lang::En) => "none of the three is there".to_string(),
                (true, Lang::Ko) => "셋 가운데 있는 것이 없습니다".to_string(),
                (false, Lang::En) => {
                    format!("{} of the three are there ({})", present.len(), present.join(", "))
                }
                (false, Lang::Ko) => {
                    format!("셋 가운데 {} 개가 있습니다 ({})", present.len(), present.join(", "))
                }
            };
            match lang {
                Lang::En => format!(
                    " To use a path of this port 443, tenawa needs three Tailscale lines, all or none: {found}. Setup does not add them. Port 443 of {host} is already open to the internet, so a line for one more path opens nothing else on it. Run these yourself, or tell your agent to:{lines}\nThen run `tenawa setup` again: it finds the three lines and writes the address https://{host}/tenawa. These are the commands of the form that worked by hand once, on one Mac; setup has never run them."
                ),
                Lang::Ko => format!(
                    " 이 443 포트의 경로 하나를 쓰려면 tenawa 에 Tailscale 줄 셋이 모두 있어야 합니다. {found}. 준비 명령은 그 줄을 더하지 않습니다. {host} 의 443 은 이미 인터넷에 열려 있어서, 경로 하나를 더하는 줄이 그 포트의 다른 것을 더 열지는 않습니다. 직접 실행하거나 에이전트에게 실행하라고 하세요:{lines}\n그 뒤 `tenawa setup` 을 다시 실행하면 세 줄을 알아보고 주소 https://{host}/tenawa 를 적습니다. 이 명령은 손으로 한 번, 맥 한 대에서 된 모양 그대로이고, 준비 명령이 직접 실행해 본 적은 없습니다."
                ),
            }
        }
        Shared443::Withheld(why) => {
            let (en, ko) = withheld_reason(why);
            match lang {
                Lang::En => format!(
                    " No Tailscale lines are shown for it: {en}. (Tailscale switches Funnel on per host and port, not per path, so a line added to a 443 that is not open to the internet already would open everything on it. Setup adds no line.)"
                ),
                Lang::Ko => format!(
                    " 그래서 Tailscale 줄은 보여 드리지 않습니다: {ko}. (Tailscale 의 Funnel 은 경로가 아니라 호스트와 포트마다 켜지므로, 아직 인터넷에 열려 있지 않은 443 에 줄을 더하면 그 포트의 모든 것이 열립니다. 준비 명령은 줄을 더하지 않습니다.)"
                ),
            }
        }
    }
}

/// Why the lines are not shown, in English and Korean, as a clause.
fn withheld_reason(why: &Withheld) -> (String, String) {
    match why {
        Withheld::NotHttps => (
            "port 443 is not served as HTTPS by Tailscale".to_string(),
            "Tailscale 이 443 을 HTTPS 로 내보내고 있지 않습니다".to_string(),
        ),
        Withheld::NoHost => (
            "no single host name could be read from what Tailscale serves on 443".to_string(),
            "Tailscale 이 443 으로 내보내는 것에서 호스트 이름 하나를 읽어 낼 수 없습니다".to_string(),
        ),
        Withheld::SeveralHosts(count) => (
            format!("{count} host names are served on 443, and which one is meant is not known"),
            format!("443 으로 호스트 이름 {count} 개가 내보내지고 있어 어느 것을 뜻하는지 알 수 없습니다"),
        ),
        Withheld::NotPublic { host } => (
            format!(
                "port 443 of {host} is not open to the internet (Funnel is off for it: it is used inside your tailnet only)"
            ),
            format!(
                "{host} 의 443 은 인터넷에 열려 있지 않습니다 (Funnel 이 꺼져 있고 tailnet 안에서만 쓰입니다)"
            ),
        ),
        Withheld::Taken { host, paths } if paths.len() == 1 => (
            format!(
                "{} of {host} already serves something else, and a line for it would replace that",
                paths.join(", ")
            ),
            format!(
                "{host} 의 {} 은 이미 다른 것을 내보내고 있어, 그 줄을 더하면 그것을 바꾸게 됩니다",
                paths.join(", ")
            ),
        ),
        Withheld::Taken { host, paths } => (
            format!(
                "{} of {host} already serve something else, and lines for them would replace those",
                paths.join(", ")
            ),
            format!(
                "{host} 의 {} 은 이미 다른 것을 내보내고 있어, 그 줄들을 더하면 그것들을 바꾸게 됩니다",
                paths.join(", ")
            ),
        ),
    }
}

/// What became of a funnel that was turned off again, or could not be.
fn off_again(lang: Lang, funnel: &OffAgain) -> String {
    match (lang, funnel) {
        (Lang::En, funnel) => funnel.to_string(),
        (Lang::Ko, OffAgain::Off) => "준비 명령이 방금 켠 funnel 은 다시 껐습니다.".to_string(),
        (Lang::Ko, OffAgain::StillOn { problem, by_hand }) => format!(
            "준비 명령이 방금 켠 funnel 을 다시 끄지 못했습니다 ({}). 아직 켜져 있을 수 있고 준비 기록에 남아 있으므로, 나중에 `tenawa setup` 이나 `tenawa uninstall` 이 끕니다. 직접 끄려면: `{by_hand}`.",
            ended(&why_not_off(lang, problem))
        ),
    }
}

/// Why a funnel is not off: the tool's own words where its command said why.
fn why_not_off(lang: Lang, why: &OffFailure) -> String {
    match why {
        OffFailure::NotTurnedOff(said) => said.clone(),
        other => off_failure(lang, other),
    }
}

/// Why what setup turned on could not be turned off: a clause without a
/// period at its end.
pub(crate) fn off_failure(lang: Lang, why: &OffFailure) -> String {
    let said = match (lang, why) {
        (Lang::En, why) => why.to_string(),
        (Lang::Ko, OffFailure::NotInstalled(name)) => format!("PATH 에서 `{name}` 을 찾지 못했습니다"),
        (Lang::Ko, OffFailure::NotAsked(said)) => format!("Tailscale 에 물어볼 수 없었습니다: {said}"),
        (Lang::Ko, OffFailure::NotTurnedOff(said)) => {
            format!("Tailscale 이 Funnel 을 끄지 않았습니다: {said}")
        }
        (Lang::Ko, OffFailure::StillThere) => {
            "`tailscale` 은 정상으로 끝났지만 funnel 이 그대로 있습니다".to_string()
        }
        (Lang::Ko, OffFailure::NotConfirmed(why)) => format!("funnel 이 꺼졌는지 알 수 없습니다: {why}"),
        (Lang::Ko, OffFailure::TailscaleNotRunning(state)) => format!(
            "Tailscale 이 실행 중이 아닙니다 (상태 `{state}`). 그때는 funnel 이 설정되어 있어도 보이지 않습니다"
        ),
        (Lang::Ko, OffFailure::EntryNotUnloaded { entry, problem }) => {
            format!(
                "자동 시작 등록 `{entry}` 을 내리지 못해 ({}) 그대로 두었습니다",
                loader_problem(lang, problem)
            )
        }
        (Lang::Ko, OffFailure::EntryFileLeft(said)) => said.clone(),
        (Lang::Ko, OffFailure::RecordUnreadable(record)) => unreadable(lang, record),
    };
    ended(&said).to_string()
}

/// What may be claimed of a tunnel that could not be turned off (`why`), to
/// go on with in a sentence ("It ... , so", "... 으므로"): that it **is**
/// still on only where the code knows it, which is where the tool said
/// that the tunnel is on and then did not turn it off. In every other case
/// it **may** still be on: the tool is not there or could not be asked, or
/// the tunnel's auto-start entry could not be taken away (an entry that is
/// in place, or loaded, is not known to be running). (An entry that is
/// unloaded and whose file is left, [`OffFailure::EntryFileLeft`], is off:
/// the sentences say that in words of their own.)
pub(crate) fn still_on(lang: Lang, why: &OffFailure) -> &'static str {
    match (matches!(why, OffFailure::NotTurnedOff(_) | OffFailure::StillThere), lang) {
        (true, Lang::En) => "is still on",
        (false, Lang::En) => "may still be on",
        (true, Lang::Ko) => "아직 켜져 있",
        (false, Lang::Ko) => "아직 켜져 있을 수 있",
    }
}

/// Why an auto-start entry could not be written or taken away: a clause
/// without a period at its end.
pub(crate) fn auto_start(lang: Lang, error: &AutoStartError) -> String {
    match (lang, error) {
        (Lang::En, error) => error.to_string(),
        (Lang::Ko, AutoStartError::Unwritable(word)) => {
            format!("`{word}` 는 자동 시작 등록에 적을 수 없습니다 (제어 문자가 들어 있습니다)")
        }
        (Lang::Ko, AutoStartError::Io { .. }) => error.to_string(),
        (Lang::Ko, AutoStartError::RecordUnreadable(record)) => {
            format!("{}. 그래서 아무것도 쓰거나 올리지 않았습니다", unreadable(lang, record))
        }
        (Lang::Ko, AutoStartError::NotUnloaded { entry, problem }) => {
            format!(
                "자동 시작 등록 `{entry}` 을 내리지 못해 ({}) 그대로 두었습니다",
                loader_problem(lang, problem)
            )
        }
        (Lang::Ko, AutoStartError::Unsupported) => {
            "자동 시작은 윈도우에서 아직 지원하지 않습니다".to_string()
        }
    }
}

/// Why the service manager's program did not do what it was asked: a
/// clause to stand inside a sentence. That the program is not there is
/// said in the person's language; what the program itself said stays as it
/// came.
pub(crate) fn loader_problem(lang: Lang, problem: &LoaderProblem) -> String {
    match (lang, problem) {
        (Lang::En, problem) => problem.to_string(),
        (Lang::Ko, LoaderProblem::NotFound(name)) => format!("PATH 에서 `{name}` 을 찾지 못했습니다"),
        (Lang::Ko, LoaderProblem::Said(said)) => said.clone(),
        (Lang::Ko, LoaderProblem::RecordUnreadable { asked, record }) => format!(
            "{}. 그리고 준비 명령이 그 유닛을 켜 두었는지 알려 주는 준비 기록을 읽을 수 없습니다 ({})",
            loader_problem(lang, asked),
            unreadable_why(record.why())
        ),
    }
}

/// Why a start-up file was not changed: a clause without a period at its
/// end. Paths are shown as everywhere in these commands (`~/...`).
pub(crate) fn shell_file(lang: Lang, place: &Place<'_>, error: &ShellFileError) -> String {
    let shown = |path: &std::path::Path| place.shown(path);
    match (error, lang) {
        (ShellFileError::TakenBack(problem) | ShellFileError::NotTakenBack { problem, .. }, _) => {
            shell_file(lang, place, problem)
        }
        (ShellFileError::NoLine(program), Lang::En) => {
            format!(
                "the path of the tenawa program ({}) cannot be written into a shell line",
                program.display()
            )
        }
        (ShellFileError::NoLine(program), Lang::Ko) => {
            format!("tenawa 프로그램의 경로 ({}) 는 셸 줄에 적을 수 없습니다", program.display())
        }
        (ShellFileError::NotText(file), Lang::En) => format!("{} is not a text file", shown(file)),
        (ShellFileError::NotText(file), Lang::Ko) => format!("{} 는 텍스트 파일이 아닙니다", shown(file)),
        (ShellFileError::BrokenLink(file), Lang::En) => {
            format!("{} is a link to a file that is not there", shown(file))
        }
        (ShellFileError::BrokenLink(file), Lang::Ko) => {
            format!("{} 는 없는 파일을 가리키는 링크입니다", shown(file))
        }
        (ShellFileError::NotAFile(file), Lang::En) => format!("{} is not a file", shown(file)),
        (ShellFileError::NotAFile(file), Lang::Ko) => format!("{} 는 파일이 아닙니다", shown(file)),
        (ShellFileError::NotRewritten { file, why }, Lang::En) => {
            format!("{} {why}, so tenawa does not rewrite it", shown(file))
        }
        (ShellFileError::NotRewritten { file, why }, Lang::Ko) => match why {
            Harm::OtherOwner(uid) => {
                format!(
                    "{} 는 다른 사용자의 파일이라 (사용자 번호 {uid}) tenawa 가 다시 쓰지 않습니다",
                    shown(file)
                )
            }
            Harm::HardLinks(links) => format!(
                "{} 에 하드 링크가 {links} 개 있어 다시 쓰면 서로 갈라지므로 tenawa 가 다시 쓰지 않습니다",
                shown(file)
            ),
            Harm::ReadOnly => format!("{} 는 읽기 전용이라 tenawa 가 다시 쓰지 않습니다", shown(file)),
        },
        (ShellFileError::ReadOnlyFolder { file, folder }, Lang::En) => {
            format!("{} cannot be written: its folder {} is read-only", shown(file), shown(folder))
        }
        (ShellFileError::ReadOnlyFolder { file, folder }, Lang::Ko) => {
            format!("{} 을 쓸 수 없습니다. 그 폴더 {} 가 읽기 전용입니다", shown(file), shown(folder))
        }
        (ShellFileError::KeepsChanging(file), Lang::En) => format!(
            "{} keeps changing while tenawa rewrites it (another program writes it too), so it was left as it is",
            shown(file)
        ),
        (ShellFileError::KeepsChanging(file), Lang::Ko) => format!(
            "{} 가 tenawa 가 다시 쓰는 동안 계속 바뀌어 (다른 프로그램도 이 파일을 쓰고 있습니다) 그대로 두었습니다",
            shown(file)
        ),
        (ShellFileError::Io { path, source }, Lang::En) => {
            format!("{} could not be read or written: {source}", shown(path))
        }
        (ShellFileError::Io { path, source }, Lang::Ko) => {
            format!("{} 을 읽거나 쓰지 못했습니다: {source}", shown(path))
        }
        (ShellFileError::Record(source), Lang::En) => {
            format!("the setup record could not be written: {source}")
        }
        (ShellFileError::Record(source), Lang::Ko) => format!("준비 기록을 쓰지 못했습니다: {source}"),
        (ShellFileError::RecordUnreadable(record), Lang::En) => {
            format!("{}, so no start-up file was looked at or changed", unreadable(lang, record))
        }
        (ShellFileError::RecordUnreadable(record), Lang::Ko) => {
            format!("{}. 그래서 시작 파일은 살펴보지도 바꾸지도 않았습니다", unreadable(lang, record))
        }
    }
}

/// Why there is no engine setup can go on with: whole sentences.
pub(crate) fn engine(lang: Lang, error: &EngineError) -> String {
    let nothing = "아무것도 설치하지 않았습니다.";
    match (lang, error) {
        (Lang::En, error) => error.to_string(),
        (Lang::Ko, EngineError::TooOld { program, version }) => format!(
            "{} 의 엔진은 버전 {version} 입니다. tenawa 에는 {MIN_VERSION} 이상이 필요합니다.",
            program.display()
        ),
        (Lang::Ko, EngineError::NotTheEngine { program, said }) => {
            format!("`{}` 은 엔진이 아닙니다. 버전을 물었더니 `{said}` 라고 답했습니다.", program.display())
        }
        (Lang::Ko, EngineError::NoAnswer { program, problem }) => {
            format!("{} 의 엔진에 버전을 물어볼 수 없었습니다: {problem}.", program.display())
        }
        (Lang::Ko, EngineError::Fetch { what, url, problem }) => {
            // (`what` is one of the two things an install fetches.)
            let what =
                if what.contains("release list") { "엔진의 배포 목록" } else { "엔진 빌드" };
            format!("{what} ({url}) 을 받지 못했습니다: {problem}.")
        }
        (Lang::Ko, EngineError::Manifest { url, problem }) => {
            format!("엔진의 배포 목록 ({url}) 을 쓸 수 없습니다: {problem}.")
        }
        (Lang::Ko, EngineError::Integrity { expected, found }) => format!(
            "받은 엔진 빌드가 배포 목록에 적힌 것과 다릅니다 (SHA-256 {found}, 적힌 값 {expected}). {nothing}"
        ),
        (Lang::Ko, EngineError::NoUnpacker) => {
            format!("엔진을 설치하려면 빌드를 풀 `tar` 가 필요한데 PATH 에서 찾지 못했습니다. {nothing}")
        }
        (Lang::Ko, EngineError::NoChecker(name)) => format!(
            "macOS 에서는 엔진의 설치 프로그램이 하듯이 설치 전에 엔진 빌드의 서명을 확인하는데, 그러려면 `{name}` 이 필요합니다. PATH 에서 찾지 못했습니다. {nothing}"
        ),
        (Lang::Ko, EngineError::Unpack(said)) => format!("엔진 빌드를 풀지 못했습니다: {said}. {nothing}"),
        (Lang::Ko, EngineError::NotSigned(said)) => format!(
            "엔진 빌드가 앱 번들의 서명 확인을 통과하지 못했습니다 ({said}). Herdr 가 서명한 빌드만 설치합니다. {nothing}"
        ),
        (Lang::Ko, EngineError::DoesNotRun(said)) => {
            format!("엔진 빌드가 이 컴퓨터에서 돌지 않습니다 (버전을 물었더니: {said}). {nothing}")
        }
        (Lang::Ko, EngineError::Stage(problem)) => {
            format!("엔진을 설치할 tenawa 의 폴더를 준비하지 못했습니다: {problem}. {nothing}")
        }
        (Lang::Ko, EngineError::StaleStage { folder, problem }) => format!(
            "이전 엔진 설치 시도가 {} 에 남긴 것을 지우지 못했고 ({problem}), 그것을 다시 쓰지 않습니다. 그 폴더를 지운 뒤 준비 명령을 다시 실행하세요. {nothing}",
            folder.display()
        ),
        (Lang::Ko, EngineError::Bundle(said)) => format!(
            "엔진의 앱 번들을 설치하지 못했습니다. 빌드에 들어 있는 프로그램을 엔진의 설치 프로그램이 하는 방식으로 (`herdr-core --hc-install-bundle`) 실행했는데: {said}. 준비를 멈췄습니다. 그 명령이 멈추기 전에 놓은 것이 있다면 그대로 두었습니다."
        ),
        (Lang::Ko, EngineError::Install(problem)) => format!("엔진 설치에 실패했습니다: {problem}."),
        (Lang::Ko, EngineError::NothingInstalled(program)) => {
            format!("엔진 설치가 끝났지만 {} 에 엔진이 없습니다.", program.display())
        }
    }
}

/// Why nothing was deleted, or what stopped the deleting: whole sentences.
pub(crate) fn purge(lang: Lang, error: &PurgeError) -> String {
    let nothing = "아무것도 지우지 않았습니다.";
    match (lang, error) {
        (Lang::En, error) => error.to_string(),
        (Lang::Ko, PurgeError::HoldsEngine { folder, engine }) => {
            format!("{} 안에 엔진이 있어 ({}) 지우지 않습니다. {nothing}", folder.display(), engine.display())
        }
        (Lang::Ko, PurgeError::HoldsHome(folder)) => {
            format!("{} 는 홈 폴더이거나 홈 폴더를 담고 있어 지우지 않습니다. {nothing}", folder.display())
        }
        (Lang::Ko, PurgeError::IsRoot(folder)) => {
            format!("{} 는 `/` 라서 지우지 않습니다. {nothing}", folder.display())
        }
        (Lang::Ko, PurgeError::IsLink(folder)) => format!(
            "{} 는 심볼릭 링크입니다. 링크가 가리키는 곳은 tenawa 가 지울 것이 아닙니다. {nothing}",
            folder.display()
        ),
        (Lang::Ko, PurgeError::HasParentParts(folder)) => format!(
            "{} 는 이름에 `..` 가 들어 있습니다. tenawa 는 그렇게 적힌 폴더를 지우지 않습니다. {nothing}",
            folder.display()
        ),
        (Lang::Ko, PurgeError::NotAFolder(folder)) => {
            format!("{} 는 폴더가 아닙니다. {nothing}", folder.display())
        }
        (Lang::Ko, PurgeError::RecordUnreadable(record)) => {
            format!("{}. {nothing}", unreadable(lang, record))
        }
        (Lang::Ko, PurgeError::Io { .. } | PurgeError::Stopped { .. }) => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tenawa_core::names::Dirs;
    use tenawa_setup::{Platform, System};

    #[test]
    fn an_address_a_tunnel_reported_is_printed_only_when_it_is_plain() {
        for lang in [Lang::En, Lang::Ko] {
            let odd =
                no_address(lang, &NoAddress::Unusable("https://box.example/path?key=fake-key-word".into()));
            assert!(!odd.contains("fake-") && !odd.contains("box.example"), "{odd}");
            // (The Korean one exists, and ends without a period, like every other.)
            assert_eq!(korean(&odd), lang == Lang::Ko, "{odd}");
            assert!(!odd.ends_with('.'), "{odd}");
            let plain = no_address(lang, &NoAddress::Unusable("https://localhost".into()));
            assert!(plain.contains("`https://localhost`"), "{plain}");
        }
    }

    /// Whether a text holds Korean writing.
    fn korean(text: &str) -> bool {
        text.chars().any(|letter| ('가'..='힣').contains(&letter))
    }

    #[test]
    fn every_reason_the_library_gives_is_said_in_korean_too() {
        let io = || std::io::Error::other("disk full");
        let path = || PathBuf::from("/h/x");

        let addresses = [
            AddressError::NotEncrypted,
            AddressError::NotPlain,
            AddressError::BadHost("a..b".into()),
            AddressError::BadPort("x".into()),
            AddressError::NotOutside("localhost".into()),
        ];
        for error in &addresses {
            assert_eq!(address(Lang::En, error), error.to_string());
            assert!(korean(&address(Lang::Ko, error)), "{error:?}");
        }

        let tunnels = [
            NoAddress::NotInstalled("tailscale"),
            NoAddress::PortNotFixed,
            NoAddress::TailscaleNotReady("stopped".into()),
            NoAddress::TailscaleNotRunning("Stopped".into()),
            NoAddress::MayBeOn {
                command: Some("no".into()),
                status: "no".into(),
                by_hand: "tailscale".into(),
            },
            NoAddress::TailscaleBusy,
            NoAddress::TailscaleRefused("no".into()),
            NoAddress::CloudflareNeedsHostname,
            NoAddress::NotAHostName("x".into()),
            NoAddress::CloudflareNotReady("no".into()),
            NoAddress::CloudflareRefused("no".into()),
            NoAddress::CloudflareElsewhere("6ff4".into()),
            NoAddress::Files("disk full".into()),
            NoAddress::Unusable("https://localhost".into()),
            NoAddress::AfterTurnedOn { reason: Box::new(NoAddress::TailscaleBusy), funnel: OffAgain::Off },
            NoAddress::AfterTurnedOn {
                reason: Box::new(NoAddress::TailscaleBusy),
                funnel: OffAgain::StillOn {
                    problem: OffFailure::NotTurnedOff("Tailscale is stopped.".into()),
                    by_hand: "tailscale funnel off".into(),
                },
            },
        ];
        for reason in &tunnels {
            assert_eq!(no_address(Lang::En, reason), ended(&reason.to_string()), "{reason:?}");
            let said = no_address(Lang::Ko, reason);
            assert!(korean(&said) && !said.ends_with('.'), "{reason:?}: {said}");
        }
        // The Korean of a funnel turned off again says both things in Korean. What the tool
        // said stands in it without the period it ended with, in either language.
        let said = no_address(Lang::Ko, &tunnels[15]);
        assert!(
            said.contains("다른 것을 내보내고")
                && said.contains("다시 끄지 못했습니다 (Tailscale is stopped). 아직"),
            "{said}"
        );
        assert!(said.contains("`tailscale funnel off`"), "{said}");
        let said = no_address(Lang::En, &tunnels[15]);
        assert!(
            said.contains("could not be turned off again (Tailscale is stopped): it may still"),
            "{said}"
        );

        let failures = [
            OffFailure::NotInstalled("tailscale"),
            OffFailure::NotAsked("stopped".into()),
            OffFailure::NotTurnedOff("stopped".into()),
            OffFailure::EntryNotUnloaded {
                entry: "tenawa.tunnel".into(),
                problem: LoaderProblem::Said("busy".into()),
            },
            OffFailure::EntryNotUnloaded {
                entry: "tenawa.tunnel".into(),
                problem: LoaderProblem::NotFound("launchctl"),
            },
            OffFailure::StillThere,
            OffFailure::NotConfirmed("stopped".into()),
            OffFailure::TailscaleNotRunning("Stopped".into()),
        ];
        for why in &failures {
            assert_eq!(off_failure(Lang::En, why), why.to_string());
            assert!(korean(&off_failure(Lang::Ko, why)), "{why:?}");
        }
        // (What the system said about the entry's file stays as it came.)
        assert_eq!(off_failure(Lang::Ko, &OffFailure::EntryFileLeft("EIO".into())), "EIO");
        // That a tunnel is still on is claimed only where Tailscale said that it is on and
        // did not turn it off; where the tool is not there or could not be asked, or the
        // tunnel's entry could not be taken away, it may be.
        assert_eq!(still_on(Lang::En, &failures[2]), "is still on");
        assert_eq!(still_on(Lang::Ko, &failures[2]), "아직 켜져 있");
        // (The command ended well and the funnel is still served: seen to be on.)
        assert_eq!(still_on(Lang::En, &OffFailure::StillThere), "is still on");
        let unconfirmed = OffFailure::NotConfirmed("stopped".into());
        let not_running = OffFailure::TailscaleNotRunning("Stopped".into());
        for why in [&failures[0], &failures[1], &failures[3], &failures[4], &unconfirmed, &not_running] {
            assert_eq!(still_on(Lang::En, why), "may still be on", "{why:?}");
            assert_eq!(still_on(Lang::Ko, why), "아직 켜져 있을 수 있", "{why:?}");
        }

        let entries = [
            AutoStartError::Unwritable("a\nb".into()),
            AutoStartError::NotUnloaded {
                entry: "tenawa.service".into(),
                problem: LoaderProblem::Said("busy".into()),
            },
            AutoStartError::NotUnloaded {
                entry: "tenawa.service".into(),
                problem: LoaderProblem::NotFound("systemctl"),
            },
            AutoStartError::Unsupported,
        ];
        for error in &entries {
            assert_eq!(auto_start(Lang::En, error), error.to_string());
            assert!(korean(&auto_start(Lang::Ko, error)), "{error:?}");
        }

        // That the service manager's program is not there is said in Korean, also inside the
        // sentence about an entry that was left; what the program said itself stays as it came.
        let (not_found, busy) = (LoaderProblem::NotFound("launchctl"), LoaderProblem::Said("busy".into()));
        assert_eq!(loader_problem(Lang::En, &not_found), "`launchctl` was not found on PATH");
        assert_eq!(loader_problem(Lang::Ko, &not_found), "PATH 에서 `launchctl` 을 찾지 못했습니다");
        for lang in [Lang::En, Lang::Ko] {
            assert_eq!(loader_problem(lang, &busy), "busy");
        }
        assert_eq!(
            off_failure(Lang::Ko, &failures[4]),
            "자동 시작 등록 `tenawa.tunnel` 을 내리지 못해 (PATH 에서 `launchctl` 을 찾지 못했습니다) 그대로 두었습니다"
        );
        assert_eq!(
            auto_start(Lang::Ko, &entries[2]),
            "자동 시작 등록 `tenawa.service` 을 내리지 못해 (PATH 에서 `systemctl` 을 찾지 못했습니다) 그대로 두었습니다"
        );
        assert_eq!(
            auto_start(Lang::Ko, &entries[1]),
            "자동 시작 등록 `tenawa.service` 을 내리지 못해 (busy) 그대로 두었습니다"
        );

        let engines = [
            EngineError::TooOld { program: path(), version: "0.1.2".into() },
            EngineError::NotTheEngine { program: path(), said: "x".into() },
            EngineError::NoAnswer { program: path(), problem: "x".into() },
            EngineError::Fetch {
                what: "The engine's release list",
                url: "https://x".into(),
                problem: tenawa_setup::FetchError::Failed("404".into()),
            },
            EngineError::Manifest { url: "https://x".into(), problem: "x".into() },
            EngineError::Integrity { expected: "a".into(), found: "b".into() },
            EngineError::NoUnpacker,
            EngineError::NoChecker("codesign"),
            EngineError::Unpack("x".into()),
            EngineError::NotSigned("x".into()),
            EngineError::DoesNotRun("x".into()),
            EngineError::Stage("x".into()),
            EngineError::StaleStage { folder: path(), problem: "x".into() },
            EngineError::Bundle("failed: x".into()),
            EngineError::Install("x".into()),
            EngineError::NothingInstalled(path()),
        ];
        for error in &engines {
            assert_eq!(engine(Lang::En, error), error.to_string());
            let said = engine(Lang::Ko, error);
            assert!(korean(&said) && said.ends_with('.'), "{error:?}: {said}");
        }
        // What was not installed is said in Korean wherever English says it.
        for error in engines.iter().filter(|error| error.to_string().contains("Nothing was installed")) {
            assert!(engine(Lang::Ko, error).contains("아무것도 설치하지 않았습니다"), "{error:?}");
        }

        let purges = [
            PurgeError::HoldsEngine { folder: path(), engine: path() },
            PurgeError::HoldsHome(path()),
            PurgeError::IsRoot(path()),
            PurgeError::IsLink(path()),
            PurgeError::HasParentParts(path()),
            PurgeError::NotAFolder(path()),
        ];
        for error in &purges {
            assert_eq!(purge(Lang::En, error), error.to_string());
            assert!(purge(Lang::Ko, error).contains("아무것도 지우지 않았습니다"), "{error:?}");
        }
        assert_eq!(
            purge(Lang::Ko, &PurgeError::Io { path: path(), source: io() }),
            PurgeError::Io { path: path(), source: io() }.to_string()
        );
    }

    #[test]
    fn the_lines_that_are_missing_or_the_reason_for_showing_none_are_said_in_both_languages() {
        let host = || "box.tail1234.ts.net".to_string();
        let lines = Shared443::Lines {
            host: host(),
            present: vec!["/tenawa".to_string()],
            commands: vec!["tailscale funnel --bg --set-path /x http://127.0.0.1:8362/x".to_string()],
        };
        for lang in [Lang::En, Lang::Ko] {
            let said = shared_lines(lang, &lines);
            // The commands one per line, and what to do after them; claimed no wider than known.
            assert!(
                said.contains("\n  tailscale funnel --bg --set-path /x http://127.0.0.1:8362/x"),
                "{lang:?}: {said}"
            );
            assert!(
                said.contains("`tenawa setup`") && said.contains("https://box.tail1234.ts.net/tenawa"),
                "{said}"
            );
            assert_eq!(korean(&said), lang == Lang::Ko, "{lang:?}: {said}");
            assert!(said.starts_with(' '), "{said}");
        }
        assert!(
            shared_lines(Lang::En, &lines)
                .contains("worked by hand once, on one Mac; setup has never run them")
        );
        assert!(shared_lines(Lang::En, &lines).contains("1 of the three are there (/tenawa)"));
        assert_eq!(shared_lines(Lang::En, &Shared443::NothingToAdd), "");
        assert_eq!(shared_lines(Lang::Ko, &Shared443::NothingToAdd), "");
        // Every reason for showing none: said, in both languages, with no command in it.
        for why in [
            Withheld::NotHttps,
            Withheld::NoHost,
            Withheld::SeveralHosts(2),
            Withheld::NotPublic { host: host() },
            Withheld::Taken { host: host(), paths: vec!["/tenawa".to_string()] },
            Withheld::Taken { host: host(), paths: vec!["/tenawa".to_string(), "/x/tenawa".to_string()] },
        ] {
            for lang in [Lang::En, Lang::Ko] {
                let said = shared_lines(lang, &Shared443::Withheld(why.clone()));
                assert!(!said.contains("--set-path") && !said.contains("funnel --bg"), "{why:?}: {said}");
                assert_eq!(korean(&said), lang == Lang::Ko, "{why:?}: {said}");
            }
        }
        // The verb agrees with the number of paths that serve something else.
        let taken = |paths: &[&str]| {
            let paths = paths.iter().map(|path| path.to_string()).collect();
            shared_lines(Lang::En, &Shared443::Withheld(Withheld::Taken { host: host(), paths }))
        };
        let one = taken(&["/tenawa"]);
        assert!(
            one.contains("/tenawa of box.tail1234.ts.net already serves something else, and a line for it would replace that"),
            "{one}"
        );
        let two = taken(&["/tenawa", "/x/tenawa"]);
        assert!(
            two.contains("/tenawa, /x/tenawa of box.tail1234.ts.net already serve something else, and lines for them would replace those"),
            "{two}"
        );
        // Why the lines are not shown: opening one path would open everything on the port.
        let not_public = shared_lines(Lang::En, &Shared443::Withheld(Withheld::NotPublic { host: host() }));
        assert!(
            not_public.contains("not open to the internet")
                && not_public.contains("per host and port, not per path"),
            "{not_public}"
        );
    }

    #[test]
    fn a_start_up_file_is_named_the_same_way_all_through_a_message() {
        let env = |_: &str| None;
        let place = Place {
            home: PathBuf::from("/h"),
            env: &env,
            dirs: Dirs { config: PathBuf::from("/h/config"), data: PathBuf::from("/h/data") },
            program: PathBuf::from("/opt/tenawa"),
            platform: Platform::of("macos", "aarch64").unwrap(),
            uid: 501,
            apps_root: PathBuf::from("/"),
            boundary: &System,
        };
        let file = || PathBuf::from("/h/.zshrc");
        let io = || std::io::Error::other("disk full");
        let problems = [
            ShellFileError::NotText(file()),
            ShellFileError::BrokenLink(file()),
            ShellFileError::NotAFile(file()),
            ShellFileError::NotRewritten { file: file(), why: Harm::ReadOnly },
            ShellFileError::NotRewritten { file: file(), why: Harm::HardLinks(2) },
            ShellFileError::NotRewritten { file: file(), why: Harm::OtherOwner(0) },
            ShellFileError::ReadOnlyFolder { file: file(), folder: PathBuf::from("/h") },
            ShellFileError::Io { path: file(), source: io() },
            ShellFileError::KeepsChanging(file()),
            ShellFileError::TakenBack(Box::new(ShellFileError::NotText(file()))),
            ShellFileError::NotTakenBack {
                problem: Box::new(ShellFileError::NotText(file())),
                left: vec![file()],
            },
        ];
        for problem in &problems {
            for lang in [Lang::En, Lang::Ko] {
                let said = shell_file(lang, &place, problem);
                // As the hint after it names it: `~/.zshrc`, never the full path.
                assert!(said.contains("~/.zshrc") && !said.contains("/h/.zshrc"), "{problem:?}: {said}");
                assert_eq!(korean(&said), lang == Lang::Ko, "{problem:?}: {said}");
            }
        }
        // English is the library's wording but for the path.
        for problem in &problems[..9] {
            assert_eq!(
                shell_file(Lang::En, &place, problem),
                problem.to_string().replace("/h/.zshrc", "~/.zshrc")
            );
        }
        for problem in [ShellFileError::NoLine(PathBuf::from("/opt/te\nnawa")), ShellFileError::Record(io())]
        {
            assert_eq!(shell_file(Lang::En, &place, &problem), problem.to_string());
            assert!(korean(&shell_file(Lang::Ko, &place, &problem)), "{problem:?}");
        }
    }

    #[test]
    fn a_record_that_cannot_be_read_and_a_funnel_nobody_can_name_are_said_in_both_languages() {
        let env = |_: &str| None;
        let place = Place {
            home: PathBuf::from("/h"),
            env: &env,
            dirs: Dirs { config: PathBuf::from("/h/config"), data: PathBuf::from("/h/data") },
            program: PathBuf::from("/opt/tenawa"),
            platform: Platform::of("macos", "aarch64").unwrap(),
            uid: 501,
            apps_root: PathBuf::from("/"),
            boundary: &System,
        };
        let record = || Unreadable::because("Permission denied (os error 13)");
        // The record itself: what the system said stands as it came, in both languages.
        assert!(unreadable(Lang::En, &record()).contains("cannot be read: Permission denied (os error 13)"));
        let ko = unreadable(Lang::Ko, &record());
        assert!(korean(&ko) && ko.contains("Permission denied (os error 13)") && !ko.ends_with('.'), "{ko}");

        // Clauses without a period at their end.
        let clauses = [
            NoAddress::RecordUnreadable(record()),
            NoAddress::OldFunnel {
                problem: OffFailure::NotTurnedOff("stopped.".into()),
                by_hand: FUNNEL_OFF.into(),
            },
        ];
        for reason in &clauses {
            assert_eq!(no_address(Lang::En, reason), ended(&reason.to_string()), "{reason:?}");
            let said = no_address(Lang::Ko, reason);
            assert!(korean(&said) && !said.ends_with('.'), "{reason:?}: {said}");
        }
        // What was tried, what it said, and that the record still names the funnel, in both languages.
        for lang in [Lang::En, Lang::Ko] {
            let said = no_address(lang, &clauses[1]);
            for word in ["stopped", FUNNEL_OFF] {
                assert!(said.contains(word), "{lang:?} lacks {word}: {said}");
            }
            assert_eq!(korean(&said), lang == Lang::Ko, "{said}");
        }
        {
            let why = OffFailure::RecordUnreadable(record());
            assert_eq!(off_failure(Lang::En, &why), ended(&why.to_string()), "{why:?}");
            let said = off_failure(Lang::Ko, &why);
            assert!(korean(&said) && !said.ends_with('.'), "{why:?}: {said}");
            // Neither says that the tunnel is still on: that is not known in either case.
            assert_eq!(still_on(Lang::En, &why), "may still be on");
        }

        // A unit that stays because systemd cannot be told and the record cannot be read.
        let unit = AutoStartError::NotUnloaded {
            entry: "tenawa.service".into(),
            problem: LoaderProblem::RecordUnreadable {
                asked: Box::new(LoaderProblem::NotFound("systemctl")),
                record: record(),
            },
        };
        assert_eq!(auto_start(Lang::En, &unit), unit.to_string());
        let said = auto_start(Lang::Ko, &unit);
        assert!(
            korean(&said)
                && said.contains("PATH 에서 `systemctl` 을 찾지 못했습니다")
                && said.contains("Permission denied (os error 13)"),
            "{said}"
        );

        let shell = ShellFileError::RecordUnreadable(record());
        assert!(shell_file(Lang::En, &place, &shell).contains("no start-up file was looked at or changed"));
        let said = shell_file(Lang::Ko, &place, &shell);
        assert!(korean(&said) && !said.ends_with('.'), "{said}");

        // The reason that is tenawa's own is said in Korean too, with no English sentence of tenawa's own.
        let not_text = Unreadable::of(UnreadableWhy::NotText);
        let ko = unreadable(Lang::Ko, &not_text);
        assert!(ko.contains("글이 아닌 바이트") && !ko.contains("bytes"), "{ko}");
        assert!(unreadable(Lang::En, &not_text).contains("its bytes are not text"));
        let entry = AutoStartError::RecordUnreadable(record());
        assert_eq!(auto_start(Lang::En, &entry), entry.to_string());
        assert!(korean(&auto_start(Lang::Ko, &entry)));

        let purged = PurgeError::RecordUnreadable(record());
        assert_eq!(purge(Lang::En, &purged), purged.to_string());
        assert!(purge(Lang::En, &purged).ends_with("Nothing was deleted."));
        assert!(purge(Lang::Ko, &purged).contains("아무것도 지우지 않았습니다"));
    }

    const FUNNEL_OFF: &str = "tailscale funnel --https=443 off";
}
