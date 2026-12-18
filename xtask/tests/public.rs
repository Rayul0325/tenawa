#![cfg(unix)]
//! The public tree and the checked push, run for real against temporary git
//! repositories: "this side" (a working repository) and "the other side" (a
//! bare one). Nothing here reaches the network, and no test reads the git
//! configuration of the computer that runs it: every git command gets empty
//! `GIT_CONFIG_GLOBAL` / `GIT_CONFIG_SYSTEM` files and a throwaway `HOME`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

// The lists and the pure rules are the ones the program uses: this is its own file.
#[path = "../src/public.rs"]
#[allow(dead_code)]
mod public;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// The pen name and the account the fixture's `Cargo.toml` names.
const PEN: &str = "Pen";
const ACCOUNT: &str = "acct";
/// What the pen name and the account become: the identity every public commit carries.
const PUBLIC_IDENTITY: (&str, &str) = ("Pen", "acct@users.noreply.github.com");
/// Somebody else (the private history's authors, or this computer's own configuration).
const PRIVATE_IDENTITY: (&str, &str) = ("Private Person", "private@example.invalid");

/// Every path of the fixture that has to be left out, written here on its own
/// (not taken from the program's list).
const EXPECTED_LEFT_OUT: [&str; 10] = [
    "AGENTS.md",
    "CLAUDE.md",
    "crates/one/AGENTS.md",
    "crates/two/AGENTS.md",
    "dist/AGENTS.md",
    "dist/RELEASING.md",
    "docs/business-rules.md",
    "docs/tracking/decisions/0001-first.md",
    "docs/tracking/status.md",
    "xtask/AGENTS.md",
];

/// Paths that look like the left-out ones and stay.
const LOOK_ALIKES: [&str; 6] = [
    "docs.md",
    "docsx/readme.txt",
    "guide/docs/readme.md",
    "notes/CLAUDE.md",
    "crates/one/sub/AGENTS.md",
    "crates/one/AGENTS.md.txt",
];

fn look_alikes() -> Vec<(&'static str, &'static str)> {
    LOOK_ALIKES.iter().map(|path| (*path, "stays\n")).collect()
}

/// A scratch folder inside cargo's own temporary folder, deleted when dropped.
struct World {
    folder: PathBuf,
    this: PathBuf,
    other: PathBuf,
    home: PathBuf,
    tmp: PathBuf,
    empty: PathBuf,
}

struct Ran {
    ok: bool,
    out: String,
    err: String,
}

impl Ran {
    fn expect_ok(&self) -> &str {
        assert!(self.ok, "the command failed: {}", self.err);
        self.out.trim()
    }

    /// The command failed with a message that has `needle` in it, and said nothing of an identity.
    fn expect_refused(&self, needle: &str) {
        assert!(!self.ok, "the command succeeded but had to be refused ({needle}); it printed: {}", self.out);
        assert!(self.err.contains(needle), "expected the message to name `{needle}`, got: {}", self.err);
        for text in [&self.out, &self.err] {
            assert!(!text.contains('@') || !text.contains("noreply"), "an address was printed: {text}");
            assert!(!text.contains(PRIVATE_IDENTITY.1), "an address was printed: {text}");
        }
    }
}

impl World {
    fn new() -> World {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let name = format!("public-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed));
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&folder);
        let world = World {
            this: folder.join("this"),
            other: folder.join("other.git"),
            home: folder.join("home"),
            tmp: folder.join("tmp"),
            empty: folder.join("empty-gitconfig"),
            folder,
        };
        for inside in [&world.this, &world.home, &world.tmp] {
            fs::create_dir_all(inside).unwrap();
        }
        fs::write(&world.empty, "").unwrap();
        world.git_in(&world.this, &["init", "-q", "-b", "main"]);
        world.git_in(&world.folder, &["init", "-q", "--bare", "-b", "main", "other.git"]);
        world
    }

