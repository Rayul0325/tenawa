//! The first question of an agent that reports no status, told by its
//! screen.
//!
//! Some agents ask their first question (a folder to trust, a login, a
//! consent) before they report any status: the row stays `unknown` while a
//! person is needed. A definition that knows how such a question looks
//! lists it (`[[screens]]`, see `tenawa_agents::ScreenPattern`); this module
//! reads the visible screen of such a session and, when the question is
//! on it, turns the row into `blocked` with the kind of the question.
//!
//! What this does and does not do, each of it held by a test:
//!
//! - Only a row that is `unknown` is ever read. A state the agent reported
//!   (`idle` included) always wins.
//! - A hidden session's screen is never read, on any path: the candidates
//!   are chosen before anything is read, from rows that are known not to be
//!   hidden, so that neither the answer nor the time a call takes says
//!   anything about a hidden session.
//! - At most [`QUESTIONS_PER_CALL`] screens are read per call, and none after
//!   [`QUESTIONS_BUDGET`] is used. They bound the cost of a call, not who is
//!   read: that is decided before any read (see above). A candidate that is
//!   not read keeps what was last found for it (kept in memory only, never on
//!   disk); candidates that were read longest ago come first, so that none is
//!   skipped for good. A read that fails, or that the budget cuts off, counts
//!   as a try: the candidate goes to the back of the line and keeps what was
//!   found before, so that one screen that never answers cannot keep the
//!   others from being read.
//! - Screen text is matched and dropped. It is not kept, logged, recorded or
//!   put on any row; the only thing that stays is the kind of the question
//!   (or that there was none).
//! - The row carries the inside mark `told_by_screen`, which no caller sees:
//!   the alert rules use it to know that such a wait is no proof that the
//!   session was busy.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use tenawa_agents::AgentSet;
use tenawa_engine::{Engine, EngineExt};
use tenawa_session::{SessionRow, SessionState, WaitKind};

/// How many screens one call reads at most.
pub const QUESTIONS_PER_CALL: usize = 8;

/// How long one call may spend reading screens. A screen that is not read
/// by then is left as it was last found.
pub const QUESTIONS_BUDGET: Duration = Duration::from_secs(2);

/// After this many tries in a row that gave no screen, what was remembered of
/// a session is dropped (it is `unknown` again) until a read succeeds: a
/// question that cannot be looked at any more is not said to be open for ever.
pub const TRIES_WITHOUT_A_SCREEN: u8 = 3;

/// What was last found on one candidate's screen.
#[derive(Debug, Clone, Copy)]
struct Found {
    /// The kind of the question that was on the screen, or none.
    kind: Option<WaitKind>,
    /// When it was read, as a count of the reads of this memory.
    at: u64,
    /// How many tries in a row gave no screen (the read failed or was cut off).
    failed: u8,
}

#[derive(Debug, Default)]
struct Inner {
    found: BTreeMap<String, Found>,
    reads: u64,
}

/// What the service remembers between two calls: for each candidate, what
/// was last found on its screen. In memory only; a session is dropped from
/// it as soon as it is no candidate (it reports a state, is hidden or is
/// gone).
#[derive(Debug, Default)]
pub struct ScreenMemory {
    inner: Mutex<Inner>,
}

impl ScreenMemory {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The kind found last for `address`, if a question was.
    fn kind_of(&self, address: &str) -> Option<WaitKind> {
        self.lock().found.get(address).and_then(|found| found.kind)
    }

    /// Forget every address that is not in `keep`.
    fn keep_only(&self, keep: &BTreeSet<&str>) {
        self.lock().found.retain(|address, _| keep.contains(address.as_str()));
    }

    fn forget(&self, address: &str) {
        self.lock().found.remove(address);
    }

    fn found(&self, address: &str, kind: Option<WaitKind>) {
        let mut inner = self.lock();
        inner.reads += 1;
        let at = inner.reads;
        inner.found.insert(address.to_string(), Found { kind, at, failed: 0 });
    }

