//! Whether a named pipe on Windows is the engine of the account that asks
//! (decision 0100): the rule, and the reading of the facts it needs. Nothing
//! here touches the computer: the Windows part (`pipe.rs`) only opens the pipe
//! and hands over the bytes of its security descriptor and of the caller's
//! token, so that every clause is tested on every platform. Reading those
//! bytes is `tenawa_core::descriptor` (the store reads its folders and files
//! with it too, decision 0101); this file keeps the pipe's rule.
//!
//! The rule, from what the probe saw on the GitHub Windows runner (runs
//! 49930039450 and 49932355008: five starts of an engine, ten pairs of
//! accounts, one taken name), applied to the OPENED handle before the first
//! byte is written:
//!
//! 1. the access list is protected and holds exactly two entries, both
//!    allowing: SYSTEM and the caller's own account (once each); and
//! 2. the owner is the caller's own account, or the Administrators group
//!    while the caller itself runs elevated.
//!
//! Another account's engine is refused by Windows at open: that is "not this
//! one", not an error. A pipe that opens and fails the rule is closed
//! without a byte. Another administrator can forge the Administrators-owner
//! case; that is accepted, an administrator can already do anything.

use tenawa_core::EngineStart;
use tenawa_core::descriptor::read_descriptor;
pub use tenawa_core::descriptor::{
    Caller, Who, elevated_from_token_elevation, sid_from_token_user, sid_to_string,
};

/// One entry of an access list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub who: Who,
    /// Whether it allows (a deny entry, or an entry of a kind this module
    /// does not read, is not allowing).
    pub allow: bool,
}

/// What is read from the opened pipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipeFacts {
    pub owner: Who,
    /// Whether the descriptor has an access list at all. Without one,
    /// everybody may open the pipe.
    pub has_access_list: bool,
    /// Whether the access list is protected (does not inherit).
    pub protected: bool,
    pub entries: Vec<Entry>,
}

/// Why a pipe is not the caller's engine's. No account names: the words go
/// into messages that `doctor` shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    NoAccessList,
    AccessListNotProtected,
    AccessListHasADenyOrUnknownEntry,
    AccessListHasAnotherEntry,
    AccessListLacksSystem,
    AccessListLacksTheCaller,
    AccessListRepeatsAnEntry,
    OwnerIsAdministratorsButTheCallerIsNotElevated,
    OwnerIsNotTheCaller,
}

impl Reason {
    /// The reason in words.
    pub fn describe(self) -> &'static str {
        match self {
            Reason::NoAccessList => "it has no access list, so everybody may open it",
            Reason::AccessListNotProtected => "its access list is not protected",
            Reason::AccessListHasADenyOrUnknownEntry => {
                "its access list has an entry that is not an allow entry"
            }
            Reason::AccessListHasAnotherEntry => {
                "its access list names somebody besides SYSTEM and this account"
            }
            Reason::AccessListLacksSystem => "its access list does not name SYSTEM",
            Reason::AccessListLacksTheCaller => "its access list does not name this account",
            Reason::AccessListRepeatsAnEntry => "its access list repeats an entry",
            Reason::OwnerIsAdministratorsButTheCallerIsNotElevated => {
                "it is owned by the Administrators group and this process is not elevated"
            }
            Reason::OwnerIsNotTheCaller => "it is not owned by this account",
        }
    }
}

/// The verdict of the rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Trust,
    Refuse(Reason),
}

/// The rule. `caller_elevated`: whether the process that asks runs elevated.
pub fn judge(facts: &PipeFacts, caller_elevated: bool) -> Verdict {
    // The access list first: it is what keeps other accounts from opening.
    if !facts.has_access_list {
        return Verdict::Refuse(Reason::NoAccessList);
    }
    if !facts.protected {
        return Verdict::Refuse(Reason::AccessListNotProtected);
    }
    if facts.entries.iter().any(|entry| !entry.allow) {
        return Verdict::Refuse(Reason::AccessListHasADenyOrUnknownEntry);
    }
    if facts.entries.iter().any(|entry| matches!(entry.who, Who::Other | Who::Administrators)) {
        return Verdict::Refuse(Reason::AccessListHasAnotherEntry);
    }
    let system = facts.entries.iter().filter(|entry| entry.who == Who::System).count();
    let me = facts.entries.iter().filter(|entry| entry.who == Who::Me).count();
    if system == 0 {
        return Verdict::Refuse(Reason::AccessListLacksSystem);
    }
    if me == 0 {
        return Verdict::Refuse(Reason::AccessListLacksTheCaller);
    }
    if system != 1 || me != 1 {
        return Verdict::Refuse(Reason::AccessListRepeatsAnEntry);
    }
    // Then the owner.
    match facts.owner {
        Who::Me => Verdict::Trust,
        Who::Administrators if caller_elevated => Verdict::Trust,
        Who::Administrators => Verdict::Refuse(Reason::OwnerIsAdministratorsButTheCallerIsNotElevated),
        Who::System | Who::Other => Verdict::Refuse(Reason::OwnerIsNotTheCaller),
    }
}

// ---- reading the facts

