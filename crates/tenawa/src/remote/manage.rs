//! What the main computer's inside callers do about outside access:
//! approve or deny a waiting request, list the waiting ones, issue a key,
//! list connections, change a level, revoke.
//!
//! These are operations of the inside channel, not tools: no outside
//! entrance can reach them. On a computer that is joined to a main computer
//! (`role = "member"`) every one of them refuses and says where to go.
//!
//! | Operation | Params | Answer |
//! |---|---|---|
//! | `pending` | — | `{requests: [request]}` |
//! | `approve` | `number`, `preview: true` | `{status: "waiting", request}`: what is asked, nothing decided |
//! | `approve` | `number`, `request`, `level?`, `name?`, `join?` | `{status: "approved", request, connection}`, `{status: "already_handled", number, outcome}`, or `{status: "changed", number}` when the number no longer stands for the request `request` names |
//! | `deny` | `number` | `{status: "denied", request}` or `{status: "already_handled", number, outcome}` |
//! | `key_new` | `name`, `level` | `{connection, key, address}`: the key, this once, and the MCP address it opens (`null` while the entrance does not listen) |
//! | `connections` | — | `{connections: [connection]}` |
//! | `connection_level` | `id`, `level` | `{connection}` |
//! | `connection_revoke` | `id` | `{revoked: true, connection}` |
//! | `remote` | — | `{listening, address, outside}`: where the entrance is |
//!
//! A `request` is `{id, number, kind, needs_level, app, return_to,
//! asked_for, host, created_at, expires_at}`: `kind` is `login` (with
//! `app`, `return_to`, `asked_for`) or `join` (with `host`, the name the
//! computer wants to be known by; the rest is `null`). A `connection` is
//! exactly `{id, name, kind, level, created_at, last_used_at}`.
//!
//! **A computer that joins has no level.** Approving its request takes
//! none and makes a `member` connection named after the computer; a name
//! the main computer or a joined computer has is refused. Revoking that
//! connection ends the computer's line and the trust in it.
//!
//! **A join is approved only as a join.** A joined computer is the widest
//! grant there is: it sees and steers every session on every computer,
//! hidden ones included, with nothing redacted. So the approval of a
//! request to join must say that it is one (`join: true`); without that
//! nothing is approved, whoever calls this operation. `join: true` for a
//! request that is no join (a login) approves nothing either. The command
//! line says it with `--join`, or after a person at the terminal said yes.
//!
//! **An approval is for the request that was shown.** A preview gives the
//! request's `id`; the approval names it (`request`) and approves nothing
//! when the number stands for another request by then.
//!
//! **Names are unique among the connections**, because the history and the
//! runaway guard know a connection by its name. A key with a taken name is
//! refused; an approved login whose name is taken gets a number behind it
//! (`Chat App 2`), and the answer shows the name that was used.
//!
//! **There is no default level.** Approving a login and issuing a key need
//! `level` to be `view` or `full`; without it nothing is created.
//!
//! **A refusal names its reason.** Next to its English sentence, a refusal
//! a person can meet through the commands carries a [`Reason`] word
//! (`reason`) and the values its sentence names, so that the command line
//! can say it in the person's language. The sentence and the code stay
//! what they are.

use super::Remote;
use super::address::Addresses;
use super::approvals::{Approval, Ask, Denial, Granted, Look, Outcome, Waiting, digits, shown};
use super::limits::MAX_NAME_CHARS;
use super::page::clean_name;
use crate::channel::Op;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tenawa_core::{ErrorCode, Level, ToolError, ToolResult};
use tenawa_store::{Connection, ConnectionKind, NewConnection, Role, Settings, StoreError};
use tenawa_tools::rfc3339;

/// The operation that lists the waiting requests.
pub const OP_PENDING: &str = "pending";
/// The operation that approves a waiting request.
pub const OP_APPROVE: &str = "approve";
/// The operation that denies a waiting request.
pub const OP_DENY: &str = "deny";
/// The operation that issues a key.
pub const OP_KEY_NEW: &str = "key_new";
/// The operation that lists the connections.
pub const OP_CONNECTIONS: &str = "connections";
/// The operation that changes a connection's level.
pub const OP_CONNECTION_LEVEL: &str = "connection_level";
/// The operation that revokes a connection.
pub const OP_CONNECTION_REVOKE: &str = "connection_revoke";
/// The operation that says where the remote entrance is.
pub const OP_REMOTE: &str = "remote";

