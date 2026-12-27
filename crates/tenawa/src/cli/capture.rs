//! `tenawa capture on|off`: switching capture on and off, and
//! `tenawa capture run`: what the capture line in a shell's start-up file
//! runs (left out of the help: a person never types it).
//!
//! `on` puts the one capture line into the start-up file of the person's
//! shell (or of the shell named with `--shell`) and sets `[capture]
//! enabled`: both, or neither. When a file cannot be written, nothing
//! changes (the setting stays as it is) and the person gets both steps to
//! do instead: add the line by hand, then run `capture on` again, which
//! finds the line and switches the setting on. When the setting cannot be
//! written, the files this run changed are made what they were again.
//! `off` clears the setting first, then takes
//! the line out of every start-up file, each on its own: a file that still
//! holds the line afterwards is named, with how to remove the line by hand,
//! and the exit code says so. Both leave every other byte of those files
//! alone, and doing either twice changes nothing. Capture applies to
//! terminal windows opened afterwards.
//!
//! The line looks only at what `capture run` prints on standard output
//! (`tenawa_capture::Outcome::stdout`), never at the exit code. Capture
//! never starts an engine and never breaks the shell: whatever goes wrong,
//! nothing is printed and the ordinary shell opens.

use super::here::{Here, files_text, has_files, update_settings};
use super::said;
use super::{App, CommandSpec, EXIT_FAILED, EXIT_OK, Out};
use crate::lang::{Lang, Words};
use crate::process::Process;
use clap::{Arg, ArgMatches};
use tenawa_capture::{ProcessFacts, RUN_COMMAND, Shell, controlling_terminal, line_marker, run_command};
use tenawa_core::names::PROGRAM;
use tenawa_setup::{
    CaptureOn, Change, Place, ShellFileError, capture_off, capture_on, default_shell, line_for,
};

pub fn command() -> CommandSpec {
    CommandSpec {
        name: RUN_COMMAND[0],
        about: Words::new(
            "Switch capture on or off: new terminal windows become sessions",
            "붙잡기를 켜거나 끕니다: 새 터미널 창이 세션이 됩니다",
        ),
        hidden: false,
        args: |command, lang: Lang| {
            command
                .arg(
                    Arg::new("action").value_name("on|off").required(true).value_parser(["on", "off"]).help(
                        lang.pick(
                            "`on` puts the capture line into the shell's start-up file, `off` takes it out",
                            "`on` 은 셸 시작 파일에 붙잡기 줄을 넣고, `off` 는 뺍니다",
                        )
                        .to_string(),
                    ),
                )
                .arg(shell_arg(lang))
        },
        run: |app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>| {
            let here = match Here::of(app) {
                Ok(here) => here,
                Err(problem) => {
                    out.complain(&problem);
                    return EXIT_FAILED;
                }
            };
            let on = matches.get_one::<String>("action").is_some_and(|action| action == "on");
            let shell = matches.get_one::<String>("shell").and_then(|name| Shell::parse(name));
            here.with(app, |place| {
                if on {
                    return match switch_on(app, place, shell) {
                        Ok(text) => {
                            out.write(&text);
                            EXIT_OK
                        }
                        Err(problem) => {
                            out.complain(&problem);
                            EXIT_FAILED
                        }
                    };
                }
                let (text, left) = switch_off(app, place);
                out.write(&text);
                for problem in &left {
                    out.complain(problem);
                }
                if left.is_empty() { EXIT_OK } else { EXIT_FAILED }
            })
        },
    }
}

/// `--shell <zsh|bash|fish>`.
pub(crate) fn shell_arg(lang: Lang) -> Arg {
    Arg::new("shell").long("shell").value_name("SHELL").value_parser(["zsh", "bash", "fish"]).help(
        lang.pick(
            "The shell whose start-up file gets the capture line (default: the one `SHELL` names)",
            "붙잡기 줄을 넣을 셸 (기본: `SHELL` 이 가리키는 셸)",
        )
        .to_string(),
    )
}

