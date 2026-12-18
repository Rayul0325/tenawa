//! The tool `alert_targets`: list, add, remove and test where alerts go.
//!
//! The level (`list` needs `view`, the other actions `full`) and what the
//! runaway guard counts come from the tool table, not from here.
//!
//! A target's key comes in through the input `key` and goes to the targets
//! file. It never comes back out: not in a result, not in an error. The
//! same holds for a webhook's address, which is only ever shown shortened.
//! A `channel` target's value is a name and is shown in full, so a value
//! that is no name, or that looks like a key, is not taken.

use crate::decide::{error_word, terminal_session};
use crate::send::{Occasion, Senders};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use tenawa_core::{ErrorCode, ToolError, ToolResult};
use tenawa_session::qualified_id;
use tenawa_store::{AlertKind, AlertTarget, Language, NewTarget, Secret, StoreError, TargetKind};
use tenawa_tools::redact::Redactor;
use tenawa_tools::{BoxFuture, Call, Finished, Input, InputSpec, Kind, SharedTool, Tool};

const ACTIONS: &[&str] = &["list", "add", "remove", "test"];
const TARGET_KINDS: &[&str] = &["webhook", "terminal", "channel"];
/// The alert kinds a target can choose, as words.
const ALERT_KINDS: [(&str, AlertKind); 4] = [
    ("needs_you", AlertKind::NeedsYou),
    ("error", AlertKind::Error),
    ("done", AlertKind::Done),
    ("exited", AlertKind::Exited),
];
/// The alert kinds a `channel` target can choose, which are also the ones a
/// new one gets. Never `done` or `exited`: what reads a channel is an agent
/// that takes a turn for each alert, and when the turn it then gives a
/// directing agent ends, that end would wake it again, without a person.
const CHANNEL_KINDS: [AlertKind; 2] = [AlertKind::NeedsYou, AlertKind::Error];
/// The longest name of a channel.
const MAX_CHANNEL_NAME_CHARS: usize = 32;
const MAX_VALUE_CHARS: usize = 2000;
const MAX_KEY_CHARS: usize = 4000;
const MAX_TARGET_ID_CHARS: usize = 64;

/// The tools of this crate, for `tenawa_tools::builtin_tools`: the tool
/// `alert_targets`, whose `test` action sends through `senders`.
pub fn tools(senders: Senders) -> Vec<SharedTool> {
    vec![Arc::new(AlertTargets { senders })]
}

struct AlertTargets {
    senders: Senders,
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidInput, message)
}

/// `internal` for a store file that could not be used. The store's words
/// name files, never their content.
fn store_failure(error: &StoreError) -> ToolError {
    ToolError::new(ErrorCode::Internal, format!("tenawa could not use its own files: {error}."))
}

fn kind_names(kinds: &BTreeSet<AlertKind>) -> String {
    let names: Vec<&str> =
        ALERT_KINDS.iter().filter(|(_, kind)| kinds.contains(kind)).map(|(name, _)| *name).collect();
    names.join(", ")
}

fn all_kind_names() -> String {
    kind_names(&ALERT_KINDS.iter().map(|(_, kind)| *kind).collect())
}

/// The `kinds` input as alert kinds. A word that is no kind is refused.
fn chosen_kinds(input: &Input) -> ToolResult<Option<BTreeSet<AlertKind>>> {
    let Some(words) = input.texts("kinds") else { return Ok(None) };
    let mut kinds = BTreeSet::new();
    for word in words {
        let kind = ALERT_KINDS.iter().find(|(name, _)| *name == word).map(|(_, kind)| *kind);
        kinds.insert(kind.ok_or_else(|| invalid(format!("`kinds` holds only: {}.", all_kind_names())))?);
    }
    Ok(Some(kinds))
}

/// A webhook address is an http or https address with a host. The address
/// itself is never repeated in the refusal: it may hold a secret.
fn check_address(value: &str) -> ToolResult<()> {
    let fits = reqwest::Url::parse(value)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some());
    if fits { Ok(()) } else { Err(invalid("`value` must be an http or https address for a webhook.")) }
}

