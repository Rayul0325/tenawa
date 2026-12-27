//! Whether a folder or a file of the store is the account's alone on Windows (decision 0101): the
//! rule, the words a refusal says, and the descriptor that makes a folder or file that way.
//! Nothing here touches the computer: `winfs.rs` reads the facts from an open handle and does the
//! repairing, so that every clause is tested on every platform.
//!
//! The rule, applied each time the store is opened to the folders and then to the files in them:
//!
//! 1. a reparse point (a junction, a link) is refused, never followed;
//! 2. no access list at all (FAT, some network folders) reads as "everybody": refused;
//! 3. the owner is the account itself: fine when the access list is exactly SYSTEM and the account
//!    (each once, both allowing) and is protected; otherwise repaired (the list is rewritten);
//! 4. the owner is the Administrators group (what an elevated process makes by default, and what a
//!    file written into a protected folder the ordinary way has): the account's own when, and only
//!    when, the list is exactly SYSTEM and the account. The flag that says an entry was inherited
//!    is not what is gone by: on the first Windows run a file written into the store's folder
//!    got exactly that list, with its entries not flagged as inherited and its list not
//!    protected. The owner is taken back. A wider list is refused, with what to do;
//! 5. any other owner (SYSTEM, another account, any other group) is refused.
//!
//! An administrator can always take ownership of anything: that is accepted, as root is on Unix.

use std::fmt::Write as _;
use std::io;
use tenawa_core::descriptor::{Ace, Caller, Descriptor, Who, read_descriptor_on_itself};

/// What is read from an open folder or file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Facts {
    pub descriptor: Descriptor,
    /// Whether the object is a reparse point (`FILE_ATTRIBUTE_REPARSE_POINT`).
    pub reparse_point: bool,
}

/// Why a folder or file is not the account's alone, and is made so by writing its descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wide {
    /// The access list holds somebody else, a deny entry, a repeat, or lacks one of the two.
    TheList,
    /// The list is right but inherits from the folder above, so a change there would reach it.
    NotProtected,
}

/// Why a folder or file is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    ReparsePoint,
    NoAccessList,
    /// SYSTEM, another account or another group owns it.
    OwnedByAnother,
    /// The Administrators group owns it and its list names more than SYSTEM and the account.
    AdministratorsOwnWithAWiderList,
}

/// The verdict of the rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The account's alone.
    Mine,
    /// The account's own, but its list is wider than it should be: rewrite the descriptor.
    MineButWide(Wide),
    /// Owned by the Administrators group with exactly the right list: take the owner back (and
    /// write the descriptor, so that the list is protected too).
    AdministratorsWithExactList,
    Refuse(Refusal),
}

/// Whether the list is exactly SYSTEM and the account, once each, both allowing. Whether an entry
/// was set on the object or only inherited does not matter here.
fn list_is_exact(entries: &[Ace]) -> bool {
    let allowing = |who: Who| entries.iter().filter(|ace| ace.allow && ace.who == who).count();
    entries.len() == 2 && allowing(Who::System) == 1 && allowing(Who::Me) == 1
}

/// The rule.
pub(crate) fn judge(facts: &Facts) -> Verdict {
    if facts.reparse_point {
        return Verdict::Refuse(Refusal::ReparsePoint);
    }
    let descriptor = &facts.descriptor;
    if !descriptor.has_access_list {
        return Verdict::Refuse(Refusal::NoAccessList);
    }
    let exact = list_is_exact(&descriptor.entries);
    match descriptor.owner {
        Who::Me if !exact => Verdict::MineButWide(Wide::TheList),
        Who::Me if !descriptor.protected => Verdict::MineButWide(Wide::NotProtected),
        Who::Me => Verdict::Mine,
        Who::Administrators if exact => Verdict::AdministratorsWithExactList,
        Who::Administrators => Verdict::Refuse(Refusal::AdministratorsOwnWithAWiderList),
        Who::System | Who::Other => Verdict::Refuse(Refusal::OwnedByAnother),
    }
}

/// The rights that let their holder change what a file or folder is: write or add in it
/// (`FILE_WRITE_DATA`/`ADD_FILE`, `FILE_APPEND_DATA`/`ADD_SUBDIRECTORY`), delete it or something
/// in it (`DELETE`, `FILE_DELETE_CHILD`), change its list or its owner (`WRITE_DAC`,
/// `WRITE_OWNER`), and the two generic rights that stand for them (`GENERIC_WRITE`,
/// `GENERIC_ALL`).
const WRITING: u32 = 0x2 | 0x4 | 0x40 | 0x0001_0000 | 0x0004_0000 | 0x0008_0000 | 0x4000_0000 | 0x1000_0000;