/// How long the answer to a new key waits for the entrance to listen.
const OPEN_WAIT: Duration = Duration::from_secs(3);

/// The field of a refusal that names its [`Reason`].
pub const REASON: &str = "reason";

/// Why an operation of this module refused, for the refusals a person can
/// meet through the commands. The word travels as the refusal's `reason`,
/// next to its English sentence and with the values that sentence names
/// (in parentheses below). The words never change; a command line that
/// does not know one says the refusal by its sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// This computer is joined to a main computer, where this is decided
    /// (`main_address`, when the settings have it).
    JoinedComputer,
    /// A confirmation number that is not six digits.
    BadNumber,
    /// No request waits under the number (`number`).
    NoRequest,
    /// A name with nothing in it that can be shown.
    EmptyName,
    /// A connection has the name already (`name`).
    NameTaken,
    /// No connection has the id (`id`).
    NoConnection,
    /// A joined computer has no level to change.
    MemberHasNoLevel,
    /// A computer of that name is joined already (`host`).
    HostJoined,
    /// The request is a request to join (`number`, of the computer `host`),
    /// and the approval did not say that it approves a join.
    JoinNotConfirmed,
    /// The approval said that it approves a join, and the request
    /// (`number`) is none: it is a login request.
    NotAJoin,
}

impl Reason {
    /// Every reason.
    pub const ALL: [Reason; 10] = [
        Reason::JoinedComputer,
        Reason::BadNumber,
        Reason::NoRequest,
        Reason::EmptyName,
        Reason::NameTaken,
        Reason::NoConnection,
        Reason::MemberHasNoLevel,
        Reason::HostJoined,
        Reason::JoinNotConfirmed,
        Reason::NotAJoin,
    ];

    /// The word on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::JoinedComputer => "joined_computer",
            Reason::BadNumber => "bad_number",
            Reason::NoRequest => "no_request",
            Reason::EmptyName => "empty_name",
            Reason::NameTaken => "name_taken",
            Reason::NoConnection => "no_connection",
            Reason::MemberHasNoLevel => "member_has_no_level",
            Reason::HostJoined => "host_joined",
            Reason::JoinNotConfirmed => "join_not_confirmed",
            Reason::NotAJoin => "not_a_join",
        }
    }

    /// The reason a refusal names, when it is one of these.
    pub fn of(error: &ToolError) -> Option<Reason> {
        let word = error.extra.get(REASON)?.as_str()?;
        Reason::ALL.into_iter().find(|reason| reason.as_str() == word)
    }

    /// `error`, naming this reason.
    fn on(self, error: ToolError) -> ToolError {
        error.with(REASON, self.as_str())
    }
}

/// The operations of this module, over the service's shared state.
pub fn ops(remote: &Arc<Remote>) -> Vec<Op> {
    let op = |name: &'static str, run: fn(&Remote, &Value) -> ToolResult| {
        let remote = remote.clone();
        Op::new(name, move |params| {
            let answer = run(&remote, &params);
            async move { answer }
        })
    };
    let issue_key = {
        let remote = remote.clone();
        Op::new(OP_KEY_NEW, move |params| {
            let remote = remote.clone();
            async move {
                let mut answer = key_new(&remote, &params)?;
                // A first key is something to serve: the entrance opens for
                // it, and the answer waits a moment for that, so that the
                // key works when the caller has it.
                remote.look_again();
                let listening = remote.listening_within(OPEN_WAIT).await;
                answer["address"] = address_json(&remote, listening);
                Ok(answer)
            }
        })
    };
    vec![
        op(OP_PENDING, |remote, _| pending(remote)),
        op(OP_APPROVE, approve),
        op(OP_DENY, deny),
        issue_key,
        op(OP_CONNECTIONS, |remote, _| connections(remote)),
        op(OP_CONNECTION_LEVEL, connection_level),
        op(OP_CONNECTION_REVOKE, connection_revoke),
        op(OP_REMOTE, |remote, _| where_it_is(remote)),
    ]
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidInput, message)
}

