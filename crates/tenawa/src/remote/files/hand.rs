//! The hand of a joined computer: what works on this computer's files when the
//! main computer orders a file to be looked at or opened for sending
//! ([`tenawa_link::Hand`]).
//!
//! It is a child of the file module so that [`resolve`], [`Source`], [`landing`],
//! [`Piece`] and the rest stay private to it: the hand calls the very functions
//! the download and the upload of this computer's own sessions call, in the same
//! order, and adds nothing of its own to what they decide.
//!
//! # What the main computer is given
//!
//! A look answers the name and the size of the file and a **mark**: what
//! [`Source`] holds (the real path, the device, the inode, the size and the
//! time of last change), as a value that only this computer reads. The main
//! computer keeps it as it came and hands it back with the order to send. The
//! mark is not secret and not signed: the main computer may already run
//! anything here, so it is a check that the file is still the file that was
//! looked at, and not a permission.
//!
//! # Out of sight is none
//!
//! Nothing of the outcome is told of a session that is out of sight: a look
//! asks for the session as the caller may see it (hidden is none, finished is
//! none), asks the engine for the folder it was started in, asks for the
//! session again, looks at the file in the blocking pool, and asks again, as
//! `file_link` does for a session of this computer. Opening for sending asks
//! this computer's own marks and clock whether the session is hidden now or
//! ended hidden since the address was made, judged from the earlier of the
//! moment the mark says the file was looked at and `age_s` seconds ago (a
//! session that was hidden and shown again is served: nothing keeps a history
//! of that), and then opens the file without trusting its name
//! ([`Source::open_same`]).
//!
//! # Where a file may land, and the taking of one
//!
//! [`FileHand::landed_at`] answers where a file may land for a session: the steps
//! of `file_link upload` on this computer (the same start-folder question as the
//! look, [`landing`], the session again), and creates nothing. Its mark holds the
//! folder's real path and this computer's own moment, taken after the last
//! question about the session. [`FileHand::taking`] reads such a mark (exactly
//! those two values, the folder a full path), asks whether the session is in sight
//! since the earlier of that moment and `age_s` seconds ago, and starts the piece
//! as the near upload does ([`Piece::start`]: folder 0700 when it is made, piece
//! 0600, no link followed). The [`Taker`] writes through the blocking pool, closes,
//! and puts the piece under its name only when told to ([`Taking::put`]): it asks
//! the same question once more right before the name is given (the one instant
//! between that question and the rename is not seen), names the file with
//! [`saved_name`] and this computer's own clock, and on every error removes the
//! piece itself. Whether the folder a mark names is `tenawa-received` is not
//! looked at: the mark is not signed, and the main computer may already run
//! anything here.

use super::*;
use tenawa_link::wire::{Landed, Looked, Saved};
use tenawa_link::{Hand, SendSpec, Sending, TakeSpec, Taking};
use tenawa_tools::Caller;

/// How many bytes of a file are read for one piece of the stream.
const PIECE: usize = 256 * 1024;

/// The hand of this computer: its own engine, store and clock, through the
/// context of its tools.
pub struct FileHand {
    context: ToolContext,
}

impl FileHand {
    /// The hand of the computer whose tools run in `context`.
    pub fn new(context: ToolContext) -> FileHand {
        FileHand { context }
    }

    /// The call a look is made as: the caller the main computer named.
    fn call_of(&self, caller: &Caller) -> ToolResult<Call> {
        let settings = self.context.settings()?;
        Ok(Call::new(self.context.clone(), caller.clone(), "file_link", settings))
    }

