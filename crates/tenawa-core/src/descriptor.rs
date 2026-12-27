//! Reading a Windows security descriptor (the owner and the access list of a pipe, a file or a
//! folder) out of its bytes. Pure: no call touches the computer, so every clause is tested on
//! every platform. What opens the object and gets the bytes is in the Windows-only code of
//! `tenawa-engine` (the engine's pipe, decision 0100) and `tenawa-store` (its folders and files,
//! decision 0101); both read the facts the same way, from here.
//!
//! A security identifier (SID) is only ever compared, never shown: [`sid_to_string`] exists to
//! build descriptors, and the messages that reach a person name kinds ([`Who`]), not accounts.

/// Who a security identifier is, as far as the rules care.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// The account of the process that asks.
    Me,
    /// `S-1-5-18`.
    System,
    /// `S-1-5-32-544`, the group.
    Administrators,
    /// Anybody else: another account, `Everyone`, `Anonymous`, a group.
    Other,
}

/// One entry of an access list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ace {
    pub who: Who,
    /// Whether it allows (a deny entry, or an entry of a kind this module does not read, is not
    /// allowing).
    pub allow: bool,
    /// Whether the entry came from the folder above (`INHERITED_ACE`) and not from a call that
    /// set this object's own list.
    pub inherited: bool,
    /// The access mask of the entry as it stands in the list (0 for an entry of a kind that this
    /// module does not read). [`is_full_control`] says whether it is everything.
    pub mask: u32,
}

/// `FILE_ALL_ACCESS`: what an entry made with the SDDL right `FA` grants on a file, a folder or a
/// pipe, in the list as read back.
pub const FILE_ALL_ACCESS: u32 = 0x001F_01FF;
/// `GENERIC_ALL`: what an entry made with `GA` may still say, when the system did not map it.
pub const GENERIC_ALL: u32 = 0x1000_0000;

/// Whether `mask` is full control: all of `FILE_ALL_ACCESS`, or the generic "all" bit that the
/// system maps to it when the entry is used.
pub fn is_full_control(mask: u32) -> bool {
    mask & GENERIC_ALL != 0 || mask & FILE_ALL_ACCESS == FILE_ALL_ACCESS
}

/// What is read from a security descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descriptor {
    pub owner: Who,
    /// Whether the descriptor has an access list at all. Without one, everybody may open the
    /// object (a file system with no access lists, such as FAT, reads like this too).
    pub has_access_list: bool,
    /// Whether the access list is protected (does not inherit from the folder above).
    pub protected: bool,
    pub entries: Vec<Ace>,
}

/// `S-1-5-18` as the bytes of a SID.
pub const SID_SYSTEM: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
/// `S-1-5-32-544` as the bytes of a SID.
pub const SID_ADMINISTRATORS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0];

/// `S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464`, the account of Windows' own
/// installer service (`TrustedInstaller`) as the bytes of a SID. It is the same on every
/// computer. Only [`read_descriptor_on_itself`] knows it.
pub const SID_TRUSTED_INSTALLER: [u8; 32] = [
    1, 6, 0, 0, 0, 0, 0, 5, 80, 0, 0, 0, 181, 137, 251, 56, 25, 132, 194, 203, 92, 108, 35, 109, 87, 0, 119,
    110, 192, 2, 100, 135,
];

/// The caller: its account's SID and whether it runs elevated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub sid: Vec<u8>,
    pub elevated: bool,
}

/// `AceFlags` bit of an entry that was inherited.
const INHERITED_ACE: u8 = 0x10;
/// `AceFlags` bit of an entry that does not apply to the object that has it, only to what is made
/// inside it (`INHERIT_ONLY_ACE`).
const INHERIT_ONLY_ACE: u8 = 0x08;

/// The length in bytes of the SID that starts `bytes`, or `None` when it is cut short or is not a
/// SID of revision 1.
fn sid_length(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 8 || bytes[0] != 1 {
        return None;
    }
    let length = 8 + 4 * usize::from(bytes[1]);
    (bytes.len() >= length).then_some(length)
}