/// Whether an account other than this one, the system and the Administrators group may write what
/// the descriptor is of. This is not the rule of the store's own files ([`judge`]): others may read
/// (a program folder is often open for that). `None` when an entry is of a kind that is not read,
/// so that it cannot be told. Without an access list everybody may; an owner that is somebody else
/// may always give itself the right. A deny entry takes nothing back here (it errs towards "yes",
/// so a "yes" means "may be able to").
pub(crate) fn writable_by_others(descriptor: &Descriptor) -> Option<bool> {
    if !descriptor.has_access_list || descriptor.owner == Who::Other {
        return Some(true);
    }
    let others = || descriptor.entries.iter().filter(|ace| ace.who == Who::Other);
    if others().any(|ace| ace.allow && ace.mask & WRITING != 0) {
        return Some(true);
    }
    // (An entry of a kind the reader does not know reads as "does not allow", with no mask.)
    if others().any(|ace| !ace.allow && ace.mask == 0) {
        return None;
    }
    Some(false)
}

/// [`writable_by_others`] of a descriptor's bytes, as they apply to the object itself: entries
/// that only what is made inside inherits are not looked at (what is made there has its own list,
/// which is judged when it is asked about), and Windows' installer service is the system
/// ([`read_descriptor_on_itself`]).
pub(crate) fn writable_by_others_of(bytes: &[u8], caller: &Caller) -> Result<Option<bool>, String> {
    Ok(writable_by_others(&read_descriptor_on_itself(bytes, caller)?))
}

fn kind(who: Who) -> &'static str {
    match who {
        Who::Me => "this account",
        Who::System => "SYSTEM",
        Who::Administrators => "the Administrators group",
        Who::Other => "another account or group",
    }
}

/// The facts in words that name kinds and counts and no account, for a message that says what was
/// found.
pub(crate) fn describe(facts: &Facts) -> String {
    let descriptor = &facts.descriptor;
    let mut text = format!("owner: {}", kind(descriptor.owner));
    if facts.reparse_point {
        text.push_str("; a reparse point");
    }
    if !descriptor.has_access_list {
        text.push_str("; no access list");
        return text;
    }
    let _ = write!(
        text,
        "; access list: {} {} ({})",
        descriptor.entries.len(),
        if descriptor.entries.len() == 1 { "entry" } else { "entries" },
        if descriptor.protected { "protected" } else { "inherits" },
    );
    for ace in &descriptor.entries {
        let _ = write!(
            text,
            "; {} {} {}",
            if ace.allow { "allows" } else { "denies or unknown for" },
            kind(ace.who),
            if ace.inherited { "(inherited)" } else { "(set here)" },
        );
    }
    text
}

impl Refusal {
    /// What was found and what to do about it.
    pub(crate) fn message(self, facts: &Facts) -> String {
        let found = describe(facts);
        match self {
            Refusal::ReparsePoint => format!(
                "it is a link or junction, which tenawa does not follow ({found}). Remove it and let tenawa make the folder or file itself"
            ),
            Refusal::NoAccessList => format!(
                "this file system keeps no access list for it, so everybody may reach it ({found}). Point tenawa at a folder on an NTFS drive with TENAWA_DATA_DIR and TENAWA_CONFIG_DIR"
            ),
            Refusal::OwnedByAnother => format!(
                "it is not owned by this account or by the Administrators group ({found}). If it is yours, take the owner back (an elevated `takeown` or the Security tab of its properties) and narrow its list to SYSTEM and this account; if it is not, move it away"
            ),
            Refusal::AdministratorsOwnWithAWiderList => format!(
                "the Administrators group owns it and its list names more than SYSTEM and this account ({found}). If it is yours, take the owner back (an elevated `takeown`) and narrow the list to SYSTEM and this account, then open tenawa again; if it is not, move it away"
            ),
        }
    }
}

/// What a handle is opened for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rights {
    /// To read the owner and the list.
    Look,
    /// To rewrite the list of an object the account owns.
    Narrow,
    /// To rewrite the list and give the object back to the account.
    TakeBack,
}

/// An open folder or file: what [`protect_with`] reads from it and writes to it.
pub(crate) trait Object {
    fn facts(&self) -> io::Result<Facts>;
    /// Write the descriptor of the account's alone onto it, and with it the owner when
    /// `take_back`.
    fn write(&self, take_back: bool) -> io::Result<()>;
}

fn refused(why: Refusal, facts: &Facts) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, why.message(facts))
}

