//! `engine_call`: call any function of the engine with raw arguments.
//!
//! The function and its arguments go to the engine as given, and the
//! engine's answer comes back as given, with these exceptions:
//!
//! - a function [`crate::engine_api`] excludes is refused (`excluded`)
//!   without the engine hearing of it;
//! - a function the engine does not list is `unknown_function`;
//! - for an outside caller a hidden session does not exist (see [`Veil`]):
//!   as it is when the call arrives, and again as it is when the engine has
//!   answered (a call may be open for minutes, and a session can be hidden
//!   meanwhile).

use super::session::is_address;
use crate::computers::address_still_theirs;
use crate::engine_api::exclusion;
use crate::read::MAX_HOST_CHARS;
use crate::{BoxFuture, Call, HiddenSessions, Input, InputSpec, Kind, Place, Tool};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_engine::{EngineExt, ListQuery};
use tenawa_session::{Audience, HostContext};

/// The longest function name an input may carry, in characters.
const MAX_FUNCTION_CHARS: usize = 64;
/// How long the engine may take to answer: its own longest default wait
/// (`terminal.wait`, 180 s) and a little more.
const ANSWER_LIMIT: Duration = Duration::from_secs(190);
/// Looking the function up, the call itself, and a list of the terminals.
const TIME_LIMIT: Duration = Duration::from_secs(200);

/// The arguments of engine functions that name a terminal. (`children_of`
/// names one too, but only for `events.subscribe`, which is excluded.)
const NAMES_A_TERMINAL: [&str; 3] = ["terminal", "parent", "caller"];
/// The fields under which a record in an answer says which terminal it is
/// about: `address` in a terminal's record, `terminal` in a wait result.
const SAYS_WHICH_TERMINAL: [&str; 2] = ["address", "terminal"];
/// The fields of such a record that name another terminal: the one that
/// started it (`parent`), the one a message came from (`from`).
const NAMES_ANOTHER_TERMINAL: [&str; 2] = ["parent", "from"];
/// The engine function that says who the engine is, and where its answer
/// holds the engine's own name for this computer.
const ENGINE_IDENTITY: &str = "server.status";
const ENGINE_OWN_NAME: &str = "/core/name";

pub(crate) struct EngineCall;

