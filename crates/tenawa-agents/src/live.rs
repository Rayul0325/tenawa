//! Agent definitions that follow their folder.

use crate::set::{AgentSet, definition_files};
use std::fs;
use std::io::ErrorKind;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The agent definitions of a folder as they are at each use: a definition
/// file a person adds, changes or removes counts from the next use on,
/// without a restart. Each use looks at the folder (one listing of a small
/// folder and the facts of its definition files) and reads it again with
/// [`AgentSet::load`] only when something changed. A file that cannot be
/// used is skipped, as [`AgentSet::load`] does.
///
/// A set that was given as it is ([`From<AgentSet>`]) never changes.
#[derive(Debug)]
pub struct LiveAgentSet {
    /// The folder followed; `None` for a set given as it is.
    folder: Option<PathBuf>,
    held: Mutex<Held>,
}

#[derive(Debug)]
struct Held {
    /// What the folder looked like when `set` was read.
    look: Look,
    set: Arc<AgentSet>,
}

/// What a folder of definitions looks like: its definition files with the
/// facts that change when a file is written, replaced or made readable.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Look {
    Files(Vec<(PathBuf, Option<FileFacts>)>),
    /// The folder cannot be listed.
    Unlisted(ErrorKind),
}

/// Size, inode, and the times of the last change of contents and of
/// anything at all (permissions included), to the nanosecond.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileFacts {
    len: u64,
    inode: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl LiveAgentSet {
    /// The definitions of `folder`, read now and again whenever it changed.
    pub fn following(folder: PathBuf) -> LiveAgentSet {
        let look = look_at(&folder);
        let set = Arc::new(AgentSet::load(&folder));
        LiveAgentSet { folder: Some(folder), held: Mutex::new(Held { look, set }) }
    }

    /// The definitions as they are now.
    pub fn current(&self) -> Arc<AgentSet> {
        let Some(folder) = &self.folder else { return self.held().set.clone() };
        // A file that changes while it is read is seen as changed next time.
        let look = look_at(folder);
        let mut held = self.held();
        if held.look != look {
            *held = Held { look, set: Arc::new(AgentSet::load(folder)) };
        }
        held.set.clone()
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl From<AgentSet> for LiveAgentSet {
    fn from(set: AgentSet) -> LiveAgentSet {
        LiveAgentSet {
            folder: None,
            held: Mutex::new(Held { look: Look::Files(Vec::new()), set: Arc::new(set) }),
        }
    }
}

/// The facts of one definition file.
#[cfg(unix)]
fn facts_of(meta: &fs::Metadata) -> FileFacts {
    FileFacts {
        len: meta.len(),
        inode: meta.ino(),
        modified: (meta.mtime(), meta.mtime_nsec()),
        changed: (meta.ctime(), meta.ctime_nsec()),
    }
}

/// The facts of one definition file. Windows has no inode and no separate
/// time of the last change of anything at all: the size and the time of the
/// last write, to what the system gives, are what is compared.
#[cfg(windows)]
fn facts_of(meta: &fs::Metadata) -> FileFacts {
    let written = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|since| (i64::try_from(since.as_secs()).unwrap_or(i64::MAX), i64::from(since.subsec_nanos())))
        .unwrap_or_default();
    FileFacts { len: meta.len(), inode: 0, modified: written, changed: (0, 0) }
}

/// What `folder` looks like now. A folder that is not there looks empty.
fn look_at(folder: &Path) -> Look {
    match definition_files(folder) {
        Ok(files) => Look::Files(
            files
                .into_iter()
                .map(|path| {
                    let facts = fs::metadata(&path).ok().map(|meta| facts_of(&meta));
                    (path, facts)
                })
                .collect(),
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => Look::Files(Vec::new()),
        Err(error) => Look::Unlisted(error.kind()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static FOLDERS: AtomicU64 = AtomicU64::new(0);

    /// A scratch folder for definitions, deleted when dropped. It does not
    /// exist until something is written to it.
    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Folder {
            let unique = FOLDERS.fetch_add(1, Ordering::Relaxed);
            let root =
                std::env::temp_dir().join(format!("tenawa-live-agents-{}-{unique}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            Folder(root)
        }

        fn agents(&self) -> PathBuf {
            self.0.join("agents")
        }

        fn write(&self, file: &str, text: &str) {
            fs::create_dir_all(self.agents()).unwrap();
            fs::write(self.agents().join(file), text).unwrap();
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn robo(command: &str) -> String {
        format!("name = \"robo\"\nprograms = [\"robo\"]\ncommand = [\"{command}\"]\n")
    }

    fn command_of(live: &LiveAgentSet, name: &str) -> Option<Vec<String>> {
        live.current().get(name).map(|definition| definition.command.clone())
    }

    #[test]
    fn a_definition_counts_from_the_next_use_when_it_is_added_changed_or_removed() {
        let folder = Folder::new();
        let live = AgentSet::follow(folder.agents());
        assert_eq!(command_of(&live, "robo"), None, "no folder yet");
        assert!(live.current().get("claude").is_some(), "the built-ins are there");

        folder.write("robo.toml", &robo("robo"));
        assert_eq!(command_of(&live, "robo"), Some(vec!["robo".to_string()]), "added");

        folder.write("robo.toml", &robo("robo-two"));
        assert_eq!(command_of(&live, "robo"), Some(vec!["robo-two".to_string()]), "changed");

        fs::remove_file(folder.agents().join("robo.toml")).unwrap();
        assert_eq!(command_of(&live, "robo"), None, "removed");
    }

    #[test]
    fn a_broken_file_is_skipped_and_the_others_still_work() {
        let folder = Folder::new();
        folder.write("robo.toml", &robo("robo"));
        folder.write("broken.toml", "name = \"broken\"\nprograms = \n");
        let set = AgentSet::follow(folder.agents()).current();
        assert_eq!(set.get("robo").map(|definition| definition.name.as_str()), Some("robo"));
        assert!(set.get("broken").is_none());
        assert_eq!(set.rejected().len(), 1, "{:?}", set.rejected());
        assert!(set.rejected()[0].path.ends_with("broken.toml"));
        // It is the same reading `tenawa agents` does.
        assert_eq!(*set, AgentSet::load(&folder.agents()));
    }

    #[test]
    fn an_unchanged_folder_is_not_read_again() {
        let folder = Folder::new();
        folder.write("robo.toml", &robo("robo"));
        let live = AgentSet::follow(folder.agents());
        let first = live.current();
        assert!(Arc::ptr_eq(&first, &live.current()), "read again although nothing changed");
        // A file that is not a definition changes nothing either.
        folder.write("notes.txt", "anything");
        assert!(Arc::ptr_eq(&first, &live.current()));
    }

    #[test]
    fn a_set_given_as_it_is_never_changes() {
        let folder = Folder::new();
        let live = LiveAgentSet::from(AgentSet::load(&folder.agents()));
        folder.write("robo.toml", &robo("robo"));
        assert_eq!(command_of(&live, "robo"), None);
    }
}
