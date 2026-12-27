//! The public tree and the one way to push to the public side.
//!
//! This repository holds more than the public needs: internal documents and
//! the instructions for working agents. The public copy is this repository's
//! tree minus the paths named below, and it only ever gets there through
//! three commands:
//!
//! - `public-tree <commit>`: prints the id of a tree equal to the commit's
//!   tree minus the left-out paths. It is built in a temporary index file;
//!   the working tree and the real index are not touched.
//! - `public-commit <commit> --branch <name> --message-file <file> [--root]`:
//!   makes (and prints the id of) a commit of that tree whose only parent is
//!   the tip of the branch on the other side, which it reads itself.
//! - `public-push <candidate> --source <commit> --branch <name> [--root]`:
//!   reads the tip again, checks the candidate against everything below and
//!   only then pushes.
//!
//! `--remote <folder>` replaces the address from `Cargo.toml` with a folder of
//! this computer. It exists for the tests.
//!
//! This file is also included by the tests (`#[path]`), so it uses nothing
//! from the rest of the crate.

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Folders left out of the public tree: every path that starts with one.
pub const LEFT_OUT_PREFIXES: &[&str] = &["docs/"];

/// Single files left out of the public tree. (`crates/<name>/AGENTS.md` for
/// every `<name>` is left out too: see [`is_left_out`].)
pub const LEFT_OUT_FILES: &[&str] = &[
    "CLAUDE.md",
    "AGENTS.md",
    "xtask/AGENTS.md",
    "dist/AGENTS.md",
    "dist/RELEASING.md",
    // Until the npm package it installs is published; then they are published and linked.
    "guide/windows.ko.md",
    "guide/windows.md",
];

/// Every markdown file of the public tree, by its path. A markdown file that
/// is neither here nor left out is not published: it is a new document whose
/// side has not been chosen.
pub const PUBLISHED_MARKDOWN: &[&str] = &[
    ".github/ISSUE_TEMPLATE/bug.md",
    ".github/ISSUE_TEMPLATE/idea.md",
    ".github/PULL_REQUEST_TEMPLATE.md",
    "CHANGELOG.ko.md",
    "CHANGELOG.md",
    "CONTRIBUTING.ko.md",
    "CONTRIBUTING.md",
    "README.ko.md",
    "README.md",
    "SECURITY.ko.md",
    "SECURITY.md",
    "THIRD-PARTY-NOTICES.md",
    "guide/agent-guide.md",
    "guide/connect.ko.md",
    "guide/connect.md",
    "guide/install.md",
    "guide/opencode-status-plugin.md",
    "guide/overview.ko.md",
    "guide/overview.md",
    "guide/security.ko.md",
    "guide/security.md",
    "guide/setup.ko.md",
    "guide/setup.md",
    "guide/tools.md",
    "guide/tried.ko.md",
    "guide/tried.md",
];

/// Every top-level file of the public tree. An entry that is neither here
/// nor left out entirely (see [`classify_top_level`]) is not published.
pub const PUBLISHED_TOP_LEVEL_FILES: &[&str] = &[
    ".gitattributes",
    ".gitignore",
    "CHANGELOG.ko.md",
    "CHANGELOG.md",
    "CONTRIBUTING.ko.md",
    "CONTRIBUTING.md",
    "Cargo.lock",
    "Cargo.toml",
    "LICENSE",
    "README.ko.md",
    "README.md",
    "SECURITY.ko.md",
    "SECURITY.md",
    "THIRD-PARTY-NOTICES.md",
    "clippy.toml",
    "justfile",
    "rust-toolchain.toml",
    "rustfmt.toml",
];

/// Every top-level folder of the public tree (a file or a link of the same
/// name is not the folder that was named).
pub const PUBLISHED_TOP_LEVEL_FOLDERS: &[&str] = &[".github", "crates", "dist", "guide", "xtask"];

/// Whether a path (from the root, with `/`) is left out of the public tree.
pub fn is_left_out(path: &str) -> bool {
    if LEFT_OUT_FILES.contains(&path) || LEFT_OUT_PREFIXES.iter().any(|prefix| path.starts_with(prefix)) {
        return true;
    }
    path.strip_prefix("crates/")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(name, file)| !name.is_empty() && file == "AGENTS.md")
}

/// What is known about a path or an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Published,
    LeftOut,
    /// Named in no list: nobody has chosen a side for it.
    Unnamed,
}

