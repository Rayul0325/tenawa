#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The rules of section 9 on the deciding side alone: a fake clock, a fake
//! ledger and fake receivers. Nothing here sleeps or touches a file.

use std::collections::{BTreeMap, BTreeSet};
use tenawa_alerts::{
    Action, Decider, EXIT_GRACE_SECONDS, SendId, SessionChange, SessionFacts, SessionNow, Standing,
};
use tenawa_session::{SessionState, WaitKind};
use tenawa_store::chrono::{DateTime, TimeDelta, Utc};
use tenawa_store::{Alert, AlertKind, AlertSettings, AlertTarget, DeliveryError, TargetKind};

const HOST: &str = "studio";
/// How long a silent session is given before its exit is born, in seconds.
const GRACE: i64 = EXIT_GRACE_SECONDS as i64;
const ALL: [AlertKind; 4] = [AlertKind::NeedsYou, AlertKind::Error, AlertKind::Done, AlertKind::Exited];
const URGENT: [AlertKind; 2] = [AlertKind::NeedsYou, AlertKind::Error];

fn start() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-03-01T10:00:00Z").unwrap().with_timezone(&Utc)
}

fn target(id: &str, kind: TargetKind, value: &str, kinds: &[AlertKind]) -> AlertTarget {
    AlertTarget {
        target_id: id.to_string(),
        kind,
        value: value.to_string(),
        kinds: kinds.iter().copied().collect(),
        has_key: false,
        added_at: start(),
        added_by: "cli".to_string(),
        last_ok_at: None,
        last_error: None,
    }
}

fn webhook(id: &str, kinds: &[AlertKind]) -> AlertTarget {
    target(id, TargetKind::Webhook, &format!("https://hooks.example.com/{id}"), kinds)
}

fn terminal(id: &str, session: &str, kinds: &[AlertKind]) -> AlertTarget {
    target(id, TargetKind::Terminal, session, kinds)
}

fn facts(state: SessionState, turn: u64) -> SessionFacts {
    SessionFacts {
        name: Some("api".to_string()),
        title: "claude".to_string(),
        wait_kind: (state == SessionState::Blocked).then_some(WaitKind::Permission),
        state,
        msg: "wants to run a command".to_string(),
        turn,
        standing: Standing::Watched,
        muted: false,
        told_by_screen: false,
    }
}

fn quiet(turn: u64) -> SessionFacts {
    SessionFacts { standing: Standing::Quiet, msg: String::new(), ..facts(SessionState::None, turn) }
}

/// One message a fake receiver got (or refused).
#[derive(Debug, Clone)]
struct Sent {
    at: DateTime<Utc>,
    target_id: String,
    alerts: Vec<Alert>,
    ok: bool,
}

impl Sent {
    fn seqs(&self) -> Vec<u64> {
        self.alerts.iter().map(|alert| alert.seq).collect()
    }
}

struct Bench {
    decider: Decider,
    now: DateTime<Utc>,
    ledger: Vec<Alert>,
    /// Targets whose receiver fails, and how.
    failing: BTreeMap<String, DeliveryError>,
    sent: Vec<Sent>,
    refused: Vec<(DateTime<Utc>, String, DeliveryError)>,
    notes: Vec<String>,
    /// When set, a message handed out is not answered: it stays under way
    /// (in `under_way`) until the test answers it.
    leave_unanswered: bool,
    /// What was handed out and not answered: the number, the target and
    /// the `seq` of the alerts it carries.
    under_way: Vec<(SendId, String, Vec<u64>)>,
    /// What the decider called back.
    recalled: Vec<SendId>,
}

impl Bench {
    fn new(targets: Vec<AlertTarget>) -> Bench {
        let mut decider = Decider::new(HOST, AlertSettings::default());
        decider.set_targets(targets);
        Bench {
            decider,
            now: start(),
            ledger: Vec::new(),
            failing: BTreeMap::new(),
            sent: Vec::new(),
            refused: Vec::new(),
            notes: Vec::new(),
            leave_unanswered: false,
            under_way: Vec::new(),
            recalled: Vec::new(),
        }
    }

    /// Do everything that is due now: write to the fake ledger, hand the
    /// messages to the fake receivers and report back how each one went.
    fn run(&mut self) {
        for _ in 0..50 {
            let actions = self.decider.work(self.now);
            if actions.is_empty() {
                return;
            }
            for action in actions {
                match action {
                    Action::Record { token, alert } => {
                        let alert = Alert {
                            seq: self.ledger.len() as u64 + 1,
                            at: alert.at,
                            kind: alert.kind,
                            wait_kind: alert.wait_kind,
                            id: alert.id,
                            host: alert.host,
                            name: alert.name,
                            title: alert.title,
                            msg: alert.msg,
                            turn: alert.turn,
                            reminder: alert.reminder,
                            after_restart: alert.after_restart,
                        };
                        self.ledger.push(alert.clone());
                        self.decider.recorded(token, alert);
                    }
                    Action::Recall { send } => self.recalled.push(send),
                    Action::Send { send, target, alerts } => {
                        if self.leave_unanswered {
                            let seqs = alerts.iter().map(|alert| alert.seq).collect();
                            self.under_way.push((send, target.target_id.clone(), seqs));
                            continue;
                        }
                        let outcome = match self.failing.get(&target.target_id) {
                            Some(error) => Err(*error),
                            None => Ok(()),
                        };
                        self.sent.push(Sent {
                            at: self.now,
                            target_id: target.target_id.clone(),
                            alerts,
                            ok: outcome.is_ok(),
                        });
                        self.decider.delivered(send, outcome, self.now);
                    }
                    Action::Refused { target_id, error } => self.refused.push((self.now, target_id, error)),
                    Action::Note(line) => self.notes.push(line),
                }
            }
        }
        panic!("the decider never became quiet");
    }

    fn change(&mut self, id: &str, now: SessionNow, at_start: bool) {
        self.decider.session_changed(
            SessionChange { host: HOST.to_string(), id: id.to_string(), now, at_start },
            self.now,
        );
        self.run();
    }

    /// "This session is now in this state."
    fn feed(&mut self, id: &str, facts: SessionFacts) {
        self.change(id, SessionNow::Running(facts), false);
    }

    fn end(&mut self, id: &str) {
        self.change(id, SessionNow::Ended, false);
    }

    /// Move the clock and do what became due, second by second.
    fn pass(&mut self, seconds: i64) {
        for _ in 0..seconds {
            self.now += TimeDelta::seconds(1);
            self.run();
        }
    }

    fn kinds(&self) -> Vec<AlertKind> {
        self.ledger.iter().map(|alert| alert.kind).collect()
    }

    fn sent_to(&self, target_id: &str) -> Vec<Sent> {
        self.sent.iter().filter(|sent| sent.target_id == target_id).cloned().collect()
    }

    /// Seconds after the start at which something was handed to `target_id`.
    fn times(&self, target_id: &str) -> Vec<i64> {
        self.sent_to(target_id).iter().map(|sent| (sent.at - start()).num_seconds()).collect()
    }
}

fn everything() -> Bench {
    Bench::new(vec![webhook("w", &ALL)])
}

// ---- 9.2 the kinds ---------------------------------------------------------

#[test]
fn needs_you_is_born_every_time_blocked_is_entered() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Working, 0));
    assert!(bench.ledger.is_empty());
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.feed("t1", facts(SessionState::Blocked, 2));
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou, AlertKind::NeedsYou]);
    let first = &bench.ledger[0];
    assert_eq!((first.seq, first.id.as_str(), first.host.as_str()), (1, "t1", HOST));
    assert_eq!(first.wait_kind.as_deref(), Some("permission"));
    assert_eq!(first.name.as_deref(), Some("api"));
    assert_eq!(first.title.as_deref(), Some("claude"));
    assert_eq!(first.msg.as_deref(), Some("wants to run a command"));
    assert_eq!(first.turn, Some(1));
    assert!(!first.reminder && !first.after_restart);
    assert_eq!(bench.ledger[1].seq, 2);
    assert_eq!(bench.ledger[1].turn, Some(2));
}

#[test]
fn a_new_stop_whose_middle_was_never_seen_is_still_a_new_alert() {
    // blocked, answered, blocked again between two looks: the turn moved on.
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.feed("t1", facts(SessionState::Blocked, 2));
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou, AlertKind::NeedsYou]);
}

#[test]
fn error_is_born_every_time_error_is_entered() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Working, 0));
    bench.feed("t1", facts(SessionState::Error, 1));
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.feed("t1", facts(SessionState::Error, 2));
    assert_eq!(bench.kinds(), [AlertKind::Error, AlertKind::Error]);
    assert_eq!(bench.ledger[0].wait_kind, None);
    // Straight from error into blocked: a new wait of another kind.
    bench.feed("t1", facts(SessionState::Blocked, 2));
    assert_eq!(bench.kinds(), [AlertKind::Error, AlertKind::Error, AlertKind::NeedsYou]);
}

#[test]
fn done_is_born_once_per_session_and_turn() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.feed("t1", facts(SessionState::Done, 2));
    assert_eq!(bench.kinds(), [AlertKind::Done]);
    assert_eq!(bench.ledger[0].turn, Some(2));
    // Looked at (idle) and marked unread again: the same turn, no second alert.
    bench.feed("t1", facts(SessionState::Idle, 2));
    bench.feed("t1", facts(SessionState::Done, 2));
    assert_eq!(bench.kinds(), [AlertKind::Done]);
    // The next turn is a new one.
    bench.feed("t1", facts(SessionState::Working, 2));
    bench.feed("t1", facts(SessionState::Done, 3));
    assert_eq!(bench.kinds(), [AlertKind::Done, AlertKind::Done]);
    // Another session has its own count.
    bench.feed("t2", facts(SessionState::Done, 2));
    assert_eq!(bench.kinds().len(), 3);
}

#[test]
fn exited_is_born_when_a_session_ends_while_working_or_waiting() {
    for state in [SessionState::Working, SessionState::Blocked] {
        let mut bench = everything();
        bench.feed("t1", facts(state.clone(), 3));
        let before = bench.ledger.len();
        bench.end("t1");
        let born = &bench.ledger[before..];
        assert_eq!(born.len(), 1, "{state}");
        assert_eq!((born[0].kind, born[0].id.as_str(), born[0].turn), (AlertKind::Exited, "t1", Some(3)));
        // Ending is said once.
        bench.end("t1");
        assert_eq!(bench.ledger.len(), before + 1);
    }
}

#[test]
fn a_session_that_ends_while_it_was_not_busy_is_no_alert() {
    for state in [SessionState::Idle, SessionState::Done, SessionState::Error, SessionState::None] {
        let mut bench = everything();
        bench.feed("t1", facts(state.clone(), 3));
        let before = bench.ledger.len();
        bench.end("t1");
        assert_eq!(bench.ledger.len(), before, "{state}");
    }
}

