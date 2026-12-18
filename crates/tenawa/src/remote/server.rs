//! The MCP server behind the remote entrance.
//!
//! Every request that gets here was admitted by its bearer token
//! ([`super::http`]); who it is travels with the request as an
//! [`Admitted`] value. The server lists the tools the dispatcher allows
//! that caller and runs every call through the dispatcher, which checks the
//! level again, hides hidden sessions, redacts the result and writes the
//! history under the connection's name.
//!
//! A tool's answer is the tool's JSON object as structured content (and as
//! text, for clients that read only text); a failure is the error object
//! `{error, message, ...}` with the MCP error flag set.
//!
//! # A call that is still open
//!
//! A request is admitted when it arrives, and a call can stay open for
//! over a minute (a held `my_turn`). Meanwhile the owner may revoke the
//! connection, the computer may become a joined one, or the entrance may be
//! switched off: the connection is not admitted any more. The call itself is
//! not cut (the dispatcher runs it as its own task to its end and records
//! it), but its *answer* is not given to such a connection: while the call
//! is awaited, [`still_admitted`] is asked every [`CHECK_EVERY`], and once
//! more when the answer is ready, and when it says no the answer is
//! `unauthorized` ([`answer_while_admitted`]). What the call took out of a
//! memory of this computer for its answer (the alerts `whats_new` held back
//! for the connection) is forgotten only when the call's own answer is
//! returned; in the two places that answer `unauthorized` instead it is put
//! back (decision 0082). The check reads the settings
//! and the list of connections and nothing else: a change of the level alone
//! does not stop the answer (the level was checked when the call began), and
//! the login token is not looked at.

use super::http::{CHECK_EVERY, closed_by_choice};
use crate::mcp::{instructions, listed};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::Value;
use std::future::Future;
use tenawa_core::names::PROGRAM;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_store::{Connection, ConnectionKind, Store};
use tenawa_tools::{Caller, Dispatcher};
use tokio::time::{Instant, interval_at};

/// What a client is told about this server.
const INSTRUCTIONS: &str = instructions!(
    "on the owner's computers",
    " Which tools are listed depends on the level the owner gave this connection."
);

/// The caller a request was admitted as. The entrance puts it into the
/// request; without it nothing here runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admitted(pub Caller);

/// The caller a connection is at this entrance. A connection without a
/// level (a joined computer) is none: it has no tools here.
pub fn caller_for(connection: &Connection) -> Option<Caller> {
    match (connection.kind, connection.level) {
        (ConnectionKind::Login | ConnectionKind::Key, Some(level)) => {
            Some(Caller::connection(connection.name.clone(), level).with_connection_id(connection.id.clone()))
        }
        _ => None,
    }
}

/// The error for a request nobody was admitted for.
pub fn unauthorized() -> ToolError {
    ToolError::new(
        ErrorCode::Unauthorized,
        "This request carries no key or token that is valid here; connect again, or ask the owner of the computer for access.",
    )
}

/// Whether `caller` is still admitted at this entrance: the settings do not
/// close the entrance (a joined computer, `remote.enabled = false`), and the
/// connection with the caller's id is still in the list of connections (ids
/// are unique, and a connection's kind and level never make it a caller that
/// the entrance would not have admitted, so nothing else is asked: not the
/// level, and not the token). When
/// the settings or the connections cannot be read nobody is admitted: what
/// cannot be known is not shown. (A caller that carries no connection id has
/// no connection to be revoked, so that only the settings are asked for such
/// a caller. The entrance never makes one: [`caller_for`], the only place it
/// makes a caller of a connection, always sets the id; see its test
/// `a_login_and_a_key_call_as_a_connection_with_their_name_and_level`.)
pub fn still_admitted(store: &Store, caller: &Caller) -> bool {
    let Ok(settings) = store.settings() else { return false };
    if closed_by_choice(&settings).is_some() {
        return false;
    }
    let Some(id) = caller.connection_id() else { return true };
    let Ok(connections) = store.connections() else { return false };
    connections.iter().any(|connection| connection.id == id)
}

/// What an answer's `call` says when the answer it belongs to was given: the alerts that the
/// answer carries can be forgotten. The one implementor outside the tests today is
/// [`tenawa_tools::Receipt`], which the dispatcher returns with the result
/// ([`Dispatcher::call_with_receipt`]).
///
/// What the trait does: no closure and no function at the entrance chooses what "given" means,
/// and handing [`answer_while_admitted`] the bare result of `Dispatcher::call` does not compile.
/// What it does not do: nothing enforces that the value handed over is the receipt of that very
/// call. Two ways compile and pass every test: a receipt built on purpose (`Receipt::holding` is
/// public because tests of other crates need it), and a second implementor of this trait added in
/// this crate. That `Receipt` is the only implementor outside the tests is true today and is
/// enforced by nothing.
pub trait AnswerGiven {
    /// The answer this belonged to was given.
    fn answer_given(self);
}

