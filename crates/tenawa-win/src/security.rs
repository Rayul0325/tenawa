//! The security of an object that a handle is open on: its owner and its access list, in the
//! self-relative form of a security descriptor. What the bytes mean is `tenawa_core::descriptor`
//! (pure, tested on every system).

use std::os::windows::io::RawHandle;
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, OWNER_SECURITY_INFORMATION,
};

/// How the messages of a failed reading speak. The two places that read an object (the store's
/// folders and files, the engine's pipe) each had their own words, and they are kept as they were.
#[derive(Debug, Clone, Copy)]
pub struct Wording {
    /// What was being read, as the start of a sentence: `the security`, `the security of the pipe`.
    pub what: &'static str,
    /// Whether the trace in the message of a reading that gave no usable bytes starts with the
    /// first 20 bytes of what was read (the engine's pipe says so, the store does not).
    pub first_bytes: bool,
}

fn last_error() -> String {
    std::io::Error::last_os_error().to_string()
}

/// The owner and the access list of the object `handle` is open on, in the self-relative form of a
/// security descriptor, and a trace of how it was got (what each of the two calls answered), which
/// is put in the message when the bytes do not read as a descriptor. The handle must have been
/// opened with the right `READ_CONTROL`.
///
/// The buffer is the size the first call asked for and is not cut to whatever the second call
/// reports: a self-relative descriptor says by its own offsets how long it is, and the parser
/// looks at no byte beyond them.
//
// A kernel handle is an index and not an address: a handle that is not open (or not open with the
// right to read its security) makes the calls answer an error, which is what this function returns;
// no memory is read through it. So the lint "this public function might dereference a raw pointer"
// does not apply to the parameter.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn security_descriptor(handle: RawHandle, wording: Wording) -> Result<(Vec<u8>, String), String> {
    let what = wording.what;
    let wanted = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut needed = 0u32;
    // SAFETY: a size query: no buffer is given (null, length 0), `needed` is a place for one u32.
    #[allow(unsafe_code)]
    let sized = unsafe { GetKernelObjectSecurity(handle, wanted, std::ptr::null_mut(), 0, &mut needed) };
    let size_error = last_error();
    if needed == 0 {
        return Err(format!(
            "{what} cannot be sized (size call answered {sized}, needed {needed}): {size_error}"
        ));
    }
    let size = needed;
    let mut buffer = vec![0u8; size as usize];
    let mut reported = 0u32;
    // SAFETY: `buffer` has `size` writable bytes, which is the length that is given; `reported` is a place for one u32.
    #[allow(unsafe_code)]
    let filled =
        unsafe { GetKernelObjectSecurity(handle, wanted, buffer.as_mut_ptr().cast(), size, &mut reported) };
    let fill_error = last_error();
    let mut trace = format!(
        "size call answered {sized} and asked for {size} bytes ({size_error}); fill call answered {filled} and reports {reported} bytes ({fill_error})"
    );
    if wording.first_bytes {
        let first: Vec<String> = buffer.iter().take(20).map(|byte| format!("{byte:02x}")).collect();
        trace = format!("{trace}; first bytes {}", first.join(" "));
    }
    if filled == 0 {
        return Err(format!("{what} cannot be read: {trace}"));
    }
    Ok((buffer, trace))
}
