//! The route of the rig (Windows only): a token of an ordinary process of the account, made from
//! the own token of the test process, and a child started with it. What decides whether the rig
//! was built is the child's own report of its token ([`crate::rig::judge_child`]), not that these
//! calls succeeded.
//!
//! # The access each call needs, and where the handle gets it
//!
//! - `OpenProcessToken(own process, A)` for the own token (the process token's access list gives its
//!   user full control, so every right below is granted). `A` = `TOKEN_QUERY` (what
//!   `GetTokenInformation` needs), `TOKEN_DUPLICATE` (what `CreateRestrictedToken` needs of the
//!   existing token), `TOKEN_ASSIGN_PRIMARY` (the right a primary token carries to be put in a
//!   process; `CreateProcessAsUserW` asks it of the token it is given, and the restricted token has
//!   the access of this handle), `TOKEN_ADJUST_PRIVILEGES` (`AdjustTokenPrivileges`, to switch on
//!   `SeIncreaseQuotaPrivilege`), `TOKEN_ADJUST_DEFAULT` (what `SetTokenInformation` needs for
//!   `TokenOwner`, `TokenDefaultDacl` and `TokenIntegrityLevel`: it is asked of the **restricted**
//!   token, and that handle gets its rights from this one, so this is where it is asked for).
//! - The restricted token (`CreateRestrictedToken`): a handle with the rights of the own-token
//!   handle above. `SetTokenInformation` (3 calls) needs `TOKEN_ADJUST_DEFAULT` on it;
//!   `CreateProcessAsUserW` needs `TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY` on it.
//! - The process handle `CreateProcessAsUserW` returns has `PROCESS_ALL_ACCESS`: `SYNCHRONIZE`
//!   (`WaitForSingleObject`), `PROCESS_QUERY_LIMITED_INFORMATION` (`GetExitCodeProcess`),
//!   `PROCESS_TERMINATE` (`TerminateProcess`). The thread handle is only closed.
//! - The three files: `SetHandleInformation` needs no right beyond an open handle; the child writes
//!   through the inherited handles (`GENERIC_WRITE` from `File::create`, read from `NUL`).
//!
//! Every `unsafe` here is one call of the operating system in one statement, each with a
//! `// SAFETY:` comment saying why it holds, and each allowed on that statement alone. Every
//! failing step returns a [`RigError`] that names the step and the code Windows gave.

use super::{
    ADMINISTRATORS_SID, Administrators, ChildTest, MEDIUM_LABEL_SID, Report, RigError, SYSTEM_SID,
    TokenFacts, TokenKind, administrators_in, child_env, child_test_args, command_line,
    confirm_engine_process, confirm_process, creation_note_with, environment_block, facts_from_buffers,
    first_sid, groups_of, judge_child, sid_bytes, spawn_lock, step, token_step, write_markers,
};
use crate::guard::bounded;
use std::collections::BTreeMap;
use std::ffi::{OsStr, c_void};
use std::fs::{self, File};
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_NOT_ALL_ASSIGNED, GENERIC_ALL, HANDLE, HANDLE_FLAG_INHERIT,
    LUID, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::TOKEN_ADJUST_DEFAULT;
use windows_sys::Win32::Security::{
    ACL, ACL_REVISION, AddAccessAllowedAce, AdjustTokenPrivileges, CreateRestrictedToken,
    DISABLE_MAX_PRIVILEGE, GetTokenInformation, InitializeAcl, LUA_TOKEN, LUID_AND_ATTRIBUTES,
    LookupPrivilegeValueW, SE_INCREASE_QUOTA_NAME, SE_PRIVILEGE_ENABLED, SID_AND_ATTRIBUTES,
    SetTokenInformation, TOKEN_ADJUST_PRIVILEGES, TOKEN_ASSIGN_PRIMARY, TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE,
    TOKEN_MANDATORY_LABEL, TOKEN_OWNER, TOKEN_PRIVILEGES, TOKEN_QUERY, TokenDefaultDacl, TokenElevation,
    TokenElevationType, TokenGroups, TokenIntegrityLevel, TokenOwner, TokenUser,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicProcessIdList,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT,
    CreateProcessAsUserW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
    GetExitCodeProcess, GetProcessTimes, InitializeProcThreadAttributeList, OpenProcess, OpenProcessToken,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE, QueryFullProcessImageNameW, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};

/// How long a child test may run (the test of the Windows job has 45 minutes in all).
pub const CHILD_TEST_LIMIT: Duration = Duration::from_secs(150);

/// How the child is created (the table of what each flag is, and the words said of it when it could not start,
/// are in `rig`; this is the same flags from the constants of Windows, tied to that table below).
const CREATION_FLAGS: u32 = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW;
const _: () = assert!(
    CREATION_FLAGS == super::creation_flags(),
    "the flags of the creation are not the ones the table says"
);

/// `SE_GROUP_INTEGRITY`: the attribute of the label of an integrity level.
const SE_GROUP_INTEGRITY: u32 = 0x20;

static FILES: AtomicU64 = AtomicU64::new(0);

/// What to run, and where its files go.
#[derive(Debug, Clone)]
pub struct Spec<'a> {
    pub program: &'a Path,
    pub args: &'a [String],
    /// The whole environment of the child; nothing is taken from this process.
    pub env: &'a BTreeMap<String, String>,
    /// The working folder of the child: a folder of the scratch folder.
    pub cwd: &'a Path,
    /// Where the files with the child's output are made.
    pub scratch: &'a Path,
    /// A word in the names of those files.
    pub label: &'a str,
    pub limit: Duration,
}

// ---- small things

/// The code of the last error of the calling thread.
fn last_code() -> u32 {
    std::io::Error::last_os_error().raw_os_error().and_then(|code| u32::try_from(code).ok()).unwrap_or(0)
}

/// A handle that is closed when it goes out of use.
#[derive(Debug)]
struct Handle(HANDLE);