/// The shell capture is switched on for: the named one, else the person's.
/// The sentence that says it cannot be told is in `lang`: the caller says
/// which (`capture on` the language of the settings; `setup` the language
/// it decided for its run).
pub(crate) fn shell_for(lang: Lang, place: &Place<'_>, named: Option<Shell>) -> Result<Shell, String> {
    named.or_else(|| default_shell(place)).ok_or_else(|| {
        lang.pick(
            "cannot tell which shell you use (`SHELL` names none capture knows): give `--shell zsh`, `--shell bash` or `--shell fish`",
            "어떤 셸을 쓰는지 알 수 없습니다 (`SHELL` 이 붙잡기가 아는 셸이 아닙니다): `--shell zsh`, `--shell bash`, `--shell fish` 중 하나를 주세요",
        )
        .to_string()
    })
}

/// Put the capture line in and set `[capture] enabled`. The answer is
/// what to tell the person.
pub(crate) fn switch_on(app: &App<'_>, place: &Place<'_>, shell: Option<Shell>) -> Result<String, String> {
    let shell = shell_for(app.lang, place, shell)?;
    let done = line_and_setting_on(app, place, shell, app.lang)?;
    Ok(on_text(app.lang, place, &done, true))
}

/// Put the capture line into the start-up files and set `[capture]
/// enabled`: both, or neither. The files first; when the setting cannot be
/// written after them, each file this run changed is made what it was
/// before (the line without the setting captures nothing, and capture
/// would be neither on nor untouched). `Err` is what to tell the person:
/// why, and what is true of the files now.
pub(crate) fn line_and_setting_on(
    app: &App<'_>,
    place: &Place<'_>,
    shell: Shell,
    lang: Lang,
) -> Result<CaptureOn, String> {
    let done = capture_on(place, shell).map_err(|error| not_on_sentence(lang, place, shell, &error))?;
    if let Err(error) = update_settings(app, |settings| settings.capture.enabled = Some(true)) {
        let changed = done.files.iter().any(|file| file.change != Change::Unchanged);
        let left: Vec<String> = done.take_back(place).iter().map(|file| place.shown(file)).collect();
        return Err(setting_not_on_sentence(lang, &error.to_string(), changed, &left));
    }
    Ok(done)
}

/// What is said when the capture line is in place but `[capture] enabled`
/// could not be written (`error`): capture stays off, and what became of
/// the start-up files (`changed`: this run had changed one; `left`: the
/// ones that could not be made what they were again).
fn setting_not_on_sentence(lang: Lang, error: &str, changed: bool, left: &[String]) -> String {
    let mut text = match lang {
        Lang::En => {
            format!("the setting `[capture] enabled` could not be written ({error}), so capture stays off.")
        }
        Lang::Ko => format!("설정 `[capture] enabled` 를 쓰지 못해 ({error}) 붙잡기는 꺼진 그대로입니다."),
    };
    text.push_str(&match (changed, left.is_empty(), lang) {
        (false, _, Lang::En) => " No start-up file was changed.".to_string(),
        (false, _, Lang::Ko) => " 시작 파일은 바꾸지 않았습니다.".to_string(),
        (true, true, Lang::En) => {
            " The start-up files this run had changed are what they were before again.".to_string()
        }
        (true, true, Lang::Ko) => " 이번에 바꾼 시작 파일은 다시 원래대로 돌려놓았습니다.".to_string(),
        (true, false, Lang::En) => format!(
            " The capture line could not be taken out again of {}: `{PROGRAM} capture off` takes it out.",
            left.join(", ")
        ),
        (true, false, Lang::Ko) => format!(
            " {} 에 넣은 붙잡기 줄을 다시 빼지 못했습니다. `{PROGRAM} capture off` 로 뺄 수 있습니다.",
            left.join(", ")
        ),
    });
    text
}

