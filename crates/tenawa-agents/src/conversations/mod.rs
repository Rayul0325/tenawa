//! Past conversations: reading the conversation logs agents keep.
//!
//! Two log formats are known, the ones of the built-in agents:
//! [`HistoryFormat::Claude`] (see `claude.rs`) and [`HistoryFormat::Codex`]
//! (see `codex.rs`). A user-defined agent whose definition names one of them
//! is read the same way.
//!
//! - [`conversations`] iterates the conversations of a log folder.
//! - [`search_conversations`] finds the ones in which a text was said and
//!   gives a snippet around the first match.
//! - [`search_across`] does that over several log folders at once, as one
//!   line of files, and passes over a folder it cannot read.
//!
//! How it behaves:
//!
//! - **No hidden inputs, nothing written.** The folder is a parameter
//!   ([`crate::AgentDefinition::history_dir`] resolves it against a home
//!   folder the caller passes); the clock is never read.
//! - **What comes out is what the log says, never where the log is.** A
//!   [`Conversation`] holds the id and the folder the conversation ran in as
//!   the records name them. No file name, no log folder, nothing derived
//!   from either.
//! - **Tolerant.** A line that is broken, half written, not text, or longer
//!   than [`MAX_LINE_BYTES`] is passed over, and so is a field that holds
//!   something unexpected. A file that cannot be opened, or that names no
//!   conversation id or no time, is not a conversation.
//! - **Bounded in memory.** Files are streamed line by line; no file is
//!   loaded.
//! - **Bounded in time.** A search asks [`Search::stop`] before every file
//!   and every few hundred lines, and ends with what it has
//!   ([`Found::complete`] is then `false`).
//! - **What is searched** is what was said: the user's prompts and the
//!   agent's replies. Tool calls, tool output, thinking, and context the
//!   program inserted (a user text that opens with a tag such as
//!   `<environment_context>` AND ends by closing one, and the block of
//!   instruction files Codex puts in front of a conversation) are not
//!   searched, and inserted context is never a conversation's first prompt.
//!   A text that opens with a tag and does not end by closing one is what a
//!   person typed. Matching ignores case, the
//!   Unicode normalization form and the kind of whitespace.
//! - **Newest first.** Files are visited last-written first (across folders,
//!   [`search_across`] puts the files of all of them in one line). A search stops
//!   early once it has [`Search::limit`] hits and every file left was last
//!   written before the oldest of them, and with [`Search::since`] it does
//!   not open a file last written before that time. Both rely on a file not
//!   being older than its last record, which holds unless file times were
//!   set by hand.

mod claude;
pub(crate) mod codex;
mod files;
mod lenient;
mod lines;
mod record;
mod text;

pub use lines::MAX_LINE_BYTES;
pub use text::{MAX_FIRST_PROMPT_CHARS, MAX_SNIPPET_CHARS};

use crate::definition::HistoryFormat;
use chrono::{DateTime, Utc};
use codex::LimitsRecord;
use files::{LogFile, log_files};
use lines::Line;
use record::{Record, Speaker};
use std::borrow::Cow;
use std::cmp::Reverse;
use std::io;
use std::path::Path;
use text::Needle;

/// How many lines are read between two looks at [`Search::stop`].
const STOP_CHECK_LINES: usize = 512;

/// How many of the newest log files are looked through for account limits.
const LIMITS_FILES: usize = 10;

/// One past conversation, as its log records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    /// The id the agent gave the conversation.
    pub session_id: String,
    /// The project folder the conversation ran in, as the log records it
    /// (empty when it records none). Never the folder the log is in.
    pub folder: String,
    /// When the conversation started.
    pub started_at: DateTime<Utc>,
    /// When its last record was written.
    pub updated_at: DateTime<Utc>,
    /// The first thing the user said, on one line, at most
    /// [`MAX_FIRST_PROMPT_CHARS`] characters (empty when the user said nothing).
    pub first_prompt: String,
}

/// A conversation in which the searched text was said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationHit {
    pub conversation: Conversation,
    /// The text around the first match, on one line, at most
    /// [`MAX_SNIPPET_CHARS`] characters.
    pub snippet: String,
}

/// What a search found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The hits, most recently updated first, at most [`Search::limit`].
    pub hits: Vec<ConversationHit>,
    /// `false` when the search was told to stop before it had looked at
    /// everything: older conversations may be missing.
    pub complete: bool,
}

/// Why the conversations of a folder cannot be read. Its text never names
/// the folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HistoryError {
    /// The log folder is there but cannot be listed.
    #[error("the folder of the conversation logs cannot be read ({0})")]
    Unreadable(io::ErrorKind),
}

