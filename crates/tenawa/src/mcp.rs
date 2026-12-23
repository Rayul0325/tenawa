//! stdio MCP (`tenawa mcp`): MCP over standard input and output, for agents
//! on this computer.
//!
//! It lists the tools (name, description, input schema) from the same
//! declarations the command line uses, and runs every call through the
//! service over the inside channel, as the inside caller `stdio`. So a call
//! made here and the same call made on the command line give the same
//! result, and both are in the history under their own caller.
//!
//! A tool's answer is the tool's JSON object as structured content (and as
//! text, for clients that read only text). A failure is the error object
//! `{error, message, ...}` with the MCP error flag set; when the service
//! cannot be reached that object is `server_unreachable`.
//!
//! # With `--channel <name>`
//!
//! The server also declares the experimental capability `claude/channel`
//! (a Claude Code preview feature) and runs a [`Bridge`]: it waits at the
//! service for the alerts of the `channel` target of that name and writes
//! each one as the notification `notifications/claude/channel`. It then
//! offers no protocol revision newer than [`CHANNEL_CEILING`]: in a trial the
//! event was dropped without a word on the newer one. Without the option the
//! declaration, the offered revisions and everything the server does are
//! what they were before the option existed.
//!
//! The protocol itself is the official Rust MCP SDK (`rmcp`).

use crate::bridge::{Bridge, CHANNEL_CAPABILITY};
use crate::channel::Client;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, ListToolsResult,
    PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;
use tenawa_core::names::PROGRAM;
use tenawa_tools::{Caller, ToolInfo};
use tokio::io::{AsyncRead, AsyncWrite};

/// What both entrances tell a client. `$whose` says whose terminals these are, `$last` is
/// what only one entrance adds at the end. The text is written once so that the two entrances
/// tell an assistant the same thing.
///
/// The order is measured, not taste: an app may give its model this text as one line among very
/// much else, and nothing of the tools (the Codex desktop app, 2026-11-27); what the text says
/// first then seems to decide where the model looks. With the
/// sentence on WHEN to use the tools after the ones on the answers and on levels (fourth over
/// the remote entrance), the first conversations of a freshly connected app went to tenawa in
/// 7 of 24; with it inside the first sentence, in 12 of 12 (decision 0073).
/// So the first sentence says when, and what the answers look like stands last.
macro_rules! instructions {
    ($whose:literal, $last:literal) => {
        concat!(
            "See and steer the terminals and agent sessions ",
            $whose,
            ": use these tools whenever the owner asks what is running, what their agents are doing, or whether anything is waiting for them, also when they do not say the name tenawa. \
When a session waits for the owner (state `blocked`), tell them, without being asked, which session asks what and which choices its screen offers, and ask for their answer; `my_turn` shows these questions. \
Never answer a session's question in the owner's place: send a session only what the owner said. \
When the owner asks you to keep watch, call `my_turn` with `wait`: it answers when the next session starts to wait. \
Tell the owner of that session and, in the same turn, call it again with the returned `mark` as `after`; go on like this until the owner tells you to stop or turns to something else, then stop calling it. \
Every tool answers with one JSON object; a failure is {error, message}.",
            $last
        )
    };
}
pub(crate) use instructions;

/// What a client is told about this server.
const INSTRUCTIONS: &str = instructions!("on this computer", "");