impl Tool for EngineCall {
    fn name(&self) -> &'static str {
        "engine_call"
    }

    fn about(&self) -> &'static str {
        "Call a function of the engine directly: `args` go to it as given and its answer comes back as given. engine_functions lists the functions and says which ones cannot be called this way."
    }

    fn input(&self) -> InputSpec {
        InputSpec::new()
            .required(
                "function",
                Kind::text(MAX_FUNCTION_CHARS),
                "The engine function's name, like `terminal.get`.",
            )
            .optional("args", Kind::Object, "The function's arguments by name, passed on unchanged.")
            .optional(
                "host",
                Kind::text(MAX_HOST_CHARS),
                "The computer whose engine to call. Left out: the one that received the request.",
            )
    }

    fn time_limit(&self) -> Duration {
        TIME_LIMIT
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            let function = input.required_text("function")?;
            let args = input.value("args").cloned().unwrap_or_else(|| json!({}));
            if let Some(why) = exclusion(function) {
                return Err(ToolError::new(
                    ErrorCode::Excluded,
                    format!("`{function}` cannot be called through engine_call. {}", why.reason()),
                ));
            }
            if let Place::Elsewhere(host) = call.place(input.text("host"))? {
                let mut handed = Map::new();
                handed.insert("function".to_string(), json!(function));
                if input.has("args") {
                    handed.insert("args".to_string(), args);
                }
                return call.forward(&host, Value::Object(handed)).await;
            }
            call.aim_at(Some(call.host()), None);

            let known = call.engine().functions().await?;
            let Some(described) = known.iter().find(|known| known.function == function) else {
                return Err(ToolError::new(
                    ErrorCode::UnknownFunction,
                    format!(
                        "The engine has no function `{function}`; engine_functions lists the ones it has."
                    ),
                ));
            };
            // Whether the function acts on a terminal it is told, by the
            // engine's own description of it.
            let takes_terminal = described.args.iter().any(|arg| arg.name == "terminal");

            let veil = Veil::over(call).await?;
            veil.refuse_hidden_arguments(&args)?;
            let asked = args.get("terminal").and_then(Value::as_str).map(str::to_string);
            // The local terminal the call was about, for the history. Only
            // where the function takes one: the engine answers a function
            // that takes none also when it is given one, and nothing has
            // to stand under that address then (a function that takes one
            // is refused when nothing does). And only an address: a name
            // is whatever the caller typed.
            let about = asked.as_deref().filter(|text| takes_terminal && is_address(text));
            let answer = call.engine().call(function, args.clone(), Some(ANSWER_LIMIT)).await;
            // The call may have been open for minutes (`terminal.wait` waits
            // up to 180 s): a session hidden meanwhile does not exist for an
            // outside caller, and what the engine did about it (a text it
            // typed, say) is not told. The veil is made again from this
            // computer's marks as they are now, whatever the engine
            // answered, a refusal too; if that cannot be done nobody can tell
            // whether the session is hidden now, and that is the answer. For
            // an inside caller nothing is hidden and the first veil stands.
            let after = match call.audience() {
                Audience::Outside => Some(Veil::after_the_call(call).await?),
                Audience::Inside => None,
            };
            let veil_now = after.as_ref().unwrap_or(&veil);
            if let Err(hidden) = veil_now.refuse_hidden_arguments(&args) {
                // The line of the history says which session the call was
                // aimed at only when the engine answered, as for any call
                // (a function that takes a terminal refuses an address under
                // which nothing stands, and the line would outlive the
                // note of the session). The answer it keeps is the one the
                // caller got.
                if answer.is_ok() {
                    call.aim_at(None, about);
                }
                return Err(hidden);
            }
            let mut result = answer?;
            veil_now.clean(&mut result, asked.as_deref().unwrap_or_default())?;
            call.aim_at(None, about);
            Ok(json!({"function": function, "result": result}))
        })
    }
}

/// What an outside caller must not get at through a raw engine call: the
/// hidden sessions of this computer, and the sessions that ended hidden
/// (the engine may still hold a finished record of one, which keeps the
/// session's name, folder and screen; and whether it does or not, it may
/// still name the session's address as the `parent` of a session that one
/// started, or as the sender of a message). They do not exist for it:
///
/// - an argument that names a terminal (`terminal`, `parent`, `caller`)
///   and points at a hidden session is answered `not_found` in the engine's
///   own words, and the engine is not called. The spellings that point at
///   one: its address, `<host>/<address>` (tenawa's name for this computer),
///   its name, and any of these behind the engine's own name for this
///   computer (`<machine>/<address>`: the engine takes that for one of its
///   own terminals; the two names differ wherever tenawa's host name is not
///   the engine's, a host name with capitals for one). And, whatever stands
///   in front of it, `<anything>/<address>` with the address of a hidden
///   session: this net does not depend on knowing every spelling the engine
///   takes for this computer;
/// - in the answer, records of hidden sessions are dropped from every list,
///   a record's `parent` or `from` that names one is blanked, and an answer
///   that is itself the record of one is `not_found`.
///
/// Only the arguments known to name a terminal are looked at, so that text
/// which merely reads like a hidden session's id (in a `text` to send, say)
/// passes unchanged.
///
/// A session that stands under the address of one that ended hidden is
/// another session (the engine's state was wiped): unless it is hidden
/// itself, the veil does not cover it, and while the engine lists it the
/// address is its own wherever the engine names it.
///
/// For an inside caller nothing is hidden ([`Call::hidden`] is empty), so
/// its veil covers nothing.
struct Veil {
    host: String,
    hidden: HiddenSessions,
    /// The sessions that ended hidden and whose address is still theirs
    /// (no other session stands under it in what the engine lists), as
    /// marks of this computer.
    ended: HostContext,
    /// The engine names of the hidden terminals, finished ones included:
    /// the engine finds a terminal by its name too.
    names: BTreeSet<String>,
    /// The engine's own name for this computer (`core.name` of
    /// `server.status`): `<this>/<x>` is `<x>` to the engine. `None` for an
    /// inside caller, and when the engine does not say.
    machine: Option<String>,
}