/// The settings of a main computer. A joined computer is refused: outside
/// access is decided on the main computer only.
fn main_only(remote: &Remote) -> ToolResult<Settings> {
    let settings = remote.settings()?;
    if settings.role == Some(Role::Member) {
        // (Only an address `tenawa join` takes is named: another can only be
        // there through a hand-edited file, and may carry a secret.)
        let shown = settings.main_address.as_deref().and_then(crate::cli::status::shown_main_address);
        let main = shown.map(|address| format!(" ({address})")).unwrap_or_default();
        let refused = Reason::JoinedComputer.on(ToolError::new(
            ErrorCode::Unsupported,
            format!(
                "This computer is joined to a main computer{main}. Approving requests, issuing keys and managing connections are done on the main computer only: run this there."
            ),
        ));
        return Err(match shown {
            Some(address) => refused.with("main_address", address),
            None => refused,
        });
    }
    Ok(settings)
}

/// The text a request gives for `key`.
fn text<'a>(params: &'a Value, key: &str) -> ToolResult<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| invalid(format!("`{key}` is required.")))
}

/// The confirmation number a request gives.
fn number(params: &Value) -> ToolResult<String> {
    let typed = text(params, "number")?;
    digits(typed)
        .ok_or_else(|| Reason::BadNumber.on(invalid("A confirmation number has six digits, like 123-456.")))
}

/// The level a request chooses. There is no default: `None` only when the
/// request names none at all.
fn level(params: &Value) -> ToolResult<Option<Level>> {
    match params.get("level") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(word)) => match Level::parse(word) {
            Some(level) => Ok(Some(level)),
            None => Err(invalid("The level is `view` or `full`.")),
        },
        Some(_) => Err(invalid("The level is `view` or `full`.")),
    }
}

/// Whether an approval says that what it approves is a request to join
/// (`join: true`). Left out, it does not.
fn says_join(params: &Value) -> ToolResult<bool> {
    match params.get("join") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(join)) => Ok(*join),
        Some(_) => Err(invalid("`join` is `true` or left out.")),
    }
}

/// What approving the request to join of the computer `host` grants, in one
/// sentence: said before a person approves one, and when an approval did
/// not say that it is one.
pub fn join_grants(host: &str) -> String {
    format!(
        "Once it has joined, the computer \"{host}\" sees and steers every session on every computer of yours, hidden ones included, with nothing redacted."
    )
}

/// A name a person gave, cleaned. `None` when the request gives none.
fn given_name(params: &Value) -> ToolResult<Option<String>> {
    match params.get("name") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(name)) => clean_name(name)
            .map(Some)
            .ok_or_else(|| Reason::EmptyName.on(invalid("The name has nothing in it that can be shown."))),
        Some(_) => Err(invalid("The name must be text.")),
    }
}

/// The names the connections have.
fn names(remote: &Remote) -> Result<Vec<String>, StoreError> {
    Ok(remote.store().connections()?.into_iter().map(|connection| connection.name).collect())
}

/// `wanted` when no connection has that name; else `wanted` with the
/// first number behind it that makes it a name of its own (`Chat App 2`).
/// The name stays within what a name may be long.
pub fn free_name(taken: &[String], wanted: &str) -> String {
    if !taken.iter().any(|name| name == wanted) {
        return wanted.to_string();
    }
    (2u32..)
        .map(|number| {
            let suffix = format!(" {number}");
            let room = MAX_NAME_CHARS.saturating_sub(suffix.chars().count());
            let stem: String = wanted.chars().take(room).collect();
            format!("{}{suffix}", stem.trim_end())
        })
        .find(|name| !taken.contains(name))
        .unwrap_or_else(|| wanted.to_string())
}

fn connection_json(connection: &Connection) -> Value {
    serde_json::to_value(connection).unwrap_or(Value::Null)
}

