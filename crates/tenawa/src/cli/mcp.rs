//! `tenawa mcp`: MCP over standard input and output.
//!
//! With `--channel <name>` the server is also a channel (see [`crate::mcp`]
//! and [`crate::bridge`]), unless the service says that this is no place for
//! one: then the tools are served as always and one line says why.

use super::{App, CommandSpec, EXIT_FAILED, EXIT_OK, EXIT_USAGE, Out};
use crate::assemble::tool_infos_for;
use crate::bridge::{Bridge, Probe, old_service_words, why_words};
use crate::lang::{Lang, Words};
use crate::mcp::{StdioServer, serve};
use clap::{Arg, ArgMatches};
use tenawa_alerts::is_channel_name;
use tenawa_tools::{ToolInfo, ToolSet};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

pub fn command() -> CommandSpec {
    CommandSpec {
        name: "mcp",
        about: Words::new(
            "Speak MCP on standard input and output, for an agent on this computer",
            "표준 입출력으로 MCP 를 말합니다 (이 컴퓨터의 에이전트용)",
        ),
        hidden: false,
        args,
        run,
    }
}

fn args(command: clap::Command, lang: Lang) -> clap::Command {
    command.arg(
        Arg::new("channel").long("channel").value_name("NAME").help(
            lang.pick(
                "Also be a channel (a Claude Code preview feature) of this name: the alerts of the `channel` target with this name are written to the agent. For an agent started outside the engine, on the main computer",
                "이 이름의 채널(Claude Code 의 미리보기 기능)이 되기도 합니다: 이 이름의 `channel` 보낼 곳으로 온 알림을 에이전트에 씁니다. 대표 컴퓨터에서, 엔진 밖에서 띄운 에이전트용입니다",
            )
            .to_string(),
        ),
    )
}

/// The next line the bridge has to say, or never when there is no bridge.
async fn notice(notices: &mut Option<UnboundedReceiver<String>>) -> Option<String> {
    match notices {
        Some(notices) => notices.recv().await,
        None => std::future::pending().await,
    }
}

/// What the stdio server lists on the operating system this program runs on: the whole list everywhere but Windows,
/// and on Windows the tools of the table of what Windows can do ([`tool_infos_for`]).
fn listed_here(tools: &ToolSet) -> Vec<ToolInfo> {
    tool_infos_for(tools, std::env::consts::OS)
}

fn run(app: &App<'_>, matches: &ArgMatches, out: &mut Out<'_>) -> u8 {
    let mut server = StdioServer::new(&listed_here(&app.tools), app.client());
    let mut notices = None;
    if let Some(name) = matches.get_one::<String>("channel") {
        if !is_channel_name(name) {
            out.complain(app.pick(
                "`--channel` takes the name of a channel: 1 to 32 letters, digits, `-` and `_`, starting with a letter or a digit",
                "`--channel` 에는 채널의 이름을 줍니다: 영문자·숫자·`-`·`_` 로 32자까지, 첫 글자는 영문자나 숫자",
            ));
            return EXIT_USAGE;
        }
        let (sender, receiver) = unbounded_channel();
        let bridge = Bridge::new(
            app.client(),
            name,
            app.process.engine_terminal(),
            app.process.engine_terminal_socket(),
            app.lang,
        )
        .say_to(sender);
        let probe = app.block_on(bridge.probe());
        match probe {
            Ok(Probe::Refused(why)) => out.complain(why_words(why, app.lang)),
            Ok(Probe::OldService) => out.complain(old_service_words(app.lang)),
            // Ready, or the service is not there to ask yet: the bridge
            // attaches by itself when it is, and the service says no then
            // to a place that is none for a channel.
            Ok(Probe::Ready | Probe::Unknown) => {
                server = server.with_channel(bridge);
                notices = Some(receiver);
            }
            Err(problem) => {
                out.complain(&problem);
                return EXIT_FAILED;
            }
        }
    }
    let (input, output) = (tokio::io::stdin(), tokio::io::stdout());
    let served = app.block_on(async {
        let serving = serve(server, input, output);
        tokio::pin!(serving);
        loop {
            tokio::select! {
                done = &mut serving => break done,
                line = notice(&mut notices) => match line {
                    Some(line) => out.complain(&line),
                    None => notices = None,
                },
            }
        }
    });
    match served {
        Ok(Ok(())) => EXIT_OK,
        Ok(Err(problem)) | Err(problem) => {
            out.complain(&problem);
            EXIT_FAILED
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assemble::{tool_infos, tool_set};

    /// The list of the server is cut by the operating system this program runs on and by nothing else: the whole
    /// list where it runs on Unix. Both lists and both their lengths are asked here side by side on every system, so
    /// that a change of the table of Windows without a change of its number is seen wherever the tests run.
    #[test]
    fn the_server_lists_what_the_operating_system_it_runs_on_allows() {
        use crate::assemble::tool_infos_for;
        let tools = tool_set().unwrap();
        let whole = tool_infos(&tools);
        let windows = tool_infos_for(&tools, "windows");
        assert_eq!(whole.len(), 21);
        // The 21, without `accounts`, `engine_call` and `file_link`.
        assert_eq!(windows.len(), 18);
        assert!(windows.iter().all(|info| tenawa_core::tools::tool(info.name).unwrap().listed_on_windows()));
        assert_eq!(listed_here(&tools), if cfg!(windows) { windows } else { whole });
    }
}