/// What the instructions of an entrance must say, in its words: used by the
/// tests of both entrances, so that neither can drift from the other.
#[cfg(test)]
pub(crate) fn assert_tells_when_to_use_and_to_ask(instructions: &str) {
    // 1. Use the tools for what is running or waiting, also without the name.
    for part in [
        "whenever the owner asks what is running, what their agents are doing, or whether anything is waiting for them",
        "also when they do not say the name tenawa",
    ] {
        assert!(instructions.contains(part), "the instructions do not say `{part}`: {instructions}");
    }
    // 2. A session that waits: tell without being asked, which session asks
    // what and the choices, and ask for the answer.
    for part in [
        "When a session waits for the owner (state `blocked`)",
        "tell them, without being asked, which session asks what and which choices its screen offers, and ask for their answer",
        "`my_turn` shows these questions",
    ] {
        assert!(instructions.contains(part), "the instructions do not say `{part}`: {instructions}");
    }
    // 4. Keeping watch is a call of `my_turn` with `wait`; the report and the next call, with the
    // returned mark, belong to one turn: an app's turn ends with its report, and nothing wakes it
    // while the owner is silent (told "in the same turn", an app went on watching in 6 of 6
    // silent conversations; told "after you have told the owner", in 1 of 6). For as long as the
    // owner wants it and no longer (a watch costs a step of the assistant for each call).
    for part in [
        "When the owner asks you to keep watch, call `my_turn` with `wait`: it answers when the next session starts to wait.",
        "Tell the owner of that session and, in the same turn, call it again with the returned `mark` as `after`; go on like this until the owner tells you to stop or turns to something else, then stop calling it.",
    ] {
        assert!(instructions.contains(part), "the instructions do not say `{part}`: {instructions}");
    }
    // 3. Never in the owner's place: what is sent to a session is what the
    // owner said, and nothing that reads as leave to answer for them.
    assert!(
        instructions.contains(
            "Never answer a session's question in the owner's place: send a session only what the owner said."
        ),
        "{instructions}"
    );
    for reading in [
        "on the owner's behalf",
        "on their behalf",
        "in the owner's name",
        "in their name",
        "answer for them",
        "answer it yourself",
        "if the owner does not answer",
        "pick the default",
        "choose for them",
    ] {
        assert!(
            !instructions.contains(reading),
            "the instructions could be read as `{reading}`: {instructions}"
        );
    }
}

/// The newest protocol revision a server with a channel offers. The one
/// after it (2026-07-28) has no `initialize` handshake, and in a trial with
/// a real Claude Code the channel event sent over it was dropped silently.
/// Whether a Claude Code that is not told anything else then negotiates this
/// revision is not yet seen.
pub const CHANNEL_CEILING: ProtocolVersion = ProtocolVersion::V_2025_11_25;

/// The MCP server of the inside entrance.
#[derive(Debug, Clone)]
pub struct StdioServer {
    tools: Vec<Tool>,
    client: Client,
    caller: Caller,
    /// The bridge of the channel, when `--channel` was given and the
    /// service does not refuse this place for it.
    bridge: Option<Bridge>,
}

impl StdioServer {
    /// A server that lists `tools` and runs calls through `client`.
    pub fn new(tools: &[ToolInfo], client: Client) -> StdioServer {
        StdioServer {
            tools: tools.iter().map(listed).collect(),
            client,
            caller: Caller::stdio(),
            bridge: None,
        }
    }

    /// The same server as a channel: it declares the capability, offers no
    /// newer revision than [`CHANNEL_CEILING`] and writes the alerts that
    /// `bridge` is handed.
    pub fn with_channel(mut self, bridge: Bridge) -> StdioServer {
        self.bridge = Some(bridge);
        self
    }
}

/// One line of the MCP tool list, for both entrances. It carries the three
/// hints (read only, destructive, open world) and nothing else of the
/// annotations: no title, no idempotent hint. A hint is a hint for the app;
/// the level check of the dispatcher stays the only gate.
pub fn listed(info: &ToolInfo) -> Tool {
    let schema = match &info.input_schema {
        Value::Object(schema) => schema.clone(),
        _ => Map::new(),
    };
    let hints = info.hints;
    Tool::new(info.name, info.about, Arc::new(schema)).with_annotations(ToolAnnotations::from_raw(
        None,
        Some(hints.read_only),
        Some(hints.destructive),
        None,
        Some(hints.open_world),
    ))
}

/// What a tool's answer is in MCP.
fn answered(result: tenawa_core::ToolResult) -> CallToolResult {
    match result {
        Ok(value) => CallToolResult::structured(value),
        Err(error) => CallToolResult::structured_error(error.to_json()),
    }
}