    fn command(&self, program: impl AsRef<std::ffi::OsStr>, dir: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &self.home)
            .env("TMPDIR", &self.tmp)
            .env("GIT_CONFIG_GLOBAL", &self.empty)
            .env("GIT_CONFIG_SYSTEM", &self.empty)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .current_dir(dir);
        command
    }

    fn run(&self, mut command: Command) -> Ran {
        let output = command.output().unwrap();
        Ran {
            ok: output.status.success(),
            out: String::from_utf8_lossy(&output.stdout).into_owned(),
            err: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    /// A git command that has to succeed; its output without the end of line.
    fn git_in(&self, dir: &Path, args: &[&str]) -> String {
        let mut command = self.command("git", dir);
        command.args(args);
        let ran = self.run(command);
        assert!(ran.ok, "git {args:?} failed: {}", ran.err);
        ran.out.trim_end().to_string()
    }

    fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.this, args)
    }

    fn git_other(&self, args: &[&str]) -> String {
        self.git_in(&self.other, args)
    }

    /// A commit made by `identity` with these files changed on top of `main` of this side.
    fn commit_files(&self, identity: (&str, &str), files: &[(&str, &str)], message: &str) -> String {
        for (path, text) in files {
            let file = self.this.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, text).unwrap();
        }
        self.git(&["add", "-A"]);
        let mut command = self.command("git", &self.this);
        command
            .args(["commit", "-q", "--no-gpg-sign", "-m", message])
            .env("GIT_AUTHOR_NAME", identity.0)
            .env("GIT_AUTHOR_EMAIL", identity.1)
            .env("GIT_COMMITTER_NAME", identity.0)
            .env("GIT_COMMITTER_EMAIL", identity.1);
        let ran = self.run(command);
        assert!(ran.ok, "commit failed: {}", ran.err);
        self.git(&["rev-parse", "HEAD"])
    }

    /// A commit object of this side made from a tree and parents, by `identity`.
    fn make_commit(&self, tree: &str, parents: &[&str], identity: (&str, &str)) -> String {
        self.make_commit_in(&self.this, tree, parents, identity)
    }

    fn make_commit_in(&self, dir: &Path, tree: &str, parents: &[&str], identity: (&str, &str)) -> String {
        let mut command = self.command("git", dir);
        command.args(["commit-tree", "--no-gpg-sign", "-m", "a commit"]);
        for parent in parents {
            command.args(["-p", parent]);
        }
        command
            .arg(tree)
            .env("GIT_AUTHOR_NAME", identity.0)
            .env("GIT_AUTHOR_EMAIL", identity.1)
            .env("GIT_COMMITTER_NAME", identity.0)
            .env("GIT_COMMITTER_EMAIL", identity.1);
        let ran = self.run(command);
        assert!(ran.ok, "commit-tree failed: {}", ran.err);
        ran.out.trim().to_string()
    }

    /// A commit object written by hand, carrying a signature header.
    fn make_signed_commit(&self, tree: &str, parent: &str, identity: (&str, &str)) -> String {
        self.make_commit_with_header(
            tree,
            parent,
            identity,
            "gpgsig -----BEGIN PGP SIGNATURE-----\n \n not a real signature\n -----END PGP SIGNATURE-----\n",
        )
    }

    /// A commit object written by hand with one more header (its lines after the first start with a space).
    fn make_commit_with_header(
        &self,
        tree: &str,
        parent: &str,
        identity: (&str, &str),
        header: &str,
    ) -> String {
        let who = format!("{} <{}> 1700000000 +0000", identity.0, identity.1);
        let text = format!(
            "tree {tree}\nparent {parent}\nauthor {who}\ncommitter {who}\n{header}\na commit with an extra header\n"
        );
        let mut command = self.command("git", &self.this);
        command
            .args(["hash-object", "-t", "commit", "-w", "--stdin"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = command.spawn().unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), text.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn xtask(&self, args: &[&str]) -> Ran {
        let mut command = self.command(env!("CARGO_BIN_EXE_xtask"), &self.this);
        command.args(args);
        self.run(command)
    }

    /// The program `name` that is found on this computer's `PATH`.
    fn real_program(name: &str) -> PathBuf {
        std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|folder| folder.join(name))
            .find(|candidate| candidate.is_file())
            .unwrap()
    }

    /// A folder with a `git` that runs `before` (a shell snippet; `$@` are git's arguments, `$REAL` the real git)
    /// and then the real one. Returns the folder, to be put first in a `PATH`.
    fn shim(&self, before: &str) -> PathBuf {
        let folder = self.folder.join("shim");
        fs::create_dir_all(&folder).unwrap();
        let script = format!(
            "#!/bin/sh\nREAL='{}'\n{before}\nexec \"$REAL\" \"$@\"\n",
            World::real_program("git").display()
        );
        let file = folder.join("git");
        fs::write(&file, script).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        folder
    }

    /// The program with extra environment variables, and (when `shim` is given) a `git` in front on the `PATH`.
    fn xtask_with(&self, args: &[&str], envs: &[(&str, &str)], shim: Option<&Path>) -> Ran {
        let mut command = self.command(env!("CARGO_BIN_EXE_xtask"), &self.this);
        command.args(args);
        for (name, value) in envs {
            command.env(name, value);
        }
        if let Some(folder) = shim {
            let mut paths = vec![folder.to_path_buf()];
            paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
            command.env("PATH", std::env::join_paths(paths).unwrap());
        }
        self.run(command)
    }

    /// A bare repository next to the other side, that nothing is meant to reach.
    fn bystander(&self) -> PathBuf {
        let folder = self.folder.join("bystander.git");
        self.git_in(&self.folder, &["init", "-q", "--bare", "-b", "main", "bystander.git"]);
        folder
    }

    fn other_address(&self) -> String {
        self.other.to_str().unwrap().to_string()
    }

    fn message_file(&self) -> String {
        let path = self.folder.join("message.txt");
        fs::write(&path, "the whole project, in one commit\n").unwrap();
        path.to_str().unwrap().to_string()
    }

    /// The tree of the public side of `commit`, from the program.
    fn public_tree(&self, commit: &str) -> String {
        self.xtask(&["public-tree", commit]).expect_ok().to_string()
    }

    fn paths(&self, tree_or_commit: &str) -> Vec<String> {
        self.git(&["ls-tree", "-r", "--name-only", tree_or_commit]).lines().map(str::to_string).collect()
    }

    /// The first state of the other side: one public commit of `commit`, marked here as `public-main`.
    fn seed_other_side(&self, commit: &str) -> String {
        let tree = self.public_tree(commit);
        let first = self.make_commit(&tree, &[], PUBLIC_IDENTITY);
        self.git(&["push", "-q", &self.other_address(), &format!("{first}:refs/heads/main")]);
        self.git(&["update-ref", "refs/heads/public-main", &first]);
        first
    }

    /// `public-commit` of `commit` onto `branch` of the other side.
    fn public_commit(&self, commit: &str, branch: &str, more: &[&str]) -> Ran {
        let message = self.message_file();
        let address = self.other_address();
        let mut args = vec![
            "public-commit",
            commit,
            "--branch",
            branch,
            "--message-file",
            message.as_str(),
            "--remote",
            address.as_str(),
        ];
        args.extend(more);
        self.xtask(&args)
    }

    fn public_push(&self, candidate: &str, source: &str, branch: &str, more: &[&str]) -> Ran {
        let address = self.other_address();
        let mut args = vec![
            "public-push",
            candidate,
            "--source",
            source,
            "--branch",
            branch,
            "--remote",
            address.as_str(),
        ];
        args.extend(more);
        self.xtask(&args)
    }

    fn other_tip(&self, branch: &str) -> String {
        self.git_other(&["rev-parse", &format!("refs/heads/{branch}")])
    }

    fn other_has_branch(&self, branch: &str) -> bool {
        let mut command = self.command("git", &self.other);
        command.args(["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]);
        self.run(command).ok
    }

    fn marker(&self, branch: &str) -> String {
        self.git(&["rev-parse", &format!("refs/heads/public-{branch}")])
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// The fixture: a private history of two commits, `a` then `b`, on `main` of this side.
struct Fixture {
    world: World,
    a: String,
    b: String,
}

fn cargo_toml() -> String {
    format!(
        "[workspace.package]\nversion = \"0.1.0\"\nrepository = \"https://github.com/{ACCOUNT}/tenawa\"\nauthors = [\"{PEN}\"]\n"
    )
}

impl Fixture {
    fn new() -> Fixture {
        let world = World::new();
        let cargo = cargo_toml();
        let first: Vec<(&str, &str)> = vec![
            ("Cargo.toml", &cargo),
            ("README.md", "the readme\n"),
            ("guide/tried.md", "what was tried\n"),
            ("crates/one/src/lib.rs", "// one\n"),
            ("crates/two/src/lib.rs", "// two\n"),
            ("dist/install.sh", "#!/bin/sh\necho hi\n"),
            ("AGENTS.md", "private\n"),
            ("CLAUDE.md", "private\n"),
            ("crates/one/AGENTS.md", "private\n"),
            ("crates/two/AGENTS.md", "private\n"),
            ("xtask/AGENTS.md", "private\n"),
            ("dist/AGENTS.md", "private\n"),
            ("docs/business-rules.md", "private\n"),
            ("docs/tracking/status.md", "private\n"),
            ("docs/tracking/decisions/0001-first.md", "private\n"),
        ];
        let a = {
            for (path, text) in &first {
                let file = world.this.join(path);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(&file, text).unwrap();
            }
            let script = world.this.join("dist/install.sh");
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
            world.commit_files(PRIVATE_IDENTITY, &[], "private one")
        };
        let b = world.commit_files(
            PRIVATE_IDENTITY,
            &[("README.md", "the readme, changed\n"), ("docs/business-rules.md", "private, changed\n")],
            "private two",
        );
        Fixture { world, a, b }
    }
}

fn sorted(mut paths: Vec<String>) -> Vec<String> {
    paths.sort();
    paths
}

#[test]
fn the_public_tree_leaves_out_exactly_the_listed_paths() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    // On top of the fixture: the last left-out path, and paths that look like the left-out ones (and are not).
    let mut more = look_alikes();
    more.push(("dist/RELEASING.md", "private\n"));
    let source = world.commit_files(PRIVATE_IDENTITY, &more, "the release steps and look-alikes");
    let tree = world.public_tree(&source);
    let all = sorted(world.paths(&source));
    let kept = sorted(world.paths(&tree));
    let removed: Vec<String> = all.iter().filter(|path| !kept.contains(path)).cloned().collect();
    assert_eq!(removed, EXPECTED_LEFT_OUT.map(str::to_string).to_vec(), "what the tree leaves out");
    for stays in LOOK_ALIKES {
        assert!(kept.iter().any(|path| path == stays), "{stays} has to stay");
    }
    assert!(kept.iter().any(|path| path == "guide/tried.md"));
    // Nothing is added either.
    assert!(kept.iter().all(|path| all.contains(path)));
}

#[test]
fn nothing_else_differs_between_the_public_tree_and_the_commit() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    let index = world.this.join(".git/index");
    let before = fs::read(&index).unwrap();
    let tree = world.public_tree(&fixture.b);
    // Every difference is a removal: contents and modes of what stays are the commit's.
    let diff = world.git(&[
        "diff-tree",
        "-r",
        "--no-renames",
        "--name-status",
        &format!("{}^{{tree}}", fixture.b),
        &tree,
    ]);
    assert!(!diff.is_empty());
    for line in diff.lines() {
        assert!(line.starts_with("D\t"), "a difference that is not a removal: {line}");
    }
    let mode = world.git(&["ls-tree", &tree, "dist/install.sh"]);
    assert!(mode.starts_with("100755 blob "), "the executable bit is kept: {mode}");
    // The working tree, the real index and the temporary folder are as they were.
    assert_eq!(world.git(&["status", "--porcelain"]), "");
    assert_eq!(fs::read(&index).unwrap(), before, "the real index was not touched");
    assert!(world.this.join("docs/business-rules.md").is_file(), "the working tree was not touched");
    assert_eq!(fs::read_dir(&world.tmp).unwrap().count(), 0, "the temporary index is removed");
    // The same commit gives the same tree.
    assert_eq!(world.public_tree(&fixture.b), tree);
}

#[test]
fn the_push_reads_the_tip_of_the_other_side_itself_and_refuses_a_commit_whose_parent_is_not_that_tip() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    let tip = world.seed_other_side(&fixture.a);
    // A private commit that sits on top of the public tip: a fast-forward push of its child would carry it.
    let private = world.make_commit(&format!("{}^{{tree}}", fixture.a), &[&tip], PRIVATE_IDENTITY);
    let child = world.make_commit(&world.public_tree(&fixture.b), &[&private], PUBLIC_IDENTITY);
    world.public_push(&child, &fixture.b, "main", &[]).expect_refused("only parent");
    assert_eq!(world.other_tip("main"), tip, "the other side did not move");
    // The same with a candidate that has no parent at all, and with two parents.
    let orphan = world.make_commit(&world.public_tree(&fixture.b), &[], PUBLIC_IDENTITY);
    world.public_push(&orphan, &fixture.b, "main", &[]).expect_refused("only parent");
    let merge = world.make_commit(&world.public_tree(&fixture.b), &[&tip, &private], PUBLIC_IDENTITY);
    world.public_push(&merge, &fixture.b, "main", &[]).expect_refused("only parent");
    // A root commit is not pushed unless it is asked for; an ordinary one is not pushed as a root.
    let root = world.public_commit(&fixture.b, "main", &["--root"]).expect_ok().to_string();
    world.public_push(&root, &fixture.b, "main", &[]).expect_refused("only parent");
    let ordinary = world.public_commit(&fixture.b, "main", &[]).expect_ok().to_string();
    world.public_push(&ordinary, &fixture.b, "main", &["--root"]).expect_refused("--root was given");
    // A new branch starts from the tip of `main` there, nowhere else.
    world.public_push(&child, &fixture.b, "work", &[]).expect_refused("only parent");
    world.public_push(&orphan, &fixture.b, "work", &[]).expect_refused("only parent");
    assert!(!world.other_has_branch("work"));
    assert_eq!(world.other_tip("main"), tip);
}

#[test]
fn the_push_refuses_a_commit_whose_tree_is_not_the_public_tree_of_its_source() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    let tip = world.seed_other_side(&fixture.a);
    // The whole private tree (internal documents in it).
    let full = world.make_commit(&format!("{}^{{tree}}", fixture.b), &[&tip], PUBLIC_IDENTITY);
    world.public_push(&full, &fixture.b, "main", &[]).expect_refused("not the public tree");
    // The public tree of another commit.
    let other_tree = world.make_commit(&world.public_tree(&fixture.a), &[&tip], PUBLIC_IDENTITY);
    world.public_push(&other_tree, &fixture.b, "main", &[]).expect_refused("not the public tree");
    assert_eq!(world.other_tip("main"), tip);
}