/// Whether what goes to a webhook address crosses a network in clear: an
/// http address whose host is not this computer (`localhost`, an address
/// in 127.0.0.0/8, or `::1`).
fn travels_unencrypted(value: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(value) else { return true };
    if url.scheme() != "http" {
        return false;
    }
    let host = url.host_str().unwrap_or_default();
    let host = host.strip_prefix('[').and_then(|inner| inner.strip_suffix(']')).unwrap_or(host);
    let here = host.eq_ignore_ascii_case("localhost")
        || host.parse::<std::net::IpAddr>().is_ok_and(|address| address.is_loopback());
    !here
}

/// A channel's name: 1 to 32 characters of letters (a-z, A-Z), digits, `-`
/// and `_`, the first a letter or a digit. An address, a path or a sentence
/// is none.
pub fn is_channel_name(value: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    value.len() <= MAX_CHANNEL_NAME_CHARS
        && value.chars().all(allowed)
        && value.chars().next().is_some_and(|first| first.is_ascii_alphanumeric())
}

/// A `channel` target's value is a name, and a name is shown in full in
/// every listing. So what is no name is refused, and so is a name the
/// built-in redaction takes for a secret (`sk-…`, one of tenawa's own keys):
/// somebody put a key where the name belongs. The value is never repeated
/// in the refusal.
fn check_channel_name(value: &str) -> ToolResult<()> {
    if !is_channel_name(value) {
        return Err(invalid(format!(
            "`value` must be the name of a channel: 1 to {MAX_CHANNEL_NAME_CHARS} characters of letters, digits, `-` and `_`, starting with a letter or a digit."
        )));
    }
    let redactor = Redactor::builtin().map_err(|error| {
        ToolError::new(ErrorCode::Internal, format!("tenawa could not check the name: {error}."))
    })?;
    if redactor.redact_str(value) != value {
        return Err(invalid(
            "`value` looks like a key: the name of a channel is shown in full, so it must not be a secret.",
        ));
    }
    Ok(())
}

/// The names of the kinds a target of `kind` can choose.
fn choosable_kind_names(kind: TargetKind) -> String {
    match kind {
        TargetKind::Webhook | TargetKind::Terminal => all_kind_names(),
        TargetKind::Channel => kind_names(&BTreeSet::from(CHANNEL_KINDS)),
    }
}

/// Which kinds are switched on and how to change them.
fn kinds_note(language: Language, target: &AlertTarget) -> String {
    let (kinds, choosable) = (kind_names(&target.kinds), choosable_kind_names(target.kind));
    match language {
        Language::En => format!(
            "This target gets: {kinds}. To change that, add it again with the same kind and value and the `kinds` you want (any of: {choosable})."
        ),
        Language::Ko => format!(
            "이 보낼 곳이 받는 종류: {kinds}. 바꾸려면 같은 kind 와 value 로, 받을 종류를 `kinds` 에 적어 다시 add 하세요(고를 수 있는 종류: {choosable})."
        ),
    }
}

impl AlertTargets {
    /// The targets this caller may know: to an outside caller a `terminal`
    /// target whose session is hidden does not exist, and neither does one
    /// whose session ended hidden (until the watcher has removed it: it was
    /// added while that session lived).
    async fn targets(&self, call: &Call) -> ToolResult<Vec<AlertTarget>> {
        let hidden = call.hidden().await?;
        let targets = call.store().alert_targets().map_err(|error| store_failure(&error))?;
        Ok(targets
            .into_iter()
            .filter(|target| {
                // Hidden where the session lives, whichever computer that is.
                let (host, session) = terminal_session(call.host(), &target.value);
                let absent = hidden.hides(Some(host), session)
                    || hidden.ended_hidden(Some(host), session, target.added_at);
                target.kind != TargetKind::Terminal || !absent
            })
            .collect())
    }

    async fn target(&self, call: &Call, input: &Input, action: &str) -> ToolResult<Option<AlertTarget>> {
        let target_id = input
            .text("target_id")
            .ok_or_else(|| invalid(format!("`target_id` is required for `{action}`.")))?;
        Ok(self.targets(call).await?.into_iter().find(|target| target.target_id == target_id))
    }

