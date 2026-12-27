//! Windows: what the store needs from the operating system to keep its folders and files the
//! account's alone (decision 0101). The rule and the words are in [`crate::ownership`] and are
//! tested on every platform; what is here reads the facts from an OPEN handle, makes folders and
//! files with an explicit descriptor, and writes the descriptor back when the rule says to repair.
//!
//! - Everything the store makes is made with a descriptor of its own: the owner is the account
//!   (not what the process's token would default to: for an elevated process that is the
//!   Administrators group), the list does not inherit and holds SYSTEM and the account.
//! - Reading and repairing go through one handle opened with `FILE_FLAG_OPEN_REPARSE_POINT`, so a
//!   link is looked at, never followed, and what is judged is what is changed.
//!
//! Every `unsafe` here is one call with a `// SAFETY:` comment.

use crate::ownership::{self, Facts, Object, Rights};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use tenawa_core::descriptor::{Caller, read_descriptor, sid_to_string};
use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_FILE_OBJECT, SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner,
    OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES,
};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
};

fn other(message: String) -> io::Error {
    io::Error::other(message)
}

fn last_error() -> String {
    io::Error::last_os_error().to_string()
}

// ---- who asks

/// The account and the elevation of this process, read once (by `tenawa-win`, the one place that
/// opens the access token).
pub(crate) fn caller() -> io::Result<&'static Caller> {
    tenawa_win::caller().map_err(other)
}

fn account_text() -> io::Result<String> {
    sid_to_string(&caller()?.sid).ok_or_else(|| other("the account of this process is not a SID".to_string()))
}

// ---- reading

/// The words of a reading that fails (the store speaks of "the security", without the first bytes).
const WORDING: tenawa_win::Wording = tenawa_win::Wording { what: "the security", first_bytes: false };

/// The facts the rule needs, read from the open `file` (opened with the right `READ_CONTROL`).
fn facts_of(file: &File) -> io::Result<Facts> {
    let reparse_point = file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let (bytes, trace) = tenawa_win::security_descriptor(file.as_raw_handle(), WORDING).map_err(other)?;
    let descriptor = read_descriptor(&bytes, caller()?).map_err(|why| other(format!("{why} ({trace})")))?;
    Ok(Facts { descriptor, reparse_point })
}

