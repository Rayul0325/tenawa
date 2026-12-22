//! What travels over the line between a joined computer and the main one.
//!
//! Every message is one JSON object. The joined computer always speaks
//! first ([`Up`]) and the main computer answers ([`Down`]); what the main
//! computer wants of a joined one ([`Order`]) travels as the answer to the
//! joined computer's standing question [`Up::Wait`], and its outcome comes
//! back as [`Up::Answer`].
//!
//! An answer is wrapped: `{"ok": true, "reply": <Down>}` or
//! `{"ok": false, "error": {"error": <code>, "message": <sentence>}}`.
//!
//! Nothing here knows how the bytes travel ([`crate::transport`]).
//!
//! Two things in these messages are secrets: the ticket of a request to
//! join (who holds it collects the join key) and the join key itself. Both
//! are [`Secret`]s in the messages, so that no `{:?}` of a message prints
//! them; on the line they are their text, as they must be ([`secret_text`]).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tenawa_alerts::{SessionFacts, Standing};
use tenawa_core::{CallerKind, ErrorCode, Level, ToolError, ToolResult};
use tenawa_session::{Audience, ExitedSession, HostSessions, SessionRow, SessionState, WaitKind};
use tenawa_store::Secret;
use tenawa_tools::Caller;

/// The longest message either side takes, in bytes.
pub const MAX_PACKET_BYTES: usize = 4 * 1024 * 1024;
/// The most sessions one picture may list.
pub const MAX_PICTURE_SESSIONS: usize = 2000;
/// The longest host name, in characters.
pub const MAX_HOST_CHARS: usize = 64;

/// What a joining or joined computer says to the main one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Up {
    /// "I would like to join under this name." Needs no key: it only opens
    /// a request a person at the main computer decides.
    JoinAsk { host: String },
    /// "Was my request decided?" Needs the ticket the request was given.
    JoinCollect {
        #[serde(with = "secret_text")]
        ticket: Secret,
    },
    /// The first message of a line: who else is there?
    Hello,
    /// "What do you want of me?" The main computer holds the question for a
    /// few seconds; that it keeps being asked is how it knows the joined
    /// computer is there.
    ///
    /// `can` says what else this computer can do than the orders every
    /// version knows: the words are [`FILES_WORD`] and nothing else so far.
    /// An older computer says nothing (the member is left out of the message
    /// then), which reads as "none of them".
    Wait {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        can: Vec<String>,
    },
    /// The outcome of an order.
    Answer { order: u64, answer: Outcome },
    /// "The body of the transfer `transfer` is closed on my side, and it holds
    /// `bytes` bytes": the end of an upload, said once. The answer
    /// ([`Down::Verdict`]) is whether it may be put under its name.
    Ended { transfer: String, bytes: u64 },
    /// Run a tool for one of this computer's inside callers: on the main
    /// computer (`host` left out) or on the computer `host`.
    Run { host: Option<String>, caller: WireCaller, tool: String, input: Value },
    /// The sessions of every other computer (or of `host`).
    Sessions { host: Option<String>, audience: WireAudience },
    /// The complete picture of this computer's sessions, for the alerts.
    /// `ended_shown`: the addresses of the sessions that ended without the
    /// hidden mark since the last picture got through. A session that is
    /// listed no more and is not named there may have ended hidden: the
    /// main computer drops what it still holds to be said about it.
    Picture {
        sessions: Vec<WireSession>,
        ended: Vec<WireEnded>,
        #[serde(default)]
        ended_shown: Vec<String>,
    },
    /// This computer cannot tell what its sessions do (its engine is down).
    Blind,
    /// Hide or show a session that lives on the computer `host`.
    Mark { host: String, id: String, hidden: bool },
    /// This computer leaves.
    Leave,
}

impl Up {
    /// The word of this message's kind, for a refusal.
    pub fn kind(&self) -> &'static str {
        match self {
            Up::JoinAsk { .. } => "join_ask",
            Up::JoinCollect { .. } => "join_collect",
            Up::Hello => "hello",
            Up::Wait { .. } => "wait",
            Up::Answer { .. } => "answer",
            Up::Ended { .. } => "ended",
            Up::Run { .. } => "run",
            Up::Sessions { .. } => "sessions",
            Up::Picture { .. } => "picture",
            Up::Blind => "blind",
            Up::Mark { .. } => "mark",
            Up::Leave => "leave",
        }
    }
}