#[test]
fn the_push_refuses_another_identity_and_a_signed_commit() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    let tip = world.seed_other_side(&fixture.a);
    let tree = world.public_tree(&fixture.b);
    let someone_else = world.make_commit(&tree, &[&tip], PRIVATE_IDENTITY);
    world
        .public_push(&someone_else, &fixture.b, "main", &[])
        .expect_refused("candidate's author or committer");
    // The right author and a wrong committer.
    let mut command = world.command("git", &world.this);
    command
        .args(["commit-tree", "--no-gpg-sign", "-m", "x", "-p", &tip, &tree])
        .env("GIT_AUTHOR_NAME", PUBLIC_IDENTITY.0)
        .env("GIT_AUTHOR_EMAIL", PUBLIC_IDENTITY.1)
        .env("GIT_COMMITTER_NAME", PRIVATE_IDENTITY.0)
        .env("GIT_COMMITTER_EMAIL", PRIVATE_IDENTITY.1);
    let mixed = world.run(command).expect_ok().to_string();
    world.public_push(&mixed, &fixture.b, "main", &[]).expect_refused("candidate's author or committer");
    // The right identity, with a signature header.
    let signed = world.make_signed_commit(&tree, &tip, PUBLIC_IDENTITY);
    world.public_push(&signed, &fixture.b, "main", &[]).expect_refused("is signed");
    assert_eq!(world.other_tip("main"), tip);
    // A tip whose own identity is not the built one stops everything (no other identity is accepted as the base).
    let strange = world.make_commit(&world.public_tree(&fixture.a), &[&tip], PRIVATE_IDENTITY);
    world.git(&["push", "-q", &world.other_address(), &format!("{strange}:refs/heads/main")]);
    world.git(&["update-ref", "refs/heads/public-main", &strange]);
    world.public_commit(&fixture.b, "main", &[]).expect_refused("identity of the other side's tip");
}