/// A change made to a text before a piece is cut out of it (see [`Search::clean`]).
pub type Clean<'a> = &'a dyn for<'t> Fn(&'t str) -> Cow<'t, str>;

/// What to search for.
#[derive(Clone, Copy)]
pub struct Search<'a> {
    /// The text to find (compared without case, normalization form or kind
    /// of whitespace). A query without anything in it finds nothing.
    pub query: &'a str,
    /// Only conversations whose last record is at or after this time.
    pub since: Option<DateTime<Utc>>,
    /// At most this many hits.
    pub limit: usize,
    /// Applied to a whole text before a snippet or a first prompt is cut out
    /// of it (the redaction of what leaves the computer). A match that is
    /// gone after cleaning is not a hit, so what was cleaned away cannot be
    /// found by searching for it either.
    pub clean: Option<Clean<'a>>,
    /// Asked before every file and every few hundred lines; `true` ends the
    /// search with what it has.
    pub stop: Option<&'a dyn Fn() -> bool>,
}

impl<'a> Search<'a> {
    /// A search for `query` with at most `limit` hits, over every
    /// conversation, uncleaned and never stopped.
    pub fn new(query: &'a str, limit: usize) -> Search<'a> {
        Search { query, since: None, limit, clean: None, stop: None }
    }

    /// Only conversations whose last record is at or after `since`.
    #[must_use]
    pub fn since(mut self, since: DateTime<Utc>) -> Search<'a> {
        self.since = Some(since);
        self
    }

    /// Clean every text with `clean` before cutting it.
    #[must_use]
    pub fn clean(mut self, clean: Clean<'a>) -> Search<'a> {
        self.clean = Some(clean);
        self
    }

    /// End the search when `stop` says so.
    #[must_use]
    pub fn stop(mut self, stop: &'a dyn Fn() -> bool) -> Search<'a> {
        self.stop = Some(stop);
        self
    }
}

impl std::fmt::Debug for Search<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The query is conversation text: it stays out of debug output.
        formatter
            .debug_struct("Search")
            .field("since", &self.since)
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

/// The conversations of the log folder `dir`, written in `format`, most
/// recently written file first. Each file is read when its turn comes.
///
/// A folder that does not exist holds no conversations.
pub fn conversations(dir: &Path, format: HistoryFormat) -> Result<Conversations, HistoryError> {
    Ok(Conversations { files: log_files(dir, format)?.into_iter(), format })
}

/// The iterator [`conversations`] returns.
#[derive(Debug)]
pub struct Conversations {
    files: std::vec::IntoIter<LogFile>,
    format: HistoryFormat,
}

impl Iterator for Conversations {
    type Item = Conversation;

    fn next(&mut self) -> Option<Conversation> {
        loop {
            let file = self.files.next()?;
            if let Scanned::Read(summary, _) = scan(&file.path, self.format, None, None, None)
                && let Some(conversation) = summary.conversation(None)
            {
                return Some(conversation);
            }
        }
    }
}

/// The conversations of the log folder `dir`, written in `format`, in which
/// the query was said: most recently updated first, at most
/// [`Search::limit`]. A conversation that is in two files is listed once.
///
/// A folder that does not exist holds no conversations.
pub fn search_conversations(
    dir: &Path,
    format: HistoryFormat,
    search: &Search<'_>,
) -> Result<Found, HistoryError> {
    let queue = log_files(dir, format)?
        .into_iter()
        .map(|file| Queued { source: 0, label: "", format, file })
        .collect();
    let (hits, complete) = pass(queue, search);
    Ok(Found { hits: hits.into_iter().map(|kept| kept.hit).collect(), complete })
}

/// One log folder to search, and the format its files are in.
#[derive(Debug, Clone, Copy)]
pub struct LogSource<'a> {
    /// What the caller calls this source (the name of an agent); it comes
    /// back with every hit found in it.
    pub label: &'a str,
    pub dir: &'a Path,
    pub format: HistoryFormat,
}

/// A hit, with the source its log is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceHit {
    /// The index of the [`LogSource`] the conversation was found in.
    pub source: usize,
    /// The [`LogSource::label`] of that source.
    pub label: String,
    pub hit: ConversationHit,
}