impl Handle {
    /// The handle itself, which is no longer closed by this value.
    fn into_raw(self) -> HANDLE {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the handle was made by a call that gave it to this value alone, and nothing closes it but this.
            #[allow(unsafe_code)]
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// Bytes at an address that has the alignment Windows structures want (a SID or an access list at a
/// place that is not aligned works on the machines tenawa runs on, but the contract asks for it).
struct Aligned {
    words: Vec<u64>,
}

impl Aligned {
    fn zeroed(len: usize) -> Aligned {
        Aligned { words: vec![0u64; len.div_ceil(8).max(1)] }
    }

    fn from_bytes(bytes: &[u8]) -> Aligned {
        let mut aligned = Aligned::zeroed(bytes.len());
        for (word, chunk) in aligned.words.iter_mut().zip(bytes.chunks(8)) {
            let mut padded = [0u8; 8];
            padded[..chunk.len()].copy_from_slice(chunk);
            *word = u64::from_le_bytes(padded);
        }
        aligned
    }

    fn sid(text: &str, step: &'static str) -> Result<(Aligned, usize), RigError> {
        let bytes = sid_bytes(text).ok_or_else(|| RigError::new(step, format!("`{text}` is not a SID")))?;
        let length = bytes.len();
        Ok((Aligned::from_bytes(&bytes), length))
    }

    fn pointer(&mut self) -> *mut c_void {
        self.words.as_mut_ptr().cast()
    }
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// The bytes of one piece of information of a token. The buffer keeps its place: the structures in
/// it point into it.
fn token_information(token: HANDLE, class: i32, what: &str) -> Result<Vec<u8>, RigError> {
    let mut needed = 0u32;
    // SAFETY: a size query: no buffer is given (null, length 0), `needed` is a place for one u32.
    #[allow(unsafe_code)]
    let _ = unsafe { GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        return Err(RigError::os(
            step::READ_TOKEN,
            &format!("GetTokenInformation ({what}, the size)"),
            last_code(),
        ));
    }
    let mut buffer = vec![0u8; needed as usize];
    // SAFETY: `buffer` has `needed` writable bytes, which is the length that is given.
    #[allow(unsafe_code)]
    let filled =
        unsafe { GetTokenInformation(token, class, buffer.as_mut_ptr().cast(), needed, &mut needed) };
    if filled == 0 {
        return Err(RigError::os(step::READ_TOKEN, &format!("GetTokenInformation ({what})"), last_code()));
    }
    Ok(buffer)
}

fn open_own_token(access: u32, step: &'static str) -> Result<Handle, RigError> {
    // SAFETY: no arguments; it gives a pseudo handle for this process that needs no closing.
    #[allow(unsafe_code)]
    let process = unsafe { GetCurrentProcess() };
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `token` is a valid place for the handle that is made; `process` is the pseudo handle above.
    #[allow(unsafe_code)]
    let opened = unsafe { OpenProcessToken(process, access, &mut token) };
    if opened == 0 {
        return Err(RigError::os(step, "OpenProcessToken", last_code()));
    }
    Ok(Handle(token))
}

// ---- what this process says about its own token

/// What the token of this very process is like, from the token itself.
///
/// # Errors
///
/// What could not be opened or read.
pub fn own_facts() -> Result<TokenFacts, RigError> {
    let token = open_own_token(TOKEN_QUERY, step::OPEN_TOKEN)?;
    let user = token_information(token.0, TokenUser, "the account")?;
    let groups = token_information(token.0, TokenGroups, "the groups")?;
    let owner = token_information(token.0, TokenOwner, "the default owner")?;
    let label = token_information(token.0, TokenIntegrityLevel, "the integrity level")?;
    let elevation = token_information(token.0, TokenElevation, "the elevation")?;
    let elevation_type = token_information(token.0, TokenElevationType, "the elevation type")?;
    facts_from_buffers(&user, &groups, &owner, &label, &elevation, &elevation_type)
        .map_err(|why| RigError::new(step::READ_TOKEN, why))
}

/// Say what this process's token is like, as the line of [`TokenFacts::line`] (or, when it cannot be
/// read, as `RIG-FACTS-ERROR <step>: <reason>`), on the standard output. A child test does this as
/// its first act: the parent judges the line.
pub fn print_own_facts() {
    let line = match own_facts() {
        Ok(facts) => facts.line(),
        Err(error) => format!("RIG-FACTS-ERROR {error}"),
    };
    let mut out = std::io::stdout();
    // A line of its own: the test program has written `test <name> ... ` before it, without a new line.
    let _ = writeln!(out, "\n{line}");
    let _ = out.flush();
}

// ---- the token of an ordinary process

/// Make `SeIncreaseQuotaPrivilege`, which `CreateProcessAsUserW` asks for and an elevated token
/// holds switched off, switched on in `token`. `None` when it is on; else what is to be said.
fn enable_quota_privilege(token: HANDLE) -> Option<String> {
    let mut luid = LUID { LowPart: 0, HighPart: 0 };
    // SAFETY: a null system name means this computer; `luid` is a valid place for the identifier.
    #[allow(unsafe_code)]
    let found = unsafe { LookupPrivilegeValueW(std::ptr::null(), SE_INCREASE_QUOTA_NAME, &mut luid) };
    if found == 0 {
        return Some(format!("SeIncreaseQuotaPrivilege has no identifier (error {})", last_code()));
    }
    let privileges = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }],
    };
    // SAFETY: `privileges` is a valid TOKEN_PRIVILEGES of one entry; the previous state is not asked for.
    #[allow(unsafe_code)]
    let adjusted = unsafe {
        AdjustTokenPrivileges(token, 0, &privileges, 0, std::ptr::null_mut(), std::ptr::null_mut())
    };
    let code = last_code();
    if adjusted == 0 {
        return Some(format!("SeIncreaseQuotaPrivilege could not be switched on (error {code})"));
    }
    if code == ERROR_NOT_ALL_ASSIGNED {
        return Some("SeIncreaseQuotaPrivilege is not held by this process".to_string());
    }
    None
}

