//! This computer, as the setup commands (`setup`, `capture on|off`,
//! `address set`, `uninstall`) hand it to `tenawa-setup`: the home folder,
//! the program file, the kind of computer, and the boundary (the real one, except for a computer that a
//! test made up).
//!
//! Also the few things those commands say in the same words.

use super::{App, said};
use crate::lang::Lang;
use crate::process::{IntegrityRefusal, Process, ServiceMay, may_serve};
use std::path::{Path, PathBuf};
use tenawa_core::names::PROGRAM;
use tenawa_setup::CommandFolder;
use tenawa_setup::made::RECORD_FILE;
use tenawa_setup::{
    Boundary, Change, FileChange, Forwards, LeftOn, OffFailure, Place, Platform, TurnedOff, Unreadable,
    UnreadableWhy, find_program,
};
use tenawa_store::{AddressSource, Settings, Store, StoreError};

/// What the setup commands need to know about this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Here {
    pub home: PathBuf,
    /// The full path of the tenawa program, as other things should call it.
    pub program: PathBuf,
    pub platform: Platform,
}

impl Here {
    /// This computer, or a sentence saying what is not known about it, in
    /// the language of the settings.
    pub(crate) fn of(app: &App<'_>) -> Result<Here, String> {
        Here::of_in(app, app.lang)
    }

    /// The same, with every sentence in `lang` (`setup` says the language it
    /// decided for its run; that includes the one about `HOME`: setup has
    /// read `--language` and the settings by then).
    pub(crate) fn of_in(app: &App<'_>, lang: Lang) -> Result<Here, String> {
        let home = app.process.home().ok_or_else(|| {
            lang.pick(
                "cannot tell where the home folder is: HOME is not set",
                "홈 폴더 위치를 알 수 없습니다: HOME 이 설정되어 있지 않습니다",
            )
            .to_string()
        })?;
        let program = program_path(app.process).ok_or_else(|| {
            lang.pick(
                "cannot tell where the tenawa program file is",
                "tenawa 프로그램 파일의 위치를 알 수 없습니다",
            )
            .to_string()
        })?;
        let platform = Platform::of(app.process.os(), app.process.arch()).ok_or_else(|| {
            lang.pick(
                "this kind of computer is not supported: tenawa runs on macOS and Linux",
                "지원하지 않는 컴퓨터입니다: tenawa 는 macOS 와 Linux 에서 동작합니다",
            )
            .to_string()
        })?;
        Ok(Here { home, program, platform })
    }

    /// Run `work` on this computer.
    pub(crate) fn with<T>(&self, app: &App<'_>, work: impl FnOnce(&Place<'_>) -> T) -> T {
        let lookup = app.process.lookup();
        let place = Place {
            home: self.home.clone(),
            env: &lookup,
            dirs: app.dirs.clone(),
            program: self.program.clone(),
            platform: self.platform,
            uid: app.process.uid,
            apps_root: PathBuf::from("/"),
            boundary: boundary_of(app.process),
        };
        work(&place)
    }
}

/// What the commands that change this computer run programs and fetch through: the one place that says it.
/// A process that a test made a computer for gets that computer's stand-in and nothing else.
fn boundary_of(process: &Process) -> &dyn Boundary {
    match &process.computer {
        Some(computer) => computer.boundary.as_ref(),
        None => this_computer(),
    }
}

/// The computer the program runs on.
#[cfg(not(all(test, windows)))]
fn this_computer() -> &'static dyn Boundary {
    &tenawa_setup::System
}

/// The tests of this crate on a Windows computer: a test that made up no computer gets nothing that can run a
/// program or fetch an address (the registry and the engine's download are a person's).
#[cfg(all(test, windows))]
fn this_computer() -> &'static dyn Boundary {
    &closed::Closed
}

#[cfg(all(test, windows))]
mod closed {
    use std::path::Path;
    use tenawa_setup::{Boundary, Call, FetchError, Ran, RunError};

