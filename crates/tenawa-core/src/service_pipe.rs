//! The pipe of the service on Windows (decisions 0102 and 0103): its name, and the rule that a
//! client applies to a pipe of that name before it writes a byte to it. Pure: nothing here touches
//! the computer, so every clause is tested on every operating system. What opens the pipe and reads
//! its security from the open handle is Windows-only code (`tenawa-win` reads the bytes, `tenawa`
//! opens the pipe).
//!
//! # The name
//!
//! `\\.\pipe\tenawa-<value>`, where the value is the random `service-pipe` value of the store (made
//! once, readable by this account only). A name built from public facts could be taken first by
//! another account. The name is treated like the value it holds: [`ServicePipeName`] prints that a
//! name is there and nothing else, and no error text of this module carries it.
//!
//! # The rule
//!
//! The service never runs elevated (decision 0102), so a pipe of its name is the service's only when
//! this account owns it and its access list is protected and holds exactly two entries, SYSTEM and
//! this account, each with full control and nothing else. There is **no Administrators branch**: an
//! Administrators-owned pipe under this name is not the service. This is not the rule for the
//! engine's pipe (`tenawa-engine`'s `pipe_trust`, which has such a branch, because the engine can
//! run elevated).

use crate::descriptor::{Descriptor, Who, is_full_control};
use std::fmt;

/// What every pipe of the service starts with.
const PIPE_FOLDER: &str = r"\\.\pipe\";
/// What follows the folder, before the value.
const NAME_PREFIX: &str = "tenawa-";

/// The name of the service's pipe: `\\.\pipe\tenawa-<value>`.
///
/// `Debug` says that a name is there and nothing else, there is no `Display` and no `Serialize`;
/// [`ServicePipeName::expose`] is for the one place that opens or creates the pipe.
#[derive(Clone, PartialEq, Eq)]
pub struct ServicePipeName(String);

impl ServicePipeName {
    /// The full path of the pipe, for the call that opens or creates it. Never log, store or
    /// return what this gives you.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ServicePipeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ServicePipeName([present])")
    }
}

/// The name of the pipe for the store's `service-pipe` value (its text, the `tnw_pipe_` and 32
/// hex digits). `None` when the text is empty or holds a character outside letters, digits and `_`:
/// such a value is not one the store makes, and it could end the name early or reach another
/// folder of the pipe namespace. The check is for the name's safety, not for the value's shape
/// (the store checks that).
pub fn service_pipe_name(value: &str) -> Option<ServicePipeName> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_') {
        return None;
    }
    Some(ServicePipeName(format!("{PIPE_FOLDER}{NAME_PREFIX}{value}")))
}

/// Why a pipe of the service's name is not the service of this account. No account names or SIDs:
/// the words go into messages that a person reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    NoAccessList,
    AccessListNotProtected,
    /// An entry that denies, or of a kind this reading does not know.
    AccessListHasADenyOrUnknownEntry,
    /// An entry for somebody besides SYSTEM and this account (a third entry).
    AccessListHasAThirdEntry,
    AccessListLacksSystem,
    AccessListLacksTheAccount,
    AccessListRepeatsAnEntry,
    /// SYSTEM's entry is there and is narrower than full control.
    SystemEntryIsNarrower,
    /// This account's entry is there and is narrower than full control.
    AccountEntryIsNarrower,
    OwnerIsAdministrators,
    OwnerIsSystem,
    OwnerIsAnotherAccount,
}

impl Refusal {
    /// The reason in words.
    pub fn describe(self) -> &'static str {
        match self {
            Refusal::NoAccessList => "it has no access list, so everybody may open it",
            Refusal::AccessListNotProtected => "its access list is not protected",
            Refusal::AccessListHasADenyOrUnknownEntry => {
                "its access list has an entry that is not an allow entry"
            }
            Refusal::AccessListHasAThirdEntry => {
                "its access list names somebody besides SYSTEM and this account"
            }
            Refusal::AccessListLacksSystem => "its access list does not name SYSTEM",
            Refusal::AccessListLacksTheAccount => "its access list does not name this account",
            Refusal::AccessListRepeatsAnEntry => "its access list repeats an entry",
            Refusal::SystemEntryIsNarrower => "its access list gives SYSTEM less than full control",
            Refusal::AccountEntryIsNarrower => "its access list gives this account less than full control",
            Refusal::OwnerIsAdministrators => "it is owned by the Administrators group, not by this account",
            Refusal::OwnerIsSystem => "it is owned by SYSTEM, not by this account",
            Refusal::OwnerIsAnotherAccount => "it is not owned by this account",
        }
    }
}

/// The verdict of the rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Trust,
    Refuse(Refusal),
}