    /// The session `session` of this computer and the folder it was started
    /// in, as the engine says. The refusals, in this order: no such session
    /// (hidden is none, and so is finished), no start folder, the session
    /// hidden or finished while the engine was asked.
    ///
    /// The session is asked for as `<this computer>/<address>`: that names
    /// this computer, which is looked at first and alone (a call that another
    /// computer handed over must not go round again), and an address that
    /// another computer has as well is not this one.
    async fn start_here(call: &Call, session: &str) -> ToolResult<(String, PathBuf)> {
        let found = call.session(&qualified(call, session), Finished::NotFound).await?;
        if !found.here {
            return Err(ToolError::new(ErrorCode::NotFound, "There is no such session on this computer."));
        }
        let terminal = call.engine().get(&found.row.id).await?;
        if !Path::new(&terminal.cwd).is_absolute() {
            return Err(ToolError::new(
                ErrorCode::EngineError,
                "The engine did not say which folder this session was started in.",
            ));
        }
        call.session(&qualified(call, &found.row.id), Finished::NotFound).await?;
        Ok((found.row.id, PathBuf::from(&terminal.cwd)))
    }

    async fn looked_at(&self, caller: &Caller, session: &str, path: &str) -> ToolResult<Looked> {
        let call = self.call_of(caller)?;
        let (session, start) = FileHand::start_here(&call, session).await?;
        let wanted = path.to_string();
        let looked = tokio::task::spawn_blocking(move || resolve(&start, &wanted)).await;
        // The session may have been hidden or finished while the file was
        // looked at: nothing of the outcome (not even an error about the
        // file) is told of a session that is out of sight.
        call.session(&qualified(&call, &session), Finished::NotFound).await?;
        let source =
            looked.map_err(|_| ToolError::new(ErrorCode::Internal, "The file could not be looked at."))??;
        // The session was in sight just now (the last question said so): whatever ended hidden
        // before this moment is another session, and whatever ends hidden after it is this one.
        let at = self.context.now();
        Ok(Looked { name: source.name(), size: source.size(), mark: mark_of(&source, at) })
    }

    /// When an address that is `age_s` seconds old was made, by this
    /// computer's clock: as far back as can be told, so that what ended hidden
    /// at any time since is out of sight.
    fn made_at(&self, age_s: u64) -> DateTime<Utc> {
        i64::try_from(age_s)
            .ok()
            .and_then(TimeDelta::try_seconds)
            .and_then(|age| self.context.now().checked_sub_signed(age))
            .unwrap_or(DateTime::<Utc>::MIN_UTC)
    }

    fn in_sight_since(&self, session: &str, age_s: u64) -> bool {
        !out_of_sight_in(&self.context, session, self.made_at(age_s))
    }

    /// Whether the session is in sight for a link whose file was looked at at `looked_at`, by this
    /// computer's clock, and whose address is `age_s` seconds old: judged from the earlier of the
    /// two moments. (The age is told in whole seconds, rounded down, and the order takes time to
    /// cross: counted back from now alone, the address would look younger than it is.)
    fn in_sight_since_the_look(&self, session: &str, looked_at: DateTime<Utc>, age_s: u64) -> bool {
        !out_of_sight_in(&self.context, session, looked_at.min(self.made_at(age_s)))
    }
    async fn opened(&self, order: &SendSpec) -> ToolResult<Box<dyn Sending>> {
        let (source, looked_at) = source_of(&order.mark).ok_or_else(|| {
            ToolError::new(ErrorCode::InvalidInput, "That is not a mark of a file this computer looked at.")
        })?;
        if !self.in_sight_since_the_look(&order.session, looked_at, order.age_s) {
            return Err(ToolError::new(ErrorCode::NotFound, "There is no such session on this computer."));
        }
        let Ok(Some(file)) = tokio::task::spawn_blocking(move || source.open_same()).await else {
            return Err(ToolError::new(
                ErrorCode::InvalidInput,
                "That file is not the one that was looked at, or is not there any more.",
            ));
        };
        Ok(Box::new(Reading { file: Some(tokio::fs::File::from_std(file)), left: order.size }))
    }
}