    pub(super) struct Closed;

    const WHY: &str = "a test that made up no computer runs and fetches nothing";

    impl Boundary for Closed {
        fn run(&self, call: &Call) -> Result<Ran, RunError> {
            Err(RunError::Start { program: call.program.clone(), problem: WHY.to_string() })
        }

        fn fetch(&self, _url: &str, _max_bytes: usize) -> Result<Vec<u8>, FetchError> {
            Err(FetchError::Failed(WHY.to_string()))
        }

        fn writable_by_others(&self, _path: &Path) -> std::io::Result<bool> {
            Err(std::io::Error::other(WHY))
        }
    }
}

/// The path under which other things (the capture line, the auto-start
/// entry) call tenawa: the `tenawa` found on `PATH` when that is this very
/// program (a link that stays the same when the program is updated), else
/// the program file itself.
pub(crate) fn program_path(process: &Process) -> Option<PathBuf> {
    let running = process.program.clone().filter(|path| path.is_absolute())?;
    let same_file = |found: &Path| match (std::fs::canonicalize(found), std::fs::canonicalize(&running)) {
        (Ok(found), Ok(running)) => found == running,
        _ => false,
    };
    let on_path = find_program(&process.var("PATH").unwrap_or_default(), PROGRAM);
    Some(on_path.filter(|found| same_file(found)).unwrap_or(running))
}

/// What is said when a new window will not find `tenawa` (Windows, installed with npm): what the code
/// knows, and the way to add the folder (how the folder is written: `tenawa_setup::command_folder`).
/// Nothing is changed by tenawa.
pub(crate) fn command_off_path_words(lang: Lang, folder: &CommandFolder) -> (String, String) {
    let CommandFolder { named, typed } = folder;
    match lang {
        Lang::En => (
            format!(
                "a new window will not find `tenawa`: npm put the command in {named}, and that folder is in neither the PATH of your account nor that of the machine."
            ),
            format!(
                "In a Command Prompt window, for that window only: `set \"PATH=%PATH%;{typed}\"`. For good: add {typed} to `Path` of your account (Control Panel, System, Advanced system settings, Environment Variables), not with `setx`."
            ),
        ),
        Lang::Ko => (
            format!(
                "새 창에서는 `tenawa` 를 찾지 못합니다: npm 이 명령을 {named} 에 두었는데, 이 폴더가 내 계정의 PATH 에도 컴퓨터의 PATH 에도 없습니다."
            ),
            format!(
                "명령 프롬프트 창 하나에서만 쓰려면 그 창에서 `set \"PATH=%PATH%;{typed}\"`. 계속 되게 하려면 내 계정의 `Path` 에 {typed} 를 더하세요(제어판, 시스템, 고급 시스템 설정, 환경 변수). `setx` 는 쓰지 마세요."
            ),
        ),
    }
}

/// Whether a program file lies inside a `node_modules` folder: a path component that is exactly
/// that name (not a name that merely contains it). It is where a package manager (npm, but also
/// bun, pnpm and yarn) puts a package it installed globally, the launcher and the platform
/// package alike, so the path shows that a package manager put the program there and not which
/// one. The one place that decides this: `setup` and `uninstall` both ask it.
pub(crate) fn in_a_package_folder(program: &Path) -> bool {
    program.components().any(|part| part.as_os_str() == "node_modules")
}

