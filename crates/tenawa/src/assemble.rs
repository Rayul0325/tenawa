//! The one place where the parts are put together.
//!
//! [`tool_set`] says which tools exist. The command line and stdio MCP read
//! the declarations from it (names, descriptions, inputs); the service runs
//! them ([`tool_set_for`]: the same tools, given the home folder and the
//! real ways out for alerts). [`assemble`] builds, from explicit inputs, everything the service
//! runs: the tool context, the one long-lived dispatcher, the operations of
//! the inside channel and the background jobs.
//!
//! # Adding to it
//!
//! - **A tool** another crate brings: one line in [`extra_tools`] (a tool of
//!   this crate that needs the file links of the service, `file_link`, is
//!   one too).
//! - **A background job** (a future that ends when the [`Shutdown`] it was
//!   given is raised): one line in [`extra_jobs`].
//! - **An operation of the inside channel** (for a command that needs the
//!   running service): one line in [`extra_ops`].

use crate::channel::Op;
use crate::health::Health;
use crate::job::{Job, Shutdown};
use crate::meeting::{self, Meeting};
use crate::ops::{builtin_ops, local_ops};
use crate::profile::Profile;
use crate::remote::files::{self, FileHand, FileLinks};
use crate::upkeep::{FoundBefore, Lasting, Log, StartPace, Upkeep};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tenawa_agents::LiveAgentSet;
use tenawa_alerts::{
    EngineTerminalSender, Journal, NoBridge, Senders, TerminalSender, Watcher, WatcherOptions,
    WebhookRequest, WebhookSender,
};
use tenawa_core::System;
use tenawa_engine::{Engine, EngineConfig, LocalEngine};
use tenawa_link::{Hub, LinkedTerminalSender, MainComputers, MemberComputers, MemberLink, Timing, Transport};
use tenawa_store::{DeliveryError, Secret, Store};
use tenawa_tools::create::Programs;
use tenawa_tools::{
    Clock, Dispatcher, SharedTool, ToolContext, ToolInfo, ToolSet, ToolSetError, builtin_tools_for,
};

/// The tools other crates bring, beyond the built-in ones of `tenawa-tools`:
/// `alert_targets`, whose `test` action sends through `senders`, and this
/// crate's `file_link`, which keeps its links in `files` (the memory the
/// entrance serves them from).
pub fn extra_tools(senders: Senders, files: FileLinks) -> Vec<SharedTool> {
    let mut tools = tenawa_alerts::tools(senders);
    tools.extend(files::tools(files));
    tools
}

/// This computer's side of the line between computers.
///
/// Which of the two it is is decided when the service is put together and
/// holds for that assembly: a computer that joins, leaves or is renamed is
/// put together anew ([`crate::service`]).
#[derive(Debug, Clone)]
pub enum Link {
    /// The main computer (also a computer that knows no other): joined
    /// computers dial it.
    Main(Hub),
    /// A computer joined to a main one: it dials and keeps the line.
    Member(MemberLink),
    /// A computer that serves only itself (the service of Windows): there is no
    /// line. The hub is empty and opens, starts and writes nothing; it is here for
    /// what asks a hub about the computers it knows. The outside entrance takes no
    /// request to join on this value ([`crate::remote::attach`]).
    Alone(Hub),
}

/// A computer that is joined to a main one: how its messages get there,
/// and the key that proves who it is.
pub struct JoinedTo {
    pub transport: Arc<dyn Transport>,
    pub key: Secret,
}