/// What is said when the capture line could not be put in: why, what
/// became of the start-up files (nothing was changed; or the files that
/// had been changed are what they were again; or which ones still hold the
/// line), and the two steps that switch capture on by hand: add the line,
/// then run `capture on` again.
pub(crate) fn not_on_sentence(lang: Lang, place: &Place<'_>, shell: Shell, error: &ShellFileError) -> String {
    let changed = match (error, lang) {
        (ShellFileError::TakenBack(_), Lang::En) => {
            "The start-up files that had been changed before that are what they were again: none holds the capture line, and capture stays off.".to_string()
        }
        (ShellFileError::TakenBack(_), Lang::Ko) => {
            "그 전에 바꾼 시작 파일은 다시 원래대로 돌려놓았습니다. 붙잡기 줄이 든 파일은 없고, 붙잡기는 꺼진 그대로입니다.".to_string()
        }
        (ShellFileError::NotTakenBack { left, .. }, lang) => {
            let files: Vec<String> = left.iter().map(|file| place.shown(file)).collect();
            match lang {
                Lang::En => format!(
                    "The capture line had been put into {} before that and could not be taken out again: `{PROGRAM} capture off` takes it out. Capture stays off (the setting was not switched on).",
                    files.join(", ")
                ),
                Lang::Ko => format!(
                    "그 전에 {} 에 넣은 붙잡기 줄을 다시 빼지 못했습니다. `{PROGRAM} capture off` 로 뺄 수 있습니다. 붙잡기는 꺼진 그대로입니다 (설정을 켜지 않았습니다).",
                    files.join(", ")
                ),
            }
        }
        (_, lang) => lang.pick("Nothing was changed.", "아무것도 바꾸지 않았습니다.").to_string(),
    };
    let mut text = format!("{}. {changed}", said::shell_file(lang, place, error));
    if let (Some(file), Some(line)) = (error.file(), line_for(place, shell)) {
        text.push_str(&match lang {
            Lang::En => format!(
                " To capture {0} windows anyway, do both: add this line to {1} yourself, as its first line:\n  {line}\nthen run `{PROGRAM} capture on --shell {0}` again: it finds the line and switches capture on (until then capture stays off).",
                shell.name(),
                place.shown(file)
            ),
            Lang::Ko => format!(
                " 그래도 {0} 창을 붙잡으려면 두 가지를 모두 하세요. {1} 의 첫 줄로 이 줄을 직접 넣으세요:\n  {line}\n그다음 `{PROGRAM} capture on --shell {0}` 을 다시 실행하세요. 그 줄을 찾아 붙잡기를 켭니다 (그때까지 붙잡기는 꺼져 있습니다).",
                shell.name(),
                place.shown(file)
            ),
        });
    }
    text
}

/// What is said about a start-up file that may still hold the capture
/// line after switching off: why, and how to take the line out by hand.
pub(crate) fn still_there_sentence(lang: Lang, place: &Place<'_>, problem: &ShellFileError) -> String {
    let marker = line_marker();
    let file = problem.file().map(|file| place.shown(file)).unwrap_or_default();
    let why = said::shell_file(lang, place, problem);
    match (problem, lang) {
        // No file is named: which files hold the line is what the record says.
        (ShellFileError::RecordUnreadable(_), Lang::En) => format!(
            "{why}. Put that file right and run `{PROGRAM} capture off` again, or remove the line that holds `{marker}` from your start-up files yourself."
        ),
        (ShellFileError::RecordUnreadable(_), Lang::Ko) => format!(
            "{why}. 그 파일을 바로잡은 뒤 `{PROGRAM} capture off` 를 다시 실행하거나, 시작 파일에서 `{marker}` 가 들어 있는 줄을 직접 지우세요."
        ),
        (ShellFileError::NotRewritten { .. }, Lang::En) => format!(
            "{why}: it still holds the capture line. Remove the line that holds `{marker}` from {file} yourself."
        ),
        (ShellFileError::NotRewritten { .. }, Lang::Ko) => format!(
            "{why}: 붙잡기 줄이 아직 들어 있습니다. {file} 에서 `{marker}` 가 들어 있는 줄을 직접 지우세요."
        ),
        (_, Lang::En) => format!(
            "{why}. If it holds the capture line, remove the line that holds `{marker}` from {file} yourself."
        ),
        (_, Lang::Ko) => {
            format!("{why}. 붙잡기 줄이 들어 있다면 {file} 에서 `{marker}` 가 들어 있는 줄을 직접 지우세요.")
        }
    }
}