fn who_is(sid: &[u8], caller: &Caller) -> Who {
    if sid == caller.sid.as_slice() {
        Who::Me
    } else if sid == SID_SYSTEM {
        Who::System
    } else if sid == SID_ADMINISTRATORS {
        Who::Administrators
    } else {
        Who::Other
    }
}

fn u16_at(bytes: &[u8], at: usize) -> Option<usize> {
    let part = bytes.get(at..at + 2)?;
    Some(usize::from(u16::from_le_bytes([part[0], part[1]])))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<usize> {
    let part = bytes.get(at..at + 4)?;
    usize::try_from(u32::from_le_bytes([part[0], part[1], part[2], part[3]])).ok()
}

/// The facts in a security descriptor in its self-relative form (what `GetKernelObjectSecurity`
/// gives for the owner and the access list), seen from `caller`. `Err` says what could not be
/// read; the caller refuses.
pub fn read_descriptor(descriptor: &[u8], caller: &Caller) -> Result<Descriptor, String> {
    read(descriptor, 0, |sid| who_is(sid, caller))
}

/// [`read_descriptor`] for the question who can write the object itself: the entries that only
/// what is made inside it inherits are left out, and Windows' installer service
/// ([`SID_TRUSTED_INSTALLER`], that one SID) counts as [`Who::System`], as an owner and in an
/// entry. It is the system's own: who can act as it can replace the system's files already. Not
/// for the rules of tenawa's own files and pipe, which name SYSTEM alone.
pub fn read_descriptor_on_itself(descriptor: &[u8], caller: &Caller) -> Result<Descriptor, String> {
    read(descriptor, INHERIT_ONLY_ACE, |sid| {
        if sid == SID_TRUSTED_INSTALLER { Who::System } else { who_is(sid, caller) }
    })
}

/// The reading behind both: an entry with a flag of `left_out` is not listed, and `who` says whose
/// a SID is.
fn read(descriptor: &[u8], left_out: u8, who_is: impl Fn(&[u8]) -> Who) -> Result<Descriptor, String> {
    const SE_DACL_PRESENT: usize = 0x0004;
    const SE_DACL_PROTECTED: usize = 0x1000;
    const SE_SELF_RELATIVE: usize = 0x8000;
    let cut = || "the security descriptor is cut short".to_string();
    if descriptor.len() < 20 {
        return Err(format!(
            "the security descriptor is only {} bytes long (a descriptor has 20 before its parts)",
            descriptor.len()
        ));
    }
    if descriptor[0] != 1 {
        return Err(format!("the security descriptor is not of revision 1 (it says {})", descriptor[0]));
    }
    let control = u16_at(descriptor, 2).ok_or_else(cut)?;
    if control & SE_SELF_RELATIVE == 0 {
        return Err("the security descriptor is not self-relative".to_string());
    }
    let owner_at = u32_at(descriptor, 4).ok_or_else(cut)?;
    let dacl_at = u32_at(descriptor, 16).ok_or_else(cut)?;
    if owner_at == 0 {
        return Err("the security descriptor has no owner".to_string());
    }
    let owner_sid =
        descriptor.get(owner_at..).and_then(|rest| sid_length(rest).map(|length| &rest[..length]));
    let owner = who_is(owner_sid.ok_or_else(|| "the owner is not a SID".to_string())?);
    let has_access_list = control & SE_DACL_PRESENT != 0 && dacl_at != 0;
    let protected = control & SE_DACL_PROTECTED != 0;
    let mut entries = Vec::new();
    if has_access_list {
        let acl = descriptor.get(dacl_at..).ok_or_else(cut)?;
        let count = u16_at(acl, 4).ok_or_else(cut)?;
        let mut at = 8;
        for _ in 0..count {
            let kind = *acl.get(at).ok_or_else(cut)?;
            let flags = *acl.get(at + 1).ok_or_else(cut)?;
            let size = u16_at(acl, at + 2).ok_or_else(cut)?;
            if size < 8 || at + size > acl.len() {
                return Err("an entry of the access list is cut short".to_string());
            }
            // Types 0 (allow) and 1 (deny) are `type, flags, size, mask, SID`; any other
            // kind of entry is kept as an entry that does not allow.
            let sid =
                acl.get(at + 8..at + size).and_then(|rest| sid_length(rest).map(|length| &rest[..length]));
            let (who, allow) = match (kind, sid) {
                (0, Some(sid)) => (who_is(sid), true),
                (1, Some(sid)) => (who_is(sid), false),
                _ => (Who::Other, false),
            };
            let mask =
                if kind <= 1 { u32_at(acl, at + 4).and_then(|mask| u32::try_from(mask).ok()) } else { None };
            if flags & left_out == 0 {
                let inherited = flags & INHERITED_ACE != 0;
                entries.push(Ace { who, allow, inherited, mask: mask.unwrap_or(0) });
            }
            at += size;
        }
    }
    Ok(Descriptor { owner, has_access_list, protected, entries })
}

/// The account's SID in a buffer that `GetTokenInformation(TokenUser)` filled (`base` is the
/// address of the buffer: the structure holds a pointer to the SID, which lies later in the same
/// buffer).
pub fn sid_from_token_user(buffer: &[u8], base: usize) -> Option<Vec<u8>> {
    let width = std::mem::size_of::<usize>();
    let pointer = buffer.get(..width)?;
    let mut raw = [0u8; std::mem::size_of::<usize>()];
    raw.copy_from_slice(pointer);
    let offset = usize::from_le_bytes(raw).checked_sub(base)?;
    let rest = buffer.get(offset..)?;
    let length = sid_length(rest)?;
    Some(rest[..length].to_vec())
}

/// Whether a buffer that `GetTokenInformation(TokenElevation)` filled says the process is
/// elevated.
pub fn elevated_from_token_elevation(buffer: &[u8]) -> Option<bool> {
    let part = buffer.get(..4)?;
    Some(u32::from_le_bytes([part[0], part[1], part[2], part[3]]) != 0)
}

/// How much a process may do, by the mandatory integrity label of its access token (the level
/// that Windows compares before it compares access lists). Read from the last sub-authority of
/// the label's SID (`S-1-16-<level>`), so the levels between the named ones belong to the one
/// below them (`0x2100`, "medium plus", is [`Integrity::Medium`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Integrity {
    /// Below `0x1000`.
    Untrusted,
    /// `0x1000` up to `0x2000`: what a sandbox gives.
    Low,
    /// `0x2000` up to `0x3000`: an ordinary process of a person.
    Medium,
    /// `0x3000` up to `0x4000`: an administrator's window, an elevated process.
    High,
    /// `0x4000` and above: the system's own.
    System,
}