/// The token of an ordinary process of the account: the own token of this process with the
/// Administrators group disabled for good and the privileges taken away, the account as default
/// owner, the account and SYSTEM as the default access list, and the Medium integrity level. The
/// returned note says what could not be done that Windows may still not need.
///
/// With `lua` the restricted token is also made a LUA token (`CreateRestrictedToken`'s `LUA_TOKEN`: "the new token is
/// a LUA token", the kind UAC's own filtered token is), which is the way to a token that Windows may call not elevated:
/// a plain restricted copy of an elevated token still reads as elevated. If that token cannot be made or used, [`run`]
/// tries again without it.
fn make_token(lua: bool) -> Result<(Handle, Option<String>), RigError> {
    let own = open_own_token(
        TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_PRIVILEGES | TOKEN_ADJUST_DEFAULT,
        step::OPEN_TOKEN,
    )?;
    let note = enable_quota_privilege(own.0);
    let user_buffer = token_information(own.0, TokenUser, "the account")?;
    let user = first_sid(&user_buffer)
        .ok_or_else(|| RigError::new(step::READ_TOKEN, "the account of the token cannot be read"))?;
    let groups_buffer = token_information(own.0, TokenGroups, "the groups")?;
    let groups = groups_of(&groups_buffer)
        .ok_or_else(|| RigError::new(step::READ_TOKEN, "the groups of the token cannot be read"))?;

    // 1. Restrict: the Administrators group is switched off for good (only when it is in the token:
    //    an ordinary account has none), and every privilege but the bypass of traverse checking goes.
    let (mut administrators, _) = Aligned::sid(ADMINISTRATORS_SID, step::RESTRICT_TOKEN)?;
    let to_disable = SID_AND_ATTRIBUTES { Sid: administrators.pointer(), Attributes: 0 };
    let in_token = administrators_in(&groups) != Administrators::Absent;
    let mut restricted: HANDLE = std::ptr::null_mut();
    // SAFETY: `own.0` is an open token with the access `CreateRestrictedToken` asks for; `to_disable` is one
    // valid SID_AND_ATTRIBUTES over a SID that outlives the call (the count is 0 when it is left out);
    // no privilege list and no restricting SIDs are given; `restricted` is a place for the new handle.
    #[allow(unsafe_code)]
    let made = unsafe {
        CreateRestrictedToken(
            own.0,
            DISABLE_MAX_PRIVILEGE | if lua { LUA_TOKEN } else { 0 },
            u32::from(in_token),
            if in_token { std::ptr::from_ref(&to_disable) } else { std::ptr::null() },
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            &mut restricted,
        )
    };
    if made == 0 {
        return Err(RigError::os(step::RESTRICT_TOKEN, "CreateRestrictedToken", last_code()));
    }
    let token = Handle(restricted);

    // 2. The account is the default owner of what the child makes.
    let (mut account, _) = Aligned::sid(&user, step::OWNER)?;
    let owner = TOKEN_OWNER { Owner: account.pointer() };
    // SAFETY: `token.0` is the open token made above; `owner` is a TOKEN_OWNER over a SID that outlives the call,
    // and the length given is its size.
    #[allow(unsafe_code)]
    let set = unsafe {
        SetTokenInformation(
            token.0,
            TokenOwner,
            std::ptr::addr_of!(owner).cast(),
            u32::try_from(std::mem::size_of::<TOKEN_OWNER>()).unwrap_or(0),
        )
    };
    if set == 0 {
        return Err(RigError::os(step::OWNER, "SetTokenInformation (the default owner)", last_code()));
    }

    // 3. The access list of what the child makes without saying is the account and SYSTEM (that of an
    //    elevated token is the Administrators group and SYSTEM, and the group is deny-only now).
    let (mut system, system_length) = Aligned::sid(SYSTEM_SID, step::DEFAULT_ACCESS_LIST)?;
    let account_length = sid_bytes(&user).map_or(0, |bytes| bytes.len());
    let acl_size = (8 + 2 * 8 + system_length + account_length + 3) & !3;
    let mut acl = Aligned::zeroed(acl_size);
    let acl_pointer = acl.pointer().cast::<ACL>();
    // SAFETY: `acl_pointer` points at `acl_size` writable bytes, aligned, which is the length that is given.
    #[allow(unsafe_code)]
    let initialized =
        unsafe { InitializeAcl(acl_pointer, u32::try_from(acl_size).unwrap_or(0), ACL_REVISION) };
    if initialized == 0 {
        return Err(RigError::os(step::DEFAULT_ACCESS_LIST, "InitializeAcl", last_code()));
    }
    for (what, sid) in [("SYSTEM", system.pointer()), ("the account", account.pointer())] {
        // SAFETY: `acl_pointer` is the list made above, which has room for both entries; `sid` is a valid SID that outlives the call.
        #[allow(unsafe_code)]
        let added = unsafe { AddAccessAllowedAce(acl_pointer, ACL_REVISION, GENERIC_ALL, sid) };
        if added == 0 {
            return Err(RigError::os(
                step::DEFAULT_ACCESS_LIST,
                &format!("AddAccessAllowedAce ({what})"),
                last_code(),
            ));
        }
    }
    let default_list = TOKEN_DEFAULT_DACL { DefaultDacl: acl_pointer };
    // SAFETY: `token.0` is the open token made above; `default_list` is a TOKEN_DEFAULT_DACL over the list made above, which outlives the call.
    #[allow(unsafe_code)]
    let set = unsafe {
        SetTokenInformation(
            token.0,
            TokenDefaultDacl,
            std::ptr::addr_of!(default_list).cast(),
            u32::try_from(std::mem::size_of::<TOKEN_DEFAULT_DACL>()).unwrap_or(0),
        )
    };
    if set == 0 {
        return Err(RigError::os(
            step::DEFAULT_ACCESS_LIST,
            "SetTokenInformation (the default access list)",
            last_code(),
        ));
    }

    // 4. The integrity level is Medium.
    let (mut medium, medium_length) = Aligned::sid(MEDIUM_LABEL_SID, step::INTEGRITY)?;
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES { Sid: medium.pointer(), Attributes: SE_GROUP_INTEGRITY },
    };
    let label_size = std::mem::size_of::<TOKEN_MANDATORY_LABEL>() + medium_length;
    // SAFETY: `token.0` is the open token made above; `label` is a TOKEN_MANDATORY_LABEL over a SID that outlives the call, and the length is the size of the structure and the SID, as the documentation gives it.
    #[allow(unsafe_code)]
    let set = unsafe {
        SetTokenInformation(
            token.0,
            TokenIntegrityLevel,
            std::ptr::addr_of!(label).cast(),
            u32::try_from(label_size).unwrap_or(0),
        )
    };
    if set == 0 {
        return Err(RigError::os(step::INTEGRITY, "SetTokenInformation (the integrity level)", last_code()));
    }
    Ok((token, note))
}

// ---- the child

/// Give back the list of attributes of a process creation.
#[allow(unsafe_code)]
fn delete_list(list: *mut c_void) {
    // SAFETY: `list` is a list that `InitializeProcThreadAttributeList` initialized and nothing uses after this call.
    unsafe { DeleteProcThreadAttributeList(list) }
}

