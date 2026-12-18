//! Doing the sending: a webhook is an HTTP POST, a `terminal` target is text
//! typed into a session through the engine, a `channel` target is text
//! handed to whatever waits under its name. All three stand behind small
//! traits so that everything above them can be tested with fakes.
//!
//! No sender ever puts a key or an address into an error: a failure is one
//! of the listed [`DeliveryError`] words and nothing else.

use crate::decide::terminal_session;
use crate::text;
use reqwest::header::CONTENT_TYPE;
use rustls_platform_verifier::BuilderVerifierExt;
use serde_json::Value;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tenawa_engine::{Engine, EngineError, EngineExt, SendOptions};
use tenawa_store::chrono::{DateTime, Utc};
use tenawa_store::{Alert, AlertTarget, DeliveryError, Secret, Settings, Store, TargetKind};
use tenawa_tools::BoxFuture;
use tenawa_tools::redact::Redactor;

/// How long the engine may take to type an alert into a terminal. The engine
/// waits for a person who is typing there to send or clear their draft (at
/// most 60 s), so this is longer than that.
pub const TERMINAL_SEND_LIMIT: Duration = Duration::from_secs(90);

/// One POST to a webhook.
#[derive(Clone)]
pub struct WebhookRequest {
    /// The webhook's address, in full. It may hold a secret of its own.
    pub url: String,
    /// Sent as `Authorization: Bearer <key>` when the receiver asks for one.
    pub key: Option<Secret>,
    /// The body, already redacted.
    pub body: Value,
    /// How long to wait for the response.
    pub wait: Duration,
}

impl fmt::Debug for WebhookRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Neither the address nor the key: only that they are there.
        f.debug_struct("WebhookRequest")
            .field("has_key", &self.key.is_some())
            .field("wait", &self.wait)
            .finish_non_exhaustive()
    }
}

/// Posts to webhooks. A 2xx answer within the wait is a delivery.
pub trait WebhookSender: Send + Sync {
    fn post(&self, request: WebhookRequest) -> BoxFuture<'_, Result<(), DeliveryError>>;
}

/// Types text into the session `session` of the computer `host`. `host`
/// is the main computer or one joined to it; an implementation that knows
/// one computer only answers `unreachable` for any other.
///
/// An implementation never forces text into a session that waits for an
/// answer (`blocked`) and types nothing into one that reports no status
/// (`refused`): there a shell would run the text as a command.
pub trait TerminalSender: Send + Sync {
    fn type_into<'a>(
        &'a self,
        host: &'a str,
        session: &'a str,
        text: &'a str,
    ) -> BoxFuture<'a, Result<(), DeliveryError>>;
}

/// Hands text to whatever waits under the channel name `name` on this
/// computer. `Ok` means that it was handed over and that what took it said
/// so (the service's own sender waits for that confirmation), not that
/// anybody read it. When no bridge is attached under the name, or an
/// attached one does not ask again within the wait, the answer is
/// `unreachable`, and nothing is kept for later: the caller tries again by
/// its own rules. A text that was taken and not confirmed in time is
/// `timeout`.
pub trait ChannelSender: Send + Sync {
    fn hand_over<'a>(&'a self, name: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), DeliveryError>>;
}

/// The channel sender of a tenawa in which nothing waits under any name:
/// every delivery to a `channel` target is `unreachable`.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoBridge;

impl ChannelSender for NoBridge {
    fn hand_over<'a>(&'a self, _name: &'a str, _text: &'a str) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async { Err(DeliveryError::Unreachable) })
    }
}

/// The three senders a watcher or the `alert_targets` tool uses.
#[derive(Clone)]
pub struct Senders {
    pub webhook: Arc<dyn WebhookSender>,
    pub terminal: Arc<dyn TerminalSender>,
    pub channel: Arc<dyn ChannelSender>,
}

impl fmt::Debug for Senders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Senders").finish_non_exhaustive()
    }
}

impl Senders {
    /// The real senders: HTTP, the engine of the computer `host`, and for
    /// `channel` targets [`NoBridge`] (nothing waits under a name): the
    /// service puts its own channel sender in place of that one.
    pub fn real(engine: Arc<dyn Engine>, host: impl Into<String>) -> Result<Senders, SenderError> {
        Ok(Senders {
            webhook: Arc::new(HttpWebhookSender::new()?),
            terminal: Arc::new(EngineTerminalSender::new(engine, host)),
            channel: Arc::new(NoBridge),
        })
    }
}

