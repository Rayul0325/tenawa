//! `tenawa serve --detach` and `tenawa serve --stop`: the service of Windows without a window
//! (decision 0119).
//!
//! `--detach` starts this same program as `serve --detached` in a console that has no window, with its
//! standard input and output closed and its error output added to `service.log` in the data folder (made so
//! that the account alone can use it), waits until that service answers, and ends. The service it starts
//! has the whole environment of the caller, as the engine it may start does (decision 0106). `--stop` asks
//! the service over its own pipe to end, which only a service started this way does.
//!
//! On macOS and Linux all three options are refused: nothing is started, made or changed there.

#[cfg(not(windows))]
use super::Out;
use crate::lang::Lang;
#[cfg(not(windows))]
use crate::lang::Words;
use clap::{Arg, ArgAction, ArgMatches, Command};

/// The options of `serve` that exist on Windows only, in the order in which one is named.
const OPTIONS: [&str; 3] = ["detach", "stop", "detached"];

/// The options added to `serve`. Where they are refused they are left out of the help.
pub(super) fn options(command: Command, lang: Lang) -> Command {
    let hidden_here = !cfg!(windows);
    command
        .arg(
            Arg::new("detach")
                .long("detach")
                .action(ArgAction::SetTrue)
                .conflicts_with_all(["stop", "detached"])
                .hide(hidden_here)
                .help(lang.pick(
                    "Start the service without a window and return; its log goes to service.log",
                    "서비스를 창 없이 켜고 바로 돌아옵니다. 기록은 service.log 에 씁니다",
                )),
        )
        .arg(
            Arg::new("stop")
                .long("stop")
                .action(ArgAction::SetTrue)
                .conflicts_with("detached")
                .hide(hidden_here)
                .help(lang.pick(
                    "Stop the service that was started with --detach",
                    "--detach 로 켠 서비스를 멈춥니다",
                )),
        )
        // The form `--detach` starts: not in any help.
        .arg(Arg::new("detached").long("detached").action(ArgAction::SetTrue).hide(true))
}

/// The option of [`options`] that was given, if one was.
pub(super) fn chosen(matches: &ArgMatches) -> Option<&'static str> {
    OPTIONS.into_iter().find(|option| matches.get_flag(option))
}

/// What an operating system that has no such service says, and its exit code.
#[cfg(not(windows))]
pub(super) fn refuse(option: &str, lang: Lang, out: &mut Out<'_>) -> u8 {
    let words = Words::new(
        "works on Windows only. Nothing was started or changed. On this computer `tenawa serve` runs in the terminal, and Ctrl+C stops it.",
        "은 윈도우에서만 됩니다. 아무것도 켜거나 바꾸지 않았습니다. 이 컴퓨터에서 `tenawa serve` 는 터미널에서 돌고 Ctrl+C 로 멈춥니다.",
    );
    let between = lang.pick(" ", "");
    out.complain(&format!("`tenawa serve --{option}`{between}{}", words.pick(lang)));
    super::EXIT_FAILED
}

#[cfg(windows)]
pub(super) use windows::{detach, start_now, stop, stop_now};

/// How the service came to be there, as `setup` needs to know it: what `--detach` says, and whether it was
/// this run that started it.
#[derive(Debug, Clone, PartialEq, Eq)]
// (Only the Windows half makes them; the step that reads them is tested everywhere.)
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) enum Up {
    Started(String),
    /// One ran already and was left. `version` is what it answered of itself, when it did.
    Already {
        said: String,
        version: Option<String>,
    },
}

/// How stopping the service went, as `uninstall` needs to know it.
#[derive(Debug, Clone, PartialEq, Eq)]
// (Only the Windows half makes them; the step that reads them is tested everywhere.)
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) enum Stopped {
    /// The service let go of its data folder (what is said of it).
    Gone(String),
    /// None ran.
    Nothing,
    /// One runs that takes no stop request (it was started in a window).
    TakesNone,
    /// It may still be running (what is said of it).
    Not(String),
}

/// Only Windows has a service without a window: elsewhere nothing is started or stopped, and
/// nothing calls these (setup and uninstall take the branch of Windows only there).
#[cfg(not(windows))]
pub(super) fn start_now(_app: &super::App<'_>, _lang: Lang) -> Result<Up, String> {
    Err("a service without a window is started on Windows only".to_string())
}

/// See [`start_now`].
#[cfg(not(windows))]
pub(super) fn stop_now(_app: &super::App<'_>, _lang: Lang) -> Stopped {
    Stopped::Not("a service without a window is stopped on Windows only".to_string())
}

