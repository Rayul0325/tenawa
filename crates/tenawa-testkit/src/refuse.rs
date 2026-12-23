//! A folder in which nothing can be made, for the tests of what the product does when a write
//! fails.
//!
//! Unix: the mode of the folder is 0500 while the guard lives. Windows: the access list of the folder
//! is, for that time, one that begins with an entry denying the making of a file or a folder to
//! everybody (the owner and SYSTEM keep everything else). What was there is put back on drop.
//! Files that are in the folder already can still be read, and written where they stand; what cannot
//! be done is to make a new one, which is how the store writes (a new file, then a rename).
//!
//! It is for scratch folders of a test only.

use std::io;
use std::path::Path;

/// While this lives, nothing can be made in the folder it was made for.
#[derive(Debug)]
pub struct NoNewFiles(#[allow(dead_code)] system::Changed);

/// Refuse the making of anything in `folder` for as long as the returned guard lives.
pub fn no_new_files(folder: &Path) -> io::Result<NoNewFiles> {
    system::change(folder).map(NoNewFiles)
}

#[cfg(unix)]
mod system {
    use std::fs;
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    #[derive(Debug)]
    pub(super) struct Changed {
        folder: PathBuf,
        was: fs::Permissions,
    }

    pub(super) fn change(folder: &Path) -> io::Result<Changed> {
        let was = fs::metadata(folder)?.permissions();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o500))?;
        Ok(Changed { folder: folder.to_path_buf(), was })
    }

    impl Drop for Changed {
        fn drop(&mut self) {
            // A scratch folder: what cannot be put back stays in it and goes with it or not at all.
            let _ = fs::set_permissions(&self.folder, self.was.clone());
        }
    }
}

#[cfg(windows)]
mod system {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
        SE_FILE_OBJECT, SetNamedSecurityInfoW,
    };
    use windows_sys::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
        PROTECTED_DACL_SECURITY_INFORMATION, SE_DACL_PROTECTED, UNPROTECTED_DACL_SECURITY_INFORMATION,
    };

    /// Making files (0x2) and folders (0x4) is denied to everybody; the owner and SYSTEM are allowed
    /// everything, which the denial comes before.
    const DENIED: &str = "D:P(D;;0x6;;;WD)(A;OICI;FA;;;SY)(A;OICI;FA;;;OW)";

    /// A descriptor the system allocated.
    #[derive(Debug)]
    struct Allocated(*mut c_void);

    impl Drop for Allocated {
        fn drop(&mut self) {
            // SAFETY: the pointer was allocated by the system for the caller (both calls that fill it
            // say so) and is freed once, here.
            #[allow(unsafe_code)]
            let _ = unsafe { LocalFree(self.0) };
        }
    }

    #[derive(Debug)]
    pub(super) struct Changed {
        name: Vec<u16>,
        was: Allocated,
    }

    /// The access list inside `descriptor`, and whether it is protected from the folder above.
    fn list_of(descriptor: &Allocated) -> io::Result<(*mut ACL, bool)> {
        let (mut present, mut defaulted) = (0i32, 0i32);
        let mut list: *mut ACL = std::ptr::null_mut();
        // SAFETY: `descriptor` holds a descriptor that lives as long as it; the three places are valid.
        #[allow(unsafe_code)]
        let got = unsafe { GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut list, &mut defaulted) };
        if got == 0 || present == 0 {
            return Err(io::Error::other("the folder has no access list to read"));
        }
        let (mut control, mut revision) = (0u16, 0u32);
        // SAFETY: as above; the two places are valid.
        #[allow(unsafe_code)]
        let got = unsafe { GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision) };
        if got == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((list, control & SE_DACL_PROTECTED != 0))
    }

    fn write(name: &[u16], descriptor: &Allocated) -> io::Result<()> {
        let (list, protected) = list_of(descriptor)?;
        let kind = if protected {
            PROTECTED_DACL_SECURITY_INFORMATION
        } else {
            UNPROTECTED_DACL_SECURITY_INFORMATION
        };
        // SAFETY: `name` ends with a zero and outlives the call; `list` points into `descriptor`, which is
        // borrowed for the call; null for the owner, the group and the system list leaves them.
        #[allow(unsafe_code)]
        let code = unsafe {
            SetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | kind,
                std::ptr::null_mut(),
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

    pub(super) fn change(folder: &Path) -> io::Result<Changed> {
        let name: Vec<u16> = folder.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let mut was: *mut c_void = std::ptr::null_mut();
        // SAFETY: `name` ends with a zero and outlives the call; `was` is a place for the descriptor
        // that is allocated; the other places are not asked for.
        #[allow(unsafe_code)]
        let code = unsafe {
            GetNamedSecurityInfoW(
                name.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut was,
            )
        };
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        let was = Allocated(was);
        let text: Vec<u16> = DENIED.encode_utf16().chain(std::iter::once(0)).collect();
        let mut denied: *mut c_void = std::ptr::null_mut();
        // SAFETY: `text` ends with a zero and outlives the call; `denied` is a place for the pointer.
        #[allow(unsafe_code)]
        let made = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut denied,
                std::ptr::null_mut(),
            )
        };
        if made == 0 {
            return Err(io::Error::last_os_error());
        }
        write(&name, &Allocated(denied))?;
        Ok(Changed { name, was })
    }

    impl Drop for Changed {
        fn drop(&mut self) {
            // A scratch folder: what cannot be put back stays in it and goes with it or not at all.
            let _ = write(&self.name, &self.was);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, OpenOptions};

    #[test]
    fn nothing_can_be_made_in_the_folder_and_what_is_there_can_still_be_read() {
        let folder = std::env::temp_dir().join(format!("tenawa-refuse-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        let kept = folder.join("kept");
        fs::write(&kept, "kept").unwrap();

        let guard = no_new_files(&folder).unwrap();
        let refused = fs::write(folder.join("new"), "new").map_err(|error| error.kind());
        assert_eq!(refused, Err(io::ErrorKind::PermissionDenied));
        assert_eq!(fs::read_to_string(&kept).unwrap(), "kept");
        // Asking for a new file where one is says that it is there, not that it is refused: the
        // store's lock file is made that way every time.
        let again = OpenOptions::new().write(true).create_new(true).open(&kept).map(drop);
        assert_eq!(again.map_err(|error| error.kind()), Err(io::ErrorKind::AlreadyExists));
        drop(guard);

        fs::write(folder.join("new"), "new").unwrap();
        fs::remove_dir_all(&folder).unwrap();
    }
}