/// One message for one target, ready to go.
pub(crate) enum Outgoing {
    Webhook(WebhookRequest),
    Terminal { host: String, session: String, text: String },
    Channel { name: String, text: String },
}

/// What a message is made of.
pub(crate) struct Occasion<'a> {
    pub store: &'a Store,
    /// The main computer: a `terminal` target with a bare address is one
    /// of its sessions.
    pub host: &'a str,
    pub settings: &'a Settings,
    /// The redaction of the settings; `None` when it could not be prepared.
    pub redactor: Option<&'a Redactor>,
    pub now: DateTime<Utc>,
}

impl Occasion<'_> {
    /// The message for `target`: these alerts, or a test message when there
    /// are none to say. A webhook body always goes through the redaction;
    /// without it nothing leaves (`failed`).
    pub(crate) fn outgoing(
        &self,
        target: &AlertTarget,
        alerts: Option<&[Alert]>,
    ) -> Result<Outgoing, DeliveryError> {
        let language = self.settings.language_or_default();
        match target.kind {
            TargetKind::Webhook => {
                let connect = text::connect_address(self.settings);
                let mut body = match alerts {
                    Some(alerts) => text::webhook_body(alerts, self.now, language, connect.as_deref()),
                    None => text::test_body(self.now, language, connect.as_deref()),
                };
                self.redactor.ok_or(DeliveryError::Failed)?.redact_json(&mut body);
                let key =
                    self.store.alert_target_key(&target.target_id).map_err(|_| DeliveryError::Failed)?;
                let wait = Duration::from_secs(self.settings.alerts.webhook_timeout_s);
                Ok(Outgoing::Webhook(WebhookRequest { url: target.value.clone(), key, body, wait }))
            }
            TargetKind::Terminal => {
                // The session's own computer types: a joined computer's
                // session is reached through that computer.
                let (host, session) = terminal_session(self.host, &target.value);
                Ok(Outgoing::Terminal {
                    host: host.to_string(),
                    session: session.to_string(),
                    text: match alerts {
                        Some(alerts) => text::terminal_text(alerts, language),
                        None => text::test_line(language),
                    },
                })
            }
            // The same marked lines a `terminal` target is typed: what
            // reads them is an agent on this computer too.
            TargetKind::Channel => Ok(Outgoing::Channel {
                name: target.value.clone(),
                text: match alerts {
                    Some(alerts) => text::terminal_text(alerts, language),
                    None => text::test_line(language),
                },
            }),
        }
    }
}

impl Senders {
    /// Hand `outgoing` to the sender it belongs to.
    pub(crate) async fn deliver(&self, outgoing: Outgoing) -> Result<(), DeliveryError> {
        match outgoing {
            Outgoing::Webhook(request) => self.webhook.post(request).await,
            Outgoing::Terminal { host, session, text } => {
                self.terminal.type_into(&host, &session, &text).await
            }
            Outgoing::Channel { name, text } => self.channel.hand_over(&name, &text).await,
        }
    }
}

/// The HTTP client could not be prepared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SenderError(String);

impl fmt::Display for SenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the webhook sender could not be prepared: {}", self.0)
    }
}

impl std::error::Error for SenderError {}

/// The real webhook sender: HTTP POST with rustls (the `ring` provider and
/// the operating system's trusted certificates). It does not follow
/// redirects (a redirect could carry the key somewhere else) and does not
/// read proxy settings from the environment.
#[derive(Debug, Clone)]
pub struct HttpWebhookSender {
    client: reqwest::Client,
}

impl HttpWebhookSender {
    pub fn new() -> Result<HttpWebhookSender, SenderError> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .and_then(BuilderVerifierExt::with_platform_verifier)
            .map_err(|error| SenderError(error.to_string()))?
            .with_no_client_auth();
        let client = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .user_agent(concat!("tenawa/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| SenderError(error.without_url().to_string()))?;
        Ok(HttpWebhookSender { client })
    }
}

/// Which listed word a failed request is. The error's own text is never
/// used: it can hold the address.
fn request_failure(error: &reqwest::Error) -> DeliveryError {
    if error.is_timeout() {
        return DeliveryError::Timeout;
    }
    if error.is_connect() {
        let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error);
        while let Some(inner) = cause {
            if inner
                .downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::ConnectionRefused)
            {
                return DeliveryError::Refused;
            }
            cause = inner.source();
        }
        return DeliveryError::Unreachable;
    }
    DeliveryError::Failed
}

