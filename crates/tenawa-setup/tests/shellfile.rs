#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Capture on and off, on start-up files inside a scratch home. No real
//! start-up file is read or written.

mod support;

use portable_pty::CommandBuilder;
use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use support::{Fake, Scratch, mode_of, write_program};
use tenawa_capture::{Shell, capture_line, has_capture_line, line_marker};
use tenawa_setup::shellfile::every_startup_file;
use tenawa_setup::{Change, FileChange, Os, ShellFileError, capture_off, capture_on, default_shell};

/// How often the capture line is in a file.
fn lines_in(file: &Path) -> usize {
    fs::read_to_string(file).map_or(0, |text| text.matches(&line_marker()).count())
}

/// Run `work` on the scratch computer with these variables.
fn with_place<T>(
    scratch: &Scratch,
    more: &[(&str, &str)],
    work: impl FnOnce(&tenawa_setup::Place<'_>) -> T,
) -> T {
    let fake = Fake::untouched();
    let env = scratch.env(more);
    let lookup = |key: &str| env.get(key).cloned();
    work(&scratch.place(&lookup, &fake, Os::MacOs))
}

fn on(scratch: &Scratch, shell: Shell) -> tenawa_setup::CaptureOn {
    with_place(scratch, &[], |place| capture_on(place, shell)).unwrap()
}

/// Switch off; every file is expected to be done with.
fn off(scratch: &Scratch) -> Vec<FileChange> {
    let off = with_place(scratch, &[], capture_off);
    assert!(off.left.is_empty(), "{:?}", off.left);
    off.files
}

fn changes(files: &[FileChange]) -> Vec<(String, Change)> {
    files
        .iter()
        .map(|file| (file.file.file_name().unwrap().to_string_lossy().into_owned(), file.change))
        .collect()
}

/// (That switching on twice leaves the line once is tested with the whole
/// command: `tenawa setup` run twice.)
#[test]
fn switching_on_puts_in_the_line_that_names_the_program_by_its_full_path() {
    let scratch = Scratch::new();
    let file = scratch.home().join(".zshrc");
    let first = on(&scratch, Shell::Zsh);
    assert_eq!(changes(&first.files), [(".zshrc".to_string(), Change::Created)]);
    assert_eq!(first.login_bash_misses, None);
    let text = fs::read_to_string(&file).unwrap();
    let line = capture_line(Shell::Zsh, scratch.tenawa().to_str().unwrap()).unwrap();
    assert_eq!(text, format!("{line}\n"));
    assert!(text.contains(&format!("$({} capture run --shell zsh", scratch.tenawa().display())), "{text}");
    assert_eq!(mode_of(&file), 0o644);
}

#[test]
fn every_other_byte_and_the_permissions_of_the_file_stay() {
    let scratch = Scratch::new();
    let file = scratch.home().join(".zshrc");
    // Windows line ends, tabs, trailing spaces, no line break at the end.
    let own = "# mine\r\nexport PATH=\"$HOME/bin:$PATH\"   \r\n\talias l='ls -la'\n\n\nprompt='%~ %# '";
    fs::write(&file, own).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();

    assert_eq!(changes(&on(&scratch, Shell::Zsh).files), [(".zshrc".to_string(), Change::Changed)]);
    let with_line = fs::read_to_string(&file).unwrap();
    assert_eq!(lines_in(&file), 1);
    assert!(with_line.ends_with(own), "what was there is there unchanged, after the line");
    assert_eq!(mode_of(&file), 0o600, "the permissions are kept");

    assert_eq!(changes(&off(&scratch)), [(".zshrc".to_string(), Change::Changed)]);
    assert_eq!(fs::read_to_string(&file).unwrap(), own, "byte for byte what it was");
    assert_eq!(mode_of(&file), 0o600);
    // No temporary file is left next to it.
    let left: Vec<_> =
        fs::read_dir(scratch.home()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(left, [".zshrc"]);
    // Off again: nothing to do.
    assert!(off(&scratch).is_empty());
}

#[test]
fn a_file_that_is_a_link_is_written_through_and_stays_a_link() {
    let scratch = Scratch::new();
    let dotfiles = scratch.home().join("dotfiles");
    fs::create_dir_all(&dotfiles).unwrap();
    let target = dotfiles.join("zshrc");
    fs::write(&target, "export A=1\n").unwrap();
    let link = scratch.home().join(".zshrc");
    std::os::unix::fs::symlink("dotfiles/zshrc", &link).unwrap();

    assert_eq!(changes(&on(&scratch, Shell::Zsh).files), [(".zshrc".to_string(), Change::Changed)]);
    assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link is still a link");
    assert_eq!(fs::read_link(&link).unwrap(), PathBuf::from("dotfiles/zshrc"));
    assert_eq!(lines_in(&target), 1);
    assert!(fs::read_to_string(&target).unwrap().ends_with("export A=1\n"));

    off(&scratch);
    assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    assert_eq!(fs::read_to_string(&target).unwrap(), "export A=1\n");

    // A linked file that holds nothing but the line is emptied, not deleted: the link must not dangle.
    fs::write(&target, "").unwrap();
    on(&scratch, Shell::Zsh);
    assert_eq!(changes(&off(&scratch)), [(".zshrc".to_string(), Change::Changed)]);
    assert_eq!(fs::read_to_string(&target).unwrap(), "");
    assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());

    // A link that leads nowhere is refused: there is no file to write through to.
    let scratch = Scratch::new();
    let link = scratch.home().join(".zshrc");
    std::os::unix::fs::symlink("gone/zshrc", &link).unwrap();
    let refused = with_place(&scratch, &[], |place| capture_on(place, Shell::Zsh)).unwrap_err();
    assert!(matches!(&refused, ShellFileError::BrokenLink(path) if *path == link), "{refused:?}");
    assert!(!scratch.home().join("gone").exists());
}

#[test]
fn a_file_that_cannot_be_rewritten_safely_is_refused_and_left_alone() {
    // Switching on does not write into a file that is not text.
    let scratch = Scratch::new();
    let file = scratch.home().join(".zshrc");
    fs::write(&file, b"export A=1\n\xff\xfe binary\n").unwrap();
    let refused = with_place(&scratch, &[], |place| capture_on(place, Shell::Zsh)).unwrap_err();
    assert!(matches!(&refused, ShellFileError::NotText(path) if *path == file), "{refused:?}");
    assert_eq!(fs::read(&file).unwrap(), b"export A=1\n\xff\xfe binary\n");
    // (Switching off reads it as it is: it holds no line, so it stays as it is.)
    assert!(off(&scratch).is_empty());
    assert_eq!(fs::read(&file).unwrap(), b"export A=1\n\xff\xfe binary\n");

    // A folder where the file would be.
    let scratch = Scratch::new();
    fs::create_dir_all(scratch.home().join(".zshrc")).unwrap();
    let refused = with_place(&scratch, &[], |place| capture_on(place, Shell::Zsh)).unwrap_err();
    assert!(matches!(refused, ShellFileError::NotAFile(_)), "{refused:?}");

    // A program path that cannot stand in a line.
    let scratch = Scratch::new();
    let fake = Fake::untouched();
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let mut place = scratch.place(&lookup, &fake, Os::MacOs);
    place.program = PathBuf::from("/opt/te\nnawa");
    assert!(matches!(capture_on(&place, Shell::Zsh), Err(ShellFileError::NoLine(_))));
    assert!(!scratch.home().join(".zshrc").exists());
}

#[test]
fn bash_gets_the_line_where_a_login_shell_and_where_any_other_reads() {
    let home_file = |scratch: &Scratch, name: &str| scratch.home().join(name);

    // Nothing there: `.bashrc`, and `.bash_profile` for a login bash; that it was
    // created is said (a `.profile` made later would not be read by a login bash).
    let scratch = Scratch::new();
    let done = on(&scratch, Shell::Bash);
    assert_eq!(
        changes(&done.files),
        [(".bashrc".to_string(), Change::Created), (".bash_profile".to_string(), Change::Created)]
    );
    assert_eq!(done.login_bash_misses, None);
    assert_eq!(done.created_bash_profile, Some(home_file(&scratch, ".bash_profile")));
    // Switched on again, it is there already: nothing more to say.
    assert_eq!(on(&scratch, Shell::Bash).created_bash_profile, None);
    // A `.bash_profile` is what a login bash reads: it gets the line, a `.profile` next to it does not.
    let scratch = Scratch::new();
    fs::write(home_file(&scratch, ".bash_profile"), ". ~/.bashrc\n").unwrap();
    fs::write(home_file(&scratch, ".profile"), "export A=1\n").unwrap();
    let done = on(&scratch, Shell::Bash);
    assert_eq!(
        changes(&done.files),
        [(".bashrc".to_string(), Change::Created), (".bash_profile".to_string(), Change::Changed)]
    );
    assert_eq!(fs::read_to_string(home_file(&scratch, ".profile")).unwrap(), "export A=1\n");

    // Only a `.bash_login`: that is the one.
    let scratch = Scratch::new();
    fs::write(home_file(&scratch, ".bash_login"), "export A=1\n").unwrap();
    let done = on(&scratch, Shell::Bash);
    assert_eq!(
        changes(&done.files),
        [(".bashrc".to_string(), Change::Created), (".bash_login".to_string(), Change::Changed)]
    );
    assert!(!home_file(&scratch, ".bash_profile").exists());

    // Only a `.profile`: other shells read it too, so it is never written, and no
    // `.bash_profile` is put in front of it. It loads `.bashrc`: a login bash gets the line.
    let scratch = Scratch::new();
    let profile = "if [ -n \"$BASH_VERSION\" ]; then . \"$HOME/.bashrc\"; fi\n";
    fs::write(home_file(&scratch, ".profile"), profile).unwrap();
    let done = on(&scratch, Shell::Bash);
    assert_eq!(changes(&done.files), [(".bashrc".to_string(), Change::Created)]);
    assert_eq!(done.login_bash_misses, None);
    assert_eq!(fs::read_to_string(home_file(&scratch, ".profile")).unwrap(), profile);
    assert!(!home_file(&scratch, ".bash_profile").exists());

    // A `.profile` that does not load `.bashrc`: said, not papered over.
    let scratch = Scratch::new();
    fs::write(home_file(&scratch, ".profile"), "export A=1\n").unwrap();
    let done = on(&scratch, Shell::Bash);
    assert_eq!(changes(&done.files), [(".bashrc".to_string(), Change::Created)]);
    assert_eq!(done.login_bash_misses, Some(home_file(&scratch, ".profile")));
    assert_eq!(fs::read_to_string(home_file(&scratch, ".profile")).unwrap(), "export A=1\n");
}

/// A stand-in `tenawa` that notes each call in `calls`.
fn noting_program(scratch: &Scratch) -> PathBuf {
    let calls = scratch.root().join("calls");
    write_program(&scratch.tenawa(), &format!("#!/bin/sh\necho \"$*\" >> '{}'\n", calls.display()));
    calls
}

/// How long a bash in a window may take to leave once it was told to.
const BASH_PATIENCE: Duration = Duration::from_secs(20);

/// Open a window (a pseudo-terminal) with a real bash in it, in the scratch
/// home (clean environment, the scratch `PATH`), tell it to leave, and say
/// how often the capture line called the program. The line calls only in a
/// shell that was started without a command and reads from a terminal, so
/// the shell gets a window and what it is told is typed.
fn bash_calls_in_a_window(scratch: &Scratch, bash: &Path, args: &[&str], calls: &Path) -> usize {
    let _ = fs::remove_file(calls);
    let said = scratch.root().join("said");
    let _ = fs::remove_file(&said);
    let window = tenawa_testkit::window::open_window(24, 80).unwrap();
    let mut command = CommandBuilder::new(bash);
    command.args(args);
    command.env_clear();
    command.env("HOME", scratch.home());
    command.env("PATH", scratch.bin());
    command.env("BASH_SILENCE_DEPRECATION_WARNING", "1");
    command.cwd(scratch.home());
    let mut child = window.slave.spawn_command(command).unwrap();
    drop(window.slave);
    // The window takes what bash draws all the time: a shell waits for a
    // terminal that does not. The thread ends when bash has left.
    let drawn = Arc::new(Mutex::new(Vec::new()));
    let mut screen = window.master.try_clone_reader().unwrap();
    let taken = drawn.clone();
    std::thread::spawn(move || {
        let mut buffer = [0u8; 4096];
        while let Ok(count @ 1..) = screen.read(&mut buffer) {
            taken.lock().unwrap().extend_from_slice(&buffer[..count]);
        }
    });
    // Typed ahead (a login bash takes its prompt from the system's files, so
    // there is no prompt to wait for): the terminal keeps the line until
    // bash reads its first command.
    let mut keyboard = window.master.take_writer().unwrap();
    write!(keyboard, "echo went on > '{}'; exit\r", said.display()).unwrap();
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        let shown = String::from_utf8_lossy(&drawn.lock().unwrap()).into_owned();
        assert!(started.elapsed() < BASH_PATIENCE, "bash {args:?} did not leave: {shown:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(fs::read_to_string(&said).unwrap_or_default(), "went on\n", "bash {args:?} went on");
    fs::read_to_string(calls).map_or(0, |text| text.lines().count())
}

/// Start a real bash in the scratch home without a window (clean
/// environment, the scratch `PATH`) and say how often the capture line
/// called the program.
fn bash_calls(scratch: &Scratch, bash: &Path, args: &[&str], calls: &Path) -> usize {
    let _ = fs::remove_file(calls);
    let output = Command::new(bash)
        .args(args)
        .env_clear()
        .env("HOME", scratch.home())
        .env("PATH", scratch.bin())
        .env("BASH_SILENCE_DEPRECATION_WARNING", "1")
        .current_dir(scratch.home())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "went on\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::read_to_string(calls).map_or(0, |text| text.lines().count())
}

#[test]
fn a_real_bash_runs_the_line_exactly_once_as_a_login_shell_and_as_any_other() {
    let Some(bash) = ["/bin/bash", "/usr/bin/bash", "/usr/local/bin/bash", "/opt/homebrew/bin/bash"]
        .into_iter()
        .map(Path::new)
        .find(|bash| bash.is_file())
    else {
        let _ = writeln!(std::io::stderr(), "SKIPPED: bash is not installed");
        return;
    };
    // (what the home holds before, what a login bash is expected to call)
    let homes: [(&[(&str, &str)], usize); 3] = [
        // Nothing: `.bash_profile` is created and holds the line.
        (&[], 1),
        // The usual pair: `.bash_profile` loads `.bashrc`; the line is in both and runs once.
        (&[(".bash_profile", ". ~/.bashrc\n"), (".bashrc", "export A=1\n")], 1),
        // A `.profile` that loads `.bashrc`.
        (&[(".profile", "if [ -n \"$BASH_VERSION\" ]; then . \"$HOME/.bashrc\"; fi\n")], 1),
    ];
    for (files, login_calls) in homes {
        let scratch = Scratch::new();
        let calls = noting_program(&scratch);
        for (name, text) in files {
            fs::write(scratch.home().join(name), text).unwrap();
        }
        let done = on(&scratch, Shell::Bash);
        assert_eq!(done.login_bash_misses.is_some(), login_calls == 0, "{files:?}");
        assert_eq!(
            bash_calls_in_a_window(&scratch, bash, &["-i"], &calls),
            1,
            "not a login shell: {files:?}"
        );
        assert_eq!(
            bash_calls_in_a_window(&scratch, bash, &["-l", "-i"], &calls),
            login_calls,
            "a login shell: {files:?}"
        );
        // A shell that is not interactive is never captured, and neither is
        // one that was started with a command to run.
        assert_eq!(bash_calls(&scratch, bash, &["-c", "echo went on"], &calls), 0, "{files:?}");
        assert_eq!(bash_calls(&scratch, bash, &["-i", "-c", "echo went on"], &calls), 0, "{files:?}");
        // Off: no bash calls it any more.
        off(&scratch);
        assert_eq!(bash_calls_in_a_window(&scratch, bash, &["-l", "-i"], &calls), 0, "{files:?}");
        assert_eq!(bash_calls_in_a_window(&scratch, bash, &["-i"], &calls), 0, "{files:?}");
    }
}

#[test]
fn fish_and_zsh_follow_where_those_shells_look() {
    // fish: its own folder below `~/.config`, made when it is not there.
    let scratch = Scratch::new();
    let done = on(&scratch, Shell::Fish);
    let file = scratch.home().join(".config").join("fish").join("config.fish");
    assert_eq!(done.files, [FileChange { file: file.clone(), change: Change::Created }]);
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        format!("{}\n", capture_line(Shell::Fish, scratch.tenawa().to_str().unwrap()).unwrap())
    );
    // Off: the file held only the line, so it goes, and so do the folders that are empty now.
    assert_eq!(off(&scratch), [FileChange { file, change: Change::Deleted }]);
    assert!(support::tree(&scratch.home()).is_empty(), "{:?}", support::tree(&scratch.home()));

    // A fish folder with something of the person's in it stays.
    let scratch = Scratch::new();
    let functions = scratch.home().join(".config").join("fish").join("functions");
    fs::create_dir_all(&functions).unwrap();
    on(&scratch, Shell::Fish);
    off(&scratch);
    assert!(functions.is_dir());

    // `XDG_CONFIG_HOME` and `ZDOTDIR` say where else to look.
    let scratch = Scratch::new();
    let elsewhere = scratch.home().join("conf");
    let zdot = scratch.home().join("zsh");
    fs::create_dir_all(&zdot).unwrap();
    fs::write(zdot.join(".zshenv"), "export A=1\n").unwrap();
    let more = [("XDG_CONFIG_HOME", elsewhere.to_str().unwrap()), ("ZDOTDIR", zdot.to_str().unwrap())];
    let fish = with_place(&scratch, &more, |place| capture_on(place, Shell::Fish)).unwrap();
    assert_eq!(fish.files[0].file, elsewhere.join("fish").join("config.fish"));
    let zsh = with_place(&scratch, &more, |place| capture_on(place, Shell::Zsh)).unwrap();
    assert_eq!(zsh.files[0].file, zdot.join(".zshrc"));
    assert!(!scratch.home().join(".zshrc").exists());
    let gone = with_place(&scratch, &more, capture_off);
    assert_eq!((gone.files.len(), gone.left.len()), (2, 0));
    assert!(!elsewhere.exists(), "the folders made for fish are gone");
    assert!(zdot.is_dir(), "the person's own folder stays");
}

#[test]
fn only_a_file_setup_created_is_deleted_when_it_is_empty_again() {
    // An empty file somebody made on purpose (it keeps zsh from asking a new user questions).
    let scratch = Scratch::new();
    let file = scratch.home().join(".zshrc");
    fs::write(&file, "").unwrap();
    assert_eq!(changes(&on(&scratch, Shell::Zsh).files), [(".zshrc".to_string(), Change::Changed)]);
    assert_eq!(changes(&off(&scratch)), [(".zshrc".to_string(), Change::Changed)]);
    assert_eq!(fs::read_to_string(&file).unwrap(), "", "the person's file is there, as empty as it was");

    // One that switching on created is remembered as that, and goes again.
    let scratch = Scratch::new();
    let file = scratch.home().join(".zshrc");
    on(&scratch, Shell::Zsh);
    let record = scratch.dirs().data.join("setup-made");
    let entry = |word: &str| format!("{word}\t{}\n", file.display());
    let held = fs::read_to_string(&record).unwrap();
    assert!(held.contains(&entry("made")) && held.contains(&entry("line")), "{held}");
    assert_eq!(mode_of(&record), 0o600);
    assert_eq!(changes(&off(&scratch)), [(".zshrc".to_string(), Change::Deleted)]);
    assert!(!file.exists());
    let held = fs::read_to_string(&record).unwrap_or_default();
    assert!(!held.contains(&file.display().to_string()), "the file is not remembered any more: {held}");

    // The person wrote into the file meanwhile: it is theirs now, and stays when they empty it later.
    let scratch = Scratch::new();
    let file = scratch.home().join(".zshrc");
    on(&scratch, Shell::Zsh);
    let with_line = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("{with_line}export A=1\n")).unwrap();
    off(&scratch);
    assert_eq!(fs::read_to_string(&file).unwrap(), "export A=1\n");
    fs::write(&file, "").unwrap();
    on(&scratch, Shell::Zsh);
    assert_eq!(changes(&off(&scratch)), [(".zshrc".to_string(), Change::Changed)]);
    assert!(file.is_file());
}