/// The background jobs other crates bring, beyond the service's own
/// ([`crate::upkeep`]). Each is a future that ends when `shutdown` is raised;
/// [`Shutdown::stop`] wraps one that knows nothing about shutting down.
///
/// - `alerts`: on the main computer the alert watcher, which also takes in
///   what joined computers say; on a joined computer the same watcher
///   without its deciding side, handing every look to the line; on a computer
///   that serves only itself the watcher, with nothing to take in.
/// - `link`: the line itself (not on a computer that serves only itself).
pub fn extra_jobs(
    dispatcher: &Dispatcher,
    shutdown: &Shutdown,
    senders: &Senders,
    log: &Log,
    health: &Arc<Health>,
    link: &Link,
) -> Vec<Job> {
    let context = dispatcher.context().clone();
    let journal: Arc<dyn Journal> = Arc::new(LogJournal { log: log.clone(), health: health.clone() });
    let mut stop = shutdown.clone();
    let raised = async move { stop.raised().await };
    let mut stop = shutdown.clone();
    let also_raised = async move { stop.raised().await };
    match link {
        Link::Alone(_) => {
            let watcher = Watcher::new(context, senders.clone(), journal);
            vec![Job::new("alerts", watcher.run(WatcherOptions::default(), raised))]
        }
        Link::Main(hub) => {
            // It must get the context the dispatcher uses: the "since"
            // times live there.
            let mut watcher = Watcher::new(context, senders.clone(), journal);
            hub.set_inlet(watcher.inlet());
            vec![
                Job::new("alerts", watcher.run(WatcherOptions::default(), raised)),
                Job::new("link", hub.clone().run(also_raised)),
            ]
        }
        Link::Member(member) => {
            let watcher = Watcher::for_member(context, journal, Arc::new(member.clone()));
            vec![
                Job::new("alerts", watcher.run(WatcherOptions::default(), raised)),
                Job::new("link", member.clone().run(also_raised)),
            ]
        }
    }
}

/// The watcher's journal: its lines go to the service's log. What keeps
/// alerts from being decided, written down or sent is also kept as a
/// problem for `tenawa status`, for as long as it lasts.
struct LogJournal {
    log: Log,
    health: Arc<Health>,
}

impl LogJournal {
    /// A trouble as `tenawa status` shows it.
    fn problem(line: &str) -> String {
        format!("Alerts: {line}.")
    }
}

impl Journal for LogJournal {
    fn note(&self, line: &str) {
        self.log.line(&format!("alerts: {line}"));
    }

    fn trouble(&self, line: &str) {
        self.health.standing(LogJournal::problem(line));
        self.note(line);
    }

    fn over(&self, line: &str) {
        self.health.resolved(&LogJournal::problem(line));
    }
}

/// Senders that send nothing, for a tool set that is only read (names,
/// descriptions, inputs) and never run.
struct NoSender;

impl WebhookSender for NoSender {
    fn post(&self, _request: WebhookRequest) -> tenawa_tools::BoxFuture<'_, Result<(), DeliveryError>> {
        Box::pin(async { Err(DeliveryError::Failed) })
    }
}

impl TerminalSender for NoSender {
    fn type_into<'a>(
        &'a self,
        _host: &'a str,
        _session: &'a str,
        _text: &'a str,
    ) -> tenawa_tools::BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async { Err(DeliveryError::Failed) })
    }
}

/// The operations of the inside channel other crates bring, beyond
/// [`crate::ops`]: what a command needs from the running service. The two of
/// the bridge of a channel (`channel_next`, `channel_ack`): on the main
/// computer they are served by its `meeting`, on a joined computer (`None`)
/// every bridge is refused.
pub fn extra_ops(meeting: Option<Arc<Meeting>>) -> Vec<Op> {
    meeting::ops(meeting)
}

/// Every tool of this program, for reading the declarations only (the
/// command line and stdio MCP, which need no service for that): the same
/// tools as [`tool_set_for`], knowing no home folder, sending nothing and
/// holding no file links (`file_link` then never has an entrance to give an
/// address of).
pub fn tool_set() -> Result<ToolSet, ToolSetError> {
    tool_set_for(&Programs::unix(), None, silent_senders(), FileLinks::new())
}

/// Senders that send nothing: for a tool set that is only read.
pub fn silent_senders() -> Senders {
    Senders { webhook: Arc::new(NoSender), terminal: Arc::new(NoSender), channel: Arc::new(NoBridge) }
}

/// How long the answer of a call that ran to its time limit may take to
/// get back to its caller.
const ANSWER_TIME: Duration = Duration::from_secs(5);

/// The longest a tool call may take: the longest time limit of any tool,
/// and a little more for the answer to get back.
pub fn longest_call() -> Duration {
    let limits = tool_set().ok().map(|tools| {
        let names = tools.names();
        names.into_iter().filter_map(|name| tools.get(name).map(|tool| tool.time_limit())).max()
    });
    limits.flatten().unwrap_or(tenawa_tools::DEFAULT_TIME_LIMIT) + ANSWER_TIME
}