/// A file that a child may inherit, whose handle is made so.
fn inheritable(file: &File, step: &'static str) -> Result<(), RigError> {
    // SAFETY: the handle is open and belongs to `file`, which outlives the call; only its inherit flag is changed.
    #[allow(unsafe_code)]
    let set = unsafe { SetHandleInformation(file.as_raw_handle(), HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
    if set == 0 {
        return Err(RigError::os(step, "SetHandleInformation", last_code()));
    }
    Ok(())
}

fn file_error(what: &str, path: &Path, error: &std::io::Error) -> RigError {
    RigError::new(step::FILES, format!("{what} {}: {error}", path.display()))
}

/// Run `spec.program` in a token made by [`make_token`], wait for it (at most `spec.limit`) and
/// say what it did. A child that is still running at the limit is ended, and that is a failure of
/// the step `wait`.
///
/// # Errors
///
/// The step that failed, with the code Windows gave.
pub fn run(spec: &Spec<'_>) -> Result<Report, RigError> {
    match run_once(spec, true) {
        Err(error) if token_step(error.step) => {
            // The LUA token could not be made or used: the plain restricted token, and the reason said.
            let mut report = run_once(spec, false)?;
            report.lua_fallback = Some(error.to_string());
            Ok(report)
        }
        other => other,
    }
}

/// What a start made: the process and its first thread (suspended or not), and the files of its words.
struct Started {
    process: Handle,
    thread: Handle,
    process_id: u32,
    out_path: PathBuf,
    err_path: PathBuf,
}

/// Start `spec.program` in a token made by [`make_token`] with the base creation flags and `extra` ones
/// (suspended, a new process group). Nothing is waited for.
///
/// `stdin`: what the child reads. `None` is NUL (it reads nothing and ends at once on end of input); `Some` is
/// the open end of a named pipe of this test that the test holds the other end of, handed over like the files of the
/// words. It is opened ONCE by the caller (a second open of a pipe whose client end was closed by a failed attempt
/// would not connect), and this function only lets the child inherit it; it stays open for the caller.
fn start_child(spec: &Spec<'_>, lua: bool, extra: u32, stdin: Option<&File>) -> Result<Started, RigError> {
    let (token, quota_note) = make_token(lua)?;
    let environment = environment_block(spec.env).map_err(|why| RigError::new(step::ENVIRONMENT, why))?;

    // From the first handle that is made inheritable until the last one of this process is closed, no other
    // start of a process by this test program may happen (see `spawn_lock`).
    let spawning = spawn_lock();
    // Files for what the child says; only they (and NUL for what it reads) are inherited.
    let number = FILES.fetch_add(1, Ordering::Relaxed);
    let stem = format!("{}-{}-{number}", spec.label, std::process::id());
    let out_path: PathBuf = spec.scratch.join(format!("{stem}.out"));
    let err_path: PathBuf = spec.scratch.join(format!("{stem}.err"));
    let nul;
    let input: &File = match stdin {
        Some(file) => file,
        None => {
            nul = File::open("NUL").map_err(|error| file_error("cannot open", Path::new("NUL"), &error))?;
            &nul
        }
    };
    let output = File::create(&out_path).map_err(|error| file_error("cannot make", &out_path, &error))?;
    let errors = File::create(&err_path).map_err(|error| file_error("cannot make", &err_path, &error))?;
    for file in [input, &output, &errors] {
        inheritable(file, step::FILES)?;
    }
    let handles: [HANDLE; 3] = [input.as_raw_handle(), output.as_raw_handle(), errors.as_raw_handle()];

    // The list of the handles the child gets: nothing else of this process is inherited.
    let mut size = 0usize;
    // SAFETY: a size query: no list is given (null), `size` is a place for the size that is needed.
    #[allow(unsafe_code)]
    let _ = unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size) };
    if size == 0 {
        let code = last_code();
        let why = if code == ERROR_INSUFFICIENT_BUFFER { "it asked for no room" } else { "it failed" };
        return Err(RigError::os(
            step::CREATE_PROCESS,
            &format!("InitializeProcThreadAttributeList (the size; {why})"),
            code,
        ));
    }
    let mut list_room = Aligned::zeroed(size);
    let list = list_room.pointer();
    // SAFETY: `list` points at `size` writable bytes, aligned, which is the size the query above asked for.
    #[allow(unsafe_code)]
    let initialized = unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) };
    if initialized == 0 {
        return Err(RigError::os(step::CREATE_PROCESS, "InitializeProcThreadAttributeList", last_code()));
    }
    // SAFETY: `list` is the list initialized above; `handles` holds three open, inheritable handles and
    // outlives the process creation, and the size given is that of the array.
    #[allow(unsafe_code)]
    let updated = unsafe {
        UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            handles.as_ptr().cast(),
            std::mem::size_of_val(&handles),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    let update_code = last_code();

    let program = wide(spec.program.as_os_str());
    let folder = wide(spec.cwd.as_os_str());
    let line = command_line(&spec.program.display().to_string(), spec.args);
    let mut command: Vec<u16> = line.encode_utf16().chain(std::iter::once(0)).collect();
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = u32::try_from(std::mem::size_of::<STARTUPINFOEXW>()).unwrap_or(0);
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = handles[0];
    startup.StartupInfo.hStdOutput = handles[1];
    startup.StartupInfo.hStdError = handles[2];
    startup.lpAttributeList = list;
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: `token.0` is a primary token that is a restricted version of this process's own; `program`, `command` (writable, ended by a zero), `environment` (zero-ended strings ended by one more zero, with CREATE_UNICODE_ENVIRONMENT) and `folder` are zero-ended and outlive the call; `startup` is a STARTUPINFOEXW whose size is in `cb` and whose list is the one initialized above; `info` is a place for the answer.
    #[allow(unsafe_code)]
    let created = if updated == 0 {
        0
    } else {
        unsafe {
            CreateProcessAsUserW(
                token.0,
                program.as_ptr(),
                command.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                CREATION_FLAGS | extra,
                environment.as_ptr().cast(),
                folder.as_ptr(),
                std::ptr::addr_of!(startup.StartupInfo),
                &mut info,
            )
        }
    };
    let create_code = last_code();
    delete_list(list);
    if updated == 0 {
        return Err(RigError::os(
            step::CREATE_PROCESS,
            "UpdateProcThreadAttribute (the handle list)",
            update_code,
        ));
    }
    if created == 0 {
        let mut error = RigError::os(step::CREATE_PROCESS, "CreateProcessAsUserW", create_code);
        error.reason.push_str(&format!("; {}", creation_note_with(extra)));
        if let Some(note) = quota_note {
            error.reason.push_str(&format!("; {note}"));
        }
        return Err(error);
    }
    let process = Handle(info.hProcess);
    let thread = Handle(info.hThread);
    drop((output, errors));
    drop(spawning);
    Ok(Started { process, thread, process_id: info.dwProcessId, out_path, err_path })
}

