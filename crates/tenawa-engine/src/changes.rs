//! The change subscription: a snapshot of this computer's terminals, then
//! every change in order. After a dropped connection the stream reconnects and
//! subscribes again on its own, and says so, so that a consumer always knows
//! when it may have missed something.

use crate::error::EngineError;
use crate::types::{Terminal, is_local_address};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

/// How a subscription behaves.
#[derive(Debug, Clone, PartialEq)]
pub struct SubscribeOptions {
    /// The engine's own filter for `events.subscribe` (`terminal`,
    /// `children_of`, `labels`), passed unchanged. `{}`: everything.
    pub params: Value,
    /// How long to wait before trying to connect again after a drop.
    pub retry_every: Duration,
    /// A connection that stays silent this long is treated as dropped (the
    /// engine sends a heartbeat every 15 s).
    pub silence_limit: Duration,
    /// How many changes may wait for the consumer. A consumer that falls
    /// further behind makes the engine send `missed` and a fresh snapshot.
    pub capacity: usize,
}

impl Default for SubscribeOptions {
    fn default() -> Self {
        SubscribeOptions {
            params: json!({}),
            retry_every: Duration::from_secs(1),
            silence_limit: Duration::from_secs(45),
            capacity: 256,
        }
    }
}

/// Why a snapshot arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotCause {
    /// The first snapshot of this subscription.
    Initial,
    /// The engine said this subscriber fell behind (`missed`).
    Missed,
    /// The connection dropped and was made again.
    Reconnected,
}

/// One change event, as the engine sent it.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineEvent {
    pub seq: u64,
    /// The engine's event type (`created`, `status`, `turn`, ...), unchanged.
    pub kind: String,
    /// The terminal it is about (`None` for events without one, like `doc`).
    pub terminal: Option<String>,
    /// The event's `data`, unchanged.
    pub data: Value,
    /// The event's whole `params`, unchanged.
    pub raw: Value,
}

/// One item of a change subscription. Only this computer's terminals appear.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// The complete state now. Replace what you know with it.
    Snapshot { seq: u64, terminals: Vec<Terminal>, cause: SnapshotCause },
    /// One change since the last snapshot.
    Event(EngineEvent),
    /// The engine cannot be reached right now. The stream keeps trying; the
    /// next item is a `Snapshot` with cause `Reconnected` (or `Initial` when
    /// there never was one).
    Disconnected { error: EngineError },
}

impl Change {
    /// True when changes may have happened that this stream did not deliver:
    /// what you know must be replaced by this snapshot, or is stale until the
    /// next one.
    pub fn may_have_missed(&self) -> bool {
        match self {
            Change::Snapshot { cause, .. } => *cause != SnapshotCause::Initial,
            Change::Event(_) => false,
            Change::Disconnected { .. } => true,
        }
    }
}

/// A change subscription as an asynchronous stream: `next().await` until
/// `None`. Dropping it ends the subscription.
#[derive(Debug)]
pub struct ChangeStream {
    receiver: mpsc::Receiver<Change>,
    task: Option<AbortHandle>,
}

impl ChangeStream {
    /// A stream fed through the returned sender (for engines that are not a
    /// socket, like the fake).
    pub fn channel(capacity: usize) -> (mpsc::Sender<Change>, ChangeStream) {
        let (sender, receiver) = mpsc::channel(capacity.max(1));
        (sender, ChangeStream { receiver, task: None })
    }

    /// The task that feeds this stream; it is stopped when the stream is dropped.
    pub(crate) fn own_task(&mut self, task: AbortHandle) {
        self.task = Some(task);
    }

    /// The next change. `None` once the subscription is over.
    pub async fn next(&mut self) -> Option<Change> {
        self.receiver.recv().await
    }
}

impl Drop for ChangeStream {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// Turns the engine's subscription messages into [`Change`] items: keeps only
/// this computer's terminals and drops events a snapshot already covers.
#[derive(Debug, Default)]
pub(crate) struct Translator {
    snapshot_seq: Option<u64>,
}

impl Translator {
    /// A snapshot: the result of `events.subscribe`, or the params of `missed`.
    pub(crate) fn snapshot(&mut self, body: &Value, cause: SnapshotCause) -> Result<Change, EngineError> {
        let seq = body.get("seq").and_then(Value::as_u64).unwrap_or_default();
        let terminals = listed_terminals(body)?;
        self.snapshot_seq = Some(seq);
        Ok(Change::Snapshot { seq, terminals, cause })
    }