#[test]
fn exited_is_born_when_the_status_vanishes_from_working_or_blocked_once_per_turn() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Working, 3));
    bench.feed("t1", quiet(4));
    bench.pass(GRACE);
    assert_eq!(bench.kinds(), [AlertKind::Exited]);
    assert_eq!(bench.ledger[0].turn, Some(4));
    // Waiting again without having worked, and gone again: the same turn.
    bench.feed("t1", facts(SessionState::Blocked, 4));
    bench.feed("t1", quiet(4));
    bench.pass(GRACE);
    assert_eq!(bench.kinds(), [AlertKind::Exited, AlertKind::NeedsYou]);
    // The session really ending afterwards adds nothing.
    bench.end("t1");
    assert_eq!(bench.kinds().len(), 2);

    // From idle the status may vanish without a word.
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Idle, 3));
    bench.feed("t1", quiet(3));
    bench.pass(GRACE);
    assert!(bench.ledger.is_empty());
}

// ---- 9.2 the grace of an exit -----------------------------------------------

/// `facts` as a wait that only the screen told.
fn told(turn: u64) -> SessionFacts {
    SessionFacts { told_by_screen: true, ..facts(SessionState::Blocked, turn) }
}

#[test]
fn an_exit_is_born_only_when_the_status_is_still_gone_after_the_grace_and_the_watcher_wakes_for_it() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Working, 3));
    bench.feed("t1", quiet(4));
    assert!(bench.ledger.is_empty(), "not at once");
    assert_eq!(bench.decider.next_due(bench.now), Some(bench.now + TimeDelta::seconds(GRACE)));
    bench.pass(GRACE - 1);
    assert!(bench.ledger.is_empty(), "still inside the grace");
    bench.pass(1);
    assert_eq!(bench.kinds(), [AlertKind::Exited]);
    assert_eq!(bench.ledger[0].turn, Some(4));
    // Said once, then nothing to wake for but the batch that was just born.
    bench.pass(100);
    assert_eq!(bench.kinds(), [AlertKind::Exited]);
    assert_eq!(bench.decider.next_due(bench.now), None);
    // The same for a wait the agent reported.
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Blocked, 3));
    bench.feed("t1", quiet(3));
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou]);
    bench.pass(GRACE);
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou, AlertKind::Exited]);
}

#[test]
fn a_status_that_comes_back_within_the_grace_is_no_exit_and_leaves_nothing_in_the_ledger() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Working, 3));
    bench.feed("t1", quiet(3));
    bench.pass(GRACE - 5);
    bench.feed("t1", facts(SessionState::Working, 3));
    assert_eq!(bench.decider.next_due(bench.now), None, "nothing waits any more");
    bench.pass(GRACE * 5);
    assert!(bench.ledger.is_empty(), "{:?}", bench.ledger);
    assert!(bench.sent.is_empty());
    // Silent again: a new grace of its own, counted from then.
    bench.feed("t1", quiet(3));
    bench.pass(GRACE - 1);
    assert!(bench.ledger.is_empty());
    bench.pass(1);
    assert_eq!(bench.kinds(), [AlertKind::Exited]);
}

#[test]
fn a_session_that_really_ends_while_its_exit_waits_is_alerted_at_once_and_only_once() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Working, 3));
    bench.feed("t1", quiet(4));
    bench.pass(5);
    assert!(bench.ledger.is_empty());
    bench.end("t1");
    assert_eq!(bench.kinds(), [AlertKind::Exited], "at once, not after the grace");
    assert_eq!(bench.ledger[0].turn, Some(4));
    bench.pass(GRACE * 5);
    assert_eq!(bench.kinds(), [AlertKind::Exited], "and no second one when the grace would have been over");
    assert_eq!(bench.decider.next_due(bench.now), None);
}

#[test]
fn an_exit_that_waits_is_dropped_with_nothing_said_when_the_session_is_hidden_or_forgotten() {
    for how in ["hidden", "forgotten"] {
        let mut bench = everything();
        bench.feed("t1", facts(SessionState::Working, 1));
        bench.feed("t1", quiet(1));
        bench.pass(5);
        match how {
            "hidden" => bench.feed("t1", hidden(1)),
            _ => bench.decider.forget_session(HOST, "t1"),
        }
        bench.pass(GRACE * 3);
        assert!(bench.ledger.is_empty(), "{how}: {:?}", bench.ledger);
        // Shown again and still silent: it was not busy in what is known, so nothing.
        bench.feed("t1", quiet(1));
        bench.pass(GRACE * 3);
        assert!(bench.ledger.is_empty(), "{how}");
        assert_eq!(bench.decider.next_due(bench.now), None, "{how}");
    }
}

#[test]
fn an_exit_that_waits_for_a_computer_out_of_reach_is_born_when_it_can_be_told() {
    let mut bench = everything();
    bench.feed_member("t1", SessionNow::Running(facts(SessionState::Working, 1)));
    bench.feed_member("t1", SessionNow::Running(quiet(1)));
    bench.decider.unreachable(MEMBER);
    bench.pass(GRACE * 3);
    assert!(bench.ledger.is_empty(), "nobody can tell whether the silence goes on");
    assert_eq!(bench.decider.next_due(bench.now), None, "nothing to wake for while it is out of reach");
    bench.decider.reachable(MEMBER);
    bench.run();
    assert_eq!(bench.kinds(), [AlertKind::Exited]);
}

#[test]
fn a_muted_session_leaves_no_exit_after_the_grace_either() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.feed("t1", SessionFacts { muted: true, ..quiet(1) });
    bench.pass(GRACE * 3);
    assert!(bench.ledger.is_empty());
    assert_eq!(bench.decider.next_due(bench.now), None);
}

// ---- 9.2 a wait that only the screen told ----------------------------------------

#[test]
fn a_wait_told_by_the_screen_is_alerted_like_any_wait_and_is_not_busy() {
    let mut bench = everything();
    bench.feed("t1", told(1));
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou]);
    assert_eq!(bench.ledger[0].wait_kind.as_deref(), Some("permission"));
    // Answered: the row goes back to `unknown`, which is no exit.
    bench.feed("t1", quiet(1));
    bench.pass(GRACE * 5);
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou], "no exit was born, now or later");
    assert_eq!(bench.decider.next_due(bench.now), None);
    // The session then ends: nothing was busy.
    bench.end("t1");
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou]);
    // It ends while it still waits: the same.
    bench.feed("t2", told(1));
    bench.end("t2");
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou, AlertKind::NeedsYou]);
    // A wait the agent reported itself is busy, as before.
    bench.feed("t3", facts(SessionState::Blocked, 1));
    bench.end("t3");
    assert_eq!(bench.kinds().len(), 4);
    assert_eq!(bench.kinds()[3], AlertKind::Exited);
}

#[test]
fn a_session_that_was_working_and_then_waits_by_the_screen_is_still_busy_by_what_was_reported() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.feed("t1", told(1));
    bench.feed("t1", quiet(1));
    bench.pass(GRACE * 3);
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou], "what was told is not what was reported");
}

#[test]
fn what_the_main_computer_remembers_from_a_joined_computer_keeps_the_mark() {
    let mut bench = everything();
    bench.decider.was(MEMBER, "t1", told(1));
    bench.feed_member("t1", SessionNow::Running(quiet(1)));
    bench.pass(GRACE * 3);
    assert!(bench.ledger.is_empty(), "{:?}", bench.ledger);
    bench.decider.was(MEMBER, "t2", facts(SessionState::Blocked, 1));
    bench.feed_member("t2", SessionNow::Running(quiet(1)));
    bench.pass(GRACE);
    assert_eq!(bench.kinds(), [AlertKind::Exited]);
}

#[test]
fn a_wait_that_only_changes_its_kind_title_or_message_is_not_a_new_alert() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Blocked, 1));
    let mut changed = facts(SessionState::Blocked, 1);
    changed.wait_kind = Some(WaitKind::Question);
    changed.title = "another title".to_string();
    changed.msg = "another line".to_string();
    bench.feed("t1", changed);
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou]);
    assert_eq!(bench.sent.len(), 1);
}

#[test]
fn one_stop_is_one_alert_however_often_it_is_seen() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Working, 0));
    for _ in 0..5 {
        bench.feed("t1", facts(SessionState::Blocked, 1));
    }
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou]);
    assert_eq!(bench.sent.len(), 1);
}

#[test]
fn a_computer_that_cannot_be_reached_has_not_ended_its_sessions() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.decider.unreachable(HOST);
    bench.pass(120);
    assert!(bench.ledger.is_empty(), "missing from the list is not ended");
    // Back with the same picture: nothing happened.
    bench.decider.picture(HOST, [("t1".to_string(), facts(SessionState::Working, 1))], false, bench.now);
    bench.run();
    assert!(bench.ledger.is_empty());
    // A picture that really lacks it: now it has ended.
    bench.decider.picture(HOST, Vec::new(), false, bench.now);
    bench.run();
    assert_eq!(bench.kinds(), [AlertKind::Exited]);
}

#[test]
fn a_word_the_engine_made_up_makes_no_alert() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Working, 1));
    let unlisted = SessionFacts {
        standing: Standing::Unlisted,
        ..facts(SessionState::Other("pondering".to_string()), 2)
    };
    bench.feed("t1", unlisted);
    bench.end("t1");
    assert!(bench.ledger.is_empty());
}

#[test]
fn a_hidden_session_or_one_with_a_parent_is_never_alerted_about() {
    let mut bench = everything();
    for state in [SessionState::Working, SessionState::Blocked, SessionState::Error, SessionState::Done] {
        bench.feed("t1", SessionFacts { standing: Standing::Unwatched, ..facts(state, 1) });
    }
    bench.end("t1");
    bench.pass(60);
    assert!(bench.ledger.is_empty());
    assert!(bench.sent.is_empty());
}

#[test]
fn a_session_hidden_while_it_waits_falls_silent_and_speaks_again_when_shown() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    bench.failing.insert("w".to_string(), DeliveryError::Http5xx);
    bench.feed("t1", facts(SessionState::Blocked, 1));
    assert_eq!(bench.sent.len(), 1);
    bench.feed("t1", SessionFacts { standing: Standing::Unwatched, ..facts(SessionState::Blocked, 1) });
    bench.pass(600);
    assert_eq!(bench.sent.len(), 1, "no retry about a hidden session");
    // Shown again while still waiting: said anew, never dropped.
    bench.failing.clear();
    bench.feed("t1", facts(SessionState::Blocked, 1));
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou, AlertKind::NeedsYou]);
    assert_eq!(bench.sent.len(), 2);
    // A done session that is shown again did not become done just now.
    bench.feed("t2", SessionFacts { standing: Standing::Unwatched, ..facts(SessionState::Done, 4) });
    bench.feed("t2", facts(SessionState::Done, 4));
    bench.pass(30);
    assert_eq!(bench.kinds().len(), 2);
}