/// One request as the commands show it. A login names its `app`, where it
/// returns to and what it asked for; a request to join names the `host`
/// the computer wants to be known by.
fn request_json(number: &str, ask: &Ask, waiting: Option<&Waiting>) -> Value {
    let (login, join) = match ask {
        Ask::Login(login) => (Some(login), None),
        Ask::Join(join) => (None, Some(join)),
    };
    json!({
        "id": waiting.map(|waiting| waiting.id.as_str()),
        "number": shown(number),
        "kind": ask.kind(),
        "needs_level": ask.needs_level(),
        "app": login.map(|login| login.app.as_str()),
        "return_to": login.map(|login| login.return_to.as_str()),
        "asked_for": login.map(|login| login.asked_for.as_str()),
        "host": join.map(|join| join.host.as_str()),
        "created_at": waiting.map(|waiting| rfc3339(waiting.created_at)),
        "expires_at": waiting.map(|waiting| rfc3339(waiting.expires_at)),
    })
}

fn already_handled(number: &str, outcome: Outcome) -> Value {
    json!({"status": "already_handled", "number": shown(number), "outcome": outcome.as_str()})
}

fn no_such_request(number: &str) -> ToolError {
    let number = shown(number);
    Reason::NoRequest
        .on(ToolError::new(
            ErrorCode::NotFound,
            format!(
                "No request waits under the number {number}; it may have run out (`tenawa pending` shows the waiting ones)."
            ),
        ))
        .with("number", number)
}

/// `pending`: the requests that wait for a person.
pub fn pending(remote: &Remote) -> ToolResult {
    main_only(remote)?;
    let requests: Vec<Value> = remote
        .approvals()
        .waiting(remote.now())
        .iter()
        .map(|waiting| request_json(&waiting.number, &waiting.ask, Some(waiting)))
        .collect();
    Ok(json!({"requests": requests}))
}

/// `approve`: make what a waiting request asks for. For a login that is
/// the connection, at the level the caller chose. For a request to join it
/// is the joined computer, and only when the caller said that it approves
/// a join.
pub fn approve(remote: &Remote, params: &Value) -> ToolResult {
    main_only(remote)?;
    let number = number(params)?;
    let (level, name, join) = (level(params)?, given_name(params)?, says_join(params)?);
    let now = remote.now();
    let waiting = match remote.approvals().look(&number, now) {
        Look::Waiting(waiting) => waiting,
        Look::Handled(outcome) => return Ok(already_handled(&number, outcome)),
        Look::Unknown => return Err(no_such_request(&number)),
    };
    if params.get("preview").and_then(Value::as_bool) == Some(true) {
        return Ok(
            json!({"status": "waiting", "request": request_json(&number, &waiting.ask, Some(&waiting))}),
        );
    }
    // The approval names the request the caller was shown. Without that,
    // a number that was given again in the meantime would approve a
    // request nobody looked at.
    let seen = text(params, "request").map_err(|_| {
        invalid("Name the request you were shown: `request` is the `id` of the preview (`preview: true`).")
    })?;
    // No connection without a chosen level, and none by default: a login
    // is made with the level the caller chose, or not at all. A computer
    // that joins has no level, and none can be given to it. And a join is
    // made only by an approval that says it approves a join: nobody joins
    // a computer by approving "a request".
    let mut join_key = None;
    let approval = remote.approvals().approve(&number, seen, now, |ask| match (ask, level) {
        (Ask::Login(_), _) if join => Err(NotMade::NotAJoin),
        (Ask::Login(login), Some(level)) => {
            let wanted = name.clone().unwrap_or_else(|| login.app.clone());
            let _naming = remote.naming();
            let taken = names(remote).map_err(NotMade::Store)?;
            let name = free_name(&taken, &wanted);
            remote
                .store()
                .create_connection(NewConnection::Login { name, level }, now)
                .map(|(connection, _)| connection)
                .map_err(NotMade::Store)
        }
        (Ask::Login(_), None) => Err(NotMade::NoLevel),
        (Ask::Join(_), Some(_)) => Err(NotMade::LevelForMember),
        (Ask::Join(asked), None) if !join => Err(NotMade::JoinNotConfirmed { host: asked.host.clone() }),
        (Ask::Join(join), None) => {
            let _naming = remote.naming();
            // The name may have been taken since the request was opened:
            // the store refuses a second computer of one name.
            let new = NewConnection::Member { host: join.host.clone() };
            let (connection, key) =
                remote.store().create_connection(new, now).map_err(|error| match error {
                    StoreError::HostTaken { host } => {
                        let refused = invalid(format!(
                            "A computer named \"{host}\" is joined already; nothing was approved."
                        ));
                        NotMade::Refused(Reason::HostJoined.on(refused).with("host", host))
                    }
                    other => NotMade::Store(other),
                })?;
            join_key = Some(key);
            Ok(connection)
        }
    });
    // The key goes to the computer that asked, once, and is kept nowhere.
    if let (Some(key), Ok(Approval::Approved(_))) = (join_key, &approval) {
        remote.approvals().keep_join_key(&waiting.id, key);
    }
    match approval {
        Ok(Approval::Approved(granted)) => {
            let Granted { ask, connection } = *granted;
            remote.say(&format!(
                "{} request {} approved: connection {} `{}` ({})",
                ask.kind(),
                shown(&number),
                connection.id,
                connection.name,
                connection.level.map_or("no level", Level::as_str)
            ));
            Ok(json!({
                "status": "approved",
                "request": request_json(&number, &ask, Some(&waiting)),
                "connection": connection_json(&connection),
            }))
        }
        Ok(Approval::AlreadyHandled(outcome)) => Ok(already_handled(&number, outcome)),
        Ok(Approval::Changed) => Ok(json!({"status": "changed", "number": shown(&number)})),
        Ok(Approval::Unknown) => Err(no_such_request(&number)),
        Err(NotMade::NoLevel) => Err(invalid(
            "Choose the level of this connection: `view` (read only) or `full` (everything). There is no default.",
        )),
        Err(NotMade::LevelForMember) => {
            Err(invalid("A computer that joins has no level: approve it without `level`."))
        }
        Err(NotMade::JoinNotConfirmed { host }) => {
            let number = shown(&number);
            let refused = invalid(format!(
                "Request {number} is a request to join, and nothing was approved. {} To approve it, say that it is a join: `tenawa approve {number} --join`.",
                join_grants(&host)
            ));
            Err(Reason::JoinNotConfirmed.on(refused).with("number", number).with("host", host))
        }
        Err(NotMade::NotAJoin) => {
            let number = shown(&number);
            let refused = invalid(format!(
                "Request {number} is a login request (an app asks to become a connection), not a request to join, and nothing was approved. Approve a login with its level: `tenawa approve {number} --level view|full`."
            ));
            Err(Reason::NotAJoin.on(refused).with("number", number))
        }
        Err(NotMade::Refused(error)) => Err(error),
        Err(NotMade::Store(error)) => Err(remote.store_failure(&error)),
    }
}