/// What the main computer answers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Down {
    /// The request waits under this confirmation number.
    JoinWaits {
        number: String,
        #[serde(with = "secret_text")]
        ticket: Secret,
        expires_at: String,
    },
    /// Where a join request stands.
    Join(JoinAnswer),
    /// The answer to [`Up::Hello`] : the main computer's name and the names
    /// of the other joined computers.
    Welcome { main_host: String, hosts: Vec<String> },
    /// The answer to [`Up::Wait`]: what the main computer wants (often
    /// nothing), and the other computers' names as they are now.
    Orders { orders: Vec<OrderEnvelope>, main_host: String, hosts: Vec<String> },
    /// Taken note of.
    Done,
    /// The answer to [`Up::Ended`]: `put` is "put the file under its name";
    /// otherwise it is to be dropped.
    Verdict { put: bool },
    /// The outcome of [`Up::Run`] or [`Up::Mark`].
    Outcome { outcome: Outcome },
    /// The answer to [`Up::Sessions`].
    Sessions { computers: Vec<WireComputer> },
}

/// Where a join request stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum JoinAnswer {
    Waiting,
    /// Approved: the join key and the main computer's name. (Said again
    /// to the same ticket for the short time the key is kept.)
    Approved {
        #[serde(with = "secret_text")]
        key: Secret,
        main_host: String,
    },
    Denied,
    /// No request waits under this ticket (any more).
    Gone,
}

/// A secret as it travels in a message: its text. It is a [`Secret`] on
/// both sides of the line, and only here it is taken out of its wrapping.
mod secret_text {
    use serde::{Deserialize, Deserializer, Serializer};
    use tenawa_store::Secret;

    pub(super) fn serialize<S: Serializer>(secret: &Secret, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(secret.expose())
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Secret, D::Error> {
        String::deserialize(deserializer).map(Secret::new)
    }
}

/// One thing the main computer wants of a joined one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Order {
    /// Your sessions, as `audience` may know them.
    Sessions { audience: WireAudience },
    /// The ids of your hidden sessions, and your sessions that ended
    /// hidden with the moment each ended and your clock's time now. (A
    /// joined computer that runs an older tenawa answers with the ids
    /// alone.)
    Hidden {
        /// How many days the asking (main) computer keeps its alert ledger
        /// or its call history, whichever it keeps longer: what your
        /// entries about sessions that ended hidden keep out of sight is
        /// in those files, so keep the entries at least as long. (A main
        /// computer that runs an older tenawa says nothing; a joined one
        /// that does ignores it and keeps its entries by its own settings.)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keeps_days: Option<u32>,
    },
    /// Run this tool call through your dispatcher, as this caller.
    Run { caller: WireCaller, tool: String, input: Value },
    /// Type an alert into your session `session`.
    Type { session: String, text: String },
    /// Hide or show your session `id`.
    Mark { id: String, hidden: bool },
    /// Look at the file `path` below the start folder of your session
    /// `session`, as `caller` may. The answer is [`Looked`]. Only ever handed
    /// to a computer that said [`FILES_WORD`].
    FileLook { caller: WireCaller, session: String, path: String },
    /// Where a file may be put for your session `session`, as `caller` may.
    /// The answer is [`Landed`]. Only ever handed to a computer that said
    /// [`FILES_WORD`].
    FileLanding { caller: WireCaller, session: String },
    /// Open the file that [`Order::FileLook`] described (`name`, `size`,
    /// `mark` are its answer) and send it as the stream of the transfer
    /// `transfer`, within `left_ms`. `age_s` is how old the address is that
    /// the transfer was made for. The answer is "opened". Only ever handed to
    /// a computer that said [`FILES_WORD`].
    FileSend {
        transfer: String,
        session: String,
        name: String,
        size: u64,
        mark: Value,
        age_s: u64,
        left_ms: u64,
    },
    /// Take the stream of the transfer `transfer` into the folder
    /// [`Order::FileLanding`] named (`folder`, `mark`: its answer), within
    /// `left_ms`, and put it under `name` when the main computer says so
    /// ([`Down::Verdict`]). `declared` is the length the sender promised, when
    /// it promised one. The answer is [`Saved`], and it comes when the
    /// transfer is over. Only ever handed to a computer that said
    /// [`FILES_WORD`].
    FileTake {
        transfer: String,
        session: String,
        folder: String,
        mark: Value,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        declared: Option<u64>,
        age_s: u64,
        left_ms: u64,
    },
}