// ---- 9.3 kinds per target --------------------------------------------------

#[test]
fn every_target_gets_only_the_kinds_it_chose() {
    let mut bench = Bench::new(vec![
        webhook("urgent", &URGENT),
        webhook("all", &ALL),
        webhook("ends", &[AlertKind::Done, AlertKind::Exited]),
    ]);
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.feed("t2", facts(SessionState::Error, 1));
    bench.feed("t3", facts(SessionState::Done, 1));
    bench.feed("t4", facts(SessionState::Working, 1));
    bench.end("t4");
    bench.pass(25);
    let kinds_of = |id: &str| -> BTreeSet<AlertKind> {
        bench.sent_to(id).iter().flat_map(|sent| sent.alerts.iter().map(|alert| alert.kind)).collect()
    };
    assert_eq!(kinds_of("urgent"), BTreeSet::from(URGENT));
    assert_eq!(kinds_of("all"), BTreeSet::from(ALL));
    assert_eq!(kinds_of("ends"), BTreeSet::from([AlertKind::Done, AlertKind::Exited]));
    // The ledger holds all four whoever chose what.
    assert_eq!(bench.ledger.len(), 4);
}

#[test]
fn alerts_are_written_to_the_ledger_even_without_any_target() {
    let mut bench = Bench::new(Vec::new());
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.feed("t2", facts(SessionState::Done, 1));
    bench.pass(1000);
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou, AlertKind::Done]);
    assert!(bench.sent.is_empty());
}

// ---- 9.4 the immediate class -----------------------------------------------

#[test]
fn an_immediate_alert_goes_out_at_once_to_every_target_that_chose_it() {
    let mut bench = Bench::new(vec![webhook("a", &URGENT), webhook("b", &URGENT)]);
    // A done alert is waiting in its batch: the urgent one does not join it.
    bench.feed("t9", facts(SessionState::Done, 1));
    bench.pass(5);
    // Muting switches off the batched class only.
    bench.feed("t1", SessionFacts { muted: true, ..facts(SessionState::Blocked, 1) });
    assert_eq!(bench.times("a"), [5]);
    assert_eq!(bench.times("b"), [5]);
    assert_eq!(bench.sent_to("a")[0].alerts.len(), 1, "alone, not batched");
    assert_eq!(bench.sent_to("a")[0].alerts[0].kind, AlertKind::NeedsYou);
    bench.feed("t2", SessionFacts { muted: true, ..facts(SessionState::Error, 1) });
    assert_eq!(bench.times("a"), [5, 5]);
}

#[test]
fn only_the_failed_target_is_retried_doubling_from_5_s_to_5_min_without_end() {
    let mut bench = Bench::new(vec![webhook("good", &URGENT), webhook("bad", &URGENT)]);
    bench.decider.set_settings(AlertSettings { reminder_after_s: 1_000_000, ..AlertSettings::default() });
    bench.failing.insert("bad".to_string(), DeliveryError::Http5xx);
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.pass(2000);
    assert_eq!(bench.times("good"), [0], "the target that got it is left alone");
    assert_eq!(bench.times("bad"), [0, 5, 15, 35, 75, 155, 315, 615, 915, 1215, 1515, 1815]);
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou], "a retry is not a new alert");
    assert!(bench.sent_to("bad").iter().all(|sent| sent.seqs() == [1]));
    // It gets through as soon as the receiver recovers, and then it is over.
    bench.failing.clear();
    bench.pass(300);
    assert_eq!(bench.times("bad").len(), 13);
    assert!(bench.sent_to("bad").last().unwrap().ok);
    bench.pass(300);
    assert_eq!(bench.times("bad").len(), 13);
}

#[test]
fn retrying_stops_when_the_session_leaves_the_state() {
    let mut bench = Bench::new(vec![webhook("bad", &URGENT)]);
    bench.failing.insert("bad".to_string(), DeliveryError::Unreachable);
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.pass(20);
    assert_eq!(bench.times("bad"), [0, 5, 15]);
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.pass(3600);
    assert_eq!(bench.times("bad"), [0, 5, 15]);

    // The same when the session ends while it waits.
    let mut bench = Bench::new(vec![webhook("bad", &URGENT)]);
    bench.failing.insert("bad".to_string(), DeliveryError::Unreachable);
    bench.feed("t1", facts(SessionState::Error, 1));
    bench.end("t1");
    bench.pass(3600);
    assert_eq!(bench.times("bad"), [0]);
}

#[test]
fn a_wait_that_lasts_15_minutes_after_its_first_delivery_is_reminded_exactly_once() {
    let mut bench = Bench::new(vec![webhook("w", &URGENT)]);
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.pass(899);
    assert_eq!(bench.times("w"), [0]);
    // The reminder says what the wait looks like now.
    let mut later = facts(SessionState::Blocked, 1);
    later.wait_kind = Some(WaitKind::Question);
    later.msg = "which one?".to_string();
    bench.feed("t1", later);
    bench.pass(1);
    assert_eq!(bench.times("w"), [0, 900]);
    let reminder = &bench.sent_to("w")[1].alerts[0];
    assert!(reminder.reminder && !reminder.after_restart);
    assert_eq!((reminder.seq, reminder.kind, reminder.turn), (2, AlertKind::NeedsYou, Some(1)));
    assert_eq!(reminder.wait_kind.as_deref(), Some("question"));
    assert_eq!(reminder.msg.as_deref(), Some("which one?"));
    assert_eq!(bench.ledger.len(), 2);
    bench.pass(7200);
    assert_eq!(bench.times("w"), [0, 900], "only once");
}

#[test]
fn the_15_minutes_count_from_the_first_delivery_to_that_target() {
    let mut bench = Bench::new(vec![webhook("w", &URGENT)]);
    bench.failing.insert("w".to_string(), DeliveryError::Timeout);
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.pass(34);
    bench.failing.clear();
    bench.pass(1); // delivered at 35 s
    assert!(bench.sent_to("w").last().unwrap().ok);
    bench.pass(899);
    assert_eq!(bench.times("w").last(), Some(&35));
    bench.pass(1);
    assert_eq!(bench.times("w").last(), Some(&935));
    assert!(bench.sent_to("w").last().unwrap().alerts[0].reminder);
}

#[test]
fn a_wait_that_is_over_is_not_reminded() {
    let mut bench = Bench::new(vec![webhook("w", &URGENT)]);
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.pass(600);
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.pass(3600);
    assert_eq!(bench.times("w"), [0]);
    // A new wait starts its own 15 minutes.
    bench.feed("t1", facts(SessionState::Blocked, 2));
    let again = bench.times("w")[1];
    bench.pass(899);
    assert_eq!(bench.times("w").len(), 2);
    bench.pass(1);
    assert_eq!(bench.times("w"), [0, again, again + 900]);
}

#[test]
fn a_reminder_that_fails_is_retried_like_any_immediate_alert() {
    let mut bench = Bench::new(vec![webhook("w", &URGENT)]);
    bench.feed("t1", facts(SessionState::Error, 1));
    bench.failing.insert("w".to_string(), DeliveryError::Http4xx);
    bench.pass(920);
    assert_eq!(bench.times("w"), [0, 900, 905, 915]);
    bench.failing.clear();
    bench.pass(3600);
    assert_eq!(bench.times("w"), [0, 900, 905, 915, 935]);
    assert_eq!(bench.ledger.len(), 2, "one alert and one reminder");
}

#[test]
fn what_waits_when_the_service_starts_is_alerted_again_as_after_restart() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    bench.decider.picture(
        HOST,
        [
            ("t1".to_string(), facts(SessionState::Blocked, 4)),
            ("t2".to_string(), facts(SessionState::Error, 2)),
            ("t3".to_string(), facts(SessionState::Done, 7)),
            ("t4".to_string(), facts(SessionState::Working, 1)),
            (
                "t5".to_string(),
                SessionFacts { standing: Standing::Unwatched, ..facts(SessionState::Blocked, 1) },
            ),
        ],
        true,
        bench.now,
    );
    bench.run();
    bench.pass(30);
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou, AlertKind::Error]);
    assert!(bench.ledger.iter().all(|alert| alert.after_restart && !alert.reminder));
    assert_eq!(bench.times("w"), [0, 0]);
    // What was already done before the start is not news.
    bench.feed("t3", facts(SessionState::Done, 7));
    bench.pass(30);
    assert_eq!(bench.ledger.len(), 2);
    // From here on things are seen happening.
    bench.feed("t4", facts(SessionState::Blocked, 2));
    assert!(!bench.ledger[2].after_restart);
}

#[test]
fn what_became_blocked_or_failed_while_the_connection_was_lost_is_alerted_at_once() {
    let mut bench = Bench::new(vec![webhook("w", &URGENT)]);
    bench.decider.picture(
        HOST,
        [
            ("t1".to_string(), facts(SessionState::Working, 1)),
            ("t2".to_string(), facts(SessionState::Working, 1)),
            ("t3".to_string(), facts(SessionState::Blocked, 5)),
        ],
        false,
        bench.now,
    );
    bench.run();
    assert_eq!(bench.times("w"), [0]);
    bench.decider.unreachable(HOST);
    bench.pass(100);
    // Connected again: the picture of now.
    bench.decider.picture(
        HOST,
        [
            ("t1".to_string(), facts(SessionState::Blocked, 2)),
            ("t2".to_string(), facts(SessionState::Error, 2)),
            ("t3".to_string(), facts(SessionState::Blocked, 5)),
        ],
        false,
        bench.now,
    );
    bench.run();
    assert_eq!(bench.times("w"), [0, 100, 100]);
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou, AlertKind::NeedsYou, AlertKind::Error]);
    assert!(bench.ledger[1..].iter().all(|alert| !alert.after_restart));
}

#[test]
fn nothing_is_reminded_while_nobody_can_tell_whether_the_wait_goes_on() {
    let mut bench = Bench::new(vec![webhook("w", &URGENT)]);
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.decider.unreachable(HOST);
    assert_eq!(bench.decider.next_due(bench.now), None, "nothing to come back for until it is reachable");
    bench.pass(1000);
    assert_eq!(bench.times("w"), [0]);
    // Still the same wait when the computer is back: reminded right away.
    bench.decider.picture(HOST, [("t1".to_string(), facts(SessionState::Blocked, 1))], false, bench.now);
    bench.run();
    assert_eq!(bench.times("w"), [0, 1000]);
    assert!(bench.sent_to("w")[1].alerts[0].reminder);
}

// ---- 9.5 the batched class -------------------------------------------------

