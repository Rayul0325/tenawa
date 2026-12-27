//! The rig: a child process that runs "as an ordinary person" on a computer whose test account is
//! always elevated (the GitHub Windows runner), and what is said about whether it worked
//! (decision 0101, phase W1-다 of the ninth plan).
//!
//! An ordinary desktop process of an administrator has the Administrators group only to deny, the
//! account itself as the default owner of what it makes, and the Medium integrity level. The rig
//! makes a token of that shape from the test process's own (elevated) token and starts a child
//! with it, without an account of its own, without the secondary-logon service and without a
//! privilege the test process does not hold (the route is in [`lowered`], Windows only):
//!
//! 1. the own token is opened and restricted (`CreateRestrictedToken`: the Administrators group is
//!    disabled for good, every privilege but the bypass of traverse checking is removed);
//! 2. its default owner is set to the account, its default access list to the account and SYSTEM,
//!    and its integrity level to Medium;
//! 3. `CreateProcessAsUserW` starts the program with that token, an explicit environment, a
//!    working folder in the scratch folder and output into files of the scratch folder (only
//!    those handles are inherited).
//!
//! Nothing here is product code, and nothing here makes an account.
//!
//! What a test says about the rig is one line, exactly: `RIG=built` when the lowered child ran and
//! reported facts about its own token that are the shape above ([`judge_child`]), and
//! `RIG=unknown <step>: <reason>` when it could not be made or did not have that shape
//! ([`unknown_line`]). With `unknown` a test passes (and says nothing about the thing it was to
//! see); with `built` its real assertions must hold. The Windows job copies every such line into
//! its summary, so that a green job cannot hide an `unknown`.
//!
//! This file is the part that needs no Windows: the words, the judgement, the reading of the bytes
//! `GetTokenInformation` gives, the environment block and the command line. It is tested on every
//! platform.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(windows)]
pub mod lowered;

/// What the stand-in `reg.exe` of the rig helper lists as the data of another program's value: no output of
/// the product may hold it.
pub const OTHER_PROGRAMS_DATA: &str = "C:\\other\\program.exe --their-own-key tnw-not-ours";

/// The start of the line of a test whose rig was built; what Windows says of the token follows
/// ([`built_line`]).
pub const BUILT_PREFIX: &str = "RIG=built";
/// The start of the line of a test whose rig was not built; the step and the reason follow.
pub const UNKNOWN_PREFIX: &str = "RIG=unknown";
/// The start of the line in which a child says what its own token is like.
pub const FACTS_PREFIX: &str = "RIG-FACTS";

/// The steps whose failure makes a rig `unknown`. They are the first word of the reason.
pub mod step {
    pub const OPEN_TOKEN: &str = "open-token";
    pub const READ_TOKEN: &str = "read-token";
    pub const RESTRICT_TOKEN: &str = "restrict-token";
    pub const OWNER: &str = "owner";
    pub const DEFAULT_ACCESS_LIST: &str = "default-access-list";
    pub const INTEGRITY: &str = "integrity";
    pub const FILES: &str = "files";
    pub const ENVIRONMENT: &str = "environment";
    pub const CREATE_PROCESS: &str = "create-process";
    pub const WAIT: &str = "wait";
    pub const EXIT_CODE: &str = "exit-code";
    pub const CHILD: &str = "child";
    pub const CHILD_FACTS: &str = "child-facts";
    pub const ENGINE_START: &str = "engine-start";
    pub const PARENT: &str = "parent";
    /// The job object that holds a child that keeps running.
    pub const JOB: &str = "job";
    pub const ASSIGN: &str = "assign-to-job";
    pub const RESUME: &str = "resume";
    /// A process that is watched or held after it was started.
    pub const WATCH: &str = "watch";
    pub const GRANDCHILD: &str = "grandchild";
    pub const BREAK: &str = "break";
}

/// The longest reason that is put in a line.
const REASON_LIMIT: usize = 900;

/// A step of the rig that failed: which, and why (with the OS error code where there is one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RigError {
    pub step: &'static str,
    pub reason: String,
}

impl RigError {
    pub fn new(step: &'static str, reason: impl Into<String>) -> RigError {
        RigError { step, reason: reason.into() }
    }

    /// A call of the operating system that failed with `code` (what `GetLastError` said).
    pub fn os(step: &'static str, what: &str, code: u32) -> RigError {
        let error = std::io::Error::from_raw_os_error(i32::try_from(code).unwrap_or(i32::MAX));
        RigError::new(step, format!("{what} failed with the OS error code {code}: {error}"))
    }
}

impl fmt::Display for RigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // One line, however long the reason was: the summary of the job reads lines.
        let single: String = self
            .reason
            .split(['\r', '\n'])
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" | ");
        let shown: String = if single.chars().count() > REASON_LIMIT {
            let cut: String = single.chars().take(REASON_LIMIT).collect();
            format!("{cut} [...]")
        } else {
            single
        };
        write!(formatter, "{}: {shown}", self.step)
    }
}

impl std::error::Error for RigError {}

/// The line of a rig that was not built.
pub fn unknown_line(error: &RigError) -> String {
    format!("{UNKNOWN_PREFIX} {error}")
}

/// The line of a rig that was built: what Windows says of the token of the child (`TokenElevation`, `TokenElevationType`)
/// and which token the rig made, next to the fact that it is built.
pub fn built_line(facts: &TokenFacts, token: TokenKind) -> String {
    format!(
        "{BUILT_PREFIX} elevation={} type={} token={}",
        facts.elevated,
        facts.elevation_type.word(),
        token.word()
    )
}

/// The start of the extra line a test says when its separate lowered starts did not all have the same token.
pub const TOKENS_PREFIX: &str = "RIG-TOKENS";

/// What a test says besides its `RIG=built` line when the lowered starts inside it (the first child, the
/// engine through the guard, the greeting child) did not all run with the same kind of token: each may fall
/// back from the LUA token to the restricted one on its own, and the `RIG=built` line has the first child's
/// kind only. `None` when they were all the same (or there was only one).
pub fn tokens_line(
    first: TokenKind,
    engine: Option<TokenKind>,
    greeter: Option<TokenKind>,
) -> Option<String> {
    let mut parts = vec![("first", first)];
    parts.extend(engine.map(|kind| ("engine", kind)));
    parts.extend(greeter.map(|kind| ("greeter", kind)));
    if parts.iter().all(|(_, kind)| *kind == first) {
        return None;
    }
    let said: Vec<String> = parts.iter().map(|(name, kind)| format!("{name}={}", kind.word())).collect();
    Some(format!("{TOKENS_PREFIX} {}", said.join(" ")))
}

/// Whether a failure at this step may be the fault of the LUA flag (the token was not made, set or used),
/// so that the rig tries again with the plain restricted token.
pub fn token_step(step: &str) -> bool {
    [step::RESTRICT_TOKEN, step::OWNER, step::DEFAULT_ACCESS_LIST, step::INTEGRITY, step::CREATE_PROCESS]
        .contains(&step)
}

// ---- what a token is like

/// The integrity level of a token (the last number of its label's SID).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integrity {
    Untrusted,
    Low,
    Medium,
    MediumPlus,
    High,
    System,
    Other(u32),
}

impl Integrity {
    pub fn from_rid(rid: u32) -> Integrity {
        match rid {
            0 => Integrity::Untrusted,
            0x1000 => Integrity::Low,
            0x2000 => Integrity::Medium,
            0x2100 => Integrity::MediumPlus,
            0x3000 => Integrity::High,
            0x4000 => Integrity::System,
            other => Integrity::Other(other),
        }
    }

    pub fn word(self) -> String {
        match self {
            Integrity::Untrusted => "Untrusted".to_string(),
            Integrity::Low => "Low".to_string(),
            Integrity::Medium => "Medium".to_string(),
            Integrity::MediumPlus => "MediumPlus".to_string(),
            Integrity::High => "High".to_string(),
            Integrity::System => "System".to_string(),
            Integrity::Other(rid) => format!("Other-{rid}"),
        }
    }

    fn parse(word: &str) -> Option<Integrity> {
        Some(match word {
            "Untrusted" => Integrity::Untrusted,
            "Low" => Integrity::Low,
            "Medium" => Integrity::Medium,
            "MediumPlus" => Integrity::MediumPlus,
            "High" => Integrity::High,
            "System" => Integrity::System,
            other => Integrity::Other(other.strip_prefix("Other-")?.parse().ok()?),
        })
    }
}

/// What the token has of the Administrators group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Administrators {
    /// The group is in the token and counts for allowing: an elevated process.
    Enabled,
    /// In the token only to deny: an ordinary process of an administrator.
    DenyOnly,
    /// In the token and neither enabled nor deny-only.
    Disabled,
    /// Not in the token: an ordinary account.
    Absent,
}

impl Administrators {
    pub fn word(self) -> &'static str {
        match self {
            Administrators::Enabled => "enabled",
            Administrators::DenyOnly => "deny-only",
            Administrators::Disabled => "disabled",
            Administrators::Absent => "absent",
        }
    }

    fn parse(word: &str) -> Option<Administrators> {
        Some(match word {
            "enabled" => Administrators::Enabled,
            "deny-only" => Administrators::DenyOnly,
            "disabled" => Administrators::Disabled,
            "absent" => Administrators::Absent,
            _ => return None,
        })
    }
}

/// Whose the objects a process makes without saying are: the token's default owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Account,
    Administrators,
    Other,
}

impl Owner {
    pub fn word(self) -> &'static str {
        match self {
            Owner::Account => "account",
            Owner::Administrators => "administrators",
            Owner::Other => "other",
        }
    }

    fn parse(word: &str) -> Option<Owner> {
        Some(match word {
            "account" => Owner::Account,
            "administrators" => Owner::Administrators,
            "other" => Owner::Other,
            _ => return None,
        })
    }
}

/// What `TokenElevationType` says of a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElevationType {
    /// 1: no split token (a plain account, or UAC off).
    Default,
    /// 2: the full (elevated) token of a split pair.
    Full,
    /// 3: the filtered (limited) token of a split pair.
    Limited,
    Other(u32),
}

impl ElevationType {
    pub fn from_number(number: u32) -> ElevationType {
        match number {
            1 => ElevationType::Default,
            2 => ElevationType::Full,
            3 => ElevationType::Limited,
            other => ElevationType::Other(other),
        }
    }

    pub fn word(self) -> String {
        match self {
            ElevationType::Default => "Default".to_string(),
            ElevationType::Full => "Full".to_string(),
            ElevationType::Limited => "Limited".to_string(),
            ElevationType::Other(number) => format!("Other-{number}"),
        }
    }

    fn parse(word: &str) -> Option<ElevationType> {
        Some(match word {
            "Default" => ElevationType::Default,
            "Full" => ElevationType::Full,
            "Limited" => ElevationType::Limited,
            other => ElevationType::Other(other.strip_prefix("Other-")?.parse().ok()?),
        })
    }
}

/// Which token the rig made: a LUA token (`CreateRestrictedToken` with `LUA_TOKEN`, the kind UAC's
/// filtered token is), or, when the LUA one could not be made or used, the plain restricted one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Lua,
    Restricted,
}

impl TokenKind {
    pub fn word(self) -> &'static str {
        match self {
            TokenKind::Lua => "lua",
            TokenKind::Restricted => "restricted",
        }
    }
}

/// The facts about a token that make it an ordinary process of an administrator or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenFacts {
    pub integrity: Integrity,
    pub administrators: Administrators,
    pub owner: Owner,
    /// What `TokenElevation` says of the token. A fact that is reported, not a condition: on the runner
    /// Windows says `true` of a restricted copy of an elevated token whatever its integrity level.
    pub elevated: bool,
    /// What `TokenElevationType` says of the token (also only reported).
    pub elevation_type: ElevationType,
}

impl TokenFacts {
    /// The line in which a process says what its own token is like (no new line at its end).
    pub fn line(&self) -> String {
        format!(
            "{FACTS_PREFIX} integrity={} administrators={} owner={} elevated={} type={}",
            self.integrity.word(),
            self.administrators.word(),
            self.owner.word(),
            self.elevated,
            self.elevation_type.word()
        )
    }

    /// Read a line made by [`TokenFacts::line`].
    pub fn parse(line: &str) -> Option<TokenFacts> {
        let rest = line.trim().strip_prefix(FACTS_PREFIX)?;
        let mut fields: BTreeMap<&str, &str> = BTreeMap::new();
        for part in rest.split_whitespace() {
            let (key, value) = part.split_once('=')?;
            fields.insert(key, value);
        }
        Some(TokenFacts {
            integrity: Integrity::parse(fields.get("integrity")?)?,
            administrators: Administrators::parse(fields.get("administrators")?)?,
            owner: Owner::parse(fields.get("owner")?)?,
            elevated: match *fields.get("elevated")? {
                "true" => true,
                "false" => false,
                _ => return None,
            },
            elevation_type: ElevationType::parse(fields.get("type")?)?,
        })
    }

    /// Why this token is not the ordinary process of an administrator: `None` when it is one: Medium
    /// integrity, the Administrators group not enabled, the account as default owner.
    pub fn why_not_ordinary(&self) -> Option<String> {
        if self.integrity != Integrity::Medium {
            return Some(format!(
                "the integrity level of the child is {}, not Medium",
                self.integrity.word()
            ));
        }
        if self.administrators == Administrators::Enabled {
            return Some("the Administrators group is still enabled in the token of the child".to_string());
        }
        if self.owner != Owner::Account {
            return Some(format!("the default owner of the child is {}, not the account", self.owner.word()));
        }
        // `elevated` and `elevation_type` are not asked: they are reported (see `built_line`).
        None
    }
}