/// What is said when `[capture] enabled` could not be cleared.
pub(crate) fn setting_not_off_sentence(lang: Lang, error: &str) -> String {
    match lang {
        Lang::En => format!("the setting `[capture] enabled` could not be written: {error}"),
        Lang::Ko => format!("설정 `[capture] enabled` 를 쓰지 못했습니다: {error}"),
    }
}

/// What switching off says first: capture is off, and what became of the
/// capture line (`taken_out`: of how many files it was taken out; `left`:
/// whether a file may still hold it, which is then said on its own).
pub(crate) fn off_sentence(lang: Lang, taken_out: usize, left: bool) -> String {
    match (taken_out, left, lang) {
        (0, false, Lang::En) => "Capture is off. No start-up file held the capture line.".to_string(),
        (0, false, Lang::Ko) => "붙잡기가 꺼져 있습니다. 붙잡기 줄이 있는 시작 파일이 없었습니다.".to_string(),
        // Not "no file held it": one does, or may, and could not be rewritten.
        (0, true, Lang::En) => {
            "Capture is off. The capture line was taken out of no start-up file: the one that may hold it is named below."
                .to_string()
        }
        (0, true, Lang::Ko) => {
            "붙잡기를 껐습니다. 붙잡기 줄을 뺀 시작 파일은 없습니다. 줄이 남아 있을 수 있는 파일은 아래에 적었습니다."
                .to_string()
        }
        (_, _, Lang::En) => "Capture is off. The capture line was taken out of:".to_string(),
        (_, _, Lang::Ko) => "붙잡기를 껐습니다. 붙잡기 줄을 다음 파일에서 뺐습니다:".to_string(),
    }
}

/// Clear `[capture] enabled`, then take the capture line out of every
/// start-up file. The answer is what to tell the person, and what is left
/// (one sentence each; nothing is left when all went well).
pub(crate) fn switch_off(app: &App<'_>, place: &Place<'_>) -> (String, Vec<String>) {
    let lang = app.lang;
    let mut left = Vec::new();
    // The setting first: whatever happens to the files, capture is off. (A
    // computer tenawa keeps nothing on yet gets no settings file for this.)
    if has_files(app)
        && let Err(error) = update_settings(app, |settings| settings.capture.enabled = Some(false))
    {
        left.push(setting_not_off_sentence(lang, &error.to_string()));
    }
    let off = capture_off(place);
    left.extend(off.left.iter().map(|problem| still_there_sentence(lang, place, problem)));
    let mut text = format!(
        "{}\n{}",
        off_sentence(lang, off.files.len(), !off.left.is_empty()),
        files_text(lang, place, &off.files)
    );
    text.push_str(lang.pick(
        "Windows that are captured now stay so until they are closed.\n",
        "지금 붙잡혀 있는 창은 닫을 때까지 그대로입니다.\n",
    ));
    (text, left)
}

/// What switching on did, for a person; `with_undo`: with the way back
/// (setup's report says it on a line of its own).
pub(crate) fn on_text(lang: Lang, place: &Place<'_>, done: &CaptureOn, with_undo: bool) -> String {
    let mut text = format!(
        "{} {}. {}\n{}",
        lang.pick("Capture is on for", "붙잡기를 켰습니다:"),
        done.shell.name(),
        lang.pick("The capture line is in:", "붙잡기 줄이 들어간 파일:"),
        files_text(lang, place, &done.files)
    );
    if let Some(created) = &done.created_bash_profile {
        text.push_str(&match lang {
            Lang::En => format!(
                "  Note: there was no {0} (nor a ~/.bash_login or ~/.profile), so it was created for a login bash. While it is there, a login bash does not read ~/.profile: if another program makes ~/.profile later, add `. ~/.profile` to {0}.\n",
                place.shown(created)
            ),
            Lang::Ko => format!(
                "  참고: {0} 가 없어서 (~/.bash_login 과 ~/.profile 도 없어서) 로그인 bash 를 위해 만들었습니다. 이 파일이 있는 동안 로그인 bash 는 ~/.profile 을 읽지 않습니다. 나중에 다른 프로그램이 ~/.profile 을 만들면 {0} 에 `. ~/.profile` 을 넣으세요.\n",
                place.shown(created)
            ),
        });
    }
    if let Some(profile) = &done.login_bash_misses {
        text.push_str(&match lang {
            Lang::En => format!(
                "  Note: a login bash reads {} here, which does not load ~/.bashrc; add `. ~/.bashrc` to it, or a login bash is not captured.\n",
                place.shown(profile)
            ),
            Lang::Ko => format!(
                "  참고: 로그인 bash 는 여기서 {} 를 읽는데, 그 파일이 ~/.bashrc 를 불러오지 않습니다. `. ~/.bashrc` 를 넣지 않으면 로그인 bash 는 붙잡히지 않습니다.\n",
                place.shown(profile)
            ),
        });
    }
    text.push_str(lang.pick(
        "Terminal windows opened from now on become sessions; open ones stay as they are.",
        "지금부터 여는 터미널 창이 세션이 됩니다. 열려 있는 창은 그대로입니다.",
    ));
    if with_undo {
        text.push_str(lang.pick(" Undo: tenawa capture off", " 되돌리기: tenawa capture off"));
    }
    text.push('\n');
    text
}

