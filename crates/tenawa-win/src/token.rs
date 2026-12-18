//! The access token of this process: what is read from it, and the calls that read it.

use std::sync::OnceLock;
use tenawa_core::descriptor::{
    Caller, Integrity, elevated_from_token_elevation, integrity_from_token_label, sid_from_token_user,
};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_QUERY, TokenElevation, TokenIntegrityLevel, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

fn last_error() -> String {
    std::io::Error::last_os_error().to_string()
}

/// The bytes of one kind of token information, or what went wrong.
fn token_information(token: HANDLE, class: i32, what: &str) -> Result<Vec<u8>, String> {
    let mut needed = 0u32;
    // SAFETY: a size query: no buffer is given (null, length 0), `needed` is a place for one u32.
    #[allow(unsafe_code)]
    let _ = unsafe { GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        return Err(format!("the size of the {what} of this process cannot be read: {}", last_error()));
    }
    let mut buffer = vec![0u8; needed as usize];
    // SAFETY: `buffer` has `needed` writable bytes, which is the length that is given.
    #[allow(unsafe_code)]
    let filled =
        unsafe { GetTokenInformation(token, class, buffer.as_mut_ptr().cast(), needed, &mut needed) };
    if filled == 0 {
        return Err(format!("the {what} of this process cannot be read: {}", last_error()));
    }
    buffer.truncate(needed as usize);
    Ok(buffer)
}

/// What the token says, read in one opening: the account and the elevation, and the integrity
/// level. The two are separate results: the level cannot be read for a reason of its own, and
/// that must not stop the store and the engine from knowing their account.
struct Facts {
    caller: Result<Caller, String>,
    integrity: Result<Integrity, String>,
}

fn read() -> Facts {
    // SAFETY: no arguments; it gives a pseudo handle for this process that needs no closing.
    #[allow(unsafe_code)]
    let process = unsafe { GetCurrentProcess() };
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `token` is a valid place for the handle that is made; `process` is the pseudo handle above.
    #[allow(unsafe_code)]
    let opened = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) };
    if opened == 0 {
        let why = format!("the access token of this process cannot be opened: {}", last_error());
        return Facts { caller: Err(why.clone()), integrity: Err(why) };
    }
    let user = token_information(token, TokenUser, "account");
    let elevation = token_information(token, TokenElevation, "elevation");
    let label = token_information(token, TokenIntegrityLevel, "integrity level");
    // SAFETY: `token` is the handle that OpenProcessToken made; nothing else closes it.
    #[allow(unsafe_code)]
    let _ = unsafe { CloseHandle(token) };
    let caller = (|| {
        let user = user?;
        let sid = sid_from_token_user(&user, user.as_ptr() as usize)
            .ok_or_else(|| "the account of this process is not readable from its access token".to_string())?;
        let elevated = elevated_from_token_elevation(&elevation?).ok_or_else(|| {
            "the elevation of this process is not readable from its access token".to_string()
        })?;
        Ok(Caller { sid, elevated })
    })();
    let integrity = label.and_then(|label| {
        integrity_from_token_label(&label, label.as_ptr() as usize).ok_or_else(|| {
            "the integrity level of this process is not readable from its access token".to_string()
        })
    });
    Facts { caller, integrity }
}

fn facts() -> &'static Facts {
    static FACTS: OnceLock<Facts> = OnceLock::new();
    FACTS.get_or_init(read)
}

/// The account and the elevation of this process, read once.
pub fn caller() -> Result<&'static Caller, String> {
    facts().caller.as_ref().map_err(Clone::clone)
}

/// The integrity level of this process, read once.
pub fn integrity() -> Result<Integrity, String> {
    facts().integrity.clone()
}