/// The facts in a security descriptor in its self-relative form (what
/// `GetKernelObjectSecurity` gives for the owner and the access list), seen
/// from `caller`. `Err` says what could not be read; the caller refuses. The
/// reading itself is `tenawa_core::descriptor::read_descriptor`, which the
/// store reads its folders and files with too; the pipe rule has no use for
/// whether an entry was inherited, so that is dropped here.
pub fn facts_from_descriptor(descriptor: &[u8], caller: &Caller) -> Result<PipeFacts, String> {
    let read = read_descriptor(descriptor, caller)?;
    Ok(PipeFacts {
        owner: read.owner,
        has_access_list: read.has_access_list,
        protected: read.protected,
        entries: read.entries.iter().map(|ace| Entry { who: ace.who, allow: ace.allow }).collect(),
    })
}

// ---- finding the pipe

/// Where the engine's pipe is looked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PipeTarget {
    /// A pipe named outright (`HC_SOCKET`).
    Exact(String),
    /// Any pipe of the shape `herdr-core-<anything>-<session>.sock` that the
    /// caller may open and that passes the rule. The name is never computed:
    /// the engine drops characters of the account's name (a space, a Hangul
    /// letter and a hyphen were dropped), and two accounts whose names differ
    /// only in them would meet at one name.
    Session(String),
}

const PIPE_FOLDER: &str = r"\\.\pipe\";
const NAME_PREFIX: &str = "herdr-core-";
const NAME_SUFFIX: &str = ".sock";

/// The path that stands for "look for the engine of this session": it is
/// what `HC_SOCKET`-less configurations hand to the client on Windows.
pub fn session_pipe_path(session: &str) -> String {
    format!("{PIPE_FOLDER}{NAME_PREFIX}*-{session}{NAME_SUFFIX}")
}

/// What a socket path of the configuration means on Windows.
pub fn target_of(path: &str) -> Result<PipeTarget, String> {
    let Some(name) = path.strip_prefix(PIPE_FOLDER) else {
        return Err(format!("`{path}` is not the name of a pipe (it does not start with {PIPE_FOLDER})"));
    };
    if name.is_empty() || name.contains(['\\', '/']) {
        return Err(format!("`{path}` is not the name of a pipe"));
    }
    if let Some(rest) = name.strip_prefix(&format!("{NAME_PREFIX}*-"))
        && let Some(session) = rest.strip_suffix(NAME_SUFFIX)
    {
        return if session.is_empty() {
            Err(format!("`{path}` names no session"))
        } else {
            Ok(PipeTarget::Session(session.to_string()))
        };
    }
    if name.contains('*') {
        return Err(format!("`{path}` has a `*` that this client does not read"));
    }
    Ok(PipeTarget::Exact(name.to_string()))
}

/// The names of `pipes` that have the shape `herdr-core-<user>-<session>.sock`, where `<user>`
/// has no hyphen.
///
/// That rests on what two runs showed (the engine dropped a hyphen from an account's name:
/// `tnw-probe-adm` became `tnwprobeadm`). It keeps the session `a` from matching
/// `herdr-core-user-x-a.sock`, which is the engine of the session `x-a` of the same account:
/// not a breach, but the wrong session. If an engine version ever keeps hyphens in the user part,
/// its pipe is simply not found here, and `HC_SOCKET` is the way.
pub fn candidates(pipes: &[String], session: &str) -> Vec<String> {
    let tail = format!("-{session}{NAME_SUFFIX}");
    let mut found: Vec<String> = pipes
        .iter()
        .filter(|name| {
            name.len() >= NAME_PREFIX.len() + tail.len()
                && name.starts_with(NAME_PREFIX)
                && name.ends_with(&tail)
                && !name[NAME_PREFIX.len()..name.len() - tail.len()].contains('-')
        })
        .cloned()
        .collect();
    found.sort();
    found.dedup();
    found
}

/// What opening one candidate pipe came to, as far as the choice among them cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Opened, and the rule trusts it.
    Trusted,
    /// Opened, and the rule refuses it (or its security could not be read).
    NotTheEngine,
    /// Every instance of it is in use: it could not be judged.
    Busy,
    /// Windows refused to open it: another account's engine.
    Denied,
    /// It went away between the listing and the opening.
    Gone,
    /// It could not be opened for another reason.
    Unopenable,
}

/// What to do with the candidates of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// This one (an index into the outcomes).
    Use(usize),
    /// A candidate is busy, so which pipe is the engine's is not known: try again, and at the limit
    /// say the pipe stayed busy. `a_pipe_passed` is whether another one had already passed the rule.
    Busy { a_pipe_passed: bool },
    /// More than one passed: refuse and say that `HC_SOCKET` names the one that is meant.
    Ambiguous,
    /// None can be used.
    NoneUsable { not_the_engine: usize, denied: usize },
}

/// What the reason of a `Down` error says when Windows refused to open a pipe with access denied: the two
/// phrases that [`is_access_denied_reason`] looks for. The sentences below are built from them, so what says it
/// and what reads it cannot drift apart (a test builds each sentence and asks the reader).
const DENIED_EXACT: &str = "may not open it";
pub(crate) const DENIED_AMONG: &str = "may not be opened by this account";

