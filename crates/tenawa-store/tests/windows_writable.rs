#![cfg(windows)]
#![allow(clippy::unwrap_used)]
//! Who else can write a file or folder, asked of a real Windows computer. It
//! reads access lists and changes none: what is written here is in cargo's
//! own folder for this.

use std::path::{Path, PathBuf};
use tenawa_store::{ensure_private_folder, others_can_write, write_private_file};

#[test]
fn what_the_store_and_the_system_make_cannot_be_written_by_others_and_the_shared_data_folder_can() {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("writable-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    ensure_private_folder(&folder).unwrap();
    let file = folder.join("value");
    write_private_file(&file, b"x").unwrap();
    assert!(!others_can_write(&folder).unwrap());
    assert!(!others_can_write(&file).unwrap());
    // A program of the system is owned by Windows' installer service, which counts as the system;
    // so does the folder of installed programs, whose list also has entries for what is made in it.
    let of = |name: &str| PathBuf::from(std::env::var_os(name).unwrap());
    assert!(!others_can_write(&of("SystemRoot").join("System32").join("reg.exe")).unwrap());
    assert!(!others_can_write(&of("ProgramFiles")).unwrap());
    // Every ordinary user may add files and folders to the computer's shared data folder.
    assert!(others_can_write(&of("ProgramData")).unwrap());
    assert!(others_can_write(&folder.join("missing")).is_err());
    std::fs::remove_dir_all(&folder).unwrap();
}