/// Why `tenawa <command>` (`setup`, `uninstall`) does not run at the integrity level of this
/// process, if it does not (Windows; on the other systems there is no such level): the rule of
/// `serve` (decision 0102). It is asked before anything is changed and before any program is run:
/// an elevated run would run programs found in folders that any ordinary process can write.
pub(crate) fn level_refusal(process: &Process, command: &str, lang: Lang) -> Option<String> {
    let ServiceMay::NotRun(refusal) = may_serve(&process.integrity) else { return None };
    let (en, ko) = match refusal {
        IntegrityRefusal::TooHigh => (
            "does not run with administrator rights: this process runs at a high integrity level, as a process does that was started from an administrator window or from an elevated SSH session",
            "관리자 권한으로는 돌지 않습니다. 이 프로세스는 높은 무결성 수준으로 돌고 있습니다(관리자 창이나 높은 권한으로 연 SSH 세션에서 시작한 프로세스가 그렇습니다)",
        ),
        IntegrityRefusal::TooLow => (
            "does not run at a lower integrity level than an ordinary window has: this process runs at a low one, as a process does that runs in a sandbox",
            "보통 창보다 낮은 무결성 수준으로는 돌지 않습니다. 이 프로세스는 낮은 수준으로 돌고 있습니다(샌드박스 안의 프로세스가 그렇습니다)",
        ),
        IntegrityRefusal::Unreadable => (
            "does not run when it cannot tell at which integrity level this process runs, and that could not be read",
            "이 프로세스가 어느 무결성 수준으로 도는지 읽지 못하면 돌지 않습니다",
        ),
    };
    Some(match lang {
        Lang::En => {
            format!("`{PROGRAM} {command}` {en}. Run it again from an ordinary window. Nothing was changed.")
        }
        Lang::Ko => {
            format!("`{PROGRAM} {command}` 은 {ko}. 보통 창에서 다시 실행하세요. 아무것도 바꾸지 않았습니다.")
        }
    })
}

/// Whether tenawa has kept anything on this computer yet: its data folder
/// or its settings file is there. A command that only takes things away
/// does not create them.
pub(crate) fn has_files(app: &App<'_>) -> bool {
    app.dirs.data.is_dir() || app.dirs.config.join(tenawa_store::SETTINGS_FILE).is_file()
}

/// Change the settings as one step.
pub(crate) fn update_settings(
    app: &App<'_>,
    change: impl FnOnce(&mut Settings),
) -> Result<Settings, StoreError> {
    Store::open(&app.dirs)?.update_settings(change)
}

/// One line per start-up file, saying what happened to it.
pub(crate) fn files_text(lang: Lang, place: &Place<'_>, files: &[FileChange]) -> String {
    let mut text = String::new();
    for file in files {
        let what = match file.change {
            Change::Created => {
                lang.pick("created with the capture line", "붙잡기 줄을 넣어 새로 만들었습니다")
            }
            Change::Changed => lang.pick("changed", "바꿨습니다"),
            Change::Unchanged => lang.pick("already as it should be", "이미 그대로입니다"),
            Change::Deleted => lang.pick(
                "deleted (it held nothing but the capture line)",
                "지웠습니다 (붙잡기 줄만 있었습니다)",
            ),
        };
        text.push_str(&format!("  {}: {what}\n", place.shown(&file.file)));
    }
    text
}

/// What made an outside address, as it is named to a person.
pub(crate) fn maker_word(made_by: AddressSource) -> &'static str {
    match made_by {
        AddressSource::Tailscale => "Tailscale Funnel",
        AddressSource::Cloudflare => "Cloudflare Tunnel",
        AddressSource::Manual => "manual",
    }
}

/// What is said when the settings file cannot be used (it has a mistake).
pub(crate) fn settings_unusable(lang: Lang, problem: &dyn std::fmt::Display) -> String {
    match lang {
        Lang::En => format!("the settings cannot be used: {problem}"),
        Lang::Ko => format!("설정을 쓸 수 없습니다: {problem}"),
    }
}

/// What is said when the settings could not be written.
pub(crate) fn settings_not_written(lang: Lang, error: &dyn std::fmt::Display) -> String {
    match lang {
        Lang::En => format!("the settings could not be written: {error}"),
        Lang::Ko => format!("설정을 쓰지 못했습니다: {error}"),
    }
}

/// What is said when the setup record could not be written.
pub(crate) fn record_not_written(lang: Lang, error: &dyn std::fmt::Display) -> String {
    match lang {
        Lang::En => format!("the setup record could not be written: {error}"),
        Lang::Ko => format!("준비 기록을 쓰지 못했습니다: {error}"),
    }
}

