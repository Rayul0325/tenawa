//! `tenawa hide [id]` and `tenawa unhide [id]`.
//!
//! Hiding exists for inside callers only: these two commands are not tools
//! and no outside entrance has them. They ask the service, over the inside
//! channel, to write the hidden mark into tenawa's own mark file. Without
//! an id they mean the engine session this terminal is.

use super::{App, CommandSpec, EXIT_FAILED, EXIT_OK, EXIT_USAGE, Out};
use crate::lang::{Lang, Words};
use crate::ops::{OP_HIDE, OP_UNHIDE};
use clap::{Arg, ArgMatches};
use serde_json::{Value, json};

pub fn hide_command() -> CommandSpec {
    CommandSpec {
        name: "hide",
        about: Words::new(
            "Hide a session from every outside caller and every alert",
            "세션을 모든 바깥 호출자와 알림에서 숨깁니다",
        ),
        hidden: false,
        args,
        run: |app, matches, out| run(app, matches, out, true),
    }
}

pub fn unhide_command() -> CommandSpec {
    CommandSpec {
        name: "unhide",
        about: Words::new("Show a hidden session again", "숨긴 세션을 다시 보이게 합니다"),
        hidden: false,
        args,
        run: |app, matches, out| run(app, matches, out, false),
    }
}

fn args(command: clap::Command, lang: Lang) -> clap::Command {
    command.arg(
        Arg::new("id").value_name("ID").help(
            lang.pick(
                "The session: its id or its name. Left out: the session this terminal is",
                "세션의 id 또는 이름. 안 주면 지금 이 터미널의 세션입니다",
            )
            .to_string(),
        ),
    )
}

fn run(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>, hidden: bool) -> u8 {
    let id = matches.get_one::<String>("id").cloned().or_else(|| app.process.engine_terminal());
    let Some(id) = id else {
        out.complain(app.pick(
            "this terminal is not an engine session: say which session (`tenawa ls` lists them)",
            "이 터미널은 엔진 세션이 아닙니다. 어느 세션인지 적어 주세요 (`tenawa ls` 로 목록을 봅니다)",
        ));
        return EXIT_USAGE;
    };
    let client = app.client();
    let op = if hidden { OP_HIDE } else { OP_UNHIDE };
    let asked = app.block_on(async move { client.request(op, json!({"id": id, "caller": "cli"})).await });
    match asked {
        Ok(Ok(done)) => {
            out.say(&done_sentence(&done, app.lang));
            EXIT_OK
        }
        Ok(Err(error)) => {
            out.complain(&format!("{}: {}", error.code, error.message));
            EXIT_FAILED
        }
        Err(problem) => {
            out.complain(&problem);
            EXIT_FAILED
        }
    }
}

/// What was done, in one sentence.
fn done_sentence(done: &Value, lang: Lang) -> String {
    let id = done["id"].as_str().unwrap_or_default();
    let session = match done["name"].as_str() {
        Some(name) => format!("{id} ({name})"),
        None => id.to_string(),
    };
    let (hidden, changed) = (done["hidden"] == true, done["changed"] == true);
    match (hidden, changed, lang) {
        (true, true, Lang::En) => {
            format!("{session} is hidden now: no outside caller and no alert shows it.")
        }
        (true, false, Lang::En) => format!("{session} was hidden already."),
        (false, true, Lang::En) => format!("{session} is shown again."),
        (false, false, Lang::En) => format!("{session} was not hidden."),
        (true, true, Lang::Ko) => {
            format!("{session} 을(를) 숨겼습니다. 바깥 호출자와 알림에 나오지 않습니다.")
        }
        (true, false, Lang::Ko) => format!("{session} 은(는) 이미 숨겨져 있습니다."),
        (false, true, Lang::Ko) => format!("{session} 을(를) 다시 보이게 했습니다."),
        (false, false, Lang::Ko) => format!("{session} 은(는) 숨겨져 있지 않았습니다."),
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{process, run_line};
    use super::*;

    #[test]
    fn without_an_id_outside_an_engine_session_there_is_nothing_to_hide() {
        for command in ["hide", "unhide"] {
            let (code, out, err) = run_line(&process(&[command]));
            assert_eq!((code, out.as_str()), (EXIT_USAGE, ""), "{command}");
            assert!(err.contains("not an engine session"), "{err}");
        }
    }

    #[test]
    fn without_the_service_nothing_is_hidden() {
        // With an id, and without one inside an engine session: both reach
        // for the service, which is not there.
        let mut inside = process(&["hide"]);
        inside.env.push(("HC_TERMINAL_ID".to_string(), "t7".to_string()));
        for process in [process(&["hide", "t5"]), inside, process(&["unhide", "t5"])] {
            let (code, out, err) = run_line(&process);
            assert_eq!((code, out.as_str()), (EXIT_FAILED, ""));
            assert!(err.contains("server_unreachable"), "{err}");
        }
    }

    #[test]
    fn what_was_done_is_said_in_one_sentence() {
        let done = |hidden: bool, changed: bool| json!({"id": "t5", "name": "review", "hidden": hidden, "changed": changed});
        assert_eq!(
            done_sentence(&done(true, true), Lang::En),
            "t5 (review) is hidden now: no outside caller and no alert shows it."
        );
        assert_eq!(done_sentence(&done(true, false), Lang::En), "t5 (review) was hidden already.");
        assert_eq!(done_sentence(&done(false, true), Lang::En), "t5 (review) is shown again.");
        assert_eq!(done_sentence(&done(false, false), Lang::En), "t5 (review) was not hidden.");
        assert!(done_sentence(&done(true, true), Lang::Ko).contains("숨겼습니다"));
        let unnamed = json!({"id": "t5", "name": null, "hidden": true, "changed": true});
        assert!(done_sentence(&unnamed, Lang::En).starts_with("t5 is hidden now"));
    }
}