    /// One notification from the engine. `None` for what a consumer must not
    /// see: heartbeats, events of other computers, events a snapshot covers.
    pub(crate) fn notification(&mut self, message: &Value) -> Result<Option<Change>, EngineError> {
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match message.get("method").and_then(Value::as_str) {
            Some("missed") => self.snapshot(&params, SnapshotCause::Missed).map(Some),
            Some("event") => Ok(self.event(params)),
            _ => Ok(None),
        }
    }

    fn event(&self, params: Value) -> Option<Change> {
        let seq = params.get("seq").and_then(Value::as_u64).unwrap_or_default();
        if self.snapshot_seq.is_some_and(|covered| seq <= covered) {
            return None;
        }
        let terminal = params.get("terminal").and_then(Value::as_str).map(str::to_string);
        let elsewhere = terminal.as_deref().is_some_and(|address| !is_local_address(address))
            || params.get("machine").is_some_and(|machine| !machine.is_null());
        if elsewhere {
            return None;
        }
        Some(Change::Event(EngineEvent {
            seq,
            kind: params.get("type").and_then(Value::as_str).unwrap_or_default().to_string(),
            terminal,
            data: params.get("data").cloned().unwrap_or(Value::Null),
            raw: params,
        }))
    }
}

/// This computer's terminals out of an answer that lists terminals: the
/// result of `terminal.list`, or a snapshot.
///
/// An answer that holds no list is not an empty list. Read as "no
/// terminals", it would make every session look ended to whoever asked, and
/// the ones that tidy up after ended sessions would forget every hidden and
/// mute mark. It is an answer that is not the documented protocol.
pub(crate) fn listed_terminals(body: &Value) -> Result<Vec<Terminal>, EngineError> {
    match body.get("terminals").and_then(Value::as_array) {
        Some(listed) => local_terminals(listed.clone()),
        None => Err(EngineError::Protocol("no list of terminals in an answer that lists them".to_string())),
    }
}

/// The typed records of this computer's terminals out of a list the engine
/// sent (which may also hold terminals of other computers it knows).
fn local_terminals(listed: Vec<Value>) -> Result<Vec<Terminal>, EngineError> {
    listed
        .into_iter()
        .filter(|record| record.get("address").and_then(Value::as_str).is_none_or(is_local_address))
        .map(Terminal::from_raw)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: u64, kind: &str, terminal: &str) -> Value {
        json!({"jsonrpc": "2.0", "method": "event",
            "params": {"seq": seq, "type": kind, "terminal": terminal, "data": {"turn": 2}}})
    }

    #[test]
    fn a_snapshot_holds_only_this_computers_terminals() {
        let mut translator = Translator::default();
        let change = translator
            .snapshot(
                &json!({"seq": 5, "channel": null, "terminals": [
                    {"address": "t1", "state": "live"},
                    {"address": "studio/t7", "state": "live"},
                    {"address": "t2", "state": "finished"}
                ]}),
                SnapshotCause::Initial,
            )
            .unwrap();
        let Change::Snapshot { seq, terminals, cause } = change else { panic!("not a snapshot") };
        assert_eq!((seq, cause), (5, SnapshotCause::Initial));
        let addresses: Vec<&str> = terminals.iter().map(|terminal| terminal.address.as_str()).collect();
        assert_eq!(addresses, ["t1", "t2"]);
    }

    #[test]
    fn a_snapshot_without_its_list_of_terminals_is_not_an_empty_snapshot() {
        let mut translator = Translator::default();
        for body in
            [json!({"seq": 5}), json!({"seq": 5, "terminals": null}), json!({"seq": 5, "terminals": {}})]
        {
            let refused = translator.snapshot(&body, SnapshotCause::Initial).unwrap_err();
            assert!(matches!(refused, EngineError::Protocol(_)), "{body}: {refused}");
        }
        // The same when the engine says "you fell behind" without the list.
        let missed = json!({"jsonrpc": "2.0", "method": "missed", "params": {"seq": 57}});
        assert!(matches!(translator.notification(&missed), Err(EngineError::Protocol(_))));
        // An engine that has no terminals says so with an empty list.
        let empty = translator.snapshot(&json!({"seq": 6, "terminals": []}), SnapshotCause::Initial).unwrap();
        assert!(matches!(empty, Change::Snapshot { seq: 6, ref terminals, .. } if terminals.is_empty()));
    }