/// Every tool of this program as the service runs them: the built-in ones,
/// knowing the owner's home folder when there is one (`~/…` folders, the
/// logs and limits of agents that keep them under `~`), and [`extra_tools`].
pub fn tool_set_for(
    programs: &Programs,
    home: Option<&Path>,
    senders: Senders,
    files: FileLinks,
) -> Result<ToolSet, ToolSetError> {
    builtin_tools_for(programs, home, extra_tools(senders, files))
}

/// The declarations of the tools in `tools`, in the order of the tool table:
/// what the command line derives its options from and what stdio MCP lists.
/// Inside callers may use every tool, so nothing is left out for a level.
pub fn tool_infos(tools: &ToolSet) -> Vec<ToolInfo> {
    tenawa_core::TOOLS
        .iter()
        .filter_map(|spec| {
            let tool = tools.get(spec.name)?;
            Some(ToolInfo::of(spec, tool.as_ref(), tenawa_core::Level::Full))
        })
        .collect()
}

/// What stdio MCP lists on the operating system named `os` (`std::env::consts::OS`): on Windows only the tools of
/// the table of what Windows can do (`ToolSpec::listed_on_windows`, the table that the gate of the dispatcher
/// reads too, so there is no second list), everywhere else exactly [`tool_infos`].
///
/// Only this list is cut. The command line derives its options from the whole set (`cli/tool.rs`) and is not
/// cut on purpose: a changing tool on Windows is then still a command whose help can be read and whose call
/// reaches the service and is answered there with `unsupported` and the sentence that says it is Windows, where a
/// command that did not exist would say only that it is unknown. A tool that is not listed over stdio is refused
/// the same way when it is called by name: the server forwards every name it is given (`mcp.rs`).
pub fn tool_infos_for(tools: &ToolSet, os: &str) -> Vec<ToolInfo> {
    let on_windows = os == "windows";
    tenawa_core::TOOLS
        .iter()
        .filter(|spec| !on_windows || spec.listed_on_windows())
        .filter_map(|spec| {
            let tool = tools.get(spec.name)?;
            Some(ToolInfo::of(spec, tool.as_ref(), tenawa_core::Level::Full))
        })
        .collect()
}

/// What the service is built from. Every value is explicit: nothing below
/// reads the environment, the clock or the process.
pub struct Inputs {
    /// This computer's engine.
    pub engine: Arc<dyn Engine>,
    /// Where the engine is and how the service would start it.
    pub engine_config: EngineConfig,
    pub store: Store,
    /// The agent definitions, as they are at each use.
    pub agents: LiveAgentSet,
    /// This computer's host name.
    pub host: String,
    /// The owner's home folder, when it is known.
    pub home: Option<PathBuf>,
    /// How alerts leave: `tenawa_alerts::Senders::real` outside tests. The
    /// terminal sender types into this computer's own sessions; the channel
    /// sender is used as it is given on a joined computer, and on the main
    /// computer it is replaced by `meeting`.
    pub senders: Senders,
    /// Where the alerts of a `channel` target meet the bridges: the main
    /// computer's `channel` sender, and what answers the two operations of a
    /// bridge. Kept across a service that is put together anew.
    pub meeting: Arc<Meeting>,
    /// `Some` on a computer that is joined to a main one.
    pub joined: Option<JoinedTo>,
    /// The hub of the service as it was put together before, when this
    /// computer was the main one then too: it is kept, so that the joined
    /// computers and the calls under way with them stay.
    pub hub: Option<Hub>,
    pub clock: Arc<dyn Clock>,
    /// The service's process id.
    pub pid: u32,
    /// Where the service writes what it has to say.
    pub log: Log,
}