impl Integrity {
    /// The level that the last sub-authority `rid` of a label SID stands for.
    pub fn from_rid(rid: u32) -> Integrity {
        match rid {
            0..0x1000 => Integrity::Untrusted,
            0x1000..0x2000 => Integrity::Low,
            0x2000..0x3000 => Integrity::Medium,
            0x3000..0x4000 => Integrity::High,
            _ => Integrity::System,
        }
    }
}

/// The integrity level in a buffer that `GetTokenInformation(TokenIntegrityLevel)` filled (`base`
/// is the address of the buffer, as for [`sid_from_token_user`]: the structure is a SID and its
/// attributes, and holds a pointer to the label's SID later in the same buffer). `None` when the
/// buffer does not hold a label SID (identifier authority 16, at least one sub-authority).
pub fn integrity_from_token_label(buffer: &[u8], base: usize) -> Option<Integrity> {
    /// `SECURITY_MANDATORY_LABEL_AUTHORITY`, the identifier authority `S-1-16`.
    const LABEL_AUTHORITY: [u8; 6] = [0, 0, 0, 0, 0, 16];
    let sid = sid_from_token_user(buffer, base)?;
    let count = usize::from(sid[1]);
    if sid[2..8] != LABEL_AUTHORITY || count == 0 {
        return None;
    }
    let at = 8 + 4 * (count - 1);
    let part = sid.get(at..at + 4)?;
    Some(Integrity::from_rid(u32::from_le_bytes([part[0], part[1], part[2], part[3]])))
}

