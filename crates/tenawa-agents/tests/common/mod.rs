//! A scratch folder for one test, deleted when the value is dropped.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);

pub struct Scratch {
    root: PathBuf,
}

impl Scratch {
    pub fn new(tag: &str) -> Scratch {
        let count = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("tenawa-agents-{tag}-{}-{count}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Scratch { root }
    }

    pub fn path(&self) -> &Path {
        &self.root
    }

    /// Write a text file and return its path.
    pub fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, text).unwrap();
        path
    }

    /// Write an executable file and return its path.
    ///
    /// A child process writes it (`tenawa_testkit::write_program`), never this
    /// one: on Linux a file this process has just had open for writing can be
    /// refused with "Text file busy" when another test thread started a child
    /// in that instant (check run 49208765119 lost a test of `launch.rs` so).
    #[cfg(unix)]
    pub fn program(&self, name: &str, text: &str) -> PathBuf {
        let path = self.root.join(name);
        tenawa_testkit::write_program(&path, text).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
