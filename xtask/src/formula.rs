//! Fills the Homebrew formula template (`dist/homebrew/tenawa.rb`) for one
//! release: the version, the address of the releases and the SHA-256 checksum
//! of each archive, read from the `SHA256SUMS` file the release build writes.
//!
//! It only writes a file on this computer. Putting the formula into a tap is
//! the owner's step (`dist/RELEASING.md`).

use std::collections::BTreeMap;

/// The builds the formula has, by Rust target name: those for macOS and
/// Linux. The formula template carries the same four, and
/// `the_formula_names_exactly_four_builds` (`xtask/tests/dist.rs`) compares
/// both with this list. `dist/pack.sh`,
/// `dist/checksums.sh` and `dist/npm/tenawa/lib/platforms.js` also know the
/// Windows build, which goes to npm alone, so `SHA256SUMS` has a line this
/// command passes over. `dist/install.sh`
/// names no build: it makes the name from `uname`, which
/// `each_supported_system_asks_for_its_own_build` checks for each system.
pub const TARGETS: [&str; 4] = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "aarch64-unknown-linux-musl",
    "x86_64-unknown-linux-musl",
];

/// The first line of the formula itself; everything above it in the template
/// is a note about the template.
const CLASS_LINE: &str = "class Tenawa < Formula";

/// What one release puts into the formula.
pub struct Release<'a> {
    /// The version, without a leading `v`.
    pub version: &'a str,
    /// The address of the releases, as given to `dist/install.sh`.
    pub base_url: &'a str,
    /// The project's page.
    pub homepage: &'a str,
}

/// The archive name of a build, as `dist/pack.sh` writes it.
pub fn archive_name(target: &str) -> String {
    format!("tenawa-{target}.tar.gz")
}

/// The formula for `release`, from `template` and the text of `SHA256SUMS`.
pub fn fill(template: &str, release: &Release<'_>, checksums: &str) -> Result<String, String> {
    let version = release.version;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-');
    if !version.starts_with(|c: char| c.is_ascii_digit()) || !version.chars().all(plain) {
        return Err(format!("`{version}` is not a version (give it like 0.1.0, without a leading v)"));
    }
    let base_url = release.base_url.trim_end_matches('/');
    if !base_url.starts_with("https://") {
        return Err(format!("the base address `{base_url}` must start with https://"));
    }
    if !release.homepage.starts_with("https://") {
        return Err(format!("the homepage `{}` must start with https://", release.homepage));
    }

    let sums = parse_checksums(checksums)?;
    let mut values: BTreeMap<String, String> = BTreeMap::new();
    values.insert("__VERSION__".to_string(), version.to_string());
    values.insert("__BASE_URL__".to_string(), base_url.to_string());
    values.insert("__HOMEPAGE__".to_string(), release.homepage.to_string());
    let mut missing = Vec::new();
    for target in TARGETS {
        let archive = archive_name(target);
        match sums.get(&archive) {
            Some(sum) => {
                values.insert(checksum_placeholder(target), sum.clone());
            }
            None => missing.push(archive),
        }
    }
    if !missing.is_empty() {
        return Err(format!("the checksum file has no line for: {}", missing.join(", ")));
    }

    let Some(start) = template.find(CLASS_LINE) else {
        return Err(format!("the template has no `{CLASS_LINE}` line"));
    };
    let body = &template[start..];
    let found = placeholders(body);
    if let Some(unknown) = found.iter().find(|name| !values.contains_key(*name)) {
        return Err(format!("the template has a placeholder this command does not fill: {unknown}"));
    }
    if let Some(unused) = values.keys().find(|name| !found.contains(name)) {
        return Err(format!("the template does not use {unused}; it no longer matches this command"));
    }

    let mut formula = format!(
        "# Homebrew formula for tenawa {version}.\n\
         # Written by `cargo run -p xtask -- formula`; do not edit by hand.\n"
    );
    formula.push_str(body);
    for (name, value) in &values {
        formula = formula.replace(name, value);
    }
    Ok(formula)
}

/// `__SHA256_X86_64_APPLE_DARWIN__` for `x86_64-apple-darwin`.
fn checksum_placeholder(target: &str) -> String {
    format!("__SHA256_{}__", target.to_ascii_uppercase().replace('-', "_"))
}

/// The lines of a `SHA256SUMS` file: `<64 hex digits>  <file name>`.
fn parse_checksums(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut sums = BTreeMap::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let mut words = line.split_whitespace();
        let (Some(sum), Some(name), None) = (words.next(), words.next(), words.next()) else {
            return Err(format!("not a checksum line: `{line}`"));
        };
        let hex = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
        if sum.len() != 64 || !sum.chars().all(hex) {
            return Err(format!("not a SHA-256 checksum (64 lowercase hex digits): `{sum}`"));
        }
        // `*name` is how the checksum tools mark a file read in binary mode.
        sums.insert(name.trim_start_matches('*').to_string(), sum.to_string());
    }
    Ok(sums)
}

/// Every `__NAME__` in `text`, where NAME is capitals, digits and underscores.
fn placeholders(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("__") {
        let after = &rest[start + 2..];
        let name_end = after
            .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
            .unwrap_or(after.len());
        let name = &after[..name_end];
        if name.len() > 2 && name.ends_with("__") {
            let placeholder = format!("__{name}");
            if !found.contains(&placeholder) {
                found.push(placeholder);
            }
        }
        rest = &after[name_end..];
    }
    found
}

