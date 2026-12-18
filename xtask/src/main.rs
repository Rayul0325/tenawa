//! Repository chores, run as `cargo run -p xtask -- <command>`.
//!
//! - `licenses [--check]`: write (or verify) `THIRD-PARTY-NOTICES.md` from the
//!   dependency list, and fail on a license outside the allowed set.
//! - `engine-version`: print the engine version tenawa is tested against.
//! - `engine-windows-sha256`: print the SHA-256 of that version's Windows build.
//! - `sweep [--all]`: stop and delete isolated test spaces left behind by a
//!   crashed test run (older than one hour, or all with `--all`).
//! - `formula --version <v> --base-url <address> --checksums <SHA256SUMS>
//!   [--homepage <address>] [--out <file>]`: fill the Homebrew formula template
//!   for one release and print it (or write it to `--out`). Uploads nothing.
//! - `public-tree`, `public-commit`, `public-push`: the public copy of this
//!   repository and the one way to push to it (see `public.rs`).

mod formula;
mod public;

use serde_json::Value;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

const NOTICES_FILE: &str = "THIRD-PARTY-NOTICES.md";

/// Licenses that may be combined with Apache-2.0 without further review.
/// Anything else stops the check: decide deliberately, then extend this list.
const ALLOWED: [&str; 12] = [
    "Apache-2.0",
    "MIT",
    "MIT-0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Zlib",
    "0BSD",
    "BSL-1.0",
    "Unicode-3.0",
    "Unicode-DFS-2016",
    "CDLA-Permissive-2.0",
];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match words.as_slice() {
        ["licenses"] => licenses(false),
        ["licenses", "--check"] => licenses(true),
        ["engine-version"] => say(tenawa_core::engine::TESTED_VERSION),
        ["engine-windows-sha256"] => say(tenawa_core::engine::TESTED_WINDOWS_SHA256),
        ["sweep"] => sweep(Duration::from_secs(3600)),
        ["sweep", "--all"] => sweep(Duration::ZERO),
        ["formula", options @ ..] => write_formula(options),
        ["public-tree", rest @ ..] => public::tree(rest),
        ["public-commit", rest @ ..] => public::commit(rest),
        ["public-push", rest @ ..] => public::push(rest),
        _ => Err(format!(
            "usage: xtask licenses [--check] | engine-version | engine-windows-sha256 | sweep [--all] | {FORMULA_USAGE} | {}",
            public::USAGE
        )),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            let _ = writeln!(std::io::stderr(), "xtask: {message}");
            ExitCode::FAILURE
        }
    }
}

