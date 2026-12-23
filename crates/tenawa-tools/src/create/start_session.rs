//! `start_session`: start an agent in a folder.

use super::folders::{Home, MAX_FOLDER_CHARS, must_be_there};
use super::programs::Programs;
use super::session::{
    AGENT, AGENT_START_TIME, ARGS, PROMPT, SESSION_NAME, SESSION_NAME_ABOUT, agent_started, handed_over,
    planned, session_json,
};
use crate::read::MAX_HOST_CHARS;
use crate::{BoxFuture, Call, Input, InputSpec, Kind, Place, Tool};
use std::time::Duration;
use tenawa_core::ToolResult;

pub(crate) struct StartSession {
    pub(crate) home: Home,
    pub(crate) programs: Programs,
}

impl Tool for StartSession {
    fn name(&self) -> &'static str {
        "start_session"
    }

    fn about(&self) -> &'static str {
        "Start an agent in a folder. The prompt is handed to the agent at its start only when the agent can take it there: `prompt_sent` in the result says whether it was. If it is false although you gave a prompt (the built-ins `claude`, `cursor-agent`, `devin`, `cline`, `droid`, `vibe`, `auggie`, `cn` and `pi` take only a prompt of several words at their start, and `goose`, `amp`, `aider` and `crush` take none), the agent runs without it: look at its screen and send the prompt with `say`. `bypass` in the result says only whether tenawa added the agent's own \"do not ask for permission\" option. The agent's own settings may still make it not ask, so look at its screen."
    }

    fn input(&self) -> InputSpec {
        InputSpec::new()
            .optional(
                "host",
                Kind::text(MAX_HOST_CHARS),
                "The computer to start it on. Left out: the one that received the request.",
            )
            .required(
                "folder",
                Kind::text(MAX_FOLDER_CHARS),
                "The folder to start in: a full path, or `~/…` for the home folder of that computer. It must exist.",
            )
            .optional("agent", AGENT, "The agent definition's name. Left out: the default agent of the settings.")
            .optional(
                "prompt",
                PROMPT,
                "The first instruction for the agent. It is handed over unchanged at the start only when the agent's definition takes it there: `prompt_sent` in the result says whether it was. When that is false, send the prompt with `say` once the session is ready.",
            )
            .optional(
                "bypass",
                Kind::Flag,
                "true: tenawa adds the agent's own \"do not ask for permission\" option (if its definition has one); false: it adds none. Left out: the start mode of the settings.",
            )
            .optional("args", ARGS, "Extra arguments for the agent's program (at most 20), passed on unchanged.")
            .optional("name", SESSION_NAME, SESSION_NAME_ABOUT)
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
            let planned = planned(call, &input, true, &self.programs)?;
            let folder = self.home.resolve("folder", input.required_text("folder")?)?;
            must_be_there(&folder)?;
            let terminal = agent_started(call, &planned, &folder, input.text("name"))
                .await
                .map_err(|not_started| not_started.error)?;
            Ok(session_json(call, &terminal, &planned.launch, &folder))
        })
    }
}