/// Everything the service runs.
pub struct Assembly {
    /// The one dispatcher every tool call of this computer goes through.
    pub dispatcher: Dispatcher,
    /// The operations the inside channel answers.
    pub ops: Vec<Op>,
    /// The background jobs; each ends when the shutdown signal is raised.
    pub jobs: Vec<Job>,
    /// The service's record of how it is doing.
    pub health: Arc<Health>,
    /// The service's own jobs as plain rounds (the service runs the first
    /// engine round itself, before it listens).
    pub upkeep: Upkeep,
    /// This computer's side of the line between computers.
    pub link: Link,
    /// The memory of the file links: the one the tool `file_link` of the
    /// dispatcher keeps its links in, and the entrance serves them from.
    pub files: FileLinks,
}

/// Put the service together: as the main computer (which a computer that
/// knows no other is too), or as one joined to a main computer.
pub fn assemble(inputs: Inputs, shutdown: &Shutdown) -> Result<Assembly, ToolSetError> {
    let Inputs {
        engine,
        engine_config,
        store,
        agents,
        host,
        home,
        senders,
        meeting,
        joined,
        hub,
        clock,
        pid,
        log,
    } = inputs;
    let programs = Programs::of(System::THIS, &engine_config.env);
    let health = Arc::new(Health::new(clock.clone()));
    let context = ToolContext::new(engine.clone(), store.clone(), agents, host.clone(), clock.clone());
    let this = context.this_computer().clone();
    let timing = Timing::default();

    // The computers a tool can reach, and how an alert is typed into a
    // session of any of them.
    let (context, link, senders, meeting) = match joined {
        None => {
            // The same hub as before, when there was one: what is under
            // way with the joined computers outlives the service being
            // put together anew.
            let hub = match hub {
                Some(hub) => {
                    hub.moved_to(this);
                    hub
                }
                None => Hub::new(this, timing),
            };
            let context = context.with_computers(Arc::new(MainComputers::new(hub.clone())));
            let terminal = Arc::new(LinkedTerminalSender::new(hub.clone(), senders.terminal.clone()));
            // The alerts of a `channel` target are handed to the bridges that
            // wait at this computer's meeting.
            let senders = Senders { webhook: senders.webhook, terminal, channel: meeting.clone() };
            (context, Link::Main(hub), senders, Some(meeting))
        }
        Some(JoinedTo { transport, key }) => {
            let member = MemberLink::new(this, transport, key, senders.terminal.clone(), timing);
            let context = context.with_computers(Arc::new(MemberComputers::new(member.clone())));
            // The hand of this computer's files: with it attached this computer
            // says that it can carry files (and without it, nothing).
            member.set_hand(Some(Arc::new(FileHand::new(context.clone()))));
            (context, Link::Member(member), senders, None)
        }
    };
    // One memory of the file links for this assembly: the tool and the
    // entrance are given the same.
    let files = FileLinks::new();
    if let Link::Main(hub) = &link {
        // The files of the sessions on joined computers go through the hub.
        files.set_hub(hub.clone());
    }
    let dispatcher =
        Dispatcher::new(context, tool_set_for(&programs, home.as_deref(), senders.clone(), files.clone())?);
    // Calls that arrive over the line run through this one dispatcher.
    match &link {
        Link::Main(hub) | Link::Alone(hub) => hub.attach(dispatcher.clone()),
        Link::Member(member) => member.attach(dispatcher.clone()),
    }

    let starts = StartPace::default();
    let upkeep = Upkeep {
        engine,
        engine_config,
        store,
        host,
        clock,
        health: health.clone(),
        log,
        starts,
        entries_trouble: Lasting::default(),
        session_failures: FoundBefore::default(),
        profile: Profile::Full,
    };
    let mut jobs = upkeep.jobs(shutdown);
    jobs.extend(extra_jobs(&dispatcher, shutdown, &senders, &upkeep.log, &health, &link));
    let mut ops = builtin_ops(&dispatcher, &health, pid, &link, &upkeep.log);
    ops.extend(extra_ops(meeting));

    Ok(Assembly { dispatcher, ops, jobs, health, upkeep, link, files })
}