/// What is said when the outside address could not be written to the settings.
pub(crate) fn address_not_written(lang: Lang, error: &dyn std::fmt::Display) -> String {
    match lang {
        Lang::En => format!("the outside address could not be written to the settings: {error}"),
        Lang::Ko => format!("바깥 주소를 설정에 적지 못했습니다: {error}"),
    }
}

/// What is said when the outside address could not be taken out of the settings.
pub(crate) fn address_not_taken_out(lang: Lang, error: &dyn std::fmt::Display) -> String {
    match lang {
        Lang::En => format!("the outside address could not be taken out of the settings: {error}"),
        Lang::Ko => format!("바깥 주소를 설정에서 빼지 못했습니다: {error}"),
    }
}

/// What is said when the setup record cannot be read, so that what setup
/// turned on is not known: nothing was turned off, forgotten or changed.
pub(crate) fn record_unreadable_sentence(lang: Lang, place: &Place<'_>, record: &Unreadable) -> String {
    let why = said::unreadable(lang, record);
    let file = place.shown(&place.dirs.data.join(RECORD_FILE));
    // One line that cannot be understood is put right; the file is not given up for it.
    if let UnreadableWhy::Line(number) = record.why() {
        return match lang {
            Lang::En => format!(
                "{why}. So whether setup turned something on is not known, and nothing was turned off, forgotten or changed. The record is the file {file}. Put line {number} right, or delete that line if what it stands for is known to be off or gone. tenawa switches nothing off on account of a line that begins with `engine-start`, `address`, `linger` or `engine-placed`, so such a line may simply be deleted; without the `linger` line, `uninstall` no longer reminds you that lingering stays on; without the `engine-placed` line, `uninstall` no longer says that setup put the engine there. A line holds a word and its values with a tab between them; a right one, where <TAB> stands for the Tab key: `funnel<TAB>443<TAB>/`. Then run this again."
            ),
            Lang::Ko => format!(
                "{why}. 그래서 준비 명령이 켠 것이 있는지 알 수 없고, 아무것도 끄거나 잊거나 바꾸지 않았습니다. 준비 기록은 {file} 파일입니다. {number}번째 줄을 바로잡거나, 그 줄이 가리키는 것이 꺼졌거나 없어진 것을 확인했다면 그 줄을 지우세요. `engine-start`, `address`, `linger`, `engine-placed` 로 시작하는 줄 때문에 tenawa 가 끄는 것은 없으니 그냥 지워도 됩니다. 다만 `linger` 줄을 지우면 `uninstall` 이 lingering 이 켜진 채 남는다고 더는 알려 주지 않습니다. `engine-placed` 줄을 지우면 `uninstall` 이 준비 명령이 엔진을 놓았다고 더는 알려 주지 않습니다. 한 줄은 낱말과 값이고 그 사이는 탭입니다. 바른 줄의 예(<탭> 자리에서 Tab 키를 누릅니다): `funnel<탭>443<탭>/`. 그런 다음 다시 실행하세요."
            ),
        };
    }
    match lang {
        Lang::En => format!(
            "{why}. So whether setup turned something on is not known, and nothing was turned off, forgotten or changed. The record is the file {file}. Repair that file, or remove it by hand: removing it means that tenawa no longer knows what setup made, so what setup turned on (a Tailscale funnel, a tunnel and its auto-start entry, the capture line in your start-up files, the auto-start entry of the service) then has to be taken away by hand. Then run this again."
        ),
        Lang::Ko => format!(
            "{why}. 그래서 준비 명령이 켠 것이 있는지 알 수 없고, 아무것도 끄거나 잊거나 바꾸지 않았습니다. 준비 기록은 {file} 파일입니다. 그 파일을 고치거나 직접 지우세요. 지우면 준비 명령이 무엇을 만들었는지 tenawa 가 더는 알지 못하므로, 준비 명령이 켠 것(Tailscale funnel, 터널과 그 자동 시작 등록, 시작 파일의 붙잡기 줄, 서비스의 자동 시작 등록)은 그때 직접 걷어 내야 합니다. 그런 다음 다시 실행하세요."
        ),
    }
}