#[test]
fn batched_alerts_are_collected_for_20_s_from_the_first_and_sent_as_one() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    bench.feed("t1", facts(SessionState::Done, 1));
    bench.pass(8);
    bench.feed("t2", facts(SessionState::Working, 1));
    bench.end("t2");
    bench.pass(11);
    assert!(bench.sent.is_empty(), "19 s after the first: still collecting");
    assert_eq!(bench.ledger.len(), 2, "the ledger has them from the start");
    bench.pass(1);
    assert_eq!(bench.times("w"), [20]);
    assert_eq!(bench.sent[0].seqs(), [1, 2]);
    // The next one opens a batch of its own.
    bench.pass(5);
    bench.feed("t3", facts(SessionState::Done, 1));
    bench.pass(19);
    assert_eq!(bench.times("w"), [20]);
    bench.pass(1);
    assert_eq!(bench.times("w"), [20, 45]);
    assert_eq!(bench.sent[1].seqs(), [3]);
}

#[test]
fn the_window_follows_the_setting() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    bench.decider.set_settings(AlertSettings { batch_window_s: 3, ..AlertSettings::default() });
    bench.feed("t1", facts(SessionState::Done, 1));
    bench.pass(3);
    assert_eq!(bench.times("w"), [3]);
}

#[test]
fn what_is_no_longer_so_when_the_batch_goes_out_is_left_out() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    bench.feed("back", facts(SessionState::Working, 1));
    bench.feed("back", quiet(2));
    bench.pass(GRACE);
    bench.feed("seen", facts(SessionState::Done, 1));
    bench.feed("next", facts(SessionState::Done, 1));
    bench.feed("stays", facts(SessionState::Done, 1));
    bench.feed("gone", facts(SessionState::Working, 1));
    bench.end("gone");
    bench.pass(10);
    bench.feed("seen", facts(SessionState::Idle, 1)); // somebody looked
    bench.feed("next", facts(SessionState::Working, 1)); // the next turn began
    bench.feed("back", facts(SessionState::Working, 2)); // it reports again
    bench.pass(10);
    assert_eq!(bench.sent.len(), 1);
    let ids: Vec<&str> = bench.sent[0].alerts.iter().map(|alert| alert.id.as_str()).collect();
    assert_eq!(ids, ["stays", "gone"]);
    assert_eq!(bench.ledger.len(), 5, "the ledger keeps what was left out");
}

#[test]
fn alerts_of_a_muted_session_are_left_out_of_the_batch() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    bench.feed("loud", facts(SessionState::Done, 1));
    bench.feed("muted", SessionFacts { muted: true, ..facts(SessionState::Done, 1) });
    // Muted after the alert was born, before the batch goes out.
    bench.feed("later", facts(SessionState::Done, 1));
    bench.feed("later", SessionFacts { muted: true, ..facts(SessionState::Done, 1) });
    // Muted, then ended while working.
    bench.feed("ended", SessionFacts { muted: true, ..facts(SessionState::Working, 1) });
    bench.end("ended");
    bench.pass(20);
    assert_eq!(bench.sent.len(), 1);
    let ids: Vec<&str> = bench.sent[0].alerts.iter().map(|alert| alert.id.as_str()).collect();
    assert_eq!(ids, ["loud"]);
    // The ledger has what was born while its session was not muted, and
    // nothing of a session that was.
    let entered: Vec<&str> = bench.ledger.iter().map(|alert| alert.id.as_str()).collect();
    assert_eq!(entered, ["loud", "later"]);
}

#[test]
fn a_muted_session_that_finishes_a_turn_or_ends_leaves_nothing_in_the_ledger_and_reaches_no_target() {
    let mut bench = everything();
    let muted = |state: SessionState, turn: u64| SessionFacts { muted: true, ..facts(state, turn) };
    // It finishes a turn.
    bench.feed("t1", muted(SessionState::Working, 1));
    bench.feed("t1", muted(SessionState::Done, 1));
    bench.pass(60);
    // Its status vanishes straight from working (an exit of a session that lives).
    bench.feed("t1", muted(SessionState::Working, 2));
    bench.feed("t1", SessionFacts { muted: true, ..quiet(2) });
    bench.pass(60);
    // It ends while working.
    bench.feed("t1", muted(SessionState::Working, 3));
    bench.end("t1");
    bench.pass(60);
    assert!(bench.ledger.is_empty(), "{:?}", bench.kinds());
    assert!(bench.sent.is_empty());
    // The same three of a session that is not muted are all entered and sent.
    bench.feed("t2", facts(SessionState::Working, 1));
    bench.feed("t2", facts(SessionState::Done, 1));
    bench.pass(60);
    bench.feed("t2", facts(SessionState::Working, 2));
    bench.feed("t2", quiet(2));
    bench.pass(60);
    bench.feed("t2", facts(SessionState::Working, 3));
    bench.end("t2");
    bench.pass(60);
    assert_eq!(bench.kinds(), [AlertKind::Done, AlertKind::Exited, AlertKind::Exited]);
    assert_eq!(bench.sent.len(), 3);
}

#[test]
fn a_muted_session_that_needs_an_answer_or_fails_is_entered_in_the_ledger_and_sent_as_ever() {
    let mut bench = everything();
    let muted = |state: SessionState, turn: u64| SessionFacts { muted: true, ..facts(state, turn) };
    bench.feed("t1", muted(SessionState::Working, 1));
    bench.feed("t1", muted(SessionState::Blocked, 1));
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou]);
    assert_eq!(bench.sent.len(), 1, "at once");
    bench.feed("t1", muted(SessionState::Working, 1));
    bench.feed("t1", muted(SessionState::Error, 1));
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou, AlertKind::Error]);
    assert_eq!(bench.sent.len(), 2);
    assert_eq!(bench.sent[1].alerts[0].id, "t1");
}

#[test]
fn once_a_mute_ends_alerts_start_again_with_what_happens_after_it_and_nothing_is_made_up() {
    let mut bench = everything();
    let muted = |state: SessionState, turn: u64| SessionFacts { muted: true, ..facts(state, turn) };
    // Muted, it finishes turn 1. The mute ends while it is still done with
    // that turn: the `done` of the muted time is not made up for.
    bench.feed("t1", muted(SessionState::Working, 1));
    bench.feed("t1", muted(SessionState::Done, 1));
    bench.pass(30);
    bench.feed("t1", facts(SessionState::Done, 1));
    bench.pass(60);
    assert!(bench.ledger.is_empty(), "{:?}", bench.kinds());
    assert!(bench.sent.is_empty());
    // The next turn it finishes is entered and sent.
    bench.feed("t1", facts(SessionState::Working, 2));
    bench.feed("t1", facts(SessionState::Done, 2));
    bench.pass(20);
    assert_eq!(bench.kinds(), [AlertKind::Done]);
    assert_eq!(bench.ledger[0].turn, Some(2));
    assert_eq!(bench.sent.len(), 1);

    // The same for an exit: muted, the status of a working session
    // vanishes; the mute ends while it is still silent.
    bench.feed("t2", muted(SessionState::Working, 1));
    bench.feed("t2", SessionFacts { muted: true, ..quiet(1) });
    bench.pass(30);
    bench.feed("t2", quiet(1));
    bench.pass(60);
    assert_eq!(bench.kinds(), [AlertKind::Done], "no exit is made up");
    // It works again and ends: that exit is after the mute.
    bench.feed("t2", facts(SessionState::Working, 2));
    bench.end("t2");
    bench.pass(20);
    assert_eq!(bench.kinds(), [AlertKind::Done, AlertKind::Exited]);
    assert_eq!(bench.sent.len(), 2);
}

#[test]
fn an_empty_batch_is_not_sent() {
    let mut bench = Bench::new(vec![webhook("w", &ALL), webhook("urgent", &URGENT)]);
    bench.feed("t1", facts(SessionState::Done, 1));
    bench.pass(5);
    bench.feed("t1", facts(SessionState::Idle, 1));
    bench.pass(60);
    assert!(bench.sent.is_empty());
    // A batch none of whose alerts a target chose is empty for that target.
    bench.feed("t2", facts(SessionState::Done, 1));
    bench.pass(20);
    assert_eq!(bench.sent.len(), 1);
    assert!(bench.sent_to("urgent").is_empty());
}

#[test]
fn a_batch_that_fails_is_tried_three_times_and_then_given_up_on_the_record() {
    let mut bench = Bench::new(vec![webhook("bad", &ALL), webhook("good", &ALL)]);
    bench.failing.insert("bad".to_string(), DeliveryError::Http5xx);
    bench.feed("t1", facts(SessionState::Done, 1));
    bench.pass(3600);
    assert_eq!(bench.times("good"), [20]);
    assert_eq!(bench.times("bad"), [20, 25, 35]);
    assert_eq!(bench.notes.len(), 1, "{:?}", bench.notes);
    assert!(bench.notes[0].contains("bad") && bench.notes[0].contains("http_5xx"), "{:?}", bench.notes);
    assert_eq!(bench.ledger.len(), 1, "the ledger is untouched");
    // Failing twice and then getting through is not given up.
    let mut bench = Bench::new(vec![webhook("bad", &ALL)]);
    bench.failing.insert("bad".to_string(), DeliveryError::Timeout);
    bench.feed("t1", facts(SessionState::Done, 1));
    bench.pass(30);
    bench.failing.clear();
    bench.pass(60);
    assert_eq!(bench.times("bad"), [20, 25, 35]);
    assert!(bench.sent.last().unwrap().ok);
    assert!(bench.notes.is_empty());
}

#[test]
fn a_batch_waits_while_nobody_can_tell_whether_it_is_still_so() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    bench.feed("t1", facts(SessionState::Done, 1));
    bench.feed("t2", facts(SessionState::Done, 1));
    bench.decider.unreachable(HOST);
    bench.pass(300);
    assert!(bench.sent.is_empty());
    // Back: one of them was looked at meanwhile.
    bench.decider.picture(
        HOST,
        [("t1".to_string(), facts(SessionState::Done, 1)), ("t2".to_string(), facts(SessionState::Idle, 1))],
        false,
        bench.now,
    );
    bench.run();
    assert_eq!(bench.times("w"), [300]);
    assert_eq!(bench.sent[0].seqs(), [1]);
}

// ---- 9.6 terminal targets --------------------------------------------------

#[test]
fn a_terminal_target_gets_no_alert_about_itself() {
    let mut bench = Bench::new(vec![terminal("boss", "t1", &ALL), webhook("w", &ALL)]);
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.feed("t1", facts(SessionState::Error, 2));
    bench.feed("t1", facts(SessionState::Working, 2));
    bench.feed("t1", facts(SessionState::Done, 3));
    bench.pass(30);
    assert!(bench.sent_to("boss").is_empty());
    assert_eq!(bench.sent_to("w").len(), 2);
    // About another session it does.
    bench.feed("t2", facts(SessionState::Blocked, 1));
    assert_eq!(bench.sent_to("boss").len(), 1);
}