#[cfg(windows)]
mod windows {
    use super::super::background_wait::{self, Launched, Reached, Start, Stop};
    use super::super::doctor::clean;
    use super::super::{App, EXIT_FAILED, EXIT_OK, Out};
    use super::{Stopped, Up};
    use crate::lang::Lang;
    use crate::ops::OP_STATUS;
    use crate::service_body::check_integrity;
    use serde_json::{Value, json};
    use std::fs::File;
    use std::io::{Read as _, Seek as _, SeekFrom};
    use std::os::windows::process::CommandExt as _;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::time::Duration;
    use tenawa_setup::autostart::SERVICE_LOG;
    use tenawa_store::Store;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    /// How long the version of a service that already runs is waited for.
    const VERSION_LIMIT: Duration = Duration::from_secs(10);
    /// The most lines of the log that are shown for a service that did not start.
    const LOG_LINES: usize = 20;

    pub(crate) fn detach(app: &App<'_>, out: &mut Out<'_>) -> u8 {
        // The rule of `serve` (decision 0102), before anything is made or started.
        if let Err(error) = check_integrity(app.process) {
            let korean = error.ko().unwrap_or_else(|| error.to_string());
            out.complain(app.pick(&error.to_string(), &korean));
            return EXIT_FAILED;
        }
        let said = start_now(app, app.lang).map(|up| match up {
            Up::Started(said) | Up::Already { said, .. } => said,
        });
        say(said, out)
    }

    /// Start the service without a window, or find the one that runs: what `--detach` says of it,
    /// well or not, in `lang` (the language of the run that asks: `setup` may have been told another one than
    /// the account's). (The caller has asked the integrity rule.)
    pub(crate) fn start_now(app: &App<'_>, lang: Lang) -> Result<Up, String> {
        let log = app.dirs.data.join(SERVICE_LOG);
        // How long the log was before the service was started.
        let mut before = 0;
        let service = reached(app);
        let came: Start =
            app.block_on(background_wait::start(&service, || launch(app, &log, &mut before)))?;
        let said = background_wait::start_said(&came, lang, &log, || lines_since(&log, before))?;
        Ok(match came {
            Start::Already { .. } => Up::Already { said, version: version_of_the_running(app) },
            _ => Up::Started(said),
        })
    }

    /// What the service that answers says its version is, when it says so in time.
    fn version_of_the_running(app: &App<'_>) -> Option<String> {
        let client = app.client();
        let asked = async { tokio::time::timeout(VERSION_LIMIT, client.request(OP_STATUS, json!({}))).await };
        let status = app.block_on(asked).ok()?.ok()?.ok()?;
        status.get("version").and_then(Value::as_str).map(clean)
    }

    /// Ask the service to stop, and how that went.
    pub(crate) fn stop_now(app: &App<'_>, lang: Lang) -> Stopped {
        let service = reached(app);
        let came = match app.block_on(background_wait::stop(&service)) {
            Ok(came) => came,
            Err(problem) => return Stopped::Not(problem),
        };
        match (background_wait::stop_said(&came, lang), &came) {
            (_, Stop::Nothing) => Stopped::Nothing,
            (_, Stop::TakesNone) => Stopped::TakesNone,
            (Ok(said), _) => Stopped::Gone(said),
            (Err(said), _) => Stopped::Not(said),
        }
    }

    pub(crate) fn stop(app: &App<'_>, out: &mut Out<'_>) -> u8 {
        let service = reached(app);
        let came = app.block_on(background_wait::stop(&service));
        say(came.and_then(|came: Stop| background_wait::stop_said(&came, app.lang)), out)
    }

    fn reached(app: &App<'_>) -> Reached {
        Reached { client: app.client(), data: app.dirs.data.clone() }
    }

    fn say(done: Result<String, String>, out: &mut Out<'_>) -> u8 {
        match done {
            Ok(text) => {
                out.say(&text);
                EXIT_OK
            }
            Err(text) => {
                out.complain(&text);
                EXIT_FAILED
            }
        }
    }

    struct Started(Child);

    impl Launched for Started {
        fn number(&self) -> u32 {
            self.0.id()
        }
        fn ended(&mut self) -> Result<Option<(bool, String)>, String> {
            let ended = self.0.try_wait().map_err(|error| error.to_string())?;
            Ok(ended.map(|ended| (ended.success(), ended.to_string())))
        }
    }