impl Order {
    /// Whether this is one of the four orders about files: the ones that are
    /// handed only to a computer that said [`FILES_WORD`] (one that runs an
    /// earlier version cannot read an answer that holds an order it does not
    /// know, and its line goes down with every other order handed out in the
    /// same answer).
    pub fn is_file(&self) -> bool {
        matches!(
            self,
            Order::FileLook { .. }
                | Order::FileLanding { .. }
                | Order::FileSend { .. }
                | Order::FileTake { .. }
        )
    }
}

/// The word a joined computer says in [`Up::Wait`] when it knows the four file
/// orders, the stream of a transfer and [`Up::Ended`]. A later shape of any of
/// them is another word.
pub const FILES_WORD: &str = "files1";

/// What a joined computer answers to [`Order::FileLook`]: the file's name and
/// size, and a mark that only that computer reads (the main computer hands it
/// back in [`Order::FileSend`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Looked {
    pub name: String,
    pub size: u64,
    pub mark: Value,
}

/// What a joined computer answers to [`Order::FileLanding`]: the folder as
/// text for the tool's answer, and a mark that only that computer reads (the
/// main computer hands it back in [`Order::FileTake`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Landed {
    pub folder: String,
    pub mark: Value,
}

/// What a joined computer answers to [`Order::FileTake`] when the transfer is
/// over: the name the file was put under, where, and how many bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub name: String,
    pub path: String,
    pub bytes: u64,
}

/// An order and the number its answer names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderEnvelope {
    pub id: u64,
    pub order: Order,
}

/// A result as it travels: the value, or the error object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok(Value),
    Error(Value),
}

impl Outcome {
    /// The result back as it was. An error object nobody can read is
    /// `internal`.
    pub fn into_result(self) -> ToolResult {
        match self {
            Outcome::Ok(value) => Ok(value),
            Outcome::Error(error) => Err(ToolError::from_json(&error).unwrap_or_else(|| {
                ToolError::new(
                    ErrorCode::Internal,
                    "Another computer answered with an error nobody can read.",
                )
            })),
        }
    }
}

impl From<ToolResult> for Outcome {
    fn from(result: ToolResult) -> Outcome {
        match result {
            Ok(value) => Outcome::Ok(value),
            Err(error) => Outcome::Error(error.to_json()),
        }
    }
}

/// Whose eyes session rows are built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireAudience {
    Inside,
    Outside,
}

impl From<Audience> for WireAudience {
    fn from(audience: Audience) -> WireAudience {
        match audience {
            Audience::Inside => WireAudience::Inside,
            Audience::Outside => WireAudience::Outside,
        }
    }
}

impl From<WireAudience> for Audience {
    fn from(audience: WireAudience) -> Audience {
        match audience {
            WireAudience::Inside => Audience::Inside,
            WireAudience::Outside => Audience::Outside,
        }
    }
}

/// Who makes a call, as it crosses to another computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireCaller {
    pub kind: CallerKind,
    /// The name for the history: a connection's name, or `<host>:cli` /
    /// `<host>:stdio` for an inside caller of the computer `host`.
    pub name: String,
    pub level: Option<Level>,
}

impl WireCaller {
    /// `caller` as another computer is told about it by the computer
    /// `host`: an inside caller of this computer becomes `<host>:cli` (or
    /// `:stdio`); everybody else keeps name, kind and level.
    pub fn leaving(host: &str, caller: &Caller) -> WireCaller {
        let own_inside = caller.is_inside() && !caller.name().contains(':');
        let name =
            if own_inside { format!("{host}:{}", caller.kind().as_str()) } else { caller.name().to_string() };
        WireCaller { kind: caller.kind(), name, level: caller.level() }
    }