/// Why an approval made nothing.
enum NotMade {
    /// A login without a chosen level: there is no such connection.
    NoLevel,
    /// A level for a computer that joins: it has none.
    LevelForMember,
    /// A request to join (of the computer `host`), and the approval did
    /// not say that it approves a join.
    JoinNotConfirmed {
        host: String,
    },
    /// An approval of a join for a request that is none.
    NotAJoin,
    /// What was asked cannot be granted (the computer's name is taken).
    Refused(ToolError),
    Store(StoreError),
}

/// `deny`: refuse a waiting request.
pub fn deny(remote: &Remote, params: &Value) -> ToolResult {
    main_only(remote)?;
    let number = number(params)?;
    match remote.approvals().deny(&number, remote.now()) {
        Denial::Denied(ask) => {
            remote.say(&format!("{} request {} denied", ask.kind(), shown(&number)));
            Ok(json!({"status": "denied", "request": request_json(&number, &ask, None)}))
        }
        Denial::AlreadyHandled(outcome) => Ok(already_handled(&number, outcome)),
        Denial::Unknown => Err(no_such_request(&number)),
    }
}

/// `key_new`: a `key` connection for an agent or an automation. The key is
/// in this answer and nowhere else, ever.
pub fn key_new(remote: &Remote, params: &Value) -> ToolResult {
    main_only(remote)?;
    let name = given_name(params)?.ok_or_else(|| invalid("`name` is required."))?;
    let level = level(params)?.ok_or_else(|| {
        invalid(
            "Choose the level of this key: `view` (read only) or `full` (everything). There is no default.",
        )
    })?;
    let _naming = remote.naming();
    if names(remote).map_err(|error| remote.store_failure(&error))?.contains(&name) {
        let refused = invalid(format!(
            "A connection named `{name}` exists already; choose another name (`tenawa connections` lists them)."
        ));
        return Err(Reason::NameTaken.on(refused).with("name", name));
    }
    let (connection, key) = remote
        .store()
        .create_connection(NewConnection::Key { name, level }, remote.now())
        .map_err(|error| remote.store_failure(&error))?;
    remote.say(&format!(
        "key issued: connection {} `{}` ({})",
        connection.id,
        connection.name,
        level.as_str()
    ));
    Ok(json!({"connection": connection_json(&connection), "key": key.expose()}))
}