    #[test]
    fn events_keep_the_engine_words_and_json() {
        let mut translator = Translator::default();
        let message = json!({"jsonrpc": "2.0", "method": "event", "params":
            {"seq": 9, "type": "brand_new_type", "terminal": "t1", "data": {"status": {"state": "pondering"}}}});
        let Some(Change::Event(event)) = translator.notification(&message).unwrap() else {
            panic!("not an event")
        };
        assert_eq!(event.seq, 9);
        assert_eq!(event.kind, "brand_new_type");
        assert_eq!(event.terminal.as_deref(), Some("t1"));
        assert_eq!(event.data, json!({"status": {"state": "pondering"}}));
        assert_eq!(event.raw, message["params"]);
    }

    #[test]
    fn events_of_other_computers_are_not_handed_up() {
        let mut translator = Translator::default();
        assert_eq!(translator.notification(&event(1, "status", "studio/t7")).unwrap(), None);
        let doc_elsewhere = json!({"method": "event", "params":
            {"seq": 2, "type": "doc", "machine": "studio", "data": {"name": "x", "version": 2}}});
        assert_eq!(translator.notification(&doc_elsewhere).unwrap(), None);
        let doc_here = json!({"method": "event", "params":
            {"seq": 3, "type": "doc", "data": {"name": "x", "version": 2}}});
        assert!(matches!(translator.notification(&doc_here).unwrap(), Some(Change::Event(_))));
        assert!(matches!(
            translator.notification(&event(4, "status", "t1")).unwrap(),
            Some(Change::Event(_))
        ));
    }

    #[test]
    fn heartbeats_are_not_changes() {
        let mut translator = Translator::default();
        let heartbeat = json!({"jsonrpc": "2.0", "method": "heartbeat", "params": {"seq": 42}});
        assert_eq!(translator.notification(&heartbeat).unwrap(), None);
    }

    #[test]
    fn missed_is_a_fresh_snapshot_and_older_events_are_dropped() {
        let mut translator = Translator::default();
        translator.snapshot(&json!({"seq": 10, "terminals": []}), SnapshotCause::Initial).unwrap();
        assert!(translator.notification(&event(11, "turn", "t1")).unwrap().is_some());

        let missed = json!({"jsonrpc": "2.0", "method": "missed",
            "params": {"seq": 57, "terminals": [{"address": "t1"}]}});
        let change = translator.notification(&missed).unwrap().unwrap();
        assert!(change.may_have_missed());
        let Change::Snapshot { seq, terminals, cause } = change else { panic!("not a snapshot") };
        assert_eq!((seq, cause, terminals.len()), (57, SnapshotCause::Missed, 1));

        // Not above the snapshot: already part of it.
        assert_eq!(translator.notification(&event(50, "turn", "t1")).unwrap(), None);
        assert_eq!(translator.notification(&event(57, "turn", "t1")).unwrap(), None);
        assert!(translator.notification(&event(58, "turn", "t1")).unwrap().is_some());
    }

    #[tokio::test]
    async fn a_stream_with_no_room_asked_for_still_holds_one_change() {
        let (sender, mut stream) = ChangeStream::channel(0);
        sender.send(Change::Disconnected { error: EngineError::down("gone") }).await.unwrap();
        assert!(matches!(stream.next().await, Some(Change::Disconnected { .. })));
        drop(sender);
        assert_eq!(stream.next().await, None);
    }

    #[test]
    fn only_the_first_snapshot_cannot_have_missed_anything() {
        let snapshot = |cause| Change::Snapshot { seq: 0, terminals: Vec::new(), cause };
        assert!(!snapshot(SnapshotCause::Initial).may_have_missed());
        assert!(snapshot(SnapshotCause::Missed).may_have_missed());
        assert!(snapshot(SnapshotCause::Reconnected).may_have_missed());
        assert!(Change::Disconnected { error: EngineError::down("gone") }.may_have_missed());
    }
}