    /// The caller this stands for; `None` when the parts do not fit: a
    /// connection without a level, an inside caller with one, or an inside
    /// caller that does not say which computer it is of (it would pass for
    /// this computer's own command line).
    pub fn arriving(&self) -> Option<Caller> {
        if self.kind.is_inside() && !self.name.contains(':') {
            return None;
        }
        Caller::from_parts(self.kind, self.name.clone(), self.level)
    }
}

/// How a session stands to the watch rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireStanding {
    Unwatched,
    Quiet,
    Unlisted,
    Watched,
}

/// What the alerts need to know about a running session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireFacts {
    pub name: Option<String>,
    pub title: String,
    pub state: SessionState,
    pub wait_kind: Option<WaitKind>,
    pub msg: String,
    pub turn: u64,
    pub standing: WireStanding,
    pub muted: bool,
    /// The `blocked` was told by the session's screen, not reported by the
    /// agent: such a wait is no proof that the session was busy. Left out
    /// of the message when not set, so that a computer that does not set it
    /// says what every version said; an older computer reads the message
    /// without it and drops it (it knows no such field).
    #[serde(default, skip_serializing_if = "is_unset")]
    pub told_by_screen: bool,
}

fn is_unset(flag: &bool) -> bool {
    !*flag
}

impl From<&SessionFacts> for WireFacts {
    fn from(facts: &SessionFacts) -> WireFacts {
        WireFacts {
            name: facts.name.clone(),
            title: facts.title.clone(),
            state: facts.state.clone(),
            wait_kind: facts.wait_kind,
            msg: facts.msg.clone(),
            turn: facts.turn,
            standing: match facts.standing {
                Standing::Unwatched => WireStanding::Unwatched,
                Standing::Quiet => WireStanding::Quiet,
                Standing::Unlisted => WireStanding::Unlisted,
                Standing::Watched => WireStanding::Watched,
            },
            muted: facts.muted,
            told_by_screen: facts.told_by_screen,
        }
    }
}

impl From<WireFacts> for SessionFacts {
    fn from(facts: WireFacts) -> SessionFacts {
        SessionFacts {
            name: facts.name,
            title: facts.title,
            state: facts.state,
            wait_kind: facts.wait_kind,
            msg: facts.msg,
            turn: facts.turn,
            standing: match facts.standing {
                WireStanding::Unwatched => Standing::Unwatched,
                WireStanding::Quiet => Standing::Quiet,
                WireStanding::Unlisted => Standing::Unlisted,
                WireStanding::Watched => Standing::Watched,
            },
            muted: facts.muted,
            told_by_screen: facts.told_by_screen,
        }
    }
}

/// One running session in a picture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSession {
    pub id: String,
    pub facts: WireFacts,
    /// What it was before it fell silent, when nobody could be told then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<WireFacts>,
}

/// A session that was busy and has ended since the last picture got through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireEnded {
    pub id: String,
    pub was: WireFacts,
}

/// One computer's sessions as they travel: the rows with bare ids, as that
/// computer names its own sessions.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WireSessions {
    pub rows: Vec<SessionRow>,
    pub exited: Vec<ExitedSession>,
}

impl From<HostSessions> for WireSessions {
    fn from(sessions: HostSessions) -> WireSessions {
        WireSessions { rows: sessions.rows, exited: sessions.exited }
    }
}

/// One computer in the answer to [`Up::Sessions`]: its sessions, or why
/// they could not be had.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireComputer {
    pub host: String,
    pub sessions: Result<WireSessions, Value>,
}

/// The wrapped answer for a reply.
pub fn accepted(reply: &Down) -> Value {
    json!({"ok": true, "reply": reply})
}

/// The wrapped answer for a refusal.
pub fn refused(error: &ToolError) -> Value {
    json!({"ok": false, "error": error.to_json()})
}