/// `capture run ...`, before anything else of the command line is looked
/// at: the words after it go to `tenawa_capture::run_command` as they are.
/// `None` when the command line is something else.
pub fn fast_path(process: &Process, out: &mut Out<'_>) -> Option<u8> {
    let words = after_run_command(&process.args)?;
    let facts = ProcessFacts { env: process.env.clone(), cwd: process.cwd.clone(), pid: process.pid };
    // Captured only while the service takes a connection on its inside channel.
    let service = process.dirs().map(|dirs| crate::channel::socket_path(&dirs));
    let outcome = run_command(words, &facts, controlling_terminal().ok(), service.as_deref());
    out.write(&outcome.stdout());
    Some(EXIT_OK)
}

/// The words after `capture run`, when the command line starts with it.
fn after_run_command(args: &[String]) -> Option<&[String]> {
    let (command, words) = args.split_at_checked(RUN_COMMAND.len())?;
    command.iter().map(String::as_str).eq(RUN_COMMAND).then_some(words)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::super::EXIT_USAGE;
    use super::super::testing::{process, run_line};
    use super::*;

    fn words(line: &[&str]) -> Vec<String> {
        line.iter().map(|word| (*word).to_string()).collect()
    }

    #[test]
    fn only_capture_run_takes_the_fast_path() {
        assert_eq!(
            after_run_command(&words(&["capture", "run", "--shell", "zsh", "--login"])),
            Some(&words(&["--shell", "zsh", "--login"])[..])
        );
        assert_eq!(after_run_command(&words(&["capture", "run"])), Some(&[][..]));
        for other in [&["capture"][..], &["capture", "on"], &["run", "capture"], &["ls"], &[]] {
            assert_eq!(after_run_command(&words(other)), None, "{other:?}");
        }
    }

    #[test]
    fn a_capture_that_cannot_happen_prints_nothing_and_still_succeeds() {
        // No window (the test has none worth capturing), capture never
        // switched on, arguments that mean nothing: the shell must go on.
        for line in [&["capture", "run", "--shell", "zsh"][..], &["capture", "run", "--nonsense"]] {
            let (code, out, err) = run_line(&process(line));
            assert_eq!((code, out.as_str(), err.as_str()), (EXIT_OK, "", ""), "{line:?}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn capture_takes_on_or_off_and_nothing_else() {
        for line in [&["capture"][..], &["capture", "sideways"], &["capture", "on", "--shell", "tcsh"]] {
            let (code, out, _) = run_line(&process(line));
            assert_eq!((code, out.as_str()), (EXIT_USAGE, ""), "{line:?}");
        }
        let (code, out, _) = run_line(&process(&["capture", "--help"]));
        assert_eq!(code, EXIT_OK);
        assert!(out.contains("on|off") && out.contains("--shell"), "{out}");
    }

    #[test]
    fn what_is_said_when_capture_cannot_be_switched_on_is_true_in_every_case() {
        use std::path::PathBuf;
        use tenawa_core::names::Dirs;
        use tenawa_setup::{Platform, System};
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
        let said = |error: ShellFileError| not_on_sentence(Lang::En, &place, Shell::Bash, &error);
        let by_hand = "add this line to ~/.bash_profile yourself, as its first line:\n  ";
        let read_only = || ShellFileError::NotRewritten {
            file: PathBuf::from("/h/.bash_profile"),
            why: tenawa_setup::Harm::ReadOnly,
        };

        // Refused before anything was written: nothing was changed, and both steps are given.
        let refused = said(read_only());
        assert!(
            refused.contains("is read-only, so tenawa does not rewrite it. Nothing was changed."),
            "{refused}"
        );
        assert!(refused.contains(by_hand), "{refused}");

        // A write failed after another file had been changed, and that file was put back:
        // not "nothing was changed", but what is true now.
        let put_back = said(ShellFileError::TakenBack(Box::new(read_only())));
        assert!(!put_back.contains("Nothing was changed"), "{put_back}");
        assert!(put_back.contains("are what they were again: none holds the capture line"), "{put_back}");
        assert!(put_back.contains(by_hand), "{put_back}");

        // A file could not be put back: it is named, with what takes the line out of it.
        let left = said(ShellFileError::NotTakenBack {
            problem: Box::new(read_only()),
            left: vec![PathBuf::from("/h/.bashrc")],
        });
        assert!(!left.contains("Nothing was changed"), "{left}");
        assert!(
            left.contains("had been put into ~/.bashrc before that and could not be taken out again: `tenawa capture off` takes it out"),
            "{left}"
        );

        // The setup record was the problem, not a start-up file: no file is named to add the line to.
        let record = said(ShellFileError::TakenBack(Box::new(ShellFileError::Record(
            std::io::Error::other("disk full"),
        ))));
        assert!(record.contains("the setup record could not be written: disk full"), "{record}");
        assert!(!record.contains("add this line"), "{record}");
    }

    #[test]
    fn what_is_said_when_the_setting_cannot_be_written_is_what_became_of_the_files() {
        let left = ["~/.bashrc".to_string(), "~/.bash_profile".to_string()];
        let said = |lang: Lang, changed: bool, left: &[String]| {
            setting_not_on_sentence(lang, "disk full", changed, left)
        };
        // Every file held the line already: this run changed none.
        assert_eq!(
            said(Lang::En, false, &[]),
            "the setting `[capture] enabled` could not be written (disk full), so capture stays off. No start-up file was changed."
        );
        assert_eq!(
            said(Lang::Ko, false, &[]),
            "설정 `[capture] enabled` 를 쓰지 못해 (disk full) 붙잡기는 꺼진 그대로입니다. 시작 파일은 바꾸지 않았습니다."
        );
        // This run changed files, and each is what it was before again.
        assert_eq!(
            said(Lang::En, true, &[]),
            "the setting `[capture] enabled` could not be written (disk full), so capture stays off. The start-up files this run had changed are what they were before again."
        );
        assert_eq!(
            said(Lang::Ko, true, &[]),
            "설정 `[capture] enabled` 를 쓰지 못해 (disk full) 붙잡기는 꺼진 그대로입니다. 이번에 바꾼 시작 파일은 다시 원래대로 돌려놓았습니다."
        );
        // Files that could not be made what they were are named, with what takes the line out.
        assert_eq!(
            said(Lang::En, true, &left),
            "the setting `[capture] enabled` could not be written (disk full), so capture stays off. The capture line could not be taken out again of ~/.bashrc, ~/.bash_profile: `tenawa capture off` takes it out."
        );
        assert_eq!(
            said(Lang::Ko, true, &left),
            "설정 `[capture] enabled` 를 쓰지 못해 (disk full) 붙잡기는 꺼진 그대로입니다. ~/.bashrc, ~/.bash_profile 에 넣은 붙잡기 줄을 다시 빼지 못했습니다. `tenawa capture off` 로 뺄 수 있습니다."
        );
    }

    #[test]
    #[cfg(unix)]
    fn without_a_program_file_to_name_no_line_is_written() {
        // The in-process test has no program file: nothing can be put into a line.
        let (code, out, err) = run_line(&process(&["capture", "on", "--shell", "zsh"]));
        assert_eq!((code, out.as_str()), (EXIT_FAILED, ""));
        assert!(err.contains("program file"), "{err}");
    }
}