#[test]
fn done_and_exited_of_a_terminal_target_do_not_reach_other_terminal_targets() {
    let mut bench =
        Bench::new(vec![terminal("boss-a", "t1", &ALL), terminal("boss-b", "t2", &ALL), webhook("w", &ALL)]);
    bench.feed("t1", facts(SessionState::Idle, 1));
    bench.feed("t2", facts(SessionState::Working, 1));
    bench.feed("t2", facts(SessionState::Done, 2));
    bench.pass(20);
    assert!(bench.sent_to("boss-a").is_empty(), "two directing agents must not wake each other");
    assert_eq!(bench.sent_to("w").len(), 1, "a webhook still gets it");
    // The same for its exit, even though its registration is gone by then.
    bench.feed("t2", facts(SessionState::Working, 2));
    bench.end("t2");
    bench.decider.set_targets(vec![terminal("boss-a", "t1", &ALL), webhook("w", &ALL)]);
    bench.pass(20);
    assert!(bench.sent_to("boss-a").is_empty());
    assert_eq!(bench.sent_to("w").len(), 2);

    // Its needs_you and error do reach the other one.
    let mut bench = Bench::new(vec![terminal("boss-a", "t1", &ALL), terminal("boss-b", "t2", &ALL)]);
    bench.feed("t1", facts(SessionState::Idle, 1));
    bench.feed("t2", facts(SessionState::Blocked, 1));
    assert_eq!(bench.sent_to("boss-a").len(), 1);
    assert!(bench.sent_to("boss-b").is_empty());
    // And the done of an ordinary session reaches both.
    bench.feed("t3", facts(SessionState::Done, 1));
    bench.feed("t2", facts(SessionState::Idle, 1));
    bench.pass(20);
    assert_eq!(bench.sent_to("boss-a").len(), 2);
    assert_eq!(bench.sent_to("boss-b").len(), 1);
}

#[test]
fn nothing_is_typed_into_a_terminal_target_that_is_blocked_until_it_is_free() {
    let mut bench = Bench::new(vec![terminal("boss", "t1", &ALL)]);
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.feed("t2", facts(SessionState::Blocked, 1));
    bench.pass(30);
    assert!(bench.sent.is_empty(), "never forced in");
    assert_eq!(bench.refused.len(), 3, "{:?}", bench.refused);
    assert!(bench.refused.iter().all(|(_, id, error)| id == "boss" && *error == DeliveryError::Blocked));
    // Free again: the immediate alert is still wanted and goes in.
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.pass(40);
    assert_eq!(bench.sent_to("boss").len(), 1);
    assert_eq!(bench.sent_to("boss")[0].alerts[0].id, "t2");
}

#[test]
fn a_batch_for_a_blocked_terminal_target_is_given_up_after_three_tries() {
    let mut bench = Bench::new(vec![terminal("boss", "t1", &ALL)]);
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.feed("t2", facts(SessionState::Done, 1));
    bench.pass(600);
    assert!(bench.sent.is_empty());
    assert_eq!(bench.refused.len(), 3);
    assert_eq!(bench.notes.len(), 1);
}

#[test]
fn nothing_is_typed_into_a_terminal_target_that_reports_no_status() {
    for silent in [SessionState::None, SessionState::Unknown] {
        let mut bench = Bench::new(vec![terminal("boss", "t1", &ALL)]);
        bench.feed("t1", SessionFacts { standing: Standing::Quiet, ..facts(silent.clone(), 1) });
        bench.feed("t2", facts(SessionState::Blocked, 1));
        bench.feed("t3", facts(SessionState::Done, 1));
        bench.pass(60);
        assert!(bench.sent.is_empty(), "{silent}: a shell would run the text as a command");
        assert!(bench.refused.iter().all(|(_, _, error)| *error == DeliveryError::Refused));
        assert!(!bench.refused.is_empty());
    }
}

#[test]
fn a_terminal_target_whose_session_is_gone_gets_nothing() {
    let mut bench = Bench::new(vec![terminal("boss", "t1", &ALL)]);
    bench.feed("t2", facts(SessionState::Blocked, 1));
    assert!(bench.sent.is_empty());
    assert_eq!(bench.refused[0].2, DeliveryError::Gone);
}

// ---- targets and settings change while running ------------------------------

#[test]
fn a_removed_target_gets_nothing_more_and_a_new_one_gets_what_comes_next() {
    let mut bench = Bench::new(vec![webhook("old", &ALL)]);
    bench.failing.insert("old".to_string(), DeliveryError::Http5xx);
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.feed("t2", facts(SessionState::Done, 1));
    bench.pass(21);
    let before = bench.sent_to("old").len();
    bench.decider.set_targets(vec![webhook("new", &URGENT)]);
    bench.pass(3600);
    assert_eq!(bench.sent_to("old").len(), before);
    assert!(bench.sent_to("new").is_empty(), "it was not there when the alert was born");
    bench.feed("t3", facts(SessionState::Error, 1));
    assert_eq!(bench.sent_to("new").len(), 1);
}

#[test]
fn a_target_that_no_longer_chooses_a_kind_is_not_retried_with_it() {
    let mut bench = Bench::new(vec![webhook("w", &URGENT)]);
    bench.failing.insert("w".to_string(), DeliveryError::Http5xx);
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.decider.set_targets(vec![webhook("w", &[AlertKind::Done])]);
    bench.pass(600);
    assert_eq!(bench.times("w"), [0]);
}

#[test]
fn the_next_moment_something_is_due_is_known() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    assert_eq!(bench.decider.next_due(bench.now), None);
    bench.feed("t1", facts(SessionState::Done, 1));
    assert_eq!(bench.decider.next_due(bench.now), Some(start() + TimeDelta::seconds(20)));
    bench.failing.insert("w".to_string(), DeliveryError::Http5xx);
    bench.feed("t2", facts(SessionState::Blocked, 1));
    assert_eq!(bench.decider.next_due(bench.now), Some(start() + TimeDelta::seconds(5)));
    bench.failing.clear();
    bench.pass(20);
    // Delivered at 5 s: the reminder is next.
    assert_eq!(bench.decider.next_due(bench.now), Some(start() + TimeDelta::seconds(905)));
}

/// A message that is held for a computer out of reach is not due: nothing
/// can be done with it before that computer is heard from, and a time in
/// the past would have the watcher wake at once, again and again. When the
/// computer is back, the next `work` sends it.
#[test]
fn a_message_held_for_a_computer_out_of_reach_is_not_due_and_goes_when_it_is_back() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    bench.failing.insert("w".to_string(), DeliveryError::Http5xx);
    bench.feed_member("t1", SessionNow::Running(facts(SessionState::Working, 1)));
    bench.feed_member("t1", SessionNow::Running(quiet(1)));
    // The exit is born when the grace is over; the batch goes out, fails,
    // and its next try is 5 s on.
    bench.pass(GRACE + 20);
    assert_eq!((bench.sent.len(), bench.sent[0].ok), (1, false));
    assert_eq!(bench.decider.next_due(bench.now), Some(bench.now + TimeDelta::seconds(5)));

    // The computer goes out of reach before that try; the try comes and finds
    // nobody who can tell whether the exit is still so.
    bench.decider.unreachable(MEMBER);
    bench.failing.clear();
    bench.pass(30);
    assert_eq!(bench.sent.len(), 1, "nothing is tried while nobody can tell");
    assert_eq!(bench.decider.next_due(bench.now), None, "held: there is nothing to wake for");

    bench.decider.reachable(MEMBER);
    assert_eq!(bench.decider.next_due(bench.now), Some(bench.now - TimeDelta::seconds(25)));
    bench.run();
    assert_eq!(bench.sent.len(), 2);
    assert!(bench.sent[1].ok);
    assert_eq!(bench.sent[1].seqs(), [1]);
}

#[test]
fn an_alert_the_ledger_could_not_take_is_offered_again_and_sent_only_once_written() {
    let mut bench = Bench::new(vec![webhook("w", &URGENT)]);
    bench.decider.session_changed(
        SessionChange {
            host: HOST.to_string(),
            id: "t1".to_string(),
            now: SessionNow::Running(facts(SessionState::Blocked, 1)),
            at_start: false,
        },
        bench.now,
    );
    // The ledger refuses: the same alert is offered again, nothing is sent.
    for _ in 0..3 {
        let actions = bench.decider.work(bench.now);
        assert_eq!(actions.len(), 1, "{actions:?}");
        assert!(matches!(&actions[0], Action::Record { alert, .. } if alert.kind == AlertKind::NeedsYou));
    }
    bench.run();
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou]);
    assert_eq!(bench.times("w"), [0]);
}

#[test]
fn an_exit_is_said_once_per_turn_also_when_the_session_then_really_ends() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Working, 3));
    bench.feed("t1", quiet(4));
    bench.pass(GRACE);
    bench.feed("t1", facts(SessionState::Blocked, 4));
    bench.end("t1");
    assert_eq!(bench.kinds(), [AlertKind::Exited, AlertKind::NeedsYou]);
}

#[test]
fn a_delivery_that_lands_after_its_wait_is_over_says_nothing_about_the_next_wait() {
    let mut decider = Decider::new(HOST, AlertSettings::default());
    decider.set_targets(vec![webhook("w", &URGENT)]);
    let mut now = start();
    let mut seq = 0;
    let mut feed = |decider: &mut Decider, state: SessionState, turn: u64, now: DateTime<Utc>| {
        let change = SessionChange {
            host: HOST.to_string(),
            id: "t1".to_string(),
            now: SessionNow::Running(facts(state, turn)),
            at_start: false,
        };
        decider.session_changed(change, now);
        // Write to the ledger and collect what is handed out, answering nothing.
        let mut sends = Vec::new();
        for _ in 0..2 {
            for action in decider.work(now) {
                match action {
                    Action::Record { token, alert } => {
                        seq += 1;
                        let written = Alert {
                            seq,
                            at: alert.at,
                            kind: alert.kind,
                            wait_kind: alert.wait_kind,
                            id: alert.id,
                            host: alert.host,
                            name: alert.name,
                            title: alert.title,
                            msg: alert.msg,
                            turn: alert.turn,
                            reminder: alert.reminder,
                            after_restart: alert.after_restart,
                        };
                        decider.recorded(token, written);
                    }
                    Action::Send { send, .. } => sends.push(send),
                    other => panic!("unexpected {other:?}"),
                }
            }
        }
        sends
    };
    let first = feed(&mut decider, SessionState::Blocked, 1, now);
    assert_eq!(first.len(), 1);
    // Answered and blocked again while the first delivery is still under way.
    assert!(feed(&mut decider, SessionState::Working, 1, now).is_empty());
    let second = feed(&mut decider, SessionState::Blocked, 2, now);
    assert_eq!(second.len(), 1);
    // The old delivery arrives; the new one fails.
    decider.delivered(first[0], Ok(()), now);
    decider.delivered(second[0], Err(DeliveryError::Http5xx), now);
    now += TimeDelta::seconds(5);
    let retried: Vec<Action> = decider.work(now);
    assert!(
        matches!(retried.as_slice(), [Action::Send { alerts, .. }] if alerts[0].seq == 2),
        "the second wait still has to get through: {retried:?}"
    );
}

