//! What `tenawa uninstall` does about the auto-start of Windows: **ask, stop, delete** (decision
//! 0120). First `reg.exe` is asked what the value of the `Run` key holds; only when it answers is
//! the service stopped; only when the service is gone is the value deleted. So nothing is stopped
//! when nothing can be asked, and nothing is deleted while the service it started may still run.
//!
//! The kind of computer is the `Place`'s, so these are tested on every operating system.

use super::super::background::Stopped;
use super::super::said;
use crate::lang::Lang;
use crate::process::Process;
use tenawa_core::names::{ENV_CONFIG_DIR, ENV_DATA_DIR};
use tenawa_setup::Place;
use tenawa_setup::run_value::{self, RunValueError, Value, delete_command, query_command};

/// The variables that move tenawa's two folders. `setup` refuses to run with one set, so no setup record of
/// its making lies in a folder that one of them names.
const FOLDER_VARIABLES: [&str; 4] = [ENV_CONFIG_DIR, ENV_DATA_DIR, "XDG_CONFIG_HOME", "XDG_DATA_HOME"];

/// Why `tenawa uninstall` does not start: this window would send it to other folders than the ones `setup`
/// used. Asked before anything is asked, stopped or changed.
pub(super) fn refusal(process: &Process, lang: Lang) -> Option<String> {
    let names: Vec<&str> = FOLDER_VARIABLES.into_iter().filter(|key| process.var(key).is_some()).collect();
    if names.is_empty() {
        return None;
    }
    let names = names.join(", ");
    Some(match lang {
        Lang::En => format!(
            "unsupported: {names} is set, so this window would send `tenawa uninstall` to other folders than the ones `tenawa setup` used (setup does not run with it set). Unset it and run `tenawa uninstall` again. Nothing was changed."
        ),
        Lang::Ko => format!(
            "unsupported: {names} 가 정해져 있어, 이 창에서 `tenawa uninstall` 은 `tenawa setup` 이 쓴 것과 다른 폴더를 보게 됩니다(그 변수가 있으면 준비는 돌지 않습니다). 변수를 지우고 `tenawa uninstall` 을 다시 실행하세요. 아무것도 바꾸지 않았습니다."
        ),
    })
}

/// What taking the auto-start away came to.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Taken {
    /// Said on standard output, in this order.
    pub(super) said: Vec<String>,
    /// What could not be taken away: what is complained of, and what is still in effect.
    pub(super) left: Option<(String, String)>,
}

