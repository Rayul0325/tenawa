//! What the Windows tests of the store share: who the account is, reading what a folder or file
//! is, making objects with a descriptor given as text, and a place for each test. Each test
//! binary uses some of it.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stderr)]

use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use tenawa_core::descriptor::{
    Ace, Caller, Descriptor, Who, elevated_from_token_elevation, read_descriptor, sid_from_token_user,
    sid_to_string,
};
use tenawa_core::names::Dirs;
use tenawa_store::Store;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_NOT_ALL_ASSIGNED, GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LUID,
    LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, GetTokenInformation,
    LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, OWNER_SECURITY_INFORMATION, SE_PRIVILEGE_ENABLED,
    SE_RESTORE_NAME, SECURITY_ATTRIBUTES, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
    TokenElevation, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, READ_CONTROL,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

// ---- who asks

pub fn token_bytes(token: HANDLE, class: i32) -> Vec<u8> {
    let mut needed = 0u32;
    // SAFETY: a size query: no buffer is given (null, length 0), `needed` is a place for one u32.
    #[allow(unsafe_code)]
    let _ = unsafe { GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut needed) };
    let mut buffer = vec![0u8; needed as usize];
    // SAFETY: `buffer` has `needed` writable bytes, which is the length that is given.
    #[allow(unsafe_code)]
    let filled =
        unsafe { GetTokenInformation(token, class, buffer.as_mut_ptr().cast(), needed, &mut needed) };
    assert!(filled != 0, "the token cannot be read: {}", std::io::Error::last_os_error());
    buffer
}

pub fn caller() -> Caller {
    // SAFETY: no arguments; it gives a pseudo handle that needs no closing.
    #[allow(unsafe_code)]
    let process = unsafe { GetCurrentProcess() };
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `token` is a valid place for the handle that is made.
    #[allow(unsafe_code)]
    let opened = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) };
    assert!(opened != 0, "the token cannot be opened: {}", std::io::Error::last_os_error());
    let user = token_bytes(token, TokenUser);
    let elevation = token_bytes(token, TokenElevation);
    // SAFETY: `token` is the handle that OpenProcessToken made; nothing else closes it.
    #[allow(unsafe_code)]
    let _ = unsafe { CloseHandle(token) };
    Caller {
        sid: sid_from_token_user(&user, user.as_ptr() as usize).unwrap(),
        elevated: elevated_from_token_elevation(&elevation).unwrap(),
    }
}

pub fn me() -> String {
    sid_to_string(&caller().sid).unwrap()
}

// ---- reading what a folder or file is

#[derive(Debug)]
pub struct Seen {
    pub descriptor: Descriptor,
    pub reparse: bool,
}

impl Seen {
    /// The account's alone: this account owns it, the list does not inherit and holds SYSTEM and
    /// this account once each, allowing.
    pub fn is_the_accounts_alone(&self) -> bool {
        let d = &self.descriptor;
        let has = |who: Who| d.entries.iter().filter(|ace| ace.allow && ace.who == who).count() == 1;
        !self.reparse
            && d.owner == Who::Me
            && d.has_access_list
            && d.protected
            && d.entries.len() == 2
            && has(Who::System)
            && has(Who::Me)
    }
}

pub fn seen(path: &Path) -> Seen {
    let file = OpenOptions::new()
        .access_mode(READ_CONTROL)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .unwrap_or_else(|error| panic!("{} cannot be opened to be looked at: {error}", path.display()));
    let reparse = file.metadata().unwrap().file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let wanted = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut needed = 0u32;
    // SAFETY: a size query: no buffer is given (null, length 0), `needed` is a place for one u32.
    #[allow(unsafe_code)]
    let _ = unsafe {
        GetKernelObjectSecurity(file.as_raw_handle(), wanted, std::ptr::null_mut(), 0, &mut needed)
    };
    let mut buffer = vec![0u8; needed as usize];
    let mut reported = 0u32;
    // SAFETY: `buffer` has `needed` writable bytes, which is the length that is given.
    #[allow(unsafe_code)]
    let filled = unsafe {
        GetKernelObjectSecurity(
            file.as_raw_handle(),
            wanted,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut reported,
        )
    };
    assert!(filled != 0, "{}: {}", path.display(), std::io::Error::last_os_error());
    let descriptor = read_descriptor(&buffer, &caller()).unwrap();
    Seen { descriptor, reparse }
}

/// What a test prints for each object it looks at: the facts as kinds and counts, no account.
pub fn say(label: &str, seen: &Seen) {
    let d = &seen.descriptor;
    let entries: Vec<String> = d
        .entries
        .iter()
        .map(|ace: &Ace| {
            format!(
                "{:?}/{}/{}",
                ace.who,
                if ace.allow { "allow" } else { "deny" },
                if ace.inherited { "inherited" } else { "set" }
            )
        })
        .collect();
    eprintln!(
        "{label}: owner={:?} protected={} list={} entries={} [{}] reparse={}",
        d.owner,
        d.protected,
        d.has_access_list,
        d.entries.len(),
        entries.join(", "),
        seen.reparse
    );
}

// ---- making objects with a descriptor given as text

pub struct Made(*mut c_void);

impl Drop for Made {
    fn drop(&mut self) {
        // SAFETY: the pointer was allocated by the conversion that made it; nothing else frees it.
        #[allow(unsafe_code)]
        let _ = unsafe { LocalFree(self.0) };
    }
}