/// One try of [`run`], with the LUA token or without it.
fn run_once(spec: &Spec<'_>, lua: bool) -> Result<Report, RigError> {
    let Started { process, process_id, out_path, err_path, .. } = start_child(spec, lua, 0, None)?;
    // Wait, at most `limit`.
    let millis = u32::try_from(spec.limit.as_millis()).unwrap_or(u32::MAX - 1).min(u32::MAX - 1);
    // SAFETY: `process.0` is the open handle of the process just made, which has the right to be waited for.
    #[allow(unsafe_code)]
    let waited = unsafe { WaitForSingleObject(process.0, millis) };
    let read = |path: &Path| String::from_utf8_lossy(&fs::read(path).unwrap_or_default()).into_owned();
    if waited == WAIT_TIMEOUT {
        // What the child started is ended with it (its tree), then the child itself. `process` is open: the
        // number is the child's and cannot be given to another process meanwhile.
        end_process_tree(process_id);
        // SAFETY: `process.0` is the open handle of the process just made, which was made with the right to end it.
        #[allow(unsafe_code)]
        let _ = unsafe { TerminateProcess(process.0, 1) };
        return Err(RigError::new(
            step::WAIT,
            format!(
                "the child did not end within {} s and was ended; what it said: {}",
                spec.limit.as_secs(),
                bounded(&format!("{}\n{}", read(&out_path), read(&err_path)), 600)
            ),
        ));
    }
    if waited != WAIT_OBJECT_0 {
        return Err(RigError::os(step::WAIT, "WaitForSingleObject", last_code()));
    }
    let mut code = 0u32;
    // SAFETY: `process.0` is the open handle of the process, which has ended; `code` is a place for one u32.
    #[allow(unsafe_code)]
    let got = unsafe { GetExitCodeProcess(process.0, &mut code) };
    if got == 0 {
        return Err(RigError::os(step::EXIT_CODE, "GetExitCodeProcess", last_code()));
    }
    Ok(Report {
        exit_code: code,
        process_id,
        token: if lua { TokenKind::Lua } else { TokenKind::Restricted },
        lua_fallback: None,
        stdout: read(&out_path),
        stderr: read(&err_path),
    })
}

// ---- a child that keeps running, held in a job

/// A lowered child that keeps running, and the job that holds it and everything it starts. The child is made
/// suspended, put into a job whose one limit is that it ends everything in it when the last handle to it is
/// closed (and that no process of it may break away), and only then let run. The test holds the job: when this
/// value is dropped, also when the test panics, every process in the job ends.
///
/// Whatever is ended here is ended through the job handle (`end`, the drop) or through the held process handle
/// of the child (a wait, the exit code): never by a number.
#[derive(Debug)]
pub struct HeldChild {
    job: Option<Handle>,
    process: Handle,
    process_id: u32,
    out_path: PathBuf,
    err_path: PathBuf,
    /// Which token the child ran with.
    pub token: TokenKind,
    /// Why the LUA token was given up for the plain restricted one, when it was.
    pub lua_fallback: Option<String>,
}

/// The job object: ends everything in it when its last handle is closed, and lets nothing break away.
fn make_job() -> Result<Handle, RigError> {
    // SAFETY: an unnamed job with no security attributes (it is reached only through the handle this gives);
    // the answer is null or a handle of ours.
    #[allow(unsafe_code)]
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(RigError::os(step::JOB, "CreateJobObjectW", last_code()));
    }
    let job = Handle(job);
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    // The one limit: the job ends what is in it when its last handle is closed. No breakaway is allowed (neither
    // JOB_OBJECT_LIMIT_BREAKAWAY_OK nor JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK), so a process of it cannot leave.
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: `job.0` is the job just made; `limits` is a JOBOBJECT_EXTENDED_LIMIT_INFORMATION and the length
    // given is its size.
    #[allow(unsafe_code)]
    let set = unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            std::ptr::addr_of!(limits).cast(),
            u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).unwrap_or(0),
        )
    };
    if set == 0 {
        return Err(RigError::os(
            step::JOB,
            "SetInformationJobObject (kill on close, no breakaway)",
            last_code(),
        ));
    }
    Ok(job)
}

/// Whether this process is in a job already (the runner may run it in one): said in the failure text when the
/// child cannot be put in a job of its own.
fn this_process_is_in_a_job() -> String {
    let mut inside = 0;
    // SAFETY: no arguments; it gives a pseudo handle for this process that needs no closing.
    #[allow(unsafe_code)]
    let process = unsafe { GetCurrentProcess() };
    // SAFETY: `process` is the pseudo handle above, no job is named (any job), `inside` is a place for the answer.
    #[allow(unsafe_code)]
    let asked = unsafe { IsProcessInJob(process, std::ptr::null_mut(), &mut inside) };
    if asked == 0 {
        format!("IsProcessInJob failed with the OS error code {}", last_code())
    } else if inside != 0 {
        "this process is in a job already".to_string()
    } else {
        "this process is in no job".to_string()
    }
}

/// Start `spec.program` as a lowered child that keeps running, held in a job (see [`HeldChild`]). With
/// `new_process_group` the child leads a new process group (so that a console break can be sent to it alone).
/// The LUA token is tried first and given up for the plain restricted one, as for [`run`].
///
/// # Errors
///
/// The step that failed. A child that could not be put in a job is ended before it ran an instruction.
pub fn start_held(spec: &Spec<'_>, new_process_group: bool) -> Result<HeldChild, RigError> {
    start_held_reading(spec, new_process_group, None)
}

/// [`start_held`] for a child that reads its standard input from the named pipe `stdin` (a path that this test
/// made and holds the other end of: the pipe is opened here for reading and the child gets that end; when the test
/// drops its end the child reads end of input). With `None` it is [`start_held`].
///
/// # Errors
///
/// The step that failed; a pipe that cannot be opened is the step of the files.
pub fn start_held_reading(
    spec: &Spec<'_>,
    new_process_group: bool,
    stdin: Option<&Path>,
) -> Result<HeldChild, RigError> {
    // The pipe is opened once, for both attempts (the retry with another token must find it as the first attempt did).
    let opened = match stdin {
        Some(path) => Some(File::open(path).map_err(|error| file_error("cannot open", path, &error))?),
        None => None,
    };
    let input = opened.as_ref();
    match start_held_once(spec, true, new_process_group, input) {
        Err(error) if token_step(error.step) => {
            let mut held = start_held_once(spec, false, new_process_group, input)?;
            held.lua_fallback = Some(error.to_string());
            Ok(held)
        }
        other => other,
    }
}

