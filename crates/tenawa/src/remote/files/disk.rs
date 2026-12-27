//! What an upload writes to the disk: the folder it goes into, the piece that is being written, and the name
//! the file gets at the end.

use super::*;

/// What the name of a piece of an upload that is being written begins with:
/// `.part-` and a random part.
#[cfg(unix)]
const PIECE_PREFIX: &str = ".part-";

/// The name an upload is saved under when the name that came with it has
/// nothing left to show after it is cleaned, is missing, or cannot be read.
pub(super) const NAMELESS_UPLOAD: &str = "upload";

/// The folder of a session's start folder that received files go into.
pub(super) fn received_folder_name() -> String {
    format!("{}-received", tenawa_core::names::PROGRAM)
}

/// Run `work` in the blocking pool when there is a runtime (a request that is
/// dropped, is dropped on a runtime thread), else where it is.
pub(super) fn in_the_pool(work: impl FnOnce() + Send + 'static) {
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => {
            runtime.spawn_blocking(work);
        }
        Err(_) => work(),
    }
}

/// The file of the piece that is being written, written through the blocking
/// pool (`tokio::fs::File`). Where it ends up, it is closed in the pool:
/// [`Written::into_std`] gives it to the last step, which closes it there,
/// and a request that is dropped before that closes it there too.
pub(super) struct Written(Option<tokio::fs::File>);

impl Written {
    pub(super) fn new(file: std::fs::File) -> Written {
        Written(Some(tokio::fs::File::from_std(file)))
    }

    /// The file itself, once what was asked of it has been done: nothing is
    /// awaited. `None` when the file still has something under way (it is then
    /// closed in the pool, with this).
    pub(super) fn into_std(mut self) -> Option<std::fs::File> {
        match self.0.take()?.try_into_std() {
            Ok(file) => Some(file),
            Err(file) => {
                self.0 = Some(file);
                None
            }
        }
    }
}

impl AsyncWrite for Written {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.0.as_mut() {
            Some(file) => Pin::new(file).poll_write(cx, bytes),
            None => Poll::Ready(Err(std::io::Error::other("the file is closed"))),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.0.as_mut() {
            Some(file) => Pin::new(file).poll_flush(cx),
            None => Poll::Ready(Ok(())),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.0.as_mut() {
            Some(file) => Pin::new(file).poll_shutdown(cx),
            None => Poll::Ready(Ok(())),
        }
    }
}

impl Drop for Written {
    fn drop(&mut self) {
        if let Some(file) = self.0.take() {
            in_the_pool(move || drop(file));
        }
    }
}

/// The piece of an upload that is being written, in the folder that received
/// files go into: `.part-<random>`. Everything is done inside the handle of
/// the folder, which was opened without following a link. The piece is
/// removed when this is dropped, unless it was put under its name.
#[cfg(unix)]
pub(super) struct Piece {
    dir: Arc<OwnedFd>,
    name: String,
    /// Whether dropping removes the piece.
    armed: bool,
}

#[cfg(unix)]
impl Piece {
    /// Create the folder when it is not there (mode 0700; when it is there
    /// its mode is left alone), open it as a folder without following a
    /// link, and create the piece in it exclusively (mode 0600). `None` when any of this cannot be done: the name
    /// belongs to a link or a file, the folder is not there, or cannot be
    /// written.
    pub(super) fn start(folder: &Path) -> Option<(Piece, std::fs::File)> {
        Piece::start_as(folder, &secret::new_piece_id().ok()?)
    }