impl Veil {
    /// The veil for this call's caller, from the hidden sessions of every
    /// computer.
    async fn over(call: &Call) -> ToolResult<Veil> {
        Veil::with(call, call.hidden().await?).await
    }

    /// The veil for an outside caller once the engine has answered, from the
    /// marks of this computer only as its store has them now. Joined
    /// computers are not asked: only what is hidden on this computer can be
    /// in an answer of its engine, and little of the call's time is left (a
    /// call may take 190 s of 200). An answer cannot be cleaned without it:
    /// a store that cannot be read, or an engine that cannot be asked
    /// now, is the error of the call.
    async fn after_the_call(call: &Call) -> ToolResult<Veil> {
        let mut hidden = HiddenSessions::new();
        hidden.add_now(call.host(), call.context().this_computer().hidden()?);
        Veil::with(call, hidden).await
    }

    async fn with(call: &Call, hidden: HiddenSessions) -> ToolResult<Veil> {
        let host = call.host().to_string();
        let mut ended = HostContext { host: host.clone(), ..HostContext::default() };
        let (mut names, mut machine) = (BTreeSet::new(), None);
        // From an inside caller nothing is hidden: there is nothing to look up.
        if call.audience() == Audience::Outside {
            let listed = call.engine().list(&ListQuery { all: true, labels: BTreeMap::new() }).await?;
            // The sessions that ended hidden, each for as long as no other
            // session stands under its address.
            let gone = hidden.ended_of(&host).iter();
            let theirs = gone.filter(|gone| address_still_theirs(&host, gone, &listed));
            ended.hidden.extend(theirs.map(|gone| gone.session.clone()));
            names.extend(
                listed
                    .iter()
                    .filter(|terminal| {
                        hidden.hides(Some(&host), &terminal.address) || ended.is_hidden(&terminal.address)
                    })
                    .filter_map(|terminal| terminal.name.clone()),
            );
            let status = call.engine().call(ENGINE_IDENTITY, json!({}), None).await?;
            machine = status.pointer(ENGINE_OWN_NAME).and_then(Value::as_str).map(str::to_string);
        }
        Ok(Veil { host, hidden, ended, names, machine })
    }

    /// Whether `text` (an address, or `<host>/<address>`) is a hidden
    /// session of this computer, or one that ended hidden and whose
    /// address is still its own.
    fn hides(&self, text: &str) -> bool {
        self.hidden.hides(Some(&self.host), text) || self.ended.is_hidden(text)
    }

    /// Whether `text` points at a hidden session: by its address, by
    /// `<host>/<address>`, by its name, or by any of these behind the
    /// engine's own name for this computer.
    fn covers(&self, text: &str) -> bool {
        if self.hides(text) || self.names.contains(text) {
            return true;
        }
        // `<the engine's name for this computer>/<x>` is `<x>` to the engine.
        text.split_once('/')
            .is_some_and(|(machine, rest)| self.machine.as_deref() == Some(machine) && self.covers(rest))
    }

    /// Whether `text` is `<anything>/<address>` with the address of a
    /// hidden session of this computer. Whatever the engine makes of what
    /// stands in front, such an argument does not reach it.
    fn reaches_by_address(&self, text: &str) -> bool {
        text.rsplit_once('/').is_some_and(|(_, address)| self.hides(address))
    }

    /// Whether `value` is a record about a hidden session.
    fn covers_record(&self, value: &Value) -> bool {
        SAYS_WHICH_TERMINAL
            .iter()
            .any(|field| value.get(field).and_then(Value::as_str).is_some_and(|text| self.covers(text)))
    }

