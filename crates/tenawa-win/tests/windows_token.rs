#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stderr)]
//! The access token of the test's own process, read through the one reader (decision 0104). The
//! test runs on the GitHub Windows runner, whose account is elevated, so the level it prints is
//! High there; the test says what it saw and only demands what holds for any account: the account
//! is a SID, the level is one of the named ones, and a second reading is the same as the first.

use tenawa_core::descriptor::{Integrity, sid_to_string};

#[test]
fn the_process_reads_its_own_account_and_integrity_once() {
    let caller = tenawa_win::caller().unwrap();
    let level = tenawa_win::integrity().unwrap();
    // The account is a SID (revision 1) that can be written as text, and is not shown here.
    assert_eq!(caller.sid[0], 1, "not a SID of revision 1: {:?}", caller.sid);
    assert!(sid_to_string(&caller.sid).is_some_and(|text| text.starts_with("S-1-")));
    eprintln!("TOKEN-FACTS integrity={level:?} elevated={}", caller.elevated);
    // A process that runs a test is not a sandbox and is no system service.
    assert!(
        matches!(level, Integrity::Medium | Integrity::High),
        "a test process read as {level:?}; if this is a sandbox, the test needs another rule"
    );
    // Read once: the same answers again, from the same cached value.
    assert!(std::ptr::eq(tenawa_win::caller().unwrap(), caller));
    assert_eq!(tenawa_win::integrity().unwrap(), level);
}