#[test]
fn switching_off_takes_the_line_out_of_every_file_whichever_shell_it_was_for() {
    let scratch = Scratch::new();
    fs::write(scratch.home().join(".zshrc"), "export Z=1\n").unwrap();
    fs::write(scratch.home().join(".bash_profile"), ". ~/.bashrc\n").unwrap();
    for shell in Shell::ALL {
        on(&scratch, shell);
    }
    // And one the person moved by hand into a file setup never writes.
    let bash_line = capture_line(Shell::Bash, "/somewhere/tenawa").unwrap();
    fs::write(scratch.home().join(".profile"), format!("export P=1\n{bash_line}\n")).unwrap();
    let holding: Vec<PathBuf> = with_place(&scratch, &[], every_startup_file)
        .into_iter()
        .filter(|file| fs::read_to_string(file).is_ok_and(|text| has_capture_line(&text)))
        .collect();
    assert_eq!(holding.len(), 5, "{holding:?}");

    let gone = off(&scratch);
    assert_eq!(
        changes(&gone),
        [
            (".zshrc".to_string(), Change::Changed),
            (".bashrc".to_string(), Change::Deleted),
            (".bash_profile".to_string(), Change::Changed),
            (".profile".to_string(), Change::Changed),
            ("config.fish".to_string(), Change::Deleted),
        ]
    );
    // What is left is exactly what the person had.
    assert_eq!(
        support::tree(&scratch.home()),
        [(".zshrc", "export Z=1\n"), (".bash_profile", ". ~/.bashrc\n"), (".profile", "export P=1\n")]
            .into_iter()
            .map(|(name, text)| (name.to_string(), text.to_string()))
            .collect()
    );
}