impl WebhookSender for HttpWebhookSender {
    fn post(&self, request: WebhookRequest) -> BoxFuture<'_, Result<(), DeliveryError>> {
        Box::pin(async move {
            let body = serde_json::to_vec(&request.body).map_err(|_| DeliveryError::Failed)?;
            let mut post = self
                .client
                .post(request.url.as_str())
                .timeout(request.wait)
                .header(CONTENT_TYPE, "application/json")
                .body(body);
            if let Some(key) = &request.key {
                post = post.bearer_auth(key.expose());
            }
            let status = post.send().await.map_err(|error| request_failure(&error))?.status();
            if status.is_success() {
                Ok(())
            } else if status.is_client_error() {
                Err(DeliveryError::Http4xx)
            } else if status.is_server_error() {
                Err(DeliveryError::Http5xx)
            } else {
                // A redirect is not followed and is not a delivery.
                Err(DeliveryError::Failed)
            }
        })
    }
}

/// The real terminal sender: this computer's engine.
#[derive(Clone)]
pub struct EngineTerminalSender {
    engine: Arc<dyn Engine>,
    host: String,
}

impl fmt::Debug for EngineTerminalSender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EngineTerminalSender").field("host", &self.host).finish_non_exhaustive()
    }
}

impl EngineTerminalSender {
    /// `host` is the name of the computer `engine` belongs to.
    pub fn new(engine: Arc<dyn Engine>, host: impl Into<String>) -> EngineTerminalSender {
        EngineTerminalSender { engine, host: host.into() }
    }
}

fn engine_failure(error: &EngineError) -> DeliveryError {
    match error {
        _ if error.is_not_found() || error.is_finished() => DeliveryError::Gone,
        _ if error.kind() == Some("blocked") => DeliveryError::Blocked,
        EngineError::Down { .. } => DeliveryError::Unreachable,
        EngineError::Timeout { .. } => DeliveryError::Timeout,
        EngineError::NotLocal { .. } => DeliveryError::Gone,
        _ => DeliveryError::Failed,
    }
}

impl TerminalSender for EngineTerminalSender {
    fn type_into<'a>(
        &'a self,
        host: &'a str,
        session: &'a str,
        text: &'a str,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move {
            if host != self.host {
                // Sessions of other computers are reached through the layer
                // that joins computers, not through this engine.
                return Err(DeliveryError::Unreachable);
            }
            // Looked at right before typing, whatever was decided earlier.
            let terminal = self.engine.get(session).await.map_err(|error| engine_failure(&error))?;
            if !terminal.is_live() {
                return Err(DeliveryError::Gone);
            }
            match terminal.status.as_ref().map(|status| status.state.as_str()) {
                // No program says it is an agent: a shell would run the text.
                None => return Err(DeliveryError::Refused),
                Some("blocked") => return Err(DeliveryError::Blocked),
                Some(_) => {}
            }
            // Never forced: the engine refuses a program that became blocked
            // in the meantime.
            let options = SendOptions { force: false, only_if: None, timeout: Some(TERMINAL_SEND_LIMIT) };
            self.engine.send(session, text, &options).await.map_err(|error| engine_failure(&error))?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tenawa_engine::fake::FakeEngine;

    fn sender(engine: &FakeEngine) -> EngineTerminalSender {
        EngineTerminalSender::new(Arc::new(engine.clone()), "studio")
    }

    fn agent(engine: &FakeEngine, state: Option<&str>) -> String {
        let address = engine.add_terminal(json!({"name": "boss"}));
        if let Some(state) = state {
            engine.set_status(&address, Some(json!({"state": state})));
        }
        address
    }

    #[tokio::test]
    async fn text_is_typed_into_a_session_that_reports_a_status() {
        let engine = FakeEngine::new();
        for state in ["idle", "working", "done", "error"] {
            let address = agent(&engine, Some(state));
            assert_eq!(sender(&engine).type_into("studio", &address, "[tenawa alert] x").await, Ok(()));
            let sent = engine.calls_of("terminal.send");
            let last = sent.last().unwrap();
            assert_eq!(last["terminal"], json!(address));
            assert_eq!(last["text"], "[tenawa alert] x");
            assert_eq!(last.get("force"), None, "never forced");
        }
    }