/// `connections`: every connection, oldest first.
pub fn connections(remote: &Remote) -> ToolResult {
    main_only(remote)?;
    let connections = remote.store().connections().map_err(|error| remote.store_failure(&error))?;
    Ok(json!({"connections": connections.iter().map(connection_json).collect::<Vec<_>>()}))
}

fn no_such_connection(id: &str) -> ToolError {
    let shown: String = id.chars().take(64).collect();
    Reason::NoConnection
        .on(ToolError::new(
            ErrorCode::NotFound,
            format!("There is no connection with the id `{shown}` (`tenawa connections` lists them)."),
        ))
        .with("id", shown)
}

/// `connection_level`: change what a connection may do. It holds from the
/// connection's next request on.
pub fn connection_level(remote: &Remote, params: &Value) -> ToolResult {
    main_only(remote)?;
    let id = text(params, "id")?;
    let level = level(params)?.ok_or_else(|| invalid("The level is `view` or `full`."))?;
    match remote.store().set_connection_level(id, level) {
        Ok(Some(connection)) => {
            remote.say(&format!("connection {} is `{}` now", connection.id, level.as_str()));
            Ok(json!({"connection": connection_json(&connection)}))
        }
        Ok(None) => Err(no_such_connection(id)),
        Err(StoreError::MemberHasNoLevel) => Err(Reason::MemberHasNoLevel
            .on(invalid("A joined computer has no level: there is nothing to change."))),
        Err(error) => Err(remote.store_failure(&error)),
    }
}

/// `connection_revoke`: remove a connection. A call of it that is running
/// finishes and is recorded, but its answer is not given to the revoked
/// connection (`unauthorized`, `server::answer_while_admitted`); its next
/// request is refused. For a joined computer that
/// means: it is out of every list at once and gets no new call, and a
/// call that had already been handed to it is still answered.
pub fn connection_revoke(remote: &Remote, params: &Value) -> ToolResult {
    main_only(remote)?;
    let id = text(params, "id")?;
    let store = remote.store();
    let connection = store
        .connections()
        .map_err(|error| remote.store_failure(&error))?
        .into_iter()
        .find(|connection| connection.id == id);
    let revoked = store.revoke_connection(id).map_err(|error| remote.store_failure(&error))?;
    match (connection, revoked) {
        (Some(connection), true) => {
            // A joined computer is out from this moment, not from the
            // hub's next look: nothing more is handed to it.
            if let (ConnectionKind::Member, Some(hub)) = (connection.kind, remote.link()) {
                hub.removed(&connection.name);
            }
            // A join key that still waits to be collected opens nothing
            // any more: it is not handed out either.
            remote.approvals().connection_revoked(&connection.id, remote.now());
            // What it made as a file link is no longer served either.
            remote.connection_gone(&connection.id);
            remote.say(&format!("connection {} revoked", connection.id));
            Ok(json!({"revoked": true, "connection": connection_json(&connection)}))
        }
        _ => Err(no_such_connection(id)),
    }
}

/// The MCP address the entrance tells apps, when it listens on `bound`.
fn address_json(remote: &Remote, bound: Option<SocketAddr>) -> Value {
    match (bound, remote.settings()) {
        (Some(bound), Ok(settings)) => json!(Addresses::new(&settings, bound).mcp()),
        _ => Value::Null,
    }
}

/// `remote`: where the entrance listens, and the MCP address it tells apps.
pub fn where_it_is(remote: &Remote) -> ToolResult {
    let settings = remote.settings()?;
    let bound = remote.bound();
    let addresses = bound.map(|bound| Addresses::new(&settings, bound));
    Ok(json!({
        "listening": bound.map(|bound| bound.to_string()),
        "address": addresses.as_ref().map(Addresses::mcp),
        "outside": addresses.as_ref().is_some_and(Addresses::is_outside),
    }))
}
