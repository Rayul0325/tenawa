#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stderr, clippy::print_stdout)]
//! A folder that another identity owns is refused (decision 0101). This is a test binary of its
//! own because making the folder needs `SeRestorePrivilege`, which is turned on for the whole
//! process: with it, a handle opened with backup semantics gets rights that would hide, in the
//! other tests, a repair that cannot be opened. Those tests run in another process.

mod common;

use common::*;
use tenawa_core::descriptor::Who;
use tenawa_store::Store;

#[test]
fn a_folder_owned_by_another_identity_is_refused() {
    let place = Place::new("another");
    place.parents();
    let privileged = enable_restore_privilege();
    eprintln!("SeRestorePrivilege turned on: {privileged}");
    assert!(
        privileged,
        "this test needs a process that may give an object another owner (the runner's account may)"
    );
    // The data folder is owned by SYSTEM, and the account may enter it. In it is a file that the
    // store WOULD repair if it reached it (the account owns it, and it has an entry for everyone):
    // so that a store that looked at the files before the folder is seen, by the file having been
    // changed, and not only by what the error says.
    make_folder(&place.dirs.data, &format!("O:SYD:P{}", list("", true)));
    let file = place.data("connections.json");
    make_file(&file, &format!("O:{}D:P{}", me(), list("(A;;FR;;;WD)", false)));
    let folder_before = seen(&place.dirs.data);
    let file_before = seen(&file);
    say("data folder", &folder_before);
    say("file in it, before", &file_before);
    assert_eq!(folder_before.descriptor.owner, Who::System, "{folder_before:?}");
    assert!(
        !file_before.is_the_accounts_alone()
            && file_before.descriptor.entries.iter().any(|ace| ace.who == Who::Other),
        "the file in the folder is not one the store would repair: {file_before:?}"
    );

    let error = Store::open(&place.dirs).unwrap_err().to_string();
    eprintln!("refused with: {error}");
    assert!(error.contains("is not owned by this account"), "{error}");
    assert!(error.contains(&place.dirs.data.display().to_string()), "{error}");
    assert!(!error.contains("connections.json"), "the folder is looked at before the files in it: {error}");
    assert!(!error.contains("S-1-"), "{error}");

    // Nothing was changed: the folder is still SYSTEM's, and the file in it was not looked at,
    // so its descriptor is what it was (read back, not guessed).
    assert_eq!(seen(&place.dirs.data).descriptor.owner, Who::System);
    let file_after = seen(&file);
    say("file in it, after", &file_after);
    assert_eq!(format!("{:?}", file_after.descriptor), format!("{:?}", file_before.descriptor));
}