/// What the output of a child says about its own token, judged: the facts when the child is the
/// ordinary process the rig is meant to make, else the step that failed (`child-facts`) and why.
/// The first line that starts with [`FACTS_PREFIX`] is the child's word.
///
/// # Errors
///
/// When the output holds no such line, when it cannot be read, or when what it says is not the
/// shape of an ordinary process (a child that is still High, or still has Administrators enabled,
/// is not a rig that was built).
pub fn judge_child(output: &str) -> Result<TokenFacts, RigError> {
    // The test program of a child puts `test <name> ... ` before its first word (nothing ends that line
    // before the test's own output starts), so the facts are looked for in the line, not at its start.
    let Some(line) = output.lines().find_map(|line| line.find(FACTS_PREFIX).map(|at| &line[at..])) else {
        return Err(RigError::new(step::CHILD_FACTS, "the child did not say what its token is like"));
    };
    let Some(facts) = TokenFacts::parse(line) else {
        return Err(RigError::new(step::CHILD_FACTS, format!("the child's facts cannot be read: {line}")));
    };
    match facts.why_not_ordinary() {
        None => Ok(facts),
        Some(why) => Err(RigError::new(step::CHILD_FACTS, format!("{why} ({})", facts.line()))),
    }
}

/// Every line of `output` that says a token, in the order said, read (each starts the facts at [`FACTS_PREFIX`]).
pub fn facts_in(output: &str) -> Vec<TokenFacts> {
    output
        .lines()
        .filter_map(|line| line.find(FACTS_PREFIX).and_then(|at| TokenFacts::parse(&line[at..])))
        .collect()
}

/// Judge all the processes that said their token in `output` (a child and the processes it started, which print
/// theirs through it): at least `expected` of them must have said it, and each must be an ordinary process
/// ([`TokenFacts::why_not_ordinary`]).
///
/// # Errors
///
/// How many said it when too few did, or why one is not an ordinary process.
pub fn judge_all(output: &str, expected: usize) -> Result<Vec<TokenFacts>, RigError> {
    let all = facts_in(output);
    if all.len() < expected {
        return Err(RigError::new(
            step::CHILD_FACTS,
            format!("{} of the {expected} processes said what their token is like", all.len()),
        ));
    }
    for (number, facts) in all.iter().enumerate() {
        if let Some(why) = facts.why_not_ordinary() {
            return Err(RigError::new(
                step::CHILD_FACTS,
                format!("process {} of {}: {why} ({})", number + 1, all.len(), facts.line()),
            ));
        }
    }
    Ok(all)
}

// ---- reading what `GetTokenInformation` gives

const SE_GROUP_ENABLED: u32 = 0x4;
const SE_GROUP_USE_FOR_DENY_ONLY: u32 = 0x10;
/// The Administrators group.
pub const ADMINISTRATORS_SID: &str = "S-1-5-32-544";
/// SYSTEM.
pub const SYSTEM_SID: &str = "S-1-5-18";
/// The label of the Medium integrity level.
pub const MEDIUM_LABEL_SID: &str = "S-1-16-8192";

/// The text form of the SID that starts `bytes` (`S-1-5-32-544`), or `None` when the bytes are no
/// SID.
pub fn sid_string(bytes: &[u8]) -> Option<String> {
    let revision = *bytes.first()?;
    let count = usize::from(*bytes.get(1)?);
    if revision != 1 || count > 15 || bytes.len() < 8 + 4 * count {
        return None;
    }
    let authority = bytes[2..8].iter().fold(0u64, |all, byte| (all << 8) | u64::from(*byte));
    let mut text = format!("S-{revision}-{authority}");
    for index in 0..count {
        let at = 8 + 4 * index;
        let part = u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        text.push_str(&format!("-{part}"));
    }
    Some(text)
}

/// The bytes of the SID written as text (`S-1-5-32-544`), or `None` when it is not one.
pub fn sid_bytes(text: &str) -> Option<Vec<u8>> {
    let mut parts = text.strip_prefix("S-")?.split('-');
    let revision: u8 = parts.next()?.parse().ok()?;
    let authority: u64 = parts.next()?.parse().ok()?;
    let rest: Vec<u32> = parts.map(|part| part.parse().ok()).collect::<Option<_>>()?;
    if revision != 1 || rest.len() > 15 || authority >= (1 << 48) {
        return None;
    }
    let mut bytes = vec![revision, u8::try_from(rest.len()).ok()?];
    bytes.extend_from_slice(&authority.to_be_bytes()[2..]);
    for part in rest {
        bytes.extend_from_slice(&part.to_le_bytes());
    }
    Some(bytes)
}

/// The SID that a pointer inside `buffer` points at. The structures `GetTokenInformation` fills
/// hold pointers into the same buffer; `pointer` is read as the address it has in `buffer`, which
/// starts at the address it really has (the buffer must not have moved since the call).
fn sid_pointed_at(buffer: &[u8], pointer: usize) -> Option<String> {
    let offset = pointer.checked_sub(buffer.as_ptr() as usize)?;
    sid_string(buffer.get(offset..)?)
}

fn word_at(buffer: &[u8], offset: usize) -> Option<usize> {
    let size = std::mem::size_of::<usize>();
    let bytes = buffer.get(offset..offset.checked_add(size)?)?;
    let mut array = [0u8; std::mem::size_of::<usize>()];
    array.copy_from_slice(bytes);
    Some(usize::from_ne_bytes(array))
}

fn u32_at(buffer: &[u8], offset: usize) -> Option<u32> {
    let bytes = buffer.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// The SID of a `TOKEN_USER`, a `TOKEN_OWNER` or a `TOKEN_MANDATORY_LABEL`: the pointer in the
/// first field.
pub fn first_sid(buffer: &[u8]) -> Option<String> {
    sid_pointed_at(buffer, word_at(buffer, 0)?)
}

/// The groups of a `TOKEN_GROUPS`: each group's SID and its attributes.
pub fn groups_of(buffer: &[u8]) -> Option<Vec<(String, u32)>> {
    let word = std::mem::size_of::<usize>();
    let count = usize::try_from(u32_at(buffer, 0)?).ok()?;
    let mut groups = Vec::new();
    for index in 0..count {
        let at = word + index * 2 * word;
        let sid = sid_pointed_at(buffer, word_at(buffer, at)?)?;
        groups.push((sid, u32_at(buffer, at + word)?));
    }
    Some(groups)
}

/// The integrity level of a `TOKEN_MANDATORY_LABEL`.
pub fn integrity_of(buffer: &[u8]) -> Option<Integrity> {
    let label = first_sid(buffer)?;
    let rid = label.strip_prefix("S-1-16-")?.parse().ok()?;
    Some(Integrity::from_rid(rid))
}

/// Whether a `TOKEN_ELEVATION` says the token is elevated.
pub fn elevated_of(buffer: &[u8]) -> Option<bool> {
    Some(u32_at(buffer, 0)? != 0)
}

/// What the Administrators group is in these groups.
pub fn administrators_in(groups: &[(String, u32)]) -> Administrators {
    match groups.iter().find(|(sid, _)| sid == ADMINISTRATORS_SID) {
        None => Administrators::Absent,
        Some((_, attributes)) if attributes & SE_GROUP_USE_FOR_DENY_ONLY != 0 => Administrators::DenyOnly,
        Some((_, attributes)) if attributes & SE_GROUP_ENABLED != 0 => Administrators::Enabled,
        Some(_) => Administrators::Disabled,
    }
}

/// Whose the default owner `owner` is, for the account `user`.
pub fn owner_kind(owner: &str, user: &str) -> Owner {
    if owner == user {
        Owner::Account
    } else if owner == ADMINISTRATORS_SID {
        Owner::Administrators
    } else {
        Owner::Other
    }
}

/// The facts of a token from the six buffers `GetTokenInformation` gave (`TokenUser`,
/// `TokenGroups`, `TokenOwner`, `TokenIntegrityLevel`, `TokenElevation`, `TokenElevationType`).
///
/// # Errors
///
/// What cannot be read, as a sentence.
pub fn facts_from_buffers(
    user: &[u8],
    groups: &[u8],
    owner: &[u8],
    label: &[u8],
    elevation: &[u8],
    elevation_type: &[u8],
) -> Result<TokenFacts, String> {
    let user = first_sid(user).ok_or("the account of the token cannot be read")?;
    let groups = groups_of(groups).ok_or("the groups of the token cannot be read")?;
    let owner = first_sid(owner).ok_or("the default owner of the token cannot be read")?;
    Ok(TokenFacts {
        integrity: integrity_of(label).ok_or("the integrity level of the token cannot be read")?,
        administrators: administrators_in(&groups),
        owner: owner_kind(&owner, &user),
        elevated: elevated_of(elevation).ok_or("the elevation of the token cannot be read")?,
        elevation_type: ElevationType::from_number(
            u32_at(elevation_type, 0).ok_or("the elevation type of the token cannot be read")?,
        ),
    })
}

// ---- what is handed to the child

/// The environment block of a process: `NAME=value` strings, each ended by a zero, in the order
/// of the names without regard to case, and one more zero (what `CreateProcess` wants with
/// `CREATE_UNICODE_ENVIRONMENT`).
///
/// # Errors
///
/// A name that is empty or has an `=` or a zero in it, and a value that has a zero in it.
pub fn environment_block(env: &BTreeMap<String, String>) -> Result<Vec<u16>, String> {
    let mut entries: Vec<(String, &String, &String)> = Vec::new();
    for (name, value) in env {
        if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
            return Err(format!("the variable `{name}` cannot be in an environment block"));
        }
        entries.push((name.to_uppercase(), name, value));
    }
    entries.sort();
    let mut block: Vec<u16> = Vec::new();
    for (_, name, value) in entries {
        block.extend(format!("{name}={value}").encode_utf16());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

/// The command line of a program and its arguments, quoted the way the C runtime of Windows reads
/// it back (the program always in quotes).
pub fn command_line(program: &str, args: &[String]) -> String {
    let mut line = format!("\"{program}\"");
    for arg in args {
        line.push(' ');
        line.push_str(&quoted(arg));
    }
    line
}

fn quoted(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\x0b', '"']) {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for character in arg.chars() {
        match character {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            other => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(other);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

/// The arguments with which a test binary runs one ignored test of its own, alone, with its output
/// going straight out.
pub fn child_test_args(test: &str) -> Vec<String> {
    ["--ignored", "--exact", test, "--nocapture", "--test-threads=1"]
        .iter()
        .map(|arg| (*arg).to_string())
        .collect()
}

/// What a child that ran said and did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub exit_code: u32,
    /// The process id the child had (it may be gone).
    pub process_id: u32,
    /// Which token the child ran with.
    pub token: TokenKind,
    /// Why the LUA token was given up for the plain restricted one, when it was.
    pub lua_fallback: Option<String>,
    pub stdout: String,
    pub stderr: String,
}

impl Report {
    /// The exit code in both forms, so that a status of Windows (`0xC0000142`: the program could not
    /// start) is recognized.
    pub fn exit_text(&self) -> String {
        format!("{} (0x{:08X})", self.exit_code, self.exit_code)
    }

    /// The exit code and the two outputs in one text, for an error message.
    pub fn both(&self) -> String {
        format!(
            "exit code {}\nstdout:\n{}\nstderr:\n{}",
            self.exit_text(),
            self.stdout.trim_end(),
            self.stderr.trim_end()
        )
    }
}

/// What a child test said about its own token, and the rest of what it printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildTest {
    pub report: Report,
    pub facts: TokenFacts,
}

impl ChildTest {
    /// The line of a test whose rig was built by this child ([`built_line`]).
    pub fn built_line(&self) -> String {
        built_line(&self.facts, self.report.token)
    }

    /// What there is to say, besides the line, of the token the child had: why the LUA token was given up, if it was.
    pub fn token_note(&self) -> Option<String> {
        self.report
            .lua_fallback
            .as_ref()
            .map(|why| format!("the LUA token could not be used, the plain restricted one was: {why}"))
    }
}

/// The `KEY=value` words of an output, each as the text after `KEY=` on the first line that starts
/// with it.
pub fn word_of<'a>(output: &'a str, key: &str) -> Option<&'a str> {
    let start = format!("{key}=");
    output.lines().find_map(|line| line.trim().strip_prefix(start.as_str()))
}

/// The output of a child, each line marked, for a test's own output (no line of it starts with
/// `RIG=`: the lines that the Windows job collects are the test's own and are one per test).
pub fn indented(output: &str) -> String {
    output.lines().map(|line| format!("    child| {line}")).collect::<Vec<_>>().join("\n")
}

// ---- how the child is created

/// The flags of the creation of the child, as the table of what each one is: the block of environment is
/// in UTF-16, the startup information is the extended one (it holds the list of handles), and the child
/// has no console window. The Windows part makes its flags from the windows-sys constants and a
/// compile-time check ties them to this table.
pub const CREATION_FLAGS: [(&str, u32); 3] = [
    ("EXTENDED_STARTUPINFO_PRESENT", 0x0008_0000),
    ("CREATE_UNICODE_ENVIRONMENT", 0x0000_0400),
    ("CREATE_NO_WINDOW", 0x0800_0000),
];

/// The flags of [`CREATION_FLAGS`] together.
pub const fn creation_flags() -> u32 {
    let mut all = 0;
    let mut at = 0;
    while at < CREATION_FLAGS.len() {
        all |= CREATION_FLAGS[at].1;
        at += 1;
    }
    all
}