impl FileHand {
    /// Where a file may be put for the session `session`: the steps of `file_link upload` on this
    /// computer, through the same start-folder question as the look ([`FileHand::start_here`]), then
    /// the folder [`landing`] names, then the session again. Nothing is created. The mark holds the
    /// folder's real path and the moment, by this computer's clock, taken after the last question about
    /// the session (what ended hidden before it is another session).
    async fn landed_at(&self, caller: &Caller, session: &str) -> ToolResult<Landed> {
        let call = self.call_of(caller)?;
        let (session, start) = FileHand::start_here(&call, session).await?;
        let looked = tokio::task::spawn_blocking(move || landing(&start)).await;
        // The session may have been hidden or finished while the folder was looked at: nothing of
        // the outcome (not even an error about the folder) is told of a session that is out of sight.
        call.session(&qualified(&call, &session), Finished::NotFound).await?;
        let folder = looked
            .map_err(|_| ToolError::new(ErrorCode::Internal, "The folder could not be looked at."))??;
        let at = self.context.now();
        Ok(Landed { folder: folder.to_string_lossy().into_owned(), mark: folder_mark(&folder, at) })
    }

    /// Start the piece of a file that the main computer is about to send. The mark must be one
    /// this code wrote ([`folder_of`]) and the session must be in sight since the earlier of the
    /// mark's moment and `age_s` seconds ago; then the piece is made as the near upload makes it
    /// ([`Piece::start`]: the folder 0700 when it is made, the piece 0600, no link followed).
    pub(super) async fn taking(&self, order: &TakeSpec) -> ToolResult<Taker> {
        let (folder, looked_at) = folder_of(&order.mark).ok_or_else(|| {
            ToolError::new(ErrorCode::InvalidInput, "That is not a mark of a folder this computer looked at.")
        })?;
        if !self.in_sight_since_the_look(&order.session, looked_at, order.age_s) {
            return Err(ToolError::new(ErrorCode::NotFound, "There is no such session on this computer."));
        }
        let there = folder.clone();
        let started = tokio::task::spawn_blocking(move || Piece::start(&there)).await;
        let Ok(Some((piece, file))) = started else {
            return Err(ToolError::new(
                ErrorCode::Internal,
                "The piece of the file could not be started on this computer.",
            ));
        };
        Ok(Taker {
            hand: FileHand::new(self.context.clone()),
            session: order.session.clone(),
            folder,
            looked_at,
            age_s: order.age_s,
            name: order.name.clone(),
            piece,
            file: Some(Written::new(file)),
            bytes: 0,
        })
    }
}

impl Hand for FileHand {
    fn look<'a>(
        &'a self,
        caller: &'a Caller,
        session: &'a str,
        path: &'a str,
    ) -> BoxFuture<'a, ToolResult<Looked>> {
        Box::pin(self.looked_at(caller, session, path))
    }

    fn landing<'a>(&'a self, caller: &'a Caller, session: &'a str) -> BoxFuture<'a, ToolResult<Landed>> {
        Box::pin(self.landed_at(caller, session))
    }

    fn open_send<'a>(&'a self, order: &'a SendSpec) -> BoxFuture<'a, ToolResult<Box<dyn Sending>>> {
        Box::pin(self.opened(order))
    }

    fn start_take<'a>(&'a self, order: &'a TakeSpec) -> BoxFuture<'a, ToolResult<Box<dyn Taking>>> {
        Box::pin(async move { Ok(Box::new(self.taking(order).await?) as Box<dyn Taking>) })
    }

    fn in_sight<'a>(&'a self, session: &'a str, age_s: u64) -> BoxFuture<'a, bool> {
        Box::pin(async move { self.in_sight_since(session, age_s) })
    }
}

/// A file that is being read for sending, in pieces, through the blocking
/// pool: no read runs on a runtime thread. It gives no more than the size the
/// main computer was told.
struct Reading {
    file: Option<tokio::fs::File>,
    left: u64,
}