#[test]
fn a_tip_that_is_not_the_one_this_side_pushed_last_stops_the_push() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    let tip = world.seed_other_side(&fixture.a);
    let candidate = world.public_commit(&fixture.b, "main", &[]).expect_ok().to_string();
    // Somebody else (or a push by hand) moves the other side; this side's marker still says `tip`.
    let moved = world.make_commit(&world.public_tree(&fixture.a), &[&tip], PUBLIC_IDENTITY);
    world.git(&["push", "-q", &world.other_address(), &format!("{moved}:refs/heads/main")]);
    world.public_push(&candidate, &fixture.b, "main", &[]).expect_refused("marks");
    world.public_commit(&fixture.b, "main", &[]).expect_refused("marks");
    assert_eq!(world.other_tip("main"), moved, "the other side was not touched");
    assert_eq!(world.marker("main"), tip);
    // Once this side's marker agrees, a candidate over the new tip goes through.
    world.git(&["update-ref", "refs/heads/public-main", &moved]);
    let again = world.public_commit(&fixture.b, "main", &[]).expect_ok().to_string();
    world.public_push(&again, &fixture.b, "main", &[]).expect_ok();
    assert_eq!(world.other_tip("main"), again);
}

#[test]
fn a_tip_whose_commit_is_not_here_stops_the_push_and_no_identity_of_this_computer_is_used() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    let tip = world.seed_other_side(&fixture.a);
    // A commit that only the other side has (it was made there by somebody else).
    let tree = world.git_other(&["rev-parse", &format!("{tip}^{{tree}}")]);
    let theirs = world.make_commit_in(&world.other, &tree, &[&tip], PUBLIC_IDENTITY);
    world.git_other(&["update-ref", "refs/heads/main", &theirs]);
    let mut probe = world.command("git", &world.this);
    probe.args(["cat-file", "-e", &theirs]);
    assert!(!world.run(probe).ok, "the commit is not in this repository");
    // This computer has a git identity of its own; the program must not reach for it.
    let own = world.folder.join("own-gitconfig");
    fs::write(&own, "[user]\n\tname = Computer Person\n\temail = computer@example.invalid\n").unwrap();
    let with_own_identity = |args: &[&str]| {
        let mut command = world.command(env!("CARGO_BIN_EXE_xtask"), &world.this);
        command.args(args).env("GIT_CONFIG_GLOBAL", &own);
        world.run(command)
    };
    let message = world.message_file();
    let address = world.other_address();
    let ran = with_own_identity(&[
        "public-commit",
        &fixture.b,
        "--branch",
        "main",
        "--message-file",
        &message,
        "--remote",
        &address,
    ]);
    ran.expect_refused("not in this repository");
    let candidate = world.make_commit(&world.public_tree(&fixture.b), &[&tip], PUBLIC_IDENTITY);
    let ran = with_own_identity(&[
        "public-push",
        &candidate,
        "--source",
        &fixture.b,
        "--branch",
        "main",
        "--remote",
        &address,
    ]);
    ran.expect_refused("not in this repository");
    assert_eq!(world.other_tip("main"), theirs);
    assert!(!ran.err.contains("Computer Person"));
    let authors = world.git_other(&["log", "--all", "--format=%an|%cn"]);
    assert!(!authors.contains("Computer Person"), "an identity of this computer reached the other side");
}

#[test]
fn the_push_refuses_a_tree_with_a_file_that_is_named_neither_as_published_nor_as_left_out() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    let tip = world.seed_other_side(&fixture.a);
    // A new markdown file, at the top and deeper down.
    let source = world.commit_files(PRIVATE_IDENTITY, &[("NOTES.md", "a note\n")], "a new note");
    let candidate = world.public_commit(&source, "main", &[]).expect_ok().to_string();
    world.public_push(&candidate, &source, "main", &[]).expect_refused("neither published nor left out");
    world.git(&["rm", "-q", "NOTES.md"]);
    let deeper =
        world.commit_files(PRIVATE_IDENTITY, &[("guide/internal-notes.md", "a note\n")], "a deeper note");
    let candidate = world.public_commit(&deeper, "main", &[]).expect_ok().to_string();
    world.public_push(&candidate, &deeper, "main", &[]).expect_refused("guide/internal-notes.md");
    // A new top-level entry that is not a markdown file.
    world.git(&["rm", "-q", "guide/internal-notes.md"]);
    let top = world.commit_files(PRIVATE_IDENTITY, &[("scratch/data.txt", "x\n")], "a new top-level folder");
    let candidate = world.public_commit(&top, "main", &[]).expect_ok().to_string();
    world.public_push(&candidate, &top, "main", &[]).expect_refused("`scratch`");
    assert_eq!(world.other_tip("main"), tip);
}

#[test]
fn an_address_handed_in_must_be_a_folder_of_this_computer() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    let tip = world.seed_other_side(&fixture.a);
    let message = world.message_file();
    let a_file = world.folder.join("a-file");
    fs::write(&a_file, "x").unwrap();
    let candidate = world.make_commit(&world.public_tree(&fixture.b), &[&tip], PUBLIC_IDENTITY);
    for address in [
        "https://example.invalid/acct/tenawa.git",
        "ssh://git@example.invalid/acct/tenawa.git",
        "git@example.invalid:acct/tenawa.git",
        "file:///nonexistent-folder",
        "/nonexistent-folder-of-this-computer",
        a_file.to_str().unwrap(),
        "",
    ] {
        world
            .xtask(&[
                "public-commit",
                &fixture.b,
                "--branch",
                "main",
                "--message-file",
                &message,
                "--remote",
                address,
            ])
            .expect_refused("--remote must be an existing folder");
        world
            .xtask(&[
                "public-push",
                &candidate,
                "--source",
                &fixture.b,
                "--branch",
                "main",
                "--remote",
                address,
            ])
            .expect_refused("--remote must be an existing folder");
    }
    assert_eq!(world.other_tip("main"), tip);
}