/// The reason when the pipe that `HC_SOCKET` names exists and Windows refused to open it.
pub fn exact_pipe_denied_reason(name: &str) -> String {
    format!("a pipe named `{name}` exists and this account {DENIED_EXACT}")
}

/// The reason when no pipe of a session could be used: how many are not the engine of this account (and the first
/// refusal), and how many Windows refused to open. Nothing is said about a count of nought.
pub fn no_pipe_usable_reason(
    session: &str,
    first_refusal: &str,
    not_the_engine: usize,
    denied: usize,
) -> String {
    let mut parts = Vec::new();
    if not_the_engine > 0 {
        parts.push(format!(
            "{not_the_engine} pipe(s) of that name shape are not the engine of this account (the first: {first_refusal})"
        ));
    }
    if denied > 0 {
        parts.push(format!("{denied} pipe(s) of that name shape {DENIED_AMONG}"));
    }
    if parts.is_empty() {
        parts.push("the pipes of that name shape went away".to_string());
    }
    format!("no engine of this account listens for the session `{session}`: {}", parts.join("; "))
}

/// Whether a `Down` reason says that Windows refused to open a pipe with access denied (and nothing else about the
/// pipe is claimed: not who started the engine).
pub fn is_access_denied_reason(reason: &str) -> bool {
    reason.contains(DENIED_EXACT) || reason.contains(DENIED_AMONG)
}

/// Why a pipe that holds the engine's name cannot be used, in kinds and counts and the words of the rule (never a
/// pipe name, an account or a value), so that what is said of it to a person is built from this and cannot carry a
/// name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PipeRefusal {
    /// More than one pipe of this account passes the rule: which one is the engine's is not known.
    Ambiguous,
    /// No pipe can be used: how many opened and fail the rule (`first` is the reason of the first), how many
    /// Windows refused to open for this account, and, when both counts are nought, `first` is what else is so.
    Unusable { not_the_engine: usize, denied: usize, first: String },
    /// Something else, in words that name nothing (the pipes cannot be listed, a pipe cannot be opened).
    Other(String),
}

/// The refusal that a choice that could not use any pipe comes to (`None` for a choice that uses one or is
/// undecided because a pipe is busy). `first_refusal` is the reason of the first pipe that failed the rule.
pub fn refusal_of_choice(choice: Choice, first_refusal: &str) -> Option<PipeRefusal> {
    match choice {
        Choice::Use(_) | Choice::Busy { .. } => None,
        Choice::Ambiguous => Some(PipeRefusal::Ambiguous),
        Choice::NoneUsable { not_the_engine, denied } => {
            Some(PipeRefusal::Unusable { not_the_engine, denied, first: first_refusal.to_string() })
        }
    }
}

/// What looking at the engine's pipe once came to (nothing is ever sent by a look).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PipeLook {
    /// The pipe is there and passes the rule: it is the engine of this account.
    Trusted,
    /// No pipe of the engine's name is there.
    Absent,
    /// A pipe is there and every instance of it is in use, so it could not be judged.
    Busy,
    /// A pipe holds the name and cannot be used.
    Refused(PipeRefusal),
}

/// What to do about starting the engine after the first look.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeforeStart {
    /// The engine is there: nothing is run.
    AlreadyRunning,
    /// Nothing is run, and this is what is so (it names no pipe).
    Refuse(String),
    /// No pipe holds the name and the choice allows it: the engine program is run.
    Start,
}

/// The decision after the first look. A pipe that holds the engine's name and is not the engine of this account (or
/// is busy, or may not be opened, or is one of several) stops the start whatever `engine_start` is, and is said as
/// what it is: only with no pipe at all does a choice other than `self` say that the engine is not running.
pub fn before_start(seen: &PipeLook, start: EngineStart) -> BeforeStart {
    match seen {
        PipeLook::Trusted => BeforeStart::AlreadyRunning,
        PipeLook::Busy => BeforeStart::Refuse(
            "no engine was started: a pipe of the engine's name shape is there and every instance of it is in use, so \
             which engine it is is not known (nothing was sent)"
                .to_string(),
        ),
        PipeLook::Refused(refusal) => {
            BeforeStart::Refuse(format!("no engine was started: {}", refusal_in_words(refusal)))
        }
        PipeLook::Absent if start != EngineStart::Own => {
            BeforeStart::Refuse("the engine is not running and `engine_start` is `external`".to_string())
        }
        PipeLook::Absent => BeforeStart::Start,
    }
}

