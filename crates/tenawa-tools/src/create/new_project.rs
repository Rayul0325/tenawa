//! `new_project`: make a folder and start an agent in it.

use super::folders::{Home, MAX_FOLDER_CHARS, already_there, must_be_there, shown};
use super::session::{
    AGENT, AGENT_START_TIME, PROMPT, agent_started, disk_failure, handed_over, left_in_place, noted, planned,
    session_json,
};
use crate::input::invalid;
use crate::read::MAX_HOST_CHARS;
use crate::{BoxFuture, Call, Input, InputSpec, Kind, Place, Tool};
use serde_json::json;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::time::Duration;
use tenawa_core::ToolResult;

/// The longest folder name most file systems take, in bytes.
const MAX_NAME_BYTES: usize = 255;

pub(crate) struct NewProject {
    pub(crate) home: Home,
}

impl Tool for NewProject {
    fn name(&self) -> &'static str {
        "new_project"
    }

    fn about(&self) -> &'static str {
        "Make a new folder `name` under `root` (or the projects folder of the settings) and start an agent in it. Nothing is made when the folder is already there. A prompt is handed to the agent at its start only when the agent can take it there: `session.prompt_sent` in the result says whether it was. If it is false although you gave a prompt, the agent runs without it: send the prompt with `say`."
    }

    fn input(&self) -> InputSpec {
        InputSpec::new()
            .optional(
                "host",
                Kind::text(MAX_HOST_CHARS),
                "The computer to make it on. Left out: the one that received the request.",
            )
            .required("name", Kind::text(MAX_NAME_BYTES), "The new folder's name: one folder name, not a path, without control characters.")
            .optional(
                "root",
                Kind::text(MAX_FOLDER_CHARS),
                "The existing folder to make it in: a full path, or `~/…`. Left out: the projects folder of the settings.",
            )
            .optional("agent", AGENT, "The agent definition's name. Left out: the default agent of the settings.")
            .optional(
                "prompt",
                PROMPT,
                "The first instruction for the agent. It is handed over unchanged at the start only when the agent's definition takes it there: `session.prompt_sent` in the result says whether it was. When that is false, send the prompt with `say` once the session is ready.",
            )
    }

    fn time_limit(&self) -> Duration {
        AGENT_START_TIME
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            if let Place::Elsewhere(host) = call.place(input.text("host"))? {
                return handed_over(call, &host, &input).await;
            }
            call.aim_at(Some(call.host()), None);
            // Everything that can be refused is refused before anything is made.
            let launch = planned(call, &input, false)?;
            let name = folder_name(input.required_text("name")?)?;
            let root = self.root(call, &input)?;
            must_be_there(&root)?;
            let folder = root.join(name);
            // Making it is the check: it fails when anything is there already
            // (a folder, a file, a link), so what is used is always a folder
            // this call made.
            match std::fs::create_dir(&folder) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::AlreadyExists => return Err(already_there(&folder)),
                Err(error) => return Err(disk_failure("make the folder", &folder, &error)),
            }
            match agent_started(call, &launch, &folder, None).await {
                Ok(terminal) => Ok(json!({
                    "folder": shown(&folder),
                    "session": session_json(call, &terminal, &launch, &folder),
                })),
                Err(not_started) if not_started.may_run => {
                    Err(left_in_place(not_started.error, &format!("The folder {}", shown(&folder))))
                }
                Err(not_started) => {
                    // Only the empty folder this call made: `remove_dir`
                    // refuses a folder that holds anything.
                    let mut error = not_started.error;
                    if let Err(failure) = std::fs::remove_dir(&folder) {
                        let note = format!(
                            "The new folder {} could not be removed again ({failure}).",
                            shown(&folder)
                        );
                        error = noted(error, &note);
                    }
                    Err(error)
                }
            }
        })
    }
}

impl NewProject {
    /// The folder to make the project in: the call's `root`, else the
    /// projects folder of the settings. There is no other default.
    fn root(&self, call: &Call, input: &Input) -> ToolResult<PathBuf> {
        if let Some(root) = input.text("root") {
            return self.home.resolve("root", root);
        }
        match &call.settings().projects_dir {
            Some(projects) => self.home.resolve("projects_dir", &projects.display().to_string()),
            None => Err(invalid(
                "Give `root`: no projects folder has been chosen in the settings, and there is no other default.",
            )),
        }
    }
}

/// A single folder name: no separator, not `.` or `..`, no NUL and no other
/// control character (a line break, an escape: a name is shown on screens
/// and in terminals), nothing a file system cannot take.
fn folder_name(name: &str) -> ToolResult<&str> {
    let single = !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\0'])
        && !has_control_character(name)
        && name.len() <= MAX_NAME_BYTES;
    if single {
        Ok(name)
    } else {
        Err(invalid(
            "`name` must be one folder name: no `/`, not `.` or `..`, no control characters, at most 255 bytes.",
        ))
    }
}

/// Whether the name holds a control character other than NUL (C0, DEL or C1:
/// `char::is_control`; NUL is refused by its own check above).
fn has_control_character(name: &str) -> bool {
    name.chars().any(|c| c.is_control() && c != '\0')
}

#[cfg(test)]
mod tests {
    use super::*;
    use tenawa_core::ErrorCode;

    #[test]
    fn a_name_is_one_folder_name() {
        for name in ["app", "my app", "새 프로젝트", ".hidden", "a.b", "-dash", "~tilde", "..."] {
            assert_eq!(folder_name(name).unwrap(), name);
        }
        let long = "가".repeat(86);
        for name in ["", ".", "..", "a/b", "/a", "a/", "../a", "a\0b", long.as_str()] {
            assert!(folder_name(name).is_err(), "{name:?}");
        }
        assert!(folder_name(&"가".repeat(85)).is_ok(), "255 bytes fit");
    }

    #[test]
    fn a_name_with_a_control_character_is_refused() {
        // A line break, an escape, DEL and a C1 character; Korean and spaces stay fine.
        for name in ["a\nb", "app\r", "\u{1b}[2Jx", "a\u{1b}b", "a\u{7f}", "a\u{85}b", "a\tb"] {
            let refused = folder_name(name).unwrap_err();
            assert_eq!(refused.code, ErrorCode::InvalidInput, "{name:?}");
            assert!(refused.message.contains("control characters"), "{name:?}: {}", refused.message);
        }
        for name in ["새 프로젝트", "my app", "a b c"] {
            assert_eq!(folder_name(name).unwrap(), name);
        }
    }
}