/// The rule, applied to the descriptor read from the OPEN handle of the pipe (read as the caller:
/// `Who::Me` is the caller's own account).
pub fn judge_service_pipe(descriptor: &Descriptor) -> Verdict {
    // The access list first: it is what keeps other accounts from opening.
    if !descriptor.has_access_list {
        return Verdict::Refuse(Refusal::NoAccessList);
    }
    if !descriptor.protected {
        return Verdict::Refuse(Refusal::AccessListNotProtected);
    }
    if descriptor.entries.iter().any(|entry| !entry.allow) {
        return Verdict::Refuse(Refusal::AccessListHasADenyOrUnknownEntry);
    }
    if descriptor.entries.iter().any(|entry| matches!(entry.who, Who::Other | Who::Administrators)) {
        return Verdict::Refuse(Refusal::AccessListHasAThirdEntry);
    }
    let of = |who: Who| descriptor.entries.iter().filter(move |entry| entry.who == who);
    let (system, account) = (of(Who::System).count(), of(Who::Me).count());
    if system == 0 {
        return Verdict::Refuse(Refusal::AccessListLacksSystem);
    }
    if account == 0 {
        return Verdict::Refuse(Refusal::AccessListLacksTheAccount);
    }
    if system != 1 || account != 1 {
        return Verdict::Refuse(Refusal::AccessListRepeatsAnEntry);
    }
    if !of(Who::System).all(|entry| is_full_control(entry.mask)) {
        return Verdict::Refuse(Refusal::SystemEntryIsNarrower);
    }
    if !of(Who::Me).all(|entry| is_full_control(entry.mask)) {
        return Verdict::Refuse(Refusal::AccountEntryIsNarrower);
    }
    // Then the owner: the account, and nobody else (no Administrators branch).
    match descriptor.owner {
        Who::Me => Verdict::Trust,
        Who::Administrators => Verdict::Refuse(Refusal::OwnerIsAdministrators),
        Who::System => Verdict::Refuse(Refusal::OwnerIsSystem),
        Who::Other => Verdict::Refuse(Refusal::OwnerIsAnotherAccount),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptor::{Ace, FILE_ALL_ACCESS, GENERIC_ALL};

    fn entry(who: Who) -> Ace {
        Ace { who, allow: true, inherited: false, mask: FILE_ALL_ACCESS }
    }

    /// What the rule trusts: the account owns it, protected, SYSTEM and the account with full control.
    fn the_service() -> Descriptor {
        Descriptor {
            owner: Who::Me,
            has_access_list: true,
            protected: true,
            entries: vec![entry(Who::System), entry(Who::Me)],
        }
    }

    fn with(change: impl FnOnce(&mut Descriptor)) -> Descriptor {
        let mut descriptor = the_service();
        change(&mut descriptor);
        descriptor
    }

    fn refused(descriptor: &Descriptor) -> Refusal {
        match judge_service_pipe(descriptor) {
            Verdict::Refuse(reason) => reason,
            Verdict::Trust => panic!("trusted: {descriptor:?}"),
        }
    }

    #[test]
    fn the_name_is_the_pipe_folder_the_prefix_and_the_value() {
        let name = service_pipe_name("tnw_pipe_00112233445566778899aabbccddeeff").unwrap();
        assert_eq!(name.expose(), r"\\.\pipe\tenawa-tnw_pipe_00112233445566778899aabbccddeeff");
    }

    #[test]
    fn a_value_that_could_end_the_name_early_or_leave_the_pipe_folder_makes_no_name() {
        for value in ["", "a\\b", "a/b", "a b", "a.b", "a*b", "a\0b", "../x", "tnw_pipe_ü"] {
            assert!(service_pipe_name(value).is_none(), "{value:?}");
        }
    }

    #[test]
    fn the_name_is_in_no_debug_output() {
        let name = service_pipe_name("tnw_pipe_deadbeefdeadbeefdeadbeefdeadbeef").unwrap();
        let shown = format!("{name:?} {:?} {:#?}", Some(&name), name);
        assert!(
            !shown.contains("deadbeef") && !shown.contains("tenawa-") && !shown.contains("pipe\\"),
            "{shown}"
        );
        assert!(shown.contains("present"), "{shown}");
    }

    #[test]
    fn a_pipe_that_the_account_owns_with_exactly_system_and_the_account_is_trusted() {
        assert_eq!(judge_service_pipe(&the_service()), Verdict::Trust);
        // The order of the entries does not matter, and neither does whether full control is
        // written as the specific rights or as the generic "all".
        let reversed = with(|d| d.entries.reverse());
        assert_eq!(judge_service_pipe(&reversed), Verdict::Trust);
        let generic = with(|d| d.entries.iter_mut().for_each(|e| e.mask = GENERIC_ALL));
        assert_eq!(judge_service_pipe(&generic), Verdict::Trust);
        // Whether an entry was inherited does not matter to the rule (the list is protected).
        let inherited = with(|d| d.entries.iter_mut().for_each(|e| e.inherited = true));
        assert_eq!(judge_service_pipe(&inherited), Verdict::Trust);
    }

    #[test]
    fn no_access_list_is_refused() {
        let d = with(|d| {
            d.has_access_list = false;
            d.entries.clear();
        });
        assert_eq!(refused(&d), Refusal::NoAccessList);
    }

    #[test]
    fn a_list_that_inherits_is_refused() {
        assert_eq!(refused(&with(|d| d.protected = false)), Refusal::AccessListNotProtected);
    }

    #[test]
    fn a_deny_entry_is_refused() {
        let d = with(|d| d.entries.push(Ace { allow: false, ..entry(Who::Other) }));
        assert_eq!(refused(&d), Refusal::AccessListHasADenyOrUnknownEntry);
        let on_the_account = with(|d| d.entries[1].allow = false);
        assert_eq!(refused(&on_the_account), Refusal::AccessListHasADenyOrUnknownEntry);
    }

    #[test]
    fn a_third_entry_is_refused_whoever_it_is_for() {
        for who in [Who::Other, Who::Administrators] {
            let d = with(|d| d.entries.push(entry(who)));
            assert_eq!(refused(&d), Refusal::AccessListHasAThirdEntry, "{who:?}");
        }
    }

    #[test]
    fn a_list_without_system_or_without_the_account_is_refused() {
        assert_eq!(
            refused(&with(|d| {
                d.entries.remove(0);
            })),
            Refusal::AccessListLacksSystem
        );
        assert_eq!(
            refused(&with(|d| {
                d.entries.remove(1);
            })),
            Refusal::AccessListLacksTheAccount
        );
    }

    #[test]
    fn a_repeated_entry_is_refused() {
        assert_eq!(refused(&with(|d| d.entries.push(entry(Who::Me)))), Refusal::AccessListRepeatsAnEntry);
        assert_eq!(refused(&with(|d| d.entries.push(entry(Who::System)))), Refusal::AccessListRepeatsAnEntry);
    }

    #[test]
    fn an_entry_that_is_narrower_than_full_control_is_refused() {
        let narrower_account = with(|d| d.entries[1].mask = 0x0012_019f);
        assert_eq!(refused(&narrower_account), Refusal::AccountEntryIsNarrower);
        let narrower_system = with(|d| d.entries[0].mask = FILE_ALL_ACCESS & !1);
        assert_eq!(refused(&narrower_system), Refusal::SystemEntryIsNarrower);
        let none = with(|d| d.entries[1].mask = 0);
        assert_eq!(refused(&none), Refusal::AccountEntryIsNarrower);
        // The specific rights without the standard ones (no right to read or change the security,
        // to delete, or to take the owner) are not full control either, for either entry.
        let no_standard_rights = with(|d| d.entries[1].mask = FILE_ALL_ACCESS & 0x0000_FFFF);
        assert_eq!(refused(&no_standard_rights), Refusal::AccountEntryIsNarrower);
        let system_without_them = with(|d| d.entries[0].mask = FILE_ALL_ACCESS & 0x0000_FFFF);
        assert_eq!(refused(&system_without_them), Refusal::SystemEntryIsNarrower);
    }

    #[test]
    fn an_owner_other_than_the_account_is_refused_and_administrators_is_no_exception() {
        assert_eq!(refused(&with(|d| d.owner = Who::Administrators)), Refusal::OwnerIsAdministrators);
        assert_eq!(refused(&with(|d| d.owner = Who::System)), Refusal::OwnerIsSystem);
        assert_eq!(refused(&with(|d| d.owner = Who::Other)), Refusal::OwnerIsAnotherAccount);
    }

    #[test]
    fn every_reason_has_words_that_name_no_account() {
        let all = [
            Refusal::NoAccessList,
            Refusal::AccessListNotProtected,
            Refusal::AccessListHasADenyOrUnknownEntry,
            Refusal::AccessListHasAThirdEntry,
            Refusal::AccessListLacksSystem,
            Refusal::AccessListLacksTheAccount,
            Refusal::AccessListRepeatsAnEntry,
            Refusal::SystemEntryIsNarrower,
            Refusal::AccountEntryIsNarrower,
            Refusal::OwnerIsAdministrators,
            Refusal::OwnerIsSystem,
            Refusal::OwnerIsAnotherAccount,
        ];
        let words: std::collections::BTreeSet<&str> = all.iter().map(|reason| reason.describe()).collect();
        assert_eq!(words.len(), all.len(), "each reason says something of its own");
        for text in &words {
            assert!(!text.contains("S-1-"), "{text}");
        }
    }
}