/// Open the folder or file at `path` to look at it, or to change its list (and its owner). A link is
/// opened itself and not what it leads to. The share mode is the default of the standard library
/// (read, write and delete are shared), so another program that holds the object open does not
/// stop this.
fn open(path: &Path, rights: Rights) -> io::Result<File> {
    let access = match rights {
        Rights::Look => READ_CONTROL,
        Rights::Narrow => READ_CONTROL | WRITE_DAC,
        Rights::TakeBack => READ_CONTROL | WRITE_DAC | WRITE_OWNER,
    };
    OpenOptions::new()
        .access_mode(access)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

// ---- writing a descriptor

/// A security descriptor made by Windows from text, freed when dropped.
struct Made(PSECURITY_DESCRIPTOR);

impl Drop for Made {
    fn drop(&mut self) {
        // SAFETY: the pointer was allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW,
        // which says to free it with LocalFree, and nothing else frees or keeps it.
        #[allow(unsafe_code)]
        let _ = unsafe { LocalFree(self.0) };
    }
}

/// The descriptor that makes a folder or a file the account's alone.
fn made(folder: bool) -> io::Result<Made> {
    let text = ownership::sddl(&account_text()?, folder);
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: `wide` is NUL-terminated and outlives the call; `descriptor` is a place for the pointer
    // that is made; a null size pointer says the size is not wanted.
    #[allow(unsafe_code)]
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if converted == 0 {
        return Err(other(format!(
            "the descriptor of the store's folders and files cannot be made: {}",
            last_error()
        )));
    }
    Ok(Made(descriptor))
}

/// Write the access list of `made` onto the object `file` is open on, marked as not inheriting,
/// and with it the owner when `set_owner` (the handle is then opened with `WRITE_OWNER` too: the
/// account's own object needs only `WRITE_DAC`, which its owner always has).
fn write_descriptor(file: &File, made: &Made, set_owner: bool) -> io::Result<()> {
    let mut owner: PSID = std::ptr::null_mut();
    let mut defaulted = 0;
    // SAFETY: `made.0` is a valid descriptor; `owner` and `defaulted` are places for the answers.
    #[allow(unsafe_code)]
    let got = unsafe { GetSecurityDescriptorOwner(made.0, &mut owner, &mut defaulted) };
    if got == 0 || owner.is_null() {
        return Err(other(format!("the owner of the made descriptor cannot be read: {}", last_error())));
    }
    let mut present = 0;
    let mut list: *mut ACL = std::ptr::null_mut();
    // SAFETY: `made.0` is a valid descriptor; `present`, `list` and `defaulted` are places for the answers.
    #[allow(unsafe_code)]
    let got = unsafe { GetSecurityDescriptorDacl(made.0, &mut present, &mut list, &mut defaulted) };
    if got == 0 || present == 0 || list.is_null() {
        return Err(other(format!(
            "the access list of the made descriptor cannot be read: {}",
            last_error()
        )));
    }
    // SAFETY: the handle is open with WRITE_DAC (and with WRITE_OWNER when `set_owner`, the only time the
    // owner is passed; otherwise a null owner is passed and the owner is left as it is) and outlives the
    // call; `owner` and `list` point into `made`, which is alive until the end of this function; null for
    // the group and for the system access list leaves them as they are.
    #[allow(unsafe_code)]
    let code = unsafe {
        SetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION
                | if set_owner { OWNER_SECURITY_INFORMATION } else { 0 },
            if set_owner { owner } else { std::ptr::null_mut() },
            std::ptr::null_mut(),
            list,
            std::ptr::null(),
        )
    };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    Ok(())
}

// ---- looking and repairing

/// An open folder or file, for [`ownership::protect_with`].
struct Handle {
    file: File,
    folder: bool,
}

impl Object for Handle {
    fn facts(&self) -> io::Result<Facts> {
        facts_of(&self.file)
    }

    fn write(&self, take_back: bool) -> io::Result<()> {
        write_descriptor(&self.file, &made(self.folder)?, take_back)
    }
}

/// Make sure the folder or file at `path` is the account's alone: look, and repair what is the
/// account's own or the Administrators group's with exactly the right list, and refuse the rest.
/// A path that is not there is left alone (the store makes its files when it first writes them).
/// The order of looking, opening again, judging again and looking once more is
/// [`ownership::protect_with`]'s.
pub(crate) fn protect(path: &Path, folder: bool) -> io::Result<()> {
    ownership::protect_with(|rights| open(path, rights).map(|file| Handle { file, folder }))
}

/// Whether the folder or file at `path` is the account's alone, and nothing else: it is looked at
/// through a handle opened for reading its security, and the verdict of the rule is `Mine`.
/// Nothing is repaired. `NotFound` when it is not there.
pub(crate) fn is_the_accounts_alone(path: &Path) -> io::Result<bool> {
    let facts = facts_of(&open(path, Rights::Look)?)?;
    Ok(matches!(ownership::judge(&facts), ownership::Verdict::Mine))
}

/// Whether somebody other than this account, the system and the Administrators group may write,
/// replace or take over the object at `path` ([`ownership::writable_by_others_of`]). Both the object
/// itself (a link is looked at as a link) and what it leads to are judged. Read-only.
pub(crate) fn others_can_write(path: &Path) -> io::Result<bool> {
    let followed =
        OpenOptions::new().access_mode(READ_CONTROL).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path)?;
    for file in [open(path, Rights::Look)?, followed] {
        // (`InvalidData`: the list was not read or not understood, apart from what the system
        // says when the object cannot be opened.)
        let not_read = |why: String| io::Error::new(io::ErrorKind::InvalidData, why);
        let (bytes, trace) =
            tenawa_win::security_descriptor(file.as_raw_handle(), WORDING).map_err(not_read)?;
        let asked = ownership::writable_by_others_of(&bytes, caller()?);
        match asked.map_err(|why| not_read(format!("{why} ({trace})")))? {
            Some(false) => {}
            Some(true) => return Ok(true),
            None => return Err(not_read("its access list holds an entry that cannot be read".to_string())),
        }
    }
    Ok(false)
}

