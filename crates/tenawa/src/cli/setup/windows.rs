//! What `tenawa setup` does differently on Windows: what it refuses before anything is changed,
//! what it does not ask, the auto-start step (the account's `Run` value, and the service started
//! without a window) and the words of the steps that are not there.
//!
//! The kind of computer is the `Place`'s, so these are tested on every operating system.

use super::super::background::Up;
use super::*;
use tenawa_core::engine::{TESTED_VERSION, TESTED_WINDOWS_ZIP_BYTES, WINDOWS_INSTALL_DIR_SHOWN};
use tenawa_setup::autostart::set_service_variables;
use tenawa_setup::engine::{RELEASES_ENV, RELEASES_URL};
use tenawa_setup::run_value::{self, RunValueError, delete_command};
use tenawa_setup::{HerdrApp, engine_there};

/// The size of the download as a person is told it: rounded to the nearest whole megabyte.
const DOWNLOAD_MEGABYTES: u64 = (TESTED_WINDOWS_ZIP_BYTES + 500_000) / 1_000_000;

/// The line before the engine is downloaded.
pub(super) fn downloading_said(lang: Lang) -> String {
    match lang {
        Lang::En => format!("Downloading the engine (about {DOWNLOAD_MEGABYTES} MB)…"),
        Lang::Ko => format!("엔진을 받는 중입니다(약 {DOWNLOAD_MEGABYTES}MB). 잠시 기다리세요…"),
    }
}

/// The file of the engine's Windows build, as the release list names it.
const WINDOWS_ARCHIVE_NAME: &str = "herdr-core-windows-x86_64.zip";

/// Why setup does not start on Windows: something was asked that is not there yet, or a variable
/// of the window would send the service elsewhere than the one started at sign-in. Asked before
/// anything is changed and before any program is run.
pub(super) fn refusal(
    place: &Place<'_>,
    options: &Options,
    settings: &Settings,
    lang: Lang,
) -> Option<String> {
    let variables = set_service_variables(place);
    if !variables.is_empty() {
        let names = variables.join(", ");
        return Some(match lang {
            Lang::En => format!(
                "unsupported: {names} is set. A service that starts when you sign in gets no variables from this window, so it would use other folders or another engine session than this setup. Unset it (also where it is set for your whole account) and run `tenawa setup` again. Nothing was changed."
            ),
            Lang::Ko => format!(
                "unsupported: {names} 가 정해져 있습니다. 로그인할 때 켜지는 서비스는 이 창의 변수를 받지 않으므로 이 준비와 다른 폴더나 다른 엔진 세션을 쓰게 됩니다. 변수를 지우고(계정 전체에 정해 둔 것도) `tenawa setup` 을 다시 실행하세요. 아무것도 바꾸지 않았습니다."
            ),
        });
    }
    let not_yet = |what: &str, ko: &str| {
        Some(match lang {
            Lang::En => format!("unsupported: {what} is not supported on Windows yet. Nothing was changed."),
            Lang::Ko => {
                format!("unsupported: {ko}은 윈도우에서 아직 지원하지 않습니다. 아무것도 바꾸지 않았습니다.")
            }
        })
    };
    if options.role == Some(Role::Member) || settings.role == Some(Role::Member) {
        return not_yet(
            "joining a main computer (`--role member`)",
            "대표 컴퓨터에 합류하는 것(`--role member`)",
        );
    }
    if options.capture == Some(true) {
        return not_yet("capture (`--capture on`)", "붙잡기(`--capture on`)");
    }
    if options.address == Some(AddressChoice::Cloudflare) || options.cloudflare_hostname.is_some() {
        return Some(cloudflare_refused(lang));
    }
    None
}

/// Why setup does not go on when a Cloudflare tunnel is asked for on Windows (decision 0122): the
/// reason the library gives. Said before anything is changed.
pub(super) fn cloudflare_refused(lang: Lang) -> String {
    format!(
        "unsupported: {}. {}",
        said::no_address(lang, &NoAddress::CloudflareNotOnWindows),
        lang.pick("Nothing was changed.", "아무것도 바꾸지 않았습니다.")
    )
}

/// What is not asked on Windows: the role (this computer is a main computer) and capture (off).
pub(super) fn prefill(options: &mut Options) {
    options.role.get_or_insert(Role::Main);
    options.capture.get_or_insert(false);
}

/// What is said before the first question (and only when one is asked): `engine` is where the
/// engine's program was found.
pub(super) fn intro(lang: Lang, engine: Option<&str>, from: &str, asked: bool, tailscale: bool) -> String {
    let own = WINDOWS_INSTALL_DIR_SHOWN;
    let found = match (engine, lang) {
        (Some(at), Lang::En) => {
            format!("  ✔ engine: a program was found ({at}); its version is asked after your answers\n")
        }
        (Some(at), Lang::Ko) => {
            format!("  ✔ 엔진: 프로그램을 찾았습니다 ({at}). 버전은 답을 받은 뒤에 물어봅니다\n")
        }
        (None, Lang::En) => format!("  · engine: no `herdr-core.exe` was found on PATH or in {own}\n"),
        (None, Lang::Ko) => {
            format!("  · 엔진: PATH 에서도 {own} 에서도 `herdr-core.exe` 를 찾지 못했습니다\n")
        }
    };
    let download = match (engine, lang) {
        (Some(_), _) => String::new(),
        (None, Lang::En) => format!(
            "  - download the engine build tenawa was tested with ({WINDOWS_ARCHIVE_NAME}, version {TESTED_VERSION}, about {DOWNLOAD_MEGABYTES} MB) {from} and put it in {own} (at a terminal you are asked first). Its SHA-256 is checked against the value built into tenawa before it is unpacked; no signature is checked\n"
        ),
        (None, Lang::Ko) => format!(
            "  - tenawa 가 시험한 엔진 빌드({WINDOWS_ARCHIVE_NAME}, 버전 {TESTED_VERSION}, 약 {DOWNLOAD_MEGABYTES}MB)를 {from} 내려받아 {own} 에 놓습니다(터미널에서는 먼저 묻습니다). 풀기 전에 SHA-256 을 tenawa 에 박아 둔 값과 견주며, 서명은 확인하지 않습니다\n"
        ),
    };
    // The one tunnel program setup uses here; it is looked for on PATH only.
    let tunnel = lang.pick(
        match tailscale {
            true => "  ✔ tailscale: found on PATH\n",
            false => "  · tailscale: not found on PATH\n",
        },
        match tailscale {
            true => "  ✔ tailscale: PATH 에서 찾았습니다\n",
            false => "  · tailscale: PATH 에서 찾지 못했습니다\n",
        },
    );
    format!(
        "{}\n{found}{tunnel}{}\n{download}{}{}",
        lang.pick("tenawa setup: looked at this computer first", "tenawa 준비 — 먼저 이 컴퓨터를 살폈습니다"),
        lang.pick(
            "This is what setup will do (how to undo each thing is shown at the end):",
            "이렇게 하겠습니다 (되돌리는 법은 끝에 보여 드립니다):",
        ),
        lang.pick(
            "  - set the tenawa service to start without a window when you sign in, and start it now\n",
            "  - tenawa 서비스가 로그인하면 창 없이 켜지도록 정하고, 지금 켭니다\n",
        ),
        // (With nobody there, no answer is waited for.)
        match asked {
            true => lang
                .pick("Your answers below decide the rest.\n\n", "나머지는 아래 답에 따라 정해집니다.\n\n",),
            false => lang.pick(
                "The rest follows the options and what was chosen before.\n\n",
                "나머지는 옵션과 전에 고른 값에 따릅니다.\n\n",
            ),
        }
    )
}

/// Why setup stops when there is no engine program on the `PATH` (nothing was changed yet).
pub(super) fn engine_missing(place: &Place<'_>, lang: Lang) -> Option<String> {
    engine_there(place).is_none().then(|| engine_missing_words(lang))
}

/// Why setup ends when there is no engine and none is to be downloaded, with the two ways on.
pub(super) fn engine_missing_words(lang: Lang) -> String {
    let own = WINDOWS_INSTALL_DIR_SHOWN;
    match lang {
        Lang::En => format!(
            "No `herdr-core.exe` was found on PATH (only folders given by their full path are looked in) or in {own}. To go on, run `tenawa setup` again and let it download the engine, or put the engine's program in one of those yourself and then run `tenawa setup`. Nothing was changed."
        ),
        Lang::Ko => format!(
            "PATH 에서도 (전체 경로로 적힌 폴더만 봅니다) {own} 에서도 `herdr-core.exe` 를 찾지 못했습니다. 이어 하려면 `tenawa setup` 을 다시 실행해 엔진을 내려받게 하거나, 엔진 프로그램을 직접 둘 중 한 곳에 둔 뒤 `tenawa setup` 을 실행하세요. 아무것도 바꾸지 않았습니다."
        ),
    }
}

/// The question about the engine that is not there.
pub(super) fn engine_question(lang: Lang) -> &'static str {
    lang.pick(
        "Download the engine and put it there now? [y/n]",
        "지금 엔진을 내려받아 거기에 놓을까요? [y/n]",
    )
}

/// Where the download comes from, as the first screen says it ("from ..."). An address of the environment
/// that is not the built-in one is not printed: it may hold what is not to be shown.
pub(super) fn download_from(place: &Place<'_>, lang: Lang) -> String {
    let other = place.var(RELEASES_ENV).is_some_and(|url| url.trim_end_matches('/') != RELEASES_URL);
    match (other, lang) {
        (false, Lang::En) => format!("from {RELEASES_URL}"),
        (false, Lang::Ko) => format!("{RELEASES_URL} 에서"),
        (true, Lang::En) => format!("from the address in {RELEASES_ENV}"),
        (true, Lang::Ko) => format!("{RELEASES_ENV} 에 적힌 주소에서"),
    }
}