    /// `not_found` when an argument that names a terminal points at a
    /// hidden session, or carries the address of one behind any prefix.
    fn refuse_hidden_arguments(&self, args: &Value) -> ToolResult<()> {
        let pointed = NAMES_A_TERMINAL
            .iter()
            .filter_map(|name| args.get(name).and_then(Value::as_str))
            .find(|text| self.covers(text) || self.reaches_by_address(text));
        pointed.map_or(Ok(()), |text| Err(self.no_terminal(text)))
    }

    /// What the engine itself says about a terminal that is not there, so
    /// that a hidden session cannot be told from one that never existed.
    /// Behind its own name for this computer the engine names what follows
    /// the name (`no terminal "t9"` for `<machine>/t9`).
    fn no_terminal(&self, asked: &str) -> ToolError {
        let named = asked
            .split_once('/')
            .filter(|(machine, _)| self.machine.as_deref() == Some(machine))
            .map_or(asked, |(_, rest)| rest);
        ToolError::new(ErrorCode::NotFound, format!("no terminal \"{named}\""))
    }

    /// Take the hidden sessions out of an answer. An answer that is the
    /// record of one is `not_found` for `asked`, the terminal the call named.
    fn clean(&self, result: &mut Value, asked: &str) -> ToolResult<()> {
        if self.covers_record(result) {
            return Err(self.no_terminal(asked));
        }
        self.strip(result);
        Ok(())
    }