/// What [`search_across`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundAcross {
    /// The hits of the whole pass, most recently updated first, at most
    /// [`Search::limit`] of them in all.
    pub hits: Vec<SourceHit>,
    /// `false` when the search was told to stop before it had looked at
    /// everything: older conversations may be missing.
    pub complete: bool,
    /// The sources whose log folder could not be read and so were passed
    /// over (indexes into the `sources` slice, in that order).
    pub unreadable: Vec<usize>,
}

/// The conversations in which the query was said across several log folders
/// at once: the files of every folder stand in one line, last written first,
/// and the line is gone through once with the rules of
/// [`search_conversations`]. So a folder with very many old files does not
/// use up the time a stop signal allows before another folder's newest file
/// is opened, and [`Search::limit`] is the limit of the whole pass.
///
/// A conversation is the same conversation when it has the same id in the
/// same source: two sources that use one id make two conversations.
///
/// A folder that cannot be read is passed over and named in
/// [`FoundAcross::unreadable`]; the others are searched. The error comes
/// only when there is a source and every source could not be read (it is
/// the error of the last one). A folder that does not exist holds no
/// conversations.
pub fn search_across(sources: &[LogSource<'_>], search: &Search<'_>) -> Result<FoundAcross, HistoryError> {
    let mut queue = Vec::new();
    let mut unreadable = Vec::new();
    let mut failure = None;
    for (index, source) in sources.iter().enumerate() {
        match log_files(source.dir, source.format) {
            Ok(files) => queue.extend(files.into_iter().map(|file| Queued {
                source: index,
                label: source.label,
                format: source.format,
                file,
            })),
            Err(error) => {
                unreadable.push(index);
                failure = Some(error);
            }
        }
    }
    if unreadable.len() == sources.len()
        && let Some(error) = failure
    {
        return Err(error);
    }
    // Every folder's files are already last written first, and the sort is
    // stable: files written at the same moment stay in the order of their
    // sources.
    queue.sort_by_key(|queued| Reverse(queued.file.modified));
    let (hits, complete) = pass(queue, search);
    Ok(FoundAcross { hits, complete, unreadable })
}

/// One log file waiting to be read: where its folder stands among the
/// sources and the format it is in.
struct Queued<'a> {
    source: usize,
    label: &'a str,
    format: HistoryFormat,
    file: LogFile,
}

/// Go through `queue`, which is last written first, once: the hits it gives
/// newest first (at most [`Search::limit`]) and whether the search got to
/// look at everything it was meant to.
fn pass(queue: Vec<Queued<'_>>, search: &Search<'_>) -> (Vec<SourceHit>, bool) {
    let mut hits = Vec::new();
    let mut complete = true;
    let Some(needle) = Needle::new(search.query) else { return (hits, complete) };
    for Queued { source, label, format, file } in queue {
        if search.since.is_some_and(|since| file.modified < since) {
            // Last written before `since`, and so is every file after it.
            break;
        }
        let full = hits.len() >= search.limit;
        if full
            && hits
                .last()
                .is_some_and(|oldest: &SourceHit| file.modified <= oldest.hit.conversation.updated_at)
        {
            // Nothing in this file or after it is newer than what is kept.
            break;
        }
        if search.stop.is_some_and(|stop| stop()) {
            complete = false;
            break;
        }
        match scan(&file.path, format, Some(&needle), search.clean, search.stop) {
            Scanned::Stopped => {
                complete = false;
                break;
            }
            Scanned::Read(summary, Some(snippet)) => {
                let Some(conversation) = summary.conversation(search.clean) else { continue };
                if search.since.is_some_and(|since| conversation.updated_at < since) {
                    continue;
                }
                let hit = ConversationHit { conversation, snippet };
                keep(&mut hits, SourceHit { source, label: label.to_string(), hit }, search.limit);
            }
            Scanned::Read(_, None) => {}
        }
    }
    (hits, complete)
}

/// Add a hit, keeping the hits newest first, one per conversation (the same
/// id in the same source) and at most `limit`.
fn keep(hits: &mut Vec<SourceHit>, new: SourceHit, limit: usize) {
    let same = hits.iter().position(|kept| {
        kept.source == new.source && kept.hit.conversation.session_id == new.hit.conversation.session_id
    });
    match same {
        Some(index) if hits[index].hit.conversation.updated_at >= new.hit.conversation.updated_at => return,
        Some(index) => {
            hits.remove(index);
        }
        None => {}
    }
    let place =
        hits.partition_point(|kept| kept.hit.conversation.updated_at >= new.hit.conversation.updated_at);
    hits.insert(place, new);
    hits.truncate(limit);
}

/// What reading one file gave.
enum Scanned {
    /// The file was read to its end: what it says, and the snippet when the
    /// needle was found.
    Read(Summary, Option<String>),
    /// The search was told to stop while the file was being read.
    Stopped,
}