/// A SID in its text form (`S-1-5-21-...`), for building descriptors and for nothing that is
/// shown to a person.
pub fn sid_to_string(sid: &[u8]) -> Option<String> {
    let length = sid_length(sid)?;
    let authority = sid[2..8].iter().fold(0u64, |value, byte| (value << 8) | u64::from(*byte));
    let mut text = format!("S-{}-{authority}", sid[0]);
    for index in 0..usize::from(sid[1]) {
        let at = 8 + 4 * index;
        if at + 4 > length {
            return None;
        }
        let part = u32::from_le_bytes([sid[at], sid[at + 1], sid[at + 2], sid[at + 3]]);
        text.push_str(&format!("-{part}"));
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: [u8; 28] =
        [1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 11, 0, 0, 0, 22, 0, 0, 0, 33, 0, 0, 0, 244, 1, 0, 0];
    const OTHER: [u8; 28] =
        [1, 5, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 11, 0, 0, 0, 22, 0, 0, 0, 33, 0, 0, 0, 245, 1, 0, 0];
    const INHERITED: u8 = 0x10;
    const OBJECT_AND_CONTAINER_INHERIT: u8 = 0x03;

    fn caller() -> Caller {
        Caller { sid: ME.to_vec(), elevated: false }
    }

    /// A self-relative descriptor made byte by byte: an owner and a DACL of entries (type, flags,
    /// SID).
    fn descriptor(owner: &[u8], protected: bool, entries: &[(u8, u8, &[u8])]) -> Vec<u8> {
        let masked: Vec<(u8, u8, u32, &[u8])> =
            entries.iter().map(|(kind, flags, sid)| (*kind, *flags, 0x001f_01ffu32, *sid)).collect();
        descriptor_with_masks(owner, protected, &masked)
    }

    /// The same, with the access mask of each entry given.
    fn descriptor_with_masks(owner: &[u8], protected: bool, entries: &[(u8, u8, u32, &[u8])]) -> Vec<u8> {
        let mut acl = vec![2, 0, 0, 0];
        acl.extend_from_slice(&u16::try_from(entries.len()).unwrap().to_le_bytes());
        acl.extend_from_slice(&[0, 0]);
        for (kind, flags, mask, sid) in entries {
            acl.extend_from_slice(&[*kind, *flags]);
            acl.extend_from_slice(&u16::try_from(8 + sid.len()).unwrap().to_le_bytes());
            acl.extend_from_slice(&mask.to_le_bytes());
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
    fn an_entry_says_whether_it_was_inherited_or_set_on_the_object() {
        let bytes = descriptor(
            &ME,
            false,
            &[
                (0, INHERITED | OBJECT_AND_CONTAINER_INHERIT, &SID_SYSTEM),
                (0, 0, &ME),
                (1, INHERITED, &OTHER),
            ],
        );
        let read = read_descriptor(&bytes, &caller()).unwrap();
        assert_eq!(read.owner, Who::Me);
        assert!(read.has_access_list && !read.protected);
        assert_eq!(
            read.entries,
            [
                Ace { who: Who::System, allow: true, inherited: true, mask: 0x001f_01ff },
                Ace { who: Who::Me, allow: true, inherited: false, mask: 0x001f_01ff },
                Ace { who: Who::Other, allow: false, inherited: true, mask: 0x001f_01ff },
            ]
        );
    }

    #[test]
    fn an_entry_carries_its_access_mask_and_full_control_is_told_by_it() {
        let bytes = descriptor_with_masks(
            &ME,
            true,
            &[
                (0, 0, 0x001f_01ff, &SID_SYSTEM),
                (0, 0, 0x0012_019f, &ME),
                (0, 0, GENERIC_ALL, &OTHER),
                (1, 0, 0x0000_0001, &SID_ADMINISTRATORS),
            ],
        );
        let read = read_descriptor(&bytes, &caller()).unwrap();
        let masks: Vec<u32> = read.entries.iter().map(|ace| ace.mask).collect();
        assert_eq!(masks, [0x001f_01ff, 0x0012_019f, GENERIC_ALL, 0x0000_0001]);
        let full: Vec<bool> = masks.iter().map(|mask| is_full_control(*mask)).collect();
        assert_eq!(full, [true, false, true, false]);
        // One bit short of everything is not full control.
        assert!(!is_full_control(FILE_ALL_ACCESS & !1));
        assert!(!is_full_control(0));
        // Neither half alone is: the specific rights without the standard rights (0x1F0000: delete,
        // read and change the security, change the owner, synchronize), and the standard rights
        // without the specific ones.
        assert!(!is_full_control(FILE_ALL_ACCESS & 0x0000_FFFF));
        assert!(!is_full_control(FILE_ALL_ACCESS & 0x001F_0000));
        assert!(!is_full_control(0x0000_01ff));
    }

    #[test]
    fn who_is_told_by_the_sid_alone() {
        let bytes = descriptor(
            &SID_ADMINISTRATORS,
            true,
            &[(0, 0, &SID_SYSTEM), (0, 0, &SID_ADMINISTRATORS), (0, 0, &OTHER), (0, 0, &ME)],
        );
        let read = read_descriptor(&bytes, &caller()).unwrap();
        assert_eq!(read.owner, Who::Administrators);
        assert!(read.protected);
        let who: Vec<Who> = read.entries.iter().map(|entry| entry.who).collect();
        assert_eq!(who, [Who::System, Who::Administrators, Who::Other, Who::Me]);
    }

    #[test]
    fn a_descriptor_that_is_cut_short_or_is_not_one_is_an_error_with_words() {
        let ok = descriptor(&ME, true, &[(0, 0, &SID_SYSTEM), (0, 0, &ME)]);
        for length in [0, 5, 19, 20, 30, ok.len() - 1] {
            assert!(read_descriptor(&ok[..length], &caller()).is_err(), "cut at {length}");
        }
        assert!(read_descriptor(&ok[..7], &caller()).unwrap_err().contains("only 7 bytes long"));
        let mut revision = ok.clone();
        revision[0] = 2;
        assert!(read_descriptor(&revision, &caller()).unwrap_err().contains("not of revision 1 (it says 2)"));
        let mut not_relative = ok.clone();
        not_relative[3] = 0;
        assert!(read_descriptor(&not_relative, &caller()).unwrap_err().contains("not self-relative"));
        let mut no_owner = ok;
        no_owner[4..8].copy_from_slice(&0u32.to_le_bytes());
        assert!(read_descriptor(&no_owner, &caller()).unwrap_err().contains("no owner"));
    }

    #[test]
    fn a_descriptor_that_says_a_list_is_present_and_gives_it_no_place_has_no_list() {
        let mut bytes = vec![1, 0];
        bytes.extend_from_slice(&(0x8000u16 | 0x0004 | 0x1000).to_le_bytes());
        bytes.extend_from_slice(&20u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&ME);
        let read = read_descriptor(&bytes, &caller()).unwrap();
        assert!(!read.has_access_list && read.entries.is_empty(), "{read:?}");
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
        assert_eq!(sid_from_token_user(&buffer, base + 4096), None);
        assert_eq!(sid_from_token_user(&buffer[..width + 3], base), None);
        assert_eq!(elevated_from_token_elevation(&[1, 0, 0, 0]), Some(true));
        assert_eq!(elevated_from_token_elevation(&[0, 0, 0, 0]), Some(false));
        assert_eq!(elevated_from_token_elevation(&[1]), None);
        assert_eq!(sid_to_string(&ME).as_deref(), Some("S-1-5-21-11-22-33-500"));
        assert_eq!(sid_to_string(&SID_SYSTEM).as_deref(), Some("S-1-5-18"));
        assert_eq!(sid_to_string(&SID_ADMINISTRATORS).as_deref(), Some("S-1-5-32-544"));
    }

    /// What `GetTokenInformation(TokenIntegrityLevel)` fills: the structure (a pointer and the
    /// attributes) and the label's SID after it.
    fn label_buffer(sid: &[u8]) -> (Vec<u8>, usize) {
        let width = std::mem::size_of::<usize>();
        let base = 0x10_0000usize;
        let mut buffer = (base + 2 * width).to_le_bytes().to_vec();
        buffer.extend_from_slice(&[0x60, 0, 0, 0, 0, 0, 0, 0][..width]);
        buffer.extend_from_slice(sid);
        (buffer, base)
    }

    fn label(rid: u32) -> Vec<u8> {
        let mut sid = vec![1, 1, 0, 0, 0, 0, 0, 16];
        sid.extend_from_slice(&rid.to_le_bytes());
        sid
    }

    #[test]
    fn the_integrity_level_is_the_last_sub_authority_of_the_label() {
        for (rid, level) in [
            (0x0000, Integrity::Untrusted),
            (0x0fff, Integrity::Untrusted),
            (0x1000, Integrity::Low),
            (0x1fff, Integrity::Low),
            (0x2000, Integrity::Medium),
            (0x2100, Integrity::Medium),
            (0x2fff, Integrity::Medium),
            (0x3000, Integrity::High),
            (0x3fff, Integrity::High),
            (0x4000, Integrity::System),
            (0x5000, Integrity::System),
        ] {
            assert_eq!(Integrity::from_rid(rid), level, "{rid:#x}");
            let (buffer, base) = label_buffer(&label(rid));
            assert_eq!(integrity_from_token_label(&buffer, base), Some(level), "{rid:#x}");
        }
        assert!(Integrity::Low < Integrity::Medium && Integrity::Medium < Integrity::High);
    }

    /// The level is the LAST sub-authority of the label (`S-1-16-<level>`). A label with more than
    /// one is no label that Windows makes, and that is why it tells the two readings apart: the
    /// first sub-authority here says Low and the last says High.
    #[test]
    fn the_level_is_read_from_the_last_sub_authority_and_not_the_first() {
        let mut sid = vec![1, 2, 0, 0, 0, 0, 0, 16];
        sid.extend_from_slice(&0x1000u32.to_le_bytes());
        sid.extend_from_slice(&0x3000u32.to_le_bytes());
        let (buffer, base) = label_buffer(&sid);
        assert_eq!(integrity_from_token_label(&buffer, base), Some(Integrity::High));
        let mut sid = vec![1, 2, 0, 0, 0, 0, 0, 16];
        sid.extend_from_slice(&0x3000u32.to_le_bytes());
        sid.extend_from_slice(&0x1000u32.to_le_bytes());
        let (buffer, base) = label_buffer(&sid);
        assert_eq!(integrity_from_token_label(&buffer, base), Some(Integrity::Low));
    }

    #[test]
    fn a_buffer_that_holds_no_label_is_no_level() {
        // An account SID is not a label (identifier authority 5, not 16).
        let (buffer, base) = label_buffer(&ME);
        assert_eq!(integrity_from_token_label(&buffer, base), None);
        // A label with no sub-authority, a wrong base and a cut buffer.
        let (buffer, base) = label_buffer(&[1, 0, 0, 0, 0, 0, 0, 16]);
        assert_eq!(integrity_from_token_label(&buffer, base), None);
        let (buffer, base) = label_buffer(&label(0x2000));
        assert_eq!(integrity_from_token_label(&buffer, base + 4096), None);
        assert_eq!(integrity_from_token_label(&buffer[..buffer.len() - 1], base), None);
        assert_eq!(integrity_from_token_label(&[], 0), None);
    }
}
