//! Finding the log files of a format, newest first.

use super::HistoryError;
use super::lines::COMPRESSED_SUFFIX;
use crate::definition::HistoryFormat;
use chrono::{DateTime, Utc};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The file-name ending of a log.
const LOG_SUFFIX: &str = ".jsonl";

/// One log file and when it was last written to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LogFile {
    pub(crate) path: PathBuf,
    pub(crate) modified: DateTime<Utc>,
}

/// Where a format keeps its files below the log folder.
struct Layout {
    /// How many folders below the log folder a file is, at least and at most.
    depth: std::ops::RangeInclusive<usize>,
    /// Whether compressed files (`.jsonl.zst`) are logs too.
    compressed: bool,
}

impl Layout {
    fn of(format: HistoryFormat) -> Layout {
        match format {
            // `<project>/<session>.jsonl`
            HistoryFormat::Claude => Layout { depth: 1..=1, compressed: false },
            // `<year>/<month>/<day>/rollout-<time>-<id>.jsonl[.zst]`, or flatter.
            HistoryFormat::Codex => Layout { depth: 0..=3, compressed: true },
        }
    }

    fn is_log(&self, name: &str) -> bool {
        name.ends_with(LOG_SUFFIX)
            || (self.compressed
                && name.strip_suffix(COMPRESSED_SUFFIX).is_some_and(|plain| plain.ends_with(LOG_SUFFIX)))
    }
}

/// The log files of `format` below `dir`, last written first.
///
/// A folder that does not exist holds no logs. A folder that cannot be read
/// is an error; a folder below it that cannot be read is passed over.
pub(crate) fn log_files(dir: &Path, format: HistoryFormat) -> Result<Vec<LogFile>, HistoryError> {
    let layout = Layout::of(format);
    let mut files = Vec::new();
    match gather(dir, 0, &layout, &mut files) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(HistoryError::Unreadable(error.kind())),
    }
    files.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.path.cmp(&b.path)));
    Ok(files)
}

fn gather(dir: &Path, depth: usize, layout: &Layout, files: &mut Vec<LogFile>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        // Links are followed; the depth limit ends any loop they make.
        let Ok(metadata) = fs::metadata(&path) else { continue };
        if metadata.is_dir() {
            if depth < *layout.depth.end() {
                let _ = gather(&path, depth + 1, layout, files);
            }
        } else if metadata.is_file()
            && layout.depth.contains(&depth)
            && layout.is_log(&entry.file_name().to_string_lossy())
            && let Ok(modified) = metadata.modified()
        {
            files.push(LogFile { path, modified: DateTime::<Utc>::from(modified) });
        }
    }
    Ok(())
}