    /// Start this program as `serve --detached`, without a window, with its error output added to `log`.
    fn launch(app: &App<'_>, log: &Path, before: &mut u64) -> Result<Started, String> {
        // The tests of this crate start no program: `setup` comes here past its boundary.
        if cfg!(test) {
            return Err("no program is started in a test".to_string());
        }
        // Makes the two folders as the account's alone, or says why they cannot be used.
        Store::open(&app.dirs).map_err(|error| error.to_string())?;
        let program = app.process.program.clone().ok_or_else(|| {
            app.pick("the path of this program cannot be told", "이 프로그램의 경로를 알 수 없습니다")
                .to_string()
        })?;
        let in_log = |error: std::io::Error| format!("{}: {error}", log.display());
        let file = tenawa_store::open_private_log(log).map_err(in_log)?;
        *before = file.metadata().map_err(in_log)?.len();
        Command::new(program)
            .args(["serve", "--detached"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(file))
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(Started)
            .map_err(|error| error.to_string())
    }

    /// The last lines that were added to the log after its first `before` bytes.
    fn lines_since(path: &Path, before: u64) -> String {
        let mut added = Vec::new();
        let read = File::open(path).and_then(|mut file| {
            file.seek(SeekFrom::Start(before))?;
            file.read_to_end(&mut added)
        });
        if read.is_err() {
            return String::new();
        }
        let added = String::from_utf8_lossy(&added);
        let lines: Vec<&str> = added.lines().collect();
        lines[lines.len().saturating_sub(LOG_LINES)..].join("\n")
    }
}

#[cfg(test)]
#[cfg(not(windows))]
mod tests {
    use crate::cli::{EXIT_FAILED, EXIT_OK, EXIT_USAGE, Out, run};
    use crate::process::Process;

    /// `tenawa serve <options>` with no folders named: the exit code, the standard output and the error output.
    fn serve(options: &[&str]) -> (u8, String, String) {
        let mut args = vec!["serve".to_string()];
        args.extend(options.iter().map(|option| (*option).to_string()));
        // Folders that are named and never made: what is asked here ends before anything is.
        let never = std::env::temp_dir().join(format!("tenawa-never-made-{}", std::process::id()));
        let env = ["TENAWA_CONFIG_DIR", "TENAWA_DATA_DIR"]
            .map(|name| (name.to_string(), never.join(name).display().to_string()));
        let process = Process { args, env: env.to_vec(), ..Process::default() };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(&process, &mut Out { out: &mut out, err: &mut err });
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    }

    #[test]
    fn the_options_of_the_service_cannot_be_combined() {
        for pair in [["--detach", "--stop"], ["--detach", "--detached"], ["--stop", "--detached"]] {
            let (code, _, said) = serve(&pair);
            assert_eq!(code, EXIT_USAGE, "{pair:?}: {said}");
            assert!(said.contains("cannot be used with"), "{pair:?}: {said}");
        }
    }

    #[test]
    fn the_help_of_serve_shows_no_option_of_windows_here() {
        let (code, help, said) = serve(&["--help"]);
        assert_eq!(code, EXIT_OK, "{said}");
        assert!(help.contains("--help"), "{help}");
        for option in ["--detach", "--stop", "--detached"] {
            assert!(!help.contains(option), "{option} is in the help: {help}");
        }
    }

    #[test]
    fn the_options_of_a_service_without_a_window_are_refused_here_and_nothing_is_made() {
        let root = std::env::temp_dir().join(format!("tenawa-background-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for option in ["detach", "stop", "detached"] {
            for (lang, sentence) in [
                ("en", "works on Windows only. Nothing was started or changed."),
                ("ko", "은 윈도우에서만 됩니다. 아무것도 켜거나 바꾸지 않았습니다."),
            ] {
                let config = root.join(format!("config-{lang}"));
                std::fs::create_dir_all(&config).unwrap();
                std::fs::write(config.join("settings.toml"), format!("language = \"{lang}\"\n")).unwrap();
                let data = root.join("data");
                let process = Process {
                    args: vec!["serve".to_string(), format!("--{option}")],
                    env: vec![
                        ("TENAWA_CONFIG_DIR".to_string(), config.display().to_string()),
                        ("TENAWA_DATA_DIR".to_string(), data.display().to_string()),
                    ],
                    ..Process::default()
                };
                let (mut out, mut err) = (Vec::new(), Vec::new());
                let code = run(&process, &mut Out { out: &mut out, err: &mut err });
                let said = String::from_utf8(err).unwrap();
                assert_eq!(code, EXIT_FAILED, "--{option}: {said}");
                assert!(out.is_empty());
                assert!(said.contains(&format!("`tenawa serve --{option}`")), "{said}");
                assert!(said.contains(sentence), "{lang}: {said}");
                assert!(!data.exists(), "--{option} made the data folder");
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