/// What the service of this computer only ([`Profile::Local`]) is built from: [`Inputs`]
/// without what it does not bring up (the meeting, the joined line, the hub). Of the senders
/// only the webhook one is handed in: the terminal sender is made in here, over the engine
/// with the fence around it, and there is no channel sender.
pub struct LocalInputs {
    /// This computer's engine: [`assemble_local`] puts the fence around it.
    pub engine: Arc<dyn Engine>,
    pub engine_config: EngineConfig,
    pub store: Store,
    pub agents: LiveAgentSet,
    pub host: String,
    pub home: Option<PathBuf>,
    /// How a webhook alert leaves: `tenawa_alerts::HttpWebhookSender` outside tests.
    pub webhook: Arc<dyn WebhookSender>,
    pub clock: Arc<dyn Clock>,
    pub pid: u32,
    pub log: Log,
}

/// Put together the service that serves only this computer (decisions 0102, 0116 and 0118):
/// the dispatcher of the Windows table, the three jobs of the upkeep and the alert watcher,
/// the four operations `call`, `hide`, `unhide` and `status`, and [`Link::Alone`] for the line.
/// Alerts go to webhooks and to sessions of this computer; no meeting is kept (a `channel`
/// target reaches nothing), no joined line is made and `leave` is not an operation. The
/// outside entrance is attached by the caller ([`crate::remote::attach`]).
pub fn assemble_local(inputs: LocalInputs, shutdown: &Shutdown) -> Result<Assembly, ToolSetError> {
    let LocalInputs { engine, engine_config, store, agents, host, home, webhook, clock, pid, log } = inputs;
    // The one engine handle of this service: the tools, the upkeep and everything else share this,
    // so that nothing else than the methods of the fence can be sent.
    let engine: Arc<dyn Engine> = Arc::new(LocalEngine::new(engine));
    let health = Arc::new(Health::new(clock.clone()));
    // The default of a tool context is "this computer only": any other host is `host_unknown`.
    let context = ToolContext::new(engine.clone(), store.clone(), agents, host.clone(), clock.clone());
    let link = Link::Alone(Hub::new(context.this_computer().clone(), Timing::default()));
    let files = FileLinks::new();
    // Behind the fence, like everything else of this service.
    let senders = Senders {
        webhook,
        terminal: Arc::new(EngineTerminalSender::new(engine.clone(), host.clone())),
        channel: Arc::new(NoBridge),
    };
    // Programs are found by the rules of the system, in the search path the engine would be
    // started with (which is the service's own).
    let programs = Programs::of(System::THIS, &engine_config.env);
    let tools = tool_set_for(&programs, home.as_deref(), senders.clone(), files.clone())?;
    let dispatcher = Dispatcher::new_local(context, tools);
    let upkeep = Upkeep {
        engine,
        engine_config,
        store,
        host,
        clock,
        health: health.clone(),
        log,
        starts: StartPace::default(),
        entries_trouble: Lasting::default(),
        session_failures: FoundBefore::default(),
        profile: Profile::Local,
    };
    let mut jobs = upkeep.jobs(shutdown);
    jobs.extend(extra_jobs(&dispatcher, shutdown, &senders, &upkeep.log, &health, &link));
    let ops = local_ops(&dispatcher, &health, pid, &link, &upkeep.log);
    Ok(Assembly { dispatcher, ops, jobs, health, upkeep, link, files })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tenawa_agents::AgentSet;
    use tenawa_core::names::Dirs;
    use tenawa_engine::EngineStart;
    use tenawa_engine::fake::FakeEngine;
    use tenawa_tools::SystemClock;

    #[test]
    fn the_declarations_are_the_registered_tools_in_table_order() {
        let tools = tool_set().unwrap();
        let infos = tool_infos(&tools);
        let names: Vec<&str> = infos.iter().map(|info| info.name).collect();
        assert_eq!(names, tools.names());
        // All 21, read without a service, a home folder or a way to send.
        let table: Vec<&str> = tenawa_core::TOOLS.iter().map(|spec| spec.name).collect();
        assert_eq!(names, table);
        for info in &infos {
            assert_eq!(info.input_schema["type"], "object", "{}", info.name);
            assert!(!info.about.is_empty(), "{}", info.name);
        }
    }

    #[test]
    fn on_every_system_but_windows_the_stdio_list_is_the_whole_list_unchanged() {
        let tools = tool_set().unwrap();
        let whole = tool_infos(&tools);
        for os in ["macos", "linux", "freebsd", "android", "", "Windows", "windows "] {
            assert_eq!(tool_infos_for(&tools, os), whole, "{os:?}");
        }
        assert_eq!(whole.len(), 21);
    }

    #[test]
    fn on_windows_the_stdio_list_is_the_tools_of_the_table_that_the_gate_reads() {
        let tools = tool_set().unwrap();
        let listed = tool_infos_for(&tools, "windows");
        let names: Vec<&str> = listed.iter().map(|info| info.name).collect();
        // The tools that the table of what Windows can do allows whole (by one entry, or by one for every action), in
        // the order of the tool table: no second list (`file_link`, allowed for one action only, is not listed).
        let table = tenawa_core::tools::WINDOWS_TOOLS;
        let wanted: Vec<&str> = tenawa_core::TOOLS
            .iter()
            .filter(|spec| {
                table.contains(&(spec.name, None))
                    || (!spec.actions.is_empty()
                        && spec.actions.iter().all(|row| table.contains(&(spec.name, Some(row.action)))))
            })
            .map(|spec| spec.name)
            .collect();
        assert_eq!(names, wanted);
        assert_eq!(
            names,
            [
                "overview",
                "my_turn",
                "look",
                "whats_new",
                "history",
                "find_conversations",
                "engine_functions",
                "alert_targets",
                "say",
                "press",
                "stop_turn",
                "mute",
                "keep_alive",
                "start_session",
                "open_terminal",
                "new_project",
                "new_branch",
                "end_session"
            ]
        );
        // Each line is the same line as in the whole list.
        let whole = tool_infos(&tools);
        for info in &listed {
            assert_eq!(whole.iter().find(|line| line.name == info.name), Some(info), "{}", info.name);
        }
        // Every listed tool is one the gate lets through, for one of its actions or as a whole.
        for info in &listed {
            let spec = tenawa_core::tools::tool(info.name).unwrap();
            assert!(
                spec.allowed_on_windows(Some("list"))
                    || spec.allowed_on_windows(Some("status"))
                    || spec.allowed_on_windows(None),
                "{}",
                info.name
            );
        }
    }

    #[test]
    fn the_declarations_carry_the_hints_of_a_caller_who_may_do_everything() {
        // What the command line and stdio MCP list is for inside callers,
        // who may use every tool. The values are pinned in tenawa-core.
        let infos = tool_infos(&tool_set().unwrap());
        assert_eq!(infos.len(), tenawa_core::TOOLS.len());
        for info in &infos {
            let table = tenawa_core::tools::tool(info.name).unwrap();
            assert_eq!(info.hints, table.hints_for(tenawa_core::Level::Full), "{}", info.name);
        }
    }

    #[test]
    fn a_call_on_another_computer_is_given_longer_than_any_tool_may_take() {
        let tools = tool_set().unwrap();
        let longest_tool =
            tools.names().into_iter().filter_map(|name| tools.get(name)).map(|tool| tool.time_limit()).max();
        let longest_tool = longest_tool.unwrap();
        assert!(longest_tool >= Duration::from_secs(400), "{longest_tool:?}");
        assert_eq!(longest_call(), longest_tool + ANSWER_TIME);
        // The line never ends a call before the tool's own limit does, and
        // a call under way outlives a service that puts itself together anew.
        assert!(Timing::default().call >= longest_call(), "{:?}", Timing::default().call);
    }

    #[test]
    fn what_troubles_the_alerts_is_the_last_error_until_it_is_over() {
        #[derive(Clone, Default)]
        struct Said(Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Said {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let said = Said::default();
        let health = Arc::new(Health::new(Arc::new(SystemClock)));
        let journal =
            LogJournal { log: Log::to(said.clone(), Arc::new(SystemClock)), health: health.clone() };
        let shown = || health.last_error().map(|problem| problem.message);

        // A line worth knowing is a line of the log and nothing else.
        journal.note("gave up on 1 batched alert(s) for target t1 after 3 attempts (http_5xx)");
        assert_eq!(shown(), None);
        // A trouble is a line of the log too, and what `tenawa status` shows.
        let line = "an alert could not be written to the ledger: no space left";
        journal.trouble(line);
        assert_eq!(
            shown().as_deref(),
            Some("Alerts: an alert could not be written to the ledger: no space left.")
        );
        let lines = String::from_utf8(said.0.lock().unwrap().clone()).unwrap();
        let lines: Vec<&str> = lines.lines().collect();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[1].ends_with(&format!("tenawa: alerts: {line}")), "{lines:?}");
        // Over: not shown any more.
        journal.over(line);
        assert_eq!(shown(), None);
    }

    #[tokio::test]
    async fn the_assembly_holds_the_dispatcher_the_operations_and_the_named_jobs() {
        let root = std::env::temp_dir().join(format!("tenawa-assemble-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
        let inputs = Inputs {
            engine: Arc::new(FakeEngine::new()),
            engine_config: EngineConfig {
                socket: root.join("engine.sock"),
                program: PathBuf::from("hc"),
                login_shell: PathBuf::from("/bin/sh"),
                env: Default::default(),
                start: EngineStart::External,
            },
            store,
            agents: AgentSet::builtin().into(),
            host: "box".to_string(),
            home: Some(root.join("home")),
            senders: Senders {
                webhook: Arc::new(NoSender),
                terminal: Arc::new(NoSender),
                channel: Arc::new(NoBridge),
            },
            meeting: Arc::new(Meeting::new(root.join("engine.sock"))),
            joined: None,
            hub: None,
            clock: Arc::new(SystemClock),
            pid: 7,
            log: Log::to(std::io::sink(), Arc::new(SystemClock)),
        };
        let (_trigger, shutdown) = Shutdown::new();
        let assembly = assemble(inputs, &shutdown).unwrap();
        assert_eq!(assembly.dispatcher.context().host(), "box");
        let jobs: Vec<&str> = assembly.jobs.iter().map(|job| job.name).collect();
        assert_eq!(jobs, ["sessions", "retention", "engine", "alerts", "link"]);
        assert!(matches!(assembly.link, Link::Main(_)), "a computer that knows no other is the main one");
        // The service runs every tool of the table, the alert tool included.
        let listed = assembly.dispatcher.tool_list(&tenawa_tools::Caller::cli());
        assert_eq!(listed.len(), tenawa_core::TOOLS.len());
        let ops: Vec<&str> = assembly.ops.iter().map(|op| op.name).collect();
        assert_eq!(ops, ["call", "hide", "unhide", "status", "leave", "channel_next", "channel_ack"]);
        assert_eq!(assembly.health.last_error(), None);

        // Put together anew under another name: the hub is the same one, so
        // the joined computers and the calls under way with them stay.
        let Link::Main(hub) = assembly.link.clone() else { panic!("not the main computer") };
        let again = |hub: Option<Hub>| {
            let store = assembly.dispatcher.context().store().clone();
            let inputs = Inputs {
                engine: Arc::new(FakeEngine::new()),
                engine_config: EngineConfig {
                    socket: root.join("engine.sock"),
                    program: PathBuf::from("hc"),
                    login_shell: PathBuf::from("/bin/sh"),
                    env: Default::default(),
                    start: EngineStart::External,
                },
                store,
                agents: AgentSet::builtin().into(),
                host: "renamed".to_string(),
                home: None,
                senders: Senders {
                    webhook: Arc::new(NoSender),
                    terminal: Arc::new(NoSender),
                    channel: Arc::new(NoBridge),
                },
                meeting: Arc::new(Meeting::new(root.join("engine.sock"))),
                joined: None,
                hub,
                clock: Arc::new(SystemClock),
                pid: 7,
                log: Log::to(std::io::sink(), Arc::new(SystemClock)),
            };
            assemble(inputs, &shutdown).unwrap()
        };
        let renamed = again(Some(hub.clone()));
        assert!(matches!(&renamed.link, Link::Main(kept) if kept.is(&hub)), "the hub was kept");
        assert_eq!(hub.this().host(), "renamed", "and is the new service's");
        let fresh = again(None);
        assert!(matches!(&fresh.link, Link::Main(new) if !new.is(&hub)));
        let _ = std::fs::remove_dir_all(&root);
    }
}