#[test]
fn a_branch_that_does_not_exist_yet_must_start_from_the_tip_of_main() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    let tip = world.seed_other_side(&fixture.a);
    assert!(!world.other_has_branch("work"));
    // The new branch starts from the tip of `main` there.
    let candidate = world.public_commit(&fixture.b, "work", &[]).expect_ok().to_string();
    assert_eq!(world.git(&["rev-parse", &format!("{candidate}^")]), tip);
    assert_eq!(world.git(&["rev-list", "--parents", "-n1", &candidate]).split(' ').count(), 2);
    let orphan = world.make_commit(&world.public_tree(&fixture.b), &[], PUBLIC_IDENTITY);
    // --root is for replacing a tip that is there, not for starting a branch.
    world.public_commit(&fixture.b, "work", &["--root"]).expect_refused("does not exist on the other side");
    world
        .public_push(&orphan, &fixture.b, "work", &["--root"])
        .expect_refused("does not exist on the other side");
    // `main` there is not what this side marked: nothing starts from it.
    let moved = world.make_commit(&world.public_tree(&fixture.a), &[&tip], PUBLIC_IDENTITY);
    world.git(&["push", "-q", &world.other_address(), &format!("{moved}:refs/heads/main")]);
    world.public_push(&candidate, &fixture.b, "work", &[]).expect_refused("marks");
    world.public_commit(&fixture.b, "work", &[]).expect_refused("marks");
    assert!(!world.other_has_branch("work"));
    world.git(&["update-ref", "refs/heads/public-main", &moved]);
    // Now it works, the branch exists, and its marker is this side's `public-work`.
    let candidate = world.public_commit(&fixture.b, "work", &[]).expect_ok().to_string();
    world.public_push(&candidate, &fixture.b, "work", &[]).expect_ok();
    assert_eq!(world.other_tip("work"), candidate);
    assert_eq!(world.marker("work"), candidate);
    assert_eq!(world.other_tip("main"), moved, "`main` there stays where it was");
    // A branch that exists there and that this side never pushed has no marker: nothing is made over it.
    world.git(&["push", "-q", &world.other_address(), &format!("{moved}:refs/heads/by-hand")]);
    world.public_commit(&fixture.b, "by-hand", &[]).expect_refused("marks");
}

#[test]
fn a_root_commit_is_pushed_only_when_asked_for_and_only_over_the_tip_it_read() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    let tip = world.seed_other_side(&fixture.a);
    let more = world.commit_files(PRIVATE_IDENTITY, &[("README.md", "changed again\n")], "private three");
    // Without --root the commit has a parent; with it, none.
    let ordinary = world.public_commit(&more, "main", &[]).expect_ok().to_string();
    assert_eq!(world.git(&["rev-list", "--parents", "-n1", &ordinary]).split(' ').count(), 2);
    let root = world.public_commit(&more, "main", &["--root"]).expect_ok().to_string();
    assert_eq!(world.git(&["rev-list", "--parents", "-n1", &root]), root, "a root commit has no parent");
    assert_ne!(ordinary, root);
    assert_eq!(world.other_tip("main"), tip);
    // The other side moves between the making and the push: the tip it reads is not the marked one.
    let moved = world.make_commit(&world.public_tree(&fixture.a), &[&tip], PUBLIC_IDENTITY);
    world.git(&["push", "-q", &world.other_address(), &format!("{moved}:refs/heads/main")]);
    world.public_push(&root, &more, "main", &["--root"]).expect_refused("marks");
    assert_eq!(world.other_tip("main"), moved);
    world.git(&["update-ref", "refs/heads/public-main", &moved]);
    // Asked for, and over the tip it read: the history there is replaced by the one commit.
    world.public_push(&root, &more, "main", &["--root"]).expect_ok();
    assert_eq!(world.other_tip("main"), root);
    assert_eq!(world.git_other(&["rev-list", "--count", "refs/heads/main"]), "1");
    assert_eq!(world.marker("main"), root);
    // The tree of that one commit is the public tree of what was pushed.
    assert_eq!(world.git_other(&["rev-parse", &format!("{root}^{{tree}}")]), world.public_tree(&more));
}

#[test]
fn a_checked_candidate_is_pushed_with_the_identity_of_cargo_toml_and_the_marker_moves() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    let tip = world.seed_other_side(&fixture.a);
    let candidate = world.public_commit(&fixture.b, "main", &[]).expect_ok().to_string();
    let who = world.git(&["log", "-1", "--format=%an|%ae|%cn|%ce|%G?|%P", &candidate]);
    assert_eq!(
        who,
        format!("{0}|{1}|{0}|{1}|N|{tip}", PUBLIC_IDENTITY.0, PUBLIC_IDENTITY.1),
        "the identity built from Cargo.toml, unsigned, over the tip"
    );
    assert_eq!(world.git(&["log", "-1", "--format=%s", &candidate]), "the whole project, in one commit");
    assert_eq!(world.git(&["rev-parse", &format!("{candidate}^{{tree}}")]), world.public_tree(&fixture.b));
    let pushed = world.public_push(&candidate, &fixture.b, "main", &[]);
    assert_eq!(pushed.expect_ok(), candidate);
    assert!(!pushed.err.contains("noreply") && !pushed.out.contains("noreply"), "no address is printed");
    assert_eq!(world.other_tip("main"), candidate);
    assert_eq!(world.marker("main"), candidate);
    // What the other side holds has nothing of the private history.
    let held = world.git_other(&["rev-list", "--objects", "--all"]);
    assert!(!held.contains("docs"), "an internal path reached the other side: {held}");
    assert_eq!(world.git_other(&["rev-list", "--count", "--all"]), "2");
    assert!(world.git_other(&["log", "--all", "--format=%an"]).lines().all(|name| name == PUBLIC_IDENTITY.0));
}