/// The flags a start may add to the base ones: the child is created suspended (to be put in a job before it
/// runs a single instruction) and may lead a new process group (to be sent a console break alone).
pub const EXTRA_CREATION_FLAGS: [(&str, u32); 2] =
    [("CREATE_SUSPENDED", 0x0000_0004), ("CREATE_NEW_PROCESS_GROUP", 0x0000_0200)];

/// What is said of how a child was created when it could not start, so that a failure in the service
/// session of a runner can be told from one in the token: the flags (the number and the names, made from
/// [`CREATION_FLAGS`]) and the desktop (the startup information names none, so the child gets this
/// process's).
pub fn creation_note() -> String {
    let names: Vec<&str> = CREATION_FLAGS.iter().map(|(name, _)| *name).collect();
    format!(
        "creation flags 0x{:08X} ({}), startup information with lpDesktop null (the child gets the desktop of this process)",
        creation_flags(),
        names.join(" | ")
    )
}

/// [`creation_note`] with the extra flags a start added.
pub fn creation_note_with(extra: u32) -> String {
    let names: Vec<&str> =
        EXTRA_CREATION_FLAGS.iter().filter(|(_, flag)| extra & flag != 0).map(|(name, _)| *name).collect();
    if names.is_empty() {
        return creation_note();
    }
    format!("{}; and the flags 0x{extra:08X} ({})", creation_note(), names.join(" | "))
}

// ---- ending a process only through a handle that is held

/// 100-nanosecond steps from 1601-01-01 to 1970-01-01.
const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

/// A time as Windows counts it in a `FILETIME` (100-nanosecond steps since 1601-01-01); a time before 1601
/// is 0.
pub fn filetime_of(time: SystemTime) -> u64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => {
            FILETIME_UNIX_EPOCH.saturating_add(u64::try_from(after.as_nanos() / 100).unwrap_or(u64::MAX))
        }
        Err(before) => FILETIME_UNIX_EPOCH
            .saturating_sub(u64::try_from(before.duration().as_nanos() / 100).unwrap_or(u64::MAX)),
    }
}

/// How far before the moment a start was begun a process may have been created and still be what that
/// start made (the clocks of a `FILETIME` and of the standard library are the same, but one is read after
/// the other).
pub const START_SLACK: Duration = Duration::from_secs(2);

/// The earliest creation time (a `FILETIME`) a process may have to be the one a start begun at `begun` made.
pub fn creation_floor(begun: SystemTime) -> u64 {
    filetime_of(begun).saturating_sub(u64::try_from(START_SLACK.as_nanos() / 100).unwrap_or(0))
}

/// The same place for two paths of files, on a file system that does not tell upper from lower case and
/// where both slashes are one.
fn same_file(a: &Path, b: &Path) -> bool {
    let text = |path: &Path| path.display().to_string().replace('/', "\\").trim().to_ascii_lowercase();
    text(a) == text(b)
}

/// Whether a process that is held by an open handle is the program it is expected to be: its image is
/// `expected_image` (as the handle says it, `found_image`) and it was created at or after `floor` (`created`,
/// as the handle says it). `held` is whether a handle to that very process could be opened at all: without
/// one nothing is known of it, and nothing is ended by its number.
///
/// # Errors
///
/// Why not, as a sentence for the failure text of the space.
pub fn confirm_process(
    held: bool,
    expected_image: &Path,
    found_image: Option<&Path>,
    floor: u64,
    created: Option<u64>,
) -> Result<(), String> {
    if !held {
        return Err(
            "no handle to the process could be opened, and nothing is ended by its number alone".to_string()
        );
    }
    let Some(image) = found_image else {
        return Err("the image of the process could not be read".to_string());
    };
    if !same_file(image, expected_image) {
        return Err(format!(
            "the process runs {}, not the program {}",
            image.display(),
            expected_image.display()
        ));
    }
    let Some(created) = created else {
        return Err("the creation time of the process could not be read".to_string());
    };
    if created < floor {
        return Err(format!(
            "the process is older than the start that was made, so it is not the one that was started (created at {created}, the earliest allowed {floor}, as FILETIMEs)"
        ));
    }
    Ok(())
}

/// Whether the process that a test space holds may be taken for **its** engine and ended: the kernel says it
/// is the one that serves the space's own pipe (`served_its_pipe`: `Some(true)` when the process id was asked
/// of that pipe with `GetNamedPipeServerProcessId`, `Some(false)` when it was asked and is another, `None`
/// when it was not asked: an id that the engine only said of itself is information, not identity), and,
/// as a second check, [`confirm_process`] holds (the image is the engine program, the process is not older
/// than the start).
///
/// # Errors
///
/// Why not, as a sentence for the failure text of the space.
pub fn confirm_engine_process(
    served_its_pipe: Option<bool>,
    held: bool,
    expected_image: &Path,
    found_image: Option<&Path>,
    floor: u64,
    created: Option<u64>,
) -> Result<(), String> {
    match served_its_pipe {
        None => return Err("the process that serves the pipe of this space was not asked for".to_string()),
        Some(false) => return Err("the process does not serve the pipe of this space".to_string()),
        Some(true) => {}
    }
    confirm_process(held, expected_image, found_image, floor, created)
}

// ---- the integrity label of an object, and the lines the service phase waits for

/// The integrity level of the mandatory label that a self-relative security descriptor holds (the one
/// `GetKernelObjectSecurity` gives when `LABEL_SECURITY_INFORMATION` was asked), or `None` when it holds none.
/// A label is an ACE of type 0x11 in the system access list; an object made with a descriptor that names no
/// system access list has none.
///
/// # Errors
///
/// What is cut short or does not read as a descriptor.
pub fn label_of(descriptor: &[u8]) -> Result<Option<Integrity>, String> {
    if descriptor.len() < 20 || descriptor[0] != 1 {
        return Err("the security descriptor is too short or of another revision".to_string());
    }
    let sacl = u32_at(descriptor, 12).ok_or("the descriptor has no offset of a system access list")? as usize;
    if sacl == 0 {
        return Ok(None);
    }
    let list = descriptor.get(sacl..).ok_or("the system access list is outside the descriptor")?;
    let size = usize::from(u16::from_le_bytes([
        *list.get(2).ok_or("the list is cut short")?,
        *list.get(3).ok_or("the list is cut short")?,
    ]));
    let count = usize::from(u16::from_le_bytes([
        *list.get(4).ok_or("the list is cut short")?,
        *list.get(5).ok_or("the list is cut short")?,
    ]));
    let list = list.get(..size).ok_or("the system access list is longer than the descriptor")?;
    let mut at = 8;
    for _ in 0..count {
        let header = list.get(at..at + 8).ok_or("an entry of the list is cut short")?;
        let kind = header[0];
        let length = usize::from(u16::from_le_bytes([header[2], header[3]]));
        if length < 8 {
            return Err("an entry of the list says it is shorter than its header".to_string());
        }
        if kind == 0x11 {
            let sid = list.get(at + 8..at + length).ok_or("the label entry is cut short")?;
            let text = sid_string(sid).ok_or("the label entry holds no SID")?;
            let rid = text
                .strip_prefix("S-1-16-")
                .and_then(|rest| rest.parse().ok())
                .ok_or("the label is not an integrity label")?;
            return Ok(Some(Integrity::from_rid(rid)));
        }
        at += length;
    }
    Ok(None)
}

/// The start of the line of the test that shows a rig child and its descendants are held by a job.
pub const JOB_PREFIX: &str = "JOB=";
pub const GRANDCHILD_PREFIX: &str = "GRANDCHILD=";
pub const PIPE_AT_MEDIUM_PREFIX: &str = "PIPE-AT-MEDIUM=";
pub const ENGINE_AT_MEDIUM_PREFIX: &str = "ENGINE-AT-MEDIUM=";
pub const SHUTDOWN_PREFIX: &str = "SHUTDOWN=";
/// What a stand-in service exits with when its handler for the console break ran (and what it exits with when
/// it was never sent one: [`STAND_IN_LATE`]).
pub const STAND_IN_EXIT: u32 = 77;
pub const STAND_IN_LATE: u32 = 78;

/// `JOB=held`.
pub const JOB_HELD: &str = "JOB=held";

/// `JOB=unknown <step>: <reason>`: what was not shown, and where it stopped.
pub fn job_unknown(error: &RigError) -> String {
    format!("{JOB_PREFIX}unknown {error}")
}

/// Whether the facts a grandchild reports are those of the child that started it: the integrity level, the
/// Administrators state, the default owner and the elevation flag (the kind of elevation too, which is a
/// part of the same token).
pub fn same_token(child: &TokenFacts, grandchild: &TokenFacts) -> bool {
    child == grandchild
}

/// `GRANDCHILD=same-token`, or `GRANDCHILD=differs <the facts of both>`.
pub fn grandchild_line(child: &TokenFacts, grandchild: &TokenFacts) -> String {
    if same_token(child, grandchild) {
        format!("{GRANDCHILD_PREFIX}same-token")
    } else {
        format!("{GRANDCHILD_PREFIX}differs child: {}; grandchild: {}", child.line(), grandchild.line())
    }
}

/// `GRANDCHILD=unknown <step>: <reason>`: the child or its grandchild could not be made to say its token.
pub fn grandchild_unknown(error: &RigError) -> String {
    format!("{GRANDCHILD_PREFIX}unknown {error}")
}

/// `PIPE-AT-MEDIUM=owner-me no-label` when the pipe a Medium child made is owned by the account, its list is
/// exactly SYSTEM and the account and protected, and it has no integrity label; `owner-me label-medium` when it is
/// the same and Windows gave the pipe an explicit Medium label (which does not stop a Medium client: the same
/// condition is met, said in its own words); else what was read instead (`differs`: a High label, another owner,
/// a list that is wider or not protected).
pub fn pipe_line(owner: &str, list_exact_and_protected: bool, label: Option<Integrity>) -> String {
    if owner == "me" && list_exact_and_protected {
        match label {
            None => return format!("{PIPE_AT_MEDIUM_PREFIX}owner-me no-label"),
            Some(Integrity::Medium) => return format!("{PIPE_AT_MEDIUM_PREFIX}owner-me label-medium"),
            Some(_) => {}
        }
    }
    let label = label.map_or_else(|| "none".to_string(), Integrity::word);
    format!(
        "{PIPE_AT_MEDIUM_PREFIX}differs owner={owner} list={} label={label}",
        if list_exact_and_protected { "exact" } else { "not-exact-or-not-protected" }
    )
}

/// `PIPE-AT-MEDIUM=unknown <reason>`: the pipe could not be made, read, or opened by the second process.
pub fn pipe_unknown(reason: &str) -> String {
    format!("{PIPE_AT_MEDIUM_PREFIX}unknown {}", one_line(reason))
}

/// `ENGINE-AT-MEDIUM=reachable-from-the-job`.
pub const ENGINE_REACHABLE: &str = "ENGINE-AT-MEDIUM=reachable-from-the-job";

/// `ENGINE-AT-MEDIUM=unknown <reason>`.
pub fn engine_unknown(reason: &str) -> String {
    format!("{ENGINE_AT_MEDIUM_PREFIX}unknown {}", one_line(reason))
}

/// `SHUTDOWN=seen`.
pub const SHUTDOWN_SEEN: &str = "SHUTDOWN=seen";

/// `SHUTDOWN=unknown <step>: <reason>`.
pub fn shutdown_unknown(error: &RigError) -> String {
    format!("{SHUTDOWN_PREFIX}unknown {error}")
}

/// What the sender of the console break said it did: whether its own report file says `BREAK=sent` and it
/// ended well, and the words that tell what it said (or that it said nothing). The stand-in is judged first
/// ([`shutdown_line`]); this is only a note after the value, and a part of the reason when the stand-in did
/// not show the break.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SenderSaid {
    pub sent: bool,
    pub note: String,
}

impl SenderSaid {
    /// From what the sender left: its exit code (`None` when it ended without one), the report file it was
    /// given (empty when it was never written), and its standard output and error.
    pub fn from_output(code: Option<i32>, report: &str, stdout: &str, stderr: &str) -> SenderSaid {
        let sent = code == Some(0) && report.lines().any(|line| line.trim() == "BREAK=sent");
        let note = if sent {
            "the sender reported BREAK=sent".to_string()
        } else {
            format!(
                "the sender did not report BREAK=sent: it ended with {code:?}; its report file said: {}; its standard output: {}; its standard error: {}",
                report.trim(),
                stdout.trim(),
                stderr.trim()
            )
        };
        SenderSaid { sent, note }
    }

    /// The sender could not be run.
    pub fn did_not_run(reason: &str) -> SenderSaid {
        SenderSaid { sent: false, note: format!("the sender did not run: {reason}") }
    }
}

/// The line of the test of the stand-in service. The stand-in is judged FIRST, by what it did itself: it
/// ended with its own code [`STAND_IN_EXIT`] and printed `STAND-IN=break-seen`, which only its handler for the
/// console break does, and nothing but the sender sends a break; so that is `SHUTDOWN=seen` whatever the
/// sender's report says (what it said, or that it said nothing, follows as a note in brackets, so the log still
/// shows it). Anything else is `unknown <step>: <reason>`, and the sender's report is a part of the reason.
/// `ended` is what waiting for the stand-in gave: its exit code, nothing when it did not end in time, or the
/// error of the wait.
pub fn shutdown_line(
    ended: &Result<Option<u32>, RigError>,
    stand_in_said: &str,
    sender: &SenderSaid,
) -> String {
    match ended {
        Ok(Some(code)) if *code == STAND_IN_EXIT && stand_in_said.contains("STAND-IN=break-seen") => {
            format!("{SHUTDOWN_SEEN} ({})", one_line(&sender.note))
        }
        Ok(Some(code)) => shutdown_unknown(&RigError::new(
            step::EXIT_CODE,
            format!(
                "the stand-in ended with {code}, not by its handler ({STAND_IN_EXIT}) with its marker; it said: {}; {}",
                stand_in_said.trim(),
                sender.note
            ),
        )),
        Ok(None) => shutdown_unknown(&RigError::new(
            step::WAIT,
            format!("the stand-in did not end within 15 s of the break; {}", sender.note),
        )),
        Err(error) => {
            shutdown_unknown(&RigError::new(error.step, format!("{}; {}", error.reason, sender.note)))
        }
    }
}