    async fn add(&self, call: &Call, input: &Input) -> ToolResult {
        let kind = match input.text("kind") {
            Some("webhook") => TargetKind::Webhook,
            Some("terminal") => TargetKind::Terminal,
            Some("channel") => TargetKind::Channel,
            _ => return Err(invalid("`kind` is required for `add`: webhook, terminal or channel.")),
        };
        let value = input.text("value").ok_or_else(|| {
            invalid(
                "`value` is required for `add`: the webhook address, the id of the session, or the name of the channel.",
            )
        })?;
        let kinds = chosen_kinds(input)?;
        let (value, key) = match kind {
            TargetKind::Webhook => {
                check_address(value)?;
                let key = input.text("key").map(Secret::new);
                // A key is sent as `Authorization: Bearer`: never in clear
                // across a network, whether the target is new or not.
                if key.is_some() && travels_unencrypted(value) {
                    return Err(invalid(
                        "The `key` would travel unencrypted to this http:// address: use an https:// address for a webhook with a key.",
                    ));
                }
                (value.to_string(), key)
            }
            TargetKind::Terminal => {
                if input.has("key") {
                    return Err(invalid("A terminal target has no `key`."));
                }
                // A session of this (the main) computer by its address, one
                // of a joined computer as `<host>/<address>`.
                let found = call.session(value, Finished::NotFound).await?;
                (found.row.id, None)
            }
            TargetKind::Channel => {
                if input.has("key") {
                    return Err(invalid("A channel target has no `key`."));
                }
                check_channel_name(value)?;
                (value.to_string(), None)
            }
        };
        let store = call.store();
        // Adding the same kind and value again changes only kinds and key;
        // without `kinds` the chosen ones stay.
        let existing = store
            .alert_targets()
            .map_err(|error| store_failure(&error))?
            .into_iter()
            .find(|target| target.kind == kind && target.value == value);
        let kinds = match (kinds, existing) {
            (Some(kinds), _) => kinds,
            (None, Some(existing)) => existing.kinds,
            // Its own default, whatever the settings say: they may name
            // kinds a channel target cannot take.
            (None, None) if kind == TargetKind::Channel => BTreeSet::from(CHANNEL_KINDS),
            (None, None) => call.settings().alerts.default_kinds.clone(),
        };
        if kind == TargetKind::Channel && !kinds.iter().all(|chosen| CHANNEL_KINDS.contains(chosen)) {
            return Err(invalid(format!(
                "A channel target takes only these `kinds`: {}.",
                choosable_kind_names(kind)
            )));
        }
        let new = NewTarget { kind, value, kinds, key, added_by: call.caller().name().to_string() };
        let (target, created) =
            store.add_alert_target(new, call.now()).map_err(|error| store_failure(&error))?;
        let note = kinds_note(call.settings().language_or_default(), &target);
        Ok(json!({"target": target, "created": created, "note": note}))
    }

    async fn remove(&self, call: &Call, input: &Input) -> ToolResult {
        let removed = match self.target(call, input, "remove").await? {
            Some(target) => {
                call.store().remove_alert_target(&target.target_id).map_err(|error| store_failure(&error))?
            }
            None => false,
        };
        Ok(json!({"removed": removed}))
    }

    /// Send one clearly marked test message now. It is no alert: nothing
    /// goes into the ledger.
    async fn test(&self, call: &Call, input: &Input) -> ToolResult {
        let target = self
            .target(call, input, "test")
            .await?
            .ok_or_else(|| ToolError::new(ErrorCode::NotFound, "No alert target has that `target_id`."))?;
        if target.kind == TargetKind::Terminal {
            // The history says which session the test was aimed at, when
            // there is one: `Call::session` aims the call at a session that
            // runs and at the record of one that has finished, and at none
            // where nothing stands under the address any more (the target
            // of an ended session is there until the watcher removes it).
            // A line aimed at an address nothing stands under could outlive
            // what keeps a session that ended hidden out of outside view.
            let (host, _) = terminal_session(call.host(), &target.value);
            call.aim_at(Some(host), None);
            let _ = call.session(&target.value, Finished::NotRunning).await;
        }
        let redactor = Redactor::new(&call.settings().redaction.extra_patterns).ok();
        let occasion = Occasion {
            store: call.store(),
            host: call.host(),
            settings: call.settings(),
            redactor: redactor.as_ref(),
            now: call.now(),
        };
        let outcome = match occasion.outgoing(&target, None) {
            Ok(outgoing) => self.senders.deliver(outgoing).await,
            Err(error) => Err(error),
        };
        call.store()
            .record_delivery(&target.target_id, outcome, call.now())
            .map_err(|error| store_failure(&error))?;
        let mut result = json!({"target_id": target.target_id, "ok": outcome.is_ok()});
        if let Err(error) = outcome {
            result["error"] = Value::String(error_word(error).to_string());
        }
        Ok(result)
    }
}