fn say(line: &str) -> Result<(), String> {
    writeln!(std::io::stdout(), "{line}").map_err(|error| error.to_string())
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

const FORMULA_TEMPLATE: &str = "dist/homebrew/tenawa.rb";
const FORMULA_USAGE: &str = "formula --version <v> --base-url <address> --checksums <SHA256SUMS> [--homepage <address>] [--out <file>]";

/// Fills the Homebrew formula template for one release. Without `--out` the
/// formula goes to standard output.
fn write_formula(options: &[&str]) -> Result<(), String> {
    let mut given: BTreeMap<&str, &str> = BTreeMap::new();
    for pair in options.chunks(2) {
        match pair {
            [name @ ("--version" | "--base-url" | "--checksums" | "--homepage" | "--out"), value] => {
                given.insert(name, value);
            }
            _ => return Err(format!("usage: xtask {FORMULA_USAGE}")),
        }
    }
    let required =
        |name: &str| given.get(name).copied().ok_or(format!("{name} is required: xtask {FORMULA_USAGE}"));
    let read = |path: &Path| {
        std::fs::read_to_string(path).map_err(|error| format!("could not read {}: {error}", path.display()))
    };
    let release = formula::Release {
        version: required("--version")?,
        base_url: required("--base-url")?,
        homepage: given.get("--homepage").copied().unwrap_or(env!("CARGO_PKG_REPOSITORY")),
    };
    let checksums = read(Path::new(required("--checksums")?))?;
    let template = read(&workspace_root().join(FORMULA_TEMPLATE))?;
    let text = formula::fill(&template, &release, &checksums)?;
    match given.get("--out") {
        Some(out) => std::fs::write(out, text).map_err(|error| format!("could not write {out}: {error}")),
        None => write!(std::io::stdout(), "{text}").map_err(|error| error.to_string()),
    }
}

#[cfg(windows)]
fn sweep(_older_than: Duration) -> Result<(), String> {
    Err("`sweep` is not supported on Windows yet: the test spaces it removes are made on Unix only"
        .to_string())
}

#[cfg(unix)]
fn sweep(older_than: Duration) -> Result<(), String> {
    let removed = tenawa_testkit::sweep_stale(older_than).map_err(|error| error.to_string())?;
    say(&format!("removed {} stale test space(s)", removed.len()))
}

fn licenses(check: bool) -> Result<(), String> {
    let root = workspace_root();
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1"])
        .current_dir(&root)
        .output()
        .map_err(|error| format!("cargo metadata did not run: {error}"))?;
    if !output.status.success() {
        return Err(format!("cargo metadata failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    let metadata: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("unreadable cargo metadata: {error}"))?;
    let packages = metadata["packages"].as_array().ok_or("cargo metadata has no package list")?;

    // name+version -> (license, repository); workspace members have no source.
    let mut rows: BTreeMap<(String, String), (String, String)> = BTreeMap::new();
    let mut problems = Vec::new();
    for package in packages.iter().filter(|package| !package["source"].is_null()) {
        let text = |key: &str| package[key].as_str().unwrap_or_default().to_string();
        let (name, version, license) = (text("name"), text("version"), text("license"));
        if license.is_empty() {
            problems.push(format!("{name} {version}: no license field"));
        } else if !expression_allowed(&license) {
            problems.push(format!("{name} {version}: license `{license}` is not in the allowed set"));
        }
        rows.insert((name, version), (license, text("repository")));
    }
    if !problems.is_empty() {
        return Err(format!(
            "third-party license problems (decide deliberately, never silently):\n  {}",
            problems.join("\n  ")
        ));
    }

    let mut notices = String::from(
        "# Third-party notices\n\n\
         tenawa is licensed under Apache-2.0. It is built with the third-party\n\
         packages below, each under its own license. This file is generated by\n\
         `just licenses`; do not edit it by hand.\n\n\
         tenawa talks to herdr-core (Apache-2.0) as a separate program over its\n\
         public socket API. No herdr-core code is included in tenawa.\n\n\
         | Package | Version | License | Source |\n|---|---|---|---|\n",
    );
    for ((name, version), (license, repository)) in &rows {
        notices.push_str(&format!("| {name} | {version} | {license} | {repository} |\n"));
    }

    let path = root.join(NOTICES_FILE);
    if check {
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        if current != notices {
            return Err(format!("{NOTICES_FILE} is out of date; run `just licenses` and commit the result"));
        }
        return Ok(());
    }
    std::fs::write(&path, notices).map_err(|error| format!("could not write {NOTICES_FILE}: {error}"))
}

/// Whether an SPDX license expression can be satisfied with allowed licenses
/// only. `OR` needs one allowed side, `AND` needs both; `WITH <exception>`
/// follows its base license; the old `A/B` form means `A OR B`.
fn expression_allowed(expression: &str) -> bool {
    let spaced = expression.replace('(', " ( ").replace(')', " ) ").replace('/', " OR ");
    let tokens: Vec<&str> = spaced.split_whitespace().collect();
    let mut position = 0;
    let allowed = parse_or(&tokens, &mut position);
    allowed.is_some_and(|allowed| allowed && position == tokens.len())
}

fn parse_or(tokens: &[&str], position: &mut usize) -> Option<bool> {
    let mut allowed = parse_and(tokens, position)?;
    while tokens.get(*position).is_some_and(|token| token.eq_ignore_ascii_case("OR")) {
        *position += 1;
        allowed |= parse_and(tokens, position)?;
    }
    Some(allowed)
}

fn parse_and(tokens: &[&str], position: &mut usize) -> Option<bool> {
    let mut allowed = parse_atom(tokens, position)?;
    while tokens.get(*position).is_some_and(|token| token.eq_ignore_ascii_case("AND")) {
        *position += 1;
        allowed &= parse_atom(tokens, position)?;
    }
    Some(allowed)
}

fn parse_atom(tokens: &[&str], position: &mut usize) -> Option<bool> {
    let token = *tokens.get(*position)?;
    *position += 1;
    if token == "(" {
        let allowed = parse_or(tokens, position)?;
        (tokens.get(*position) == Some(&")")).then(|| *position += 1)?;
        return Some(allowed);
    }
    if token == ")" || ["AND", "OR", "WITH"].iter().any(|word| token.eq_ignore_ascii_case(word)) {
        return None;
    }
    if tokens.get(*position).is_some_and(|next| next.eq_ignore_ascii_case("WITH")) {
        *position += 2; // the exception only widens what the base license allows
        tokens.get(*position - 1)?;
    }
    Some(ALLOWED.contains(&token.trim_end_matches('+')))
}

#[cfg(test)]
mod tests {
    use super::expression_allowed;

    #[test]
    fn allowed_expressions() {
        for expression in [
            "MIT",
            "MIT OR Apache-2.0",
            "MIT/Apache-2.0",
            "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
            "(MIT OR Apache-2.0) AND Unicode-3.0",
            "GPL-3.0 OR MIT",
            "Apache-2.0 AND ISC",
        ] {
            assert!(expression_allowed(expression), "{expression} should be allowed");
        }
    }

    #[test]
    fn refused_expressions() {
        for expression in [
            "GPL-3.0",
            "MIT AND GPL-3.0",
            "(MIT OR Apache-2.0) AND LGPL-2.1",
            "",
            "MIT OR",
            "( MIT",
            "MPL-2.0",
        ] {
            assert!(!expression_allowed(expression), "{expression} should be refused");
        }
    }
}