impl ServerHandler for StdioServer {
    fn get_info(&self) -> ServerConfig {
        let mut capabilities = ServerCapabilities::builder().enable_tools().build();
        if self.bridge.is_some() {
            capabilities.experimental = Some(BTreeMap::from([(CHANNEL_CAPABILITY.to_string(), Map::new())]));
        }
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new(PROGRAM, env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        if self.bridge.is_some() {
            Cow::Borrowed(ProtocolVersion::known_up_to(&CHANNEL_CEILING))
        } else {
            Cow::Borrowed(ProtocolVersion::KNOWN_VERSIONS)
        }
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.tools.clone()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let input = request.arguments.map_or(Value::Null, Value::Object);
        Ok(answered(self.client.call(&self.caller, &request.name, input).await).into())
    }
}

/// A task that is stopped when this is dropped.
struct Stopped<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for Stopped<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Speak MCP on `input` and `output` until the client leaves. A server with
/// a channel also runs its bridge for that long.
pub async fn serve<R, W>(server: StdioServer, input: R, output: W) -> Result<(), String>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let bridge = server.bridge.clone();
    let running = server.serve((input, output)).await.map_err(|error| error.to_string())?;
    let _bridge = bridge.map(|bridge| Stopped(tokio::spawn(bridge.run(running.peer().clone()))));
    running.waiting().await.map(|_| ()).map_err(|error| error.to_string())
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use crate::assemble::{tool_infos, tool_set};
    use serde_json::json;
    use tenawa_core::{ErrorCode, ToolError};

    #[test]
    fn every_tool_is_listed_with_its_description_and_input_schema() {
        let infos = tool_infos(&tool_set().unwrap());
        let server = StdioServer::new(&infos, Client::at("/nowhere"));
        assert_eq!(server.tools.len(), infos.len());
        for (tool, info) in server.tools.iter().zip(&infos) {
            assert_eq!(tool.name, info.name);
            assert_eq!(tool.description.as_deref(), Some(info.about));
            assert_eq!(Value::Object((*tool.input_schema).clone()), info.input_schema);
        }
        assert!(server.get_info().capabilities.tools.is_some());
        assert_eq!(server.get_info().server_info.name, "tenawa");
    }

    #[test]
    fn instructions_tell_the_inside_entrance_to_use_the_tools_without_the_name_and_to_pass_on_a_question() {
        let infos = tool_infos(&tool_set().unwrap());
        let server = StdioServer::new(&infos, Client::at("/nowhere"));
        let told = server.get_info().instructions.unwrap();
        assert!(
            told.starts_with(
                "See and steer the terminals and agent sessions on this computer: use these tools whenever "
            ),
            "the first sentence does not say when to use the tools (what the text says first decides where an app's model looks): {told}"
        );
        // What an answer looks like stands last, and nothing after it: this entrance has no levels.
        assert!(told.ends_with("then stop calling it. Every tool answers with one JSON object; a failure is {error, message}."), "{told}");
        assert_tells_when_to_use_and_to_ask(&told);
    }

    #[test]
    fn the_stdio_list_is_the_shared_line_of_each_declaration() {
        // Each line is what `listed` makes of its declaration, annotations included; the values
        // inside `listed` are held by the test of the remote entrance.
        let infos = tool_infos(&tool_set().unwrap());
        let server = StdioServer::new(&infos, Client::at("/nowhere"));
        let expected: Vec<Tool> = infos.iter().map(listed).collect();
        assert_eq!(server.tools, expected);
    }