fn start_held_once(
    spec: &Spec<'_>,
    lua: bool,
    new_process_group: bool,
    stdin: Option<&File>,
) -> Result<HeldChild, RigError> {
    let extra = CREATE_SUSPENDED | if new_process_group { CREATE_NEW_PROCESS_GROUP } else { 0 };
    let started = start_child(spec, lua, extra, stdin)?;
    let Started { process, thread, process_id, out_path, err_path } = started;
    let job = match make_job() {
        Ok(job) => job,
        Err(error) => {
            end_suspended(&process);
            return Err(error);
        }
    };
    // SAFETY: `job.0` is the job made above; `process.0` is the open handle of the process just made, with the
    // right to be put in a job (`PROCESS_SET_QUOTA | PROCESS_TERMINATE`, which `CreateProcessAsUserW` gives).
    #[allow(unsafe_code)]
    let assigned = unsafe { AssignProcessToJobObject(job.0, process.0) };
    if assigned == 0 {
        let code = last_code();
        end_suspended(&process);
        return Err(RigError::os(
            step::ASSIGN,
            &format!(
                "AssignProcessToJobObject refused the child ({}; {})",
                this_process_is_in_a_job(),
                creation_note_with(extra)
            ),
            code,
        ));
    }
    // SAFETY: `thread.0` is the open handle of the suspended first thread of the process, which was made suspended.
    #[allow(unsafe_code)]
    let resumed = unsafe { ResumeThread(thread.0) };
    if resumed == u32::MAX {
        let code = last_code();
        // The job holds the child: closing it (dropping `job`) ends it.
        return Err(RigError::os(step::RESUME, "ResumeThread", code));
    }
    Ok(HeldChild {
        job: Some(job),
        process,
        process_id,
        out_path,
        err_path,
        token: if lua { TokenKind::Lua } else { TokenKind::Restricted },
        lua_fallback: None,
    })
}

/// End a child that was made suspended and could not be held: it has run nothing, and its handle is open.
fn end_suspended(process: &Handle) {
    // SAFETY: `process.0` is the open handle of the process just made, which was made with the right to end it.
    #[allow(unsafe_code)]
    let _ = unsafe { TerminateProcess(process.0, 1) };
}

impl HeldChild {
    /// The process id of the child (it is held by an open handle, so the number is its own).
    pub fn process_id(&self) -> u32 {
        self.process_id
    }

    /// What the child has said so far on its standard output.
    pub fn stdout(&self) -> String {
        String::from_utf8_lossy(&fs::read(&self.out_path).unwrap_or_default()).into_owned()
    }

    /// What the child has said so far on its standard error.
    pub fn stderr(&self) -> String {
        String::from_utf8_lossy(&fs::read(&self.err_path).unwrap_or_default()).into_owned()
    }

    /// Wait at most `limit` for the child to end: its exit code, or `None` while it is still running.
    ///
    /// # Errors
    ///
    /// What cannot be asked of the handle.
    pub fn wait_for_exit(&self, limit: Duration) -> Result<Option<u32>, RigError> {
        let millis = u32::try_from(limit.as_millis()).unwrap_or(u32::MAX - 1).min(u32::MAX - 1);
        // SAFETY: `self.process.0` is the open handle of the child, which has the right to be waited for.
        #[allow(unsafe_code)]
        let waited = unsafe { WaitForSingleObject(self.process.0, millis) };
        if waited == WAIT_TIMEOUT {
            return Ok(None);
        }
        if waited != WAIT_OBJECT_0 {
            return Err(RigError::os(step::WAIT, "WaitForSingleObject (the held child)", last_code()));
        }
        let mut code = 0u32;
        // SAFETY: `self.process.0` is the open handle of the process, which has ended; `code` is a place for one u32.
        #[allow(unsafe_code)]
        let got = unsafe { GetExitCodeProcess(self.process.0, &mut code) };
        if got == 0 {
            return Err(RigError::os(step::EXIT_CODE, "GetExitCodeProcess (the held child)", last_code()));
        }
        Ok(Some(code))
    }

    /// End everything in the job now, through the job handle (and say so when it is already closed).
    pub fn end(&self) {
        if let Some(job) = &self.job {
            // SAFETY: `job.0` is the open handle of the job this value holds; the right to end it is the one
            // the creator of a job has.
            #[allow(unsafe_code)]
            let _ = unsafe { TerminateJobObject(job.0, 1) };
        }
    }

    /// Close the job handle: everything in the job ends (the same as dropping this value, but the child's own
    /// handle stays open so that its end can still be seen).
    pub fn close_job(&mut self) {
        self.job = None;
    }

    /// Whether the job handle is still held.
    pub fn holds_job(&self) -> bool {
        self.job.is_some()
    }

    /// The numbers of the processes that are in the job right now (the child and what it started), asked of the
    /// job through the handle this value holds: a test that must show that the child started no other program
    /// (an engine, for one) looks here, and no program is looked for by its name.
    ///
    /// # Errors
    ///
    /// The job is closed, or what the system said.
    pub fn processes_in_job(&self) -> Result<Vec<u32>, RigError> {
        let Some(job) = &self.job else {
            return Err(RigError::new(step::JOB, "the job is closed: nothing can be asked of it"));
        };
        // Room for 256 numbers after the two counts; a job with more is a failure to say, not a cut list.
        const ROOM: usize = 256;
        let header = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
        let mut buffer = vec![0usize; header / std::mem::size_of::<usize>() + ROOM];
        let size = u32::try_from(buffer.len() * std::mem::size_of::<usize>()).unwrap_or(0);
        // SAFETY: `job.0` is the open handle of the job this value holds; `buffer` has `size` writable bytes and is
        // aligned for the structure (it is made of `usize`, which the list holds); the last argument may be null.
        #[allow(unsafe_code)]
        let asked = unsafe {
            QueryInformationJobObject(
                job.0,
                JobObjectBasicProcessIdList,
                buffer.as_mut_ptr().cast(),
                size,
                std::ptr::null_mut(),
            )
        };
        if asked == 0 {
            return Err(RigError::os(step::JOB, "QueryInformationJobObject (the process list)", last_code()));
        }
        let bytes: Vec<u8> = buffer.iter().flat_map(|word| word.to_ne_bytes()).collect();
        super::job_list_from(&bytes, header, ROOM)
    }

    /// [`Self::processes_in_job`] with the image of each process: its file name in lower case (no folder, no
    /// account), or `None` when the image cannot be read (a process that ended since the list, or one that may not
    /// be opened). For a test that must show that a service started no program of its own: a console host is
    /// no program of the service's, an engine would be one.
    ///
    /// # Errors
    ///
    /// What [`Self::processes_in_job`] says.
    pub fn processes_in_job_with_images(&self) -> Result<Vec<(u32, Option<String>)>, RigError> {
        Ok(self.processes_in_job()?.into_iter().map(|pid| (pid, image_file_name_of(pid))).collect())
    }
}

/// The file name (lower case) of the image of the process `pid`, if it can be opened for a query and read.
fn image_file_name_of(pid: u32) -> Option<String> {
    // SAFETY: only the right to query a limited set of facts of the process is asked for; the answer is null or a
    // handle of ours, which `Handle` closes.
    #[allow(unsafe_code)]
    let opened = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if opened.is_null() {
        return None;
    }
    let handle = Handle(opened);
    image_of(handle.0)?.file_name().map(|name| name.to_string_lossy().to_ascii_lowercase())
}