/// The process numbers of a `JOBOBJECT_BASIC_PROCESS_ID_LIST` as the system wrote it into `bytes`: two `u32` counts
/// (the processes the job holds, then how many of them the list names) up to `header` bytes, and from there the
/// numbers, each as wide as a pointer. A list that names fewer processes than the job holds, or more than `room`
/// (the room that was given for them), is an error to say, never a cut list: the caller must not believe that it
/// saw the whole job. (Pure; the call that fills the bytes is in `lowered`, on Windows.)
///
/// # Errors
///
/// The counts do not agree, or the bytes are too short for what they say.
pub fn job_list_from(bytes: &[u8], header: usize, room: usize) -> Result<Vec<u32>, RigError> {
    let count = |at: usize| {
        bytes.get(at..at + 4).map(|word| u32::from_ne_bytes([word[0], word[1], word[2], word[3]]) as usize)
    };
    let (Some(assigned), Some(listed)) = (count(0), count(4)) else {
        return Err(RigError::new(step::JOB, "the process list of the job is shorter than its two counts"));
    };
    if listed < assigned || listed > room {
        return Err(RigError::new(
            step::JOB,
            format!("the job holds {assigned} processes and the list names {listed} of them"),
        ));
    }
    let width = std::mem::size_of::<usize>();
    (0..listed)
        .map(|at| {
            let start = header + at * width;
            let word = bytes.get(start..start + width).ok_or_else(|| {
                RigError::new(step::JOB, format!("the process list of the job ends before its entry {at}"))
            })?;
            let mut number = [0u8; std::mem::size_of::<usize>()];
            number.copy_from_slice(word);
            Ok(u32::try_from(usize::from_ne_bytes(number)).unwrap_or(u32::MAX))
        })
        .collect()
}

/// Count the rows of `bytes` (a table of the listeners of the computer as the system gives it: a `u32` count and then
/// rows of `stride` bytes that start at `first`) whose owner-process field, at `owner_at` inside a row, is `pid`.
/// A table that says more rows than it holds is cut at its end, not read past it. (Pure: the calls that fill the
/// bytes are in `system_facts`, on Windows.)
pub fn table_rows_of(bytes: &[u8], first: usize, stride: usize, owner_at: usize, pid: u32) -> usize {
    let count =
        bytes.get(..4).map_or(0, |head| u32::from_ne_bytes([head[0], head[1], head[2], head[3]]) as usize);
    (0..count)
        .filter(|row| {
            let at = first + row * stride + owner_at;
            bytes
                .get(at..at + 4)
                .is_some_and(|field| u32::from_ne_bytes([field[0], field[1], field[2], field[3]]) == pid)
        })
        .count()
}

/// The IPv4 address and port of each row of such a table whose owner is `pid`: the address is the four bytes at
/// `address_at` inside a row, the port the first two bytes at `port_at`, both in the order of the network, as
/// Windows keeps them. A row that is cut off by the end of the bytes is left out.
#[must_use]
pub fn table_ipv4_of(
    bytes: &[u8],
    first: usize,
    stride: usize,
    owner_at: usize,
    address_at: usize,
    port_at: usize,
    pid: u32,
) -> Vec<std::net::SocketAddrV4> {
    let four = |at: usize| bytes.get(at..at + 4).map(|field| [field[0], field[1], field[2], field[3]]);
    let count = four(0).map_or(0, |head| u32::from_ne_bytes(head) as usize);
    (0..count.min(bytes.len()))
        .filter_map(|row| {
            let at = first + row * stride;
            (u32::from_ne_bytes(four(at + owner_at)?) == pid).then_some(())?;
            let port = four(at + port_at)?;
            Some(std::net::SocketAddrV4::new(
                four(at + address_at)?.into(),
                u16::from_be_bytes([port[0], port[1]]),
            ))
        })
        .collect()
}

/// A text on one line, cut at [`REASON_LIMIT`].
fn one_line(text: &str) -> String {
    let single: String = text
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    if single.chars().count() > REASON_LIMIT {
        let cut: String = single.chars().take(REASON_LIMIT).collect();
        format!("{cut} [...]")
    } else {
        single
    }
}

// ---- one spawn at a time

static SPAWNING: Mutex<()> = Mutex::new(());

/// The lock that every start of a process by this test kit is made under: the rig makes three
/// handles inheritable for a moment, and a process started by another thread of the same test
/// program in that moment (the space's own `hc` runs) would inherit them too. The rig holds it from
/// the first handle that is made inheritable until the last one is closed in this process, and the
/// space holds it around its own spawns (not around the wait for them to end).
pub fn spawn_lock() -> MutexGuard<'static, ()> {
    SPAWNING.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---- a child that does nothing without its parent

/// Set in the environment of a child by the rig: the name of the one test it was started for.
pub const ENV_CHILD: &str = "TNW_RIG_CHILD";
/// Set by a test for the stand-in of the engine program (`tnw-rig-helper server start`): the file that the
/// stand-in writes the NAMES of its environment variables into (never a value).
pub const ENV_NAMES_FILE: &str = "TNW_RIG_ENV_NAMES_FILE";
/// Set by the rig: the folder of the rig inside the scratch folder of the test (`<scratch>/rig`).
pub const ENV_SCRATCH: &str = "TNW_RIG_SCRATCH";
/// Set by the rig: the folder that the scratch folder is in (the temporary folder the parent saw).
pub const ENV_BASE: &str = "TNW_RIG_BASE";
/// The file the rig writes in its folder before it starts a child: it holds the name of the test the
/// child is for. A person's folders have none.
pub const MARKER_FILE: &str = ".rig-child";
/// The start of the name of a scratch folder of the test kit.
pub const SCRATCH_PREFIX: &str = "tnw-";
const RIG_FOLDER: &str = "rig";

/// The environment of a child test: `env` and the three words that say whose child it is.
pub fn child_env(
    env: &BTreeMap<String, String>,
    test: &str,
    rig_folder: &Path,
    base: &Path,
) -> BTreeMap<String, String> {
    let mut all = env.clone();
    all.insert(ENV_CHILD.to_string(), test.to_string());
    all.insert(ENV_SCRATCH.to_string(), rig_folder.display().to_string());
    all.insert(ENV_BASE.to_string(), base.display().to_string());
    all
}

/// What a child that has been checked may use: the scratch folder of its parent, and the folders
/// its parent handed it, each inside that scratch folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildScope {
    /// The scratch folder (`<temporary folder>/tnw-<id>`).
    pub root: PathBuf,
    /// The folders asked for, by the name of the variable that held them.
    pub folders: BTreeMap<String, PathBuf>,
}

impl ChildScope {
    /// The engine session that belongs to this scratch folder (`tw<id>` for `tnw-<id>`): the only
    /// one a child may greet.
    pub fn session(&self) -> Option<String> {
        let name = self.root.file_name()?.to_str()?;
        Some(format!("tw{}", name.strip_prefix(SCRATCH_PREFIX)?))
    }

    /// The folder handed in variable `name`.
    pub fn folder(&self, name: &str) -> Option<&Path> {
        self.folders.get(name).map(PathBuf::as_path)
    }
}

/// Whether `path` is without `..` in it and inside `root` (which is absolute, so a path inside it is).
fn inside(root: &Path, path: &Path) -> bool {
    !path.components().any(|part| matches!(part, Component::ParentDir | Component::CurDir))
        && path.starts_with(root)
}

/// Whether two paths are the same place, on a file system that does not tell upper from lower case.
fn same_place(a: &Path, b: &Path) -> bool {
    let text = |path: &Path| {
        path.display().to_string().replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase()
    };
    text(a) == text(b)
}

/// Whether a child test may run, and what it may use: a pure decision over the variables of the
/// process (`var`), its own temporary folder (`own_temp`), the file the rig leaves in its folder
/// (`marker`: what the file at that path holds) and the names of the variables that hand it folders
/// (`folder_vars`). All of it must hold, so that a child test run by hand, or by anybody but the
/// rig of a test in this very scratch folder, does nothing:
///
/// - the variable [`ENV_CHILD`] names this test;
/// - [`ENV_SCRATCH`] is an absolute path without `..` named `rig`, in a folder whose name starts with
///   `tnw-`, and that folder is directly inside the folder [`ENV_BASE`] names;
/// - the process's own temporary folder is inside that scratch folder (the rig gives each child one);
/// - the file [`MARKER_FILE`] in the rig folder holds the name of this test;
/// - every variable of `folder_vars` is present and is a path inside the scratch folder.
///
/// Nothing is looked for in any default folder of a person, and a variable a person may have set
/// for tenawa itself (`TENAWA_*`, `HC_*`, `XDG_*`) is not read.
///
/// # Errors
///
/// The first thing that does not hold, as a sentence.
pub fn check_child(
    test: &str,
    var: &dyn Fn(&str) -> Option<String>,
    own_temp: &Path,
    marker: &dyn Fn(&Path) -> Option<String>,
    folder_vars: &[&str],
) -> Result<ChildScope, String> {
    let needed =
        |name: &str| var(name).filter(|value| !value.is_empty()).ok_or_else(|| format!("{name} is not set"));
    if needed(ENV_CHILD)? != test {
        return Err(format!("{ENV_CHILD} does not name this test (`{test}`)"));
    }
    let rig = PathBuf::from(needed(ENV_SCRATCH)?);
    let base = PathBuf::from(needed(ENV_BASE)?);
    // The rig folder is absolute. (That the base is, follows from the scratch folder being directly inside
    // it, and that no `..` is in the rig folder follows from the process's own temporary folder, which has
    // none, having to be inside the scratch folder: a check of each would only repeat those.) The checks are
    // on the text of the paths: a link planted inside the scratch folder would be followed.
    if !rig.is_absolute() {
        return Err(format!("{ENV_SCRATCH} must be an absolute path"));
    }
    if rig.file_name().and_then(|name| name.to_str()) != Some(RIG_FOLDER) {
        return Err(format!("{ENV_SCRATCH} is not a folder named `{RIG_FOLDER}`"));
    }
    let root = rig.parent().ok_or("the rig folder has no scratch folder above it")?.to_path_buf();
    let root_name = root.file_name().and_then(|name| name.to_str()).unwrap_or_default();
    if !root_name.starts_with(SCRATCH_PREFIX) || root_name.len() <= SCRATCH_PREFIX.len() {
        return Err(format!(
            "the folder above the rig folder is not a scratch folder of the test kit (`{SCRATCH_PREFIX}<id>`)"
        ));
    }
    if !root.parent().is_some_and(|parent| same_place(parent, &base)) {
        return Err(format!("the scratch folder is not directly inside {ENV_BASE}"));
    }
    if !inside(&root, own_temp) {
        return Err("the temporary folder of this process is not inside the scratch folder".to_string());
    }
    // The file holds the name of each test the rig started a child for (one a line): the child it started and,
    // where that child starts others of its own, theirs.
    if !marker(&rig.join(MARKER_FILE)).is_some_and(|text| text.lines().any(|line| line.trim() == test)) {
        return Err(format!("the rig left no `{MARKER_FILE}` for this test in its folder"));
    }
    let mut folders = BTreeMap::new();
    for name in folder_vars {
        let path = PathBuf::from(needed(name)?);
        if !inside(&root, &path) {
            return Err(format!("{name} is not a path inside the scratch folder"));
        }
        folders.insert((*name).to_string(), path);
    }
    Ok(ChildScope { root, folders })
}

/// [`check_child`] over this process: its environment, its temporary folder and the files on disk.
///
/// # Errors
///
/// What does not hold; the test says it and fails (the house way for an ignored test that is
/// refused: the real-agent tests do the same).
pub fn require_parent(test: &str, folder_vars: &[&str]) -> Result<ChildScope, String> {
    check_child(
        test,
        &|name| std::env::var(name).ok(),
        &std::env::temp_dir(),
        &|path| std::fs::read_to_string(path).ok(),
        folder_vars,
    )
}

/// What the rig writes before it starts a child for `test` (see [`MARKER_FILE`]).
///
/// # Errors
///
/// When the file cannot be written.
pub fn write_marker(rig_folder: &Path, test: &str) -> std::io::Result<()> {
    write_markers(rig_folder, &[test])
}

/// What the rig writes before it starts a child for the first of `tests` and lets that child start the others
/// (each name a line of [`MARKER_FILE`]): only these tests may run as children in this scratch folder.
///
/// # Errors
///
/// When the file cannot be written.
pub fn write_markers(rig_folder: &Path, tests: &[&str]) -> std::io::Result<()> {
    std::fs::create_dir_all(rig_folder)?;
    std::fs::write(rig_folder.join(MARKER_FILE), tests.join("\n"))
}

/// The command that starts the child test `test` of this test program as a child of the child that calls it
/// (a grandchild of the rig: it inherits the token and the job of its parent and takes the environment of its
/// parent, with the one word that names it changed). The rig must have written the name of `test` among the
/// markers (`write_markers`) for the child test to run.
pub fn grandchild_command(program: &Path, test: &str) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    command.args(child_test_args(test)).env(ENV_CHILD, test);
    command
}