/// Stop the service started without a window (`stop`, also one the person started by hand) and
/// delete the value of the `Run` key when it is setup's.
pub(super) fn take_auto_start(place: &Place<'_>, lang: Lang, stop: impl FnOnce() -> Stopped) -> Taken {
    let mut taken = Taken::default();
    let still =
        lang.pick("the auto-start value may still be there", "자동 시작 값이 아직 남아 있을 수 있습니다");
    // Ask. A record that cannot be read or no answer: nothing is stopped or deleted.
    let unknown = match run_value::value(place) {
        Err(unreadable) => Some(said::unreadable(lang, &unreadable)),
        Ok(Value::NoAnswer(why)) => Some(said::run_value(lang, &RunValueError::NoAnswer(why))),
        Ok(_) => None,
    };
    if let Some(problem) = unknown {
        let not_stopped = lang.pick("The service was not stopped either.", "서비스도 멈추지 않았습니다.");
        taken.left = Some((format!("{problem}. {not_stopped}"), still.to_string()));
        return taken;
    }
    // Stop.
    match stop() {
        Stopped::Gone(said) => taken.said.push(format!(
            "{said} {}",
            lang.pick(
                "(A service started with `tenawa serve --detach` is stopped also when you started it yourself.)",
                "(`tenawa serve --detach` 로 켠 서비스는 직접 켠 것도 멈춥니다.)",
            )
        )),
        Stopped::Nothing => {}
        Stopped::TakesNone => taken.said.push(
            lang.pick(
                "A tenawa service that was started in a window is still running and was left: stop it with Ctrl+C in that window.",
                "창에서 켠 tenawa 서비스가 아직 돌고 있어 그대로 두었습니다. 그 창에서 Ctrl+C 로 멈추세요.",
            )
            .to_string(),
        ),
        Stopped::Not(problem) => {
            let kept = lang.pick(
                "The auto-start value was left as it is; run `tenawa uninstall` again when the service has stopped.",
                "자동 시작 값은 그대로 두었습니다. 서비스가 멈춘 뒤 `tenawa uninstall` 을 다시 실행하세요.",
            );
            taken.left = Some((format!("{problem} {kept}"), still.to_string()));
            return taken;
        }
    }
    // Delete (asked again; only a value that is setup's).
    match run_value::remove(place) {
        Ok(removed) if removed.existed => taken.said.push(
            lang.pick(
                "Auto-start entry: deleted the value `tenawa` of your account's `Run` key.",
                "자동 시작 등록: 계정의 `Run` 키에서 값 `tenawa` 를 지웠습니다.",
            )
            .to_string(),
        ),
        Ok(_) => taken
            .said
            .push(lang.pick("Auto-start entry: there was none.", "자동 시작 등록: 없었습니다.").to_string()),
        Err(error) => {
            let mut problem = format!("{}.", said::run_value(lang, &error));
            // A value that is not setup's is the person's to look at: no command to delete it is given.
            if error == RunValueError::NotOurs {
                // (Also where the setup record is lost, with nothing else said that could be finished.)
                let look = query_command();
                problem.push_str(&match lang {
                    Lang::En => format!(
                        " To see what it holds: {look}. When you have no use for it, remove it yourself and run `tenawa uninstall` again."
                    ),
                    Lang::Ko => format!(
                        " 무엇이 들었는지 보려면: {look}. 필요 없는 값이면 직접 지운 뒤 `tenawa uninstall` 을 다시 실행하세요."
                    ),
                });
            } else {
                problem.push_str(&format!(
                    " {} {}",
                    lang.pick("To delete it by hand:", "직접 지우려면:"),
                    delete_command()
                ));
            }
            taken.left = Some((problem, still.to_string()));
        }
    }
    taken
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::EXIT_FAILED;
    use crate::cli::fake_windows::{Computer, NO_RELEASES};
    use crate::cli::testing::{Scratch, process_in, run_line};
    use tenawa_setup::engine::RELEASES_ENV;

    /// A computer on which setup registered the service.
    fn registered(name: &str) -> Computer {
        let computer = Computer::new(name);
        computer.with(run_value::register).unwrap();
        computer.log.borrow_mut().clear();
        computer
    }

    fn take(computer: &Computer, stopped: Stopped) -> Taken {
        let log = computer.log.clone();
        computer.with(|place| {
            take_auto_start(place, Lang::En, move || {
                log.borrow_mut().push("stop".to_string());
                stopped
            })
        })
    }

    fn gone() -> Stopped {
        Stopped::Gone("The tenawa service was told to stop.".to_string())
    }

    #[test]
    fn the_order_is_ask_then_stop_then_delete() {
        let computer = registered("order");
        let taken = take(&computer, gone());
        assert_eq!(taken.left, None, "{taken:?}");
        let log = computer.log.borrow().clone();
        let stop = log.iter().position(|entry| entry == "stop").expect("the service was not stopped");
        let delete = log.iter().position(|entry| entry == "reg delete").expect("nothing was deleted");
        assert!(log[..stop].iter().any(|entry| entry == "reg query"), "asked before stopping: {log:?}");
        assert!(stop < delete, "stopped before deleting: {log:?}");
        assert_eq!(computer.value(), None);
        assert!(taken.said[0].contains("you started it yourself"), "{:?}", taken.said);
    }

    #[test]
    fn with_no_answer_nothing_is_stopped_or_deleted() {
        let computer = registered("no-answer");
        computer.no_answer.set(true);
        let taken = take(&computer, gone());
        assert!(taken.left.is_some(), "{taken:?}");
        assert!(!computer.log.borrow().iter().any(|entry| entry == "stop" || entry == "reg delete"));
        assert_eq!(computer.value(), Some(computer.command()));
    }

    #[test]
    fn a_service_that_could_not_be_stopped_keeps_the_value() {
        let computer = registered("not-stopped");
        let taken = take(&computer, Stopped::Not("It still holds the data folder.".to_string()));
        assert!(taken.left.is_some_and(|(problem, _)| problem.contains("was left as it is")));
        assert!(!computer.log.borrow().iter().any(|entry| entry == "reg delete"));
        assert_eq!(computer.value(), Some(computer.command()));
    }

    #[test]
    fn a_service_of_a_window_is_left_running_and_the_value_goes() {
        let computer = registered("window");
        let taken = take(&computer, Stopped::TakesNone);
        assert_eq!(taken.left, None, "{taken:?}");
        assert!(taken.said[0].contains("still running"), "{:?}", taken.said);
        assert_eq!(computer.value(), None);
    }

    /// `tenawa uninstall <more>` run as on a computer of Windows, in a scratch home with nothing on its `PATH` and
    /// with `variables` set to folders of it: the exit code, what was complained of, and whether anything was
    /// made.
    fn uninstall_line(name: &str, more: &[&str], variables: &[&str]) -> (u8, String, bool) {
        let scratch = Scratch::new(name);
        let words: Vec<&str> = std::iter::once("uninstall").chain(more.iter().copied()).collect();
        let mut process = process_in(&scratch, &words);
        let home = scratch.0.display().to_string();
        process.env =
            ["HOME", "USERPROFILE", "LOCALAPPDATA"].map(|key| (key.to_string(), home.clone())).to_vec();
        process.env.push((RELEASES_ENV.to_string(), NO_RELEASES.to_string()));
        for key in variables {
            process.env.push(((*key).to_string(), scratch.0.join("x").display().to_string()));
        }
        process.program = Some(scratch.0.join("tenawa.exe"));
        process.computer = Some(Computer::new(&format!("{name}-pc")).pretend());
        let (code, _, said) = run_line(&process);
        let made = std::fs::read_dir(&scratch.0).unwrap().next().is_some();
        (code, said, made)
    }

    #[test]
    fn uninstall_with_a_folder_variable_set_is_refused_by_name_before_anything() {
        let folders = ["TENAWA_CONFIG_DIR", "TENAWA_DATA_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME"];
        let (code, said, made) = uninstall_line("folder-variables", &[], &folders);
        assert_eq!((code, made), (EXIT_FAILED, false), "{said}");
        assert!(said.contains(&format!("{} is set", folders.join(", "))), "{said}");
        assert!(said.ends_with("Nothing was changed.\n"), "{said}");
        // A variable that names no folder of tenawa does not stop the removal.
        let (_, said, _) = uninstall_line("other-variable", &[], &["XDG_STATE_HOME", "HC_SESSION"]);
        assert!(!said.contains("is set"), "{said}");
    }

    #[test]
    fn a_value_that_is_not_setups_is_named_left_and_given_no_command_to_delete_it() {
        let computer = registered("foreign");
        computer.set("somebody's");
        let taken = take(&computer, Stopped::Nothing);
        let (problem, _) = taken.left.expect("a failure");
        assert!(problem.contains("`tenawa`") && !problem.contains("reg delete"), "{problem}");
        // What to do is named, so that "finish what is said above" has something to point at.
        assert!(
            problem.contains("reg query") && problem.contains("run `tenawa uninstall` again"),
            "{problem}"
        );
        assert_eq!(computer.value().as_deref(), Some("somebody's"));
    }
}