#[test]
fn the_identity_and_the_address_are_built_from_cargo_toml_and_a_leftout_path_needs_its_exact_place() {
    let cargo = "[workspace.package]\nrepository = \"https://github.com/someone/thing\"\nauthors = [\"A Pen <a@pen.example>\"]\n";
    let identity = public::identity_from_cargo(cargo).unwrap();
    assert_eq!(identity.name, "A Pen");
    assert_eq!(identity.email, "someone@users.noreply.github.com");
    assert_eq!(public::repository_from_cargo(cargo).unwrap(), "https://github.com/someone/thing");
    for broken in [
        "repository = \"https://github.com/someone/thing\"\n",
        "authors = [\"Pen\"]\nrepository = \"https://example.com/someone/thing\"\n",
        "authors = [\"Pen\"]\nrepository = \"https://github.com/someone\"\n",
        "authors = [\"<a@b>\"]\nrepository = \"https://github.com/someone/thing\"\n",
    ] {
        assert!(public::identity_from_cargo(broken).is_err(), "{broken}");
    }
    for left_out in
        ["docs/a.md", "docs/x/y.md", "CLAUDE.md", "AGENTS.md", "crates/x/AGENTS.md", "dist/AGENTS.md"]
    {
        assert!(public::is_left_out(left_out), "{left_out}");
    }
    for stays in ["docs.md", "guide/docs/a.md", "crates/x/y/AGENTS.md", "crates/AGENTS.md", "notes/CLAUDE.md"]
    {
        assert!(!public::is_left_out(stays), "{stays}");
    }
}

// ---- the guards that the tests above do not reach -------------------------------------------------------------------

/// The refs of the other side, as one text, to compare before and after a refusal.
fn refs_of(world: &World, repository: &Path) -> String {
    world.git_in(repository, &["for-each-ref", "--format=%(refname) %(objectname)"])
}

#[test]
fn a_commit_name_that_looks_like_an_option_is_refused_by_every_command() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    world.seed_other_side(&fixture.a);
    let candidate = world.public_commit(&fixture.b, "main", &[]).expect_ok().to_string();
    let message = world.message_file();
    let address = world.other_address();
    for name in ["-p", "-n1", "-", ""] {
        world.xtask(&["public-tree", name]).expect_refused("looks like an option");
        world
            .xtask(&[
                "public-commit",
                name,
                "--branch",
                "main",
                "--message-file",
                &message,
                "--remote",
                &address,
            ])
            .expect_refused("looks like an option");
        world.public_push(name, &fixture.b, "main", &[]).expect_refused("looks like an option");
        world.public_push(&candidate, name, "main", &[]).expect_refused("looks like an option");
    }
}

#[test]
fn a_branch_name_that_is_not_a_plain_branch_name_is_refused_by_both_commands() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    world.seed_other_side(&fixture.a);
    let candidate = world.public_commit(&fixture.b, "main", &[]).expect_ok().to_string();
    let before = refs_of(world, &world.other);
    // Refused by the letters allowed (`-x` and `--delete` start an option; the rest has letters no branch name needs)
    // and refused by git's own rule for a ref name (what the letters allow but a ref cannot be).
    let by_the_letters = ["", "-x", "--delete", "a b", "a;b", "a$b", "main^", "@{u}", "a:b"];
    let by_the_rule_of_git = ["a..b", ".hidden", "a/", "a//b", "x.lock", "a/.b", "a/b.lock/c"];
    for branch in by_the_letters.iter().chain(by_the_rule_of_git.iter()) {
        world.public_commit(&fixture.b, branch, &[]).expect_refused("is not a branch name");
        world.public_push(&candidate, &fixture.b, branch, &[]).expect_refused("is not a branch name");
    }
    assert_eq!(refs_of(world, &world.other), before, "the other side was not touched");
}

#[test]
fn an_empty_message_or_one_that_cannot_be_read_makes_no_commit() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    world.seed_other_side(&fixture.a);
    let address = world.other_address();
    let file = world.folder.join("empty-message.txt");
    for text in ["", "\n", "  \n\t \n"] {
        fs::write(&file, text).unwrap();
        world
            .xtask(&[
                "public-commit",
                &fixture.b,
                "--branch",
                "main",
                "--message-file",
                file.to_str().unwrap(),
                "--remote",
                &address,
            ])
            .expect_refused("is empty");
    }
    let missing = world.folder.join("no-such-message.txt");
    world
        .xtask(&[
            "public-commit",
            &fixture.b,
            "--branch",
            "main",
            "--message-file",
            missing.to_str().unwrap(),
            "--remote",
            &address,
        ])
        .expect_refused("could not read");
}

#[test]
fn the_commit_carries_the_identity_of_cargo_toml_and_no_signature_whatever_this_computer_configures() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    let tip = world.seed_other_side(&fixture.a);
    // This computer has an identity, signs every commit and has a signing key; its gpg is not there.
    let own = world.folder.join("signing-gitconfig");
    fs::write(
        &own,
        "[user]\n\tname = Computer Person\n\temail = computer@example.invalid\n\tsigningkey = ABCDEF\n\
         [commit]\n\tgpgsign = true\n[tag]\n\tgpgsign = true\n[gpg]\n\tprogram = /nonexistent-gpg-program\n",
    )
    .unwrap();
    let log = world.folder.join("git-arguments.log");
    let shim = world.shim(&format!("echo \"$@\" >> '{}'", log.display()));
    let message = world.message_file();
    let address = world.other_address();
    let made = world
        .xtask_with(
            &[
                "public-commit",
                &fixture.b,
                "--branch",
                "main",
                "--message-file",
                &message,
                "--remote",
                &address,
            ],
            &[("GIT_CONFIG_GLOBAL", own.to_str().unwrap())],
            Some(&shim),
        )
        .expect_ok()
        .to_string();
    assert_eq!(
        world.git(&["log", "-1", "--format=%an|%ae|%cn|%ce|%P", &made]),
        format!("{0}|{1}|{0}|{1}|{tip}", PUBLIC_IDENTITY.0, PUBLIC_IDENTITY.1),
        "the identity built from Cargo.toml, not the one of this computer"
    );
    let object = world.git(&["cat-file", "commit", &made]);
    assert!(!object.contains("gpgsig") && !object.contains("Computer Person"), "{object}");
    // `commit-tree` does not sign because of the configuration, but it is also told not to: the line it was run with.
    let logged = fs::read_to_string(&log).unwrap();
    assert!(
        logged.lines().any(|line| line.starts_with("commit-tree --no-gpg-sign ")),
        "commit-tree was not told not to sign; git was run with:\n{logged}"
    );
}