/// The call's input as the main computer must read it: a session named as
/// a `terminal` target is named by this computer's caller, so it is found
/// here and handed on as `<host>/<address>`, which means the same session
/// on every computer.
async fn for_the_main_computer(call: &Call, input: &Input) -> ToolResult<Value> {
    let mut handed = input.to_json();
    if let (Some("add"), Some("terminal"), Some(value)) =
        (input.text("action"), input.text("kind"), input.text("value"))
    {
        let found = call.session(value, Finished::NotFound).await?;
        let id = if found.here { qualified_id(call.host(), &found.row.id) } else { found.row.id };
        handed["value"] = json!(id);
    }
    Ok(handed)
}

impl Tool for AlertTargets {
    fn name(&self) -> &'static str {
        "alert_targets"
    }

    fn about(&self) -> &'static str {
        "Where alerts are sent: list the targets, add one (a webhook address, the session of a directing agent as `terminal`, or a name as `channel`), remove one, or send a test message. Each target chooses the alert kinds it gets (needs_you, error, done, exited; a `channel` target only needs_you and error); without `kinds` a new one gets needs_you and error. A `channel` target hands each alert to the `tenawa mcp --channel <name>` that waits under that name on the main computer; a delivery fails as `unreachable` when no bridge is attached under the name or an attached bridge did not ask again within the wait (at most 5 seconds), and one handed over but not acknowledged fails as `timeout`."
    }

    fn input(&self) -> InputSpec {
        InputSpec::new()
            .required("action", Kind::Word(ACTIONS), "What to do: list, add, remove or test.")
            .optional("kind", Kind::Word(TARGET_KINDS), "For add: webhook, terminal or channel.")
            .optional(
                "value",
                Kind::text(MAX_VALUE_CHARS),
                "For add: the webhook address, the id of the session alerts are typed into, or the name of the channel (letters, digits, `-`, `_`; never a key).",
            )
            .optional(
                "key",
                Kind::text(MAX_KEY_CHARS),
                "For add (webhook): sent as `Authorization: Bearer`. It is stored and never shown again.",
            )
            .optional(
                "kinds",
                Kind::Texts { min: 1, max: ALERT_KINDS.len(), max_chars: 16 },
                "For add: the alert kinds this target gets (needs_you, error, done, exited; a channel target only needs_you and error).",
            )
            .optional("target_id", Kind::text(MAX_TARGET_ID_CHARS), "For remove and test: the target.")
    }

    /// Typing a test message into a terminal waits for a person who is
    /// typing there (the engine allows them a minute).
    fn time_limit(&self) -> Duration {
        Duration::from_secs(120)
    }

    fn run<'a>(&'a self, call: &'a Call, input: Input) -> BoxFuture<'a, ToolResult> {
        Box::pin(async move {
            // Where alerts go is kept by the main computer alone: a joined
            // computer hands the whole call to it.
            if call.is_joined() {
                let handed = for_the_main_computer(call, &input).await?;
                return call.on_main(handed).await.unwrap_or_else(|| {
                    Err(ToolError::new(
                        ErrorCode::Internal,
                        "This computer is joined to a main computer but has no way to ask it.",
                    ))
                });
            }
            match input.required_text("action")? {
                "list" => Ok(json!({"targets": self.targets(call).await?})),
                "add" => self.add(call, &input).await,
                "remove" => self.remove(call, &input).await,
                "test" => self.test(call, &input).await,
                _ => Err(invalid("`action` must be one of: list, add, remove, test.")),
            }
        })
    }
}