#[test]
fn an_alert_whose_wait_was_over_before_the_ledger_took_it_still_reaches_the_ledger() {
    let mut bench = Bench::new(vec![webhook("w", &URGENT)]);
    for (state, turn) in [(SessionState::Blocked, 1), (SessionState::Working, 1)] {
        bench.decider.session_changed(
            SessionChange {
                host: HOST.to_string(),
                id: "t1".to_string(),
                now: SessionNow::Running(facts(state, turn)),
                at_start: false,
            },
            bench.now,
        );
    }
    // The ledger refuses twice: the alert is offered every time.
    for _ in 0..2 {
        let actions = bench.decider.work(bench.now);
        assert!(matches!(actions.as_slice(), [Action::Record { .. }]), "{actions:?}");
    }
    bench.run();
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou]);
    assert!(bench.sent.is_empty(), "the wait was over: nothing to send");
}

#[test]
fn a_done_of_an_earlier_turn_is_left_out_when_the_session_is_done_again() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    bench.feed("t1", facts(SessionState::Done, 1));
    bench.pass(5);
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.feed("t1", facts(SessionState::Done, 2));
    bench.pass(15);
    assert_eq!(bench.sent.len(), 1);
    assert_eq!(bench.sent[0].seqs(), [2], "only the turn that is done now");
}

#[test]
fn a_batch_that_is_no_longer_true_is_not_tried_again() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    bench.failing.insert("w".to_string(), DeliveryError::Http5xx);
    bench.feed("t1", facts(SessionState::Done, 1));
    bench.pass(20);
    assert_eq!(bench.times("w"), [20]);
    // Looked at before the second try: nothing is left to say.
    bench.feed("t1", facts(SessionState::Idle, 1));
    bench.pass(600);
    assert_eq!(bench.times("w"), [20]);
    assert!(bench.notes.is_empty(), "nothing was given up: {:?}", bench.notes);
}

#[test]
fn a_batch_under_way_waits_too_while_nobody_can_tell_whether_it_is_still_so() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    bench.failing.insert("w".to_string(), DeliveryError::Http5xx);
    bench.feed("t1", facts(SessionState::Done, 1));
    bench.pass(20);
    assert_eq!(bench.times("w"), [20]);
    bench.decider.unreachable(HOST);
    bench.pass(300);
    assert_eq!(bench.times("w"), [20], "not tried while its truth cannot be checked");
    bench.decider.picture(HOST, [("t1".to_string(), facts(SessionState::Done, 1))], false, bench.now);
    bench.run();
    assert_eq!(bench.times("w"), [20, 320]);
}

#[test]
fn a_batch_goes_out_only_once_the_ledger_has_all_its_alerts() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    bench.decider.session_changed(
        SessionChange {
            host: HOST.to_string(),
            id: "t1".to_string(),
            now: SessionNow::Running(facts(SessionState::Done, 1)),
            at_start: false,
        },
        bench.now,
    );
    // The ledger refuses for longer than the batch collects.
    bench.now += TimeDelta::seconds(30);
    for _ in 0..2 {
        let actions = bench.decider.work(bench.now);
        assert!(matches!(actions.as_slice(), [Action::Record { .. }]), "{actions:?}");
    }
    bench.run();
    assert_eq!(bench.times("w"), [30]);
    assert_eq!(bench.sent[0].seqs(), [1]);
}

#[test]
fn an_exit_stays_true_when_a_new_session_takes_the_same_id() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    bench.feed("t1", facts(SessionState::Working, 3));
    bench.end("t1");
    // The engine started anew and counts from the beginning again.
    bench.feed("t1", facts(SessionState::Working, 0));
    bench.pass(20);
    assert_eq!(bench.sent.len(), 1);
    assert_eq!(bench.sent[0].alerts[0].kind, AlertKind::Exited);
}

// ---- several computers -------------------------------------------------

const MEMBER: &str = "mb";

impl Bench {
    /// "The session `id` of the joined computer is now in this state."
    fn feed_member(&mut self, id: &str, now: SessionNow) {
        self.decider.session_changed(
            SessionChange { host: MEMBER.to_string(), id: id.to_string(), now, at_start: false },
            self.now,
        );
        self.run();
    }
}

#[test]
fn an_exit_nobody_could_report_is_alerted_from_what_the_session_was() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    // Idle when the computer went out of reach.
    bench.feed_member("t1", SessionNow::Running(facts(SessionState::Idle, 1)));
    bench.decider.unreachable(MEMBER);
    bench.pass(60);
    assert!(bench.ledger.is_empty());

    // Back: it had started to work and then ended, and it says so now.
    bench.decider.reachable(MEMBER);
    bench.decider.was(MEMBER, "t1", facts(SessionState::Working, 2));
    bench.feed_member("t1", SessionNow::Ended);
    assert_eq!(bench.kinds(), [AlertKind::Exited]);
    assert_eq!((bench.ledger[0].host.as_str(), bench.ledger[0].turn), (MEMBER, Some(2)));
    bench.pass(20);
    assert_eq!(bench.sent.len(), 1, "in a batch, like every exit");

    // Without that word the main computer knew it only as idle: no exit.
    let mut silent = Bench::new(vec![webhook("w", &ALL)]);
    silent.feed_member("t1", SessionNow::Running(facts(SessionState::Idle, 1)));
    silent.feed_member("t1", SessionNow::Ended);
    assert!(silent.ledger.is_empty());
}

#[test]
fn a_wait_that_was_over_before_its_computer_came_back_is_never_born() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    bench.decider.unreachable(MEMBER);
    // It was blocked and ended while out of reach; a session nobody here knew.
    bench.decider.reachable(MEMBER);
    bench.decider.was(MEMBER, "t4", facts(SessionState::Blocked, 3));
    bench.feed_member("t4", SessionNow::Ended);
    assert_eq!(bench.kinds(), [AlertKind::Exited], "the exit, and no `needs_you` that is long resolved");
    bench.pass(30);
    assert_eq!(bench.sent.iter().map(|sent| sent.alerts.len()).sum::<usize>(), 1);

    // Blocked, then silent but alive: the exit of that turn as well.
    bench.decider.was(MEMBER, "t5", facts(SessionState::Blocked, 1));
    bench.feed_member("t5", SessionNow::Running(quiet(2)));
    bench.pass(GRACE);
    assert_eq!(bench.kinds(), [AlertKind::Exited, AlertKind::Exited]);
}

#[test]
fn a_computer_that_left_is_forgotten_without_a_word() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    bench.failing.insert("w".to_string(), DeliveryError::Http5xx);
    bench.feed_member("t1", SessionNow::Running(facts(SessionState::Blocked, 1)));
    bench.feed_member("t2", SessionNow::Running(facts(SessionState::Working, 1)));
    bench.feed_member("t3", SessionNow::Running(facts(SessionState::Done, 1)));
    bench.feed("t1", facts(SessionState::Working, 1));
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou, AlertKind::Done]);
    let tries = bench.sent.len();

    bench.decider.forget(MEMBER);
    bench.failing.clear();
    bench.pass(900);
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou, AlertKind::Done], "nothing of it has ended");
    assert_eq!(bench.sent.len(), tries, "and nothing about it is sent any more");
    // This computer's own session is untouched.
    bench.end("t1");
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou, AlertKind::Done, AlertKind::Exited]);
}

#[test]
fn a_terminal_target_can_be_a_session_of_a_joined_computer() {
    assert_eq!(tenawa_alerts::terminal_session(HOST, "t7"), (HOST, "t7"));
    assert_eq!(tenawa_alerts::terminal_session(HOST, "studio/t7"), (HOST, "t7"));
    assert_eq!(tenawa_alerts::terminal_session(HOST, "mb/t7"), ("mb", "t7"));

    let mut bench = Bench::new(vec![terminal("d", "mb/t7", &ALL)]);
    // Nobody knows the session yet: gone, nothing typed.
    bench.feed("t1", facts(SessionState::Blocked, 1));
    assert!(bench.sent.is_empty());
    assert_eq!(bench.refused.last().map(|refused| refused.2), Some(DeliveryError::Gone));

    // The joined computer says its director is there: the wait gets through.
    bench.feed_member("t7", SessionNow::Running(facts(SessionState::Idle, 1)));
    bench.pass(5);
    assert_eq!(bench.sent.len(), 1);
    assert_eq!((bench.sent[0].target_id.as_str(), bench.sent[0].alerts[0].host.as_str()), ("d", HOST));

    // It hears nothing about itself, and it is the joined computer's t7 that
    // is itself: this computer's session with the same address is news.
    bench.feed_member("t7", SessionNow::Running(facts(SessionState::Error, 2)));
    bench.pass(5);
    assert_eq!(bench.sent.len(), 1, "nothing about itself");
    bench.feed_member("t7", SessionNow::Running(facts(SessionState::Idle, 2)));
    bench.feed("t7", facts(SessionState::Error, 1));
    bench.pass(5);
    assert_eq!(bench.sent.len(), 2);
    assert_eq!((bench.sent[1].alerts[0].host.as_str(), bench.sent[1].alerts[0].id.as_str()), (HOST, "t7"));

    // While it waits for an answer itself nothing is forced in.
    bench.feed_member("t7", SessionNow::Running(facts(SessionState::Blocked, 3)));
    bench.feed("t9", facts(SessionState::Blocked, 1));
    assert_eq!(bench.sent.len(), 2);
    assert_eq!(bench.refused.last().map(|refused| refused.2), Some(DeliveryError::Blocked));
}

#[test]
fn an_end_that_is_said_a_second_time_is_not_an_end_again() {
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    bench.feed_member("t1", SessionNow::Running(facts(SessionState::Idle, 1)));
    // The same message twice (its acknowledgement was lost on the way).
    for _ in 0..2 {
        bench.decider.was(MEMBER, "t1", facts(SessionState::Working, 2));
        bench.feed_member("t1", SessionNow::Ended);
    }
    assert_eq!(bench.kinds(), [AlertKind::Exited], "one exit, however often it is said");
    // The same for a session nobody here ever saw running.
    for _ in 0..3 {
        bench.decider.was(MEMBER, "t9", facts(SessionState::Blocked, 5));
        bench.feed_member("t9", SessionNow::Ended);
    }
    assert_eq!(bench.kinds(), [AlertKind::Exited, AlertKind::Exited]);

    // A new session under the same id is a session of its own: its end counts.
    bench.feed_member("t1", SessionNow::Running(facts(SessionState::Working, 2)));
    bench.feed_member("t1", SessionNow::Ended);
    assert_eq!(bench.kinds().len(), 3);
    // And so does an end in another turn of an id whose earlier end is remembered.
    bench.decider.was(MEMBER, "t9", facts(SessionState::Working, 6));
    bench.feed_member("t9", SessionNow::Ended);
    assert_eq!(bench.kinds().len(), 4);
    // A computer that was removed is forgotten with what ended on it: one
    // that joins under its name later is another computer.
    bench.decider.forget(MEMBER);
    bench.decider.was(MEMBER, "t9", facts(SessionState::Working, 6));
    bench.feed_member("t9", SessionNow::Ended);
    assert_eq!(bench.kinds().len(), 5);
}