// ---- making

fn wide(path: &Path) -> io::Result<Vec<u16>> {
    ownership::nul_terminated(path.as_os_str().encode_wide())
}

/// The attributes that carry the descriptor of the account's alone into a creating call.
fn attributes(made: &Made) -> SECURITY_ATTRIBUTES {
    SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: made.0,
        bInheritHandle: 0,
    }
}

/// Run `use_attributes` with the attributes (`*mut SECURITY_ATTRIBUTES`, as the address) that give a
/// thing the descriptor of the account's alone: the owner is the account, the list does not
/// inherit and holds SYSTEM and the account with full control. For making an object that is not a
/// file or a folder, such as an instance of a pipe, with the one descriptor that the store makes
/// its folders and files with (decision 0103). The attributes live until `use_attributes` returns:
/// nothing may keep the address.
pub fn with_the_accounts_alone_attributes<T>(
    use_attributes: impl FnOnce(*mut std::ffi::c_void) -> T,
) -> io::Result<T> {
    let made = made(false)?;
    let mut attributes = attributes(&made);
    Ok(use_attributes(std::ptr::addr_of_mut!(attributes).cast()))
}

fn create_folder(path: &Path) -> io::Result<()> {
    let name = wide(path)?;
    let made = made(true)?;
    let attributes = attributes(&made);
    // SAFETY: `name` is NUL-terminated and outlives the call; `attributes` points at `made`, alive
    // until the end of this function.
    #[allow(unsafe_code)]
    let created = unsafe { CreateDirectoryW(name.as_ptr(), &attributes) };
    if created == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// A new file that only this account (and SYSTEM) may reach, open for writing. It must not exist.
pub(crate) fn create_new_file(path: &Path) -> io::Result<File> {
    let name = wide(path)?;
    let made = made(false)?;
    let attributes = attributes(&made);
    // SAFETY: `name` is NUL-terminated and outlives the call; `attributes` points at `made`, alive
    // until the end of this function; a null template handle is none.
    #[allow(unsafe_code)]
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            &attributes,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateFileW made the handle just above; nothing else owns or closes it, and the
    // `File` takes it over.
    #[allow(unsafe_code)]
    Ok(unsafe { File::from_raw_handle(handle) })
}

/// The file at `path` is there, made that way when it was not.
pub(crate) fn create_file_if_missing(path: &Path) -> io::Result<()> {
    match create_new_file(path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

/// The folder at `path` is the account's alone: made that way, with the folders above it that are
/// missing, when it is not there; looked at and repaired when it is.
pub(crate) fn ensure_folder(path: &Path) -> io::Result<()> {
    let mut missing = Vec::new();
    let mut at = Some(path);
    while let Some(folder) = at {
        if folder.as_os_str().is_empty() {
            break;
        }
        match fs::symlink_metadata(folder) {
            Ok(meta) => {
                // A link or junction is left for `protect` to refuse, whatever it leads to.
                let link = meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
                if missing.is_empty() && ownership::is_a_file_where_a_folder_should_be(meta.is_dir(), link) {
                    return Err(io::Error::new(io::ErrorKind::AlreadyExists, "it is a file, not a folder"));
                }
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                missing.push(folder);
                at = folder.parent();
            }
            Err(error) => return Err(error),
        }
    }
    for folder in missing.iter().rev() {
        match create_folder(folder) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    protect(path, true)
}

/// What the rule sees of the object at `path`, for the tests of this crate.
#[cfg(test)]
pub(crate) fn facts_at(path: &Path) -> io::Result<Facts> {
    facts_of(&open(path, Rights::Look)?)
}