/// Make sure the folder or file that `open` opens is the account's alone: look, and repair what
/// is the account's own or the Administrators group's with exactly the right list, and refuse
/// the rest. Something that is not there is left alone.
///
/// What is changed is judged again on the handle that changes it (the object may have changed
/// between the two opens), and judged once more afterwards: the repair must have made it the
/// account's alone, or it is an error that says what is left. The Windows calls are behind
/// [`Object`], so that this order is tested wherever the tests run.
pub(crate) fn protect_with<O: Object>(mut open: impl FnMut(Rights) -> io::Result<O>) -> io::Result<()> {
    let looked = match open(Rights::Look) {
        Ok(object) => object,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "it cannot be looked at ({error}): it is probably another account's. If it is yours, take the owner back (an elevated `takeown`) and narrow its list to SYSTEM and this account; if it is not, move it away"
                ),
            ));
        }
        Err(error) => return Err(error),
    };
    let facts = looked.facts()?;
    let rights = match judge(&facts) {
        Verdict::Mine => return Ok(()),
        Verdict::Refuse(why) => return Err(refused(why, &facts)),
        Verdict::MineButWide(_) => Rights::Narrow,
        Verdict::AdministratorsWithExactList => Rights::TakeBack,
    };
    drop(looked);
    let changing = open(rights).map_err(|error| {
        io::Error::other(format!(
            "it is not the account's alone and cannot be opened to be repaired ({error}): {}",
            describe(&facts)
        ))
    })?;
    let facts = changing.facts()?;
    let take_back = match judge(&facts) {
        Verdict::Mine => return Ok(()),
        Verdict::Refuse(why) => return Err(refused(why, &facts)),
        Verdict::MineButWide(_) => false,
        Verdict::AdministratorsWithExactList => true,
    };
    changing
        .write(take_back)
        .map_err(|error| io::Error::other(format!("the repair failed ({error}): {}", describe(&facts))))?;
    let after = changing.facts()?;
    match judge(&after) {
        Verdict::Mine => Ok(()),
        _ => Err(io::Error::other(format!(
            "after the repair it is still not the account's alone: {}",
            describe(&after)
        ))),
    }
}

/// The UTF-16 units of a path ended with the NUL a Windows call wants. A NUL inside the path is
/// refused: the call would read the path as ending there and act on another one.
pub(crate) fn nul_terminated(units: impl IntoIterator<Item = u16>) -> io::Result<Vec<u16>> {
    let mut wide: Vec<u16> = units.into_iter().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the path has a NUL in it"));
    }
    wide.push(0);
    Ok(wide)
}

/// Whether something that is there where a folder should be is no folder: a file. A link (or
/// junction) is left to the rule, which refuses it.
pub(crate) fn is_a_file_where_a_folder_should_be(is_folder: bool, is_link: bool) -> bool {
    !is_folder && !is_link
}