    fn strip(&self, value: &mut Value) {
        match value {
            Value::Array(items) => {
                items.retain(|item| !self.covers_record(item));
                items.iter_mut().for_each(|item| self.strip(item));
            }
            Value::Object(fields) => {
                let is_record =
                    SAYS_WHICH_TERMINAL.iter().any(|field| fields.get(*field).is_some_and(Value::is_string));
                for name in NAMES_ANOTHER_TERMINAL.iter().filter(|_| is_record) {
                    if let Some(other) = fields.get_mut(*name)
                        && other.as_str().is_some_and(|text| self.covers(text))
                    {
                        *other = Value::Null;
                    }
                }
                fields.values_mut().for_each(|field| self.strip(field));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn veil() -> Veil {
        let mut hidden = HiddenSessions::new();
        hidden.add("studio", ["t5".to_string()]);
        hidden.add("mb", ["t1".to_string()]);
        Veil {
            host: "studio".to_string(),
            hidden,
            ended: HostContext { host: "studio".to_string(), ..HostContext::default() },
            names: BTreeSet::from(["private".to_string()]),
            machine: Some("studio-box".to_string()),
        }
    }

    #[test]
    fn a_hidden_session_is_covered_under_every_spelling_and_only_on_this_computer() {
        let veil = veil();
        for text in ["t5", "studio/t5", "private"] {
            assert!(veil.covers(text), "{text}");
        }
        // `t1` is hidden on another computer; this engine's `t1` is not.
        for text in ["t1", "t6", "mb/t1", "mb/t5", "public", ""] {
            assert!(!veil.covers(text), "{text}");
        }
    }

    #[test]
    fn the_engines_own_name_for_this_computer_in_front_changes_nothing() {
        let veil = veil();
        // To the engine `<its name for this computer>/<x>` is `<x>`.
        for text in
            ["studio-box/private", "studio-box/t5", "studio-box/studio/t5", "studio-box/studio-box/t5"]
        {
            assert!(veil.covers(text), "{text}");
        }
        for text in ["studio-box/public", "studio-box/t6", "studio-box/", "studio-box", "Studio-Box/private"]
        {
            assert!(!veil.covers(text), "{text}");
        }
        // The refusal is what the engine says behind its own name: it names what follows.
        for (asked, named) in
            [("studio-box/private", "private"), ("studio-box/t5", "t5"), ("studio/t5", "studio/t5")]
        {
            let error = veil.refuse_hidden_arguments(&json!({"terminal": asked})).unwrap_err();
            assert_eq!(
                (error.code, error.message),
                (ErrorCode::NotFound, format!("no terminal \"{named}\"")),
                "{asked}"
            );
        }
        // An engine that does not say its name: no such spelling is known.
        let nameless = Veil { machine: None, ..veil };
        assert!(!nameless.covers("studio-box/private"));
        assert!(nameless.covers("private"));
    }

    #[test]
    fn the_address_of_a_hidden_session_is_refused_behind_any_prefix() {
        // The engine's name for this computer is not known here: the net
        // must hold without it.
        let veil = Veil { machine: None, ..veil() };
        for text in ["anything/t5", "Studio-Box/t5", "/t5", "./t5", "a/b/t5", "studio-box/t5"] {
            assert!(!veil.covers(text) && veil.reaches_by_address(text), "{text}");
            let error = veil.refuse_hidden_arguments(&json!({"terminal": text})).unwrap_err();
            assert_eq!(
                (error.code, error.message),
                (ErrorCode::NotFound, format!("no terminal \"{text}\"")),
                "{text}"
            );
        }
        // Not an address of a hidden session of this computer: passed on.
        for text in ["anything/t6", "anything/t1", "anything/private", "t5/anything", "anything/t5/", "t6"] {
            assert!(!veil.reaches_by_address(text), "{text}");
            assert!(veil.refuse_hidden_arguments(&json!({"terminal": text})).is_ok(), "{text}");
        }
    }

    #[test]
    fn only_arguments_that_name_a_terminal_are_looked_at() {
        let veil = veil();
        for name in ["terminal", "parent", "caller"] {
            let error = veil.refuse_hidden_arguments(&json!({name: "t5", "text": "x"})).unwrap_err();
            assert_eq!((error.code, error.message.as_str()), (ErrorCode::NotFound, "no terminal \"t5\""));
        }
        for args in [
            json!({"terminal": "t6", "text": "t5", "labels": {"terminal": "t5"}, "keys": ["t5"]}),
            json!({"terminal": ["t5"]}),
            json!({"terminal": 5}),
            json!({}),
            json!(null),
        ] {
            assert!(veil.refuse_hidden_arguments(&args).is_ok(), "{args}");
        }
    }

    #[test]
    fn an_answer_loses_hidden_records_and_parents_and_nothing_else() {
        let veil = veil();
        let mut answer = json!({
            "terminals": [
                {"address": "t5", "name": "private"},
                {"address": "t6", "parent": "t5", "labels": {"parent": "t5"}},
                {"address": "t7", "parent": "t6", "title": "t5"},
                "t5", 5, null
            ],
            "children": [{"terminal": "t5"}, {"terminal": "t7", "from": "t5"}],
            "terminal": "t7",
            "from": "t6",
            "note": {"parent": "t5", "from": "t5"},
            "count": 3
        });
        veil.clean(&mut answer, "").unwrap();
        assert_eq!(
            answer,
            json!({
                "terminals": [
                    {"address": "t6", "parent": null, "labels": {"parent": "t5"}},
                    {"address": "t7", "parent": "t6", "title": "t5"},
                    "t5", 5, null
                ],
                "children": [{"terminal": "t7", "from": null}],
                "terminal": "t7",
                "from": "t6",
                "note": {"parent": "t5", "from": "t5"},
                "count": 3
            })
        );
    }

    #[test]
    fn an_answer_that_is_a_hidden_record_is_not_found_for_what_was_asked() {
        let veil = veil();
        for mut answer in [json!({"address": "t5"}), json!({"terminal": "studio/t5", "ended": true})] {
            let error = veil.clean(&mut answer, "alias").unwrap_err();
            assert_eq!((error.code, error.message.as_str()), (ErrorCode::NotFound, "no terminal \"alias\""));
        }
        let mut plain = json!("t5");
        veil.clean(&mut plain, "").unwrap();
        assert_eq!(plain, json!("t5"), "not a record: left as it is");
    }
}