    /// `address` was tried and its screen could not be read (the read failed,
    /// or the budget cut it off): it counts as read now, and what was found
    /// for it before (nothing, for one that was never read) stands, until
    /// [`TRIES_WITHOUT_A_SCREEN`] tries in a row have given no screen.
    fn tried(&self, address: &str) {
        let mut inner = self.lock();
        inner.reads += 1;
        let at = inner.reads;
        let found = inner.found.entry(address.to_string()).or_insert(Found { kind: None, at, failed: 0 });
        found.at = at;
        found.failed = found.failed.saturating_add(1);
        if found.failed >= TRIES_WITHOUT_A_SCREEN {
            found.kind = None;
        }
    }

    /// When `address` was read last: 0 for never.
    fn read_at(&self, address: &str) -> u64 {
        self.lock().found.get(address).map_or(0, |found| found.at)
    }

    /// How many addresses are remembered (for the tests of this crate).
    #[cfg(test)]
    fn len(&self) -> usize {
        self.lock().found.len()
    }
}

/// Whether `row` may have its screen read: running without any status of its
/// own, an agent whose definition lists questions, and surely not hidden.
fn is_candidate(row: &SessionRow, definitions: &AgentSet) -> bool {
    // `Some(false)` and nothing else: a row that does not say is not read.
    row.hidden == Some(false)
        && row.state == SessionState::Unknown
        && row
            .agent
            .as_deref()
            .and_then(|name| definitions.get(name))
            .is_some_and(|definition| !definition.screens.is_empty())
}

/// The questions on the screens of `rows`: for each session whose screen
/// shows a first question of its agent, the kind of that question.
///
/// `rows` are rows built for an inside caller. With `whole_list` the rows
/// are all the sessions of the computer, and what the memory holds of any
/// other address is dropped; without it only the rows given are looked at.
pub(crate) async fn questions_on_screens(
    engine: &dyn Engine,
    definitions: &AgentSet,
    memory: &ScreenMemory,
    rows: &[SessionRow],
    whole_list: bool,
) -> BTreeMap<String, WaitKind> {
    let mut candidates: Vec<&SessionRow> = rows.iter().filter(|row| is_candidate(row, definitions)).collect();
    if whole_list {
        memory.keep_only(&candidates.iter().map(|row| row.id.as_str()).collect());
    } else {
        for row in rows.iter().filter(|row| !is_candidate(row, definitions)) {
            memory.forget(&row.id);
        }
    }
    // Never read first, then the one read the longest ago.
    candidates.sort_by_key(|row| memory.read_at(&row.id));
    // The reads one after the other, all of them within the budget: what a
    // read that is cut off by it would have found is not known, and what
    // was found for that session before stands. The one being read when the
    // budget ends is the one that was not answering: it is marked as tried.
    const NONE: usize = usize::MAX;
    let in_flight = AtomicUsize::new(NONE);
    let reading = async {
        for (at, row) in candidates.iter().enumerate().take(QUESTIONS_PER_CALL) {
            let Some(definition) = row.agent.as_deref().and_then(|name| definitions.get(name)) else {
                continue;
            };
            in_flight.store(at, Ordering::Relaxed);
            // The visible screen only: no lines of history.
            match engine.read(&row.id, 0).await {
                Ok(read) => memory.found(&row.id, definition.screen_question(&read.text)),
                // Not readable now (it ended, or the engine refused): a try.
                Err(_) => memory.tried(&row.id),
            }
            in_flight.store(NONE, Ordering::Relaxed);
        }
    };
    if tokio::time::timeout(QUESTIONS_BUDGET, reading).await.is_err()
        && let Some(row) = candidates.get(in_flight.load(Ordering::Relaxed))
    {
        memory.tried(&row.id);
    }
    candidates.iter().filter_map(|row| memory.kind_of(&row.id).map(|kind| (row.id.clone(), kind))).collect()
}