/// What is so of a pipe that holds the name and cannot be used, for the person who reads a failed start: one
/// sentence part, without a pipe name. A pipe this account may not open says what can be done about it.
pub fn refusal_in_words(refusal: &PipeRefusal) -> String {
    match refusal {
        PipeRefusal::Ambiguous => "more than one pipe of this account passes the check for this session, so which \
             one is the engine is not known (nothing was sent to any of them); name the one you mean in `HC_SOCKET`"
            .to_string(),
        PipeRefusal::Unusable { not_the_engine: 0, denied: 0, first } => {
            format!("a pipe of the engine's name shape could not be used: {first}")
        }
        PipeRefusal::Unusable { not_the_engine, denied, first } => {
            let mut parts = Vec::new();
            if *not_the_engine > 0 {
                parts.push(format!(
                    "{not_the_engine} pipe(s) of the engine's name shape are not the engine of this account (the first: {first})"
                ));
            }
            if *denied > 0 {
                parts.push(format!(
                    "{denied} pipe(s) of the engine's name shape {DENIED_AMONG} (nothing was sent to {}): it is the engine \
                     of another account, or of this account with higher rights",
                    if *denied == 1 { "it" } else { "them" }
                ));
            }
            let way_out = if *denied > 0 {
                "; two ways out: start the engine by hand from an ordinary window of this account (once the engine that \
                 holds the name has ended), or use another session name through `HC_SESSION`"
            } else {
                "; use another session name through `HC_SESSION`, or end the engine that holds the name"
            };
            format!("{}{way_out}", parts.join("; "))
        }
        PipeRefusal::Other(why) => format!("a pipe of the engine's name shape could not be used: {why}"),
    }
}