fn is_markdown(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".md") || lower.ends_with(".markdown")
}

/// The side of a markdown file.
pub fn classify_markdown(path: &str) -> Class {
    if is_left_out(path) {
        Class::LeftOut
    } else if PUBLISHED_MARKDOWN.contains(&path) {
        Class::Published
    } else {
        Class::Unnamed
    }
}

/// The side of a top-level entry. `is_folder` says what the entry is in the
/// tree: a folder (it has paths below it) or anything else (a file, a link, a
/// submodule). The name alone is not enough: a file called `docs` is not the
/// folder `docs/` that is left out, and a folder called `CLAUDE.md` is not the
/// file that is, so each of those is named by neither list.
pub fn classify_top_level(name: &str, is_folder: bool) -> Class {
    let left_out = if is_folder {
        LEFT_OUT_PREFIXES.contains(&format!("{name}/").as_str())
    } else {
        LEFT_OUT_FILES.contains(&name)
    };
    let published = if is_folder {
        PUBLISHED_TOP_LEVEL_FOLDERS.contains(&name)
    } else {
        PUBLISHED_TOP_LEVEL_FILES.contains(&name)
    };
    if left_out {
        Class::LeftOut
    } else if published {
        Class::Published
    } else {
        Class::Unnamed
    }
}

/// The markdown files and top-level entries among tracked `paths` (the files
/// of a tree, not its folders) that are named as neither published nor left
/// out, as one line of words each.
pub fn unnamed_in(paths: &[String]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut seen_top: Vec<(&str, bool)> = Vec::new();
    for path in paths {
        let (top, is_folder) = match path.split_once('/') {
            Some((top, _)) => (top, true),
            None => (path.as_str(), false),
        };
        if !seen_top.contains(&(top, is_folder)) {
            seen_top.push((top, is_folder));
            if classify_top_level(top, is_folder) == Class::Unnamed {
                let kind = if is_folder { "folder" } else { "file" };
                problems.push(format!("top-level {kind} `{top}` is named as neither published nor left out"));
            }
        }
        if is_markdown(path) && classify_markdown(path) == Class::Unnamed {
            problems.push(format!("markdown file `{path}` is named as neither published nor left out"));
        }
    }
    problems
}

/// The name and the address of the one identity the public side's commits carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub name: String,
    pub email: String,
}

impl Identity {
    /// `Name <address>`, the way a commit object spells it.
    fn spelled(&self) -> String {
        format!("{} <{}>", self.name, self.email)
    }
}

/// The pen name in `authors` and the account in `repository`, the way
/// `dist/RELEASING.md` builds them (never from the git configuration of this
/// computer): the address is the no-reply form without a number.
pub fn identity_from_cargo(cargo: &str) -> Result<Identity, String> {
    let name = cargo
        .lines()
        .find_map(|line| line.strip_prefix("authors = [\"").and_then(|rest| rest.strip_suffix("\"]")))
        .map(|inner| inner.split('<').next().unwrap_or_default().trim_end().to_string())
        .filter(|name| !name.is_empty() && !name.contains('"'))
        .ok_or("Cargo.toml has no `authors = [\"<pen name>\"]` line to build the identity from")?;
    let account = account_from_repository(&repository_from_cargo(cargo)?)?;
    Ok(Identity { name, email: format!("{account}@users.noreply.github.com") })
}

/// The `repository` address of `Cargo.toml`.
pub fn repository_from_cargo(cargo: &str) -> Result<String, String> {
    cargo
        .lines()
        .find_map(|line| line.strip_prefix("repository = \"").and_then(|rest| rest.strip_suffix('"')))
        .filter(|address| !address.is_empty() && !address.contains('"'))
        .map(str::to_string)
        .ok_or_else(|| "Cargo.toml has no `repository = \"<address>\"` line".to_string())
}

fn account_from_repository(address: &str) -> Result<String, String> {
    address
        .strip_prefix("https://github.com/")
        .and_then(|rest| rest.split_once('/'))
        .filter(|(account, name)| !account.is_empty() && !name.is_empty())
        .map(|(account, _)| account.to_string())
        .ok_or_else(|| {
            "the `repository` address of Cargo.toml is not https://github.com/<account>/<name>".to_string()
        })
}

// ---- running git ----------------------------------------------------------------------------------------------------