#[test]
fn switching_off_handles_every_file_on_its_own() {
    // A link to nothing where `.zshrc` would be (a dotfile manager's, its folder gone) holds no
    // line; switching on for bash does not even look at it.
    let scratch = Scratch::new();
    let zshrc = scratch.home().join(".zshrc");
    std::os::unix::fs::symlink("dotfiles-gone/zshrc", &zshrc).unwrap();
    on(&scratch, Shell::Bash);
    assert_eq!(
        changes(&off(&scratch)),
        [(".bashrc".to_string(), Change::Deleted), (".bash_profile".to_string(), Change::Deleted)]
    );
    assert!(fs::symlink_metadata(&zshrc).unwrap().file_type().is_symlink(), "the link stays as it was");

    // A file that is not text: the line is found and taken out as bytes, every other byte stays.
    let scratch = Scratch::new();
    let zshrc = scratch.home().join(".zshrc");
    let line = capture_line(Shell::Zsh, "/old/place/tenawa").unwrap();
    fs::write(
        &zshrc,
        [b"# caf\xe9 prompt\r\n".as_slice(), line.as_bytes(), b" # mine\nexport A=1\n"].concat(),
    )
    .unwrap();
    on(&scratch, Shell::Fish);
    assert_eq!(
        changes(&off(&scratch)),
        [(".zshrc".to_string(), Change::Changed), ("config.fish".to_string(), Change::Deleted)]
    );
    assert_eq!(fs::read(&zshrc).unwrap(), b"# caf\xe9 prompt\r\nexport A=1\n");

    // A file that cannot be read is said, and stops nothing else.
    let scratch = Scratch::new();
    on(&scratch, Shell::Bash);
    let zshrc = scratch.home().join(".zshrc");
    fs::write(&zshrc, format!("{line}\n")).unwrap();
    fs::set_permissions(&zshrc, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&zshrc).is_ok() {
        fs::set_permissions(&zshrc, fs::Permissions::from_mode(0o644)).unwrap();
        let _ = writeln!(std::io::stderr(), "SKIPPED: an unreadable file (the tests run as root)");
        return;
    }
    let done = with_place(&scratch, &[], capture_off);
    fs::set_permissions(&zshrc, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        changes(&done.files),
        [(".bashrc".to_string(), Change::Deleted), (".bash_profile".to_string(), Change::Deleted)]
    );
    assert!(matches!(&done.left[..], [ShellFileError::Io { path, .. }] if *path == zshrc), "{:?}", done.left);
    assert_eq!(lines_in(&zshrc), 1, "what could not be read was not changed");
}