/// What follows an engine that could not be put in place.
pub(super) fn by_hand(lang: Lang) -> String {
    let own = WINDOWS_INSTALL_DIR_SHOWN;
    match lang {
        Lang::En => format!(
            "To put the engine there yourself: `herdr-core.exe` and what comes with it go into {own}; then run `tenawa setup` again."
        ),
        Lang::Ko => format!(
            "엔진을 직접 놓으려면: `herdr-core.exe` 와 함께 오는 것을 {own} 에 두고 `tenawa setup` 을 다시 실행하세요."
        ),
    }
}

/// What the engine line adds after a download on Windows.
pub(super) fn checked_said(lang: Lang) -> &'static str {
    lang.pick(
        " The value is the one built into tenawa; no signature was checked.",
        " 견준 값은 tenawa 에 박아 둔 값이고, 서명은 확인하지 않았습니다.",
    )
}

/// How to take an engine that setup put in place away again.
pub(super) fn engine_undo(lang: Lang, folder: &str) -> String {
    match lang {
        Lang::En => format!(
            "tenawa never removes the engine; to remove it yourself, delete herdr-core.exe and what came with it in {folder}"
        ),
        Lang::Ko => format!(
            "tenawa 는 엔진을 지우지 않습니다. 직접 지우려면 {folder} 의 herdr-core.exe 와 함께 온 것을 지우세요"
        ),
    }
}

/// What the engine line says of an engine that was found in the folder of its own installer, off the
/// `PATH`: there is no `hc` to type on Windows and no login shell.
pub(super) fn off_path_said(lang: Lang, folder: &str) -> String {
    match lang {
        Lang::En => format!(
            "{folder} is not on PATH. tenawa looks in that folder itself, so nothing has to be added to PATH for it."
        ),
        Lang::Ko => format!(
            "{folder} 는 PATH 에 없습니다. tenawa 가 그 폴더를 스스로 찾으므로 PATH 에 넣을 것은 없습니다."
        ),
    }
}

/// How the engine start line names the look for the Herdr app.
pub(super) fn herdr_said(lang: Lang, app: &HerdrApp) -> String {
    match (app, lang) {
        (HerdrApp::Found(app), Lang::En) => format!("the Herdr app is here: {}", app.display()),
        (HerdrApp::Found(app), Lang::Ko) => format!("Herdr 앱이 있습니다: {}", app.display()),
        (HerdrApp::NotFound, Lang::En) => "the Herdr app was not found".to_string(),
        (HerdrApp::NotFound, Lang::Ko) => "Herdr 앱을 찾지 못했습니다".to_string(),
        // (It is not said to be missing: nobody looked.)
        (HerdrApp::NotLookedFor, Lang::En) => "the Herdr app is not looked for on Windows".to_string(),
        (HerdrApp::NotLookedFor, Lang::Ko) => "윈도우에서는 Herdr 앱을 찾아보지 않습니다".to_string(),
    }
}

/// What `self` and `external` mean on Windows (decision 0106).
pub(super) fn engine_start_meaning(lang: Lang, start: EngineStart) -> &'static str {
    match (start, lang) {
        (EngineStart::Own, Lang::En) => {
            "The tenawa service starts the engine when it is not running: the `herdr-core.exe` that the PATH of the service's own environment finds, else the one in the engine's own folder (%LOCALAPPDATA%\\Programs\\herdr-core), with that environment."
        }
        (EngineStart::Own, Lang::Ko) => {
            "엔진이 꺼져 있으면 tenawa 서비스가 켭니다. 서비스 자신의 환경의 PATH 에서 찾은 `herdr-core.exe` 를, 거기 없으면 엔진의 폴더(%LOCALAPPDATA%\\Programs\\herdr-core)의 것을 그 환경으로 켭니다."
        }
        (EngineStart::External, Lang::En) => {
            "tenawa never starts the engine; until something else starts it, tenawa answers `engine_down`."
        }
        (EngineStart::External, Lang::Ko) => {
            "tenawa 는 엔진을 켜지 않습니다. 다른 것이 켤 때까지 tenawa 는 `engine_down` 으로 답합니다."
        }
    }
}

/// What the role line says on Windows.
pub(super) fn role_said(lang: Lang) -> &'static str {
    lang.pick(
        "main: this is the main computer. Other computers cannot join a Windows computer yet.",
        "main: 이 컴퓨터가 대표 컴퓨터입니다. 윈도우 컴퓨터에는 아직 다른 컴퓨터가 합류할 수 없습니다.",
    )
}

/// What the capture line says on Windows: nothing is written and no start-up file is looked at.
pub(super) fn capture_said(lang: Lang) -> &'static str {
    lang.pick(
        "off. Capturing windows is not supported on Windows yet.",
        "꺼짐. 창을 붙잡는 것은 윈도우에서 아직 지원하지 않습니다.",
    )
}

/// What the auto-start step came to.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct AutoStart {
    pub(super) did: String,
    pub(super) undo: Option<String>,
    pub(super) failed: bool,
}

/// Set the service to start at sign-in (the account's `Run` value) and start it now, without a
/// window (`start`). When the value is not set, nothing is started: the step failed and says why.
pub(super) fn auto_start(
    place: &Place<'_>,
    lang: Lang,
    start: impl FnOnce() -> Result<Up, String>,
) -> AutoStart {
    let failed = lang.pick("FAILED:", "실패:");
    let registered = match run_value::register(place) {
        Ok(registered) => registered,
        Err(error) => {
            let not_started =
                lang.pick("The service was therefore not started.", "따라서 서비스는 켜지 않았습니다.");
            return AutoStart {
                did: format!("{failed} {}. {not_started}", said::run_value(lang, &error)),
                undo: undo_after(&error, lang),
                failed: true,
            };
        }
    };
    // Only what is registered is said: nothing here has seen a sign-in start it.
    let value = match (registered.wrote, lang) {
        (true, Lang::En) => {
            "The value `tenawa` of your account's `Run` key was written: the service (`tenawa serve --detach`) is set to start without a window when you sign in."
        }
        (true, Lang::Ko) => {
            "계정의 `Run` 키에 값 `tenawa` 를 썼습니다. 서비스(`tenawa serve --detach`)를 로그인할 때 창 없이 켜지도록 등록했습니다."
        }
        (false, Lang::En) => {
            "The value `tenawa` of your account's `Run` key was already as it should be: the service is set to start without a window when you sign in."
        }
        (false, Lang::Ko) => {
            "계정의 `Run` 키의 값 `tenawa` 는 이미 맞게 들어 있습니다. 서비스는 로그인할 때 창 없이 켜지도록 등록되어 있습니다."
        }
    };
    let undo =
        Some(format!("{PROGRAM} serve --stop   {}   {}", lang.pick("then", "그다음"), delete_command()));
    match start() {
        Ok(Up::Started(said)) => AutoStart { did: format!("{value} {said}"), undo, failed: false },
        Ok(Up::Already { said, version }) => AutoStart {
            did: format!("{value} {said} {}", which_one_runs(lang, version.as_deref())),
            undo,
            failed: false,
        },
        Err(problem) => AutoStart {
            did: format!(
                "{value} {failed} {} {problem}",
                lang.pick("The service could not be started now:", "지금은 서비스를 켜지 못했습니다:")
            ),
            undo,
            failed: true,
        },
    }
}

/// What is said of a service that ran already and was left: which program it is, as far as its version says,
/// how to have this one run instead, and that one started in a window ends with it.
fn which_one_runs(lang: Lang, version: Option<&str>) -> String {
    let here = env!("CARGO_PKG_VERSION");
    let restart = match lang {
        Lang::En => format!("`{PROGRAM} serve --stop`, then `{PROGRAM} setup`"),
        Lang::Ko => format!("`{PROGRAM} serve --stop`, `{PROGRAM} setup` 을 차례로 실행하세요"),
    };
    let which = match (version, lang) {
        (Some(version), Lang::En) if version == here => {
            format!("It answers with version {version}, which is this program's version.")
        }
        (Some(version), Lang::Ko) if version == here => {
            format!("버전 {version} 으로 답하며, 이 프로그램과 같은 버전입니다.")
        }
        (Some(version), Lang::En) => format!(
            "It answers with version {version}, and this program is {here}. To have this one run: {restart}."
        ),
        (Some(version), Lang::Ko) => {
            format!(
                "버전 {version} 으로 답하는데 이 프로그램은 {here} 입니다. 이 프로그램이 돌게 하려면 {restart}."
            )
        }
        (None, Lang::En) => {
            format!("Its version is not known: it may be an older one. To restart it: {restart}.")
        }
        (None, Lang::Ko) => format!("버전을 알 수 없어 예전 것일 수 있습니다. 다시 켜려면 {restart}."),
    };
    let window = lang.pick(
        "A service that was started in a window takes no stop request: it ends with its window.",
        "창에서 켠 서비스는 이 명령으로 멈출 수 없고, 그 창을 닫으면 끝납니다.",
    );
    format!("{which} {window}")
}

