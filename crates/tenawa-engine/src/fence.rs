//! The fence of a service that only reads (decision 0102): a wrapper around the one engine
//! handle that lets through the six engine methods such a service needs and refuses every other
//! method, the change subscription and the attach stream, before anything is sent.
//!
//! The six: `hello` and `rpc.discover` (what the engine is), `terminal.list`, `terminal.get`
//! and `terminal.read` (what the sessions are and show), and `terminal.rm`. That last one
//! removes the record of an ended session; the service sends it only for the records of
//! sessions that ended hidden (the retention rule), which the fence cannot see: the name of the
//! method is what it holds, and the service's own tests hold what it is sent for.

use crate::attach::{AttachRequest, Attachment};
use crate::changes::{ChangeStream, SubscribeOptions};
use crate::engine::{BoxFuture, Engine};
use crate::error::EngineError;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// The engine methods a read-only service sends.
pub const READ_ONLY_METHODS: [&str; 6] =
    ["hello", "rpc.discover", "terminal.list", "terminal.get", "terminal.read", "terminal.rm"];

/// The engine of a service that only reads: `inner`, behind the fence.
#[derive(Clone)]
pub struct ReadOnlyEngine {
    inner: Arc<dyn Engine>,
}

impl ReadOnlyEngine {
    /// Put the fence around `inner`.
    pub fn new(inner: Arc<dyn Engine>) -> ReadOnlyEngine {
        ReadOnlyEngine { inner }
    }
}

impl Engine for ReadOnlyEngine {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        timeout: Option<Duration>,
    ) -> BoxFuture<'a, Result<Value, EngineError>> {
        if !READ_ONLY_METHODS.contains(&method) {
            let refused = EngineError::ReadOnly { method: method.to_string() };
            return Box::pin(async move { Err(refused) });
        }
        self.inner.call(method, params, timeout)
    }

    fn subscribe(&self, _options: SubscribeOptions) -> ChangeStream {
        // A subscription that is over at once: nothing is sent to the engine.
        let (sender, stream) = ChangeStream::channel(1);
        drop(sender);
        stream
    }

    fn attach(&self, _request: AttachRequest) -> BoxFuture<'_, Result<Attachment, EngineError>> {
        Box::pin(async { Err(EngineError::ReadOnly { method: "terminal.attach".to_string() }) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeEngine;
    use serde_json::json;

    fn fenced() -> (Arc<FakeEngine>, ReadOnlyEngine) {
        let fake = Arc::new(FakeEngine::new());
        (fake.clone(), ReadOnlyEngine::new(fake))
    }

    #[tokio::test]
    async fn the_six_methods_go_through_to_the_engine() {
        // The six, written out: the constant is what the fence holds, this is what it must hold.
        assert_eq!(
            READ_ONLY_METHODS,
            ["hello", "rpc.discover", "terminal.list", "terminal.get", "terminal.read", "terminal.rm"]
        );
        let (fake, engine) = fenced();
        let address = fake.add_terminal(json!({"status": "idle"}));
        for method in READ_ONLY_METHODS {
            let params = match method {
                "terminal.get" | "terminal.read" | "terminal.rm" => json!({"terminal": address}),
                _ => json!({}),
            };
            // What the engine answers is not the matter here: that it was asked is.
            let _ = engine.call(method, params, None).await;
        }
        let asked: Vec<String> = fake.calls().into_iter().map(|call| call.method).collect();
        assert_eq!(asked, READ_ONLY_METHODS);
    }

    #[tokio::test]
    async fn every_other_method_is_refused_in_words_and_nothing_is_sent() {
        let (fake, engine) = fenced();
        for method in [
            "terminal.send",
            "terminal.run",
            "terminal.press",
            "terminal.interrupt",
            "terminal.kill",
            "terminal.wait",
            "terminal.put_begin",
            "server.stop",
            "server.restart",
            "terminal.listx",
            "",
        ] {
            let error = engine.call(method, json!({}), None).await.unwrap_err();
            assert!(
                matches!(&error, EngineError::ReadOnly { method: refused } if refused == method),
                "{method}: {error}"
            );
            assert!(error.to_string().contains("not sent by a read-only service"), "{method}: {error}");
        }
        assert!(fake.calls().is_empty(), "something reached the engine: {:?}", fake.calls());
    }

    #[tokio::test]
    async fn a_subscription_is_over_at_once_and_an_attach_is_refused() {
        let (fake, engine) = fenced();
        let mut stream = engine.subscribe(SubscribeOptions::default());
        let next = tokio::time::timeout(Duration::from_secs(5), stream.next()).await;
        assert!(matches!(next, Ok(None)), "the subscription went on");
        let attached = engine.attach(AttachRequest::new("1", 80, 24)).await;
        assert!(matches!(attached, Err(EngineError::ReadOnly { .. })), "an attach went through");
        assert!(fake.calls().is_empty());
    }
}