/// Whether the place a funnel forwards to may be printed as the status of
/// Tailscale gives it: `http://127.0.0.1:<port>` or `http://localhost:<port>`
/// (the two forms `funnels_of_ours` takes for tenawa's own port), with at
/// most a path of the characters `outside_parts` allows in one. A user part,
/// a query or a fragment can carry a secret; they and any other host are not
/// printed.
fn plain_local_target(target: &str) -> bool {
    let Some(rest) = target.strip_prefix("http://") else { return false };
    let Some(rest) = rest.strip_prefix("127.0.0.1:").or_else(|| rest.strip_prefix("localhost:")) else {
        return false;
    };
    let (port, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    !port.is_empty()
        && port.len() <= 5
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~'))
        && !path.contains("//")
        && !path.split('/').any(|part| part == "." || part == "..")
}

/// What is told of a funnel that was left on because nobody can tell whether
/// it is the one setup turned on (the record of an earlier version carried
/// no port): exactly what is known, and a way off worded as a condition.
pub(crate) fn left_on_sentence(lang: Lang, left: &LeftOn) -> String {
    let LeftOn { https_port, path, forwards, by_hand } = left;
    match lang {
        Lang::En => {
            let what = match forwards {
                Forwards::To(address) if plain_local_target(address) => format!("it forwards to {address}"),
                Forwards::To(_) => "it forwards somewhere tenawa does not show".to_string(),
                Forwards::NotAForward => "it is not a forward to a local port".to_string(),
            };
            format!(
                "A Tailscale funnel is on at https port {https_port}, path `{path}`, and {what}. tenawa's record of a funnel there carried no port (it was written by an earlier version), so tenawa cannot tell whether it is the one setup turned on. It was left on, and tenawa has forgotten the record. If you did not put it there yourself, this command turns it off: `{by_hand}`."
            )
        }
        Lang::Ko => {
            let what = match forwards {
                Forwards::To(address) if plain_local_target(address) => {
                    format!("{address} 로 넘기고 있습니다")
                }
                Forwards::To(_) => "tenawa 가 보여 주지 않는 곳으로 넘기고 있습니다".to_string(),
                Forwards::NotAForward => "로컬 포트로 넘기는 것이 아닙니다".to_string(),
            };
            format!(
                "Tailscale funnel 이 https 포트 {https_port}, 경로 `{path}` 에 켜져 있고 {what}. 그 자리의 funnel 에 대한 tenawa 의 기록에는 포트가 적혀 있지 않아서(이전 버전이 쓴 기록입니다) 준비 명령이 켠 것인지 tenawa 는 알 수 없습니다. 그대로 켜 두었고, tenawa 는 그 기록을 잊었습니다. 직접 거기에 켜 둔 것이 아니라면 이 명령이 끕니다: `{by_hand}`."
            )
        }
    }
}

/// How something is taken away by hand, to end a sentence with: one
/// command, or several, each on a line of its own (each can be run alone),
/// with what holds where the first cannot be run (an auto-start entry
/// whose service manager is not there: its file alone is what loads it).
pub(crate) fn by_hand_text(lang: Lang, commands: &[String]) -> String {
    match commands {
        [] => String::new(),
        [one] => format!("`{one}`."),
        several => {
            let lines: String = several.iter().map(|command| format!("\n  {command}")).collect();
            match lang {
                Lang::En => format!(
                    "run each command on its own:{lines}\nWhere the first cannot be run on this computer, the last alone removes the entry: it is then gone at the next login."
                ),
                Lang::Ko => format!(
                    "명령을 하나씩 따로 실행하세요:{lines}\n이 컴퓨터에서 첫 명령을 실행할 수 없다면 마지막 명령만으로 등록이 지워지고, 다음 로그인 때 사라집니다."
                ),
            }
        }
    }
}

/// What stays in the person's Cloudflare account after the tunnel is off
/// (`left` is the library's own, English, sentence).
pub(crate) fn left_in_account(lang: Lang, left: &str) -> String {
    match lang {
        Lang::En => left.to_string(),
        Lang::Ko => format!(
            "터널 `{PROGRAM}` 과 그 DNS 레코드는 Cloudflare 계정에 남아 있습니다. `cloudflared tunnel delete {PROGRAM}` 로 지우고, 레코드도 거기서 지우세요."
        ),
    }
}

/// What turning an outside address off did, in one sentence. `None` when
/// there was nothing of setup's to turn off.
pub(crate) fn turned_off_sentence(lang: Lang, turned: &TurnedOff) -> Option<String> {
    match turned {
        TurnedOff::NothingOfOurs => None,
        TurnedOff::Off { left } => Some(format!(
            "{}{}",
            lang.pick("The tunnel setup had turned on is off.", "준비 명령이 켠 터널을 껐습니다."),
            left.as_ref().map(|left| format!(" {}", left_in_account(lang, left))).unwrap_or_default()
        )),
        TurnedOff::LeftAlone => Some(
            lang.pick(
                "The tunnel was left as it is (Tailscale no longer forwards that funnel to tenawa, so nothing of it was changed).",
                "터널은 그대로 두었습니다 (Tailscale 이 그 funnel 을 더는 tenawa 로 넘겨 주지 않아 아무것도 바꾸지 않았습니다).",
            )
            .to_string(),
        ),
        // Several commands (one per line): the person's hand-made set of
        // three Tailscale lines.
        TurnedOff::NotSetups { how } if how.contains('\n') => {
            let lines: String = how.lines().map(|command| format!("\n  {command}")).collect();
            Some(match lang {
                Lang::En => format!(
                    "Setup has no record of turning the three Tailscale lines on, so they were left on; to turn them off yourself, run each on its own:{lines}"
                ),
                Lang::Ko => format!(
                    "그 Tailscale 줄 셋은 준비 명령이 켠 것으로 기록돼 있지 않아 그대로 켜 두었습니다. 직접 끄려면 하나씩 따로 실행하세요:{lines}"
                ),
            })
        }
        TurnedOff::NotSetups { how } => Some(match lang {
            Lang::En => format!(
                "Setup has no record of turning this tunnel on, so it was left as it is; to turn it off yourself: `{how}`."
            ),
            Lang::Ko => {
                format!("그 터널은 준비 명령이 켠 것으로 기록돼 있지 않아 그대로 두었습니다. 직접 끄려면: `{how}`.")
            }
        }),
        TurnedOff::LeftOnUnknown(left) => Some(left_on_sentence(lang, left)),
        TurnedOff::Failed(OffFailure::NotConfirmed(seen)) => Some(format!(
            "{} ({}).",
            lang.pick("Whether the tunnel is off could not be seen", "터널이 꺼졌는지 확인하지 못했습니다"),
            tenawa_setup::address::ended(seen)
        )),
        TurnedOff::Failed(why) => Some(format!(
            "{} ({}).",
            lang.pick("The tunnel could not be turned off", "터널을 끄지 못했습니다"),
            said::off_failure(lang, why)
        )),
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_in_a_package_folder_when_a_path_component_is_node_modules_and_not_when_a_name_has_it_in_it()
     {
        for inside in [
            "/home/u/.npm-global/lib/node_modules/tenawa-linux-x64/bin/tenawa",
            "/home/u/.bun/install/global/node_modules/tenawa-darwin-arm64/bin/tenawa",
            "/p/node_modules/tenawa",
            "/p/lib/node_modules",
        ] {
            assert!(in_a_package_folder(Path::new(inside)), "{inside}");
        }
        for outside in [
            "/home/u/.local/bin/tenawa",
            "/home/u/my_node_modules/tenawa",
            "/home/u/node_modules_old/bin/tenawa",
            "/home/u/not-node_modules/tenawa",
            "/home/u/.local/bin/node_modules.tenawa",
            "tenawa",
        ] {
            assert!(!in_a_package_folder(Path::new(outside)), "{outside}");
        }
    }

    #[test]
    fn an_address_setup_has_no_record_of_names_one_command_or_all_three_of_a_set() {
        let one = TurnedOff::NotSetups { how: "tailscale funnel off".to_string() };
        let three =
            TurnedOff::NotSetups { how: "tailscale a off\ntailscale b off\ntailscale c off".to_string() };
        for lang in [Lang::En, Lang::Ko] {
            let said = turned_off_sentence(lang, &one).unwrap();
            assert!(said.contains("`tailscale funnel off`") && !said.contains('\n'), "{said}");
            let said = turned_off_sentence(lang, &three).unwrap();
            assert!(said.contains("\n  tailscale a off\n  tailscale b off\n  tailscale c off"), "{said}");
            assert!(!said.contains('`'), "no command is run together in one quote: {said}");
        }
    }

    /// Setup knows only that its record does not name the tunnel: not that
    /// it was there before, not whose it is, and not that it is on.
    #[test]
    fn an_address_setup_has_no_record_of_is_said_as_that_and_no_more() {
        let one = TurnedOff::NotSetups { how: "tailscale funnel off".to_string() };
        assert_eq!(
            turned_off_sentence(Lang::En, &one).unwrap(),
            "Setup has no record of turning this tunnel on, so it was left as it is; to turn it off yourself: \
             `tailscale funnel off`."
        );
        assert_eq!(
            turned_off_sentence(Lang::Ko, &one).unwrap(),
            "그 터널은 준비 명령이 켠 것으로 기록돼 있지 않아 그대로 두었습니다. 직접 끄려면: `tailscale funnel off`."
        );
    }

    #[test]
    fn a_funnel_that_was_told_to_turn_off_and_not_seen_is_not_said_to_have_stayed_on() {
        let unseen = TurnedOff::Failed(OffFailure::NotConfirmed("Tailscale is stopped.".to_string()));
        for (lang, known, claim) in [
            (Lang::En, "could not be seen (Tailscale is stopped).", "could not be turned off"),
            (Lang::Ko, "확인하지 못했습니다 (Tailscale is stopped).", "끄지 못했습니다"),
        ] {
            let said = turned_off_sentence(lang, &unseen).unwrap();
            assert!(said.contains(known) && !said.contains(claim), "{said}");
        }
    }

    #[test]
    fn a_funnel_that_was_left_on_is_said_for_what_is_known_and_never_as_tenawas() {
        let left = LeftOn {
            https_port: 443,
            path: "/".to_string(),
            forwards: Forwards::To("http://127.0.0.1:3000".to_string()),
            by_hand: "tailscale funnel --https=443 off".to_string(),
        };
        for lang in [Lang::En, Lang::Ko] {
            let said = left_on_sentence(lang, &left);
            for word in ["443", "`/`", "http://127.0.0.1:3000", "`tailscale funnel --https=443 off`"] {
                assert!(said.contains(word), "{lang:?} lacks {word}: {said}");
            }
            assert_eq!(said.chars().any(|c| ('가'..='힣').contains(&c)), lang == Lang::Ko, "{said}");
            // It says what it does not know, and that the record is gone ...
            let (record, left_on, forgotten) = match lang {
                Lang::En => ("carried no port", "left on", "forgotten the record"),
                Lang::Ko => ("포트가 적혀 있지 않아", "켜 두었고", "잊었습니다"),
            };
            for word in [record, left_on, forgotten] {
                assert!(said.contains(word), "{lang:?} lacks {word}: {said}");
            }
        }
        // ... and the way off is worded as a condition, never as a thing tenawa made.
        let en = left_on_sentence(Lang::En, &left);
        assert!(en.contains("If you did not put it there yourself"), "{en}");
        assert!(!en.contains("tenawa's funnel") && !en.contains("setup's funnel"), "{en}");
    }

    #[test]
    fn a_forward_that_is_not_a_plain_local_address_is_not_printed_as_it_stands() {
        for target in [
            "http://user:fake-pass-word@127.0.0.1:3000",
            "http://127.0.0.1:3000/?token=fake-word",
            "http://localhost:3000/#fake-word",
            "https://elsewhere.example:3000",
            "http://127.0.0.1.example:3000",
            "http://127.0.0.1:3000/../up",
        ] {
            let left = LeftOn {
                https_port: 443,
                path: "/".to_string(),
                forwards: Forwards::To(target.to_string()),
                by_hand: "tailscale funnel --https=443 off".to_string(),
            };
            for (lang, words) in [
                (Lang::En, "it forwards somewhere tenawa does not show"),
                (Lang::Ko, "보여 주지 않는 곳으로 넘기고"),
            ] {
                let said = left_on_sentence(lang, &left);
                assert!(said.contains(words), "{target}: {said}");
                assert!(
                    !said.contains("fake") && !said.contains("example") && !said.contains("3000"),
                    "{target}: {said}"
                );
            }
        }
    }

    #[test]
    fn a_funnel_that_is_no_forward_is_said_as_such_and_nothing_is_said_of_what_it_serves() {
        let left = LeftOn {
            https_port: 443,
            path: "/".to_string(),
            forwards: Forwards::NotAForward,
            by_hand: "tailscale funnel --https=443 off".to_string(),
        };
        let en = left_on_sentence(Lang::En, &left);
        assert!(en.contains("it is not a forward to a local port"), "{en}");
        assert!(!en.contains("forwards to"), "{en}");
        let ko = left_on_sentence(Lang::Ko, &left);
        assert!(
            ko.contains("로컬 포트로 넘기는 것이 아닙니다")
                && ko.contains("`tailscale funnel --https=443 off`"),
            "{ko}"
        );
        // The rest of the sentence is the same, and no English phrase of tenawa's is in the Korean.
        for english in ["not a forward", "forwards to", "something that"] {
            assert!(!ko.contains(english), "`{english}` in the Korean sentence: {ko}");
        }
        assert!(en.contains("carried no port") && ko.contains("포트가 적혀 있지 않아"), "{en} {ko}");
    }

    #[test]
    fn the_program_is_called_by_its_name_on_path_when_that_is_the_same_file() {
        let root = std::env::temp_dir().join(format!("tenawa-here-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (real, bin, other) = (root.join("cellar"), root.join("bin"), root.join("other"));
        for folder in [&real, &bin, &other] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let program = real.join("tenawa");
        tenawa_testkit::write_program(&program, "#!/bin/sh\n").unwrap();
        std::os::unix::fs::symlink(&program, bin.join("tenawa")).unwrap();
        std::fs::copy(&program, other.join("tenawa")).unwrap();

        let process = |path: &Path, running: Option<&Path>| Process {
            env: vec![("PATH".to_string(), path.display().to_string())],
            program: running.map(Path::to_path_buf),
            ..Process::default()
        };
        // The link on PATH leads to this program: the link is what is written down.
        assert_eq!(program_path(&process(&bin, Some(&program))), Some(bin.join("tenawa")));
        // Another tenawa on PATH is not this program.
        assert_eq!(program_path(&process(&other, Some(&program))), Some(program.clone()));
        // Nothing on PATH: the program file itself.
        assert_eq!(program_path(&process(&root, Some(&program))), Some(program.clone()));
        // Without a full path there is nothing to write down.
        assert_eq!(program_path(&process(&bin, None)), None);
        assert_eq!(program_path(&process(&bin, Some(Path::new("tenawa")))), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