/// What a log file says about its conversation.
#[derive(Default)]
struct Summary {
    session_id: Option<String>,
    folder: Option<String>,
    started: Option<DateTime<Utc>>,
    first: Option<DateTime<Utc>>,
    last: Option<DateTime<Utc>>,
    first_prompt: Option<String>,
}

impl Summary {
    fn take(&mut self, record: &mut Record) {
        if let Some(at) = record.at {
            self.first = Some(self.first.map_or(at, |first| first.min(at)));
            self.last = Some(self.last.map_or(at, |last| last.max(at)));
        }
        if self.started.is_none() {
            self.started = record.started;
        }
        if self.session_id.is_none() {
            self.session_id = record.session_id.take();
        }
        if self.folder.is_none() {
            self.folder = record.folder.take();
        }
    }

    /// The conversation, when the file names an id and a time.
    fn conversation(self, clean: Option<Clean<'_>>) -> Option<Conversation> {
        let session_id = self.session_id.filter(|id| !id.is_empty())?;
        let started_at = self.started.or(self.first)?;
        let updated_at = self.last.map_or(started_at, |last| last.max(started_at));
        let prompt = self.first_prompt.unwrap_or_default();
        let prompt = clean.map_or(Cow::Borrowed(prompt.as_str()), |clean| clean(&prompt));
        Some(Conversation {
            session_id,
            folder: self.folder.unwrap_or_default(),
            started_at,
            updated_at,
            first_prompt: text::cut(&prompt, MAX_FIRST_PROMPT_CHARS),
        })
    }
}

fn interpret(format: HistoryFormat, line: &str) -> Option<Record> {
    match format {
        HistoryFormat::Claude => claude::interpret(line),
        HistoryFormat::Codex => codex::interpret(line),
    }
}

/// Read one log file through.
fn scan(
    path: &Path,
    format: HistoryFormat,
    needle: Option<&Needle>,
    clean: Option<Clean<'_>>,
    stop: Option<&dyn Fn() -> bool>,
) -> Scanned {
    let mut summary = Summary::default();
    let mut snippet = None;
    let Ok(mut lines) = lines::open(path) else { return Scanned::Read(summary, None) };
    let mut scratch = String::new();
    let mut read = 0_usize;
    while let Some(line) = lines.next_line() {
        read += 1;
        if read.is_multiple_of(STOP_CHECK_LINES) && stop.is_some_and(|stop| stop()) {
            return Scanned::Stopped;
        }
        let Line::Text(line) = line else { continue };
        let Some(mut record) = interpret(format, line) else { continue };
        summary.take(&mut record);
        let user = record.speaker == Some(Speaker::User);
        for said in record.said {
            if user && text::is_inserted(&said) {
                continue;
            }
            if let Some(needle) = needle
                && snippet.is_none()
                && needle.is_in(&said, &mut scratch)
            {
                // Cut from the cleaned text; when cleaning took the match
                // away this is no hit, and the search goes on.
                snippet = match clean {
                    Some(clean) => needle.snippet(&clean(&said)),
                    None => needle.snippet(&said),
                };
            }
            if user && summary.first_prompt.is_none() {
                summary.first_prompt = Some(said);
            }
        }
    }
    Scanned::Read(summary, snippet)
}

/// The newest account limits a Codex log folder holds: when they were
/// written and what they were. Looks through the [`LIMITS_FILES`] most
/// recently written logs and takes the last record of the first one that
/// has any.
pub(crate) fn last_limits(
    dir: &Path,
    stop: &dyn Fn() -> bool,
) -> Result<Option<(DateTime<Utc>, LimitsRecord)>, HistoryError> {
    for file in log_files(dir, HistoryFormat::Codex)?.into_iter().take(LIMITS_FILES) {
        if stop() {
            return Ok(None);
        }
        let Ok(mut lines) = lines::open(&file.path) else { continue };
        let mut last = None;
        let mut read = 0_usize;
        while let Some(line) = lines.next_line() {
            read += 1;
            if read.is_multiple_of(STOP_CHECK_LINES) && stop() {
                return Ok(None);
            }
            let Line::Text(line) = line else { continue };
            if let Some(Record { at: Some(at), limits: Some(limits), .. }) = codex::interpret(line)
                && (limits.primary.is_some() || limits.secondary.is_some())
            {
                last = Some((at, limits));
            }
        }
        if last.is_some() {
            return Ok(last);
        }
    }
    Ok(None)
}
