#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! What the failures of the tests of the real service may say (`tenawa_testkit::scrub`), one thing in each test: the
//! text of a failure goes to the public log of the Windows job, and these run on every system.

use std::path::{Path, PathBuf};
use tenawa_testkit::scrub::{Hide, one_line, tail};

/// A scratch folder that is removed when the test ends.
struct Folder(PathBuf);

impl Folder {
    fn new(label: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("tnw-scrub-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The names that the tests hide: not a part of any word of the fixed lines, and not a part of each other.
const COMPUTER: &str = "FV-AZ4182-309";
const ACCOUNT: &str = "runneradmin";

#[test]
fn a_folder_is_hidden_as_it_was_given() {
    let folder = Folder::new("given");
    let given = folder.0.display().to_string();
    let hide = Hide::new().path(&folder.0, "<space>");
    let said = hide.text(&format!("could not open {given}{}x.txt: denied", std::path::MAIN_SEPARATOR));
    assert_eq!(said, format!("could not open <space>{}x.txt: denied", std::path::MAIN_SEPARATOR));
}

#[cfg(unix)]
#[test]
fn a_folder_is_hidden_in_its_long_form_too() {
    // The folder is given by a link, and the program under test says where the link leads (as `RUNNER~1` and the
    // long name of the account are two forms of one place).
    let folder = Folder::new("long");
    let real = folder.0.join("real");
    std::fs::create_dir_all(&real).unwrap();
    let link = folder.0.join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let long = std::fs::canonicalize(&link).unwrap();
    assert_ne!(long, link, "the long form must differ from the given one for this test to mean anything");
    let said = Hide::new().path(&link, "<space>").text(&format!("opened {}/file", long.display()));
    assert_eq!(said, "opened <space>/file");
}

#[test]
fn a_folder_is_hidden_with_doubled_backslashes() {
    // How a JSON text or a debug print writes a Windows path. The folder need not be there: the given form is hidden.
    let path = Path::new(r"C:\Users\someone\AppData\Local\Temp\tnw-space-1");
    let said = Hide::new()
        .path(path, "<space>")
        .text(r#"{"path":"C:\\Users\\someone\\AppData\\Local\\Temp\\tnw-space-1\\rig"}"#);
    assert_eq!(said, r#"{"path":"<space>\\rig"}"#);
}

#[test]
fn a_folder_is_hidden_with_forward_slashes() {
    let path = Path::new(r"C:\Users\someone\AppData\Local\Temp\tnw-space-1");
    let said =
        Hide::new().path(path, "<space>").text("at C:/Users/someone/AppData/Local/Temp/tnw-space-1/rig/x");
    assert_eq!(said, "at <space>/rig/x");
}

#[test]
fn a_folder_is_hidden_as_the_folder_it_is_and_not_as_the_one_it_is_in() {
    let outer = Path::new(r"C:\Users\someone\AppData\Local\Temp");
    let inner = Path::new(r"C:\Users\someone\AppData\Local\Temp\tnw-space-1");
    // The outer one is added first: the order of adding is not what decides.
    let hide = Hide::new().path(outer, "<temp>").path(inner, "<space>");
    assert_eq!(hide.text(r"C:\Users\someone\AppData\Local\Temp\tnw-space-1\a"), r"<space>\a");
    assert_eq!(hide.text(r"C:\Users\someone\AppData\Local\Temp\other\a"), r"<temp>\other\a");
}

#[test]
fn a_name_is_hidden_in_any_letter_case() {
    let hide = Hide::new().name(COMPUTER, "<name>").name(ACCOUNT, "<name>");
    let said = hide.text(&format!(
        "host {} user {} path C:\\Users\\{}\\x",
        COMPUTER.to_lowercase(),
        ACCOUNT.to_uppercase(),
        ACCOUNT
    ));
    assert_eq!(said, "host <name> user <name> path C:\\Users\\<name>\\x");
}

#[test]
fn a_name_of_fewer_than_three_letters_is_not_hidden() {
    let said = Hide::new().name("ab", "<name>").name("", "<name>").text("a table of abs and an abacus");
    assert_eq!(said, "a table of abs and an abacus");
}

#[test]
fn a_variable_of_the_environment_is_hidden_as_a_name_and_one_that_is_not_set_is_skipped() {
    // `PATH` is set on every system; the other variable is set nowhere.
    let path = std::env::var("PATH").unwrap();
    let said = Hide::new()
        .from_environment(&["TNW_SCRUB_TEST_A_VARIABLE_THAT_IS_SET_NOWHERE", "PATH"], "<name>")
        .text(&format!("x {path} y"));
    assert_eq!(said, "x <name> y");
}

#[test]
fn the_value_that_names_a_pipe_is_hidden_whole_whatever_follows_it() {
    let said = Hide::new()
        .text(r"\\.\pipe\tnw_pipe_0123456789abcdef0123456789ABCDEF, then tnw_pipe_ff and TNW_PIPE_A1.");
    assert_eq!(said, r"\\.\pipe\<value>, then <value> and <value>.");
}

#[test]
fn a_hidden_name_inside_the_digits_of_the_value_does_not_cut_it_in_two() {
    // `abc` is a name AND three of the digits: the value goes first, so no digit is left behind.
    let said = Hide::new().name("abc", "<name>").text("tnw_pipe_00abc99fedcba and abc");
    assert_eq!(said, "<value> and <name>");
}

#[test]
fn what_stands_in_the_place_of_a_hidden_text_is_never_looked_into() {
    // The account is called `space`: the word `<space>` that stands for the folder must not become `<<name>>`.
    let hide = Hide::new().path(Path::new(r"C:\x\y\z"), "<space>").name("space", "<name>");
    assert_eq!(hide.text(r"in C:\x\y\z and a space"), "in <space> and a <name>");
}

#[test]
fn nothing_that_is_hidden_is_in_what_comes_back() {
    let folder = Folder::new("all");
    let given = folder.0.display().to_string();
    let hide = Hide::new().path(&folder.0, "<space>").name(COMPUTER, "<name>").name(ACCOUNT, "<name>");
    let text = format!("{given}\\a {COMPUTER} {ACCOUNT} tnw_pipe_deadbeef01 {given}/b");
    let said = hide.text(&text);
    for hidden in [given.as_str(), COMPUTER, ACCOUNT, "tnw_pipe_"] {
        assert!(!said.contains(hidden), "a hidden text is in what came back ({} characters)", said.len());
    }
}

#[test]
fn the_fixed_words_of_the_lines_of_the_tests_are_left_alone() {
    let folder = Folder::new("fixed");
    let hide = Hide::new().path(&folder.0, "<space>").name(COMPUTER, "<name>").name(ACCOUNT, "<name>");
    for line in [
        "SERVE-STATUS=running role=alone computers=0 (the service runs only at the ordinary level)",
        "OVERVIEW-LOOK=listed look-shows-42 session-in-overview=true",
        "OVERVIEW-LOOK=the-screen-never-showed-42 tries=12 limit=40s last=[exit=0 screen=[ 42 ]]",
        "CHANGING-TOOLS=unsupported say press screen-unchanged",
        "HIDE=marked-and-shown-hidden row-hidden=true look-hidden=true mark-in-file unhidden-takes-all-back",
        "SERVICE-PIPE=owner-me exact masks=0x001F01FF/0x001F01FF label=medium instances=3",
        "NAME-TAKEN=serve-refused-without-the-name planted-pipe-got-0-bytes planted=not-opened",
        "REMOTE=refused os-error=5 control-opened=true control-connected=true",
        "STORE-AT-MEDIUM=opened last-error=none config=owner=me list=2 protected [+system:1F01FF,+me:1F01FF]",
        "SETTINGS-AT-MEDIUM=read engine_start=self last-error=none file=owner=me list=2 protected []",
        "ENGINE-START-SELF=said-and-started-nothing others=0 said-once engine-pipes=0",
    ] {
        assert_eq!(hide.text(line), line);
    }
}

#[test]
fn a_text_is_made_one_line_and_cut_after_the_hiding() {
    assert_eq!(one_line("first\r\n  second line \n\n third", 100), "first | second line | third");
    let cut = one_line(&"x".repeat(50), 10);
    assert_eq!(cut, format!("{}...", "x".repeat(10)));
    assert_eq!(one_line("abc", 3), "abc");
    // Counted in characters, not bytes: a cut never lands inside one.
    assert_eq!(one_line("ééééé", 2), "éé...");
}

#[test]
fn the_end_of_a_log_is_kept_when_it_is_cut() {
    assert_eq!(tail("abcdefghij", 4), "...ghij");
    assert_eq!(tail("abcd", 4), "abcd");
    assert_eq!(tail("ab", 4), "ab");
    // Counted in characters, not bytes.
    assert_eq!(tail("ééééé", 2), "...éé");
}
