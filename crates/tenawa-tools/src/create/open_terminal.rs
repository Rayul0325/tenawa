//! `open_terminal`: open this computer's shell, and run a command in it.

use super::folders::{Home, MAX_FOLDER_CHARS, must_be_there, shown};
use super::session::{SESSION_NAME, SESSION_NAME_ABOUT, ended, handed_over, noted, started};
use crate::read::MAX_HOST_CHARS;
use crate::{BoxFuture, Call, Input, InputSpec, Kind, Place, Tool};
use serde_json::json;
use std::time::Duration;
use tenawa_core::ToolResult;
use tenawa_engine::{EngineExt, SendOptions};

/// The longest command an input may carry, in characters.
const MAX_COMMAND_CHARS: usize = 10_000;
/// How long typing the command into the new shell may take (the engine
/// waits for the shell to settle first).
const TYPE_LIMIT: Duration = Duration::from_secs(20);
/// Starting, typing and, when typing fails, ending the terminal again.
const TIME_LIMIT: Duration = Duration::from_secs(75);

pub(crate) struct OpenTerminal {
    pub(crate) home: Home,
}

impl Tool for OpenTerminal {
    fn name(&self) -> &'static str {
        "open_terminal"
    }

    fn about(&self) -> &'static str {
        "Open a shell. With `command`, that command is run in the shell, which stays open afterwards."
    }

    fn input(&self) -> InputSpec {
        InputSpec::new()
            .optional(
                "host",
                Kind::text(MAX_HOST_CHARS),
                "The computer to open it on. Left out: the one that received the request.",
            )
            .optional(
                "folder",
                Kind::text(MAX_FOLDER_CHARS),
                "The folder to open it in: a full path, or `~/…` for the home folder of that computer. Left out: the home folder.",
            )
            .optional(
                "command",
                Kind::text(MAX_COMMAND_CHARS),
                "A command to run in the shell: typed into it as given, then Enter.",
            )
            .optional("name", SESSION_NAME, SESSION_NAME_ABOUT)
    }

    fn time_limit(&self) -> Duration {
        TIME_LIMIT
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            if let Place::Elsewhere(host) = call.place(input.text("host"))? {
                return handed_over(call, &host, &input).await;
            }
            call.aim_at(Some(call.host()), None);
            // Without a folder: the home folder, or where the engine opens
            // a terminal when nobody told tenawa the home folder.
            let folder = match input.text("folder") {
                Some(text) => Some(self.home.resolve("folder", text)?),
                None => self.home.path().map(std::path::Path::to_path_buf),
            };
            if let Some(folder) = &folder {
                must_be_there(folder)?;
            }
            // No program: the engine starts this computer's own shell.
            let terminal = started(call, Vec::new(), folder.as_deref(), input.text("name"))
                .await
                .map_err(|not_started| not_started.error)?;
            if let Some(command) = input.text("command") {
                let options = SendOptions { force: false, only_if: None, timeout: Some(TYPE_LIMIT) };
                if let Err(error) = call.engine().send(&terminal.address, command, &options).await {
                    // A shell without its command is not what was asked for.
                    let mut error = error.to_tool_error();
                    if !ended(call, &terminal.address).await {
                        let note = format!("The terminal {} could not be closed again.", terminal.address);
                        error = noted(error, &note);
                    }
                    return Err(error);
                }
            }
            call.aim_at(Some(call.host()), Some(&terminal.address));
            let folder = folder.as_deref().map_or_else(|| terminal.cwd.clone(), shown);
            Ok(json!({"id": terminal.address, "host": call.host(), "folder": folder}))
        })
    }
}