/// The path that stands for the pipe `herdr-core-<anything>-<session>.sock` of an engine (the name is
/// not computed: see `tenawa_engine::pipe_trust`).
pub fn engine_socket_pattern(session: &str) -> String {
    format!(r"\\.\pipe\herdr-core-*-{session}.sock")
}

/// The number after `marker` in `text` (`"pid": 4242`), if there is one: what the engine says of its
/// process in its answer to `server start`.
pub fn number_after(text: &str, marker: &str) -> Option<u32> {
    let rest = &text[text.find(marker)? + marker.len()..];
    let digits: String =
        rest.chars().skip_while(|c| c.is_whitespace()).take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// The names of the environment variables of a process as the stand-in of the engine program writes them
/// into its file: one name on each line, sorted, each once. Only names: a value never goes through here.
pub fn environment_names<I: IntoIterator<Item = String>>(names: I) -> String {
    let mut names: Vec<String> = names.into_iter().collect();
    names.sort();
    names.dedup();
    let mut text = names.join("\n");
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ordinary() -> TokenFacts {
        TokenFacts {
            integrity: Integrity::Medium,
            administrators: Administrators::DenyOnly,
            owner: Owner::Account,
            elevated: false,
            elevation_type: ElevationType::Limited,
        }
    }

    #[test]
    fn the_stand_in_of_the_engine_program_writes_names_sorted_and_once() {
        let names = ["TNW_B", "PATH", "TNW_A", "PATH"].map(str::to_string);
        assert_eq!(environment_names(names), "PATH\nTNW_A\nTNW_B\n");
        assert_eq!(environment_names(Vec::new()), "\n");
    }

    #[test]
    fn the_lines_of_a_rig_are_exactly_these() {
        assert_eq!(BUILT_PREFIX, "RIG=built");
        // What Windows says of the token is reported on the line, whatever it says.
        let facts = TokenFacts { elevated: true, elevation_type: ElevationType::Full, ..ordinary() };
        assert_eq!(built_line(&facts, TokenKind::Lua), "RIG=built elevation=true type=Full token=lua");
        assert_eq!(
            built_line(&ordinary(), TokenKind::Restricted),
            "RIG=built elevation=false type=Limited token=restricted"
        );
        let error = RigError::new(step::CREATE_PROCESS, "it failed\nwith two lines\r\n");
        assert_eq!(unknown_line(&error), "RIG=unknown create-process: it failed | with two lines");
        let long = RigError::new(step::WAIT, "x".repeat(REASON_LIMIT + 50));
        let line = unknown_line(&long);
        assert!(line.starts_with("RIG=unknown wait: xxx") && line.ends_with("[...]"), "{line}");
        assert!(!line.contains('\n'));
    }

    #[test]
    fn an_os_error_names_the_step_what_failed_and_the_code() {
        let error = RigError::os(step::RESTRICT_TOKEN, "CreateRestrictedToken", 87);
        let text = error.to_string();
        assert!(
            text.starts_with("restrict-token: CreateRestrictedToken failed with the OS error code 87"),
            "{text}"
        );
    }

    #[test]
    fn the_facts_of_a_token_are_said_and_read_back() {
        let facts = ordinary();
        assert_eq!(
            facts.line(),
            "RIG-FACTS integrity=Medium administrators=deny-only owner=account elevated=false type=Limited"
        );
        assert_eq!(TokenFacts::parse(&facts.line()), Some(facts));
        for integrity in [Integrity::Low, Integrity::High, Integrity::System, Integrity::Other(7)] {
            let other = TokenFacts { integrity, ..facts };
            assert_eq!(TokenFacts::parse(&other.line()), Some(other));
        }
        assert_eq!(TokenFacts::parse("RIG-FACTS integrity=Medium"), None);
        // Without the type, as an older child said it, the line is not read.
        assert_eq!(
            TokenFacts::parse(
                "RIG-FACTS integrity=Medium administrators=deny-only owner=account elevated=false"
            ),
            None
        );
        for elevation_type in [ElevationType::Default, ElevationType::Full, ElevationType::Other(9)] {
            let other = TokenFacts { elevation_type, ..facts };
            assert_eq!(TokenFacts::parse(&other.line()), Some(other));
        }
        assert_eq!(TokenFacts::parse("something else"), None);
        assert_eq!(
            TokenFacts::parse(
                "RIG-FACTS integrity=Wide administrators=absent owner=account elevated=false type=Full"
            ),
            None
        );
    }

    #[test]
    fn a_child_is_the_ordinary_process_only_when_every_part_of_its_token_says_so() {
        let ok = ordinary();
        assert_eq!(ok.why_not_ordinary(), None);
        assert_eq!(TokenFacts { administrators: Administrators::Absent, ..ok }.why_not_ordinary(), None);
        assert_eq!(TokenFacts { administrators: Administrators::Disabled, ..ok }.why_not_ordinary(), None);
        let high = TokenFacts { integrity: Integrity::High, ..ok };
        assert!(high.why_not_ordinary().unwrap().contains("High, not Medium"));
        let enabled = TokenFacts { administrators: Administrators::Enabled, ..ok };
        assert!(enabled.why_not_ordinary().unwrap().contains("still enabled"));
        let owned = TokenFacts { owner: Owner::Administrators, ..ok };
        assert!(owned.why_not_ordinary().unwrap().contains("administrators, not the account"));
        let other = TokenFacts { owner: Owner::Other, ..ok };
        assert!(other.why_not_ordinary().is_some());
        // What Windows says of the elevation is reported, not asked: a restricted copy of an elevated token reads
        // elevated on the runner, and is the child the rig is meant to make all the same.
        assert_eq!(TokenFacts { elevated: true, ..ok }.why_not_ordinary(), None);
        assert_eq!(TokenFacts { elevation_type: ElevationType::Full, ..ok }.why_not_ordinary(), None);
        // Low is not Medium either: the rig is the ordinary process, not a weaker one.
        assert!(TokenFacts { integrity: Integrity::Low, ..ok }.why_not_ordinary().is_some());
    }

    #[test]
    fn what_a_child_says_is_judged_and_a_child_that_is_still_high_is_not_a_rig() {
        let said = format!("noise\n{}\nmore noise\n", ordinary().line());
        assert_eq!(judge_child(&said), Ok(ordinary()));
        // After what the test program of a child writes before its first word.
        let after_the_harness = format!("running 1 test\ntest rig_child_x ... {}\nok\n", ordinary().line());
        assert_eq!(judge_child(&after_the_harness), Ok(ordinary()));
        let high = TokenFacts { integrity: Integrity::High, ..ordinary() };
        let error = judge_child(&high.line()).unwrap_err();
        assert_eq!(error.step, "child-facts");
        assert!(error.reason.contains("High, not Medium"), "{error}");
        let enabled = TokenFacts { administrators: Administrators::Enabled, ..ordinary() };
        assert!(
            judge_child(&enabled.line())
                .unwrap_err()
                .reason
                .contains("Administrators group is still enabled")
        );
        assert_eq!(judge_child("nothing here").unwrap_err().step, "child-facts");
        assert!(judge_child("RIG-FACTS broken").unwrap_err().reason.contains("cannot be read"));
    }

    #[test]
    fn a_sid_is_written_and_read_back() {
        for text in
            [ADMINISTRATORS_SID, SYSTEM_SID, MEDIUM_LABEL_SID, "S-1-5-21-1-2-3-1001", "S-1-1-0", "S-1-300-1"]
        {
            let bytes = sid_bytes(text).unwrap();
            assert_eq!(sid_string(&bytes).as_deref(), Some(text));
        }
        assert_eq!(sid_bytes(MEDIUM_LABEL_SID).unwrap(), [1, 1, 0, 0, 0, 0, 0, 16, 0x00, 0x20, 0, 0]);
        assert_eq!(sid_bytes("not a sid"), None);
        assert_eq!(sid_bytes("S-2-5-18"), None);
        assert_eq!(sid_string(&[1, 3, 0, 0, 0, 0, 0, 5]), None);
        assert_eq!(sid_string(&[2, 0, 0, 0, 0, 0, 0, 5]), None);
    }

    /// A buffer as `GetTokenInformation` fills it for a structure that starts with a pointer: the
    /// pointer, then the SID it points at.
    fn with_sid(sid: &str) -> Vec<u8> {
        let word = std::mem::size_of::<usize>();
        let mut buffer = vec![0u8; word * 2];
        buffer.extend(sid_bytes(sid).unwrap());
        let target = buffer.as_ptr() as usize + word * 2;
        buffer[..word].copy_from_slice(&target.to_ne_bytes());
        buffer
    }

    /// A `TOKEN_GROUPS`: the count, the entries (pointer and attributes), then the SIDs.
    fn with_groups(groups: &[(&str, u32)]) -> Vec<u8> {
        let word = std::mem::size_of::<usize>();
        let table = word + groups.len() * 2 * word;
        let mut buffer = vec![0u8; table];
        buffer[..4].copy_from_slice(&u32::try_from(groups.len()).unwrap().to_le_bytes());
        let mut offsets = Vec::new();
        for (sid, _) in groups {
            offsets.push(buffer.len());
            buffer.extend(sid_bytes(sid).unwrap());
        }
        let base = buffer.as_ptr() as usize;
        for (index, (_, attributes)) in groups.iter().enumerate() {
            let at = word + index * 2 * word;
            buffer[at..at + word].copy_from_slice(&(base + offsets[index]).to_ne_bytes());
            buffer[at + word..at + word + 4].copy_from_slice(&attributes.to_le_bytes());
        }
        buffer
    }

    #[test]
    fn the_buffers_of_a_token_are_read() {
        let me = "S-1-5-21-1-2-3-1001";
        let user = with_sid(me);
        assert_eq!(first_sid(&user).as_deref(), Some(me));
        let groups =
            with_groups(&[("S-1-1-0", 7), (ADMINISTRATORS_SID, SE_GROUP_USE_FOR_DENY_ONLY), ("S-1-5-4", 7)]);
        let read = groups_of(&groups).unwrap();
        assert_eq!(read.len(), 3);
        assert_eq!(read[1], (ADMINISTRATORS_SID.to_string(), SE_GROUP_USE_FOR_DENY_ONLY));
        assert_eq!(administrators_in(&read), Administrators::DenyOnly);
        let label = with_sid(MEDIUM_LABEL_SID);
        assert_eq!(integrity_of(&label), Some(Integrity::Medium));
        let owner = with_sid(me);
        let facts =
            facts_from_buffers(&user, &groups, &owner, &label, &0u32.to_le_bytes(), &3u32.to_le_bytes())
                .unwrap();
        assert_eq!(facts, ordinary());
        // A buffer whose pointer points outside it is not read.
        let mut bad = user.clone();
        bad[..std::mem::size_of::<usize>()].copy_from_slice(&1usize.to_ne_bytes());
        assert_eq!(first_sid(&bad), None);
        assert!(facts_from_buffers(&bad, &groups, &owner, &label, &[0, 0, 0, 0], &[3, 0, 0, 0]).is_err());
        assert!(facts_from_buffers(&user, &groups, &owner, &label, &[0, 0, 0, 0], &[3]).is_err());
        assert_eq!(first_sid(&[1, 2, 3]), None);
    }

    #[test]
    fn the_administrators_group_is_enabled_deny_only_disabled_or_absent() {
        let group =
            |attributes| vec![("S-1-1-0".to_string(), 7), (ADMINISTRATORS_SID.to_string(), attributes)];
        assert_eq!(administrators_in(&group(7)), Administrators::Enabled);
        assert_eq!(administrators_in(&group(SE_GROUP_USE_FOR_DENY_ONLY)), Administrators::DenyOnly);
        assert_eq!(
            administrators_in(&group(SE_GROUP_USE_FOR_DENY_ONLY | SE_GROUP_ENABLED)),
            Administrators::DenyOnly
        );
        assert_eq!(administrators_in(&group(0)), Administrators::Disabled);
        assert_eq!(administrators_in(&[("S-1-1-0".to_string(), 7)]), Administrators::Absent);
        assert_eq!(administrators_in(&[]), Administrators::Absent);
    }

    #[test]
    fn the_default_owner_is_the_account_the_administrators_or_somebody_else() {
        assert_eq!(owner_kind("S-1-5-21-1", "S-1-5-21-1"), Owner::Account);
        assert_eq!(owner_kind(ADMINISTRATORS_SID, "S-1-5-21-1"), Owner::Administrators);
        assert_eq!(owner_kind(SYSTEM_SID, "S-1-5-21-1"), Owner::Other);
    }

    #[test]
    fn the_elevation_of_a_token_is_read() {
        assert_eq!(elevated_of(&1u32.to_le_bytes()), Some(true));
        assert_eq!(elevated_of(&0u32.to_le_bytes()), Some(false));
        assert_eq!(elevated_of(&[]), None);
    }

    #[test]
    fn the_environment_block_is_sorted_without_regard_to_case_and_ends_with_two_zeros() {
        let env = BTreeMap::from([
            ("b".to_string(), "2".to_string()),
            ("A".to_string(), "1".to_string()),
            ("SystemRoot".to_string(), "C:\\Windows".to_string()),
        ]);
        let block = environment_block(&env).unwrap();
        let text: String = block.iter().map(|unit| char::from_u32(u32::from(*unit)).unwrap()).collect();
        assert_eq!(text, "A=1\0b=2\0SystemRoot=C:\\Windows\0\0");
        assert_eq!(environment_block(&BTreeMap::new()).unwrap(), [0, 0]);
        let bad = BTreeMap::from([("A=B".to_string(), "x".to_string())]);
        assert!(environment_block(&bad).is_err());
        let nul = BTreeMap::from([("A".to_string(), "x\0y".to_string())]);
        assert!(environment_block(&nul).is_err());
        let empty = BTreeMap::from([(String::new(), "x".to_string())]);
        assert!(environment_block(&empty).is_err());
    }

    #[test]
    fn a_command_line_is_quoted_the_way_windows_reads_it_back() {
        let args = |list: &[&str]| list.iter().map(|arg| (*arg).to_string()).collect::<Vec<_>>();
        assert_eq!(
            command_line(r"C:\a b\t.exe", &args(&["--ignored", "x"])),
            r#""C:\a b\t.exe" --ignored x"#
        );
        assert_eq!(command_line("p", &args(&["a b", ""])), r#""p" "a b" """#);
        assert_eq!(command_line("p", &args(&[r#"say "hi""#])), r#""p" "say \"hi\"""#);
        assert_eq!(command_line("p", &args(&[r"C:\dir with space\"])), r#""p" "C:\dir with space\\""#);
        assert_eq!(command_line("p", &args(&[r"a\b"])), r#""p" a\b"#);
        // Backslashes that come before a quote are doubled, and the quote gets one more.
        assert_eq!(command_line("p", &args(&[r#"a\"b"#])), r#""p" "a\\\"b""#);
    }

    #[test]
    fn a_child_test_is_run_alone_and_ignored_ones_are_the_ones_that_are_asked_for() {
        assert_eq!(
            child_test_args("rig_child_x"),
            ["--ignored", "--exact", "rig_child_x", "--nocapture", "--test-threads=1"]
        );
    }

    // The fixtures are paths of the operating system the test runs on: an absolute base (`/tmp`, or `C:\Temp`),
    // and what is under it made with `join`, so that "absolute" means what it means there. (`/tmp/x` is not
    // an absolute path on Windows: it has no drive.)
    fn base() -> PathBuf {
        if cfg!(windows) { PathBuf::from(r"C:\Temp") } else { PathBuf::from("/tmp") }
    }

    /// The root of another place of the same system: where a person's own folders are.
    fn elsewhere(parts: &[&str]) -> String {
        let mut path = if cfg!(windows) { PathBuf::from(r"C:\Users") } else { PathBuf::from("/home") };
        path.extend(parts);
        path.display().to_string()
    }

    /// `parts` under the base.
    fn under(parts: &[&str]) -> String {
        let mut path = base();
        path.extend(parts);
        path.display().to_string()
    }

    fn vars(pairs: &[(&str, String)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> =
            pairs.iter().map(|(k, v)| ((*k).to_string(), v.clone())).collect();
        move |name| map.get(name).cloned()
    }

    /// The variables of a child that its parent started for `TEST` in `<base>/tnw-1a2b/rig`.
    const TEST: &str = "rig_child_x";
    fn good() -> Vec<(&'static str, String)> {
        vec![
            (ENV_CHILD, TEST.to_string()),
            (ENV_SCRATCH, under(&["tnw-1a2b", "rig"])),
            (ENV_BASE, base().display().to_string()),
            ("TNW_RIG_CONFIG", under(&["tnw-1a2b", "config"])),
            ("TNW_RIG_DATA", under(&["tnw-1a2b", "data"])),
        ]
    }
    fn set(pairs: &mut [(&'static str, String)], name: &str, value: String) {
        pairs.iter_mut().find(|(key, _)| *key == name).unwrap().1 = value;
    }
    fn marker_of(test: &'static str) -> impl Fn(&Path) -> Option<String> {
        let expected = base().join("tnw-1a2b").join("rig").join(MARKER_FILE);
        move |path| (path == expected).then(|| format!("{test}\n"))
    }
    /// A marker that names several tests, as the one of a child that starts children of its own.
    fn marker_of_several(tests: &'static [&'static str]) -> impl Fn(&Path) -> Option<String> {
        let expected = base().join("tnw-1a2b").join("rig").join(MARKER_FILE);
        move |path| (path == expected).then(|| tests.join("\n"))
    }
    fn check(
        pairs: &[(&str, String)],
        own_temp: &str,
        marker: &dyn Fn(&Path) -> Option<String>,
    ) -> Result<ChildScope, String> {
        check_child(TEST, &vars(pairs), Path::new(own_temp), marker, &["TNW_RIG_CONFIG", "TNW_RIG_DATA"])
    }
    fn own_temp() -> String {
        under(&["tnw-1a2b", "tmp"])
    }

    #[test]
    fn a_child_started_by_its_parent_in_its_scratch_folder_may_run_and_gets_its_folders() {
        let scope = check(&good(), &own_temp(), &marker_of(TEST)).unwrap();
        assert_eq!(scope.root, base().join("tnw-1a2b"));
        assert_eq!(scope.folder("TNW_RIG_DATA"), Some(base().join("tnw-1a2b").join("data").as_path()));
        assert_eq!(scope.session().as_deref(), Some("tw1a2b"));
        // The base is the same place whatever its case or a slash at its end.
        let mut spelled = good();
        let shouted = format!("{}{}", base().display().to_string().to_uppercase(), std::path::MAIN_SEPARATOR);
        set(&mut spelled, ENV_BASE, shouted);
        assert!(check(&spelled, &own_temp(), &marker_of(TEST)).is_ok());
    }

    #[test]
    fn a_child_run_by_hand_or_for_another_test_does_nothing() {
        let no = |_: &Path| None;
        // By hand: none of the variables.
        let error = check(&[], &own_temp(), &no).unwrap_err();
        assert!(error.contains("TNW_RIG_CHILD is not set"), "{error}");
        // Another test's child.
        let mut other = good();
        set(&mut other, ENV_CHILD, "rig_child_y".to_string());
        assert!(
            check(&other, &own_temp(), &marker_of(TEST)).unwrap_err().contains("does not name this test")
        );
        // The marker of the rig is missing or is for another test.
        assert!(check(&good(), &own_temp(), &no).unwrap_err().contains(".rig-child"));
        assert!(check(&good(), &own_temp(), &marker_of("rig_child_y")).unwrap_err().contains(".rig-child"));
    }

    #[test]
    fn a_child_whose_folders_are_not_in_the_scratch_folder_of_its_parent_does_nothing() {
        let marker = marker_of(TEST);
        // The default folders of a person, a folder beside the scratch folder, a way out by `..`, a folder whose name
        // only starts like the scratch folder's, a relative path.
        let way_out = base().join("tnw-1a2b").join("..").join("data").display().to_string();
        for bad in [
            elsewhere(&["me", "AppData", "Local", "tenawa"]),
            under(&["tnw-other", "data"]),
            way_out,
            under(&["tnw-1a2bx", "data"]),
            "data".to_string(),
        ] {
            let mut pairs = good();
            set(&mut pairs, "TNW_RIG_DATA", bad.clone());
            let error = check(&pairs, &own_temp(), &marker).unwrap_err();
            assert!(error.contains("TNW_RIG_DATA is not a path inside the scratch folder"), "{bad}: {error}");
        }
        // A folder that was not handed over at all.
        let mut missing = good();
        missing.retain(|(key, _)| *key != "TNW_RIG_CONFIG");
        assert!(check(&missing, &own_temp(), &marker).unwrap_err().contains("TNW_RIG_CONFIG is not set"));
        // The rig folder itself, one thing wrong at a time (the marker and the temporary folder follow the
        // scratch folder, so that only the thing under test is wrong): not named `rig`, not in a `tnw-`
        // folder, nothing after the `tnw-`, not directly in the base.
        let any_marker = |_: &Path| Some(TEST.to_string());
        for (scratch, scratch_base, own) in [
            (under(&["tnw-1a2b", "other"]), under(&[]), under(&["tnw-1a2b", "tmp"])),
            (under(&["work", "rig"]), under(&[]), under(&["work", "tmp"])),
            (under(&["tnw-", "rig"]), under(&[]), under(&["tnw-", "tmp"])),
            (under(&["x", "tnw-1a2b", "rig"]), under(&[]), under(&["x", "tnw-1a2b", "tmp"])),
        ] {
            let pairs =
                [(ENV_CHILD, TEST.to_string()), (ENV_SCRATCH, scratch.clone()), (ENV_BASE, scratch_base)];
            let error = check_child(TEST, &vars(&pairs), Path::new(&own), &any_marker, &[]).unwrap_err();
            assert!(
                !error.contains("temporary folder") && !error.contains(".rig-child"),
                "{scratch}: {error}"
            );
        }
        // A `..` in the rig folder.
        let mut dotted = good();
        let dotted_rig = base().join("tnw-1a2b").join("..").join("tnw-1a2b").join("rig");
        set(&mut dotted, ENV_SCRATCH, dotted_rig.display().to_string());
        // (Refused whichever check meets it first: it is not directly inside the base, and the process's own
        // temporary folder, which has no `..`, cannot be inside it.)
        assert!(check(&dotted, &own_temp(), &marker).is_err());
        // The temporary folder of the process is not the scratch folder's.
        assert!(
            check(&good(), &base().display().to_string(), &marker)
                .unwrap_err()
                .contains("temporary folder of this process")
        );
        assert!(check(&good(), &elsewhere(&["me", "tmp"]), &marker).is_err());
    }

    #[test]
    fn what_a_child_may_greet_is_the_engine_of_the_scratch_folder_it_is_in() {
        let scope = check(&good(), &own_temp(), &marker_of(TEST)).unwrap();
        assert_eq!(scope.session().as_deref(), Some("tw1a2b"));
        assert_eq!(engine_socket_pattern("tw1a2b"), r"\\.\pipe\herdr-core-*-tw1a2b.sock");
        let strange = ChildScope { root: base().join("other"), folders: BTreeMap::new() };
        assert_eq!(strange.session(), None);
    }

    #[test]
    fn the_environment_of_a_child_says_whose_child_it_is() {
        let env = BTreeMap::from([("A".to_string(), "1".to_string())]);
        let rig = base().join("tnw-1a2b").join("rig");
        let made = child_env(&env, TEST, &rig, &base());
        assert_eq!(made.get(ENV_CHILD).map(String::as_str), Some(TEST));
        assert_eq!(made.get(ENV_SCRATCH), Some(&rig.display().to_string()));
        assert_eq!(made.get(ENV_BASE), Some(&base().display().to_string()));
        assert_eq!(made.get("A").map(String::as_str), Some("1"));
    }

    #[test]
    fn the_marker_the_rig_writes_is_the_one_the_child_looks_for() {
        let folder = std::env::temp_dir().join(format!("tnw-marker-{}", std::process::id()));
        let rig = folder.join("rig");
        write_marker(&rig, TEST).unwrap();
        let text = std::fs::read_to_string(rig.join(MARKER_FILE)).unwrap();
        assert_eq!(text, TEST);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn the_process_id_of_an_engine_is_read_from_its_answer_and_the_exit_code_is_said_in_hex() {
        assert_eq!(number_after("{\"pid\": 4242,\"x\":1}", "\"pid\":"), Some(4242));
        assert_eq!(number_after("{\"x\":1}", "\"pid\":"), None);
        let report = Report {
            exit_code: 0xC000_0142,
            process_id: 7,
            token: TokenKind::Lua,
            lua_fallback: None,
            stdout: "o".into(),
            stderr: "e".into(),
        };
        assert_eq!(report.exit_text(), "3221225794 (0xC0000142)");
        assert!(report.both().contains("0xC0000142"));
    }

    #[test]
    fn a_process_is_the_program_it_should_be_only_when_a_handle_is_held_and_image_and_time_agree() {
        let program = Path::new(r"C:\Engine\herdr-core.exe");
        let begun = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let floor = creation_floor(begun);
        let after = filetime_of(begun) + 10_000_000;
        let ok = |held, image: Option<&str>, created| {
            confirm_process(held, program, image.map(Path::new), floor, created)
        };
        assert_eq!(ok(true, Some(r"C:\Engine\herdr-core.exe"), Some(after)), Ok(()));
        // The same file, spelled with the other case and the other slash.
        assert_eq!(ok(true, Some("c:/engine/HERDR-CORE.EXE"), Some(after)), Ok(()));
        // Created a moment before the start began, within the slack: still the one the start made.
        assert_eq!(ok(true, Some(r"C:\Engine\herdr-core.exe"), Some(floor)), Ok(()));
        // No handle: whatever else is true, nothing is ended.
        assert!(ok(false, Some(r"C:\Engine\herdr-core.exe"), Some(after)).unwrap_err().contains("no handle"));
        // Another program, an image that could not be read, a creation time that could not be read.
        assert!(
            ok(true, Some(r"C:\Windows\notepad.exe"), Some(after)).unwrap_err().contains("not the program")
        );
        assert!(ok(true, Some(r"C:\Engine\herdr-core.exe.old"), Some(after)).is_err());
        assert!(ok(true, None, Some(after)).unwrap_err().contains("image"));
        assert!(ok(true, Some(r"C:\Engine\herdr-core.exe"), None).unwrap_err().contains("creation time"));
        // Older than the start: a process that had the number before the engine did.
        assert!(ok(true, Some(r"C:\Engine\herdr-core.exe"), Some(floor - 1)).unwrap_err().contains("older"));
    }

    #[test]
    fn the_process_a_space_ends_is_the_one_that_serves_its_pipe_and_the_image_and_time_are_a_second_check() {
        let engine = Path::new(r"C:\Engine\herdr-core.exe");
        let begun = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let floor = creation_floor(begun);
        let after = filetime_of(begun) + 10_000_000;
        let image = Some(engine);
        // The kernel said it serves the pipe of the space, and the second check holds.
        assert_eq!(confirm_engine_process(Some(true), true, engine, image, floor, Some(after)), Ok(()));
        // A process that has the right image and time and is not asked of the pipe is not the engine of the space (an
        // id the engine only said of itself, or a neighbour's engine of the same build).
        assert!(
            confirm_engine_process(None, true, engine, image, floor, Some(after))
                .unwrap_err()
                .contains("not asked")
        );
        assert!(
            confirm_engine_process(Some(false), true, engine, image, floor, Some(after))
                .unwrap_err()
                .contains("does not serve")
        );
        // Serving the pipe is not enough: the second check still has to hold.
        assert!(confirm_engine_process(Some(true), false, engine, image, floor, Some(after)).is_err());
        assert!(
            confirm_engine_process(
                Some(true),
                true,
                engine,
                Some(Path::new(r"C:\Other\x.exe")),
                floor,
                Some(after)
            )
            .is_err()
        );
        assert!(confirm_engine_process(Some(true), true, engine, image, floor, Some(floor - 1)).is_err());
        assert!(confirm_engine_process(Some(true), true, engine, image, floor, None).is_err());
    }

    #[test]
    fn a_time_is_counted_as_windows_counts_it_and_the_floor_is_two_seconds_before_the_start() {
        assert_eq!(filetime_of(UNIX_EPOCH), 116_444_736_000_000_000);
        assert_eq!(filetime_of(UNIX_EPOCH + Duration::from_secs(1)), 116_444_736_000_000_000 + 10_000_000);
        assert_eq!(filetime_of(UNIX_EPOCH - Duration::from_secs(1)), 116_444_736_000_000_000 - 10_000_000);
        let begun = UNIX_EPOCH + Duration::from_secs(100);
        assert_eq!(filetime_of(begun) - creation_floor(begun), 20_000_000);
    }

    #[test]
    fn the_creation_note_is_made_from_the_flags_it_names() {
        assert_eq!(creation_flags(), 0x0808_0400);
        let note = creation_note();
        assert!(note.starts_with("creation flags 0x08080400 (EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW)"), "{note}");
        assert!(note.contains("lpDesktop null"), "{note}");
        // Every flag of the table is in the number and in the words.
        for (name, flag) in CREATION_FLAGS {
            assert_eq!(creation_flags() & flag, flag, "{name}");
            assert!(note.contains(name), "{name}");
        }
    }

    #[test]
    fn a_relative_rig_folder_is_refused_and_a_relative_base_is_not_the_scratch_folders() {
        // The rig folder relative, and everything else made to agree with it: only the absolute check stops it.
        let any_marker = |_: &Path| Some(TEST.to_string());
        let relative = [
            (ENV_CHILD, TEST.to_string()),
            (ENV_SCRATCH, format!("a{0}tnw-1a2b{0}rig", std::path::MAIN_SEPARATOR)),
            (ENV_BASE, "a".to_string()),
        ];
        let own = format!("a{0}tnw-1a2b{0}tmp", std::path::MAIN_SEPARATOR);
        let error = check_child(TEST, &vars(&relative), Path::new(&own), &any_marker, &[]).unwrap_err();
        assert!(error.contains("must be an absolute path"), "{error}");
        // Drive-relative (`C:tnw-1a2b\rig`: a drive and no root) is not absolute on Windows, and is a relative path of
        // one odd name elsewhere: refused in both.
        let mut drive_relative = good();
        set(&mut drive_relative, ENV_SCRATCH, r"C:tnw-1a2b\rig".to_string());
        assert!(check(&drive_relative, &own_temp(), &marker_of(TEST)).unwrap_err().contains("absolute"));
        // The base relative beside an absolute rig folder.
        let mut base = good();
        set(&mut base, ENV_BASE, "tmp".to_string());
        assert!(check(&base, &own_temp(), &marker_of(TEST)).unwrap_err().contains("not directly inside"));
    }

    /// Paths as Windows reads them. Only Windows can say what `Path` does with them, so these run on the runner
    /// and are not run elsewhere.
    #[cfg(windows)]
    #[test]
    fn paths_as_windows_writes_them_are_read_as_what_they_are() {
        let marker = marker_of(TEST);
        // Forward slashes are separators there: the same folder, spelled with them, is inside.
        let mut slashes = good();
        set(&mut slashes, "TNW_RIG_DATA", "C:/Temp/tnw-1a2b/data".to_string());
        assert!(check(&slashes, &own_temp(), &marker).is_ok());
        // The base with slashes and another case is the same place.
        let mut spelled = good();
        set(&mut spelled, ENV_BASE, "c:/temp/".to_string());
        assert!(check(&spelled, &own_temp(), &marker).is_ok());
        // Another drive is another place, whatever the rest says.
        let mut other_drive = good();
        set(&mut other_drive, "TNW_RIG_DATA", r"D:\Temp\tnw-1a2b\data".to_string());
        assert!(check(&other_drive, &own_temp(), &marker).unwrap_err().contains("not a path inside"));
        // A folder with other letter case than the scratch folder's is refused (the comparison of the
        // names of the folders is exact; the scratch folder's own name is the parent's own text).
        let mut shouted = good();
        set(&mut shouted, "TNW_RIG_DATA", r"C:\Temp\TNW-1A2B\data".to_string());
        assert!(check(&shouted, &own_temp(), &marker).is_err());
        // A path of the form `\\?\C:\...` is not the scratch folder's either.
        let mut verbatim = good();
        set(&mut verbatim, "TNW_RIG_DATA", r"\\?\C:\Temp\tnw-1a2b\data".to_string());
        assert!(check(&verbatim, &own_temp(), &marker).is_err());
        // A drive-relative folder is not absolute and not inside.
        let mut drive = good();
        set(&mut drive, "TNW_RIG_DATA", r"C:tnw-1a2b\data".to_string());
        assert!(check(&drive, &own_temp(), &marker).is_err());
    }

    #[test]
    fn the_lua_token_is_given_up_only_for_a_failure_of_the_steps_that_make_or_use_the_token() {
        for failing in [
            step::RESTRICT_TOKEN,
            step::OWNER,
            step::DEFAULT_ACCESS_LIST,
            step::INTEGRITY,
            step::CREATE_PROCESS,
        ] {
            assert!(token_step(failing), "{failing}");
        }
        // A failure after the child ran, or of what has nothing to do with the token, is not the flag's fault.
        for other in [
            step::OPEN_TOKEN,
            step::READ_TOKEN,
            step::FILES,
            step::ENVIRONMENT,
            step::WAIT,
            step::EXIT_CODE,
            step::CHILD,
            step::CHILD_FACTS,
            step::ENGINE_START,
            step::PARENT,
        ] {
            assert!(!token_step(other), "{other}");
        }
    }

    #[test]
    fn the_extra_line_of_the_tokens_is_said_only_when_the_starts_did_not_all_have_the_same() {
        use TokenKind::{Lua, Restricted};
        assert_eq!(tokens_line(Lua, None, None), None);
        assert_eq!(tokens_line(Lua, Some(Lua), Some(Lua)), None);
        assert_eq!(tokens_line(Restricted, Some(Restricted), Some(Restricted)), None);
        assert_eq!(
            tokens_line(Lua, Some(Restricted), Some(Lua)).as_deref(),
            Some("RIG-TOKENS first=lua engine=restricted greeter=lua")
        );
        assert_eq!(
            tokens_line(Restricted, Some(Restricted), Some(Lua)).as_deref(),
            Some("RIG-TOKENS first=restricted engine=restricted greeter=lua")
        );
        assert_eq!(
            tokens_line(Lua, None, Some(Restricted)).as_deref(),
            Some("RIG-TOKENS first=lua greeter=restricted")
        );
        assert!(TOKENS_PREFIX.starts_with("RIG") && !TOKENS_PREFIX.contains('='));
    }

    #[test]
    fn the_kind_of_elevation_is_named_and_read_back_and_the_token_made_is_named() {
        assert_eq!(ElevationType::from_number(1), ElevationType::Default);
        assert_eq!(ElevationType::from_number(2), ElevationType::Full);
        assert_eq!(ElevationType::from_number(3), ElevationType::Limited);
        assert_eq!(ElevationType::from_number(9), ElevationType::Other(9));
        assert_eq!(ElevationType::Full.word(), "Full");
        assert_eq!(ElevationType::Other(9).word(), "Other-9");
        assert_eq!(TokenKind::Lua.word(), "lua");
        assert_eq!(TokenKind::Restricted.word(), "restricted");
    }

    #[test]
    fn two_paths_are_the_same_place_when_only_the_case_the_separator_or_a_last_separator_differs() {
        assert!(same_place(Path::new("/tmp/a"), Path::new(r"\tmp\A\")));
        assert!(same_place(Path::new(r"C:\Temp"), Path::new("c:/temp/")));
        assert!(!same_place(Path::new("/tmp/a"), Path::new("/tmp/b")));
        assert!(!same_place(Path::new("/tmp"), Path::new("/tmpx")));
    }

    #[test]
    fn a_marker_may_name_several_tests_and_each_of_them_may_run_and_no_other() {
        let several = marker_of_several(&["rig_child_y", TEST, "rig_child_z"]);
        assert!(check(&good(), &own_temp(), &several).is_ok());
        let others = marker_of_several(&["rig_child_y", "rig_child_zz", "rig_child_x_and_more"]);
        assert!(check(&good(), &own_temp(), &others).unwrap_err().contains(".rig-child"));
        // The marker the rig writes holds each name on a line, and the grandchild is started for one of them.
        let folder = std::env::temp_dir().join(format!("tnw-markers-{}", std::process::id()));
        let rig = folder.join("rig");
        write_markers(&rig, &["rig_child_a", "rig_greeter"]).unwrap();
        assert_eq!(std::fs::read_to_string(rig.join(MARKER_FILE)).unwrap(), "rig_child_a\nrig_greeter");
        let _ = std::fs::remove_dir_all(&folder);
        let command = grandchild_command(Path::new("prog"), "rig_greeter");
        let args: Vec<String> = command.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
        assert_eq!(args, child_test_args("rig_greeter"));
        let named: Vec<_> = command
            .get_envs()
            .filter(|(key, _)| *key == ENV_CHILD)
            .map(|(_, value)| value.map(|v| v.to_string_lossy().into_owned()))
            .collect();
        assert_eq!(named, [Some("rig_greeter".to_string())]);
    }

    /// A self-relative security descriptor with a system access list holding the entries given (each `(type, sid)`).
    fn descriptor_with(sacl: Option<&[(u8, &str)]>) -> Vec<u8> {
        let mut bytes = vec![0u8; 20];
        bytes[0] = 1;
        if let Some(entries) = sacl {
            let mut list = vec![2u8, 0, 0, 0, 0, 0, 0, 0];
            for (kind, sid) in entries {
                let sid = sid_bytes(sid).unwrap();
                list.extend([*kind, 0]);
                list.extend(u16::try_from(8 + sid.len()).unwrap().to_le_bytes());
                list.extend([0u8; 4]);
                list.extend(sid);
            }
            let size = u16::try_from(list.len()).unwrap();
            list[2..4].copy_from_slice(&size.to_le_bytes());
            list[4..6].copy_from_slice(&u16::try_from(entries.len()).unwrap().to_le_bytes());
            bytes[12..16].copy_from_slice(&20u32.to_le_bytes());
            bytes.extend(list);
        }
        bytes
    }

    #[test]
    fn the_label_of_an_object_is_found_in_its_system_access_list_and_is_none_when_there_is_none() {
        // No system access list at all: a pipe made with a descriptor of owner and access list only.
        assert_eq!(label_of(&descriptor_with(None)), Ok(None));
        // A label entry, whatever level it names.
        assert_eq!(
            label_of(&descriptor_with(Some(&[(0x11, MEDIUM_LABEL_SID)]))),
            Ok(Some(Integrity::Medium))
        );
        assert_eq!(label_of(&descriptor_with(Some(&[(0x11, "S-1-16-12288")]))), Ok(Some(Integrity::High)));
        // The label is found after an entry that is not one; a list without one has none.
        assert_eq!(
            label_of(&descriptor_with(Some(&[(0x02, "S-1-1-0"), (0x11, "S-1-16-4096")]))),
            Ok(Some(Integrity::Low))
        );
        assert_eq!(label_of(&descriptor_with(Some(&[(0x02, "S-1-1-0")]))), Ok(None));
        // Cut short, or of another revision, is an error and not a `None`.
        assert!(label_of(&[1, 0, 0]).is_err());
        let mut other = descriptor_with(None);
        other[0] = 2;
        assert!(label_of(&other).is_err());
        let mut outside = descriptor_with(None);
        outside[12..16].copy_from_slice(&900u32.to_le_bytes());
        assert!(label_of(&outside).is_err());
        let full = descriptor_with(Some(&[(0x11, MEDIUM_LABEL_SID)]));
        assert!(label_of(&full[..full.len() - 3]).is_err());
    }

    #[test]
    fn the_five_lines_the_service_phase_waits_for_are_exactly_these() {
        let ordinary = ordinary();
        assert_eq!(JOB_HELD, "JOB=held");
        assert_eq!(
            job_unknown(&RigError::new("assign", "refused by a job of the runner")),
            "JOB=unknown assign: refused by a job of the runner"
        );
        assert_eq!(grandchild_line(&ordinary, &ordinary), "GRANDCHILD=same-token");
        let elevated = TokenFacts { elevated: true, ..ordinary };
        assert_eq!(
            grandchild_line(&ordinary, &elevated),
            format!("GRANDCHILD=differs child: {}; grandchild: {}", ordinary.line(), elevated.line())
        );
        assert_eq!(
            grandchild_unknown(&RigError::new("grandchild", "it said no facts")),
            "GRANDCHILD=unknown grandchild: it said no facts"
        );
        assert_eq!(pipe_line("me", true, None), "PIPE-AT-MEDIUM=owner-me no-label");
        assert_eq!(
            pipe_line("administrators", true, None),
            "PIPE-AT-MEDIUM=differs owner=administrators list=exact label=none"
        );
        assert_eq!(
            pipe_line("me", false, None),
            "PIPE-AT-MEDIUM=differs owner=me list=not-exact-or-not-protected label=none"
        );
        assert_eq!(
            pipe_line("me", false, Some(Integrity::Medium)),
            "PIPE-AT-MEDIUM=differs owner=me list=not-exact-or-not-protected label=Medium"
        );
        assert_eq!(
            pipe_line("me", true, Some(Integrity::High)),
            "PIPE-AT-MEDIUM=differs owner=me list=exact label=High"
        );
        // An explicit Medium label meets the same condition, in its own words; only with the owner and the list right.
        assert_eq!(pipe_line("me", true, Some(Integrity::Medium)), "PIPE-AT-MEDIUM=owner-me label-medium");
        assert_eq!(
            pipe_line("administrators", true, Some(Integrity::Medium)),
            "PIPE-AT-MEDIUM=differs owner=administrators list=exact label=Medium"
        );
        assert_eq!(
            pipe_line("me", true, Some(Integrity::Low)),
            "PIPE-AT-MEDIUM=differs owner=me list=exact label=Low"
        );
        assert_eq!(
            pipe_unknown("the opener\nwas refused"),
            "PIPE-AT-MEDIUM=unknown the opener | was refused"
        );
        assert_eq!(ENGINE_REACHABLE, "ENGINE-AT-MEDIUM=reachable-from-the-job");
        assert_eq!(engine_unknown("it\nfailed"), "ENGINE-AT-MEDIUM=unknown it | failed");
        assert_eq!(SHUTDOWN_SEEN, "SHUTDOWN=seen");
        assert_eq!(
            shutdown_unknown(&RigError::new("break", "the helper exited with 3")),
            "SHUTDOWN=unknown break: the helper exited with 3"
        );
        // The stand-in is judged first: its own code and marker are `seen` whatever the sender's report said.
        let said = SenderSaid::from_output(Some(0), "BREAK=sent\n", "", "");
        assert!(said.sent);
        assert_eq!(
            shutdown_line(&Ok(Some(STAND_IN_EXIT)), "STAND-IN=ready\nSTAND-IN=break-seen\n", &said),
            "SHUTDOWN=seen (the sender reported BREAK=sent)"
        );
        let silent = SenderSaid::from_output(Some(0), "", "", "");
        assert!(!silent.sent);
        let line = shutdown_line(&Ok(Some(STAND_IN_EXIT)), "STAND-IN=break-seen", &silent);
        assert!(
            line.starts_with("SHUTDOWN=seen (the sender did not report BREAK=sent: it ended with Some(0)"),
            "{line}"
        );
        assert!(!line.contains('\n'));
        let gone = SenderSaid::did_not_run("no file");
        assert_eq!(
            shutdown_line(&Ok(Some(STAND_IN_EXIT)), "STAND-IN=break-seen", &gone),
            "SHUTDOWN=seen (the sender did not run: no file)"
        );
        // Not shown by the stand-in: unknown, and the sender's words are in the reason (even when it sent).
        for ended in [Ok(Some(0)), Ok(Some(STAND_IN_LATE)), Ok(Some(STAND_IN_EXIT)), Ok(None)] {
            let marker =
                if ended == Ok(Some(STAND_IN_EXIT)) { "STAND-IN=ready" } else { "STAND-IN=break-seen" };
            let line = shutdown_line(&ended, marker, &said);
            assert!(line.starts_with("SHUTDOWN=unknown "), "{line}");
            assert!(line.contains("the sender reported BREAK=sent"), "{line}");
        }
        assert!(shutdown_line(&Ok(None), "", &silent).contains("wait: the stand-in did not end within 15 s"));
        assert!(
            shutdown_line(&Ok(Some(3)), "x", &silent)
                .contains("exit-code: the stand-in ended with 3, not by its handler (77)")
        );
        let broken = shutdown_line(&Err(RigError::new("wait", "no handle")), "", &said);
        assert_eq!(broken, "SHUTDOWN=unknown wait: no handle; the sender reported BREAK=sent");
        // A sender that ended badly is not `sent`, though its file says so.
        assert!(!SenderSaid::from_output(Some(1), "BREAK=sent", "", "").sent);
        assert!(!SenderSaid::from_output(None, "BREAK=sent", "", "").sent);
        // Each starts with its prefix, and no line holds a new line.
        for (line, prefix) in [
            (JOB_HELD.to_string(), JOB_PREFIX),
            (grandchild_line(&ordinary, &ordinary), GRANDCHILD_PREFIX),
            (pipe_line("me", true, None), PIPE_AT_MEDIUM_PREFIX),
            (ENGINE_REACHABLE.to_string(), ENGINE_AT_MEDIUM_PREFIX),
            (SHUTDOWN_SEEN.to_string(), SHUTDOWN_PREFIX),
        ] {
            assert!(line.starts_with(prefix) && !line.contains('\n'), "{line}");
        }
    }

    #[test]
    fn every_process_that_says_its_token_is_judged_and_too_few_is_an_error() {
        let ok = ordinary();
        let high = TokenFacts { integrity: Integrity::High, ..ok };
        let said = format!("test x ... {}\nOPENER| {}\nG2| {}\nnoise", ok.line(), ok.line(), ok.line());
        assert_eq!(judge_all(&said, 3), Ok(vec![ok, ok, ok]));
        assert_eq!(facts_in(&said).len(), 3);
        // Too few said it.
        let few = judge_all(&said, 4).unwrap_err();
        assert_eq!(few.step, "child-facts");
        assert!(few.reason.contains("3 of the 4"), "{few}");
        // The second one is not an ordinary process: the line is not good.
        let second = format!("{}\nOPENER| {}", ok.line(), high.line());
        let error = judge_all(&second, 2).unwrap_err();
        assert!(
            error.reason.contains("process 2 of 2") && error.reason.contains("High, not Medium"),
            "{error}"
        );
        // A line that cannot be read is not counted as said.
        assert_eq!(facts_in("RIG-FACTS broken\nRIG-FACTS-ERROR x").len(), 0);
    }

    #[test]
    fn a_creation_time_before_the_floor_says_both_numbers() {
        let engine = Path::new(r"C:\Engine\herdr-core.exe");
        let error = confirm_process(true, engine, Some(engine), 500, Some(400)).unwrap_err();
        assert!(error.contains("created at 400") && error.contains("allowed 500"), "{error}");
    }

    #[test]
    fn two_tokens_are_the_same_only_when_every_fact_is_the_same() {
        let a = ordinary();
        assert!(same_token(&a, &a));
        assert!(!same_token(&a, &TokenFacts { integrity: Integrity::High, ..a }));
        assert!(!same_token(&a, &TokenFacts { administrators: Administrators::Enabled, ..a }));
        assert!(!same_token(&a, &TokenFacts { owner: Owner::Administrators, ..a }));
        assert!(!same_token(&a, &TokenFacts { elevated: true, ..a }));
        assert!(!same_token(&a, &TokenFacts { elevation_type: ElevationType::Full, ..a }));
    }

    #[test]
    fn the_extra_flags_of_a_held_start_are_named_in_the_note() {
        assert_eq!(EXTRA_CREATION_FLAGS[0], ("CREATE_SUSPENDED", 0x4));
        assert_eq!(creation_note_with(0), creation_note());
        let held = creation_note_with(0x4 | 0x200);
        assert!(held.starts_with(&creation_note()), "{held}");
        assert!(held.contains("0x00000204 (CREATE_SUSPENDED | CREATE_NEW_PROCESS_GROUP)"), "{held}");
        assert!(creation_note_with(0x4).contains("(CREATE_SUSPENDED)"));
        assert_eq!(STAND_IN_EXIT, 77);
        assert_ne!(STAND_IN_EXIT, STAND_IN_LATE);
    }

    #[test]
    fn the_rows_of_one_owner_are_counted_by_their_stride_and_never_past_the_end() {
        // A table of three rows of 12 bytes that start after the 4-byte count; the owner is at offset 8.
        let mut bytes = 3u32.to_ne_bytes().to_vec();
        for pid in [7u32, 9, 7] {
            bytes.extend_from_slice(&[0; 8]);
            bytes.extend_from_slice(&pid.to_ne_bytes());
        }
        assert_eq!(table_rows_of(&bytes, 4, 12, 8, 7), 2);
        assert_eq!(table_rows_of(&bytes, 4, 12, 8, 9), 1);
        assert_eq!(table_rows_of(&bytes, 4, 12, 8, 1), 0);
        // A table that says more rows than it holds is cut at its end.
        let mut short = 5u32.to_ne_bytes().to_vec();
        short.extend_from_slice(&[0; 8]);
        short.extend_from_slice(&7u32.to_ne_bytes());
        assert_eq!(table_rows_of(&short, 4, 12, 8, 7), 1);
        // No bytes at all: no rows.
        assert_eq!(table_rows_of(&[], 4, 12, 8, 7), 0);
    }

    #[test]
    fn the_addresses_of_the_rows_of_one_owner_are_read_in_the_order_of_the_network() {
        // A row: the address, the port (two bytes of four), the owner.
        let row = |address: [u8; 4], port: u16, pid: u32| {
            let mut row = address.to_vec();
            row.extend_from_slice(&port.to_be_bytes());
            row.extend_from_slice(&[0, 0]);
            row.extend_from_slice(&pid.to_ne_bytes());
            row
        };
        let mut bytes = 3u32.to_ne_bytes().to_vec();
        bytes.extend(row([127, 0, 0, 1], 8362, 7));
        bytes.extend(row([0, 0, 0, 0], 80, 9));
        bytes.extend(row([10, 1, 2, 3], 443, 7));
        let read = table_ipv4_of(&bytes, 4, 12, 8, 0, 4, 7);
        let read: Vec<String> = read.iter().map(ToString::to_string).collect();
        assert_eq!(read, ["127.0.0.1:8362", "10.1.2.3:443"]);
        // A count that says more rows than are there is cut at the end.
        assert_eq!(table_ipv4_of(&bytes[..16], 4, 12, 8, 0, 4, 7).len(), 1);
        assert!(table_ipv4_of(&[], 4, 12, 8, 0, 4, 7).is_empty());
    }

    /// The bytes of a process list as the system writes them: two counts, padding up to `header`, then the numbers.
    fn job_bytes(assigned: u32, numbers: &[usize], header: usize) -> Vec<u8> {
        let mut bytes = assigned.to_ne_bytes().to_vec();
        bytes.extend_from_slice(&u32::try_from(numbers.len()).unwrap().to_ne_bytes());
        bytes.resize(header, 0);
        for number in numbers {
            bytes.extend_from_slice(&number.to_ne_bytes());
        }
        bytes
    }

    #[test]
    fn the_list_of_the_processes_of_a_job_is_read_whole_or_said_not_to_be() {
        let header = 8;
        assert_eq!(job_list_from(&job_bytes(2, &[41, 42], header), header, 256).unwrap(), vec![41, 42]);
        assert_eq!(job_list_from(&job_bytes(0, &[], header), header, 256).unwrap(), Vec::<u32>::new());
        // The job holds more processes than the list names: a cut list is no list.
        let error = job_list_from(&job_bytes(3, &[41, 42], header), header, 256).unwrap_err();
        assert!(error.reason.contains("holds 3 processes and the list names 2"), "{error:?}");
        // More than the room that was given.
        let error = job_list_from(&job_bytes(3, &[1, 2, 3], header), header, 2).unwrap_err();
        assert!(error.reason.contains("names 3"), "{error:?}");
        // Exactly the room is fine.
        assert_eq!(job_list_from(&job_bytes(2, &[5, 6], header), header, 2).unwrap(), vec![5, 6]);
        // Bytes that end before what the counts say, or before the counts, are an error and no panic.
        let mut short = job_bytes(2, &[41, 42], header);
        short.truncate(header + std::mem::size_of::<usize>() + 1);
        assert!(job_list_from(&short, header, 256).unwrap_err().reason.contains("ends before"));
        assert!(
            job_list_from(&[1, 0], header, 256).unwrap_err().reason.contains("shorter than its two counts")
        );
    }

    #[test]
    fn the_spawn_lock_is_taken_one_at_a_time_and_survives_a_panic_under_it() {
        let first = spawn_lock();
        assert!(SPAWNING.try_lock().is_err());
        drop(first);
        let poisoned = std::thread::spawn(|| {
            let _held = spawn_lock();
            panic!("under the lock");
        })
        .join();
        assert!(poisoned.is_err());
        drop(spawn_lock());
    }

    #[test]
    fn words_of_an_output_and_its_indented_copy() {
        let output = "GREET=ok\n  RAW-OPEN=denied code=5\nnoise";
        assert_eq!(word_of(output, "GREET"), Some("ok"));
        assert_eq!(word_of(output, "RAW-OPEN"), Some("denied code=5"));
        assert_eq!(word_of(output, "NOPE"), None);
        let shown = indented("RIG=built\nx");
        assert!(shown.lines().all(|line| !line.starts_with("RIG=")), "{shown}");
    }
}