#[test]
fn the_ends_that_are_remembered_are_bounded_and_the_oldest_makes_room() {
    use tenawa_alerts::MAX_ENDED;
    let mut bench = Bench::new(vec![webhook("w", &ALL)]);
    // One more than is remembered ends, none of them busy. The first to
    // end has the largest id and the last the smallest: which one makes
    // room is a matter of when it ended, not of what it is called.
    let id = |nth: usize| format!("t{:05}", MAX_ENDED - nth);
    for nth in 0..=MAX_ENDED {
        bench.feed_member(&id(nth), SessionNow::Running(facts(SessionState::Idle, 1)));
        bench.feed_member(&id(nth), SessionNow::Ended);
    }
    assert!(bench.kinds().is_empty());
    // The newest is remembered: said again as an end, it is nothing. So is
    // the second oldest.
    for nth in [MAX_ENDED, 1] {
        bench.decider.was(MEMBER, &id(nth), facts(SessionState::Working, 1));
        bench.feed_member(&id(nth), SessionNow::Ended);
        assert!(bench.kinds().is_empty(), "{nth}");
    }
    // The oldest made room: nothing is known of it any more.
    bench.decider.was(MEMBER, &id(0), facts(SessionState::Working, 1));
    bench.feed_member(&id(0), SessionNow::Ended);
    assert_eq!(bench.kinds(), [AlertKind::Exited]);
}

// ---- what waited to be said about a session that was hidden ------------

/// A session that is hidden (and reports nothing).
fn hidden(turn: u64) -> SessionFacts {
    SessionFacts { standing: Standing::Unwatched, ..quiet(turn) }
}

#[test]
fn what_waits_in_the_batch_about_a_session_is_withdrawn_when_it_ends_hidden() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.feed("t2", facts(SessionState::Working, 1));
    // Both stop reporting while alive: two exits wait for their batch.
    bench.feed("t1", quiet(1));
    bench.feed("t2", quiet(1));
    bench.pass(GRACE + 5);
    // One ended with the hidden mark, the other as it was.
    bench.decider.forget_session(HOST, "t1");
    bench.end("t2");
    bench.pass(60);
    assert_eq!(bench.kinds(), [AlertKind::Exited, AlertKind::Exited], "the ledger keeps both");
    assert_eq!(bench.sent.len(), 1, "{:?}", bench.sent);
    assert_eq!(bench.sent[0].seqs(), [2], "only the exit of the one that was never hidden");
}

#[test]
fn what_waits_in_the_batch_about_a_session_is_withdrawn_the_moment_it_is_hidden() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.feed("t1", quiet(1));
    bench.pass(GRACE + 5);
    // Hidden, and ended with nobody saying that it ended hidden (its mark
    // was forgotten before anybody looked): nothing all the same.
    bench.feed("t1", hidden(1));
    bench.end("t1");
    bench.pass(60);
    assert_eq!(bench.kinds(), [AlertKind::Exited]);
    assert!(bench.sent.is_empty(), "{:?}", bench.sent);
    // Hidden, and shown again before the batch went out: what waited is
    // gone for good, and the same silence is no second exit.
    bench.feed("t2", facts(SessionState::Working, 1));
    bench.feed("t2", quiet(1));
    bench.pass(GRACE);
    bench.feed("t2", hidden(1));
    bench.feed("t2", quiet(1));
    bench.pass(60);
    assert_eq!(bench.kinds(), [AlertKind::Exited, AlertKind::Exited]);
    assert!(bench.sent.is_empty(), "{:?}", bench.sent);
}

#[test]
fn a_batch_that_was_emptied_does_not_shorten_the_collecting_time_of_the_next_alert() {
    let mut bench = everything();
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.feed("t1", quiet(1));
    bench.pass(GRACE + 15);
    bench.decider.forget_session(HOST, "t1");
    // Born 15 s after the exit: collected for 20 s from then, not until the
    // end of the time of a batch that no longer exists.
    bench.feed("t2", facts(SessionState::Done, 1));
    bench.pass(60);
    assert_eq!(bench.times("w"), [GRACE + 35]);
    assert_eq!(bench.sent[0].seqs(), [2]);
}

#[test]
fn a_batch_that_is_tried_again_no_longer_carries_what_was_withdrawn() {
    let mut bench = everything();
    bench.failing.insert("w".to_string(), DeliveryError::Http5xx);
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.feed("t2", facts(SessionState::Working, 1));
    bench.feed("t1", quiet(1));
    bench.feed("t2", quiet(1));
    bench.pass(GRACE + 20);
    assert_eq!(bench.sent[0].seqs(), [1, 2], "the first try, which failed");
    // Before the second try one of the two ends hidden.
    bench.decider.forget_session(HOST, "t1");
    bench.pass(5);
    assert_eq!(bench.times("w"), [GRACE + 20, GRACE + 25]);
    assert_eq!(bench.sent[1].seqs(), [2]);
}

#[test]
fn a_message_under_way_whose_alerts_were_all_withdrawn_is_not_given_up_on_the_record() {
    let mut bench = everything();
    bench.failing.insert("w".to_string(), DeliveryError::Http5xx);
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.feed("t1", quiet(1));
    bench.pass(GRACE + 34);
    assert_eq!(bench.times("w"), [GRACE + 20, GRACE + 25], "two tries failed");
    // The third try is under way when the session ends hidden.
    bench.now += TimeDelta::seconds(1);
    let actions = bench.decider.work(bench.now);
    let [Action::Send { send, .. }] = actions.as_slice() else { panic!("{actions:?}") };
    bench.decider.forget_session(HOST, "t1");
    bench.decider.delivered(*send, Err(DeliveryError::Http5xx), bench.now);
    bench.pass(600);
    assert!(bench.notes.is_empty(), "nothing about a message that held nothing any more: {:?}", bench.notes);
    assert_eq!(bench.times("w"), [GRACE + 20, GRACE + 25], "and it is not tried again");
}

#[test]
fn what_is_held_back_for_a_computer_out_of_reach_is_withdrawn_too() {
    let mut bench = everything();
    for id in ["t1", "t2"] {
        bench.feed_member(id, SessionNow::Running(facts(SessionState::Working, 1)));
        bench.feed_member(id, SessionNow::Running(quiet(1)));
    }
    bench.pass(GRACE);
    // Out of reach before the batch goes out: both exits are held back.
    bench.decider.unreachable(MEMBER);
    bench.pass(300);
    assert!(bench.sent.is_empty());
    // Back: one of the two ended hidden meanwhile.
    bench.decider.forget_session(MEMBER, "t1");
    bench.said(&[("t2", quiet(1))], &[]);
    assert_eq!(bench.times("w"), [GRACE + 300]);
    assert_eq!(bench.sent[0].seqs(), [2]);
}

impl Bench {
    /// "These are my running sessions, and these ended without the hidden
    /// mark", said by the joined computer.
    fn said(&mut self, sessions: &[(&str, SessionFacts)], ended_shown: &[&str]) {
        let sessions = sessions.iter().map(|(id, facts)| ((*id).to_string(), facts.clone()));
        let ended_shown: BTreeSet<String> = ended_shown.iter().map(|id| (*id).to_string()).collect();
        self.decider.picture_said(MEMBER, sessions, &ended_shown, false, self.now);
        self.run();
    }
}

#[test]
fn what_waits_about_a_joined_computers_session_stays_only_when_that_computer_says_it_ended_unhidden() {
    let mut bench = everything();
    for id in ["t1", "t2", "t3"] {
        bench.feed_member(id, SessionNow::Running(facts(SessionState::Working, 1)));
        bench.feed_member(id, SessionNow::Running(quiet(1)));
    }
    bench.pass(GRACE + 5);
    // Its computer lists only one of the three any more. Of the two others
    // it says of one that it ended without the hidden mark, and nothing of
    // the other: that one may have ended hidden.
    bench.said(&[("t3", quiet(1))], &["t2"]);
    bench.pass(60);
    assert_eq!(bench.kinds().len(), 3, "the ledger keeps all three");
    assert_eq!(bench.sent.len(), 1, "{:?}", bench.sent);
    assert_eq!(bench.sent[0].seqs(), [2, 3], "the exit of the one nobody vouched for is not said");
}

#[test]
fn what_waits_about_a_running_session_of_a_computer_that_left_is_not_said() {
    let mut bench = everything();
    // One fell silent and is still running; another worked and ended, and
    // its computer said so itself.
    bench.feed_member("t1", SessionNow::Running(facts(SessionState::Working, 1)));
    bench.feed_member("t1", SessionNow::Running(quiet(1)));
    // And one of this computer fell silent too.
    bench.feed("t1", facts(SessionState::Working, 1));
    bench.feed("t1", quiet(1));
    bench.pass(GRACE);
    bench.feed_member("t2", SessionNow::Running(facts(SessionState::Working, 1)));
    bench.feed_member("t2", SessionNow::Ended);
    bench.pass(5);
    // The joined computer is removed before the batch goes out: nobody can
    // be asked any more whether its running session was hidden meanwhile.
    bench.decider.forget(MEMBER);
    bench.pass(60);
    assert_eq!(bench.kinds().len(), 3);
    assert_eq!(bench.sent.len(), 1, "{:?}", bench.sent);
    assert_eq!(bench.sent[0].seqs(), [2, 3], "this computer's own, and the exit the joined one said itself");
}

#[test]
fn the_name_in_an_alert_is_one_line_like_its_title_and_message() {
    let mut bench = Bench::new(vec![terminal("boss", "t9", &ALL)]);
    bench.feed("t9", facts(SessionState::Idle, 1));
    let named = |name: &str| SessionFacts { name: Some(name.to_string()), ..facts(SessionState::Blocked, 1) };
    // A name with a line break and an escape sequence: typed into a
    // terminal as it is, the second line would be a line of its own.
    bench.feed("t1", named("api\nrm -rf ~\r\u{1b}[2J  x"));
    assert_eq!(bench.ledger[0].name.as_deref(), Some("api rm -rf ~ [2J x"));
    assert_eq!(bench.sent[0].alerts[0].name.as_deref(), Some("api rm -rf ~ [2J x"));
    // A name of nothing but such characters is no name.
    bench.feed("t2", named("\n\t "));
    assert_eq!(bench.ledger[1].name, None);
}

// ---- a channel target -------------------------------------------------------