    #[test]
    fn the_stdio_list_of_windows_is_the_tools_of_the_table_and_the_list_of_every_other_system_is_whole() {
        use crate::assemble::tool_infos_for;
        let tools = tool_set().unwrap();
        let names_on = |os: &str| -> Vec<String> {
            let server = StdioServer::new(&tool_infos_for(&tools, os), Client::at("/nowhere"));
            server.tools.iter().map(|tool| tool.name.to_string()).collect()
        };
        assert_eq!(names_on("macos").len(), 21);
        assert_eq!(names_on("linux"), names_on("macos"));
        assert_eq!(
            names_on("windows"),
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
    }

    /// A tool that the list of Windows does not name is still forwarded when it is called by its name: the answer
    /// (`unsupported`, said by the gate of the service of Windows, `service_body.rs`) is the service's, not a
    /// refusal of the stdio server that would say less.
    #[tokio::test]
    async fn a_tool_that_the_list_of_windows_does_not_name_is_still_sent_to_the_service_by_its_name() {
        use crate::assemble::tool_infos_for;
        let folder = Folder::new("unlisted");
        let seen = Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let call = {
            let seen = seen.clone();
            Op::new(crate::channel::OP_CALL, move |params| {
                let seen = seen.clone();
                async move {
                    let (caller, tool) = (
                        params["caller"].as_str().unwrap_or_default().to_string(),
                        params["tool"].as_str().unwrap_or_default().to_string(),
                    );
                    seen.lock().unwrap().push((caller, tool));
                    Err(ToolError::unsupported_on_windows("`engine_call`"))
                }
            })
        };
        stand_in_service(&folder.socket(), Ops::new([call]));
        let infos = tool_infos_for(&tool_set().unwrap(), "windows");
        assert!(infos.iter().all(|info| info.name != "engine_call"));
        let server = StdioServer::new(&infos, Client::at(folder.socket()));
        let (mut agent, pipe) = Agent::pipe();
        let (read, write) = tokio::io::split(pipe);
        let serving = tokio::spawn(serve(server, read, write));
        agent.greet("2025-11-25").await;
        let listed = agent.request("tools/list", json!({})).await;
        let listed: Vec<&str> = listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert!(!listed.contains(&"engine_call") && listed.contains(&"look"), "{listed:?}");
        let answer = agent.request("tools/call", json!({"name": "engine_call", "arguments": {}})).await;
        assert_eq!(answer["result"]["isError"], json!(true), "{answer}");
        assert_eq!(answer["result"]["structuredContent"]["error"], json!("unsupported"), "{answer}");
        assert_eq!(*seen.lock().unwrap(), [("stdio".to_string(), "engine_call".to_string())]);
        serving.abort();
    }

    #[test]
    fn a_result_is_structured_content_and_an_error_is_the_error_object_flagged() {
        let ok = answered(Ok(json!({"sessions": []})));
        assert_eq!(ok.structured_content, Some(json!({"sessions": []})));
        assert_eq!(ok.is_error, Some(false));

        let failed = answered(Err(ToolError::new(ErrorCode::NotFound, "No session matches \"x\".")));
        assert_eq!(
            failed.structured_content,
            Some(json!({"error": "not_found", "message": "No session matches \"x\"."}))
        );
        assert_eq!(failed.is_error, Some(true));
    }

    // ---- the channel ---------------------------------------------------------------

    use crate::bridge::{CHANNEL_METHOD, Probe};
    use crate::channel::{Op, Ops};
    use crate::lang::Lang;
    use crate::meeting::{Meeting, ops as meeting_ops};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tenawa_alerts::ChannelSender;
    use tenawa_store::DeliveryError;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
    use tokio::net::UnixListener;

    /// How long a test waits for something that should happen promptly.
    const PATIENCE: Duration = Duration::from_secs(20);

    /// A folder that is gone with the test.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let path = std::env::temp_dir().join(format!("tenawa-mcp-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Folder(path)
        }