impl AnswerGiven for tenawa_tools::Receipt {
    fn answer_given(self) {
        // The receipt's own `given`: it forgets what the receipt holds (a different name from this
        // method, so that this is no call of itself).
        tenawa_tools::Receipt::given(self);
    }
}

/// The answer of `call`, while `admitted` says yes: it is asked every
/// [`CHECK_EVERY`] while the call is awaited, and once more when the answer
/// is ready; when it says no, the answer is `unauthorized` at once. (The
/// entrance asks [`still_admitted`] for the caller of the call.) `call` is
/// only awaited here: when the awaiting stops it is not cut (the
/// dispatcher's call runs as its own task).
///
/// `call` ends with the tool's answer and an [`AnswerGiven`] (for the entrance: the receipt of
/// the alerts the answer carries). It is told that the answer was given on one line only: the one
/// that returns the call's own answer, after the last check said yes. Where the answer is
/// `unauthorized` instead it is not told, and is dropped with the answer it belongs to (while the
/// call is awaited: when the call's task ends), so that what the answer carried is put back.
pub async fn answer_while_admitted<G: AnswerGiven>(
    admitted: impl Fn() -> bool,
    call: impl Future<Output = (ToolResult, G)>,
) -> ToolResult {
    tokio::pin!(call);
    let mut check = interval_at(Instant::now() + CHECK_EVERY, CHECK_EVERY);
    let (result, given) = loop {
        tokio::select! {
            answer = &mut call => break answer,
            _ = check.tick() => {
                if !admitted() {
                    return Err(unauthorized());
                }
            }
        }
    };
    if admitted() {
        given.answer_given();
        result
    } else {
        Err(unauthorized())
    }
}

/// The MCP server of the remote entrance.
#[derive(Debug, Clone)]
pub struct RemoteServer {
    dispatcher: Dispatcher,
}

impl RemoteServer {
    /// A server over the service's one dispatcher.
    pub fn new(dispatcher: Dispatcher) -> RemoteServer {
        RemoteServer { dispatcher }
    }
}

/// Who the entrance admitted this request as.
fn admitted(context: &RequestContext<RoleServer>) -> Option<Caller> {
    let parts = context.extensions.get::<http::request::Parts>()?;
    parts.extensions.get::<Admitted>().map(|admitted| admitted.0.clone())
}

/// What a tool's answer is in MCP.
fn answered(result: ToolResult) -> CallToolResult {
    match result {
        Ok(value) => CallToolResult::structured(value),
        Err(error) => CallToolResult::structured_error(error.to_json()),
    }
}