/// Turn the rows whose first question was told into `blocked` (see
/// [`questions_on_screens`]). `told` holds only addresses of rows that were
/// `unknown` when the screens were read, and the rows given here are built
/// from the same list of the engine, so no state is looked at again.
pub(crate) fn apply(rows: &mut [SessionRow], told: &BTreeMap<String, WaitKind>) {
    for row in rows {
        if let Some(kind) = told.get(&row.id) {
            row.state = SessionState::Blocked;
            row.wait_kind = Some(*kind);
            row.told_by_screen = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tenawa_engine::fake::FakeEngine;

    const TRUST: &str = "Trust this folder?\n\n› 1. Trust and continue\n  2. Back\n";

    #[test]
    fn memory_forgets_what_is_no_candidate() {
        let memory = ScreenMemory::default();
        memory.found("t1", Some(WaitKind::Auth));
        memory.found("t2", None);
        assert_eq!(memory.len(), 2);
        assert_eq!(memory.kind_of("t1"), Some(WaitKind::Auth));
        assert_eq!(memory.kind_of("t2"), None);
        memory.keep_only(&BTreeSet::from(["t2"]));
        assert_eq!(memory.len(), 1);
        assert_eq!(memory.kind_of("t1"), None);
        memory.forget("t2");
        assert_eq!(memory.len(), 0);
        assert_eq!(memory.read_at("t9"), 0);
    }

    #[test]
    fn a_try_goes_to_the_back_of_the_line_and_keeps_what_was_found() {
        let memory = ScreenMemory::default();
        memory.found("t1", Some(WaitKind::Auth));
        memory.found("t2", None);
        let (first, second) = (memory.read_at("t1"), memory.read_at("t2"));
        assert!(first < second);
        memory.tried("t1");
        assert!(memory.read_at("t1") > second, "it was the oldest, and is the newest now");
        assert_eq!(memory.kind_of("t1"), Some(WaitKind::Auth), "what was found stands");
        // A session that was never read is remembered as tried, with no question.
        memory.tried("t3");
        assert!(memory.read_at("t3") > memory.read_at("t1"));
        assert_eq!(memory.kind_of("t3"), None);
        assert_eq!(memory.len(), 3);
    }

    fn row(id: &str, hidden: bool, state: &str) -> SessionRow {
        serde_json::from_value(json!({
            "id": id, "host": "lab", "name": null, "title": "", "folder": "/work/example",
            "program": "codex", "agent": "codex", "state": state, "wait_kind": null, "msg": "",
            "turn": 0, "unseen": false, "muted": false, "kept": false, "hidden": hidden,
            "origin": "opened", "parent": null, "since": null
        }))
        .unwrap()
    }

    fn engine_with(count: usize) -> (FakeEngine, Vec<String>) {
        let engine = FakeEngine::new();
        let addresses = (0..count)
            .map(|n| {
                let address = engine.add_terminal(json!({
                    "name": format!("s{n}"), "cwd": "/work/example",
                    "foreground": {"name": "codex", "argv": ["codex"], "cwd": "/work/example", "pid": 7}
                }));
                engine.set_screen(&address, TRUST);
                address
            })
            .collect();
        (engine, addresses)
    }

    /// What the service remembers is bounded by the sessions that can be read
    /// now: a call over the whole list drops every address that is no
    /// candidate any more (hidden, reporting a state, or gone from the list),
    /// without reading anything again.
    #[tokio::test]
    async fn a_call_over_the_whole_list_keeps_only_the_live_candidates() {
        let (engine, addresses) = engine_with(4);
        let definitions = AgentSet::builtin();
        let memory = ScreenMemory::default();
        let rows: Vec<SessionRow> = addresses.iter().map(|id| row(id, false, "unknown")).collect();
        let told = questions_on_screens(&engine, &definitions, &memory, &rows, true).await;
        assert_eq!(told.len(), 4);
        assert_eq!(memory.len(), 4);
        let reads = engine.calls_of("terminal.read").len();

        // One is hidden, one reports a state, one is gone from the list.
        let rows = [
            row(&addresses[0], true, "unknown"),
            row(&addresses[1], false, "working"),
            row(&addresses[2], false, "unknown"),
        ];
        let told = questions_on_screens(&engine, &definitions, &memory, &rows, true).await;
        assert_eq!(memory.len(), 1, "only the one that can still be read is remembered");
        assert_eq!(told.keys().collect::<Vec<_>>(), [&addresses[2]]);
        assert_eq!(engine.calls_of("terminal.read").len(), reads + 1, "and it was read again");

        // Nothing left: nothing remembered.
        questions_on_screens(&engine, &definitions, &memory, &[], true).await;
        assert_eq!(memory.len(), 0);
    }

    fn refusal() -> tenawa_engine::EngineError {
        tenawa_engine::EngineError::Refused(tenawa_engine::Refusal {
            code: -32000,
            kind: Some("gone".to_string()),
            message: "no screen today".to_string(),
            hint: None,
            raw: json!({}),
        })
    }

    /// A screen the engine will not give is a try: the session is no longer the
    /// one that was read longest ago (never), what was found stands, and the
    /// ones after it in the line are read.
    #[tokio::test]
    async fn a_read_the_engine_refuses_is_a_try_and_the_next_one_is_read() {
        let (engine, addresses) = engine_with(2);
        let definitions = AgentSet::builtin();
        let memory = ScreenMemory::default();
        let rows: Vec<SessionRow> = addresses.iter().map(|id| row(id, false, "unknown")).collect();
        engine.fail_next("terminal.read", refusal());
        let told = questions_on_screens(&engine, &definitions, &memory, &rows, true).await;
        let tried: Vec<&String> =
            addresses.iter().filter(|id| memory.read_at(id) > 0 && !told.contains_key(*id)).collect();
        assert_eq!(tried.len(), 1, "one was refused and is remembered as tried, with no question");
        assert_eq!(told.len(), 1, "the other was read and its question told");
        assert!(addresses.iter().all(|id| memory.read_at(id) > 0), "both count as read");
        // And what was found before a refusal stands.
        engine.fail_next("terminal.read", refusal());
        let told = questions_on_screens(&engine, &definitions, &memory, &rows, true).await;
        assert_eq!(
            told.len(),
            1,
            "the one refused now keeps what it had: nothing for the first, the question for the other"
        );
    }

    /// What is remembered of a session whose screen cannot be read is not
    /// said for ever: after [`TRIES_WITHOUT_A_SCREEN`] tries in a row that gave
    /// no screen the question is dropped, and a read that succeeds counts again.
    #[tokio::test]
    async fn a_question_is_dropped_after_so_many_tries_in_a_row_that_gave_no_screen() {
        let (engine, addresses) = engine_with(1);
        let definitions = AgentSet::builtin();
        let memory = ScreenMemory::default();
        let rows = [row(&addresses[0], false, "unknown")];
        let told = questions_on_screens(&engine, &definitions, &memory, &rows, true).await;
        assert_eq!(told.len(), 1, "the question was read");
        for tried in 1..=TRIES_WITHOUT_A_SCREEN {
            engine.fail_next("terminal.read", refusal());
            let told = questions_on_screens(&engine, &definitions, &memory, &rows, true).await;
            let open = usize::from(tried < TRIES_WITHOUT_A_SCREEN);
            assert_eq!(told.len(), open, "after {tried} tries in a row without a screen");
        }
        // A screen that is read again is told again, and the count starts over.
        let told = questions_on_screens(&engine, &definitions, &memory, &rows, true).await;
        assert_eq!(told.len(), 1);
        for _ in 1..TRIES_WITHOUT_A_SCREEN {
            engine.fail_next("terminal.read", refusal());
            let told = questions_on_screens(&engine, &definitions, &memory, &rows, true).await;
            assert_eq!(told.len(), 1, "two tries are not enough after a read that worked");
        }
    }

    /// A call over some rows only (the state after a sending) drops the ones
    /// it is given that are no candidates, and leaves every other address.
    #[tokio::test]
    async fn a_call_over_some_rows_forgets_only_those_rows() {
        let (engine, addresses) = engine_with(3);
        let definitions = AgentSet::builtin();
        let memory = ScreenMemory::default();
        let rows: Vec<SessionRow> = addresses.iter().map(|id| row(id, false, "unknown")).collect();
        questions_on_screens(&engine, &definitions, &memory, &rows, true).await;
        assert_eq!(memory.len(), 3);
        let some = [row(&addresses[0], true, "unknown")];
        let told = questions_on_screens(&engine, &definitions, &memory, &some, false).await;
        assert!(told.is_empty());
        assert_eq!(memory.len(), 2, "the hidden one is forgotten, the two not asked about stay");
    }
}