#[test]
fn a_push_does_not_follow_tags_even_when_the_configuration_asks_for_it() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    world.seed_other_side(&fixture.a);
    let candidate = world.public_commit(&fixture.b, "main", &[]).expect_ok().to_string();
    // An annotated tag of this side on the commit that goes: `push.followTags` would send it along.
    let mut command = world.command("git", &world.this);
    command
        .args(["tag", "-a", "-m", "a private tag", "private-tag", &candidate])
        .env("GIT_COMMITTER_NAME", PRIVATE_IDENTITY.0)
        .env("GIT_COMMITTER_EMAIL", PRIVATE_IDENTITY.1);
    world.run(command).expect_ok();
    let own = world.folder.join("follow-tags-gitconfig");
    fs::write(&own, "[push]\n\tfollowTags = true\n").unwrap();
    let address = world.other_address();
    world
        .xtask_with(
            &["public-push", &candidate, "--source", &fixture.b, "--branch", "main", "--remote", &address],
            &[("GIT_CONFIG_GLOBAL", own.to_str().unwrap())],
            None,
        )
        .expect_ok();
    assert_eq!(world.other_tip("main"), candidate);
    assert_eq!(world.git_other(&["tag", "-l"]), "", "a tag of this side reached the other side");
}

#[test]
fn a_commit_with_a_merge_tag_header_is_refused_like_a_signed_one() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    let tip = world.seed_other_side(&fixture.a);
    let tree = world.public_tree(&fixture.b);
    let header = format!(
        "mergetag object {tip}\n type commit\n tag v1\n tagger {} <{}> 1700000000 +0000\n \n a tag message\n",
        PUBLIC_IDENTITY.0, PUBLIC_IDENTITY.1
    );
    let tagged = world.make_commit_with_header(&tree, &tip, PUBLIC_IDENTITY, &header);
    world.public_push(&tagged, &fixture.b, "main", &[]).expect_refused("is signed");
    assert_eq!(world.other_tip("main"), tip);
}

#[test]
fn a_root_push_is_a_lease_over_the_tip_it_read_and_no_push_is_forced_otherwise() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    let tip = world.seed_other_side(&fixture.a);
    let more = world.commit_files(PRIVATE_IDENTITY, &[("README.md", "changed again\n")], "private three");
    let root = world.public_commit(&more, "main", &["--root"]).expect_ok().to_string();
    let ordinary = world.public_commit(&more, "main", &[]).expect_ok().to_string();
    // Somebody else's commit on the other side, there before the push starts: a `git` that is put in front on the
    // `PATH` moves `main` there when it is asked to push, which is after this program has read the tip.
    let tree = world.git_other(&["rev-parse", &format!("{tip}^{{tree}}")]);
    let theirs = world.make_commit_in(&world.other, &tree, &[&tip], PUBLIC_IDENTITY);
    let shim = world.shim(&format!(
        "if [ \"$1\" = push ]; then \"$REAL\" --git-dir='{}' update-ref refs/heads/main {theirs}; fi",
        world.other.display()
    ));
    let address = world.other_address();
    let args_root =
        ["public-push", &root, "--source", &more, "--branch", "main", "--remote", &address, "--root"];
    world.xtask_with(&args_root, &[], Some(&shim)).expect_refused("git push failed");
    assert_eq!(world.other_tip("main"), theirs, "a root push over a tip it did not read overwrote it");
    // The same for a push that is not a root one: not forced either.
    world.git_other(&["update-ref", "refs/heads/main", &tip]);
    let args_ordinary =
        ["public-push", &ordinary, "--source", &more, "--branch", "main", "--remote", &address];
    world.xtask_with(&args_ordinary, &[], Some(&shim)).expect_refused("git push failed");
    assert_eq!(world.other_tip("main"), theirs, "an ordinary push was forced over a tip it did not read");
}

#[test]
fn an_address_that_the_configuration_rewrites_is_refused_whether_it_changes_the_read_or_only_the_push() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    let tip = world.seed_other_side(&fixture.a);
    let candidate = world.public_commit(&fixture.b, "main", &[]).expect_ok().to_string();
    let elsewhere = world.bystander();
    let address = world.other_address();
    let parent = world.folder.to_str().unwrap().to_string();
    let message = world.message_file();
    let before = (refs_of(world, &world.other), refs_of(world, &elsewhere));
    for (name, rewrite) in [
        ("insteadOf", address.clone()),
        ("pushInsteadOf", address.clone()),
        // By prefix, the way git rewrites: the folder that has the other side in it.
        ("pushInsteadOf", format!("{parent}/other")),
        ("insteadOf", format!("{parent}/")),
    ] {
        let own = world.folder.join("rewriting-gitconfig");
        fs::write(&own, format!("[url \"{}\"]\n\t{name} = {rewrite}\n", elsewhere.display())).unwrap();
        let with = [("GIT_CONFIG_GLOBAL", own.to_str().unwrap())];
        let ran = world.xtask_with(
            &[
                "public-commit",
                &fixture.b,
                "--branch",
                "main",
                "--message-file",
                &message,
                "--remote",
                &address,
            ],
            &with,
            None,
        );
        ran.expect_refused("rewritten");
        let ran = world.xtask_with(
            &["public-push", &candidate, "--source", &fixture.b, "--branch", "main", "--remote", &address],
            &with,
            None,
        );
        ran.expect_refused("rewritten");
        assert_eq!(
            (refs_of(world, &world.other), refs_of(world, &elsewhere)),
            before,
            "{name} = {rewrite}: a push went somewhere"
        );
    }
    // Without the rewriting the same push goes through: it was the rewriting that stopped it.
    world.public_push(&candidate, &fixture.b, "main", &[]).expect_ok();
    assert_eq!(world.other_tip("main"), candidate);
    assert_ne!(candidate, tip);
}