    #[tokio::test]
    async fn nothing_is_typed_into_a_blocked_session() {
        let engine = FakeEngine::new();
        let address = agent(&engine, Some("blocked"));
        assert_eq!(sender(&engine).type_into("studio", &address, "x").await, Err(DeliveryError::Blocked));
        assert!(engine.calls_of("terminal.send").is_empty());
    }

    #[tokio::test]
    async fn a_session_that_became_blocked_in_the_meantime_is_refused_by_the_engine() {
        let engine = FakeEngine::new();
        let address = agent(&engine, Some("idle"));
        // The record read before typing still says idle; the engine knows better.
        engine.answer_next(
            "terminal.get",
            json!({"address": address, "state": "live", "status": {"state": "idle"}}),
        );
        engine.set_status(&address, Some(json!({"state": "blocked", "kind": "question"})));
        assert_eq!(sender(&engine).type_into("studio", &address, "x").await, Err(DeliveryError::Blocked));
        assert_eq!(engine.calls_of("terminal.send").len(), 1);
    }

    #[tokio::test]
    async fn nothing_is_typed_into_a_session_that_reports_no_status() {
        let engine = FakeEngine::new();
        let address = agent(&engine, None);
        assert_eq!(
            sender(&engine).type_into("studio", &address, "rm -rf x").await,
            Err(DeliveryError::Refused)
        );
        assert!(engine.calls_of("terminal.send").is_empty());
    }

    #[tokio::test]
    async fn a_session_that_ended_or_never_was_is_gone() {
        let engine = FakeEngine::new();
        let address = agent(&engine, Some("idle"));
        engine.finish(&address, 0);
        assert_eq!(sender(&engine).type_into("studio", &address, "x").await, Err(DeliveryError::Gone));
        assert_eq!(sender(&engine).type_into("studio", "t99", "x").await, Err(DeliveryError::Gone));
        assert!(engine.calls_of("terminal.send").is_empty());
    }

    #[tokio::test]
    async fn an_engine_that_is_down_or_slow_is_said_so() {
        let engine = FakeEngine::new();
        let address = agent(&engine, Some("idle"));
        engine.fail_next(
            "terminal.send",
            EngineError::Timeout { method: "terminal.send".to_string(), limit: TERMINAL_SEND_LIMIT },
        );
        assert_eq!(sender(&engine).type_into("studio", &address, "x").await, Err(DeliveryError::Timeout));
        engine.set_down(true);
        assert_eq!(sender(&engine).type_into("studio", &address, "x").await, Err(DeliveryError::Unreachable));
    }

    #[tokio::test]
    async fn a_session_of_another_computer_is_not_typed_into_through_this_engine() {
        let engine = FakeEngine::new();
        let address = agent(&engine, Some("idle"));
        assert_eq!(sender(&engine).type_into("mb", &address, "x").await, Err(DeliveryError::Unreachable));
        assert!(engine.calls().is_empty());
    }

    #[tokio::test]
    async fn nothing_waits_under_a_channel_name_so_a_delivery_is_unreachable() {
        assert_eq!(NoBridge.hand_over("desk", "[tenawa alert] x").await, Err(DeliveryError::Unreachable));
        let senders = Senders::real(Arc::new(FakeEngine::new()), "studio").unwrap();
        let outgoing = Outgoing::Channel { name: "desk".to_string(), text: "x".to_string() };
        assert_eq!(senders.deliver(outgoing).await, Err(DeliveryError::Unreachable));
    }

    #[test]
    fn a_request_never_prints_its_address_or_its_key() {
        let request = WebhookRequest {
            url: "https://hooks.example.com/path-token-9f3k".to_string(),
            key: Some(Secret::new("whk_live_4c1d9e7a")),
            body: json!({}),
            wait: Duration::from_secs(10),
        };
        let printed = format!("{request:?}");
        assert!(!printed.contains("9f3k") && !printed.contains("hooks.example.com"), "{printed}");
        assert!(!printed.contains("whk_live"), "{printed}");
        assert!(printed.contains("has_key: true"), "{printed}");
    }
}