/// Read a wrapped answer back. One nobody can read is `internal`.
pub fn unwrap_answer(answer: &Value) -> Result<Down, ToolError> {
    let unreadable =
        || ToolError::new(ErrorCode::Internal, "The main computer answered with something nobody can read.");
    match answer.get("ok").and_then(Value::as_bool) {
        Some(true) => {
            let reply = answer.get("reply").cloned().ok_or_else(unreadable)?;
            serde_json::from_value(reply).map_err(|_| unreadable())
        }
        Some(false) => Err(answer.get("error").and_then(ToolError::from_json).unwrap_or_else(unreadable)),
        None => Err(unreadable()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inside_caller_leaves_under_its_computers_name_and_everybody_else_as_they_are() {
        let cli = WireCaller::leaving("studio", &Caller::cli());
        assert_eq!((cli.kind, cli.name.as_str(), cli.level), (CallerKind::Cli, "studio:cli", None));
        assert_eq!(WireCaller::leaving("studio", &Caller::stdio()).name, "studio:stdio");
        // One that already came from another computer keeps that name.
        let far = WireCaller::leaving("studio", &Caller::joined_cli("mb"));
        assert_eq!(far.name, "mb:cli");
        // A connection stays the connection it is, level and all.
        let bot = WireCaller::leaving("studio", &Caller::connection("bot", Level::View));
        assert_eq!(
            (bot.kind, bot.name.as_str(), bot.level),
            (CallerKind::Connection, "bot", Some(Level::View))
        );
        assert_eq!(bot.arriving(), Some(Caller::connection("bot", Level::View)));
        assert_eq!(cli.arriving(), Some(Caller::joined_cli("studio")));
    }

    #[test]
    fn a_caller_whose_parts_do_not_fit_is_nobody() {
        let no_level = WireCaller { kind: CallerKind::Connection, name: "bot".into(), level: None };
        assert_eq!(no_level.arriving(), None, "a connection always has a level");
        let inside_with =
            WireCaller { kind: CallerKind::Cli, name: "mb:cli".into(), level: Some(Level::Full) };
        assert_eq!(inside_with.arriving(), None);
        // An inside caller of no named computer would pass for the local command line.
        for local in ["cli", "stdio"] {
            let bare = WireCaller { kind: CallerKind::Cli, name: local.into(), level: None };
            assert_eq!(bare.arriving(), None, "{local}");
        }
    }

    /// The ticket of a request to join and the join key travel as their
    /// text and are printed by nothing: not by the message that carries
    /// them, and not by anything that holds such a message.
    #[test]
    fn the_join_ticket_and_the_join_key_cross_the_line_and_are_never_printed() {
        let (ticket, key) = ("tk_3f9a1c77e2", "tnw_5b1d9e0c4a7f");
        let collect = Up::JoinCollect { ticket: Secret::new(ticket) };
        let waits = Down::JoinWaits {
            number: "123-456".to_string(),
            ticket: Secret::new(ticket),
            expires_at: "2026-03-01T10:10:00Z".to_string(),
        };
        let approved = JoinAnswer::Approved { key: Secret::new(key), main_host: "studio".to_string() };
        let answered = Down::Join(approved.clone());

        // On the line: the text, under the names the other side reads.
        assert_eq!(
            serde_json::to_value(&collect).unwrap(),
            json!({"kind": "join_collect", "ticket": ticket})
        );
        assert_eq!(
            serde_json::to_value(&waits).unwrap(),
            json!({"kind": "join_waits", "number": "123-456", "ticket": ticket,
                "expires_at": "2026-03-01T10:10:00Z"})
        );
        assert_eq!(
            serde_json::to_value(&answered).unwrap(),
            json!({"kind": "join", "state": "approved", "key": key, "main_host": "studio"})
        );
        // Read back, they are what was sent.
        let read: Up = serde_json::from_value(json!({"kind": "join_collect", "ticket": ticket})).unwrap();
        assert_eq!(read, collect);
        let read: Down = serde_json::from_value(serde_json::to_value(&waits).unwrap()).unwrap();
        assert_eq!(read, waits);
        let read: Down = serde_json::from_value(serde_json::to_value(&answered).unwrap()).unwrap();
        assert_eq!(read, answered);

        // Printed for a log or a failed assertion, none of them shows a secret.
        let printed = format!(
            "{collect:?} {waits:?} {approved:?} {answered:?} {:#?}",
            vec![waits.clone(), answered.clone()]
        );
        assert!(!printed.contains(ticket) && !printed.contains(key), "{printed}");
        assert!(!printed.contains("3f9a1c77e2") && !printed.contains("5b1d9e0c4a7f"), "{printed}");
        // What is no secret is still there to read.
        assert!(printed.contains("123-456") && printed.contains("studio"), "{printed}");
    }

    #[test]
    fn results_and_answers_survive_the_trip() {
        let failed: ToolResult =
            Err(ToolError::new(ErrorCode::NotFound, "Nothing.").with("candidates", json!([])));
        let back = Outcome::from(failed.clone()).into_result();
        assert_eq!(back, failed);
        assert_eq!(Outcome::from(Ok(json!({"a": 1}))).into_result(), Ok(json!({"a": 1})));
        assert_eq!(Outcome::Error(json!("?")).into_result().unwrap_err().code, ErrorCode::Internal);

        let reply = Down::Welcome { main_host: "studio".into(), hosts: vec!["air".into()] };
        assert_eq!(unwrap_answer(&accepted(&reply)), Ok(reply));
        let refusal = ToolError::new(ErrorCode::Unauthorized, "No.");
        assert_eq!(unwrap_answer(&refused(&refusal)), Err(refusal));
        for unreadable in
            [json!({}), json!({"ok": true}), json!({"ok": true, "reply": {"kind": "?"}}), json!(7)]
        {
            assert_eq!(unwrap_answer(&unreadable).unwrap_err().code, ErrorCode::Internal, "{unreadable}");
        }
    }

    #[test]
    fn messages_are_tagged_objects() {
        let up = serde_json::to_value(Up::Mark { host: "mb".into(), id: "t1".into(), hidden: true }).unwrap();
        assert_eq!(up, json!({"kind": "mark", "host": "mb", "id": "t1", "hidden": true}));
        assert_eq!(serde_json::to_value(Up::Wait { can: Vec::new() }).unwrap(), json!({"kind": "wait"}));
        let order: Order =
            serde_json::from_value(json!({"kind": "type", "session": "t1", "text": "x"})).unwrap();
        assert_eq!(order, Order::Type { session: "t1".into(), text: "x".into() });
        assert!(serde_json::from_value::<Up>(json!({"kind": "shell", "run": "rm"})).is_err());
        // The question about the hidden sessions, with and without the
        // time the asking computer keeps its files.
        let hidden = serde_json::to_value(Order::Hidden { keeps_days: Some(90) }).unwrap();
        assert_eq!(hidden, json!({"kind": "hidden", "keeps_days": 90}));
        assert_eq!(
            serde_json::to_value(Order::Hidden { keeps_days: None }).unwrap(),
            json!({"kind": "hidden"})
        );
        // A main computer with an older tenawa asks without it.
        let asked: Order = serde_json::from_value(json!({"kind": "hidden"})).unwrap();
        assert_eq!(asked, Order::Hidden { keeps_days: None });
        // A joined computer with an older tenawa knows the question as a
        // bare word, and still reads the one that says more.
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        enum Before {
            Hidden,
        }
        assert_eq!(serde_json::from_value::<Before>(hidden).unwrap(), Before::Hidden);
        // A picture that vouches for no end is still a picture.
        let picture: Up =
            serde_json::from_value(json!({"kind": "picture", "sessions": [], "ended": []})).unwrap();
        assert_eq!(picture, Up::Picture { sessions: vec![], ended: vec![], ended_shown: vec![] });
    }

    /// The shapes of the earlier version, frozen here: the parts of the
    /// messages as they were before a joined computer said what it can.
    mod earlier {
        use super::*;

        /// What the earlier main computer reads of a joined computer.
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        pub enum Up {
            Hello,
            Wait,
            Answer { order: u64, answer: Outcome },
        }

        /// What the earlier joined computer reads as an order.
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        pub enum Order {
            Sessions {
                audience: WireAudience,
            },
            Hidden {
                #[serde(default)]
                keeps_days: Option<u32>,
            },
            Run {
                caller: WireCaller,
                tool: String,
                input: Value,
            },
            Type {
                session: String,
                text: String,
            },
            Mark {
                id: String,
                hidden: bool,
            },
        }

        #[derive(Debug, PartialEq, Deserialize)]
        pub struct Envelope {
            pub id: u64,
            pub order: Order,
        }

        /// What the earlier main computer reads of one session in a picture
        /// (the version of the facts before a wait could be told by the
        /// screen): every field it knows, and nothing that is not there.
        #[derive(Debug, PartialEq, Deserialize)]
        pub struct Facts {
            pub name: Option<String>,
            pub title: String,
            pub state: SessionState,
            pub wait_kind: Option<WaitKind>,
            pub msg: String,
            pub turn: u64,
            pub standing: WireStanding,
            pub muted: bool,
        }

        #[derive(Debug, PartialEq, Deserialize)]
        pub struct Session {
            pub id: String,
            pub facts: Facts,
            #[serde(default)]
            pub was: Option<Facts>,
        }

        /// What the earlier joined computer reads of the main computer.
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        pub enum Down {
            Welcome { main_host: String, hosts: Vec<String> },
            Orders { orders: Vec<Envelope>, main_host: String, hosts: Vec<String> },
            Done,
        }
    }

    /// A wait that only the screen told is said with one more field, left
    /// out when it is not set: the message of every other session is the
    /// message of every earlier version, byte for byte, and an earlier main
    /// computer reads the one that says more and drops what it does not know.
    #[test]
    fn a_wait_told_by_the_screen_is_one_optional_field_that_an_earlier_reader_drops() {
        let facts = |told: bool| SessionFacts {
            name: Some("api".to_string()),
            title: "codex".to_string(),
            state: SessionState::Blocked,
            wait_kind: Some(WaitKind::Permission),
            msg: String::new(),
            turn: 3,
            standing: Standing::Watched,
            muted: false,
            told_by_screen: told,
        };
        let frozen = json!({
            "name": "api", "title": "codex", "state": "blocked", "wait_kind": "permission",
            "msg": "", "turn": 3, "standing": "watched", "muted": false
        });
        // Not set: the message is the earlier one, byte for byte.
        let plain = serde_json::to_value(WireFacts::from(&facts(false))).unwrap();
        assert_eq!(plain, frozen);
        // Set: one field more, which the earlier reader reads past.
        let told = serde_json::to_value(WireFacts::from(&facts(true))).unwrap();
        let mut more = frozen.clone();
        more["told_by_screen"] = json!(true);
        assert_eq!(told, more);
        let before: earlier::Facts = serde_json::from_value(told.clone()).unwrap();
        assert_eq!(before, serde_json::from_value::<earlier::Facts>(frozen.clone()).unwrap());
        assert_eq!((before.state, before.wait_kind), (SessionState::Blocked, Some(WaitKind::Permission)));
        // Inside a picture, as it travels.
        let picture = Up::Picture {
            sessions: vec![WireSession { id: "t1".into(), facts: WireFacts::from(&facts(true)), was: None }],
            ended: vec![],
            ended_shown: vec![],
        };
        let said = serde_json::to_value(&picture).unwrap();
        let sessions: Vec<earlier::Session> = serde_json::from_value(said["sessions"].clone()).unwrap();
        assert_eq!(sessions[0].id, "t1");
        assert_eq!(serde_json::from_value::<Up>(said).unwrap(), picture);
        // An earlier joined computer says it without: it is not told by the screen.
        let from_before: WireFacts = serde_json::from_value(frozen).unwrap();
        assert!(!from_before.told_by_screen);
        assert!(!SessionFacts::from(from_before).told_by_screen);
        // And the mark is the same on both ends of the line.
        assert!(SessionFacts::from(serde_json::from_value::<WireFacts>(told).unwrap()).told_by_screen);
    }

    #[test]
    fn what_a_joined_computer_can_do_is_said_in_its_standing_question_and_nowhere_else() {
        let says = Up::Wait { can: vec![FILES_WORD.to_string()] };
        let said = serde_json::to_value(&says).unwrap();
        assert_eq!(said, json!({"kind": "wait", "can": ["files1"]}));
        assert_eq!(serde_json::from_value::<Up>(said.clone()).unwrap(), says);
        // One that says nothing is the question of every earlier version, byte for byte.
        let says_nothing = Up::Wait { can: Vec::new() };
        assert_eq!(serde_json::to_value(&says_nothing).unwrap(), json!({"kind": "wait"}));
        // The earlier main computer reads the question that says more (it knows `Wait` as a
        // bare word, and a tagged enum passes the member it does not know).
        assert_eq!(serde_json::from_value::<earlier::Up>(said).unwrap(), earlier::Up::Wait);
        // The question of an earlier joined computer reads as "none of them".
        let before = serde_json::from_value::<Up>(json!({"kind": "wait"})).unwrap();
        assert_eq!(before, says_nothing);
        // `Hello` is not where it is said: it is only said when the line is believed down.
        assert_eq!(serde_json::to_value(Up::Hello).unwrap(), json!({"kind": "hello"}));
    }

    /// WHY a file order is handed only to a computer that said the word: an
    /// earlier joined computer reads the answer to its standing question as a
    /// whole, and one order in it that it does not know makes the whole answer
    /// unreadable. Its line then goes down, and so does every other order that
    /// was handed out in the same answer.
    #[test]
    fn an_earlier_joined_computer_cannot_read_an_answer_that_holds_a_file_order() {
        let orders = |orders: Vec<OrderEnvelope>| Down::Orders {
            orders,
            main_host: "studio".to_string(),
            hosts: Vec::new(),
        };
        let mark = OrderEnvelope { id: 1, order: Order::Mark { id: "t1".to_string(), hidden: true } };
        let caller =
            WireCaller { kind: CallerKind::Connection, name: "app".to_string(), level: Some(Level::Full) };
        let file_orders = [
            Order::FileLook { caller: caller.clone(), session: "t1".into(), path: "out/a.png".into() },
            Order::FileLanding { caller, session: "t1".into() },
            Order::FileSend {
                transfer: "x".into(),
                session: "t1".into(),
                name: "a.png".into(),
                size: 3,
                mark: json!({"k": 1}),
                age_s: 4,
                left_ms: 5,
            },
            Order::FileTake {
                transfer: "x".into(),
                session: "t1".into(),
                folder: "/w/tenawa-received".into(),
                mark: json!(null),
                name: "a.png".into(),
                declared: Some(3),
                age_s: 4,
                left_ms: 5,
            },
        ];
        // An answer of the orders every version knows is read by the earlier one.
        let known = serde_json::to_value(orders(vec![mark.clone()])).unwrap();
        assert!(serde_json::from_value::<earlier::Down>(known).is_ok());
        for order in file_orders {
            assert!(order.is_file());
            let kind = serde_json::to_value(&order).unwrap()["kind"].as_str().unwrap().to_string();
            let unknown = OrderEnvelope { id: 2, order };
            // The earlier computer cannot read the answer, and with it loses the order beside it.
            let answer = serde_json::to_value(orders(vec![mark.clone(), unknown])).unwrap();
            assert!(serde_json::from_value::<earlier::Down>(answer.clone()).is_err(), "{kind}");
            // This version reads it, and reads the order back as it was.
            assert!(serde_json::from_value::<Down>(answer).is_ok(), "{kind}");
        }
        assert!(!mark.order.is_file());
    }

    #[test]
    fn the_end_of_an_upload_and_the_verdict_are_flat_tagged_messages() {
        let ended = Up::Ended { transfer: "7f3a".to_string(), bytes: 5_242_880 };
        let said = serde_json::to_value(&ended).unwrap();
        assert_eq!(said, json!({"kind": "ended", "transfer": "7f3a", "bytes": 5_242_880u64}));
        assert_eq!(serde_json::from_value::<Up>(said).unwrap(), ended);
        assert_eq!(ended.kind(), "ended");
        let verdict = serde_json::to_value(Down::Verdict { put: true }).unwrap();
        assert_eq!(verdict, json!({"kind": "verdict", "put": true}));
        assert_eq!(serde_json::from_value::<Down>(verdict).unwrap(), Down::Verdict { put: true });
        // What the hand answers to the four orders is plain JSON too.
        let looked = Looked { name: "a.png".into(), size: 3, mark: json!({"dev": 1}) };
        assert_eq!(serde_json::from_value::<Looked>(serde_json::to_value(&looked).unwrap()).unwrap(), looked);
    }
}