#[test]
fn what_the_caller_has_in_its_environment_about_git_does_not_reach_a_git_command_of_the_program() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    world.seed_other_side(&fixture.a);
    let elsewhere = world.bystander();
    let empty_objects = world.folder.join("no-objects");
    fs::create_dir_all(&empty_objects).unwrap();
    let address = world.other_address();
    let elsewhere_text = elsewhere.to_str().unwrap();
    let empty_text = empty_objects.to_str().unwrap();
    let rewrite_key = format!("url.{elsewhere_text}.pushinsteadof");
    let parameters = format!("'{rewrite_key}'='{address}'");
    let message = world.message_file();
    let expected = world.public_tree(&fixture.b);
    let elsewhere_before = refs_of(world, &elsewhere);
    let cases: Vec<(&str, Vec<(&str, &str)>)> = vec![
        ("GIT_DIR", vec![("GIT_DIR", elsewhere_text)]),
        ("GIT_COMMON_DIR", vec![("GIT_COMMON_DIR", elsewhere_text)]),
        ("GIT_NAMESPACE", vec![("GIT_NAMESPACE", "somewhere")]),
        ("GIT_OBJECT_DIRECTORY", vec![("GIT_OBJECT_DIRECTORY", empty_text)]),
        ("GIT_ALTERNATE_OBJECT_DIRECTORIES", vec![("GIT_ALTERNATE_OBJECT_DIRECTORIES", empty_text)]),
        ("GIT_WORK_TREE", vec![("GIT_WORK_TREE", empty_text)]),
        ("GIT_CONFIG_PARAMETERS", vec![("GIT_CONFIG_PARAMETERS", parameters.as_str())]),
        (
            "GIT_CONFIG_COUNT",
            vec![
                ("GIT_CONFIG_COUNT", "1"),
                ("GIT_CONFIG_KEY_0", rewrite_key.as_str()),
                ("GIT_CONFIG_VALUE_0", address.as_str()),
            ],
        ),
    ];
    for (name, envs) in &cases {
        let said = |ran: Ran| {
            assert!(ran.ok, "{name} reached a git command of the program: {}", ran.err);
            ran
        };
        let tree = said(world.xtask_with(&["public-tree", &fixture.b], envs, None));
        assert_eq!(tree.out.trim(), expected, "{name}");
        let made = said(world.xtask_with(
            &[
                "public-commit",
                &fixture.b,
                "--branch",
                "main",
                "--message-file",
                &message,
                "--remote",
                &address,
            ],
            envs,
            None,
        ));
        let candidate = made.out.trim().to_string();
        said(world.xtask_with(
            &["public-push", &candidate, "--source", &fixture.b, "--branch", "main", "--remote", &address],
            envs,
            None,
        ));
        assert_eq!(world.other_tip("main"), candidate, "{name}");
        assert_eq!(
            refs_of(world, &elsewhere),
            elsewhere_before,
            "{name}: a push went to the other repository"
        );
    }
    // A commit that only the other side has (made there) must stay "not in this repository" when the caller's
    // environment names the other side's objects as a second place to look for objects.
    let tip = world.other_tip("main");
    let tree = world.git_other(&["rev-parse", &format!("{tip}^{{tree}}")]);
    let theirs = world.make_commit_in(&world.other, &tree, &[&tip], PUBLIC_IDENTITY);
    world.git_other(&["update-ref", "refs/heads/main", &theirs]);
    let objects = world.other.join("objects");
    let ran = world.xtask_with(
        &["public-commit", &fixture.b, "--branch", "main", "--message-file", &message, "--remote", &address],
        &[("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects.to_str().unwrap())],
        None,
    );
    ran.expect_refused("not in this repository");
}

#[test]
fn a_replacement_object_does_not_make_the_program_read_another_commit_than_the_one_named() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    world.seed_other_side(&fixture.a);
    let honest = world.public_tree(&fixture.b);
    assert_ne!(
        honest,
        world.public_tree(&fixture.a),
        "the two commits have to give two trees, or this test shows nothing"
    );
    // In this repository `b` is replaced by `a`: a git that follows the replacement reads `a` whenever it is
    // asked for `b` (here the test itself sees that it does).
    world.git(&["replace", &fixture.b, &fixture.a]);
    assert_eq!(
        world.git(&["rev-parse", &format!("{}^{{tree}}", fixture.b)]),
        world.git(&["rev-parse", &format!("{}^{{tree}}", fixture.a)]),
        "the replacement is in force for a git that follows it"
    );
    assert_eq!(
        world.public_tree(&fixture.b),
        honest,
        "the tree of the commit that was named, not of the one that replaces it"
    );
    let candidate = world.public_commit(&fixture.b, "main", &[]).expect_ok().to_string();
    assert_eq!(
        world.git(&["rev-parse", &format!("{candidate}^{{tree}}")]),
        honest,
        "the commit that is made"
    );
}

#[test]
fn a_top_level_entry_is_named_by_what_it_is_and_not_only_by_its_name() {
    let paths = |list: &[&str]| list.iter().map(|path| path.to_string()).collect::<Vec<String>>();
    // Named, as what they are.
    for named in [
        &["docs/a.md"][..],
        &["CLAUDE.md"],
        &["AGENTS.md"],
        &["guide/tried.md"],
        &["Cargo.toml"],
        &[".github/workflows/x.yml"],
        &["crates/x/src/lib.rs"],
    ] {
        assert!(public::unnamed_in(&paths(named)).is_empty(), "{named:?}");
    }
    // The names of what is published, but not what they are named for. (The same for the names of what is left out is
    // shown below, through the push: a link called `docs`, a folder called `CLAUDE.md`.)
    for (misleading, what) in [
        (&["guide"][..], "a file called guide"),
        (&[".github"], "a file called .github"),
        (&["Cargo.toml/x.txt"], "a folder called Cargo.toml"),
        (&["README.md/x.txt"], "a folder called README.md"),
        (&["xtask"], "a file called xtask"),
    ] {
        let problems = public::unnamed_in(&paths(misleading));
        assert!(
            problems.iter().any(|problem| problem.contains("neither published nor left out")),
            "{what} was taken for the entry it is named like: {problems:?}"
        );
    }
    assert_eq!(public::classify_top_level("guide", true), public::Class::Published);
    assert_eq!(public::classify_top_level("guide", false), public::Class::Unnamed);
    assert_eq!(public::classify_top_level("Cargo.toml", false), public::Class::Published);
    assert_eq!(public::classify_top_level("Cargo.toml", true), public::Class::Unnamed);
}

#[test]
fn a_link_called_docs_or_a_folder_called_claude_md_is_not_pushed() {
    let fixture = Fixture::new();
    let world = &fixture.world;
    let tip = world.seed_other_side(&fixture.a);
    // The folder `docs/` goes and a link called `docs` comes: the name is left out, the entry is not the folder.
    world.git(&["rm", "-rq", "docs"]);
    std::os::unix::fs::symlink("guide", world.this.join("docs")).unwrap();
    let link = world.commit_files(PRIVATE_IDENTITY, &[], "a link where the folder was");
    assert!(world.paths(&world.public_tree(&link)).contains(&"docs".to_string()), "the link is in the tree");
    let candidate = world.public_commit(&link, "main", &[]).expect_ok().to_string();
    world.public_push(&candidate, &link, "main", &[]).expect_refused("top-level file `docs`");
    // The file `CLAUDE.md` goes and a folder called `CLAUDE.md` comes.
    world.git(&["rm", "-q", "docs", "CLAUDE.md"]);
    let folder =
        world.commit_files(PRIVATE_IDENTITY, &[("CLAUDE.md/notes.txt", "x\n")], "a folder called CLAUDE.md");
    let candidate = world.public_commit(&folder, "main", &[]).expect_ok().to_string();
    world.public_push(&candidate, &folder, "main", &[]).expect_refused("top-level folder `CLAUDE.md`");
    assert_eq!(world.other_tip("main"), tip);
}
