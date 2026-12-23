#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! What a failure of a test whose text is not written by hand may say in a public log
//! (`tenawa_testkit::scrub`, `Hide::for_a_public_log`): invented values, on every system.

use std::path::Path;
use std::process::Command;
use tenawa_testkit::scrub::{Hide, hide_panics_from_the_public_log};

/// An invented account, with a name long enough to have a short one, and its short name.
const ACCOUNT: &str = "janepersona";
const SHORT: &str = "JANEPE~1";
const COMPUTER: &str = "INVENTED-PC-42";

#[test]
fn no_form_of_a_path_an_account_or_a_pipe_name_survives() {
    let profile = format!(r"C:\Users\{ACCOUNT}");
    let temp = format!(r"C:\Users\{ACCOUNT}\AppData\Local\Temp");
    let hide = Hide::for_a_public_log(
        &[(Path::new(&temp), "<temp>"), (Path::new(&profile), "<profile>")],
        &[COMPUTER, ACCOUNT],
    );
    let mut texts = Vec::new();
    for folder in [temp.clone(), temp.replace(ACCOUNT, SHORT), profile.replace(ACCOUNT, SHORT)] {
        let path = format!(r"{folder}\tnw-1\state\core.log");
        texts.push(path.clone());
        texts.push(path.replace('\\', r"\\"));
        texts.push(path.replace('\\', r"\\\\"));
        texts.push(path.replace('\\', "/"));
        texts.push(path.to_uppercase());
    }
    // The user part of the engine's pipe name is the account's with letters left out: no value holds it.
    texts.push(r#"engine pipes now: ["herdr-core-janeprsn-tw0a1b2c3d.sock"]"#.to_string());
    texts.push(r"\\.\pipe\herdr-core-jane prsn-tw0a1b2c3d.holder.0a1b2c3d.sock".to_string());
    texts.push(format!("user {ACCOUNT} ({SHORT}) on {}", COMPUTER.to_lowercase()));
    for text in texts {
        let said = hide.text(&text).to_lowercase();
        for hidden in ["janepe", "janeprsn", "jane prsn", "invented-pc"] {
            assert!(!said.contains(hidden), "`{hidden}` is left in what came back of `{text}`: `{said}`");
        }
    }
    // A folder that holds no name is hidden as a folder, in every form: nothing else would take it away.
    let checkout = r"D:\invented-root\checkout";
    let hide = Hide::for_a_public_log(&[(Path::new(checkout), "<workspace>")], &[]);
    for text in [
        checkout.to_string(),
        checkout.replace('\\', r"\\"),
        checkout.replace('\\', r"\\\\"),
        checkout.replace('\\', "/"),
    ] {
        assert_eq!(hide.text(&text), "<workspace>", "{text}");
    }
    // And what is not the machine's is left as it is.
    let kept = "session tw0a1b2c3d; herdr-core.exe in ~/work; a~b 1~2x";
    assert_eq!(hide.text(kept), kept);
}

/// The variable that makes the test below the child that panics.
const CHILD: &str = "TNW_PUBLIC_LOG_CHILD";

#[test]
fn a_panic_says_nothing_of_the_machine_once_the_hiding_is_in() {
    if std::env::var_os(CHILD).is_some() {
        hide_panics_from_the_public_log();
        let profile = std::env::var("USERPROFILE").unwrap();
        panic!("could not open {profile}/x.txt");
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_panic_says_nothing_of_the_machine_once_the_hiding_is_in", "--nocapture"])
        .env(CHILD, "1")
        .env("USERPROFILE", format!("/invented/{ACCOUNT}"))
        .output()
        .unwrap();
    let said =
        format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(!output.status.success(), "the child did not panic");
    assert!(said.contains("could not open <profile>/x.txt"), "the panic is not said hidden");
    assert!(!said.contains(ACCOUNT), "the account is in what the panic said");
}