/// A process that is only watched: a handle to it that allows a wait and a look at its image and creation time.
/// It never ends anything. The process id it is opened by is one a process of the job wrote down; the handle is
/// kept only when the image and the creation time are those expected (see [`confirm_process`]).
#[derive(Debug)]
pub struct Watched {
    handle: Handle,
}

impl Watched {
    /// Open the process `pid` for watching and confirm that it runs `expected` and was created at or after `floor`.
    ///
    /// # Errors
    ///
    /// Why the process is not the one expected (nothing is held then).
    pub fn open(pid: u32, expected: &Path, floor: u64) -> Result<Watched, String> {
        // SAFETY: only a handle with the right to wait for the process and to read its image and times is asked
        // for; the answer is null or a handle of ours.
        #[allow(unsafe_code)]
        let opened = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid) };
        let code = last_code();
        let held = !opened.is_null();
        let handle = Handle(opened);
        let (image, created) = if held { (image_of(handle.0), created_of(handle.0)) } else { (None, None) };
        confirm_process(held, expected, image.as_deref(), floor, created).map_err(|why| {
            format!(
                "process {pid}: {why}{}",
                if held { String::new() } else { format!(" (OpenProcess: error {code})") }
            )
        })?;
        Ok(Watched { handle })
    }

    /// Whether the process has ended, waiting at most `wait` for it to.
    pub fn has_ended(&self, wait: Duration) -> bool {
        let millis = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX - 1).min(u32::MAX - 1);
        // SAFETY: `self.handle.0` is the open handle of the process, which has the right to be waited for.
        #[allow(unsafe_code)]
        let waited = unsafe { WaitForSingleObject(self.handle.0, millis) };
        waited == WAIT_OBJECT_0
    }
}

/// End the process `pid` and every process it started that is still there (what `taskkill /T` does).
///
/// **Only while the caller holds an open handle to that very process**: then the number cannot belong to
/// another one. There are two such places and no other: the timeout of [`run`] (its `process` handle is open)
/// and [`EngineProcess::end_tree`] (its handle is open and was confirmed to be the engine the space started).
/// A test of the repository fails when this is called anywhere else, or when the space names `taskkill`.
fn end_process_tree(pid: u32) {
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let spawning = spawn_lock();
    let spawned = std::process::Command::new(format!(r"{system}\System32\taskkill.exe"))
        .args(["/PID", &pid.to_string(), "/F", "/T"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    drop(spawning);
    if let Ok(mut child) = spawned {
        let _ = child.wait();
    }
}

/// A process of the test space that the space holds an open handle to, and has confirmed to be the engine it
/// started (see [`super::confirm_engine_process`]). It is the only way the space ends an engine by force: the
/// process id is given to nothing but this handle's own calls, and the number cannot be reused while the handle
/// is open.
#[derive(Debug)]
pub struct EngineProcess {
    /// The handle, as the number it is (a `HANDLE` is not `Send`; this value is).
    raw: usize,
    pid: u32,
}

impl EngineProcess {
    /// Open the process that serves the pipe `pipe_name` (a name in the pipe folder, `herdr-core-<user>-<session>.sock`)
    /// and confirm it as the engine of this space: the kernel says which process serves the pipe
    /// (`GetNamedPipeServerProcessId`, asked of a client handle to the pipe), a handle to that process is opened at
    /// once, and as a second check its image is the engine program `expected` and it was created at or after
    /// `floor` (a `FILETIME`). The process id the engine said of itself is not used.
    ///
    /// # Errors
    ///
    /// Why the process is not to be trusted (nothing is held then).
    pub fn open_serving(pipe_name: &str, expected: &Path, floor: u64) -> Result<EngineProcess, String> {
        // Only the rights to read the security and the attributes: nothing is sent, and the engine sees a client
        // that connects and says nothing.
        let pipe = std::fs::OpenOptions::new()
            .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
            .open(format!(r"\\.\pipe\{pipe_name}"))
            .map_err(|error| {
                format!("the pipe {pipe_name} cannot be opened to ask who serves it: {error}")
            })?;
        let mut pid = 0u32;
        // SAFETY: `pipe` is an open handle to the client end of a named pipe; `pid` is a place for one u32.
        #[allow(unsafe_code)]
        let asked = unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) };
        let served = if asked == 0 {
            return Err(format!(
                "the kernel did not say who serves the pipe {pipe_name} (GetNamedPipeServerProcessId: error {})",
                last_code()
            ));
        } else {
            Some(true)
        };
        // SAFETY: only a handle to the process is asked for, with the rights to read its image and times, to end
        // it and to wait for it; the answer is null or a handle of ours. The process id is the one the kernel
        // gave for the pipe just now, and the check below confirms what the handle is.
        #[allow(unsafe_code)]
        let opened = unsafe {
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | SYNCHRONIZE, 0, pid)
        };
        let code = last_code();
        let held = !opened.is_null();
        let handle = Handle(opened);
        let (image, created) = if held { (image_of(handle.0), created_of(handle.0)) } else { (None, None) };
        confirm_engine_process(served, held, expected, image.as_deref(), floor, created).map_err(|why| {
            format!(
                "process {pid} serves {pipe_name}: {why}{}",
                if held { String::new() } else { format!(" (OpenProcess: error {code})") }
            )
        })?;
        Ok(EngineProcess { raw: handle.into_raw() as usize, pid })
    }

    /// Whether the process has ended, waiting at most `wait` for it to (through the handle this value holds).
    pub fn has_ended(&self, wait: Duration) -> bool {
        let millis = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX - 1).min(u32::MAX - 1);
        // SAFETY: `self.raw` is the open handle this value holds to the process, with the right to wait for it.
        #[allow(unsafe_code)]
        let waited = unsafe { WaitForSingleObject(self.raw as HANDLE, millis) };
        waited == WAIT_OBJECT_0
    }

    /// The process id (the one that served the pipe; it is this process's number while the handle is open).
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// End the engine and what it started, by force, and wait a moment for it to be gone.
    pub fn end_tree(&self) {
        end_process_tree(self.pid);
        let handle = self.raw as HANDLE;
        // SAFETY: `handle` is the open handle this value holds to the process (the right to end it was asked for).
        #[allow(unsafe_code)]
        let _ = unsafe { TerminateProcess(handle, 1) };
        // SAFETY: the same handle; the right to wait for the process was asked for.
        #[allow(unsafe_code)]
        let _ = unsafe { WaitForSingleObject(handle, 5000) };
    }
}

