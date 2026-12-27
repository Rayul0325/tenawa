//! The three standard handles of this process, kept from the programs it starts (decision 0119).
//!
//! Windows gives a program that is started with inheritance every inheritable handle of the one that
//! starts it, not only the three that are named as its standard ones. A shell that pipes the output of
//! `tenawa serve --detach` hands this process an inheritable end of that pipe; the service it starts would
//! hold a copy for as long as it lives, and the reader of the pipe would never see the end.
//!
//! A program that is started with `Stdio::inherit` is not touched by this: the standard library makes an
//! inheritable copy of the handle for that start itself.

use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation};

/// Take the inherit mark off the standard input, output and error of this process. What cannot be changed
/// (there is no such handle, or the system refuses) is left as it is, and nothing is said of it.
pub fn keep_the_standard_handles_from_children() {
    let handles = [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ];
    for handle in handles {
        // No handle, or the pseudo handle that stands for this very process: neither is a standard handle.
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            continue;
        }
        // SAFETY: the call takes a handle by value and reads and writes no memory of this program; a value
        // that is no open handle makes it answer 0. Only the inherit mark of the handle is changed.
        #[allow(unsafe_code)]
        let _ = unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}
