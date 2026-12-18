#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stderr, clippy::print_stdout)]
//! A store that an elevated process wrote, opened by an ordinary process of the same account
//! (phase W1-다; decision 0101). On the GitHub Windows runner the test account is always elevated: what
//! it makes without saying belongs to the Administrators group, and so does a file that is dropped
//! into the store's folder the plain way. The person's own session is not elevated; the rig
//! (`tenawa_testkit::rig`) runs a child with a token whose Administrators group is deny-only, whose
//! default owner is the account and whose integrity level is Medium, and the child opens the store.
//!
//! This test lives here and not in the testkit because it needs the store; the testkit depends on
//! no tenawa crate, the store depends on the testkit only for tests, so there is no cycle. The child
//! is this test program again, started with `--ignored --exact <one test>`.
//!
//! The parent says one line about the rig: `RIG=built` (the child ran and said its token is an
//! ordinary process's: then the real assertions hold or the test fails) or `RIG=unknown <step>:
//! <reason>` (the rig could not be made: the test passes and says nothing about the store).

mod common;

use common::{Seen, seen};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use tenawa_core::descriptor::Who;
use tenawa_core::names::Dirs;
use tenawa_store::{Mark, Store};
use tenawa_testkit::guard::passed_through;
use tenawa_testkit::rig::{self, RigError};

const OPENS: &str = "rig_child_opens_the_store";
/// The two folders the parent hands the child. They are not `TENAWA_*`: a variable a person may have set
/// for tenawa itself is never read by a child, and the child takes the folders from these only.
const ENV_CONFIG: &str = "TNW_RIG_CONFIG";
const ENV_DATA: &str = "TNW_RIG_DATA";
/// The file that is dropped into the store's folder with plain `std::fs`.
const DROPPED: &str = "history.jsonl";

fn say_unknown(error: &RigError) {
    println!("{}", rig::unknown_line(error));
    println!("    the whole reason: {}", error.reason);
    match rig::lowered::own_facts() {
        Ok(facts) => println!("    this process: {}", facts.line()),
        Err(why) => println!("    this process: its token could not be read: {why}"),
    }
}

/// The folders of this test: a scratch folder under the temporary folder, with the two folders the
/// store is given by `TENAWA_*` variables inside it.
struct Scratch {
    root: std::path::PathBuf,
    dirs: Dirs,
}

impl Scratch {
    fn new() -> Scratch {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let root = std::env::temp_dir().join(format!("tnw-medium-{}-{nanos}", std::process::id()));
        fs::create_dir_all(root.join("tmp")).unwrap();
        let config = root.join("config");
        let data = root.join("data");
        let dirs = Dirs { config, data };
        Scratch { root, dirs }
    }

    /// The whole environment of the child: the machine-level variables of the test space, and the two
    /// folders; nothing else of this process.
    fn env(&self) -> BTreeMap<String, String> {
        let mut env = passed_through(|name| std::env::var(name).ok());
        env.insert("TEMP".to_string(), self.root.join("tmp").display().to_string());
        env.insert("TMP".to_string(), self.root.join("tmp").display().to_string());
        env.insert(ENV_CONFIG.to_string(), self.dirs.config.display().to_string());
        env.insert(ENV_DATA.to_string(), self.dirs.data.display().to_string());
        env
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn who(seen: &Seen) -> Who {
    seen.descriptor.owner
}

/// Every file and folder of the store, with what it is.
fn everything(dirs: &Dirs) -> Vec<(String, Seen)> {
    let mut found = Vec::new();
    for folder in [&dirs.config, &dirs.data] {
        found.push((folder.display().to_string(), seen(folder)));
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                found.push((path.display().to_string(), seen(&path)));
            }
        }
    }
    found
}

#[test]
fn a_store_written_elevated_opens_at_medium() {
    match rig::lowered::own_facts() {
        Ok(facts) if facts.elevated => {}
        Ok(facts) => {
            let error = RigError::new(
                rig::step::PARENT,
                format!(
                    "this process is not elevated, so what it writes is not the Administrators group's ({})",
                    facts.line()
                ),
            );
            say_unknown(&error);
            return;
        }
        Err(error) => {
            say_unknown(&error);
            return;
        }
    }
    let scratch = Scratch::new();
    // The elevated process opens the store, lets it write, and drops one file in the plain way.
    let store = Store::open(&scratch.dirs).unwrap_or_else(|error| panic!("the store does not open: {error}"));
    assert!(store.set_mark(Mark::Hidden, "s1").unwrap());
    let dropped = scratch.dirs.data.join(DROPPED);
    fs::write(&dropped, b"{}\n").unwrap();
    let before = seen(&dropped);
    println!(
        "the file dropped in before the child: owner {:?}, entries {}",
        who(&before),
        before.descriptor.entries.len()
    );
    assert_eq!(
        who(&before),
        Who::Administrators,
        "the fixture is not what an elevated process makes: {before:?}"
    );
    drop(store);

    let program = std::env::current_exe().unwrap();
    let child = match rig::lowered::run_child_test(&program, OPENS, &scratch.env(), &scratch.root.join("rig"))
    {
        Ok(child) => child,
        Err(error) => {
            say_unknown(&error);
            return;
        }
    };
    println!("{}", child.built_line());
    if let Some(note) = child.token_note() {
        println!("    {note}");
    }
    println!("{}", rig::indented(&child.report.both()));
    println!(
        "    this process: {}",
        rig::lowered::own_facts().map_or_else(|why| why.to_string(), |facts| facts.line())
    );

    assert_eq!(child.report.exit_code, 0, "the child test failed\n{}", child.report.both());
    assert_eq!(rig::word_of(&child.report.stdout, "STORE"), Some("opened"), "{}", child.report.both());
    assert_eq!(
        rig::word_of(&child.report.stdout, "HIDDEN"),
        Some("s1"),
        "what the elevated process wrote was not read back\n{}",
        child.report.both()
    );
    // What the descriptors say afterwards: the account owns every file and folder of the store, and
    // each is the account's alone (the file dropped in was taken back).
    let found = everything(&scratch.dirs);
    assert!(found.len() >= 4, "{found:?}");
    for (name, one) in &found {
        assert_eq!(who(one), Who::Me, "{name} is not owned by the account: {one:?}");
        assert!(one.is_the_accounts_alone(), "{name} is not the account's alone: {one:?}");
    }
    let after = seen(Path::new(&dropped));
    assert!(after.is_the_accounts_alone(), "the file dropped in was not taken back: {after:?}");
    assert_eq!(fs::read(&dropped).unwrap(), b"{}\n", "its content is untouched");
}

#[test]
#[ignore = "run by the test that starts it, as a child at the medium integrity level"]
fn rig_child_opens_the_store() {
    // Nothing is done, not even a default folder looked up, unless the rig of a test in this scratch
    // folder started this child: it is refused (by failing) otherwise.
    let scope = rig::require_parent(OPENS, &[ENV_CONFIG, ENV_DATA]).unwrap_or_else(|why| {
        panic!("refusing to run `{OPENS}`: it is a child that the rig of a test starts, and {why}")
    });
    rig::lowered::print_own_facts();
    let dirs = Dirs {
        config: scope.folder(ENV_CONFIG).unwrap().to_path_buf(),
        data: scope.folder(ENV_DATA).unwrap().to_path_buf(),
    };
    let store =
        Store::open(&dirs).unwrap_or_else(|error| panic!("the store does not open at medium: {error}"));
    println!("STORE=opened");
    let hidden = store.marked(Mark::Hidden).unwrap();
    println!("HIDDEN={}", hidden.iter().cloned().collect::<Vec<_>>().join(","));
}