/// The choice. A trusted pipe is used only when nothing else is undecided: a pipe that is busy
/// might be a second one that passes, so the answer is not known until it is not busy. Two that
/// pass are refused, busy or not.
pub fn choose(outcomes: &[Outcome]) -> Choice {
    let trusted: Vec<usize> = outcomes
        .iter()
        .enumerate()
        .filter(|(_, outcome)| **outcome == Outcome::Trusted)
        .map(|(at, _)| at)
        .collect();
    if trusted.len() > 1 {
        return Choice::Ambiguous;
    }
    if outcomes.contains(&Outcome::Busy) {
        return Choice::Busy { a_pipe_passed: trusted.len() == 1 };
    }
    if let [only] = trusted.as_slice() {
        return Choice::Use(*only);
    }
    Choice::NoneUsable {
        not_the_engine: outcomes.iter().filter(|outcome| **outcome == Outcome::NotTheEngine).count(),
        denied: outcomes.iter().filter(|outcome| **outcome == Outcome::Denied).count(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tenawa_core::descriptor::{SID_ADMINISTRATORS, SID_SYSTEM};

    fn entry(who: Who) -> Entry {
        Entry { who, allow: true }
    }

    #[test]
    fn what_is_done_after_the_first_look_depends_on_the_pipe_and_then_on_the_choice() {
        use tenawa_core::EngineStart::{External, Own};
        for start in [Own, External] {
            assert_eq!(before_start(&PipeLook::Trusted, start), BeforeStart::AlreadyRunning);
            // A pipe that holds the name stops the start, said as what it is, for either choice.
            for seen in [
                PipeLook::Busy,
                PipeLook::Refused(PipeRefusal::Ambiguous),
                PipeLook::Refused(PipeRefusal::Unusable {
                    not_the_engine: 1,
                    denied: 0,
                    first: "x".to_string(),
                }),
                PipeLook::Refused(PipeRefusal::Unusable {
                    not_the_engine: 0,
                    denied: 1,
                    first: String::new(),
                }),
            ] {
                let BeforeStart::Refuse(said) = before_start(&seen, start) else {
                    panic!("{seen:?} {start:?}")
                };
                assert!(said.starts_with("no engine was started: "), "{said}");
                assert!(!said.contains("is not running") && !said.contains("external"), "{said}");
            }
        }
        // No pipe: the choice decides.
        assert_eq!(before_start(&PipeLook::Absent, Own), BeforeStart::Start);
        assert_eq!(
            before_start(&PipeLook::Absent, External),
            BeforeStart::Refuse("the engine is not running and `engine_start` is `external`".to_string())
        );
        // Each kind is worded by its own words.
        let said = |refusal| match before_start(&PipeLook::Refused(refusal), Own) {
            BeforeStart::Refuse(said) => said,
            other => panic!("{other:?}"),
        };
        assert!(said(PipeRefusal::Ambiguous).contains("more than one pipe of this account passes"));
        assert!(
            said(PipeRefusal::Unusable { not_the_engine: 0, denied: 1, first: String::new() })
                .contains("start the engine by hand")
        );
        let busy = match before_start(&PipeLook::Busy, Own) {
            BeforeStart::Refuse(said) => said,
            other => panic!("{other:?}"),
        };
        assert!(busy.contains("in use"), "{busy}");
    }

    #[test]
    fn a_choice_that_uses_no_pipe_is_said_by_its_kind() {
        use Outcome::{Busy, Denied, NotTheEngine, Trusted};
        let refusal = |outcomes: &[Outcome]| refusal_of_choice(choose(outcomes), "first");
        assert_eq!(refusal(&[Trusted]), None);
        assert_eq!(refusal(&[Busy]), None);
        assert_eq!(refusal(&[Trusted, Trusted]), Some(PipeRefusal::Ambiguous));
        assert_eq!(
            refusal(&[NotTheEngine, Denied, Denied]),
            Some(PipeRefusal::Unusable { not_the_engine: 1, denied: 2, first: "first".to_string() })
        );
        assert_eq!(
            refusal(&[Denied]),
            Some(PipeRefusal::Unusable { not_the_engine: 0, denied: 1, first: "first".to_string() })
        );
    }

    #[test]
    fn a_refused_start_says_what_is_so_in_each_case_and_names_no_pipe() {
        let name = "herdr-core-someone-work.sock";
        // Two engines of this account: not "not the engine of this account".
        let two = refusal_in_words(&PipeRefusal::Ambiguous);
        assert!(
            two.contains("more than one pipe of this account passes") && two.contains("HC_SOCKET"),
            "{two}"
        );
        assert!(!two.contains("not the engine of this account"), "{two}");
        // A pipe that fails the rule.
        let not_it = refusal_in_words(&PipeRefusal::Unusable {
            not_the_engine: 1,
            denied: 0,
            first: "its access list does not name SYSTEM (nothing was sent to it)".to_string(),
        });
        assert!(
            not_it.contains("are not the engine of this account") && not_it.contains("does not name SYSTEM")
        );
        assert!(not_it.contains("HC_SESSION") && !is_access_denied_reason(&not_it), "{not_it}");
        // A pipe this account may not open: the two ways out, and the words the readers of access denied know.
        let denied =
            refusal_in_words(&PipeRefusal::Unusable { not_the_engine: 0, denied: 2, first: String::new() });
        assert!(is_access_denied_reason(&denied), "{denied}");
        assert!(denied.contains("start the engine by hand from an ordinary window"), "{denied}");
        assert!(denied.contains("`HC_SESSION`") && denied.contains("2 pipe(s)"), "{denied}");
        assert!(!denied.contains("not the engine of this account (the first"), "{denied}");
        // Both kinds at once say both, and the ways out.
        let both =
            refusal_in_words(&PipeRefusal::Unusable { not_the_engine: 1, denied: 1, first: "x".to_string() });
        assert!(
            both.contains("are not the engine of this account") && both.contains("may not be opened"),
            "{both}"
        );
        assert!(both.contains("ordinary window") && both.contains("HC_SESSION"), "{both}");
        // Nothing counted: what else is so.
        let other = refusal_in_words(&PipeRefusal::Unusable {
            not_the_engine: 0,
            denied: 0,
            first: "it could not be opened: broken".to_string(),
        });
        assert_eq!(
            other,
            "a pipe of the engine's name shape could not be used: it could not be opened: broken"
        );
        assert!(refusal_in_words(&PipeRefusal::Other("x".to_string())).ends_with(": x"));
        // No text names a pipe.
        for said in [&two, &not_it, &denied, &both, &other] {
            assert!(
                !said.contains(name) && !said.contains("herdr-core") && !said.contains(r"\\.\pipe"),
                "{said}"
            );
        }
    }

    #[test]
    fn the_reasons_that_say_access_was_denied_are_read_back_as_such_and_no_other_reason_is() {
        // The pipe that HC_SOCKET names.
        let exact = exact_pipe_denied_reason("herdr-core-x-s.sock");
        assert_eq!(exact, "a pipe named `herdr-core-x-s.sock` exists and this account may not open it");
        assert!(is_access_denied_reason(&exact));
        // The pipes of a session: any count of denied ones says it, with or without the other kind.
        let among = no_pipe_usable_reason("s", "x", 0, 2);
        assert_eq!(
            among,
            "no engine of this account listens for the session `s`: 2 pipe(s) of that name shape may not be opened by this account"
        );
        assert!(is_access_denied_reason(&among));
        assert!(is_access_denied_reason(&no_pipe_usable_reason("s", "it could not be checked", 1, 1)));
        // Not denied: not the engine of this account, went away, gone, any other open error, a busy pipe.
        assert!(!is_access_denied_reason(&no_pipe_usable_reason("s", "its owner is another account", 3, 0)));
        assert!(!is_access_denied_reason(&no_pipe_usable_reason("s", "", 0, 0)));
        for other in [
            "no pipe named `herdr-core-x-s.sock` exists",
            "a pipe named `p` exists and is not the engine of this account: it could not be checked",
            "no pipe of the engine's name shape exists for the session `s`",
            "the pipe `p`: The system cannot find the file specified. (os error 2)",
            "more than one pipe of this account fits the session `s`; name the one you mean in HC_SOCKET (nothing was sent)",
            "cannot connect to /run/user/1000/hc.sock: Permission denied (os error 13)",
        ] {
            assert!(!is_access_denied_reason(other), "{other}");
        }
    }

    /// What every verdict test starts from: the facts of an engine started without elevation.
    fn good() -> PipeFacts {
        PipeFacts {
            owner: Who::Me,
            has_access_list: true,
            protected: true,
            entries: vec![entry(Who::System), entry(Who::Me)],
        }
    }

    #[test]
    fn the_engine_of_this_account_started_without_elevation_is_trusted() {
        assert_eq!(judge(&good(), false), Verdict::Trust);
        assert_eq!(judge(&good(), true), Verdict::Trust, "an elevated caller trusts its own engine too");
    }

    #[test]
    fn an_engine_started_elevated_is_trusted_by_a_caller_that_is_elevated() {
        let facts = PipeFacts { owner: Who::Administrators, ..good() };
        assert_eq!(judge(&facts, true), Verdict::Trust);
    }

    #[test]
    fn an_owner_that_is_administrators_is_refused_when_the_caller_is_not_elevated() {
        let facts = PipeFacts { owner: Who::Administrators, ..good() };
        assert_eq!(
            judge(&facts, false),
            Verdict::Refuse(Reason::OwnerIsAdministratorsButTheCallerIsNotElevated)
        );
    }

    #[test]
    fn an_owner_that_is_another_account_is_refused() {
        for caller_elevated in [false, true] {
            let facts = PipeFacts { owner: Who::Other, ..good() };
            assert_eq!(judge(&facts, caller_elevated), Verdict::Refuse(Reason::OwnerIsNotTheCaller));
        }
    }

    #[test]
    fn an_owner_that_is_system_is_refused() {
        for caller_elevated in [false, true] {
            let facts = PipeFacts { owner: Who::System, ..good() };
            assert_eq!(judge(&facts, caller_elevated), Verdict::Refuse(Reason::OwnerIsNotTheCaller));
        }
    }

    #[test]
    fn a_third_entry_such_as_everyone_is_refused() {
        let mut facts = good();
        facts.entries.push(entry(Who::Other));
        assert_eq!(judge(&facts, false), Verdict::Refuse(Reason::AccessListHasAnotherEntry));
    }

    #[test]
    fn an_entry_for_the_administrators_group_is_refused() {
        let mut facts = good();
        facts.entries.push(entry(Who::Administrators));
        assert_eq!(judge(&facts, true), Verdict::Refuse(Reason::AccessListHasAnotherEntry));
    }

    #[test]
    fn an_access_list_that_is_not_protected_is_refused() {
        let facts = PipeFacts { protected: false, ..good() };
        assert_eq!(judge(&facts, false), Verdict::Refuse(Reason::AccessListNotProtected));
    }

    #[test]
    fn a_pipe_without_an_access_list_is_refused() {
        let facts = PipeFacts { has_access_list: false, protected: true, entries: Vec::new(), ..good() };
        assert_eq!(judge(&facts, false), Verdict::Refuse(Reason::NoAccessList));
    }

    #[test]
    fn a_deny_or_unknown_entry_is_refused() {
        let facts =
            PipeFacts { entries: vec![entry(Who::System), Entry { who: Who::Me, allow: false }], ..good() };
        assert_eq!(judge(&facts, false), Verdict::Refuse(Reason::AccessListHasADenyOrUnknownEntry));
    }

    #[test]
    fn a_list_without_system_is_refused() {
        let facts = PipeFacts { entries: vec![entry(Who::Me)], ..good() };
        assert_eq!(judge(&facts, false), Verdict::Refuse(Reason::AccessListLacksSystem));
    }

    #[test]
    fn a_list_without_the_caller_is_refused() {
        let facts = PipeFacts { entries: vec![entry(Who::System)], ..good() };
        assert_eq!(judge(&facts, false), Verdict::Refuse(Reason::AccessListLacksTheCaller));
    }

    #[test]
    fn a_repeated_entry_is_refused() {
        for entries in [
            vec![entry(Who::System), entry(Who::System), entry(Who::Me)],
            vec![entry(Who::System), entry(Who::Me), entry(Who::Me)],
        ] {
            let facts = PipeFacts { entries, ..good() };
            assert_eq!(judge(&facts, false), Verdict::Refuse(Reason::AccessListRepeatsAnEntry));
        }
    }

    #[test]
    fn the_taken_name_of_run_49932355008_is_refused_on_both_clauses() {
        // Owner another account, an unprotected list with Administrators, Everyone, Anonymous.
        let facts = PipeFacts {
            owner: Who::Other,
            has_access_list: true,
            protected: false,
            entries: vec![
                entry(Who::System),
                entry(Who::Administrators),
                entry(Who::Other),
                entry(Who::Other),
                entry(Who::Other),
            ],
        };
        assert!(matches!(judge(&facts, true), Verdict::Refuse(_)));
        assert!(matches!(judge(&PipeFacts { protected: true, ..facts.clone() }, true), Verdict::Refuse(_)));
    }

    // ---- reading

    const ME: [u8; 28] =
        [1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 11, 0, 0, 0, 22, 0, 0, 0, 33, 0, 0, 0, 244, 1, 0, 0];
    const OTHER: [u8; 28] =
        [1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 11, 0, 0, 0, 22, 0, 0, 0, 33, 0, 0, 0, 245, 1, 0, 0];

    fn caller() -> Caller {
        Caller { sid: ME.to_vec(), elevated: false }
    }

    /// A self-relative descriptor made byte by byte: owner, a DACL of `entries` (type, SID).
    fn descriptor(owner: &[u8], protected: bool, entries: &[(u8, &[u8])]) -> Vec<u8> {
        let mut acl = vec![2, 0, 0, 0];
        acl.extend_from_slice(&u16::try_from(entries.len()).unwrap().to_le_bytes());
        acl.extend_from_slice(&[0, 0]);
        for (kind, sid) in entries {
            acl.extend_from_slice(&[*kind, 0]);
            acl.extend_from_slice(&u16::try_from(8 + sid.len()).unwrap().to_le_bytes());
            acl.extend_from_slice(&0x001f_01ffu32.to_le_bytes());
            acl.extend_from_slice(sid);
        }
        let size = u16::try_from(acl.len()).unwrap().to_le_bytes();
        acl[2] = size[0];
        acl[3] = size[1];
        let control: u16 = 0x8000 | 0x0004 | if protected { 0x1000 } else { 0 };
        let owner_at = 20u32;
        let dacl_at = owner_at + u32::try_from(owner.len()).unwrap();
        let mut bytes = vec![1, 0];
        bytes.extend_from_slice(&control.to_le_bytes());
        bytes.extend_from_slice(&owner_at.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&dacl_at.to_le_bytes());
        bytes.extend_from_slice(owner);
        bytes.extend_from_slice(&acl);
        bytes
    }

    #[test]
    fn a_descriptor_is_read_into_facts_and_the_facts_into_a_verdict() {
        let ok = descriptor(&ME, true, &[(0, &SID_SYSTEM), (0, &ME)]);
        let facts = facts_from_descriptor(&ok, &caller()).unwrap();
        assert_eq!(facts, good());
        assert_eq!(judge(&facts, false), Verdict::Trust);

        let elevated_start = descriptor(&SID_ADMINISTRATORS, true, &[(0, &SID_SYSTEM), (0, &ME)]);
        let facts = facts_from_descriptor(&elevated_start, &caller()).unwrap();
        assert_eq!(facts.owner, Who::Administrators);

        // The taken name: another owner, an unprotected list with the group, Everyone (S-1-1-0).
        let everyone = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        let taken = descriptor(
            &OTHER,
            false,
            &[(0, &SID_SYSTEM), (0, &SID_ADMINISTRATORS), (0, &ME), (0, &everyone)],
        );
        let facts = facts_from_descriptor(&taken, &caller()).unwrap();
        assert_eq!(facts.owner, Who::Other);
        assert!(!facts.protected);
        assert_eq!(facts.entries.len(), 4);

        let denied = descriptor(&ME, true, &[(0, &SID_SYSTEM), (1, &ME)]);
        let facts = facts_from_descriptor(&denied, &caller()).unwrap();
        assert_eq!(facts.entries, [entry(Who::System), Entry { who: Who::Me, allow: false }]);
    }

    #[test]
    fn a_descriptor_that_is_cut_short_or_not_a_descriptor_is_an_error_and_never_a_trust() {
        let ok = descriptor(&ME, true, &[(0, &SID_SYSTEM), (0, &ME)]);
        for length in [0, 5, 19, 20, 30, ok.len() - 1] {
            let result = facts_from_descriptor(&ok[..length], &caller());
            assert!(result.is_err(), "cut at {length}: {result:?}");
        }
        let mut not_relative = ok.clone();
        not_relative[3] = 0;
        assert!(facts_from_descriptor(&not_relative, &caller()).is_err());
        let mut revision = ok.clone();
        revision[0] = 2;
        assert!(facts_from_descriptor(&revision, &caller()).is_err());
        let mut no_owner = ok;
        no_owner[4..8].copy_from_slice(&0u32.to_le_bytes());
        assert!(facts_from_descriptor(&no_owner, &caller()).is_err());
    }

    #[test]
    fn a_descriptor_that_does_not_parse_says_whether_it_is_too_short_or_of_another_revision() {
        let ok = descriptor(&ME, true, &[(0, &SID_SYSTEM), (0, &ME)]);
        let short = facts_from_descriptor(&ok[..7], &caller()).unwrap_err();
        assert!(short.contains("only 7 bytes long"), "{short}");
        let mut zeros = ok.clone();
        zeros[0] = 0;
        let revision = facts_from_descriptor(&zeros, &caller()).unwrap_err();
        assert!(revision.contains("not of revision 1 (it says 0)"), "{revision}");
        // And neither is ever read as a descriptor that trusts.
        assert!(facts_from_descriptor(&[0u8; 60], &caller()).is_err());
    }

    /// A descriptor that says an access list is present but gives it no place: Windows reads that as
    /// a pipe that everybody may open. It is never read as a list.
    #[test]
    fn a_descriptor_with_a_dacl_present_and_no_dacl_is_a_pipe_without_an_access_list() {
        let mut bytes = vec![1, 0];
        bytes.extend_from_slice(&(0x8000u16 | 0x0004 | 0x1000).to_le_bytes());
        bytes.extend_from_slice(&20u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&ME);
        let facts = facts_from_descriptor(&bytes, &caller()).unwrap();
        assert!(!facts.has_access_list, "{facts:?}");
        assert!(facts.entries.is_empty());
        // The flag that says there is no access list at all is read the same way.
        bytes[2..4].copy_from_slice(&(0x8000u16 | 0x1000).to_le_bytes());
        let facts = facts_from_descriptor(&bytes, &caller()).unwrap();
        assert!(!facts.has_access_list);
    }

    #[test]
    fn the_caller_is_read_out_of_the_token_buffers() {
        let base = 0x1000usize;
        let mut buffer = Vec::new();
        let width = std::mem::size_of::<usize>();
        buffer.extend_from_slice(&(base + 2 * width).to_le_bytes());
        buffer.extend_from_slice(&vec![0u8; width]);
        buffer.extend_from_slice(&ME);
        assert_eq!(sid_from_token_user(&buffer, base), Some(ME.to_vec()));
        assert_eq!(sid_from_token_user(&buffer, base + 4096), None, "a pointer outside the buffer");
        assert_eq!(sid_from_token_user(&buffer[..width + 3], base), None);
        assert_eq!(elevated_from_token_elevation(&[1, 0, 0, 0]), Some(true));
        assert_eq!(elevated_from_token_elevation(&[0, 0, 0, 0]), Some(false));
        assert_eq!(elevated_from_token_elevation(&[1]), None);
        assert_eq!(sid_to_string(&ME).as_deref(), Some("S-1-5-21-11-22-33-500"));
        assert_eq!(sid_to_string(&SID_SYSTEM).as_deref(), Some("S-1-5-18"));
        assert_eq!(sid_to_string(&SID_ADMINISTRATORS).as_deref(), Some("S-1-5-32-544"));
    }

    // ---- finding

    #[test]
    fn a_socket_path_means_a_named_pipe_or_a_look_for_a_session() {
        assert_eq!(
            target_of(r"\\.\pipe\tnw-probe-hcsock"),
            Ok(PipeTarget::Exact("tnw-probe-hcsock".to_string()))
        );
        assert_eq!(
            target_of(&session_pipe_path("tw1a2b3c4d")),
            Ok(PipeTarget::Session("tw1a2b3c4d".to_string()))
        );
        assert_eq!(target_of(&session_pipe_path("default")), Ok(PipeTarget::Session("default".to_string())));
        for refused in
            [r"C:\x\y.sock", r"\\.\pipe\", r"\\.\pipe\a\b", r"\\.\pipe\herdr-core-*-.sock", r"\\.\pipe\a*b"]
        {
            assert!(target_of(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn pipes_of_the_shape_of_the_engine_are_the_candidates_for_a_session() {
        let pipes: Vec<String> = [
            "herdr-core-user-x-a.sock",
            "herdr-core-user-a.sock",
            "herdr-core-runneradmin-tw1a2b3c4d.sock",
            "herdr-core-tnwprobe-tw1a2b3c4d.sock",
            "herdr-core-runneradmin-tw1a2b3c4d.holder.0a1b2c3d.sock",
            "herdr-core-runneradmin-tw99999999.sock",
            "herdr-core--tw1a2b3c4d.sock",
            "herdr-core-tw1a2b3c4d.sock",
            "other-runneradmin-tw1a2b3c4d.sock",
            "dotnet-diagnostic-4068",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            candidates(&pipes, "tw1a2b3c4d"),
            [
                "herdr-core--tw1a2b3c4d.sock",
                "herdr-core-runneradmin-tw1a2b3c4d.sock",
                "herdr-core-tnwprobe-tw1a2b3c4d.sock"
            ]
        );
        assert!(candidates(&pipes, "default").is_empty());
        // The session `a` is not the session `x-a` of the same account, and the other way round.
        assert_eq!(candidates(&pipes, "a"), ["herdr-core-user-a.sock"]);
        assert_eq!(candidates(&pipes, "x-a"), ["herdr-core-user-x-a.sock"]);
    }

    #[test]
    fn a_trusted_pipe_is_not_used_while_another_candidate_is_busy() {
        use Outcome::*;
        assert_eq!(choose(&[Trusted]), Choice::Use(0));
        assert_eq!(choose(&[NotTheEngine, Trusted, Denied, Gone]), Choice::Use(1));
        assert_eq!(choose(&[Trusted, Busy]), Choice::Busy { a_pipe_passed: true });
        assert_eq!(choose(&[Busy, Trusted]), Choice::Busy { a_pipe_passed: true });
        assert_eq!(choose(&[Busy]), Choice::Busy { a_pipe_passed: false });
        assert_eq!(choose(&[NotTheEngine, Busy]), Choice::Busy { a_pipe_passed: false });
    }

    #[test]
    fn two_trusted_pipes_are_refused_busy_or_not() {
        use Outcome::*;
        assert_eq!(choose(&[Trusted, Trusted]), Choice::Ambiguous);
        assert_eq!(choose(&[Trusted, Busy, Trusted]), Choice::Ambiguous);
    }

    #[test]
    fn with_no_trusted_pipe_the_choice_counts_what_was_found() {
        use Outcome::*;
        assert_eq!(choose(&[]), Choice::NoneUsable { not_the_engine: 0, denied: 0 });
        assert_eq!(
            choose(&[NotTheEngine, Denied, Denied, Gone, Unopenable]),
            Choice::NoneUsable { not_the_engine: 1, denied: 2 }
        );
    }
}
