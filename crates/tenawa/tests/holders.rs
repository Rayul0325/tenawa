#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The service looks after captured sessions: one whose holder process was
//! killed is ended, unless it is kept, and what it leaves in the engine is
//! removed; and the marks of ended sessions are forgotten.

mod common;

use common::{HolderProcess, Service, cli, engine, eventually_async, plain_session, write_settings};
use std::collections::BTreeMap;
use tenawa_capture::{Holder, captured_labels};
use tenawa_core::names::Dirs;
use tenawa_engine::EngineExt;
use tenawa_store::{Mark, Store};
use tenawa_testkit::EngineSpace;

fn captured(holder: &HolderProcess, kept: bool) -> BTreeMap<String, String> {
    let mut labels = captured_labels(Holder::new(holder.id()));
    if kept {
        labels.insert("tenawa.kept".to_string(), "true".to_string());
    }
    labels
}

async fn state_of(space: &EngineSpace, address: &str) -> String {
    engine(space).get(address).await.unwrap().state.clone()
}

/// Wait until the service has ended `address` and removed what it left in
/// the engine: an ended session's record is of no use to anybody.
async fn ended(space: &EngineSpace, address: &str) {
    eventually_async(&format!("the service to end {address} and remove its record"), || async {
        engine(space).get(address).await.is_err_and(|error| error.is_not_found()).then_some(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_whose_holder_was_killed_is_ended_unless_it_is_kept() {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, "[capture]\nholder_check_s = 1\n");
    let _service = Service::start(&space);

    let (mut gone, mut gone_kept, mut alive) =
        (HolderProcess::start(), HolderProcess::start(), HolderProcess::start());
    let unkept = plain_session(&space, "unkept", captured(&gone, false)).await;
    let kept = plain_session(&space, "kept", captured(&gone_kept, true)).await;
    let held = plain_session(&space, "held", captured(&alive, false)).await;
    // Not a captured session, although it carries the label of a dead holder.
    let mut not_captured = captured(&gone, false);
    not_captured.insert("tenawa.origin".to_string(), "opened".to_string());
    let opened = plain_session(&space, "opened", not_captured).await;

    gone.kill_hard();
    gone_kept.kill_hard();

    ended(&space, &unkept).await;
    // The round that ended it looked at the others too, and left them.
    for (name, address) in [("kept", &kept), ("held", &held), ("opened", &opened)] {
        assert_eq!(state_of(&space, address).await, "live", "{name}");
    }
    // Taking the keep off lets the next round end it.
    engine(&space).label(&kept, &BTreeMap::from([("tenawa.kept".to_string(), String::new())])).await.unwrap();
    ended(&space, &kept).await;
    assert_eq!(state_of(&space, &held).await, "live");
    alive.kill_hard();
    ended(&space, &held).await;
    assert_eq!(state_of(&space, &opened).await, "live");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn holders_that_vanished_while_the_service_was_off_are_found_when_it_starts() {
    let space = EngineSpace::start().unwrap();
    // The next round after the first is an hour away: only the one at the
    // start can do it.
    write_settings(&space, "[capture]\nholder_check_s = 3600\n");
    let (mut gone, mut gone_kept) = (HolderProcess::start(), HolderProcess::start());
    let unkept = plain_session(&space, "unkept", captured(&gone, false)).await;
    let kept = plain_session(&space, "kept", captured(&gone_kept, true)).await;
    gone.kill_hard();
    gone_kept.kill_hard();
    assert_eq!(state_of(&space, &unkept).await, "live", "nobody is there to end it yet");

    let service = Service::start(&space);
    ended(&space, &unkept).await;
    assert_eq!(state_of(&space, &kept).await, "live");
    // The service writes its line after the engine has ended the session:
    // the state can be seen a moment before the line is there.
    service.wait_for_log(format!("ended session {unkept}"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_marks_of_a_session_are_forgotten_when_it_ends() {
    let space = EngineSpace::start().unwrap();
    write_settings(&space, "[capture]\nholder_check_s = 1\n");
    let _service = Service::start(&space);
    let stays = plain_session(&space, "stays", BTreeMap::new()).await;
    let leaves = plain_session(&space, "leaves", BTreeMap::new()).await;
    for address in [&stays, &leaves] {
        assert_eq!(cli(&space, &["hide", address]).0, 0);
    }
    let store = Store::open(&Dirs { config: space.config_dir(), data: space.data_dir() }).unwrap();
    store.set_mark(Mark::Muted, &leaves).unwrap();
    assert_eq!(store.marked(Mark::Hidden).unwrap().len(), 2);

    engine(&space).kill(&leaves).await.unwrap();
    // (The two marks are taken off one after the other: wait for both.)
    eventually_async("the marks of the ended session to be forgotten", || async {
        let hidden = store.marked(Mark::Hidden).unwrap();
        (hidden.len() == 1 && store.marked(Mark::Muted).unwrap().is_empty()).then_some(())
    })
    .await;
    assert_eq!(store.marked(Mark::Hidden).unwrap().into_iter().collect::<Vec<_>>(), [stays]);
}