impl Sending for Reading {
    fn next(&mut self) -> BoxFuture<'_, std::io::Result<Option<Bytes>>> {
        Box::pin(async move {
            use tokio::io::AsyncReadExt;
            let Some(file) = self.file.as_mut() else { return Ok(None) };
            if self.left == 0 {
                return Ok(None);
            }
            let want = usize::try_from(self.left).map_or(PIECE, |left| left.min(PIECE));
            let mut buffer = vec![0u8; want];
            let got = file.read(&mut buffer).await?;
            if got == 0 {
                return Ok(None);
            }
            buffer.truncate(got);
            self.left -= got as u64;
            Ok(Some(Bytes::from(buffer)))
        })
    }

    fn close(mut self: Box<Self>) -> BoxFuture<'static, ()> {
        // The file is closed in the pool, where the reads were.
        let file = self.file.take();
        Box::pin(async move {
            if let Some(file) = file {
                in_the_pool(move || drop(file));
            }
        })
    }
}

/// A piece of a file that is being taken, written through the blocking pool: the file is written
/// into `.part-<random>` of the folder the mark named, and is put under its name only when the main
/// computer said so ([`Taking::put`]).
pub(super) struct Taker {
    hand: FileHand,
    session: String,
    /// The folder `tenawa-received` the mark named.
    folder: PathBuf,
    /// The moment, by this computer's clock, that the mark says the folder was looked at.
    looked_at: DateTime<Utc>,
    age_s: u64,
    /// The name the sender gave, as it came: cleaned when the file is named.
    name: String,
    piece: Piece,
    /// `None` once it is closed.
    file: Option<Written>,
    bytes: u64,
}

impl Taker {
    /// Put the piece under its name, on this thread (the blocking pool's): asks whether the session
    /// is in sight once more right before the name is given (judged as at the start), then names the
    /// file by the cleaned name and this computer's clock ([`Piece::put`]). On every refusal the
    /// piece is removed here. (A hide between that question and the rename is not seen.)
    pub(super) fn put_now(&mut self) -> ToolResult<Saved> {
        if !self.hand.in_sight_since_the_look(&self.session, self.looked_at, self.age_s) {
            self.piece.remove_now();
            return Err(ToolError::new(ErrorCode::NotFound, "There is no such session on this computer."));
        }
        let stamp = self.hand.context.now();
        match self.piece.put(stamp, &saved_name(Some(&self.name))) {
            Some(saved) => Ok(Saved {
                path: self.folder.join(&saved).to_string_lossy().into_owned(),
                name: saved,
                bytes: self.bytes,
            }),
            None => {
                self.piece.remove_now();
                Err(ToolError::new(
                    ErrorCode::Internal,
                    "The file could not be put in place on this computer.",
                ))
            }
        }
    }
}

impl Taking for Taker {
    fn write<'a>(&'a mut self, piece: &'a [u8]) -> BoxFuture<'a, std::io::Result<()>> {
        Box::pin(async move {
            let Some(file) = self.file.as_mut() else {
                return Err(std::io::Error::other("the file is closed"));
            };
            file.write_all(piece).await?;
            self.bytes += piece.len() as u64;
            Ok(())
        })
    }

    fn close(&mut self) -> BoxFuture<'_, std::io::Result<()>> {
        Box::pin(async move {
            let Some(mut file) = self.file.take() else { return Ok(()) };
            file.flush().await?;
            // The file is closed in the pool, where the writes were.
            if let Some(file) = file.into_std() {
                let _ = tokio::task::spawn_blocking(move || drop(file)).await;
            }
            Ok(())
        })
    }

    fn put(self: Box<Self>) -> BoxFuture<'static, ToolResult<Saved>> {
        Box::pin(async move {
            let mut taker = *self;
            // (A closure that panics drops the piece, which removes it.)
            tokio::task::spawn_blocking(move || taker.put_now()).await.unwrap_or_else(|_| {
                Err(ToolError::new(ErrorCode::Internal, "The file could not be put in place."))
            })
        })
    }

    fn remove(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let mut taker = *self;
            let _ = tokio::task::spawn_blocking(move || {
                taker.piece.remove_now();
                drop(taker);
            })
            .await;
        })
    }
}