/// A target that is a name: no session, and nothing the decider can look at.
fn channel(id: &str, name: &str, kinds: &[AlertKind]) -> AlertTarget {
    target(id, TargetKind::Channel, name, kinds)
}

#[test]
fn a_channel_target_gets_what_it_chose_at_once_and_is_retried_without_end_like_a_webhook_target() {
    let mut bench = Bench::new(vec![channel("c", "desk", &URGENT), webhook("w", &URGENT)]);
    bench.decider.set_settings(AlertSettings { reminder_after_s: 1_000_000, ..AlertSettings::default() });
    // Nothing waits under the name: every try fails, and none is the last.
    bench.failing.insert("c".to_string(), DeliveryError::Unreachable);
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.pass(700);
    assert_eq!(bench.times("w"), [0]);
    assert_eq!(bench.times("c"), [0, 5, 15, 35, 75, 155, 315, 615]);
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou], "a retry is not a new alert");
    assert!(bench.refused.is_empty(), "the decider itself holds nothing back: {:?}", bench.refused);
    // It gets through as soon as something takes it, and then it is over.
    bench.failing.clear();
    bench.pass(300);
    assert_eq!(bench.times("c").len(), 9);
    bench.pass(600);
    assert_eq!(bench.times("c").len(), 9);
    // A kind it did not choose never reaches it.
    bench.feed("t2", facts(SessionState::Done, 1));
    bench.pass(60);
    assert_eq!(bench.times("c").len(), 9);
}

#[test]
fn a_channel_target_is_a_name_and_never_taken_for_the_session_of_that_name() {
    // The same value as a terminal target would be the session `t1`: silent
    // about itself, and typed into only while that session can take it.
    let mut bench = Bench::new(vec![channel("c", "t1", &URGENT), channel("d", "desk", &URGENT)]);
    // About the session whose id is its name: sent like any other.
    bench.feed("t1", facts(SessionState::Blocked, 1));
    assert_eq!(bench.times("c"), [0]);
    // No session is called `desk`, and the session `t1` waits itself:
    // neither holds anything back.
    assert_eq!(bench.times("d"), [0]);
    bench.feed("t2", facts(SessionState::Error, 1));
    assert_eq!((bench.times("c"), bench.times("d")), (vec![0, 0], vec![0, 0]));
    assert!(bench.refused.is_empty(), "{:?}", bench.refused);
}

#[test]
fn without_a_channel_target_nothing_is_sent_and_a_new_one_gets_what_is_born_after_it() {
    let mut bench = Bench::new(Vec::new());
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.pass(1000);
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou]);
    assert!(bench.sent.is_empty());
    // Added while that wait lasts: it is not told the old wait, only the next.
    bench.decider.set_targets(vec![channel("c", "desk", &URGENT)]);
    bench.pass(1000);
    assert!(bench.sent.is_empty());
    bench.feed("t2", facts(SessionState::Blocked, 1));
    assert_eq!(bench.sent_to("c").len(), 1);
    assert_eq!(bench.sent_to("c")[0].seqs(), [2]);
    // Removed again: nothing more.
    bench.decider.set_targets(Vec::new());
    bench.feed("t3", facts(SessionState::Error, 1));
    bench.pass(1000);
    assert_eq!(bench.sent.len(), 1);
}

#[test]
fn what_waits_for_a_channel_target_about_a_session_is_not_sent_once_the_session_is_hidden() {
    let hide = |state| SessionFacts { standing: Standing::Unwatched, ..facts(state, 1) };

    // Born, tried and failed (nothing waited under the name): the retry is
    // due when the session is hidden.
    let mut bench = Bench::new(vec![channel("c", "desk", &URGENT)]);
    bench.failing.insert("c".to_string(), DeliveryError::Unreachable);
    bench.feed("t1", facts(SessionState::Blocked, 1));
    assert_eq!(bench.times("c"), [0]);
    bench.pass(2);
    bench.feed("t1", hide(SessionState::Blocked));
    bench.failing.clear();
    bench.pass(2000);
    assert_eq!(bench.times("c"), [0], "no retry about a hidden session");
    assert_eq!(bench.kinds(), [AlertKind::NeedsYou], "the ledger keeps what was born");

    // Born and not yet sent: the ledger has not taken it when the session
    // is hidden. It reaches the ledger and no target.
    let mut bench = Bench::new(vec![channel("c", "desk", &URGENT)]);
    let change = |now| SessionChange { host: HOST.to_string(), id: "t1".to_string(), now, at_start: false };
    bench.decider.session_changed(change(SessionNow::Running(facts(SessionState::Error, 1))), bench.now);
    let actions = bench.decider.work(bench.now);
    assert!(matches!(actions.as_slice(), [Action::Record { .. }]), "{actions:?}");
    bench.decider.session_changed(change(SessionNow::Running(hide(SessionState::Error))), bench.now);
    bench.run();
    bench.pass(2000);
    assert_eq!(bench.kinds(), [AlertKind::Error]);
    assert!(bench.sent.is_empty(), "{:?}", bench.sent);

    // Delivered, and hidden before the reminder is due: no reminder. The
    // same when it ended hidden without anybody seeing it hidden.
    for ended_hidden in [false, true] {
        let mut bench = Bench::new(vec![channel("c", "desk", &URGENT)]);
        bench.feed("t1", facts(SessionState::Blocked, 1));
        bench.pass(100);
        if ended_hidden {
            bench.decider.forget_session(HOST, "t1");
        } else {
            bench.feed("t1", hide(SessionState::Blocked));
        }
        bench.pass(2000);
        assert_eq!(bench.times("c"), [0], "ended hidden: {ended_hidden}");
        assert_eq!(bench.kinds(), [AlertKind::NeedsYou]);
    }
}

// ---- a delivery under way is called back when its session is not to be seen ----

impl Bench {
    /// The number of the message under way that carries exactly the alert `seq`.
    fn under_way_with(&self, seq: u64) -> SendId {
        let found: Vec<SendId> =
            self.under_way.iter().filter(|(_, _, seqs)| *seqs == [seq]).map(|(send, _, _)| *send).collect();
        assert_eq!(
            found.len(),
            1,
            "no single message under way carries only alert {seq}: {:?}",
            self.under_way
        );
        found[0]
    }

    /// A bench whose messages stay under way: a webhook of every kind.
    fn leaving_unanswered() -> Bench {
        let mut bench = everything();
        bench.leave_unanswered = true;
        bench
    }
}

#[test]
fn a_delivery_under_way_is_called_back_when_its_session_ended_hidden() {
    let mut bench = Bench::leaving_unanswered();
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.feed("t2", facts(SessionState::Blocked, 1));
    // A batched message under way too: an exit of a session that fell silent.
    bench.feed("t4", facts(SessionState::Working, 1));
    bench.feed("t4", quiet(1));
    bench.pass(GRACE + 20);
    assert_eq!(bench.under_way.len(), 3, "{:?}", bench.under_way);
    let (first, second, parcel) = (bench.under_way_with(1), bench.under_way_with(2), bench.under_way_with(3));
    assert!(bench.recalled.is_empty());

    // It ended with the hidden mark while its alert was on its way.
    bench.decider.forget_session(HOST, "t1");
    bench.run();
    assert_eq!(bench.recalled, [first], "the wait of that session and no other");
    // The message of the batched class is not called back, not even when its
    // only session ends hidden too (what it carried is withdrawn instead).
    bench.decider.forget_session(HOST, "t4");
    bench.run();
    assert_eq!(bench.recalled, [first], "{:?} is the message of the batched class", parcel);
    assert_ne!(first, second);
    // Nothing is sent about either of them any more, whatever the time.
    bench.pass(2000);
    assert_eq!(bench.under_way.len(), 3, "{:?}", bench.under_way);
    assert_eq!(bench.recalled, [first]);
}

#[test]
fn a_delivery_under_way_is_called_back_when_nobody_vouches_for_the_end_of_its_session() {
    let mut bench = Bench::leaving_unanswered();
    for id in ["t1", "t2", "t3"] {
        bench.feed_member(id, SessionNow::Running(facts(SessionState::Blocked, 1)));
    }
    assert_eq!(bench.under_way.len(), 3, "{:?}", bench.under_way);
    let (first, third) = (bench.under_way_with(1), bench.under_way_with(3));
    // The computer lists only `t2` any more, and says of `t3` that it ended
    // without the hidden mark: nobody says anything of `t1`.
    let blocked = facts(SessionState::Blocked, 1);
    bench.said(&[("t2", blocked)], &["t3"]);
    assert_eq!(bench.recalled, [first], "the one that may have ended hidden, not the one vouched for");
    assert_ne!(first, third);
    bench.pass(2000);
    assert_eq!(bench.under_way.len(), 3, "{:?}", bench.under_way);
    assert_eq!(bench.recalled, [first]);
}

#[test]
fn a_delivery_under_way_is_called_back_when_its_computer_left() {
    let mut bench = Bench::leaving_unanswered();
    bench.feed_member("t1", SessionNow::Running(facts(SessionState::Blocked, 1)));
    bench.feed_member("t2", SessionNow::Running(facts(SessionState::Error, 1)));
    bench.feed("t9", facts(SessionState::Blocked, 1));
    // A message of the batched class about a session of that computer.
    bench.feed_member("t3", SessionNow::Running(facts(SessionState::Working, 1)));
    bench.feed_member("t3", SessionNow::Running(quiet(1)));
    bench.pass(GRACE + 20);
    assert_eq!(bench.under_way.len(), 4, "{:?}", bench.under_way);
    let (first, second, own) = (bench.under_way_with(1), bench.under_way_with(2), bench.under_way_with(3));

    bench.decider.forget(MEMBER);
    bench.run();
    assert_eq!(bench.recalled, [first, second], "its two waits, and neither this computer's nor the batch");
    assert_ne!(first, own);
    bench.pass(2000);
    assert_eq!(bench.under_way.len(), 4, "{:?}", bench.under_way);
    assert_eq!(bench.recalled, [first, second]);
}

#[test]
fn a_wait_that_ends_by_being_answered_or_a_session_that_is_muted_calls_nothing_back() {
    let mut bench = Bench::leaving_unanswered();
    bench.feed("t1", facts(SessionState::Blocked, 1));
    bench.feed("t2", facts(SessionState::Blocked, 1));
    bench.feed("t3", facts(SessionState::Error, 1));
    assert_eq!(bench.under_way.len(), 3, "{:?}", bench.under_way);
    // Answered: the session is working again. The delivery goes on.
    bench.feed("t1", facts(SessionState::Working, 1));
    // Muted: the immediate class does not care about a mute.
    bench.feed("t2", SessionFacts { muted: true, ..facts(SessionState::Blocked, 1) });
    // It ended, as a session that was not hidden.
    bench.end("t3");
    bench.pass(60);
    assert!(bench.recalled.is_empty(), "{:?}", bench.recalled);
    assert_eq!(bench.under_way.len(), 3, "{:?}", bench.under_way);
}