#[test]
fn switching_off_finds_the_line_where_it_was_put_whatever_the_environment_says_now() {
    let scratch = Scratch::new();
    let zdot = scratch.home().join("zsh");
    fs::create_dir_all(&zdot).unwrap();
    let conf = scratch.home().join("conf");
    let then = [("ZDOTDIR", zdot.to_str().unwrap()), ("XDG_CONFIG_HOME", conf.to_str().unwrap())];
    with_place(&scratch, &then, |place| {
        capture_on(place, Shell::Zsh).unwrap();
        capture_on(place, Shell::Fish).unwrap();
    });
    // The environment of the later run names neither folder.
    assert_eq!(
        changes(&off(&scratch)),
        [(".zshrc".to_string(), Change::Deleted), ("config.fish".to_string(), Change::Deleted)]
    );
    assert!(!zdot.join(".zshrc").exists() && !conf.exists());
    assert!(zdot.is_dir(), "the person's own folder stays");
}

#[test]
fn a_file_a_rewrite_would_harm_is_never_rewritten_on_or_off() {
    let line = |scratch: &Scratch| capture_line(Shell::Zsh, scratch.tenawa().to_str().unwrap()).unwrap();
    let refused_on = |scratch: &Scratch, uid: u32| {
        let fake = Fake::untouched();
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let mut place = scratch.place(&lookup, &fake, Os::MacOs);
        place.uid = uid;
        match capture_on(&place, Shell::Zsh).unwrap_err() {
            ShellFileError::NotRewritten { file, why } => (file, why.to_string()),
            other => panic!("{other:?}"),
        }
    };
    let left_off = |scratch: &Scratch, uid: u32| {
        let fake = Fake::untouched();
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        let mut place = scratch.place(&lookup, &fake, Os::MacOs);
        place.uid = uid;
        let done = capture_off(&place);
        assert!(done.files.is_empty(), "{:?}", done.files);
        match &done.left[..] {
            [ShellFileError::NotRewritten { file, why }] => (file.clone(), why.to_string()),
            other => panic!("{other:?}"),
        }
    };
    let me = support::UID.get();

    // Read-only.
    let scratch = Scratch::new();
    let zshrc = scratch.home().join(".zshrc");
    fs::write(&zshrc, "export A=1\n").unwrap();
    fs::set_permissions(&zshrc, fs::Permissions::from_mode(0o444)).unwrap();
    assert_eq!(refused_on(&scratch, me), (zshrc.clone(), "is read-only".to_string()));
    assert_eq!((fs::read_to_string(&zshrc).unwrap().as_str(), mode_of(&zshrc)), ("export A=1\n", 0o444));
    let held = format!("{}\nexport A=1\n", line(&scratch));
    fs::set_permissions(&zshrc, fs::Permissions::from_mode(0o644)).unwrap();
    fs::write(&zshrc, &held).unwrap();
    fs::set_permissions(&zshrc, fs::Permissions::from_mode(0o444)).unwrap();
    assert_eq!(left_off(&scratch, me), (zshrc.clone(), "is read-only".to_string()));
    assert_eq!(fs::read_to_string(&zshrc).unwrap(), held);

    // Hard-linked: a rewrite would give it a new identity and split it from its other name.
    let scratch = Scratch::new();
    let zshrc = scratch.home().join(".zshrc");
    let other = scratch.home().join("zshrc-too");
    fs::write(&zshrc, "export A=1\n").unwrap();
    fs::hard_link(&zshrc, &other).unwrap();
    assert_eq!(
        refused_on(&scratch, me),
        (zshrc.clone(), "has 2 hard links, which a rewrite would split".into())
    );
    fs::write(&zshrc, format!("{}\n", line(&scratch))).unwrap();
    assert_eq!(left_off(&scratch, me).0, zshrc);
    assert_eq!(lines_in(&other), 1, "both names still lead to one file");

    // Another user's (here: a person who is not the owner of the scratch files).
    let scratch = Scratch::new();
    let zshrc = scratch.home().join(".zshrc");
    fs::write(&zshrc, "export A=1\n").unwrap();
    let (file, why) = refused_on(&scratch, me + 1);
    assert!(file == zshrc && why.starts_with("belongs to another user"), "{why}");
    fs::write(&zshrc, format!("{}\n", line(&scratch))).unwrap();
    assert!(left_off(&scratch, me + 1).1.starts_with("belongs to another user"));
    assert_eq!(lines_in(&zshrc), 1);
}