impl ServerHandler for RemoteServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(PROGRAM, env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        // Nobody admitted: no list, not even an empty one.
        let caller = admitted(&context).ok_or_else(|| {
            ErrorData::invalid_request(unauthorized().message, Some(unauthorized().to_json()))
        })?;
        Ok(ListToolsResult::with_all_items(self.dispatcher.tool_list(&caller).iter().map(listed).collect()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let Some(caller) = admitted(&context) else {
            return Ok(answered(Err(unauthorized())).into());
        };
        let input = request.arguments.map_or(Value::Null, Value::Object);
        let store = self.dispatcher.context().store();
        let call = self.dispatcher.call_with_receipt(&caller, &request.name, input);
        let admitted = || still_admitted(store, &caller);
        Ok(answered(answer_while_admitted(admitted, call).await).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tenawa_agents::AgentSet;
    use tenawa_core::Level;
    use tenawa_core::names::Dirs;
    use tenawa_engine::fake::FakeEngine;
    use tenawa_store::Store;
    use tenawa_store::chrono::{DateTime, Utc};
    use tenawa_tools::{ManualClock, ToolContext, builtin_tools};

    /// A server over a dispatcher that knows no real engine, with the folder it keeps its files in.
    fn server(name: &str) -> (RemoteServer, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("tenawa-remote-server-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
        let start = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let context = ToolContext::new(
            Arc::new(FakeEngine::new()),
            store,
            AgentSet::builtin(),
            "box",
            Arc::new(ManualClock::new(start)),
        );
        (RemoteServer::new(Dispatcher::new(context, builtin_tools([]).unwrap())), root)
    }

    #[test]
    fn instructions_tell_the_outside_entrance_to_use_the_tools_without_the_name_and_to_pass_on_a_question() {
        let (server, root) = server("instructions");
        let told = server.get_info().instructions.unwrap();
        let _ = std::fs::remove_dir_all(&root);
        // Word for word the text that was measured in a real app (2026-11-28, the Codex desktop
        // app with its conversations removed before every trial: a watch went on after its
        // first report in 6 of 6 conversations in which the owner said nothing).
        assert_eq!(
            told,
            "See and steer the terminals and agent sessions on the owner's computers: use these tools whenever the owner asks what is running, what their agents are doing, or whether anything is waiting for them, also when they do not say the name tenawa. When a session waits for the owner (state `blocked`), tell them, without being asked, which session asks what and which choices its screen offers, and ask for their answer; `my_turn` shows these questions. Never answer a session's question in the owner's place: send a session only what the owner said. When the owner asks you to keep watch, call `my_turn` with `wait`: it answers when the next session starts to wait. Tell the owner of that session and, in the same turn, call it again with the returned `mark` as `after`; go on like this until the owner tells you to stop or turns to something else, then stop calling it. Every tool answers with one JSON object; a failure is {error, message}. Which tools are listed depends on the level the owner gave this connection."
        );
        crate::mcp::assert_tells_when_to_use_and_to_ask(&told);
    }

    #[test]
    fn instructions_tell_both_entrances_the_same_about_when_to_use_the_tools_and_what_to_ask() {
        let (server, root) = server("same");
        let outside = server.get_info().instructions.unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let infos = crate::assemble::tool_infos(&crate::assemble::tool_set().unwrap());
        let inside = crate::mcp::StdioServer::new(&infos, crate::channel::Client::at("/nowhere"))
            .get_info()
            .instructions
            .unwrap();
        // The same from "use these tools whenever" to the end, but for the one sentence on
        // levels that only the outside entrance has, at its very end.
        let tail =
            |text: &str| text.split_once(": use these tools whenever").map(|(_, tail)| tail.to_string());
        let levels = " Which tools are listed depends on the level the owner gave this connection.";
        assert!(tail(&inside).is_some(), "{inside}");
        assert!(!inside.contains(levels.trim_start()), "{inside}");
        assert_eq!(tail(&inside), outside.strip_suffix(levels).and_then(tail));
    }

    fn connection(kind: ConnectionKind, level: Option<Level>) -> Connection {
        Connection {
            id: "c_1".to_string(),
            name: "Chat App".to_string(),
            kind,
            level,
            created_at: DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc),
            last_used_at: None,
        }
    }

    #[test]
    fn a_login_and_a_key_call_as_a_connection_with_their_name_and_level() {
        for kind in [ConnectionKind::Login, ConnectionKind::Key] {
            for level in [Level::View, Level::Full] {
                let caller = caller_for(&connection(kind, Some(level))).unwrap();
                // Known by its name, and as the connection with this id.
                assert_eq!(caller, Caller::connection("Chat App", level).with_connection_id("c_1"));
                assert_eq!(caller.connection_id(), Some("c_1"));
                assert!(!caller.is_inside());
            }
        }
    }

    #[test]
    fn a_connection_without_a_level_is_no_caller() {
        assert_eq!(caller_for(&connection(ConnectionKind::Member, None)), None);
        // Rows that cannot be (the store refuses to read them): no caller either.
        assert_eq!(caller_for(&connection(ConnectionKind::Member, Some(Level::Full))), None);
        assert_eq!(caller_for(&connection(ConnectionKind::Key, None)), None);
        assert_eq!(caller_for(&connection(ConnectionKind::Login, None)), None);
    }

    /// A scratch store with the settings of a main computer that listens, and one key.
    struct Admission {
        root: std::path::PathBuf,
        store: Store,
        caller: Caller,
    }

    impl Drop for Admission {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn admission(name: &str) -> Admission {
        let root = std::env::temp_dir().join(format!("tenawa-remote-admit-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::open(&Dirs { config: root.join("config"), data: root.join("data") }).unwrap();
        store.update_settings(|settings| settings.remote.enabled = Some(true)).unwrap();
        let now = DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc);
        let new = tenawa_store::NewConnection::Key { name: "bot".to_string(), level: Level::View };
        let (made, _key) = store.create_connection(new, now).unwrap();
        let caller = caller_for(&made).unwrap();
        Admission { root, store, caller }
    }

    #[test]
    fn a_change_of_level_alone_does_not_stop_the_answer() {
        let admission = admission("level");
        let (store, caller) = (&admission.store, &admission.caller);
        assert!(still_admitted(store, caller));
        for level in [Level::Full, Level::View] {
            store.set_connection_level(caller.connection_id().unwrap(), level).unwrap();
            assert!(still_admitted(store, caller), "{level:?}");
        }
    }

    #[test]
    fn nobody_is_admitted_while_the_connections_or_the_settings_cannot_be_read() {
        // The connections file is damaged.
        let admission = admission("unreadable-connections");
        assert!(still_admitted(&admission.store, &admission.caller));
        std::fs::write(admission.store.data_dir().join("connections.json"), "{ not json").unwrap();
        assert!(admission.store.connections().is_err(), "the test damaged the file");
        assert!(!still_admitted(&admission.store, &admission.caller));
        // The settings file is damaged.
        let admission = self::admission("unreadable-settings");
        assert!(still_admitted(&admission.store, &admission.caller));
        std::fs::write(admission.store.config_dir().join(tenawa_store::SETTINGS_FILE), "role = [").unwrap();
        assert!(admission.store.settings().is_err(), "the test damaged the file");
        assert!(!still_admitted(&admission.store, &admission.caller));
    }

    #[test]
    fn nobody_is_admitted_once_the_entrance_is_closed_by_the_settings() {
        let admission = admission("closed");
        let (store, caller) = (&admission.store, &admission.caller);
        assert!(still_admitted(store, caller));
        // The computer becomes a joined one.
        store.update_settings(|settings| settings.role = Some(tenawa_store::Role::Member)).unwrap();
        assert!(!still_admitted(store, caller));
        assert!(!still_admitted(store, &Caller::connection("bot", Level::View)), "also one without an id");
        store.update_settings(|settings| settings.role = Some(tenawa_store::Role::Main)).unwrap();
        assert!(still_admitted(store, caller));
        // The entrance is switched off.
        store.update_settings(|settings| settings.remote.enabled = Some(false)).unwrap();
        assert!(!still_admitted(store, caller));
        store.update_settings(|settings| settings.remote.enabled = Some(true)).unwrap();
        assert!(still_admitted(store, caller));
    }

    fn unauthorized_code(result: &ToolResult) -> bool {
        result.as_ref().is_err_and(|error| error.code == ErrorCode::Unauthorized)
    }

    /// What admission is while only the wrapper is looked at: a flag that a
    /// test sets, and how often it was asked.
    #[derive(Default)]
    struct Door {
        open: std::sync::atomic::AtomicBool,
        asked: std::sync::atomic::AtomicUsize,
    }

    impl Door {
        fn opened() -> Door {
            let door = Door::default();
            door.open.store(true, std::sync::atomic::Ordering::SeqCst);
            door
        }

        fn close(&self) {
            self.open.store(false, std::sync::atomic::Ordering::SeqCst);
        }

        fn asked(&self) -> usize {
            self.asked.load(std::sync::atomic::Ordering::SeqCst)
        }

        fn admits(&self) -> bool {
            self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.open.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_that_is_still_open_answers_unauthorized_within_a_check_when_its_connection_is_not_admitted_any_more()
     {
        use std::time::Duration;
        // A call that never ends, and the door is closed 3 s in: it is told
        // so at the next check (the one at 4 s), and not before.
        let door = Door::opened();
        let started = Instant::now();
        let waiting = async {
            let result = tokio::time::timeout(
                Duration::from_secs(20),
                answer_while_admitted(|| door.admits(), std::future::pending::<(ToolResult, Unsaid)>()),
            )
            .await;
            (result, started.elapsed())
        };
        let closing = async {
            tokio::time::sleep(Duration::from_secs(3)).await;
            door.close();
            started.elapsed()
        };
        let ((answer, answered_at), closed_at) = tokio::join!(waiting, closing);
        let answer = answer.expect("the call that never ends was answered, instead of waiting for ever");
        assert!(unauthorized_code(&answer), "{answer:?}");
        assert_eq!(closed_at, Duration::from_secs(3));
        assert!(answered_at - closed_at <= CHECK_EVERY, "{answered_at:?} after {closed_at:?}");
        assert_eq!(answered_at, Duration::from_secs(4), "at the first check after it");
        assert_eq!(door.asked(), 2, "the checks at 2 s and 4 s");

        // Admission unchanged: the call's own answer comes out unchanged, also
        // after several checks, and not before the call ended; the answer
        // that is ready is asked about once more.
        let door = Door::opened();
        let started = Instant::now();
        let slow = async {
            tokio::time::sleep(Duration::from_secs(7)).await;
            (Ok(serde_json::json!({"said": "this"})), Unsaid)
        };
        let answer = answer_while_admitted(|| door.admits(), slow).await;
        assert_eq!(answer.unwrap(), serde_json::json!({"said": "this"}));
        assert_eq!(started.elapsed(), Duration::from_secs(7));
        // A call that ends at once does not wait for a check, whatever it answers.
        let door = Door::opened();
        let started = Instant::now();
        let quick = answer_while_admitted(|| door.admits(), async {
            (Err(ToolError::new(ErrorCode::NotFound, "no")), Unsaid)
        })
        .await;
        assert_eq!(quick.unwrap_err().code, ErrorCode::NotFound);
        assert_eq!(started.elapsed(), Duration::ZERO);
    }

    /// What the tests of the waiting and of the last check hand `answer_while_admitted` where the
    /// entrance hands it a receipt: one that does nothing when told that the answer was given.
    struct Unsaid;

    impl AnswerGiven for Unsaid {
        fn answer_given(self) {}
    }

    /// The same, counting how often it was told.
    struct Counting<'a>(&'a std::sync::atomic::AtomicUsize);

    impl AnswerGiven for Counting<'_> {
        fn answer_given(self) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// A call that ends at once with `result` and a stand-in that counts how often it was told
    /// that the answer was given.
    async fn ending_at_once(
        result: ToolResult,
        given: &std::sync::atomic::AtomicUsize,
    ) -> (ToolResult, Counting<'_>) {
        (result, Counting(given))
    }

    fn times(counter: &std::sync::atomic::AtomicUsize) -> usize {
        counter.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_that_is_replaced_by_unauthorized_is_not_given() {
        // The door is closed from the start and the call ends at once: the
        // answer is the last check's, and the call's own answer was not
        // given. (The clock is paused and no check of 2 s comes: only the
        // check after the call's end is asked.)
        let (door, given) = (Door::default(), std::sync::atomic::AtomicUsize::new(0));
        let answer =
            answer_while_admitted(|| door.admits(), ending_at_once(Ok(serde_json::json!({})), &given)).await;
        assert!(unauthorized_code(&answer), "{answer:?}");
        assert_eq!(door.asked(), 1, "the check after the call's end was asked");
        assert_eq!(times(&given), 0, "an answer that was not given is not said to be given");
    }

    #[tokio::test(start_paused = true)]
    async fn the_calls_own_answer_is_given_once_when_it_is_returned() {
        // An answer of success and one of failure alike: both are the call's own.
        for own in [Ok(serde_json::json!({"said": "this"})), Err(ToolError::new(ErrorCode::NotFound, "no"))] {
            let (door, given) = (Door::opened(), std::sync::atomic::AtomicUsize::new(0));
            let answer = answer_while_admitted(|| door.admits(), ending_at_once(own.clone(), &given)).await;
            assert_eq!(format!("{answer:?}"), format!("{own:?}"));
            assert_eq!(times(&given), 1, "said once, with the answer");
        }
    }

    #[test]
    fn telling_a_receipt_that_the_answer_was_given_forgets_what_it_holds() {
        // Through the trait the entrance uses, on a receipt that holds an alert taken out of the
        // memory (it holds the only copy). Not through `answer_while_admitted`, and not standing on
        // the give-back of a dropped receipt: that is not what is looked at.
        let (server, root) = server("receipt-given");
        let context = server.dispatcher.context();
        let new = tenawa_store::NewAlert {
            at: DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc),
            kind: tenawa_store::AlertKind::NeedsYou,
            wait_kind: None,
            id: "t1".to_string(),
            host: "box".to_string(),
            name: None,
            title: None,
            msg: None,
            turn: None,
            reminder: false,
            after_restart: false,
        };
        let alert = context.store().append_alert(new).unwrap();
        let caller = Caller::connection("bot", Level::View).with_connection_id("c_1");
        let receipt =
            tenawa_tools::Receipt::holding(context.this_computer().clone(), caller.clone(), vec![alert]);
        assert_eq!(context.withheld().count(&caller), 0, "held by the receipt, not remembered");
        AnswerGiven::answer_given(receipt);
        assert_eq!(context.withheld().count(&caller), 0, "forgotten, not put back");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_refusal_is_the_unauthorized_error_object() {
        let refused = answered(Err(unauthorized()));
        assert_eq!(refused.is_error, Some(true));
        assert_eq!(refused.structured_content.unwrap()["error"], "unauthorized");
    }
}