    /// [`Piece::start`] with the random part of the piece's name given.
    pub(super) fn start_as(folder: &Path, id: &str) -> Option<(Piece, std::fs::File)> {
        match rustix::fs::mkdir(folder, Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(_) => return None,
        }
        let dir = rustix::fs::open(
            folder,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        let name = format!("{PIECE_PREFIX}{id}");
        // (Created exclusively: a name that is there already, a symbolic link
        // included, is refused and is not followed.)
        let file = rustix::fs::openat(
            &dir,
            name.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .ok()?;
        Some((Piece { dir: Arc::new(dir), name, armed: true }, std::fs::File::from(file)))
    }

    /// Put the piece under its name: the time of `stamp`, a dash, and `name`
    /// (`<time>-<name>`, then `<time>-2-<name>` and so on up to
    /// [`MAX_SAME_NAME`] of them). The name is reserved by creating it
    /// exclusively (no file is ever replaced, and no link is followed), and
    /// the piece is renamed over the reserved empty file inside the handle of
    /// the folder. The name it has now; `None` when none could be had.
    pub(super) fn put(&mut self, stamp: DateTime<Utc>, name: &str) -> Option<String> {
        let time = stamp.format("%Y%m%d-%H%M%S").to_string();
        for number in 1..=MAX_SAME_NAME {
            let candidate =
                if number == 1 { format!("{time}-{name}") } else { format!("{time}-{number}-{name}") };
            let reserved = rustix::fs::openat(
                &*self.dir,
                candidate.as_str(),
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            );
            match reserved {
                Ok(reserved) => {
                    drop(reserved);
                    if rustix::fs::renameat(&*self.dir, self.name.as_str(), &*self.dir, candidate.as_str())
                        .is_ok()
                    {
                        self.armed = false;
                        return Some(candidate);
                    }
                    // The reserved empty file is not left behind.
                    let _ = rustix::fs::unlinkat(&*self.dir, candidate.as_str(), AtFlags::empty());
                    return None;
                }
                Err(Errno::EXIST) => {}
                Err(_) => return None,
            }
        }
        None
    }
}

#[cfg(unix)]
impl Piece {
    /// Remove the piece now, on this thread (for a thread that is already one
    /// of the blocking pool's).
    pub(super) fn remove_now(&mut self) {
        if self.armed {
            self.armed = false;
            let _ = rustix::fs::unlinkat(&*self.dir, self.name.as_str(), AtFlags::empty());
        }
    }
}

#[cfg(unix)]
impl Drop for Piece {
    /// A piece that was not put in place is removed. When a runtime is there
    /// the removal is done in its blocking pool, so that a request that is
    /// dropped on a runtime thread does no file work there; else in place.
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let (dir, name) = (self.dir.clone(), std::mem::take(&mut self.name));
        in_the_pool(move || {
            let _ = rustix::fs::unlinkat(&*dir, name.as_str(), AtFlags::empty());
        });
    }
}

/// The piece of an upload that is being written. On Windows none can be made:
/// writing a received file without following a link needs handles that are
/// not decided there, so an upload is never started. This type has no value.
#[cfg(windows)]
pub(super) struct Piece(Infallible);

#[cfg(windows)]
impl Piece {
    pub(super) fn start(_folder: &Path) -> Option<(Piece, std::fs::File)> {
        None
    }

    pub(super) fn put(&mut self, _stamp: DateTime<Utc>, _name: &str) -> Option<String> {
        match self.0 {}
    }

    pub(super) fn remove_now(&mut self) {
        match self.0 {}
    }
}

/// `text` with every `%XX` read as the byte it stands for, as UTF-8 (the
/// way `encodeURIComponent` writes a name: a `+` is a plus). `None` when a
/// `%` is not followed by two hexadecimal digits, or what comes out is not
/// UTF-8.
fn percent_decoded(text: &str) -> Option<String> {
    fn digit(byte: u8) -> Option<u8> {
        char::from(byte).to_digit(16).and_then(|digit| u8::try_from(digit).ok())
    }
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let high = digit(*bytes.get(at + 1)?)?;
            let low = digit(*bytes.get(at + 2)?)?;
            decoded.push(high * 16 + low);
            at += 3;
        } else {
            decoded.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// The name an upload is saved under, from the header `x-file-name`: the
/// header percent-decoded as UTF-8, and cleaned: no `/`, no `\`, no control
/// character, none of the marks [`page::is_shown`] leaves out (the page's one
/// list), blanks at both ends dropped, at most [`MAX_UPLOAD_NAME_CHARS`]
/// characters and [`MAX_UPLOAD_NAME_BYTES`] bytes. A header that is missing or
/// cannot be decoded, or a name with nothing left, is [`NAMELESS_UPLOAD`].
/// (The time that the saved name begins with is put before it when the file
/// is put in place: [`Piece::put`].)
pub(super) fn saved_name(header: Option<&str>) -> String {
    let Some(decoded) = header.and_then(percent_decoded) else { return NAMELESS_UPLOAD.to_string() };
    let shown: String =
        page::without_marks(&decoded).chars().filter(|character| !matches!(character, '/' | '\\')).collect();
    let mut cleaned = String::new();
    for character in shown.trim().chars() {
        if cleaned.chars().count() >= MAX_UPLOAD_NAME_CHARS
            || cleaned.len() + character.len_utf8() > MAX_UPLOAD_NAME_BYTES
        {
            break;
        }
        cleaned.push(character);
    }
    if cleaned.is_empty() { NAMELESS_UPLOAD.to_string() } else { cleaned }
}