#[test]
fn switching_on_for_bash_changes_both_files_or_neither() {
    // `.bash_profile` is a link into a dotfiles folder that takes no new file: the rewrite
    // of the file it leads to cannot be done. Seen before anything is written.
    let scratch = Scratch::new();
    let dotfiles = scratch.home().join("dotfiles");
    fs::create_dir_all(&dotfiles).unwrap();
    fs::write(dotfiles.join("bash_profile"), ". ~/.bashrc\n").unwrap();
    std::os::unix::fs::symlink("dotfiles/bash_profile", scratch.home().join(".bash_profile")).unwrap();
    fs::write(scratch.home().join(".bashrc"), "export A=1\n").unwrap();
    fs::set_permissions(&dotfiles, fs::Permissions::from_mode(0o500)).unwrap();
    if fs::write(dotfiles.join("probe"), "").is_ok() {
        fs::set_permissions(&dotfiles, fs::Permissions::from_mode(0o700)).unwrap();
        let _ =
            writeln!(std::io::stderr(), "SKIPPED: a folder that takes no new file (the tests run as root)");
        return;
    }
    let before = support::tree(scratch.root());
    let refused = with_place(&scratch, &[], |place| capture_on(place, Shell::Bash));
    let after = support::tree(scratch.root());
    fs::set_permissions(&dotfiles, fs::Permissions::from_mode(0o700)).unwrap();
    let refused = refused.unwrap_err();
    assert!(
        matches!(&refused, ShellFileError::ReadOnlyFolder { file, folder }
            if *file == scratch.home().join(".bash_profile") && *folder == dotfiles),
        "{refused:?}"
    );
    assert_eq!(refused.file(), Some(scratch.home().join(".bash_profile").as_path()));
    // Nothing at all was changed: `.bashrc` did not get the line, nothing was recorded.
    assert_eq!(after, before);

    // The same for a file that would have to be created in such a folder.
    let scratch = Scratch::new();
    let zdot = scratch.home().join("zsh");
    fs::create_dir_all(&zdot).unwrap();
    fs::set_permissions(&zdot, fs::Permissions::from_mode(0o500)).unwrap();
    let more = [("ZDOTDIR", zdot.to_str().unwrap())];
    let refused = with_place(&scratch, &more, |place| capture_on(place, Shell::Zsh));
    fs::set_permissions(&zdot, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        matches!(&refused, Err(ShellFileError::ReadOnlyFolder { folder, .. }) if *folder == zdot),
        "{refused:?}"
    );
}