#[cfg(test)]
mod tests {
    use super::{Release, TARGETS, archive_name, fill, placeholders};

    const TEMPLATE: &str = include_str!("../../dist/homebrew/tenawa.rb");
    const RELEASE: Release<'static> = Release {
        version: "9.8.7",
        base_url: "https://example.invalid/releases",
        homepage: "https://example.invalid/home",
    };

    /// A fake `SHA256SUMS`: the n-th build's checksum is the digit n, 64 times.
    fn fake_sums() -> String {
        TARGETS
            .iter()
            .enumerate()
            .map(|(n, target)| format!("{}  {}\n", n.to_string().repeat(64), archive_name(target)))
            .collect()
    }

    #[test]
    fn the_real_template_is_filled_completely() {
        let formula = fill(TEMPLATE, &RELEASE, &fake_sums()).unwrap();
        assert!(placeholders(&formula).is_empty(), "{formula}");
        assert!(!formula.contains("TEMPLATE"), "the note about the template is left out");
        assert!(formula.contains("class Tenawa < Formula"));
        assert!(formula.contains("version \"9.8.7\""));
        assert!(formula.contains("homepage \"https://example.invalid/home\""));
        for (n, target) in TARGETS.iter().enumerate() {
            let url =
                format!("url \"https://example.invalid/releases/download/v9.8.7/tenawa-{target}.tar.gz\"");
            let sum = format!("sha256 \"{}\"", n.to_string().repeat(64));
            let at = formula.find(&url).unwrap_or_else(|| panic!("no {url} in\n{formula}"));
            // Each checksum sits right under the address of its own archive.
            assert!(formula[at..].lines().nth(1).unwrap().contains(&sum), "{target}:\n{formula}");
        }
    }

    #[test]
    fn a_trailing_slash_on_the_base_address_is_dropped() {
        let release = Release { base_url: "https://example.invalid/releases/", ..RELEASE };
        let formula = fill(TEMPLATE, &release, &fake_sums()).unwrap();
        assert!(formula.contains("\"https://example.invalid/releases/download/v9.8.7/"));
    }

    #[test]
    fn a_build_without_a_checksum_is_refused_by_name() {
        let sums: String = fake_sums().lines().skip(1).map(|line| format!("{line}\n")).collect();
        let error = fill(TEMPLATE, &RELEASE, &sums).unwrap_err();
        assert!(error.contains(&archive_name(TARGETS[0])), "{error}");
    }

    #[test]
    fn a_checksum_that_is_not_one_is_refused() {
        for bad in ["0".repeat(63), "0".repeat(65), "A".repeat(64), "g".repeat(64)] {
            let sums = fake_sums().replacen(&"0".repeat(64), &bad, 1);
            let error = fill(TEMPLATE, &RELEASE, &sums).unwrap_err();
            assert!(error.contains("not a SHA-256 checksum"), "{bad}: {error}");
        }
        let error = fill(TEMPLATE, &RELEASE, "one two three\n").unwrap_err();
        assert!(error.contains("not a checksum line"), "{error}");
    }

    #[test]
    fn a_version_that_is_not_one_is_refused() {
        for bad in ["", "v9.8.7", "9.8.7 beta", "latest"] {
            let error = fill(TEMPLATE, &Release { version: bad, ..RELEASE }, &fake_sums()).unwrap_err();
            assert!(error.contains("is not a version"), "{bad}: {error}");
        }
    }

    #[test]
    fn an_address_that_is_not_https_is_refused() {
        let release = Release { base_url: "http://example.invalid/releases", ..RELEASE };
        assert!(fill(TEMPLATE, &release, &fake_sums()).unwrap_err().contains("base address"));
        let release = Release { homepage: "__HOMEPAGE__", ..RELEASE };
        assert!(fill(TEMPLATE, &release, &fake_sums()).unwrap_err().contains("homepage"));
    }

    #[test]
    fn a_template_that_drifted_from_the_command_is_refused() {
        let extra = TEMPLATE.replace("license \"Apache-2.0\"", "license \"__LICENSE__\"");
        let error = fill(&extra, &RELEASE, &fake_sums()).unwrap_err();
        assert!(error.contains("does not fill: __LICENSE__"), "{error}");

        let fewer = TEMPLATE.replace("__SHA256_X86_64_UNKNOWN_LINUX_MUSL__", &"f".repeat(64));
        let error = fill(&fewer, &RELEASE, &fake_sums()).unwrap_err();
        assert!(error.contains("does not use __SHA256_X86_64_UNKNOWN_LINUX_MUSL__"), "{error}");

        let error = fill("no formula here", &RELEASE, &fake_sums()).unwrap_err();
        assert!(error.contains("class Tenawa < Formula"), "{error}");
    }

    #[test]
    fn placeholders_are_found_between_other_text() {
        let text = "v__VERSION__/x __SHA256_X86_64_APPLE_DARWIN__\" a__b __lower__ __ ___ __VERSION__";
        assert_eq!(placeholders(text), ["__VERSION__", "__SHA256_X86_64_APPLE_DARWIN__"]);
    }
}