/// A descriptor as text, for a message: the account's SID is not printed (the log is public), only
/// that it is there and its last four characters.
pub fn shown(sddl: &str) -> String {
    let account = me();
    let tail = &account[account.len().saturating_sub(4)..];
    sddl.replace(&account, &format!("<account …{tail}>"))
}

pub fn attributes_of(sddl: &str) -> (Made, SECURITY_ATTRIBUTES) {
    let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    let mut descriptor: *mut c_void = std::ptr::null_mut();
    // SAFETY: `wide` is a null-terminated UTF-16 string and `descriptor` is a place for the pointer that is made.
    #[allow(unsafe_code)]
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    assert!(converted != 0, "`{}` is not a descriptor: {}", shown(sddl), std::io::Error::last_os_error());
    let attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap(),
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    (Made(descriptor), attributes)
}

pub fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// A folder made with the descriptor `sddl` (owner, list, flags), whatever the parent holds.
pub fn make_folder(path: &Path, sddl: &str) {
    let name = wide(path);
    let (_made, attributes) = attributes_of(sddl);
    // SAFETY: `name` is NUL-terminated and outlives the call; `attributes` points at `_made`, alive until the end.
    #[allow(unsafe_code)]
    let created = unsafe { CreateDirectoryW(name.as_ptr(), &attributes) };
    assert!(
        created != 0,
        "the folder {} cannot be made with `{}`: {}",
        path.display(),
        shown(sddl),
        std::io::Error::last_os_error()
    );
}

/// A new, empty file made with the descriptor `sddl`, closed again.
pub fn make_file(path: &Path, sddl: &str) {
    let name = wide(path);
    let (_made, attributes) = attributes_of(sddl);
    // SAFETY: `name` is NUL-terminated and outlives the call; `attributes` points at `_made`, alive until the end.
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
    assert!(
        handle != INVALID_HANDLE_VALUE,
        "the file {} cannot be made with `{}`: {}",
        path.display(),
        shown(sddl),
        std::io::Error::last_os_error()
    );
    // SAFETY: CreateFileW made the handle just above; the `File` takes it over and closes it.
    #[allow(unsafe_code)]
    drop(unsafe { File::from_raw_handle(handle) });
}

/// Turn on the privilege that lets an object be made with another owner. Whether it is on.
pub fn enable_restore_privilege() -> bool {
    // SAFETY: no arguments; it gives a pseudo handle that needs no closing.
    #[allow(unsafe_code)]
    let process = unsafe { GetCurrentProcess() };
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `token` is a valid place for the handle that is made.
    #[allow(unsafe_code)]
    let opened = unsafe { OpenProcessToken(process, TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) };
    if opened == 0 {
        eprintln!("the token could not be opened: {}", std::io::Error::last_os_error());
        return false;
    }
    let mut luid = LUID { LowPart: 0, HighPart: 0 };
    // SAFETY: a null system name means this computer; `luid` is a valid place for the identifier.
    #[allow(unsafe_code)]
    let found = unsafe { LookupPrivilegeValueW(std::ptr::null(), SE_RESTORE_NAME, &mut luid) };
    let on = found != 0 && {
        let privileges = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }],
        };
        // SAFETY: `privileges` is a valid TOKEN_PRIVILEGES of one entry; the previous state is not asked for.
        #[allow(unsafe_code)]
        let adjusted = unsafe {
            AdjustTokenPrivileges(token, 0, &privileges, 0, std::ptr::null_mut(), std::ptr::null_mut())
        };
        // SAFETY: nothing but this function holds the answer of the last call.
        #[allow(unsafe_code)]
        let left = unsafe { GetLastError() };
        adjusted != 0 && left != ERROR_NOT_ALL_ASSIGNED
    };
    // SAFETY: `token` is the handle that OpenProcessToken made; nothing else closes it.
    #[allow(unsafe_code)]
    let _ = unsafe { CloseHandle(token) };
    on
}

// ---- the places

/// A folder of this test, with the folders the store is given inside it.
pub struct Place {
    pub root: PathBuf,
    pub dirs: Dirs,
}

impl Place {
    pub fn new(what: &str) -> Place {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let root = std::env::temp_dir().join(format!("tnw-store-{what}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let dirs =
            Dirs { config: root.join("config").join("tenawa"), data: root.join("data").join("tenawa") };
        let who = caller();
        eprintln!("[{what}] the account is elevated: {}", who.elevated);
        Place { root, dirs }
    }

    /// The parents of the two folders, made the ordinary way, so that the test can make the
    /// folders themselves.
    pub fn parents(&self) {
        fs::create_dir_all(self.dirs.config.parent().unwrap()).unwrap();
        fs::create_dir_all(self.dirs.data.parent().unwrap()).unwrap();
    }

    pub fn open(&self) -> Store {
        Store::open(&self.dirs).unwrap_or_else(|error| panic!("the store does not open: {error}"))
    }

    pub fn data(&self, name: &str) -> PathBuf {
        self.dirs.data.join(name)
    }
}

/// The descriptor of a folder or file that is the account's alone, with a part to add to the list.
pub fn list(extra: &str, folder: bool) -> String {
    let flags = if folder { "OICI" } else { "" };
    format!("(A;{flags};FA;;;SY)(A;{flags};FA;;;{}){extra}", me())
}

pub fn assert_the_accounts_alone(path: &Path, label: &str) {
    let found = seen(path);
    say(label, &found);
    assert!(found.is_the_accounts_alone(), "{label} is not the account's alone: {found:?}");
}