#[test]
fn a_write_that_fails_after_all_takes_the_line_out_of_the_files_written_before_it() {
    // What no look at the files shows: the setup record cannot be written (something else is
    // where it would be). `.bashrc` is rewritten, then remembering it fails.
    let scratch = Scratch::new();
    let own = "# mine\nexport A=1\n";
    fs::write(scratch.home().join(".bashrc"), own).unwrap();
    fs::set_permissions(scratch.home().join(".bashrc"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::create_dir_all(scratch.dirs().data.join("setup-made").join("in-the-way")).unwrap();
    // (The home: in tenawa's own data folder the lock of the record is there afterwards.)
    let before = support::tree(&scratch.home());
    let refused = with_place(&scratch, &[], |place| capture_on(place, Shell::Bash)).unwrap_err();
    let ShellFileError::TakenBack(problem) = &refused else { panic!("{refused:?}") };
    assert!(matches!(**problem, ShellFileError::Record(_)), "{problem:?}");
    assert!(refused.to_string().contains("the setup record could not be written"), "{refused}");
    // It names no start-up file to add the line to: none of them was the problem.
    assert_eq!(refused.file(), None);
    // `.bashrc` is, byte for byte and with its permissions, what it was; `.bash_profile`
    // was never made.
    assert_eq!(support::tree(&scratch.home()), before);
    assert_eq!(mode_of(&scratch.home().join(".bashrc")), 0o600);

    // A file this run had created goes again, with the folders made for it.
    let scratch = Scratch::new();
    fs::create_dir_all(scratch.dirs().data.join("setup-made").join("in-the-way")).unwrap();
    let before = support::tree(&scratch.home());
    let refused = with_place(&scratch, &[], |place| capture_on(place, Shell::Fish)).unwrap_err();
    assert!(
        matches!(&refused, ShellFileError::TakenBack(problem) if matches!(**problem, ShellFileError::Record(_))),
        "{refused:?}"
    );
    assert_eq!(support::tree(&scratch.home()), before);
}

#[test]
fn two_commands_at_once_do_not_lose_each_others_entries_in_the_setup_record() {
    // Two `capture on` at the same time, each for start-up files of its own (another
    // `ZDOTDIR` each time): each remembers a file it made and a file that holds the line.
    // Reading, changing and writing the record is one step for each of them.
    let scratch = Scratch::new();
    let writers = 4;
    let each = 25;
    let folder = |writer: usize, turn: usize| scratch.home().join(format!("zsh-{writer}-{turn}"));
    for writer in 0..writers {
        for turn in 0..each {
            fs::create_dir_all(folder(writer, turn)).unwrap();
        }
    }
    std::thread::scope(|threads| {
        for writer in 0..writers {
            let scratch = &scratch;
            threads.spawn(move || {
                for turn in 0..each {
                    let zdot = scratch.home().join(format!("zsh-{writer}-{turn}"));
                    let more = [("ZDOTDIR", zdot.to_str().unwrap())];
                    with_place(scratch, &more, |place| capture_on(place, Shell::Zsh)).unwrap();
                }
            });
        }
    });
    // Every file is in the record, as made by setup and as holding the line.
    let record = fs::read_to_string(scratch.dirs().data.join("setup-made")).unwrap();
    for writer in 0..writers {
        for turn in 0..each {
            let file = folder(writer, turn).join(".zshrc");
            for word in ["made", "line"] {
                assert!(
                    record.contains(&format!("{word}\t{}\n", file.display())),
                    "`{word}` of {} was lost",
                    file.display()
                );
            }
        }
    }
    // And nothing twice.
    assert_eq!(record.lines().filter(|line| line.ends_with(".zshrc")).count(), 2 * writers * each);
    // So switching off, which looks where the record says, finds and deletes every one.
    let gone = off(&scratch);
    assert_eq!(gone.len(), writers * each);
    assert!((0..writers).all(|writer| (0..each).all(|turn| !folder(writer, turn).join(".zshrc").exists())));
}

/// A home in which switching on for bash creates `.bashrc` and then cannot
/// rewrite the file `.bash_profile` leads to: that file's name is so long
/// that there is no room for the name of the new file written next to it.
fn bash_home_whose_second_write_fails(scratch: &Scratch) {
    let dotfiles = scratch.home().join("dotfiles");
    fs::create_dir_all(&dotfiles).unwrap();
    let long = "p".repeat(250);
    fs::write(dotfiles.join(&long), ". ~/.bashrc\n").unwrap();
    std::os::unix::fs::symlink(dotfiles.join(&long), scratch.home().join(".bash_profile")).unwrap();
}

#[test]
fn a_file_this_run_created_is_gone_again_when_a_later_write_fails() {
    let scratch = Scratch::new();
    bash_home_whose_second_write_fails(&scratch);
    let before = support::tree(&scratch.home());
    let refused = with_place(&scratch, &[], |place| capture_on(place, Shell::Bash)).unwrap_err();
    let ShellFileError::TakenBack(problem) = &refused else { panic!("{refused:?}") };
    assert!(matches!(**problem, ShellFileError::Io { .. }), "{problem:?}");
    // `.bashrc` was created with the line, and is gone again: the home is what it was.
    assert!(!scratch.home().join(".bashrc").exists());
    assert_eq!(support::tree(&scratch.home()), before);
}

#[test]
fn a_file_that_was_put_back_is_not_remembered_as_holding_the_line() {
    let scratch = Scratch::new();
    bash_home_whose_second_write_fails(&scratch);
    with_place(&scratch, &[], |place| capture_on(place, Shell::Bash)).unwrap_err();
    // Neither as made by setup nor as a file that holds the line.
    let record = fs::read_to_string(scratch.dirs().data.join("setup-made")).unwrap_or_default();
    assert!(!record.contains(".bashrc"), "{record}");
    assert!(!record.lines().any(|entry| entry.starts_with("line\t")), "{record}");
}

#[test]
fn what_another_program_wrote_meanwhile_stays_when_the_run_is_taken_back() {
    // Another program appends to `.bashrc` between tenawa's look and its write; tenawa
    // writes from what the file holds now; then the next file's write fails. `.bashrc`
    // is put back to what the other program made it, not to what tenawa read first.
    let scratch = Scratch::new();
    bash_home_whose_second_write_fails(&scratch);
    let bashrc = scratch.home().join(".bashrc");
    fs::write(&bashrc, "export A=1\n").unwrap();
    let once = std::cell::Cell::new(true);
    let append_once = |file: &Path| {
        if file.file_name().is_some_and(|name| name == ".bashrc") && once.replace(false) {
            fs::write(file, "export A=1\nexport B=2\n").unwrap();
        }
    };
    let fake: Fake<'_> = Fake::new(|line, _| panic!("nothing was to be run, but `{line}` was"));
    *fake.meanwhile.borrow_mut() = Some(Box::new(append_once));
    let env = scratch.env(&[]);
    let lookup = |key: &str| env.get(key).cloned();
    let refused = capture_on(&scratch.place(&lookup, &fake, Os::MacOs), Shell::Bash).unwrap_err();
    assert!(matches!(refused, ShellFileError::TakenBack(_)), "{refused:?}");
    assert!(!once.get(), "the other program wrote");
    assert_eq!(fs::read_to_string(&bashrc).unwrap(), "export A=1\nexport B=2\n");
}

#[test]
fn what_another_program_writes_between_the_look_and_the_write_is_not_written_over() {
    // "Another program" changes the start-up file in the moment between tenawa's look at
    // it and its replacement (`meanwhile`).
    let run = |meanwhile: &dyn Fn(&Path), work: &dyn Fn(&tenawa_setup::Place<'_>, &Path)| {
        let scratch = Scratch::new();
        let zshrc = scratch.home().join(".zshrc");
        let fake: Fake<'_> = Fake::new(|line, _| panic!("nothing was to be run, but `{line}` was"));
        *fake.meanwhile.borrow_mut() = Some(Box::new(meanwhile));
        let env = scratch.env(&[]);
        let lookup = |key: &str| env.get(key).cloned();
        work(&scratch.place(&lookup, &fake, Os::MacOs), &zshrc);
    };
    let append = |file: &Path| {
        let mut text = fs::read_to_string(file).unwrap_or_default();
        text.push_str("export B=2\n");
        fs::write(file, text).unwrap();
    };
    let line =
        |place: &tenawa_setup::Place<'_>| capture_line(Shell::Zsh, place.program.to_str().unwrap()).unwrap();

    // It appends once. On: the edit starts again from what the file holds now; both are there.
    let once = std::cell::Cell::new(true);
    let append_once = |file: &Path| {
        if once.replace(false) {
            append(file);
        }
    };
    run(&append_once, &|place, zshrc| {
        fs::write(zshrc, "export A=1\n").unwrap();
        let done = capture_on(place, Shell::Zsh).unwrap();
        assert_eq!(changes(&done.files), [(".zshrc".to_string(), Change::Changed)]);
        assert_eq!(fs::read_to_string(zshrc).unwrap(), format!("{}\nexport A=1\nexport B=2\n", line(place)));
    });
    // Off: the same.
    once.set(true);
    run(&append_once, &|place, zshrc| {
        fs::write(zshrc, format!("{}\nexport A=1\n", line(place))).unwrap();
        let off = capture_off(place);
        assert!(off.left.is_empty(), "{:?}", off.left);
        assert_eq!(fs::read_to_string(zshrc).unwrap(), "export A=1\nexport B=2\n");
    });

    // A file that changes at every look is left alone: nothing of tenawa's is written,
    // and nothing the other program wrote is taken back.
    run(&append, &|place, zshrc| {
        fs::write(zshrc, "export A=1\n").unwrap();
        let refused = capture_on(place, Shell::Zsh).unwrap_err();
        assert!(matches!(&refused, ShellFileError::KeepsChanging(file) if file == zshrc), "{refused:?}");
        assert!(refused.to_string().contains("keeps changing"), "{refused}");
        assert_eq!(fs::read_to_string(zshrc).unwrap(), "export A=1\nexport B=2\nexport B=2\n");
    });
    run(&append, &|place, zshrc| {
        let held = format!("{}\nexport A=1\n", line(place));
        fs::write(zshrc, &held).unwrap();
        let off = capture_off(place);
        assert!(off.files.is_empty(), "{:?}", off.files);
        assert!(
            matches!(&off.left[..], [ShellFileError::KeepsChanging(file)] if file == zshrc),
            "{:?}",
            off.left
        );
        assert_eq!(fs::read_to_string(zshrc).unwrap(), format!("{held}export B=2\nexport B=2\n"));
    });

    // A file that was not there at the look and is there at the write is not written over.
    let create = |file: &Path| {
        if !file.exists() {
            fs::write(file, "export C=3\n").unwrap();
        }
    };
    run(&create, &|place, zshrc| {
        let done = capture_on(place, Shell::Zsh).unwrap();
        assert_eq!(changes(&done.files), [(".zshrc".to_string(), Change::Changed)]);
        assert_eq!(fs::read_to_string(zshrc).unwrap(), format!("{}\nexport C=3\n", line(place)));
    });

    // A file that was there at the look and is gone at the write has changed too: that is
    // no failure, and the edit starts again from what is there now. On: there is no file
    // any more, so one is created with the line.
    once.set(true);
    let delete_once = |file: &Path| {
        if once.replace(false) {
            fs::remove_file(file).unwrap();
        }
    };
    run(&delete_once, &|place, zshrc| {
        fs::write(zshrc, "export A=1\n").unwrap();
        let done = capture_on(place, Shell::Zsh).unwrap();
        assert_eq!(changes(&done.files), [(".zshrc".to_string(), Change::Created)]);
        assert_eq!(fs::read_to_string(zshrc).unwrap(), format!("{}\n", line(place)));
    });
    // Off: no file, so no line; nothing is left to take out, and nothing is said to be left.
    once.set(true);
    run(&delete_once, &|place, zshrc| {
        fs::write(zshrc, format!("{}\nexport A=1\n", line(place))).unwrap();
        let off = capture_off(place);
        assert!(off.left.is_empty() && off.files.is_empty(), "{:?} {:?}", off.left, off.files);
        assert!(!zshrc.exists());
    });
}

#[test]
fn a_file_setup_made_that_became_a_link_is_emptied_not_deleted() {
    // Switching on created `.zshrc`; the person then moved it into their dotfiles and linked it.
    let scratch = Scratch::new();
    on(&scratch, Shell::Zsh);
    let zshrc = scratch.home().join(".zshrc");
    let dotfiles = scratch.home().join("dotfiles");
    fs::create_dir_all(&dotfiles).unwrap();
    fs::rename(&zshrc, dotfiles.join("zshrc")).unwrap();
    std::os::unix::fs::symlink("dotfiles/zshrc", &zshrc).unwrap();
    assert_eq!(changes(&off(&scratch)), [(".zshrc".to_string(), Change::Changed)]);
    assert_eq!(fs::read_to_string(dotfiles.join("zshrc")).unwrap(), "", "the person's file stays, emptied");
    assert!(fs::symlink_metadata(&zshrc).unwrap().file_type().is_symlink(), "and the link does not dangle");
}

#[test]
fn a_path_that_holds_a_line_break_is_never_remembered() {
    // Such a path, written into the record as it is, would add entries of its own:
    // here one that says the person's own `keep/.zshrc` was made by setup.
    let scratch = Scratch::new();
    let keep = scratch.home().join("keep");
    fs::create_dir_all(&keep).unwrap();
    fs::write(keep.join(".zshrc"), "").unwrap();
    let crafted = format!("{}/x\nmade\t{}", scratch.home().display(), keep.display());
    with_place(&scratch, &[("ZDOTDIR", &crafted)], |place| capture_on(place, Shell::Zsh)).unwrap();
    let keep_env = [("ZDOTDIR", keep.to_str().unwrap())];
    with_place(&scratch, &keep_env, |place| capture_on(place, Shell::Zsh)).unwrap();
    let done = with_place(&scratch, &keep_env, capture_off);
    assert!(keep.join(".zshrc").is_file(), "the person's own file stays: {:?}", done.files);
    assert_eq!(fs::read_to_string(keep.join(".zshrc")).unwrap(), "");
}

#[test]
fn the_persons_shell_is_the_one_the_environment_names() {
    let scratch = Scratch::new();
    let shell = |value: &str| with_place(&scratch, &[("SHELL", value)], default_shell);
    assert_eq!(shell("/bin/zsh"), Some(Shell::Zsh));
    assert_eq!(shell("/opt/homebrew/bin/fish"), Some(Shell::Fish));
    assert_eq!(shell("/usr/bin/bash"), Some(Shell::Bash));
    assert_eq!(shell("/bin/tcsh"), None);
    assert_eq!(shell(""), None);
    assert_eq!(with_place(&scratch, &[], default_shell), None);
}