/// What of the caller's environment decides which repository, which objects or
/// which configuration git works on. None of it reaches a git command of this
/// file: the repository is the current folder, its configuration is the files
/// git reads, and the real index is never named by accident (`GIT_INDEX_FILE` is
/// only what is given). `GIT_CONFIG_KEY_<n>` and `GIT_CONFIG_VALUE_<n>` are only read when `GIT_CONFIG_COUNT` is
/// set, so they go with it.
const GIT_ENVIRONMENT_OF_THE_CALLER: &[&str] = &[
    "GIT_INDEX_FILE",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
];

/// Every git command of this file is told not to follow replacement objects (`refs/replace/*`): with one in
/// place, git would hand back another commit's tree and parents under the name of the commit that was asked for,
/// and the checks would be made on one commit while another was pushed.
const GIT_DOES_NOT_FOLLOW_REPLACEMENTS: (&str, &str) = ("GIT_NO_REPLACE_OBJECTS", "1");

/// Runs `git` in the current folder with the given extra environment.
fn git(args: &[&str], envs: &[(&str, &OsStr)], stdin: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let mut command = Command::new("git");
    command.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    for name in GIT_ENVIRONMENT_OF_THE_CALLER {
        command.env_remove(name);
    }
    command.env(GIT_DOES_NOT_FOLLOW_REPLACEMENTS.0, GIT_DOES_NOT_FOLLOW_REPLACEMENTS.1);
    command.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    for (name, value) in envs {
        command.env(name, value);
    }
    let name = args.first().copied().unwrap_or("git");
    let mut child = command.spawn().map_err(|error| format!("git {name} did not run: {error}"))?;
    if let (Some(bytes), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(bytes).map_err(|error| format!("git {name}: could not write its input: {error}"))?;
    }
    let output = child.wait_with_output().map_err(|error| format!("git {name} did not finish: {error}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!("git {name} failed: {}", String::from_utf8_lossy(&output.stderr).trim()))
    }
}

fn git_text(args: &[&str]) -> Result<String, String> {
    git(args, &[], None).map(|bytes| String::from_utf8_lossy(&bytes).trim().to_string())
}

/// The commit a name stands for. A name that looks like an option is refused.
fn resolve_commit(name: &str) -> Result<String, String> {
    if name.is_empty() || name.starts_with('-') {
        return Err(format!("`{name}` is empty or looks like an option, not a commit"));
    }
    git_text(&["rev-parse", "--verify", "--quiet", &format!("{name}^{{commit}}")])
        .map_err(|_| format!("`{name}` is not a commit of this repository"))
}

/// Every path of a tree, from the root.
fn tree_paths(tree: &str) -> Result<Vec<String>, String> {
    let bytes = git(&["ls-tree", "-r", "-z", "--name-only", tree], &[], None)?;
    Ok(split_nul(&bytes))
}

fn split_nul(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect()
}

/// A folder in the temporary folder that holds one index file and goes away
/// with the value.
struct TempIndex(PathBuf);

impl TempIndex {
    fn new() -> Result<TempIndex, String> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let folder = std::env::temp_dir().join(format!("xtask-public-{}-{nanos}", std::process::id()));
        std::fs::create_dir(&folder)
            .map_err(|error| format!("could not make a temporary folder for the index: {error}"))?;
        Ok(TempIndex(folder))
    }

    fn file(&self) -> PathBuf {
        self.0.join("index")
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The id of the tree of `commit` without the left-out paths.
pub fn public_tree(commit: &str) -> Result<String, String> {
    let commit = resolve_commit(commit)?;
    let paths = tree_paths(&commit)?;
    let index = TempIndex::new()?;
    let file = index.file();
    let env: [(&str, &OsStr); 1] = [("GIT_INDEX_FILE", file.as_os_str())];
    git(&["read-tree", &commit], &env, None)?;
    let zero = "0".repeat(40);
    let mut removals = Vec::new();
    for path in paths.iter().filter(|path| is_left_out(path)) {
        removals.extend_from_slice(format!("0 {zero}\t{path}").as_bytes());
        removals.push(0);
    }
    if !removals.is_empty() {
        git(&["update-index", "-z", "--index-info"], &env, Some(&removals))?;
    }
    let tree = git(&["write-tree"], &env, None)?;
    Ok(String::from_utf8_lossy(&tree).trim().to_string())
}

// ---- the other side -------------------------------------------------------------------------------------------------

/// What `commit` says about itself, read from the object.
struct CommitHeaders {
    tree: String,
    parents: Vec<String>,
    author: String,
    committer: String,
    signed: bool,
}

fn read_commit(commit: &str) -> Result<CommitHeaders, String> {
    let bytes = git(&["cat-file", "commit", commit], &[], None)?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let header = text.split("\n\n").next().unwrap_or_default();
    let mut found = CommitHeaders {
        tree: String::new(),
        parents: Vec::new(),
        author: String::new(),
        committer: String::new(),
        signed: false,
    };
    // Without the date and the zone that end the line.
    let who = |rest: &str| {
        let mut words = rest.rsplitn(3, ' ');
        words.next();
        words.next();
        words.next().unwrap_or_default().to_string()
    };
    for line in header.lines() {
        if let Some(rest) = line.strip_prefix("tree ") {
            found.tree = rest.to_string();
        } else if let Some(rest) = line.strip_prefix("parent ") {
            found.parents.push(rest.to_string());
        } else if let Some(rest) = line.strip_prefix("author ") {
            found.author = who(rest);
        } else if let Some(rest) = line.strip_prefix("committer ") {
            found.committer = who(rest);
        } else if line.starts_with("gpgsig") || line.starts_with("mergetag") {
            found.signed = true;
        }
    }
    Ok(found)
}

/// The commit, its identity and its address for one command.
struct Source {
    commit: String,
    identity: Identity,
    address: String,
}

fn source_of(commit: &str, remote: Option<&str>) -> Result<Source, String> {
    let commit = resolve_commit(commit)?;
    let cargo = git(&["cat-file", "blob", &format!("{commit}:Cargo.toml")], &[], None)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .map_err(|_| format!("{commit} has no Cargo.toml to read the identity and the address from"))?;
    let identity = identity_from_cargo(&cargo)?;
    let address = match remote {
        Some(folder) => local_folder(folder)?,
        None => repository_from_cargo(&cargo)?,
    };
    Ok(Source { commit, identity, address })
}

/// A `--remote` value: an existing folder of this computer, nothing else.
fn local_folder(value: &str) -> Result<String, String> {
    let folder = Path::new(value);
    if value.contains("://") || !folder.is_dir() {
        return Err("--remote must be an existing folder of this computer".to_string());
    }
    folder
        .canonicalize()
        .ok()
        .and_then(|path| path.to_str().map(str::to_string))
        .ok_or_else(|| "--remote must be an existing folder of this computer".to_string())
}

fn check_branch(branch: &str) -> Result<(), String> {
    let plain = !branch.is_empty()
        && !branch.starts_with('-')
        && branch.chars().all(|letter| letter.is_ascii_alphanumeric() || "-_./".contains(letter));
    if plain && git(&["check-ref-format", &format!("refs/heads/{branch}")], &[], None).is_ok() {
        Ok(())
    } else {
        Err(format!("`{branch}` is not a branch name"))
    }
}

/// The marker ref of this repository for a branch of the other side.
fn marker_of(branch: &str) -> String {
    format!("refs/heads/public-{branch}")
}

/// Whether any `url.<base>.insteadOf` or `url.<base>.pushInsteadOf` of the
/// configuration git reads here starts the address. `ls-remote --get-url` only
/// shows the first kind; the second sends a push to another place than the one
/// that was read, so both are looked for, by prefix (git rewrites by prefix).
fn address_is_rewritten(address: &str) -> Result<bool, String> {
    let listing = git(&["config", "--null", "--list"], &[], None)?;
    let rewritten = listing.split(|byte| *byte == 0).any(|entry| {
        let entry = String::from_utf8_lossy(entry);
        let (key, value) = entry.split_once('\n').unwrap_or((&entry, ""));
        let key = key.to_ascii_lowercase();
        let kind =
            key.starts_with("url.") && (key.ends_with(".insteadof") || key.ends_with(".pushinsteadof"));
        kind && address.starts_with(value)
    });
    Ok(rewritten)
}

fn tip_of(address: &str, branch: &str) -> Result<Option<String>, String> {
    let wanted = format!("refs/heads/{branch}");
    let listing = git_text(&["ls-remote", "--refs", address, &wanted])?;
    let tips: Vec<&str> = listing
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(_, name)| *name == wanted)
        .map(|(id, _)| id)
        .collect();
    match tips.as_slice() {
        [] => Ok(None),
        [id] => Ok(Some((*id).to_string())),
        _ => Err("the other side lists the branch more than once".to_string()),
    }
}

/// What was read from the other side, and every check of it that both
/// commands make.
struct OtherSide {
    /// The tip of the branch itself, or of `main` when the branch is new.
    tip: String,
    tip_identity: String,
}

fn read_other_side(source: &Source, branch: &str, root: bool) -> Result<OtherSide, String> {
    check_branch(branch)?;
    if address_is_rewritten(&source.address)? {
        return Err("the address is rewritten by this computer's git configuration (`insteadOf` or \
                    `pushInsteadOf`): what was read could be one place and the push another; refusing"
            .to_string());
    }
    let own = tip_of(&source.address, branch)?;
    let (tip, marker_branch) = match own {
        Some(tip) => (tip, branch),
        None if root => {
            return Err(format!(
                "`{branch}` does not exist on the other side; --root only replaces the tip of a branch that is there"
            ));
        }
        None => match tip_of(&source.address, "main")? {
            Some(tip) => (tip, "main"),
            None => return Err("the other side has no `main` to start a new branch from".to_string()),
        },
    };
    // The commit has to be here: the identity it carries is read from the
    // object, and no other identity is ever put in its place.
    if git(&["cat-file", "-e", &format!("{tip}^{{commit}}")], &[], None).is_err() {
        return Err(format!(
            "the tip of `{marker_branch}` on the other side is {tip}, a commit that is not in this repository; nothing is made or pushed"
        ));
    }
    let marker = marker_of(marker_branch);
    let marked = git_text(&["rev-parse", "--verify", "--quiet", &format!("{marker}^{{commit}}")]).ok();
    if marked.as_deref() != Some(tip.as_str()) {
        return Err(format!(
            "the tip of `{marker_branch}` on the other side is {tip}, which is not the commit this repository's `{}` marks (someone else pushed, or this side never did); nothing is made or pushed",
            marker.trim_start_matches("refs/heads/")
        ));
    }
    let headers = read_commit(&tip)?;
    let built = source.identity.spelled();
    if headers.author != built || headers.committer != built {
        return Err(
            "the identity of the other side's tip commit is not the one built from Cargo.toml; stopping"
                .to_string(),
        );
    }
    Ok(OtherSide { tip, tip_identity: built })
}

// ---- the commands ---------------------------------------------------------------------------------------------------

#[derive(Default)]
struct Options {
    positional: Option<String>,
    branch: Option<String>,
    message_file: Option<String>,
    source: Option<String>,
    remote: Option<String>,
    root: bool,
}

/// `<positional> [--branch X] [--message-file X] [--source X] [--remote X] [--root]`, limited to `allowed`.
fn parse(args: &[&str], allowed: &[&str], usage: &str) -> Result<Options, String> {
    let mut options = Options::default();
    let mut position = 0;
    while position < args.len() {
        let word = args[position];
        position += 1;
        if word == "--root" && allowed.contains(&word) {
            options.root = true;
        } else if allowed.contains(&word) && word != "--root" {
            let value = args.get(position).ok_or_else(|| format!("{word} needs a value: {usage}"))?;
            position += 1;
            let slot = match word {
                "--branch" => &mut options.branch,
                "--message-file" => &mut options.message_file,
                "--source" => &mut options.source,
                _ => &mut options.remote,
            };
            if slot.replace((*value).to_string()).is_some() {
                return Err(format!("{word} is given twice: {usage}"));
            }
        } else if word.starts_with("--") || options.positional.is_some() {
            return Err(format!("usage: {usage}"));
        } else {
            options.positional = Some(word.to_string());
        }
    }
    Ok(options)
}

fn say(line: &str) -> Result<(), String> {
    writeln!(std::io::stdout(), "{line}").map_err(|error| error.to_string())
}

const TREE_USAGE: &str = "xtask public-tree <commit>";
const COMMIT_USAGE: &str =
    "xtask public-commit <commit> --branch <name> --message-file <file> [--root] [--remote <folder>]";
const PUSH_USAGE: &str =
    "xtask public-push <candidate> --source <commit> --branch <name> [--root] [--remote <folder>]";

pub const USAGE: &str = "public-tree <commit> | public-commit <commit> --branch <name> --message-file <file> [--root] | public-push <candidate> --source <commit> --branch <name> [--root]";

pub fn tree(args: &[&str]) -> Result<(), String> {
    let options = parse(args, &[], TREE_USAGE)?;
    let commit = options.positional.ok_or_else(|| format!("usage: {TREE_USAGE}"))?;
    say(&public_tree(&commit)?)
}

pub fn commit(args: &[&str]) -> Result<(), String> {
    let options = parse(args, &["--branch", "--message-file", "--remote", "--root"], COMMIT_USAGE)?;
    let (Some(commit), Some(branch), Some(message_file)) =
        (options.positional.as_deref(), options.branch.as_deref(), options.message_file.as_deref())
    else {
        return Err(format!("usage: {COMMIT_USAGE}"));
    };
    let source = source_of(commit, options.remote.as_deref())?;
    let other = read_other_side(&source, branch, options.root)?;
    let message =
        std::fs::read(message_file).map_err(|error| format!("could not read {message_file}: {error}"))?;
    if message.iter().all(u8::is_ascii_whitespace) {
        return Err(format!("{message_file} is empty"));
    }
    let tree = public_tree(&source.commit)?;
    let when = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_secs();
    let when = format!("{when} +0000");
    let (name, email) = (OsStr::new(&source.identity.name), OsStr::new(&source.identity.email));
    let when = OsStr::new(&when);
    let envs: [(&str, &OsStr); 6] = [
        ("GIT_AUTHOR_NAME", name),
        ("GIT_AUTHOR_EMAIL", email),
        ("GIT_AUTHOR_DATE", when),
        ("GIT_COMMITTER_NAME", name),
        ("GIT_COMMITTER_EMAIL", email),
        ("GIT_COMMITTER_DATE", when),
    ];
    let mut args = vec!["commit-tree", "--no-gpg-sign"];
    if !options.root {
        args.extend(["-p", other.tip.as_str()]);
    }
    args.extend(["-F", message_file, tree.as_str()]);
    let made = git(&args, &envs, None)?;
    say(String::from_utf8_lossy(&made).trim())
}

pub fn push(args: &[&str]) -> Result<(), String> {
    let options = parse(args, &["--source", "--branch", "--remote", "--root"], PUSH_USAGE)?;
    let (Some(candidate), Some(from), Some(branch)) =
        (options.positional.as_deref(), options.source.as_deref(), options.branch.as_deref())
    else {
        return Err(format!("usage: {PUSH_USAGE}"));
    };
    let source = source_of(from, options.remote.as_deref())?;
    let other = read_other_side(&source, branch, options.root)?;
    let candidate = resolve_commit(candidate)?;
    let headers = read_commit(&candidate)?;

    let expected_parents: Vec<&str> = if options.root { Vec::new() } else { vec![other.tip.as_str()] };
    if headers.parents.iter().map(String::as_str).ne(expected_parents.iter().copied()) {
        return Err(if options.root {
            "the candidate has a parent, but --root was given: a root commit has none".to_string()
        } else {
            format!("the candidate's only parent is not the tip {} read from the other side", other.tip)
        });
    }
    let wanted_tree = public_tree(&source.commit)?;
    if headers.tree != wanted_tree {
        return Err("the candidate's tree is not the public tree of the source commit".to_string());
    }
    if let Some(path) = tree_paths(&headers.tree)?.iter().find(|path| is_left_out(path)) {
        return Err(format!("the candidate's tree holds a left-out path: {path}"));
    }
    if let Some(problem) = unnamed_in(&tree_paths(&headers.tree)?).first() {
        return Err(format!(
            "the candidate's tree has what is named as neither published nor left out: {problem}"
        ));
    }
    let built = source.identity.spelled();
    if headers.author != built || headers.committer != built || other.tip_identity != built {
        return Err("the candidate's author or committer is not the identity built from Cargo.toml (and carried by the tip)".to_string());
    }
    if headers.signed {
        return Err(
            "the candidate is signed (or carries a signature-like header); public commits are unsigned"
                .to_string(),
        );
    }

    let target = format!("refs/heads/{branch}");
    let lease = format!("--force-with-lease={target}:{}", other.tip);
    let refspec = format!("{candidate}:{target}");
    let mut args = vec!["push", "--no-follow-tags"];
    if options.root {
        args.push(&lease);
    }
    args.extend([source.address.as_str(), refspec.as_str()]);
    git(&args, &[], None)?;
    git(&["update-ref", &marker_of(branch), &candidate], &[], None)
        .map_err(|error| format!("pushed {candidate}, but the marker could not be moved: {error}"))?;
    say(&candidate)
}