impl Drop for EngineProcess {
    fn drop(&mut self) {
        drop(Handle(self.raw as HANDLE));
    }
}

/// The right to wait for a process (`SYNCHRONIZE`).
const SYNCHRONIZE: u32 = 0x0010_0000;
/// The right to read the security of an object (`READ_CONTROL`) and the attributes of a file or pipe.
const READ_CONTROL: u32 = 0x0002_0000;
const FILE_READ_ATTRIBUTES: u32 = 0x0000_0080;

/// The path of the program a process runs, from its handle.
fn image_of(process: HANDLE) -> Option<PathBuf> {
    let mut buffer = vec![0u16; 32_768];
    let mut size = u32::try_from(buffer.len()).unwrap_or(0);
    // SAFETY: `buffer` has `size` writable UTF-16 units, which is the length that is given; `process` is an open handle with the right to query it.
    #[allow(unsafe_code)]
    let read = unsafe { QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut size) };
    (read != 0).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..size as usize])))
}

/// When a process was created (a `FILETIME`), from its handle.
fn created_of(process: HANDLE) -> Option<u64> {
    let blank = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user) = (blank, blank, blank, blank);
    // SAFETY: `process` is an open handle with the right to query it; the four places are valid FILETIMEs.
    #[allow(unsafe_code)]
    let read = unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) };
    (read != 0).then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// Run one ignored test of the test program `test_binary` (`--ignored --exact <test>`) as a lowered
/// child, with the environment `env` and a working folder in `scratch`, and judge what it says about
/// its own token ([`judge_child`]): a [`ChildTest`] when it was an ordinary process, else the error
/// that makes the rig `unknown`. What the test itself found is in the report (its exit code and its
/// words); whether it passed is for the parent to assert.
///
/// # Errors
///
/// The step that failed; for `child-facts` also what the child said, cut short.
pub fn run_child_test(
    test_binary: &Path,
    test: &str,
    env: &BTreeMap<String, String>,
    scratch: &Path,
) -> Result<ChildTest, RigError> {
    run_child_test_allowing(test_binary, test, &[], env, scratch)
}

/// [`run_child_test`] for a child that starts children of its own (`rig::grandchild_command`): the tests in
/// `also_allowed` may run as children in this scratch folder too.
///
/// # Errors
///
/// As [`run_child_test`].
pub fn run_child_test_allowing(
    test_binary: &Path,
    test: &str,
    also_allowed: &[&str],
    env: &BTreeMap<String, String>,
    scratch: &Path,
) -> Result<ChildTest, RigError> {
    let (spec_env, args) = child_setup(test, also_allowed, env, scratch)?;
    let report = run(&Spec {
        program: test_binary,
        args: &args,
        env: &spec_env,
        cwd: scratch,
        scratch,
        label: test,
        limit: CHILD_TEST_LIMIT,
    })?;
    match judge_child(&report.stdout) {
        Ok(facts) => Ok(ChildTest { report, facts }),
        Err(mut error) => {
            error.reason.push_str(&format!(
                "; the child: {}; it was started with {}",
                bounded(&report.both(), 500),
                super::creation_note()
            ));
            Err(error)
        }
    }
}

/// What a child test is given: its environment (with the words that say whose child it is) and its arguments, after
/// the marker of the rig was written for it and the tests it may start.
fn child_setup(
    test: &str,
    also_allowed: &[&str],
    env: &BTreeMap<String, String>,
    scratch: &Path,
) -> Result<(BTreeMap<String, String>, Vec<String>), RigError> {
    fs::create_dir_all(scratch).map_err(|error| file_error("cannot make", scratch, &error))?;
    // The child does nothing without these (see `rig::check_child`): its name, this folder, and the
    // folder this one's scratch folder is in; and the file only this run leaves.
    let base = scratch.parent().and_then(Path::parent).unwrap_or(scratch);
    let mut names = vec![test];
    names.extend(also_allowed);
    write_markers(scratch, &names)
        .map_err(|error| file_error("cannot make", &scratch.join(super::MARKER_FILE), &error))?;
    Ok((child_env(env, test, scratch, base), child_test_args(test)))
}

/// Start one ignored test of the test program as a child that keeps running, held in a job
/// ([`start_held`]); its words are read from [`HeldChild::stdout`], and [`judge_child`] says whether it was the
/// ordinary process the rig is meant to make.
///
/// # Errors
///
/// The step that failed.
pub fn start_held_child_test(
    test_binary: &Path,
    test: &str,
    also_allowed: &[&str],
    env: &BTreeMap<String, String>,
    scratch: &Path,
    limit: Duration,
) -> Result<HeldChild, RigError> {
    start_held_child_test_in(test_binary, test, also_allowed, env, scratch, limit, false)
}

/// [`start_held_child_test`], and with `new_process_group` the child leads a process group of its own, so that a
/// console break can be sent to it alone (see [`start_held`]).
///
/// # Errors
///
/// The step that failed.
pub fn start_held_child_test_in(
    test_binary: &Path,
    test: &str,
    also_allowed: &[&str],
    env: &BTreeMap<String, String>,
    scratch: &Path,
    limit: Duration,
    new_process_group: bool,
) -> Result<HeldChild, RigError> {
    let (spec_env, args) = child_setup(test, also_allowed, env, scratch)?;
    start_held(
        &Spec {
            program: test_binary,
            args: &args,
            env: &spec_env,
            cwd: scratch,
            scratch,
            label: test,
            limit,
        },
        new_process_group,
    )
}

/// Whether the pipe `pipe_name` is gone: opening it says "not found". `Err` for any other answer (opened, or refused
/// for another reason).
///
/// # Errors
///
/// What the open said when it was not "not found".
pub fn pipe_is_gone(pipe_name: &str) -> Result<bool, String> {
    match std::fs::OpenOptions::new().access_mode(READ_CONTROL).open(format!(r"\\.\pipe\{pipe_name}")) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(format!("opening the pipe {pipe_name} said: {error}")),
    }
}

/// The integrity level of this very process, read from its token: the one reader the tests use for the parent
/// (High on the runner) and, through a child that prints its facts, for the child (Medium).
///
/// # Errors
///
/// What cannot be read of the token.
pub fn own_integrity() -> Result<super::Integrity, RigError> {
    Ok(own_facts()?.integrity)
}

/// Whether the token of this very process is elevated (a test that needs an elevated parent for
/// its contrast asks).
///
/// # Errors
///
/// What cannot be read of the token of this process.
pub fn this_process_is_elevated() -> Result<bool, RigError> {
    Ok(own_facts()?.elevated)
}