/// The address of a session of this computer, written with the name of this
/// computer before it.
fn qualified(call: &Call, address: &str) -> String {
    format!("{}/{address}", call.host())
}

// ---- the mark ----

/// The mark of `source`: the value the main computer keeps and hands back.
fn mark_of(source: &Source, looked_at: DateTime<Utc>) -> serde_json::Value {
    json!({
        "path": hex_of(source.path.as_os_str().as_encoded_bytes()),
        "device": source.device,
        "inode": source.inode,
        "size": source.size,
        "changed_s": source.changed_s,
        "changed_ns": source.changed_ns,
        "looked_at": looked_at.to_rfc3339_opts(tenawa_store::chrono::SecondsFormat::Nanos, true),
    })
}

/// The file a mark says and the moment it was looked at, when it is a mark
/// that [`mark_of`] wrote: exactly these seven values and no other.
fn source_of(mark: &serde_json::Value) -> Option<(Source, DateTime<Utc>)> {
    let fields = mark.as_object()?;
    if fields.len() != 7 {
        return None;
    }
    let looked_at =
        DateTime::parse_from_rfc3339(fields.get("looked_at")?.as_str()?).ok()?.with_timezone(&Utc);
    let path = bytes_of(fields.get("path")?.as_str()?)?;
    let path = PathBuf::from(os_string_of(path)?);
    // A mark is of a file of this computer, found by its real path.
    if !path.is_absolute() {
        return None;
    }
    let source = Source {
        path,
        device: fields.get("device")?.as_u64()?,
        inode: fields.get("inode")?.as_u64()?,
        size: fields.get("size")?.as_u64()?,
        changed_s: fields.get("changed_s")?.as_i64()?,
        changed_ns: fields.get("changed_ns")?.as_i64()?,
    };
    Some((source, looked_at))
}

/// The mark of the folder `folder`: the value the main computer keeps and hands back with the order to
/// take a file. The folder's real path (as hex) and the moment by this computer's clock.
fn folder_mark(folder: &Path, looked_at: DateTime<Utc>) -> serde_json::Value {
    json!({
        "folder": hex_of(folder.as_os_str().as_encoded_bytes()),
        "looked_at": looked_at.to_rfc3339_opts(tenawa_store::chrono::SecondsFormat::Nanos, true),
    })
}

/// The folder a mark says and the moment it was looked at, when it is a mark that [`folder_mark`]
/// wrote: exactly these two values and no other, the folder a full path, the moment a time.
fn folder_of(mark: &serde_json::Value) -> Option<(PathBuf, DateTime<Utc>)> {
    let fields = mark.as_object()?;
    if fields.len() != 2 {
        return None;
    }
    let looked_at =
        DateTime::parse_from_rfc3339(fields.get("looked_at")?.as_str()?).ok()?.with_timezone(&Utc);
    let folder = PathBuf::from(os_string_of(bytes_of(fields.get("folder")?.as_str()?)?)?);
    if !folder.is_absolute() {
        return None;
    }
    Some((folder, looked_at))
}

/// A name from the bytes a mark holds (what [`hex_of`] was given): on Unix any
/// bytes, on Windows only what is UTF-8.
#[cfg(unix)]
fn os_string_of(bytes: Vec<u8>) -> Option<std::ffi::OsString> {
    use std::os::unix::ffi::OsStringExt;
    Some(std::ffi::OsString::from_vec(bytes))
}

#[cfg(windows)]
fn os_string_of(bytes: Vec<u8>) -> Option<std::ffi::OsString> {
    String::from_utf8(bytes).ok().map(std::ffi::OsString::from)
}

fn hex_of(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

fn bytes_of(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok()).collect()
}
