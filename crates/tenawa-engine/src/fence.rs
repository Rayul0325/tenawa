//! The fence of a service that serves only its own computer (decisions 0102 and 0116): a
//! wrapper around the one engine handle that lets through the fourteen engine methods such a
//! service needs and refuses every other method and the attach stream before anything is
//! sent. The change subscription passes (the alert watcher follows the engine by it, decision
//! 0118): it reads what the engine says of changes and changes nothing.
//!
//! The fourteen: `hello` and `rpc.discover` (what the engine is), `terminal.list`,
//! `terminal.get` and `terminal.read` (what the sessions are and show), `terminal.send`,
//! `terminal.keys` and `terminal.interrupt` (text, keys and the stop key into a session),
//! `terminal.label` (the marks a tool leaves on a session), `terminal.kill` (ending a
//! session), `terminal.rm` (removing the record of an ended one), `terminal.run` (a new
//! session, decision 0117), `terminal.wait` (the short look at whether what was started ended
//! at once) and `machine.exec` (git, for a new branch). The fence sees the name
//! of a method and nothing else: what each is sent for, and for which session, is held by
//! the tools' tests and the service's own tests.
//!
//! Not sent: `terminal.keep`, the file transfer methods, everything of the server, and the attach.
//! (`events.subscribe` goes only as a subscription, never as a call.)

use crate::attach::{AttachRequest, Attachment};
use crate::changes::{ChangeStream, SubscribeOptions};
use crate::engine::{BoxFuture, Engine};
use crate::error::EngineError;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// The engine methods a service that serves only its own computer sends.
pub const LOCAL_METHODS: [&str; 14] = [
    "hello",
    "rpc.discover",
    "terminal.list",
    "terminal.get",
    "terminal.read",
    "terminal.rm",
    "terminal.send",
    "terminal.keys",
    "terminal.interrupt",
    "terminal.kill",
    "terminal.label",
    "terminal.run",
    "terminal.wait",
    "machine.exec",
];

/// The engine of a service that serves only its own computer: `inner`, behind the fence.
#[derive(Clone)]
pub struct LocalEngine {
    inner: Arc<dyn Engine>,
}

impl LocalEngine {
    /// Put the fence around `inner`.
    pub fn new(inner: Arc<dyn Engine>) -> LocalEngine {
        LocalEngine { inner }
    }
}

impl Engine for LocalEngine {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        if !LOCAL_METHODS.contains(&method) {
            let refused = EngineError::NotSent { method: method.to_string() };
            return Box::pin(async move { Err(refused) });
        }
        self.inner.call(method, params, timeout)
    }

    fn subscribe(&self, options: SubscribeOptions) -> ChangeStream {
        self.inner.subscribe(options)
    }

    fn attach(&self, _request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>> {
        Box::pin(async { Err(EngineError::NotSent { method: "terminal.attach".to_string() }) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeEngine;
    use serde_json::json;

    fn fenced() -> (Arc<FakeEngine>, LocalEngine) {
        let fake = Arc::new(FakeEngine::new());
        (fake.clone(), LocalEngine::new(fake))
    }

    #[tokio::test]
    async fn the_listed_methods_go_through_to_the_engine() {
        // The list, written out: the constant is what the fence holds, this is what it must hold.
        assert_eq!(
            LOCAL_METHODS,
            [
                "hello",
                "rpc.discover",
                "terminal.list",
                "terminal.get",
                "terminal.read",
                "terminal.rm",
                "terminal.send",
                "terminal.keys",
                "terminal.interrupt",
                "terminal.kill",
                "terminal.label",
                "terminal.run",
                "terminal.wait",
                "machine.exec",
            ]
        );
        let (fake, engine) = fenced();
        let address = fake.add_terminal(json!({"status": "idle"}));
        for method in LOCAL_METHODS {
            let params = match method {
                "hello" | "rpc.discover" | "terminal.list" => json!({}),
                _ => json!({"terminal": address}),
            };
            // What the engine answers is not the matter here: that it was asked is.
            let _ = engine.call(method, params, None).await;
        }
        let asked: Vec<String> = fake.calls().into_iter().map(|call| call.method).collect();
        assert_eq!(asked, LOCAL_METHODS);
    }

    #[tokio::test]
    async fn every_other_method_is_refused_in_words_and_nothing_is_sent() {
        let (fake, engine) = fenced();
        for method in [
            "terminal.press",
            "machine.add",
            "machine.connect",
            "terminal.keep",
            "terminal.put_begin",
            "terminal.attach",
            "events.subscribe",
            "server.stop",
            "server.restart",
            "terminal.listx",
            "",
        ] {
            let error = engine.call(method, json!({}), None).await.unwrap_err();
            assert!(
                matches!(&error, EngineError::NotSent { method: refused } if refused == method),
                "{method}: {error}"
            );
            assert!(
                error.to_string().contains("not sent by a service that serves only this computer"),
                "{method}: {error}"
            );
        }
        assert!(fake.calls().is_empty(), "something reached the engine: {:?}", fake.calls());
    }

    #[tokio::test]
    async fn a_subscription_is_the_engines_and_an_attach_is_refused() {
        let (fake, engine) = fenced();
        let mut stream = engine.subscribe(SubscribeOptions::default());
        let first = tokio::time::timeout(Duration::from_secs(5), stream.next()).await;
        assert!(matches!(first, Ok(Some(_))), "the subscription said nothing");
        let address = fake.add_terminal(json!({}));
        fake.set_status(&address, Some(json!({"state": "blocked"})));
        let next = tokio::time::timeout(Duration::from_secs(5), stream.next()).await;
        assert!(matches!(next, Ok(Some(_))), "what changed in the engine did not arrive");
        let attached = engine.attach(AttachRequest::new("1", 80, 24)).await;
        assert!(matches!(attached, Err(EngineError::NotSent { .. })), "an attach went through");
        assert!(fake.calls().is_empty());
    }
}