/// What a descriptor has to say to make a folder or file the account's alone: the owner is the
/// account, the list does not inherit and holds SYSTEM and the account with full control. A
/// folder's entries are inherited by what is made in it (`OICI`), a file's are not.
///
/// `account` is the account's SID in text form (`S-1-5-21-...`), the one thing here that is not a
/// constant.
pub(crate) fn sddl(account: &str, folder: bool) -> String {
    let flags = if folder { "OICI" } else { "" };
    format!("O:{account}D:P(A;{flags};FA;;;S-1-5-18)(A;{flags};FA;;;{account})")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tenawa_core::descriptor::{SID_ADMINISTRATORS, SID_SYSTEM, read_descriptor};

    fn ace(who: Who, inherited: bool) -> Ace {
        Ace { who, allow: true, inherited, mask: tenawa_core::descriptor::FILE_ALL_ACCESS }
    }

    /// What every verdict test starts from: a file or folder that is the account's alone.
    fn mine() -> Facts {
        Facts {
            descriptor: Descriptor {
                owner: Who::Me,
                has_access_list: true,
                protected: true,
                entries: vec![ace(Who::System, false), ace(Who::Me, false)],
            },
            reparse_point: false,
        }
    }

    fn with(change: impl FnOnce(&mut Facts)) -> Facts {
        let mut facts = mine();
        change(&mut facts);
        facts
    }

    #[test]
    fn others_may_write_only_where_an_entry_or_the_owner_says_so() {
        let other = |mask: u32| Ace { who: Who::Other, allow: true, inherited: false, mask };
        let with_entry = |ace: Ace| with(|facts| facts.descriptor.entries.push(ace)).descriptor;
        assert_eq!(writable_by_others(&mine().descriptor), Some(false));
        // Reading and running (`FILE_GENERIC_READ | FILE_GENERIC_EXECUTE`) is not writing.
        assert_eq!(writable_by_others(&with_entry(other(0x0012_00a9))), Some(false));
        for bit in [0x2, 0x4, 0x40, 0x1_0000, 0x4_0000, 0x8_0000, 0x4000_0000, 0x1000_0000] {
            assert_eq!(writable_by_others(&with_entry(other(bit))), Some(true), "{bit:#x}");
        }
        for who in [Who::Me, Who::System, Who::Administrators] {
            let facts = with(|facts| facts.descriptor.owner = who);
            assert_eq!(writable_by_others(&facts.descriptor), Some(false), "{who:?}");
        }
        let owned = with(|facts| facts.descriptor.owner = Who::Other);
        assert_eq!(writable_by_others(&owned.descriptor), Some(true));
        let open_to_all = with(|facts| {
            facts.descriptor.has_access_list = false;
            facts.descriptor.entries.clear();
        });
        assert_eq!(writable_by_others(&open_to_all.descriptor), Some(true));
        let unread = Ace { allow: false, ..other(0) };
        assert_eq!(writable_by_others(&with_entry(unread)), None);
    }

    // ---- who else can write, asked of the bytes a folder of Windows has

    const ME: [u8; 28] =
        [1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 11, 0, 0, 0, 22, 0, 0, 0, 33, 0, 0, 0, 244, 1, 0, 0];
    /// `S-1-5-32-545`, the ordinary users of the computer.
    const USERS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 33, 2, 0, 0];
    /// `S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464`.
    const INSTALLER: [u8; 32] = [
        1, 6, 0, 0, 0, 0, 0, 5, 80, 0, 0, 0, 181, 137, 251, 56, 25, 132, 194, 203, 92, 108, 35, 109, 87, 0,
        119, 110, 192, 2, 100, 135,
    ];
    /// Another service account: the same but for the last number.
    const OTHER_SERVICE: [u8; 32] = [
        1, 6, 0, 0, 0, 0, 0, 5, 80, 0, 0, 0, 181, 137, 251, 56, 25, 132, 194, 203, 92, 108, 35, 109, 87, 0,
        119, 110, 193, 2, 100, 135,
    ];
    // The flags of an entry.
    const OBJECTS: u8 = 0x01;
    const CONTAINERS: u8 = 0x02;
    const INHERIT_ONLY: u8 = 0x08;
    const INHERITED: u8 = 0x10;
    const FULL: u32 = 0x001f_01ff;

    /// The bytes of a self-relative descriptor: an owner, and a list of allowing entries (flags,
    /// mask, SID).
    fn bytes(owner: &[u8], entries: &[(u8, u32, &[u8])]) -> Vec<u8> {
        let mut list = Vec::new();
        for (flags, mask, sid) in entries {
            list.extend_from_slice(&[0, *flags]);
            list.extend_from_slice(&u16::try_from(8 + sid.len()).unwrap().to_le_bytes());
            list.extend_from_slice(&mask.to_le_bytes());
            list.extend_from_slice(sid);
        }
        let mut acl = vec![2, 0];
        acl.extend_from_slice(&u16::try_from(8 + list.len()).unwrap().to_le_bytes());
        acl.extend_from_slice(&u16::try_from(entries.len()).unwrap().to_le_bytes());
        acl.extend_from_slice(&[0, 0]);
        acl.extend_from_slice(&list);
        // Revision 1; self-relative with a list; the owner after the header, then the list.
        let mut all = vec![1, 0, 0x04, 0x80];
        all.extend_from_slice(&20u32.to_le_bytes());
        all.extend_from_slice(&[0; 8]);
        all.extend_from_slice(&(20 + u32::try_from(owner.len()).unwrap()).to_le_bytes());
        all.extend_from_slice(owner);
        all.extend_from_slice(&acl);
        all
    }

    fn others(owner: &[u8], entries: &[(u8, u32, &[u8])]) -> Option<bool> {
        let caller = Caller { sid: ME.to_vec(), elevated: false };
        writable_by_others_of(&bytes(owner, entries), &caller).unwrap()
    }

    #[test]
    fn an_entry_that_only_what_is_made_inside_inherits_gives_nothing_on_the_folder() {
        let only_inside = OBJECTS | CONTAINERS | INHERIT_ONLY;
        assert_eq!(
            others(&SID_ADMINISTRATORS, &[(0, FULL, &SID_SYSTEM), (only_inside, FULL, &USERS)]),
            Some(false)
        );
    }

    #[test]
    fn users_with_a_right_to_write_on_the_folder_itself_are_others_that_can_write() {
        // As `ProgramData` has it: to add files and folders, inherited by folders, on this one too.
        assert_eq!(
            others(&SID_ADMINISTRATORS, &[(0, FULL, &SID_SYSTEM), (CONTAINERS, 0x6, &USERS)]),
            Some(true)
        );
    }

    #[test]
    fn the_installer_service_of_windows_counts_as_the_system_as_holder_and_as_owner() {
        // An entry of it, and then it as the owner too: as the folders of installed programs.
        let holds: &[(u8, u32, &[u8])] = &[(INHERITED, FULL, &INSTALLER), (INHERITED, FULL, &SID_SYSTEM)];
        assert_eq!(others(&SID_ADMINISTRATORS, holds), Some(false));
        assert_eq!(others(&INSTALLER, holds), Some(false));
    }

    // ---- the reading of tenawa's own files is not loosened by that of the question above

    /// The verdict of the store's own rule on the bytes of a protected folder of this account.
    fn own_rule(entries: &[(u8, u32, &[u8])]) -> Verdict {
        let mut bytes = bytes(&ME, entries);
        // `SE_DACL_PROTECTED` (0x1000 of the control word).
        bytes[3] |= 0x10;
        let caller = Caller { sid: ME.to_vec(), elevated: false };
        let descriptor = read_descriptor(&bytes, &caller).unwrap();
        judge(&Facts { descriptor, reparse_point: false })
    }

    #[test]
    fn a_folder_of_tenawas_whose_only_wide_entry_is_for_what_is_made_inside_is_still_wide() {
        let only_inside = OBJECTS | CONTAINERS | INHERIT_ONLY;
        assert_eq!(
            own_rule(&[(0, FULL, &SID_SYSTEM), (0, FULL, &ME), (only_inside, FULL, &USERS)]),
            Verdict::MineButWide(Wide::TheList)
        );
    }

    #[test]
    fn for_tenawas_own_files_the_installer_service_is_somebody_else() {
        assert_eq!(own_rule(&[(0, FULL, &INSTALLER), (0, FULL, &ME)]), Verdict::MineButWide(Wide::TheList));
    }

    #[test]
    fn another_service_account_is_somebody_else() {
        assert_eq!(others(&SID_ADMINISTRATORS, &[(0, FULL, &OTHER_SERVICE)]), Some(true));
        assert_eq!(others(&OTHER_SERVICE, &[(0, FULL, &SID_SYSTEM)]), Some(true));
    }

    #[test]
    fn a_folder_or_file_that_is_the_accounts_alone_is_mine() {
        assert_eq!(judge(&mine()), Verdict::Mine);
        // The order of the two entries is nothing.
        let swapped = with(|facts| facts.descriptor.entries.reverse());
        assert_eq!(judge(&swapped), Verdict::Mine);
    }

    #[test]
    fn a_reparse_point_is_refused_whatever_else_is_right() {
        let facts = with(|facts| facts.reparse_point = true);
        assert_eq!(judge(&facts), Verdict::Refuse(Refusal::ReparsePoint));
    }

    #[test]
    fn a_missing_access_list_reads_as_wide_and_is_refused_for_every_owner() {
        for owner in [Who::Me, Who::Administrators] {
            let facts = with(|facts| {
                facts.descriptor.owner = owner;
                facts.descriptor.has_access_list = false;
                facts.descriptor.entries.clear();
            });
            assert_eq!(judge(&facts), Verdict::Refuse(Refusal::NoAccessList), "{owner:?}");
        }
    }

    #[test]
    fn an_owner_that_is_another_account_is_refused() {
        let facts = with(|facts| facts.descriptor.owner = Who::Other);
        assert_eq!(judge(&facts), Verdict::Refuse(Refusal::OwnedByAnother));
    }

    #[test]
    fn an_owner_that_is_system_is_refused() {
        let facts = with(|facts| facts.descriptor.owner = Who::System);
        assert_eq!(judge(&facts), Verdict::Refuse(Refusal::OwnedByAnother));
    }

    #[test]
    fn an_entry_for_everyone_on_my_own_object_is_repaired() {
        let facts = with(|facts| facts.descriptor.entries.push(ace(Who::Other, false)));
        assert_eq!(judge(&facts), Verdict::MineButWide(Wide::TheList));
    }

    #[test]
    fn a_list_without_system_is_repaired_when_it_is_mine() {
        let facts =
            with(|facts| facts.descriptor.entries = vec![ace(Who::Me, false), ace(Who::Other, false)]);
        assert_eq!(judge(&facts), Verdict::MineButWide(Wide::TheList));
    }

    #[test]
    fn a_list_without_the_account_is_repaired_when_it_is_mine() {
        let facts =
            with(|facts| facts.descriptor.entries = vec![ace(Who::System, false), ace(Who::Other, false)]);
        assert_eq!(judge(&facts), Verdict::MineButWide(Wide::TheList));
    }

    #[test]
    fn a_deny_entry_makes_the_list_not_exact() {
        let facts = with(|facts| {
            facts.descriptor.entries =
                vec![ace(Who::System, false), Ace { allow: false, ..ace(Who::Me, false) }]
        });
        assert_eq!(judge(&facts), Verdict::MineButWide(Wide::TheList));
    }

    #[test]
    fn a_repeated_entry_makes_the_list_not_exact() {
        let facts =
            with(|facts| facts.descriptor.entries = vec![ace(Who::System, false), ace(Who::System, false)]);
        assert_eq!(judge(&facts), Verdict::MineButWide(Wide::TheList));
    }

    #[test]
    fn a_right_list_that_inherits_is_made_protected() {
        let facts = with(|facts| {
            facts.descriptor.protected = false;
            facts.descriptor.entries = vec![ace(Who::System, true), ace(Who::Me, true)];
        });
        assert_eq!(judge(&facts), Verdict::MineButWide(Wide::NotProtected));
    }

    #[test]
    fn an_owner_that_is_administrators_with_exactly_the_right_list_is_taken_back() {
        // Set on the object itself, and protected.
        let explicit = with(|facts| facts.descriptor.owner = Who::Administrators);
        assert_eq!(judge(&explicit), Verdict::AdministratorsWithExactList);
        // Only inherited from the folder, as a file written in a protected folder has it.
        let inherited = with(|facts| {
            facts.descriptor.owner = Who::Administrators;
            facts.descriptor.protected = false;
            facts.descriptor.entries = vec![ace(Who::System, true), ace(Who::Me, true)];
        });
        assert_eq!(judge(&inherited), Verdict::AdministratorsWithExactList);
    }

    #[test]
    fn an_owner_that_is_administrators_with_a_wider_list_is_refused_and_the_words_say_what_to_do() {
        for extra in [Who::Other, Who::Administrators] {
            let facts = with(|facts| {
                facts.descriptor.owner = Who::Administrators;
                facts.descriptor.entries.push(ace(extra, true));
            });
            assert_eq!(judge(&facts), Verdict::Refuse(Refusal::AdministratorsOwnWithAWiderList), "{extra:?}");
        }
        let facts = with(|facts| {
            facts.descriptor.owner = Who::Administrators;
            facts.descriptor.entries.push(ace(Who::Other, true));
        });
        let words = Refusal::AdministratorsOwnWithAWiderList.message(&facts);
        assert!(words.contains("take the owner back") && words.contains("narrow the list"), "{words}");
        assert!(words.contains("owner: the Administrators group") && words.contains("3 entries"), "{words}");
    }

    #[test]
    fn every_refusal_says_what_was_found_and_what_to_do_and_names_no_account() {
        let facts = with(|facts| facts.descriptor.owner = Who::Other);
        for refusal in [
            Refusal::ReparsePoint,
            Refusal::NoAccessList,
            Refusal::OwnedByAnother,
            Refusal::AdministratorsOwnWithAWiderList,
        ] {
            let words = refusal.message(&facts);
            assert!(words.contains("owner: another account or group"), "{refusal:?}: {words}");
            assert!(words.contains("entries") || words.contains("entry"), "{refusal:?}: {words}");
            assert!(!words.contains("S-1-"), "{words}");
        }
    }

    #[test]
    fn the_descriptor_that_makes_a_folder_or_file_the_accounts_alone_is_written_as_text() {
        let account = "S-1-5-21-1-2-3-1001";
        assert_eq!(
            sddl(account, true),
            "O:S-1-5-21-1-2-3-1001D:P(A;OICI;FA;;;S-1-5-18)(A;OICI;FA;;;S-1-5-21-1-2-3-1001)"
        );
        assert_eq!(
            sddl(account, false),
            "O:S-1-5-21-1-2-3-1001D:P(A;;FA;;;S-1-5-18)(A;;FA;;;S-1-5-21-1-2-3-1001)"
        );
    }

    // ---- protect_with

    use std::cell::RefCell;
    use std::rc::Rc;

    /// What a fake object saw: the rights it was opened with and what was written to it.
    #[derive(Default)]
    struct Seen {
        opened: Vec<Rights>,
        written: Vec<bool>,
    }

    struct Fake {
        /// What `facts` answers on this open, call by call (the last answer repeats).
        answers: Vec<Facts>,
        called: RefCell<usize>,
        seen: Rc<RefCell<Seen>>,
    }

    impl Object for Fake {
        fn facts(&self) -> io::Result<Facts> {
            let mut called = self.called.borrow_mut();
            let at = (*called).min(self.answers.len() - 1);
            *called += 1;
            Ok(self.answers[at].clone())
        }
        fn write(&self, take_back: bool) -> io::Result<()> {
            self.seen.borrow_mut().written.push(take_back);
            Ok(())
        }
    }

    /// Run `protect_with` over fakes: the facts each open answers, one list per open.
    fn protect(opens: Vec<Vec<Facts>>) -> (io::Result<()>, Seen) {
        let seen = Rc::new(RefCell::new(Seen::default()));
        let mut opens = opens.into_iter();
        let result = protect_with(|rights| {
            seen.borrow_mut().opened.push(rights);
            match opens.next() {
                Some(answers) => Ok(Fake { answers, called: RefCell::new(0), seen: Rc::clone(&seen) }),
                None => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            }
        });
        let seen = Rc::try_unwrap(seen).ok().unwrap().into_inner();
        (result, seen)
    }

    fn wide() -> Facts {
        with(|facts| facts.descriptor.entries.push(ace(Who::Other, false)))
    }

    fn administrators() -> Facts {
        with(|facts| facts.descriptor.owner = Who::Administrators)
    }

    #[test]
    fn what_is_the_accounts_alone_is_looked_at_and_never_opened_for_writing() {
        let (result, seen) = protect(vec![vec![mine()]]);
        assert!(result.is_ok());
        assert_eq!((seen.opened, seen.written), (vec![Rights::Look], vec![]));
    }

    #[test]
    fn something_that_is_not_there_is_left_alone() {
        let seen = Rc::new(RefCell::new(Seen::default()));
        let result: io::Result<()> = protect_with(|_| -> io::Result<Fake> {
            seen.borrow_mut().opened.push(Rights::Look);
            Err(io::Error::from(io::ErrorKind::NotFound))
        });
        assert!(result.is_ok());
        assert!(seen.borrow().written.is_empty());
    }

    #[test]
    fn what_cannot_even_be_looked_at_is_refused_and_says_what_to_do() {
        let (result, seen) = protect(vec![]);
        let error = result.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("takeown"), "{error}");
        assert_eq!((seen.opened, seen.written), (vec![Rights::Look], vec![]));
    }

    #[test]
    fn what_the_rule_refuses_is_refused_without_a_second_open() {
        let (result, seen) = protect(vec![vec![with(|facts| facts.descriptor.owner = Who::Other)]]);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!((seen.opened, seen.written), (vec![Rights::Look], vec![]));
    }

    #[test]
    fn an_object_of_the_account_with_a_wide_list_is_opened_to_narrow_it_and_the_owner_is_not_written() {
        let (result, seen) = protect(vec![vec![wide()], vec![wide(), mine()]]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!((seen.opened, seen.written), (vec![Rights::Look, Rights::Narrow], vec![false]));
    }

    #[test]
    fn an_object_of_the_administrators_with_the_exact_list_is_opened_to_take_it_back_and_the_owner_is_written()
     {
        let (result, seen) = protect(vec![vec![administrators()], vec![administrators(), mine()]]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!((seen.opened, seen.written), (vec![Rights::Look, Rights::TakeBack], vec![true]));
    }

    #[test]
    fn what_the_changing_handle_sees_is_judged_again_and_a_refusal_there_writes_nothing() {
        // Between the two opens the object came to belong to somebody else.
        let other = with(|facts| facts.descriptor.owner = Who::Other);
        let (result, seen) = protect(vec![vec![wide()], vec![other]]);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!((seen.opened, seen.written), (vec![Rights::Look, Rights::Narrow], vec![]));
    }

    #[test]
    fn what_the_changing_handle_sees_decides_whether_the_owner_is_written() {
        // Looked at as the account's own, found to be the Administrators group's when opened.
        let (result, seen) = protect(vec![vec![wide()], vec![administrators(), mine()]]);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(seen.written, vec![true]);
    }

    #[test]
    fn what_has_become_the_accounts_alone_by_the_second_open_is_not_written() {
        let (result, seen) = protect(vec![vec![wide()], vec![mine()]]);
        assert!(result.is_ok());
        assert!(seen.written.is_empty());
    }

    #[test]
    fn a_repair_that_leaves_it_wide_is_an_error_that_says_what_is_left() {
        let (result, seen) = protect(vec![vec![wide()], vec![wide()]]);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("after the repair it is still not the account's alone"), "{error}");
        assert!(error.contains("3 entries"), "{error}");
        assert_eq!(seen.written, vec![false]);
    }

    #[test]
    fn what_cannot_be_opened_to_be_repaired_says_so_and_what_it_is() {
        let (result, seen) = protect(vec![vec![wide()]]);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("cannot be opened to be repaired") && error.contains("3 entries"), "{error}");
        assert!(seen.written.is_empty());
    }

    #[test]
    fn a_path_with_a_nul_in_it_is_refused_and_any_other_ends_with_one() {
        let path: Vec<u16> = "a\\b".encode_utf16().collect();
        assert_eq!(nul_terminated(path.clone()).unwrap(), [path.as_slice(), &[0]].concat());
        assert_eq!(nul_terminated([]).unwrap(), [0]);
        let error = nul_terminated([97, 0, 98]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(nul_terminated([0]).is_err());
    }

    #[test]
    fn a_file_where_a_folder_should_be_is_refused_and_a_link_is_left_to_the_rule() {
        assert!(is_a_file_where_a_folder_should_be(false, false));
        assert!(!is_a_file_where_a_folder_should_be(true, false));
        assert!(!is_a_file_where_a_folder_should_be(false, true));
    }

    // ---- what Windows really returned (run 49984912743 of the checks, the Windows job)

    /// A descriptor as the runner printed it: `owner protected [who allow set ...]`, no entry
    /// flagged as inherited (none was, in any object of that run).
    fn printed(owner: Who, protected: bool, entries: &[Who], reparse_point: bool) -> Facts {
        Facts {
            descriptor: Descriptor {
                owner,
                has_access_list: true,
                protected,
                entries: entries.iter().map(|who| ace(*who, false)).collect(),
            },
            reparse_point,
        }
    }

    #[test]
    fn the_descriptors_the_first_windows_run_returned_are_judged_as_that_run_expected() {
        use Who::{Administrators as Admin, Me, Other, System};
        let ok = [System, Me];
        let wide = [System, Me, Other];
        let cases = [
            // What the store makes: marks.json, .lock, screen-key, the folders.
            ("made by the store", printed(Me, true, &ok, false), Verdict::Mine),
            // A file written the ordinary way into the store's folder by an elevated process: the
            // entries came from the folder but are not flagged as inherited, and the list is not
            // protected. The control file and the agents folder of the run looked like this.
            (
                "plain write by an elevated process",
                printed(Admin, false, &ok, false),
                Verdict::AdministratorsWithExactList,
            ),
            // The explicit list of the Administrators group's file.
            (
                "explicit list, Administrators",
                printed(Admin, true, &ok, false),
                Verdict::AdministratorsWithExactList,
            ),
            // The widened folder (the account owns it, it inherits, an entry for everyone).
            ("widened folder", printed(Me, false, &wide, false), Verdict::MineButWide(Wide::TheList)),
            // A file with an entry for everyone: connections.json, screen-key, the definition file.
            (
                "file with an entry for everyone",
                printed(Me, true, &wide, false),
                Verdict::MineButWide(Wide::TheList),
            ),
            // The Administrators group's file with a wider list: refused.
            (
                "Administrators, wider list",
                printed(Admin, true, &wide, false),
                Verdict::Refuse(Refusal::AdministratorsOwnWithAWiderList),
            ),
            // The data folder that SYSTEM owns.
            ("owned by SYSTEM", printed(System, true, &ok, false), Verdict::Refuse(Refusal::OwnedByAnother)),
            // The junction of the run: the Administrators group, three entries, a reparse point.
            (
                "junction",
                printed(Admin, false, &[System, Admin, Me], true),
                Verdict::Refuse(Refusal::ReparsePoint),
            ),
        ];
        for (what, facts, wanted) in cases {
            assert_eq!(judge(&facts), wanted, "{what}: {}", describe(&facts));
        }
    }

    #[test]
    fn the_flag_that_says_an_entry_was_inherited_is_not_what_the_rule_goes_by() {
        // The same list with its entries flagged and unflagged is judged the same, for the owners
        // that are judged by the list.
        for owner in [Who::Me, Who::Administrators] {
            for protected in [true, false] {
                let flagged = |inherited| Facts {
                    descriptor: Descriptor {
                        owner,
                        has_access_list: true,
                        protected,
                        entries: vec![ace(Who::System, inherited), ace(Who::Me, inherited)],
                    },
                    reparse_point: false,
                };
                assert_eq!(judge(&flagged(true)), judge(&flagged(false)), "{owner:?} protected={protected}");
            }
        }
    }
}