/// The way back after a failure: only where the value may have been written.
fn undo_after(error: &RunValueError, lang: Lang) -> Option<String> {
    matches!(
        error,
        RunValueError::Failed(_)
            | RunValueError::Unconfirmed(_)
            | RunValueError::NotAsAsked
            | RunValueError::WrittenNotTidied(_)
    )
    .then(|| format!("{PROGRAM} uninstall   {}   {}", lang.pick("or", "또는"), delete_command()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::EXIT_FAILED;
    use crate::cli::fake_windows::{Computer, NO_RELEASES};
    use crate::cli::testing::{Scratch, process, process_in, run_line};
    use crate::process::IntegrityReading;
    use std::path::Path;
    use tenawa_core::descriptor::Integrity;
    use tenawa_setup::Platform;
    use tenawa_setup::autostart::SERVICE_ENV_KEYS;
    use tenawa_setup::made::{PlacedAs, PlacedEntry, RECORD_LOCK};

    fn options(change: impl FnOnce(&mut Options)) -> Options {
        let mut options = Options::default();
        change(&mut options);
        options
    }

    /// `tenawa <words>` in a scratch home, at the high integrity level: the exit code, what was
    /// complained of, and whether anything was made.
    fn elevated(name: &str, words: &[&str]) -> (u8, String, bool) {
        let scratch = Scratch::new(name);
        let mut process = process_in(&scratch, words);
        process.integrity = IntegrityReading::Level(Integrity::High);
        let (code, _, said) = run_line(&process);
        let made = std::fs::read_dir(&scratch.0).unwrap().next().is_some();
        (code, said, made)
    }

    // (Should the check be taken out, neither command changes anything here: `setup` has no
    // answers and stops at that, `uninstall` finds nothing that setup made.)
    #[test]
    fn an_elevated_window_is_refused_before_setup_does_anything() {
        let (code, said, made) = elevated("elevated-setup", &["setup"]);
        assert_eq!((code, made), (EXIT_FAILED, false), "{said}");
        assert!(said.contains("`tenawa setup` does not run with administrator rights"), "{said}");
    }

    #[test]
    fn an_elevated_window_is_refused_before_an_address_is_written() {
        let (code, said, made) = elevated("elevated-address", &["address", "set", "https://me.example"]);
        assert_eq!((code, made), (EXIT_FAILED, false), "{said}");
        assert!(said.contains("`tenawa address` does not run with administrator rights"), "{said}");
    }

    #[test]
    fn an_elevated_window_is_refused_before_uninstall_does_anything() {
        let (code, said, made) = elevated("elevated-uninstall", &["uninstall"]);
        assert_eq!((code, made), (EXIT_FAILED, false), "{said}");
        assert!(said.contains("`tenawa uninstall` does not run with administrator rights"), "{said}");
    }

    /// `tenawa <words>` run as on a computer of Windows, in a scratch home with nothing on its `PATH` (so no
    /// program can be run): the exit code, what was complained of, and whether anything was made.
    fn windows_line(name: &str, words: &[&str]) -> (u8, String, bool) {
        let scratch = Scratch::new(name);
        let mut process = process_in(&scratch, words);
        // (No variable that names tenawa's folders: `setup` refuses those.)
        let home = scratch.0.display().to_string();
        process.env =
            ["HOME", "USERPROFILE", "LOCALAPPDATA"].map(|key| (key.to_string(), home.clone())).to_vec();
        process.env.push((RELEASES_ENV.to_string(), NO_RELEASES.to_string()));
        process.program = Some(scratch.0.join("tenawa.exe"));
        process.computer = Some(Computer::new(&format!("{name}-pc")).pretend());
        let (code, _, said) = run_line(&process);
        let made = std::fs::read_dir(&scratch.0).unwrap().next().is_some();
        (code, said, made)
    }

    #[test]
    fn setup_runs_every_program_of_a_made_up_computer_through_its_stand_in() {
        let mut computer = Computer::new("wired");
        computer.engine_in_its_own_folder();
        let (_, said, complained) = computer.line(&["setup", "--start-mode", "ask", "--address", "none"]);
        let log = computer.log.borrow().clone();
        assert!(log.iter().any(|entry| entry == "engine --version"), "{log:?}: {said}{complained}");
        assert!(log.iter().any(|entry| entry == "reg add"), "{log:?}: {said}{complained}");
        assert_eq!(computer.value(), Some(computer.command()));
    }

    #[test]
    fn setup_without_an_engine_asks_the_stand_in_and_nothing_else() {
        // Nobody at the terminal: the download is named, then asked of the stand-in, which has no page.
        let mut computer = Computer::new("no-engine");
        computer.with_the_tar_of_windows();
        let (code, said, complained) =
            computer.line(&["setup", "--start-mode", "ask", "--address", "none", "--language", "en"]);
        assert_eq!(code, EXIT_FAILED, "{said}{complained}");
        for part in ["herdr-core-windows-x86_64.zip", "about 4 MB", "no signature is checked"] {
            assert!(said.contains(part), "{part}: {said}");
        }
        assert!(!said.contains("Your answers below"), "{said}");
        let log = computer.log.borrow().clone();
        assert!(log.len() == 1 && log[0].starts_with("fetch file:///tnw-test-no-releases"), "{log:?}");
        assert!(!complained.contains("curl") && !complained.contains("install.sh"), "{complained}");
        assert_eq!(computer.value(), None);
    }

    #[test]
    fn a_made_up_computer_names_no_real_release_site_and_its_program_files_end_at_once() {
        let computer = Computer::new("nowhere");
        let releases = computer.with(|place| place.var(RELEASES_ENV)).unwrap_or_default();
        assert!(releases.starts_with("file:///tnw-test-no-releases"), "{releases}");
        let program = std::fs::read_to_string(computer.program()).unwrap();
        assert!(program.starts_with("exit 1\n"), "{program}");
    }

    /// The tests of this crate start no service: `setup` comes to the start past its boundary. (The program
    /// named here is not there, so nothing would be started even without the guard.)
    #[cfg(windows)]
    #[test]
    fn a_test_starts_no_service() {
        let scratch = Scratch::new("no-service");
        let mut process = process_in(&scratch, &["setup"]);
        process.program = Some(scratch.0.join("not-there.exe"));
        let app = App {
            process: &process,
            dirs: process.dirs().unwrap(),
            settings: Ok(Settings::default()),
            lang: Lang::En,
            tools: crate::assemble::tool_set().unwrap(),
        };
        let said = crate::cli::background::start_now(&app, Lang::En).expect_err("a service was started");
        assert!(said.contains("no program is started in a test"), "{said}");
    }

    /// On a Windows computer the tests of this crate get nothing that runs or fetches unless they made up a
    /// computer: `reg.exe` and the download are a person's.
    #[cfg(windows)]
    #[test]
    fn a_test_that_made_up_no_computer_is_given_nothing_that_runs_or_fetches() {
        let scratch = Scratch::new("closed");
        let mut process = process_in(&scratch, &["setup"]);
        process.env.push(("USERPROFILE".to_string(), scratch.0.display().to_string()));
        process.program = Some(scratch.0.join("tenawa.exe"));
        let dirs = process.dirs().unwrap();
        let app = App {
            process: &process,
            dirs,
            settings: Ok(Settings::default()),
            lang: Lang::En,
            tools: crate::assemble::tool_set().unwrap(),
        };
        let here = crate::cli::here::Here::of_in(&app, Lang::En).unwrap();
        let fetched = here.with(&app, |place| place.boundary.fetch("x", 1));
        let said = fetched.expect_err("something was fetched").to_string();
        assert!(said.contains("made up no computer"), "{said}");
    }

    #[test]
    fn setup_on_windows_refuses_what_is_not_there_before_it_changes_anything() {
        let (code, said, made) =
            windows_line("refusal-line", &["setup", "--start-mode", "ask", "--capture", "on"]);
        assert_eq!((code, made), (EXIT_FAILED, false), "{said}");
        assert!(said.contains("capture (`--capture on`) is not supported on Windows yet"), "{said}");
    }

    #[test]
    fn setup_on_windows_without_the_engines_program_stops_before_it_changes_anything() {
        let (code, said, made) = windows_line("engine-line", &["setup", "--start-mode", "ask"]);
        assert_eq!((code, made), (EXIT_FAILED, false), "{said}");
        // (The scratch home has no `tar.exe` on its `PATH`: the download is refused before it is named.)
        assert!(said.contains("Windows' own `tar.exe`") && said.contains("Nothing was changed."), "{said}");
    }

    #[test]
    fn the_auto_start_line_says_what_is_registered_and_not_that_it_starts() {
        for (lang, said, not_said) in [
            (Lang::En, "is set to start without a window when you sign in", "starts without a window"),
            (Lang::Ko, "로그인할 때 창 없이 켜지도록 등록", "켜집니다"),
        ] {
            let computer = Computer::new("claim");
            // The first run writes the value, the second finds it.
            for run in ["first", "second"] {
                let step = computer.with(|place| auto_start(place, lang, || Ok(Up::Started(String::new()))));
                assert!(step.did.contains(said) && !step.did.contains(not_said), "{run}: {}", step.did);
            }
        }
    }

    #[test]
    fn a_refused_value_says_that_the_service_was_therefore_not_started() {
        for (lang, said) in [
            (Lang::En, "The service was therefore not started."),
            (Lang::Ko, "따라서 서비스는 켜지 않았습니다."),
        ] {
            let computer = Computer::new("refused-said");
            computer.set("somebody's");
            let step = computer.with(|place| auto_start(place, lang, || Ok(Up::Started(String::new()))));
            assert!(step.did.ends_with(said), "{}", step.did);
        }
    }

    #[test]
    fn a_service_that_ran_already_is_named_by_its_version_or_said_to_be_maybe_older() {
        let computer = Computer::new("already");
        let did = |version: Option<&str>| {
            let up = Up::Already { said: "Running.".to_string(), version: version.map(str::to_string) };
            computer.with(|place| auto_start(place, Lang::En, || Ok(up))).did
        };
        let restart = "`tenawa serve --stop`, then `tenawa setup`";
        let window = "it ends with its window";
        let other = did(Some("0.0.1"));
        assert!(
            other.contains("version 0.0.1") && other.contains(restart) && other.contains(window),
            "{other}"
        );
        let same = did(Some(env!("CARGO_PKG_VERSION")));
        assert!(same.contains("this program's version") && !same.contains(restart), "{same}");
        assert!(same.contains(window), "{same}");
        let unknown = did(None);
        assert!(unknown.contains("may be an older one") && unknown.contains(restart), "{unknown}");
        let started =
            computer.with(|place| auto_start(place, Lang::En, || Ok(Up::Started("Runs.".to_string())))).did;
        assert!(!started.contains(window) && !started.contains(restart), "{started}");
    }

    #[test]
    fn after_a_write_that_could_not_be_confirmed_the_way_back_is_said() {
        let computer = Computer::new("unconfirmed");
        computer.silent_after_a_change.set(true);
        let step = computer.with(|place| auto_start(place, Lang::En, || Ok(Up::Started(String::new()))));
        assert!(step.failed, "{step:?}");
        let undo = step.undo.expect("no way back is said after a write that may have happened");
        assert!(undo.contains("tenawa uninstall") && undo.contains("reg delete"), "{undo}");
    }

    #[test]
    fn after_a_write_that_was_not_reported_the_way_back_is_said() {
        let computer = Computer::new("unreported");
        computer.add_fails.set(true);
        let step = computer.with(|place| auto_start(place, Lang::En, || Ok(Up::Started(String::new()))));
        assert!(step.failed && step.did.contains("did not report"), "{step:?}");
        let undo = step.undo.expect("no way back is said after a write that may have happened");
        assert!(undo.contains("tenawa uninstall") && undo.contains("reg delete"), "{undo}");
    }

    #[test]
    fn a_refused_address_value_lists_no_cloudflare_tunnel_on_windows() {
        let computer = Computer::new("bad-value");
        for lang in ["en", "ko"] {
            let words = ["setup", "--address", "ftp://x", "--language", lang];
            let (code, _, complained) = computer.line(&words);
            assert_eq!(code, EXIT_FAILED, "{complained}");
            assert!(complained.contains("`tailscale`, `none`"), "{complained}");
            assert!(!complained.contains("cloudflare"), "{complained}");
        }
    }

    #[test]
    fn a_cloudflare_tunnel_is_refused_with_its_reason_before_anything() {
        let computer = Computer::new("hostname");
        for asked in [
            options(|o| o.cloudflare_hostname = Some("a.example".to_string())),
            options(|o| o.address = Some(AddressChoice::Cloudflare)),
        ] {
            let said = refused(&computer, &asked, &Settings::default()).unwrap_or_default();
            assert_eq!(said, cloudflare_refused(Lang::En), "{asked:?}");
        }
        for (lang, words) in [
            (Lang::En, ["does not set up a Cloudflare tunnel on Windows", "Nothing was changed."]),
            (Lang::Ko, ["Cloudflare 터널을 만들지 않습니다", "아무것도 바꾸지 않았습니다."]),
        ] {
            let said = cloudflare_refused(lang);
            assert!(words.iter().all(|word| said.contains(word)), "{said}");
        }
    }

    /// The names between backticks of the sentence of a guide that lists the variables `setup` refuses:
    /// what stands between `from` and `to`, in the line that begins with `line`.
    fn variables_of_the_guide(file: &str, line: &str, from: &str, to: &str) -> Vec<String> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../guide").join(file);
        let guide = std::fs::read_to_string(&path).unwrap();
        let paragraph = guide.lines().find(|found| found.starts_with(line)).unwrap_or_default();
        let list = paragraph.split_once(from).and_then(|(_, rest)| rest.split_once(to)).map(|(list, _)| list);
        let mut names: Vec<String> =
            list.unwrap_or_default().split('`').skip(1).step_by(2).map(str::to_string).collect();
        names.sort();
        names
    }

    #[test]
    fn the_guides_name_the_variables_that_setup_refuses_and_no_other() {
        let mut refused: Vec<String> =
            SERVICE_ENV_KEYS.into_iter().filter(|key| *key != "SHELL").map(str::to_string).collect();
        refused.sort();
        let en = variables_of_the_guide(
            "setup.md",
            "**Setup and removal (built).**",
            "would not get when you sign in: ",
            " (also",
        );
        assert_eq!(en, refused, "guide/setup.md");
        let ko = variables_of_the_guide(
            "setup.ko.md",
            "**준비와 제거(만들어 둠).**",
            "받지 못할 변수(",
            ". 계정 전체",
        );
        assert_eq!(ko, refused, "guide/setup.ko.md");
    }

    fn refused(computer: &Computer, options: &Options, settings: &Settings) -> Option<String> {
        computer.with(|place| refusal(place, options, settings, Lang::En))
    }

    #[test]
    fn a_variable_that_sends_the_service_elsewhere_refuses_setup_by_name() {
        let mut computer = Computer::new("variables");
        assert_eq!(refused(&computer, &Options::default(), &Settings::default()), None);
        computer.env("TENAWA_DATA_DIR", "x");
        computer.env("HC_SESSION", "work");
        let said = refused(&computer, &Options::default(), &Settings::default()).unwrap();
        assert!(said.contains("TENAWA_DATA_DIR, HC_SESSION"), "{said}");
        assert!(said.ends_with("Nothing was changed."), "{said}");
        computer.env("SHELL", "bash");
        assert!(!refused(&computer, &Options::default(), &Settings::default()).unwrap().contains("SHELL"));
    }

    #[test]
    fn what_windows_does_not_do_yet_is_refused_before_anything() {
        let computer = Computer::new("not-yet");
        let member = options(|o| o.role = Some(Role::Member));
        assert!(refused(&computer, &member, &Settings::default()).unwrap().contains("joining"));
        let joined = Settings { role: Some(Role::Member), ..Settings::default() };
        assert!(refused(&computer, &Options::default(), &joined).unwrap().contains("joining"));
        let capture = options(|o| o.capture = Some(true));
        assert!(refused(&computer, &capture, &Settings::default()).unwrap().contains("capture"));
        // An outside address, any way but a Cloudflare tunnel, is not refused.
        for address in [
            AddressChoice::Auto,
            AddressChoice::Tailscale,
            AddressChoice::None,
            AddressChoice::Manual("https://a.example".to_string()),
        ] {
            let asked = options(|o| o.address = Some(address.clone()));
            assert_eq!(refused(&computer, &asked, &Settings::default()), None, "{address:?}");
        }
    }

    #[test]
    fn on_windows_setup_looks_for_tailscale_and_knows_that_no_cloudflare_tunnel_is_set_up() {
        let mut computer = Computer::new("known");
        computer.engine_in_its_own_folder();
        computer.program_file(&computer.folder_on_path().join("cloudflared.exe"));
        let known = computer.with(known_of);
        assert_eq!((known.tailscale, known.cloudflared, known.no_cloudflare), (false, false, true));
        computer.with_tailscale();
        assert!(computer.with(known_of).tailscale);
        // Elsewhere a Cloudflare tunnel is set up.
        for os in [Os::MacOs, Os::Linux] {
            let known = computer.with(|place| {
                let platform = Platform { os, arch: place.platform.arch };
                let place = Place {
                    platform,
                    home: place.home.clone(),
                    env: place.env,
                    dirs: place.dirs.clone(),
                    program: place.program.clone(),
                    uid: place.uid,
                    apps_root: place.apps_root.clone(),
                    boundary: place.boundary,
                };
                known_of(&place)
            });
            assert!(!known.no_cloudflare, "{os:?}");
        }
    }

    #[test]
    fn the_first_screen_says_whether_tailscale_was_found() {
        for (there, line) in [(true, "✔ tailscale: found on PATH"), (false, "· tailscale: not found on PATH")]
        {
            // (No engine, so that the first screen is shown with nobody at the terminal.)
            let mut computer = Computer::new("first-screen");
            computer.with_the_tar_of_windows();
            if there {
                computer.with_tailscale();
            }
            let words = ["setup", "--start-mode", "ask", "--address", "none", "--language", "en"];
            let (_, said, complained) = computer.line(&words);
            assert!(said.contains(line), "{said}{complained}");
        }
    }

    #[test]
    fn the_role_and_capture_are_not_asked_and_the_address_is() {
        let mut asked = Options::default();
        prefill(&mut asked);
        assert_eq!((asked.role, asked.capture, asked.address), (Some(Role::Main), Some(false), None));
    }

    /// What the questions come to at a Windows terminal where `typed` answers the address
    /// question, and what was written to the person.
    fn asked_for_the_address(typed: Option<&str>, lang: Lang) -> (Result<AddressPlan, Stop>, String) {
        let mut options = Options { start_mode: Some(StartMode::Ask), ..Options::default() };
        prefill(&mut options);
        let known = Known { tailscale: true, no_cloudflare: true, ..Known::default() };
        let (mut said, mut complained) = (Vec::new(), Vec::new());
        let out = &mut Out { out: &mut said, err: &mut complained };
        let looks = Looks { intro: None, port_443: &|_| Ok(false) };
        let mut keyboard = typed.map(std::io::Cursor::new);
        let keyboard = keyboard.as_mut().map(|keyboard| keyboard as &mut dyn std::io::BufRead);
        let came = resolve(options, &Settings::default(), known, lang, keyboard, out, looks)
            .map(|answers| answers.address);
        (came, String::from_utf8(said).unwrap() + &String::from_utf8(complained).unwrap())
    }

    #[test]
    fn at_a_windows_terminal_the_outside_address_is_asked_and_no_cloudflare_tunnel_is_named() {
        for lang in [Lang::En, Lang::Ko] {
            let (came, said) = asked_for_the_address(Some("y\n"), lang);
            assert_eq!(came, Ok(AddressPlan::Make(AddressChoice::Auto)), "{said}");
            assert!(said.contains(address_question(lang, true)), "{said}");
            assert!(said.contains("Tailscale") && !said.to_lowercase().contains("cloudflare"), "{said}");
            let (came, _) = asked_for_the_address(Some("n\n"), lang);
            assert_eq!(came, Ok(AddressPlan::Make(AddressChoice::None)));
            // Typed anyway: refused with the reason.
            let (came, _) = asked_for_the_address(Some("cloudflare\n"), lang);
            assert_eq!(came, Err(Stop::Refused(cloudflare_refused(lang))));
        }
        // With nobody there the option is asked for, as on the other systems.
        let (came, said) = asked_for_the_address(None, Lang::En);
        assert_eq!(came, Err(Stop::Missing(vec!["--address"])), "{said}");
    }

    #[test]
    fn the_run_value_is_written_and_then_the_service_started() {
        let computer = Computer::new("autostart");
        let mut started = 0;
        let step = computer.with(|place| {
            auto_start(place, Lang::En, || {
                started += 1;
                Ok(Up::Started("The tenawa service runs without a window (pid 7).".to_string()))
            })
        });
        assert!(!step.failed, "{step:?}");
        assert_eq!(started, 1);
        assert!(step.did.contains("was written") && step.did.contains("(pid 7)"), "{}", step.did);
        assert_eq!(computer.value(), Some(computer.command()));
        assert!(step.undo.unwrap().contains("serve --stop"));
    }

    #[test]
    fn a_value_that_is_not_set_starts_nothing() {
        let computer = Computer::new("refused");
        computer.set("somebody's");
        let mut started = 0;
        let step = computer.with(|place| {
            auto_start(place, Lang::En, || {
                started += 1;
                Ok(Up::Started(String::new()))
            })
        });
        assert!(step.failed && step.undo.is_none(), "{step:?}");
        assert_eq!(started, 0, "nothing is started when the value is not set");
        assert_eq!(computer.value().as_deref(), Some("somebody's"));
    }

    #[test]
    fn a_service_that_does_not_start_is_a_failed_step_and_the_value_stays() {
        let computer = Computer::new("no-start");
        let step = computer.with(|place| auto_start(place, Lang::En, || Err("it ended".to_string())));
        assert!(step.failed && step.did.contains("it ended"), "{step:?}");
        assert_eq!(computer.value(), Some(computer.command()));
    }

    #[test]
    fn setup_turns_the_funnel_on_connect_has_the_address_and_uninstall_takes_it_back() {
        let mut computer = Computer::new("funnel");
        computer.engine_in_its_own_folder();
        computer.with_tailscale();
        let address = "https://box.tail1234.ts.net";
        let changes = |computer: &Computer| -> Vec<String> {
            let log = computer.log.borrow();
            let ran = log.iter().filter(|line| line.starts_with("tailscale "));
            ran.filter(|line| !line.ends_with("status --json")).cloned().collect()
        };
        // Setup looks before it asks, and nothing is changed by looking.
        let words = ["setup", "--start-mode", "ask", "--address", "tailscale", "--language", "en"];
        let (_, said, complained) = computer.line(&words);
        assert!(said.contains(&format!("Outside address: {address}")), "{said}{complained}");
        assert!(computer.funnel.get());
        assert_eq!(changes(&computer), ["tailscale funnel --bg 8362"]);
        // `connect` has the address: it is past the address, and asks the service.
        let (code, said, complained) = computer.line(&["connect"]);
        assert_eq!(code, EXIT_FAILED, "{said}{complained}");
        assert!(complained.contains("did not answer"), "{said}{complained}");
        assert!(!complained.contains("no outside address"), "{complained}");
        let (_, said, complained) = computer.line(&["uninstall"]);
        assert!(said.contains("The tunnel setup had turned on is off."), "{said}{complained}");
        assert!(!computer.funnel.get());
        assert_eq!(
            changes(&computer),
            ["tailscale funnel --bg 8362", "tailscale funnel --https=443 --set-path=/ off"]
        );
        let (_, said, _) = computer.line(&["status"]);
        assert!(!said.contains(address), "{said}");
    }

    #[test]
    fn without_the_engines_program_setup_says_so_before_it_changes_anything() {
        let computer = Computer::new("engine");
        let said = computer.with(|place| engine_missing(place, Lang::En)).unwrap();
        assert!(said.contains("herdr-core.exe") && said.ends_with("Nothing was changed."), "{said}");
        computer.program_file(&computer.folder_on_path().join("herdr-core.exe"));
        assert_eq!(computer.with(|place| engine_missing(place, Lang::En)), None);
    }

    #[test]
    fn what_setup_says_of_the_engines_place_on_windows_names_both_places_and_no_unix_way() {
        let computer = Computer::new("places");
        for lang in [Lang::En, Lang::Ko] {
            let missing = computer.with(|place| engine_missing(place, lang)).unwrap();
            let intro = intro(lang, None, "from https://releases.example", true, false);
            let off = off_path_said(lang, "the-folder");
            assert!(off.contains("the-folder") && off.contains("PATH"), "{off}");
            for said in [&missing, &intro] {
                assert!(said.contains("PATH") && said.contains(WINDOWS_INSTALL_DIR_SHOWN), "{said}");
            }
            for said in [&missing, &intro, &off] {
                assert!(
                    !said.contains("`hc`") && !said.contains("login shell") && !said.contains("로그인 셸"),
                    "{said}"
                );
            }
        }
    }

    /// The report of `setup`'s steps, carried out on `computer`: its own boundary runs the programs, and the
    /// process names no program file, so that no service is started on any operating system.
    fn carried_out(computer: &Computer, lang: Lang) -> String {
        carried_out_saying(computer, lang, false)
    }

    /// The same, with the answer to the question about the engine.
    fn carried_out_saying(computer: &Computer, lang: Lang, install_engine: bool) -> String {
        carried_out_with(computer, lang, install_engine, ensure_engine)
    }

    /// The same, with the engine step of the test's own.
    fn carried_out_with(
        computer: &Computer,
        lang: Lang,
        install_engine: bool,
        engine_step: impl FnOnce(&Place<'_>) -> Result<EngineThere, EngineError>,
    ) -> String {
        let (mut said, mut complained) = (Vec::new(), Vec::new());
        let out = &mut Out { out: &mut said, err: &mut complained };
        computer.with(|place| carried_out_into(place, lang, install_engine, engine_step, out));
        String::from_utf8(said).unwrap() + &String::from_utf8(complained).unwrap()
    }

    /// The steps of `setup` on `place`, written to `out`.
    fn carried_out_into(
        place: &Place<'_>,
        lang: Lang,
        install_engine: bool,
        engine_step: impl FnOnce(&Place<'_>) -> Result<EngineThere, EngineError>,
        out: &mut Out<'_>,
    ) {
        let process = process(&["setup"]);
        let app = App {
            process: &process,
            dirs: place.dirs.clone(),
            settings: Ok(Settings::default()),
            lang,
            tools: crate::assemble::tool_set().unwrap(),
        };
        let answers = Answers {
            install_engine,
            engine_start: None,
            role: Role::Main,
            capture: false,
            shell: None,
            start_mode: Some(StartMode::Ask),
            address: AddressPlan::Keep,
            cloudflare_hostname: None,
            language: None,
            default_agent: None,
            main_address: None,
            host: None,
            ca_file: None,
        };
        let spoken = Spoken { lang, write: None, from: LanguageFrom::Display };
        carry_out(&app, place, &answers, &Settings::default(), spoken, engine_step, out);
    }

    /// Standard output of which only what was flushed is seen, as of a program that is still running.
    #[derive(Clone, Default)]
    struct Flushed(std::rc::Rc<std::cell::RefCell<(Vec<u8>, Vec<u8>)>>);

    impl Flushed {
        fn seen(&self) -> String {
            String::from_utf8(self.0.borrow().1.clone()).unwrap()
        }
    }

    impl std::io::Write for Flushed {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().0.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            let mut held = self.0.borrow_mut();
            let waiting = std::mem::take(&mut held.0);
            held.1.extend(waiting);
            Ok(())
        }
    }

    /// What a person has seen when the engine step begins, and all that was written to standard output when
    /// that step ends without an engine (so that nothing follows it).
    fn seen_around_the_engine_step(computer: &Computer, lang: Lang, os: Os) -> (String, String) {
        let window = Flushed::default();
        let mut stdout = window.clone();
        let mut complained = Vec::new();
        let out = &mut Out { out: &mut stdout, err: &mut complained };
        let mut at_the_step = None;
        computer.with(|place| {
            let place = Place {
                platform: Platform { os, arch: place.platform.arch },
                home: place.home.clone(),
                env: place.env,
                dirs: place.dirs.clone(),
                program: place.program.clone(),
                uid: place.uid,
                apps_root: place.apps_root.clone(),
                boundary: place.boundary,
            };
            let engine_step = |_: &Place<'_>| {
                at_the_step = Some(window.seen());
                Err(EngineError::NoOwnFolder)
            };
            carried_out_into(&place, lang, true, engine_step, out);
        });
        std::io::Write::flush(&mut stdout).unwrap();
        (at_the_step.expect("the engine step was not reached"), window.seen())
    }

    #[test]
    fn the_download_is_said_before_it_begins_and_only_when_there_is_one() {
        for (lang, line) in [
            (Lang::En, "Downloading the engine (about 4 MB)…\n"),
            (Lang::Ko, "엔진을 받는 중입니다(약 4MB). 잠시 기다리세요…\n"),
        ] {
            let mut computer = Computer::new("download-said");
            computer.with_the_tar_of_windows();
            let said = seen_around_the_engine_step(&computer, lang, Os::Windows);
            assert_eq!(said, (line.to_string(), line.to_string()));

            // Elsewhere nothing is added to what setup says.
            let said = seen_around_the_engine_step(&computer, lang, Os::Linux);
            assert_eq!(said, (String::new(), String::new()));

            // With an engine there (also one that came after the question) nothing is downloaded.
            computer.engine_in_its_own_folder();
            let said = seen_around_the_engine_step(&computer, lang, Os::Windows);
            assert_eq!(said, (String::new(), String::new()));
        }
    }

    #[test]
    fn an_engine_only_in_its_own_folder_is_said_as_it_is_by_both_engine_lines() {
        for (lang, engine, off_path, start, searched) in [
            (
                Lang::En,
                "- Engine: ",
                "is not on PATH. tenawa looks in that folder itself",
                "- Engine start: ",
                "else the one in the engine's own folder",
            ),
            (
                Lang::Ko,
                "- 엔진: ",
                "PATH 에 없습니다. tenawa 가 그 폴더를 스스로 찾으므로",
                "- 엔진 켜기: ",
                "거기 없으면 엔진의 폴더",
            ),
        ] {
            let mut computer = Computer::new("own-folder");
            computer.engine_in_its_own_folder();
            let report = carried_out(&computer, lang);
            let line = |begins: &str| {
                report.lines().find(|line| line.starts_with(begins)).unwrap_or_else(|| panic!("{report}"))
            };
            let said = line(engine);
            assert!(said.contains(off_path), "{said}");
            assert!(
                !said.contains("`hc`") && !said.contains("login shell") && !said.contains("로그인 셸"),
                "{said}"
            );
            let said = line(start);
            assert!(said.contains("PATH") && said.contains(searched), "{said}");
            assert!(said.contains(WINDOWS_INSTALL_DIR_SHOWN), "{said}");
        }
    }

    /// What the questions come to on a computer without an engine, with `typed` at the terminal (`None`:
    /// nobody is there): whether the engine is downloaded, and what was written to the person.
    fn asked_for_the_engine(typed: Option<&str>) -> (Result<bool, Stop>, String) {
        let mut options = Options {
            start_mode: Some(StartMode::Ask),
            // (Answered, so that the engine's question is the only one.)
            address: Some(AddressChoice::None),
            ..Options::default()
        };
        let known = Known { engine_to_install: true, ..Known::default() };
        prefill(&mut options);
        let (mut said, mut complained) = (Vec::new(), Vec::new());
        let out = &mut Out { out: &mut said, err: &mut complained };
        let looks = Looks {
            intro: Some("FIRST-SCREEN\n".to_string()),
            port_443: &|_| Err("not looked at".to_string()),
        };
        let mut keyboard = typed.map(std::io::Cursor::new);
        let keyboard = keyboard.as_mut().map(|keyboard| keyboard as &mut dyn std::io::BufRead);
        let came = resolve(options, &Settings::default(), known, Lang::En, keyboard, out, looks)
            .map(|answers| answers.install_engine);
        (came, String::from_utf8(said).unwrap())
    }

    #[test]
    fn at_a_terminal_only_a_yes_downloads_the_engine_and_with_nobody_there_setup_is_the_consent() {
        for typed in ["y\n", "yes\n"] {
            let (came, said) = asked_for_the_engine(Some(typed));
            assert_eq!(came, Ok(true), "{typed:?}");
            assert!(said.find("FIRST-SCREEN") < said.find("[y/n]"), "the screen comes first: {said}");
        }
        for typed in ["n\n", "\n\n\n", "", "later\n\n\n"] {
            assert_eq!(asked_for_the_engine(Some(typed)).0, Err(Stop::NoEngine), "{typed:?}");
        }
        // Enter is no answer: the question is asked again, and a yes after it counts.
        assert_eq!(asked_for_the_engine(Some("\ny\n")).0, Ok(true));
        let (came, said) = asked_for_the_engine(None);
        assert_eq!(came, Ok(true));
        assert!(said.contains("FIRST-SCREEN") && !said.contains("[y/n]"), "{said}");
    }

    #[test]
    fn what_cannot_be_placed_is_refused_before_the_download_is_named_or_asked() {
        let mut computer = Computer::new("cannot");
        computer.with_the_tar_of_windows();
        let folder = computer.engine_folder();
        std::fs::create_dir_all(&folder).unwrap();
        computer.others_may_write(&folder);
        let (code, said, complained) = computer.line(&["setup", "--start-mode", "ask", "--address", "none"]);
        assert_eq!(code, EXIT_FAILED, "{said}{complained}");
        assert!(complained.contains("another account of this computer may write"), "{complained}");
        assert!(complained.trim_end().ends_with("Nothing was changed."), "{complained}");
        assert!(!said.contains(".zip"), "{said}");
        assert_eq!(*computer.log.borrow(), Vec::<String>::new());
        assert_eq!(computer.value(), None);
    }

    #[test]
    fn an_engine_that_is_gone_when_it_comes_to_it_is_not_downloaded_unasked() {
        let mut computer = Computer::new("gone");
        computer.with_the_tar_of_windows();
        let report = carried_out_saying(&computer, Lang::En, false);
        assert!(report.contains("No `herdr-core.exe` was found"), "{report}");
        assert_eq!(*computer.log.borrow(), Vec::<String>::new());
    }

    #[test]
    fn after_a_yes_the_download_is_asked_for_and_a_failure_names_no_installer_of_another_system() {
        for lang in [Lang::En, Lang::Ko] {
            let mut computer = Computer::new("yes");
            computer.with_the_tar_of_windows();
            let report = carried_out_saying(&computer, lang, true);
            let log = computer.log.borrow().clone();
            assert!(
                log.iter().any(|entry| entry.starts_with("fetch ") && entry.ends_with("manifest.json")),
                "{log:?}"
            );
            assert!(!report.contains("curl") && !report.contains("install.sh"), "{report}");
            assert!(
                report.contains(WINDOWS_INSTALL_DIR_SHOWN) && report.contains("tenawa setup"),
                "{report}"
            );
            assert_eq!(computer.value(), None, "setup went on without an engine");
        }
    }

    #[test]
    fn what_setup_will_do_names_the_download_before_it_is_asked() {
        for (lang, unsigned) in
            [(Lang::En, "no signature is checked"), (Lang::Ko, "서명은 확인하지 않습니다")]
        {
            let said = intro(lang, None, "from https://releases.example", true, false);
            for part in [
                "herdr-core-windows-x86_64.zip",
                TESTED_VERSION,
                "https://releases.example",
                WINDOWS_INSTALL_DIR_SHOWN,
                "SHA-256",
                unsigned,
            ] {
                assert!(said.contains(part), "{part}: {said}");
            }
            let found = intro(lang, Some("the-engine"), "from https://releases.example", true, false);
            assert!(!found.contains("releases.example") && !found.contains(".zip"), "{found}");
        }
        // An address of the environment is not printed.
        let computer = Computer::new("address");
        let said = computer.with(|place| download_from(place, Lang::En));
        assert_eq!(said, "from the address in HERDR_RELEASES_URL");
    }

    #[test]
    fn after_a_download_it_is_said_that_no_signature_was_checked_and_how_to_remove_it() {
        for (lang, unsigned) in
            [(Lang::En, "no signature was checked"), (Lang::Ko, "서명은 확인하지 않았습니다")]
        {
            assert!(checked_said(lang).contains(unsigned), "{}", checked_said(lang));
            let undo = engine_undo(lang, "the-folder");
            assert!(
                undo.contains("the-folder") && undo.contains("herdr-core.exe") && !undo.contains(" hc "),
                "{undo}"
            );
        }
    }

    #[test]
    fn the_engine_line_of_a_download_says_what_was_checked_on_windows_only() {
        let engine = |installed: bool| EngineThere {
            program: "the-program".into(),
            version: "0.1.21".to_string(),
            installed,
            on_path: false,
            signature: Signature::NotChecked,
            app_bundle: false,
            placed: Vec::new(),
        };
        for (lang, unsigned) in
            [(Lang::En, "no signature was checked"), (Lang::Ko, "서명은 확인하지 않았습니다")]
        {
            let (did, undo) = engine_told(lang, &engine(true), "the-program", "the-folder", true);
            assert!(did.contains(unsigned), "{did}");
            let undo = undo.expect("no way back is said after a download");
            assert!(undo.contains("the-folder") && !undo.contains(" hc "), "{undo}");
            // An engine that was there: nothing was downloaded, so nothing of a check or a way back.
            let (did, undo) = engine_told(lang, &engine(false), "the-program", "the-folder", true);
            assert!(!did.contains(unsigned) && undo.is_none(), "{did}");
            let (did, undo) = engine_told(lang, &engine(true), "the-program", "the-folder", false);
            assert!(!did.contains(unsigned) && undo.unwrap().contains("hc"), "{did}");
        }
    }

    /// The engine step of a run that downloaded and placed: a stand-in file in the engine's folder, which
    /// nothing runs.
    fn placed(place: &Place<'_>) -> EngineThere {
        let program = engine_of(place);
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, "exit 1\n").unwrap();
        EngineThere {
            program,
            version: "0.1.21".to_string(),
            installed: true,
            on_path: false,
            signature: Signature::NotChecked,
            app_bundle: false,
            placed: Vec::new(),
        }
    }

    fn engine_of(place: &Place<'_>) -> std::path::PathBuf {
        let local = place.var("LOCALAPPDATA").unwrap();
        tenawa_core::engine::windows_install_dir(Path::new(&local)).join("herdr-core.exe")
    }

    #[test]
    fn an_engine_that_this_run_placed_is_reported_with_the_steps_after_it() {
        for (lang, parts) in [
            (
                Lang::En,
                ["was installed", "no signature was checked", "delete herdr-core.exe", "- Engine start: "],
            ),
            (
                Lang::Ko,
                [
                    "설치했습니다",
                    "서명은 확인하지 않았습니다",
                    "herdr-core.exe 와 함께 온 것",
                    "- 엔진 켜기: ",
                ],
            ),
        ] {
            let mut computer = Computer::new("placed");
            computer.with_the_tar_of_windows();
            let report = carried_out_with(&computer, lang, true, |place| Ok(placed(place)));
            for part in parts {
                assert!(report.contains(part), "{part}: {report}");
            }
            assert_eq!(computer.value(), Some(computer.command()));
        }
    }

    #[test]
    fn a_placed_engine_that_does_not_answer_is_said_to_be_there_and_no_other_way_is_advised() {
        for (lang, there, again) in [
            (Lang::En, "it was put there", "Run `tenawa setup` again"),
            (Lang::Ko, "그대로 두었습니다", "`tenawa setup` 을 다시 실행하세요"),
        ] {
            let mut computer = Computer::new("silent");
            computer.with_the_tar_of_windows();
            let report = carried_out_with(&computer, lang, true, |place| {
                let program = placed(place).program;
                let problem = EngineError::NoAnswer { program: program.clone(), problem: "slow".to_string() };
                Err(EngineError::Placed { program, problem: Box::new(problem), placed: Vec::new() })
            });
            assert!(report.contains(there) && report.contains(again), "{report}");
            assert!(report.contains("herdr-core.exe"), "{report}");
            for wrong in ["To put the engine there yourself", "엔진을 직접 놓으려면", "curl"] {
                assert!(!report.contains(wrong), "{wrong}: {report}");
            }
            assert_eq!(computer.value(), None, "setup went on");
        }
    }

    /// The `engine-placed` lines of the setup record.
    fn placed_lines(computer: &Computer) -> Vec<String> {
        computer.with(|place| {
            std::fs::read_to_string(place.dirs.data.join("setup-made"))
                .unwrap_or_default()
                .lines()
                .filter(|line| line.starts_with("engine-placed"))
                .map(str::to_string)
                .collect()
        })
    }

    /// A list of what a run placed, of one file.
    fn one_placed(path: &std::path::Path) -> Vec<PlacedEntry> {
        vec![PlacedEntry { path: path.to_path_buf(), was: PlacedAs::File { sha256: "0".repeat(64) } }]
    }

    #[test]
    fn the_record_says_what_this_run_placed_also_when_the_engine_then_does_not_answer() {
        for (name, listed, silent) in
            [("placed", true, false), ("there", false, false), ("silent", true, true)]
        {
            let mut computer = Computer::new(&format!("record-{name}"));
            computer.with_the_tar_of_windows();
            let report = carried_out_with(&computer, Lang::En, true, |place| {
                let mut engine = EngineThere { installed: listed, ..placed(place) };
                let program = engine.program.clone();
                engine.placed = if listed { one_placed(&program) } else { Vec::new() };
                if silent {
                    let problem =
                        EngineError::NoAnswer { program: program.clone(), problem: "slow".to_string() };
                    let placed = engine.placed;
                    return Err(EngineError::Placed { program, problem: Box::new(problem), placed });
                }
                Ok(engine)
            });
            // (The run went past the engine step: to its end, or to the words of a silent engine.)
            let reached = if silent { "it was put there" } else { "- Engine start: " };
            assert!(report.contains(reached), "{name}: {report}");
            let program = computer.with(|place| engine_of(place).display().to_string());
            let expected: Vec<String> = if listed {
                vec![format!("engine-placed\tfile\t{}\t{program}", "0".repeat(64))]
            } else {
                Vec::new()
            };
            assert_eq!(placed_lines(&computer), expected, "{name}");
        }
    }

    /// Also a run whose engine then does not answer.
    #[test]
    fn a_later_run_drops_the_lines_that_no_longer_hold() {
        for silent in [false, true] {
            let mut computer = Computer::new(if silent { "stale-silent" } else { "stale" });
            computer.engine_in_its_own_folder();
            computer.with(|place| {
                let gone = place.dirs.data.join("gone.exe");
                tenawa_store::ensure_private_folder(&place.dirs.data).unwrap();
                tenawa_setup::made::remember_engine_placed(place, &one_placed(&gone)).unwrap();
            });
            assert_eq!(placed_lines(&computer).len(), 1);
            carried_out_with(&computer, Lang::En, silent, |place| {
                let engine = EngineThere { installed: false, ..placed(place) };
                if silent {
                    let program = engine.program;
                    let problem =
                        EngineError::NoAnswer { program: program.clone(), problem: "slow".to_string() };
                    return Err(EngineError::Placed {
                        program,
                        problem: Box::new(problem),
                        placed: Vec::new(),
                    });
                }
                Ok(engine)
            });
            assert_eq!(placed_lines(&computer), Vec::<String>::new(), "silent: {silent}");
        }
    }

    /// A run that cannot write what it placed stops there, before it writes its settings, and still says the
    /// engine.
    #[test]
    fn a_run_that_cannot_record_what_it_placed_stops_before_the_settings() {
        let mut computer = Computer::new("record-refused");
        computer.with_the_tar_of_windows();
        let report = carried_out_with(&computer, Lang::En, true, |place| {
            for folder in [&place.dirs.config, &place.dirs.data] {
                std::fs::create_dir_all(folder.parent().unwrap()).unwrap();
                tenawa_store::ensure_private_folder(folder).unwrap();
            }
            std::fs::create_dir(place.dirs.data.join(RECORD_LOCK)).unwrap();
            let mut engine = placed(place);
            engine.placed = one_placed(&engine.program);
            Ok(engine)
        });
        assert!(report.contains("the setup record could not be written"), "{report}");
        assert!(report.contains("was installed"), "{report}");
        let settings = computer.with(|place| place.dirs.config.join(tenawa_store::SETTINGS_FILE));
        assert!(!settings.exists(), "the run went on to the settings");
    }

    /// A computer on which npm put `tenawa` into `<root>/<folder>`, with a `Path` of the account and one of
    /// the machine that hold other things. `npm` is the folder.
    fn npm_computer(name: &str, folder: &str) -> (Computer, std::path::PathBuf) {
        let mut computer = Computer::new(name);
        computer.engine_in_its_own_folder();
        let npm = computer.root_folder().join(folder);
        computer.installed_below(&npm, true);
        let other = computer.root_folder().join("other");
        *computer.user_path.lock().unwrap() = Some(format!("REG_EXPAND_SZ    {}", other.display()));
        *computer.machine_path.lock().unwrap() = Some(format!("REG_SZ    {}", other.display()));
        (computer, npm)
    }

    fn not_found(computer: &Computer) -> Option<std::path::PathBuf> {
        let process = computer.process(&["doctor"]);
        computer.with(|place| tenawa_setup::npm_folder_off_path(place, &|name| process.var_of_any_case(name)))
    }

    #[test]
    fn a_new_window_that_will_not_find_tenawa_is_told_by_setup_and_doctor() {
        for (lang, word, label, window) in [
            ("en", "a new window will not find `tenawa`", "Command", "In a Command Prompt window"),
            ("ko", "새 창에서는 `tenawa` 를 찾지 못합니다", "명령 찾기", "명령 프롬프트 창"),
        ] {
            // Where the folder lies, and whether `APPDATA` names the folder above it: npm's usual folder,
            // another folder below the home, another folder elsewhere (with `APPDATA` naming something).
            for (case, folder, appdata) in
                [("usual", "npm", Some("")), ("home", "home/tools", None), ("else", "other-npm", Some(""))]
            {
                let (mut computer, npm) = npm_computer(&format!("npm-said-{case}-{lang}"), folder);
                if let Some(below) = appdata {
                    let root = computer.root_folder().join(below).display().to_string();
                    computer.env("APPDATA", &root);
                }
                let (named, typed) = match case {
                    "usual" => (r"%APPDATA%\npm".to_string(), r"%APPDATA%\npm".to_string()),
                    "home" => ("~/tools".to_string(), r"%USERPROFILE%\tools".to_string()),
                    _ => (npm.display().to_string(), npm.display().to_string()),
                };
                let line = format!("set \"PATH=%PATH%;{typed}\"");
                let words = ["setup", "--start-mode", "ask", "--address", "none", "--language", lang];
                // (No test starts a service, so setup does not end well here: only its report is looked at.)
                let (_, said, _) = computer.line(&words);
                let told: Vec<&str> = said.lines().filter(|line| line.contains(word)).collect();
                assert!(told.len() == 1 && told[0].starts_with(&format!("- {label}: ")), "{said}");
                assert!(told[0].contains(&line) && told[0].contains("setx"), "{said}");
                assert!(told[0].contains(window) && told[0].contains(&format!(" {named}")), "{said}");
                let (code, said, complained) = computer.line(&["doctor"]);
                let lines: Vec<&str> = said.lines().collect();
                let at = lines
                    .iter()
                    .position(|line| line.trim_start().starts_with('?') && line.contains(label))
                    .unwrap_or_else(|| panic!("no `?` line: {said}{complained}"));
                let about = lines[at..at + 2].join("\n");
                assert!(about.contains(&line) && about.contains(window), "{about}");
                assert!(about.contains(&format!(" {named}")), "{about}");
                // Where the folder has another name, its path (and the account name in it) is not written.
                if case != "else" {
                    let full = npm.display().to_string();
                    assert!(!told[0].contains(&full) && !about.contains(&full), "{about}");
                }
                // A `?` line: nothing to fix on its account.
                assert!(
                    !said.lines().any(|line| line.trim_start().starts_with('✘') && line.contains(label)),
                    "{code} {said}"
                );
            }
        }
    }

    #[test]
    fn nothing_is_said_where_a_new_window_finds_tenawa_or_it_cannot_be_told() {
        let set =
            |value: &std::sync::Mutex<Option<String>>, text: Option<String>| *value.lock().unwrap() = text;
        // In the account's `Path`, written with a variable that this process has.
        let (mut computer, npm) = npm_computer("npm-variable", "npm");
        let root = computer.root_folder().display().to_string();
        computer.env("APPDATA", &root);
        assert_eq!(not_found(&computer), Some(npm.clone()));
        set(&computer.user_path, Some(r"REG_EXPAND_SZ    C:\x;%APPDATA%\npm".to_string()));
        assert_eq!(not_found(&computer), None, "expanded");
        set(&computer.user_path, Some(r"REG_EXPAND_SZ    %AppData%\npm".to_string()));
        assert_eq!(not_found(&computer), None, "the name in another case");
        // (Known, not merely silent: the other folder of the same variable is told.)
        set(&computer.user_path, Some(r"REG_EXPAND_SZ    %AppData%\elsewhere".to_string()));
        assert_eq!(not_found(&computer), Some(npm.clone()), "the name in another case is known");
        // The same text in a value that Windows does not expand names no folder.
        set(&computer.user_path, Some(r"REG_SZ    %APPDATA%\npm".to_string()));
        assert_eq!(not_found(&computer), Some(npm.clone()));
        // In the machine's `Path`; in another letter case with a separator at the end; in quotes.
        let (computer, npm) = npm_computer("npm-machine", "npm");
        let text = npm.display().to_string();
        set(&computer.machine_path, Some(format!("REG_SZ    C:\\x;{text}")));
        assert_eq!(not_found(&computer), None, "machine");
        set(&computer.machine_path, Some(format!("REG_SZ    {}\\", text.to_uppercase())));
        assert_eq!(not_found(&computer), None, "case and trailing backslash");
        set(&computer.machine_path, Some(format!("REG_SZ    \"{text}\"")));
        assert_eq!(not_found(&computer), None, "quoted");
        set(&computer.machine_path, Some(format!("REG_SZ    {}", text.replace('\\', "/"))));
        assert_eq!(not_found(&computer), None, "forward slashes");
        set(&computer.machine_path, Some(format!("REG_SZ    {}", text.replace('/', "\\"))));
        assert_eq!(not_found(&computer), None, "backslashes");
        // Another folder of the `Path` holds a `tenawa` (a shim of a version manager, a link to the folder).
        let shims = computer.root_folder().join("shims");
        std::fs::create_dir_all(&shims).unwrap();
        set(&computer.machine_path, Some(format!("REG_SZ    {}", shims.display())));
        assert_eq!(not_found(&computer), Some(npm.clone()));
        std::fs::write(shims.join("tenawa.exe"), "").unwrap();
        assert_eq!(not_found(&computer), None, "found elsewhere");
        // A relative entry names no folder of its own: it is not looked into, even where this process
        // would find the file through it.
        let here = std::env::current_dir().unwrap();
        let up = "../".repeat(here.components().count());
        let below: std::path::PathBuf =
            shims.components().filter(|part| matches!(part, std::path::Component::Normal(_))).collect();
        let relative = std::path::Path::new(&up).join(below);
        if relative.join("tenawa.exe").is_file() {
            set(&computer.machine_path, Some(format!("REG_SZ    {}", relative.display())));
            assert_eq!(not_found(&computer), Some(npm.clone()), "relative");
        } else if !cfg!(windows) {
            panic!("the relative path does not reach the file: {}", relative.display());
        }
        // What cannot be read, or cannot be understood: either value, no line of it, an unknown variable.
        for (name, user, machine) in [
            ("user-unread", None, Some("REG_SZ    C:\\x")),
            ("machine-unread", Some("REG_SZ    C:\\x"), None),
            ("another-type", Some("REG_DWORD    0x1"), Some("REG_SZ    C:\\x")),
            ("unknown-variable", Some("REG_EXPAND_SZ    %TNW_NOPE%\\bin"), Some("REG_SZ    C:\\x")),
        ] {
            let (computer, _) = npm_computer(&format!("npm-{name}"), "npm");
            set(&computer.user_path, user.map(str::to_string));
            set(&computer.machine_path, machine.map(str::to_string));
            assert_eq!(not_found(&computer), None, "{name}");
        }
        // Not npm's layout: no command beside `node_modules` (bun, pnpm, a folder of a project); not below a
        // `node_modules` at all.
        let mut computer = Computer::new("npm-no-command");
        let folder = computer.root_folder().join("global");
        computer.installed_below(&folder, false);
        set(&computer.user_path, Some("REG_SZ    C:\\x".to_string()));
        set(&computer.machine_path, Some("REG_SZ    C:\\x".to_string()));
        assert_eq!(not_found(&computer), None, "no command");
        let computer = Computer::new("npm-plain");
        std::fs::write(computer.root_folder().join("tenawa.cmd"), "").unwrap();
        assert_eq!(not_found(&computer), None, "not in a package folder");
        assert!(computer.log.borrow().is_empty(), "reg.exe was asked where there was nothing to ask");
        // Not Windows.
        let (computer, npm) = npm_computer("npm-linux", "npm");
        // (A program of that name on such a computer is not what reads a registry.)
        computer.program_file(&computer.folder_on_path().join("reg"));
        computer.with(|place| {
            let linux = Place {
                home: place.home.clone(),
                env: place.env,
                dirs: place.dirs.clone(),
                program: place.program.clone(),
                platform: Platform { os: Os::Linux, arch: place.platform.arch },
                uid: place.uid,
                apps_root: place.apps_root.clone(),
                boundary: place.boundary,
            };
            assert_eq!(tenawa_setup::npm_folder_off_path(&linux, &|_| None), None, "linux");
        });
        assert_eq!(not_found(&computer), Some(npm));
    }

    /// An account whose folder has letters outside ASCII: `reg.exe` writes in the console's code page, so a
    /// literal entry with such letters cannot be compared.
    #[test]
    fn an_entry_that_cannot_be_compared_silences_only_where_it_could_be_the_folder() {
        let (computer, npm) = npm_computer("npm-hangul", "\u{ac00}-npm");
        let plain = computer.root_folder().join("other").display().to_string();
        assert_eq!(not_found(&computer), Some(npm), "no such entry");
        *computer.user_path.lock().unwrap() = Some(format!("REG_SZ    C:\\\u{fffd}\u{fffd};{plain}"));
        assert_eq!(not_found(&computer), None, "an entry that may be the folder");
        let (computer, npm) = npm_computer("npm-ascii", "npm");
        *computer.user_path.lock().unwrap() = Some("REG_SZ    C:\\\u{fffd}\u{fffd}".to_string());
        assert_eq!(not_found(&computer), Some(npm), "it cannot be an ASCII folder");
    }

    /// Each of the three endings between the engine step and the report, made to happen by what the engine step
    /// leaves in the way.
    #[test]
    fn a_later_failure_still_says_that_an_engine_was_placed() {
        // (Nothing to leave: the data folder of this computer lies behind a file.)
        let folders: &dyn Fn(&Place<'_>) = &|_| {};
        // (tenawa's folders are made as tenawa makes them: the store of Windows refuses a folder that is not
        // the account's alone, which one made with `std` in an elevated session is not.)
        let folders_of_tenawa = |place: &Place<'_>| {
            for folder in [&place.dirs.config, &place.dirs.data] {
                std::fs::create_dir_all(folder.parent().unwrap()).unwrap();
                tenawa_store::ensure_private_folder(folder).unwrap();
            }
        };
        let settings: &dyn Fn(&Place<'_>) = &|place| {
            folders_of_tenawa(place);
            std::fs::create_dir(place.dirs.config.join(tenawa_store::SETTINGS_FILE)).unwrap();
        };
        // (The record itself is read when the folders are made; writing it takes its lock, which is a folder
        // here.)
        let record: &dyn Fn(&Place<'_>) = &|place| {
            folders_of_tenawa(place);
            std::fs::create_dir(place.dirs.data.join(RECORD_LOCK)).unwrap();
        };
        for (name, in_the_way, said) in [
            ("folders", folders, "tenawa's folders could not be made"),
            ("settings", settings, "the settings could not be written"),
            ("record", record, "the setup record could not be written"),
        ] {
            for installed in [true, false] {
                let mut computer = Computer::new(&format!("late-{name}"));
                computer.with_the_tar_of_windows();
                if name == "folders" {
                    computer.data_behind_a_file();
                }
                let report = carried_out_with(&computer, Lang::En, true, |place| {
                    let engine = EngineThere { installed, ..placed(place) };
                    in_the_way(place);
                    Ok(engine)
                });
                assert!(report.contains(said), "{name}: {report}");
                // Only the engine line: nothing of a report that ran to its end.
                assert!(!report.contains("To take away everything setup made"), "{name}: {report}");
                // With nothing installed in this run, no line of the report is said.
                assert_eq!(report.contains("- Engine: "), installed, "{name}: {report}");
                assert_eq!(report.contains("was installed"), installed, "{name}: {report}");
                assert_eq!(computer.value(), None, "{name}: setup went on");
            }
        }
    }

    #[test]
    fn without_a_terminal_the_first_screen_does_not_wait_for_answers() {
        for (lang, waiting) in [(Lang::En, "Your answers below"), (Lang::Ko, "아래 답에 따라")] {
            let download = download_from_said(lang);
            assert!(intro(lang, None, &download, true, false).contains(waiting));
            let alone = intro(lang, None, &download, false, false);
            assert!(!alone.contains(waiting), "{alone}");
        }
        assert!(download_from_said(Lang::Ko).contains("주소에서"), "{}", download_from_said(Lang::Ko));
    }

    /// What the first screen says of where the download comes from, when the environment names the place.
    fn download_from_said(lang: Lang) -> String {
        Computer::new("from").with(|place| download_from(place, lang))
    }

    /// Only an address that is not the built-in one is kept off the screen: the built-in one is said as it
    /// is, also when the environment names it, with or without the slash at its end.
    #[test]
    fn the_first_screen_says_the_built_in_address_when_the_environment_names_it() {
        for given in [RELEASES_URL.to_string(), format!("{RELEASES_URL}/")] {
            for (lang, said) in
                [(Lang::En, format!("from {RELEASES_URL}")), (Lang::Ko, format!("{RELEASES_URL} 에서"))]
            {
                let mut computer = Computer::new("built-in");
                computer.env(RELEASES_ENV, &given);
                assert_eq!(computer.with(|place| download_from(place, lang)), said, "{given}");
            }
        }
    }

    #[test]
    fn on_windows_the_language_of_the_account_is_spoken_and_not_written() {
        // The locale variables of the window say English; the account is Korean.
        let var = |key: &str| (key == "LANG").then(|| "en_US.UTF-8".to_string());
        let settings = Ok(Settings::default());
        let spoken = language_of_run(true, Lang::Ko, None, &settings, &var);
        assert_eq!((spoken.lang, spoken.write), (Lang::Ko, None));
        // A language asked for is written; elsewhere the locale names it.
        assert_eq!(language_of_run(true, Lang::Ko, Some(Language::En), &settings, &var).lang, Lang::En);
        assert_eq!(language_of_run(false, Lang::Ko, None, &settings, &var).lang, Lang::En);
    }

    #[test]
    fn a_herdr_app_that_was_not_looked_for_is_not_said_to_be_missing() {
        for (lang, missing) in [(Lang::En, "not found"), (Lang::Ko, "찾지 못했")] {
            let said = herdr_said(lang, &HerdrApp::NotLookedFor);
            assert!(!said.contains(missing), "{said}");
        }
    }
}