        fn socket(&self) -> PathBuf {
            self.0.join("s.sock")
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// What stands in for the service: it answers the inside channel with
    /// `ops`, a connection at a time, request after request.
    fn stand_in_service(socket: &std::path::Path, ops: Ops) {
        let listener = UnixListener::bind(socket).unwrap();
        let ops = Arc::new(ops);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let ops = ops.clone();
                tokio::spawn(async move {
                    let (read, mut write) = stream.into_split();
                    let mut lines = BufReader::new(read).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let answer = ops.answer(&line).await;
                        if write.write_all(format!("{answer}\n").as_bytes()).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
    }

    /// The side of an MCP client, played by the test.
    struct Agent {
        lines: tokio::io::Lines<BufReader<ReadHalf<DuplexStream>>>,
        write: WriteHalf<DuplexStream>,
        next_id: u64,
        /// Everything the server said that was no answer.
        said: Vec<Value>,
    }

    impl Agent {
        /// The agent and the server's end of the pipe.
        fn pipe() -> (Agent, DuplexStream) {
            let (server, client) = tokio::io::duplex(1 << 16);
            let (read, write) = tokio::io::split(client);
            (Agent { lines: BufReader::new(read).lines(), write, next_id: 0, said: Vec::new() }, server)
        }

        async fn send(&mut self, message: Value) {
            self.write.write_all(format!("{message}\n").as_bytes()).await.unwrap();
        }

        async fn next_message(&mut self) -> Value {
            let line =
                tokio::time::timeout(PATIENCE, self.lines.next_line()).await.unwrap().unwrap().unwrap();
            serde_json::from_str(&line).unwrap()
        }

        /// Send a request and wait for its answer; what comes in between is kept.
        async fn request(&mut self, method: &str, params: Value) -> Value {
            self.next_id += 1;
            let id = self.next_id;
            self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await;
            loop {
                let message = self.next_message().await;
                if message["id"] == json!(id) {
                    return message;
                }
                self.said.push(message);
            }
        }

        /// The greeting, asking for revision `version`: the answer.
        async fn greet(&mut self, version: &str) -> Value {
            let answer = self
                .request(
                    "initialize",
                    json!({"protocolVersion": version, "capabilities": {},
                        "clientInfo": {"name": "tenawa-test", "version": "0"}}),
                )
                .await;
            self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
            answer
        }

        /// Wait for the next message that is the channel event.
        async fn event(&mut self) -> Value {
            loop {
                let message = self.next_message().await;
                if message["method"] == CHANNEL_METHOD {
                    return message;
                }
                self.said.push(message);
            }
        }
    }

    /// A server with a bridge to the stand-in service in `folder`.
    fn channel_server(folder: &Folder, name: &str) -> (StdioServer, Bridge) {
        let infos = tool_infos(&tool_set().unwrap());
        let bridge = Bridge::new(Client::at(folder.socket()), name, None, None, Lang::En);
        (StdioServer::new(&infos, Client::at(folder.socket())).with_channel(bridge.clone()), bridge)
    }

    /// Wait until `check` says yes, looking again and again.
    async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
        let started = tokio::time::Instant::now();
        while !check() {
            assert!(started.elapsed() < PATIENCE, "timed out waiting for: {what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Hand `text` over to the bridge that waits under `name`, trying again
    /// while none waits yet.
    async fn hand_over_when_waiting(meeting: &Meeting, name: &str, text: &str) {
        let started = tokio::time::Instant::now();
        loop {
            match meeting.hand_over(name, text).await {
                Ok(()) => return,
                Err(DeliveryError::Unreachable) if started.elapsed() < PATIENCE => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(error) => panic!("not handed over: {error:?}"),
            }
        }
    }

    #[tokio::test]
    async fn channel_without_the_option_the_declaration_and_the_offered_revisions_are_what_they_were() {
        let infos = tool_infos(&tool_set().unwrap());
        let server = StdioServer::new(&infos, Client::at("/nowhere"));
        assert_eq!(
            serde_json::to_value(server.get_info().capabilities).unwrap(),
            json!({"tools": {}}),
            "the declaration of a server without the option"
        );
        assert_eq!(&*server.supported_protocol_versions(), ProtocolVersion::KNOWN_VERSIONS);
        assert!(server.supported_protocol_versions().contains(&ProtocolVersion::V_2026_07_28));

        // As a client sees it: asking for the newest revision, the answer has
        // no channel capability, and the server speaks nothing but answers.
        let (mut agent, pipe) = Agent::pipe();
        let (read, write) = tokio::io::split(pipe);
        let serving = tokio::spawn(serve(server, read, write));
        let greeting = agent.greet("2025-11-25").await;
        assert_eq!(greeting["result"]["capabilities"], json!({"tools": {}}), "{greeting}");
        assert_eq!(greeting["result"]["protocolVersion"], "2025-11-25", "{greeting}");
        let listed = agent.request("tools/list", json!({})).await;
        assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), infos.len());
        assert_eq!(agent.said, Vec::<Value>::new(), "nothing is said but the answers");
        serving.abort();
    }

    #[tokio::test]
    async fn channel_with_the_option_the_server_declares_the_capability_and_offers_no_newer_revision() {
        let folder = Folder::new("declared");
        let (server, _) = channel_server(&folder, "desk");
        assert_eq!(
            serde_json::to_value(server.get_info().capabilities).unwrap(),
            json!({"experimental": {"claude/channel": {}}, "tools": {}})
        );
        assert_eq!(&*server.supported_protocol_versions(), ProtocolVersion::known_up_to(&CHANNEL_CEILING));
        assert!(server.supported_protocol_versions().contains(&ProtocolVersion::V_2025_11_25));
        assert!(!server.supported_protocol_versions().contains(&ProtocolVersion::V_2026_07_28));

        // As a client that speaks the newest revision sees it (it opens
        // without `initialize`, and names its revision in each request): a
        // plain server lists it among the revisions it offers and takes the
        // request, a server with a channel refuses both with the revisions
        // it does offer, which are none newer than 2025-11-25.
        let inline = json!({"_meta": {
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientInfo": {"name": "tenawa-test", "version": "0"},
            "io.modelcontextprotocol/clientCapabilities": {}}});
        let plain = {
            let infos = tool_infos(&tool_set().unwrap());
            StdioServer::new(&infos, Client::at("/nowhere"))
        };
        let mut seen = Vec::new();
        for server in [plain, server] {
            let (mut agent, pipe) = Agent::pipe();
            let (read, write) = tokio::io::split(pipe);
            let serving = tokio::spawn(serve(server, read, write));
            // A greeting by `initialize` is answered with the revision of the older line either way.
            let greeting = agent.greet("2026-07-28").await;
            assert_eq!(greeting["result"]["protocolVersion"], "2025-11-25", "{greeting}");
            let discovered = agent.request("server/discover", inline.clone()).await;
            // What discovery says, as an answer or in the refusal that names the revisions offered.
            let offered = match discovered.get("error") {
                Some(error) => error["data"]["supported"].clone(),
                None => discovered["result"]["supportedVersions"].clone(),
            };
            let asked = agent.request("tools/list", inline.clone()).await;
            seen.push((offered, asked.get("error").map(|error| error["data"]["supported"].clone())));
            serving.abort();
        }
        let all = json!(["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25", "2026-07-28"]);
        let older = json!(["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"]);
        assert_eq!(seen[0], (all, None), "a plain server offers every revision and takes the request");
        assert_eq!(seen[1], (older.clone(), Some(older)), "a channel offers none newer than 2025-11-25");
    }

    #[tokio::test]
    async fn channel_a_text_handed_over_is_written_as_the_event_and_then_acknowledged() {
        let folder = Folder::new("written");
        let meeting = Arc::new(Meeting::new(folder.0.join("engine.sock")));
        stand_in_service(&folder.socket(), Ops::new(meeting_ops(Some(meeting.clone()))));
        let (server, _) = channel_server(&folder, "desk");
        let (mut agent, pipe) = Agent::pipe();
        let (read, write) = tokio::io::split(pipe);
        let serving = tokio::spawn(serve(server, read, write));
        let greeting = agent.greet("2025-11-25").await;
        assert_eq!(greeting["result"]["capabilities"]["experimental"], json!({"claude/channel": {}}));

        let line = "[tenawa alert] needs you (permission) · api · box/t1: wants to run a command";
        let delivery = tokio::spawn({
            let meeting = meeting.clone();
            async move { hand_over_when_waiting(&meeting, "desk", line).await }
        });
        let event = agent.event().await;
        assert_eq!(
            event,
            json!({"jsonrpc": "2.0", "method": "notifications/claude/channel",
                "params": {"content": line, "meta": {"origin": "tenawa"}}})
        );
        // Written: the hand-over is confirmed, so the delivery is a success.
        tokio::time::timeout(PATIENCE, delivery).await.unwrap().unwrap();
        serving.abort();
    }

    #[tokio::test]
    async fn channel_what_was_not_written_is_not_acknowledged() {
        let folder = Folder::new("not-acknowledged");
        let meeting = Arc::new(Meeting::new(folder.0.join("engine.sock")));
        let acknowledged = Arc::new(AtomicUsize::new(0));
        let counted = {
            let acknowledged = acknowledged.clone();
            Op::new(crate::meeting::OP_CHANNEL_ACK, move |_| {
                let acknowledged = acknowledged.clone();
                async move {
                    acknowledged.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({"acknowledged": true}))
                }
            })
        };
        // The service's own table, but its acknowledgement is only counted.
        stand_in_service(&folder.socket(), Ops::new(meeting_ops(Some(meeting)).into_iter().chain([counted])));
        let (_, bridge) = channel_server(&folder, "desk");
        bridge.acknowledge_if(7, false).await;
        assert_eq!(acknowledged.load(Ordering::SeqCst), 0, "a text that was not written was acknowledged");
        bridge.acknowledge_if(7, true).await;
        assert_eq!(acknowledged.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn channel_a_second_bridge_is_told_it_is_taken_and_gets_the_name_when_the_first_is_gone() {
        let folder = Folder::new("second");
        let meeting = Arc::new(Meeting::new(folder.0.join("engine.sock")));
        let notices = tokio::sync::mpsc::unbounded_channel();
        let (sender, mut said) = notices;
        stand_in_service(&folder.socket(), Ops::new(meeting_ops(Some(meeting.clone()))));
        // The first bridge: only its wait at the service, which ends when it is dropped.
        let first = tokio::spawn({
            let meeting = meeting.clone();
            async move { meeting.next("desk", &crate::meeting::Where::default(), false).await }
        });
        eventually("the first to wait", || meeting.waits_under("desk")).await;

        let infos = tool_infos(&tool_set().unwrap());
        let bridge = Bridge::new(Client::at(folder.socket()), "desk", None, None, Lang::En).say_to(sender);
        let server = StdioServer::new(&infos, Client::at(folder.socket())).with_channel(bridge);
        let (mut agent, pipe) = Agent::pipe();
        let (read, write) = tokio::io::split(pipe);
        let serving = tokio::spawn(serve(server, read, write));
        agent.greet("2025-11-25").await;
        // Told that the name is taken (once), and asking again by itself.
        let line = tokio::time::timeout(PATIENCE, said.recv()).await.unwrap().unwrap();
        assert!(line.contains("another bridge waits"), "{line}");
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(said.try_recv().is_err(), "said again while nothing changed");

        // The first one is gone: the second takes the name and gets the text.
        first.abort();
        let delivery = tokio::spawn({
            let meeting = meeting.clone();
            async move { hand_over_when_waiting(&meeting, "desk", "[tenawa alert] x").await }
        });
        assert_eq!(agent.event().await["params"]["content"], "[tenawa alert] x");
        tokio::time::timeout(PATIENCE, delivery).await.unwrap().unwrap();
        let line = tokio::time::timeout(PATIENCE, said.recv()).await.unwrap().unwrap();
        assert!(line.contains("waits at the service"), "{line}");
        serving.abort();
    }

    #[tokio::test]
    async fn channel_a_probe_says_whether_the_place_is_none_for_a_channel() {
        let folder = Folder::new("probe");
        let own = folder.0.join("engine.sock");
        let _engine = std::os::unix::net::UnixListener::bind(&own).unwrap();
        stand_in_service(&folder.socket(), Ops::new(meeting_ops(Some(Arc::new(Meeting::new(&own))))));
        let at = |terminal: Option<&str>, socket: Option<&std::path::Path>| {
            Bridge::new(
                Client::at(folder.socket()),
                "desk",
                terminal.map(str::to_string),
                socket.map(|socket| socket.display().to_string()),
                Lang::En,
            )
        };
        assert_eq!(at(None, None).probe().await, Probe::Ready);
        assert_eq!(
            at(Some("t1"), Some(&own)).probe().await,
            Probe::Refused(crate::meeting::Why::InsideEngine)
        );
        // No service to ask.
        let nobody = Bridge::new(Client::at(folder.0.join("none.sock")), "desk", None, None, Lang::En);
        assert_eq!(nobody.probe().await, Probe::Unknown);
    }

    #[tokio::test]
    async fn channel_a_text_that_could_not_be_written_is_not_acknowledged_and_its_delivery_is_not_confirmed()
    {
        let folder = Folder::new("not-written");
        let meeting = Arc::new(Meeting::new(folder.0.join("engine.sock")));
        let acknowledged = Arc::new(AtomicUsize::new(0));
        let counted = {
            let acknowledged = acknowledged.clone();
            Op::new(crate::meeting::OP_CHANNEL_ACK, move |_| {
                let acknowledged = acknowledged.clone();
                async move {
                    acknowledged.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({"acknowledged": true}))
                }
            })
        };
        stand_in_service(
            &folder.socket(),
            Ops::new(meeting_ops(Some(meeting.clone())).into_iter().chain([counted])),
        );
        let (server, bridge) = channel_server(&folder, "desk");
        // The agent goes away after the greeting: nothing can be written to it.
        let (mut agent, pipe) = Agent::pipe();
        let (read, write) = tokio::io::split(pipe);
        let running = tokio::spawn(server.serve((read, write)));
        agent.greet("2025-11-25").await;
        let running = running.await.unwrap().unwrap();
        let peer = running.peer().clone();
        drop(agent);
        eventually("the transport to be closed", || peer.is_transport_closed()).await;

        // The text itself, as the bridge writes it: it is not written.
        bridge.write(&peer, 7, "[tenawa alert] x").await;
        assert_eq!(acknowledged.load(Ordering::SeqCst), 0, "a text that was not written was acknowledged");

        // And in the whole: the delivery of a text the bridge took and could not write is not confirmed.
        let delivery = tokio::spawn({
            let meeting = meeting.clone();
            async move {
                loop {
                    match meeting.hand_over("desk", "[tenawa alert] y").await {
                        Err(DeliveryError::Unreachable) => {
                            tokio::time::sleep(Duration::from_millis(10)).await
                        }
                        other => return other,
                    }
                }
            }
        });
        let running_bridge = tokio::spawn(bridge.run(peer));
        eventually("the bridge to have taken the text", || meeting.state_handed() == 1).await;
        // (Its own wait for the acknowledgement is 10 s: `meeting::tests` has
        // the `timeout` it ends in. Here it is not confirmed within that time.)
        let confirmed = tokio::time::timeout(Duration::from_millis(600), delivery).await;
        assert!(confirmed.is_err(), "the delivery was confirmed");
        assert_eq!(acknowledged.load(Ordering::SeqCst), 0);
        running_bridge.abort();
    }

    #[tokio::test]
    async fn channel_a_service_of_an_older_version_is_said_in_one_line_and_the_tools_are_left_alone() {
        let folder = Folder::new("older");
        // A service of an earlier version: it knows no operation of the bridge.
        stand_in_service(&folder.socket(), Ops::new([]));
        let (_, bridge) = channel_server(&folder, "desk");
        assert_eq!(bridge.probe().await, Probe::OldService);

        // A bridge that meets it while it runs says the same, once.
        let (sender, mut said) = tokio::sync::mpsc::unbounded_channel();
        let infos = tool_infos(&tool_set().unwrap());
        let server =
            StdioServer::new(&infos, Client::at(folder.socket())).with_channel(bridge.say_to(sender));
        let (mut agent, pipe) = Agent::pipe();
        let (read, write) = tokio::io::split(pipe);
        let serving = tokio::spawn(serve(server, read, write));
        agent.greet("2025-11-25").await;
        let line = tokio::time::timeout(PATIENCE, said.recv()).await.unwrap().unwrap();
        assert_eq!(line, crate::bridge::old_service_words(Lang::En));
        assert!(line.contains("older version") && line.contains("tools work as always"), "{line}");
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(said.try_recv().is_err(), "said again while nothing changed");
        serving.abort();
    }
}
