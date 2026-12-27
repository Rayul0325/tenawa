//! The requests of the entrance for `/file`, for a session of this computer: the page (`GET`), the button
//! (`POST`) and the receiving of a file (`PUT`), and what each is answered with.

use super::*;

/// What the entrance answers to a request for `/file`.
pub enum Served {
    /// A page, with the headers of the file pages.
    Page { status: u16, html: String },
    /// The page of an upload link, with the headers of the file pages and the
    /// permission for its one script.
    UploadPage(page::UploadPage),
    /// A short plain answer: what the script of the upload page is told. The
    /// connection ends after it (the body of the request may not have been
    /// read).
    Said { status: u16, text: &'static str },
    /// Too many requests came with an address that opens nothing.
    Wait { retry_after_s: u64 },
    /// All the places for a transfer are in use.
    Busy,
    /// The file.
    File(Box<Download>),
    /// A file that comes from a joined computer, as the stream of a transfer.
    FarFile(Box<FarDownload>),
}

/// A file on its way out.
pub struct Download {
    pub name: String,
    pub size: u64,
    pub body: FileBody,
}

/// The page every address that opens nothing gets: unknown, run out, used,
/// failed, or of a session that is hidden.
pub(super) fn gone(lang: Lang) -> Served {
    Served::Page { status: 404, html: page::link_gone(lang) }
}

/// An address that opens nothing. Counted: past the bound it is refused
/// with the time to wait. (An address that works is never counted.)
pub(super) fn wrong(remote: &Remote, lang: Lang, now: DateTime<Utc>) -> Served {
    match remote.limits().wrong_ticket(now) {
        Ok(()) => gone(lang),
        Err(retry_after_s) => Served::Wait { retry_after_s },
    }
}

/// Whether the session `session` of this computer is not to be shown to
/// whoever holds a link made at `made_at`: it is hidden, it ended hidden,
/// or this cannot be told. A file of such a session is never sent, and
/// nothing is received into its folder.
pub(super) fn out_of_sight(remote: &Remote, session: &str, made_at: DateTime<Utc>) -> bool {
    out_of_sight_in(remote.dispatcher().context(), session, made_at)
}

/// [`out_of_sight`] for a tool, which has the context of its call and not
/// the entrance's state.
pub(super) fn out_of_sight_in(context: &ToolContext, session: &str, made_at: DateTime<Utc>) -> bool {
    let this = context.this_computer();
    let Ok(now) = this.hidden() else { return true };
    let mut hidden = tenawa_tools::HiddenSessions::new();
    hidden.add_now(this.host(), now);
    hidden.hides(Some(this.host()), session) || hidden.ended_hidden(Some(this.host()), session, made_at)
}

/// The value of `ticket` in a query.
pub fn ticket_of(query: &str) -> Option<String> {
    form_urlencoded::parse(query.as_bytes())
        .find(|(name, _)| name == "ticket")
        .map(|(_, value)| value.into_owned())
}

/// `GET`: the page of a waiting link. Nothing is used up. A link of a
/// session that is out of sight gets the page of an address that opens
/// nothing, and is counted like one.
pub fn look(remote: &Remote, settings: &Settings, addresses: &Addresses, ticket: Option<&str>) -> Served {
    let lang = Lang::of(settings);
    let now = remote.now();
    let Some(ticket) = ticket else { return wrong(remote, lang, now) };
    let Some(found) = remote.files().peek(&secret::form_of(ticket), now) else {
        return wrong(remote, lang, now);
    };
    if out_of_sight(remote, &found.session, found.made_at) {
        return wrong(remote, lang, now);
    }
    match &found.kind {
        LinkKind::Download(source) => {
            let action = format!("{}?ticket={ticket}", addresses.endpoint(FILE_PATH));
            Served::Page { status: 200, html: page::download(lang, &source.name(), source.size(), &action) }
        }
        LinkKind::Upload { .. } => Served::UploadPage(page::upload(lang)),
        // Not reached by the entrance: a link of a joined computer's file or folder is
        // answered by [`page`] or [`get`] before this is called.
        LinkKind::Far(_) | LinkKind::FarUpload(_) => gone(lang),
    }
}

/// What a transfer asks while it is under way, besides whether its link is
/// still kept: whether the session of `found` is still in sight, and whether
/// the connection that made the link is still admitted, asked the way an open
/// call is asked (`server::still_admitted`, the one definition): not admitted
/// once it is revoked, this computer joined another, or the entrance is
/// switched off.
fn in_sight_question(remote: &Arc<Remote>, found: &Found) -> impl Fn() -> bool + Send + 'static {
    let (remote, session, made_at) = (remote.clone(), found.session.clone(), found.made_at);
    let maker = tenawa_tools::Caller::connection("file transfer", tenawa_core::Level::Full)
        .with_connection_id(found.maker.clone());
    move || {
        !out_of_sight(&remote, &session, made_at)
            && super::super::server::still_admitted(remote.store(), &maker)
    }
}

/// `POST`: take the link and send its file.
///
/// From the claim on, the transfer is one thing with one end ([`Transfer`]):
/// whatever leaves this function before the body is handed out (a refusal, or
/// the request being dropped while it waits for the file to be opened) ends it
/// as failed.
pub async fn take(remote: &Arc<Remote>, settings: &Settings, ticket: Option<&str>) -> Served {
    let lang = Lang::of(settings);
    let now = remote.now();
    // A place for the transfer first: when none is free the link stays
    // waiting, and its holder can press the button again.
    let Some(slot) = remote.files().slot() else { return Served::Busy };
    let Some(ticket) = ticket else { return wrong(remote, lang, now) };
    let form = secret::form_of(ticket);
    let Some(found) = remote.files().claim(&form, now, Direction::Download) else {
        return wrong(remote, lang, now);
    };
    // (Nothing waits between the claim and the transfer.)
    let ending = Ending::of(remote, form, Direction::Download);
    let pressing = Transfer::begin(slot, ending, in_sight_question(remote, &found));
    if out_of_sight(remote, &found.session, found.made_at) {
        // Out of sight at the button: the address opens nothing, and is
        // counted like one that does not; the link is over for good.
        pressing.fail();
        return wrong(remote, lang, now);
    }
    let LinkKind::Download(source) = found.kind else {
        // Not reached: a link of the other direction is not claimed above, and
        // a link of a joined computer's file is sent to [`press`] and never here.
        pressing.fail();
        return gone(lang);
    };
    let wanted = source.clone();
    let Ok(Some(file)) = tokio::task::spawn_blocking(move || wanted.open_same()).await else {
        // Not the file it was made for, or not there: the link is over for good.
        pressing.fail();
        return gone(lang);
    };
    let body = FileBody::new(file, source.size(), pressing.body());
    Served::File(Box::new(Download { name: sent_name(&source), size: source.size(), body }))
}

/// The name a file is saved under in the browser: the file's name without
/// the marks that turn a name around or cannot be seen (the same list the page
/// uses: [`page::is_shown`]); [`NAMELESS_DOWNLOAD`] when nothing is left.
fn sent_name(source: &Source) -> String {
    cleaned_download_name(&source.name())
}

/// [`sent_name`] for a name that is told: what a file of a joined computer is
/// saved under in the browser is cleaned by the one rule.
pub(super) fn cleaned_download_name(name: &str) -> String {
    let name = page::without_marks(name);
    if name.trim().is_empty() { NAMELESS_DOWNLOAD.to_string() } else { name }
}

/// The name a file is saved under when its own name has nothing left to show.
pub(super) const NAMELESS_DOWNLOAD: &str = "download";

/// What the script of the upload page is told when the file was received.
pub(super) const RECEIVED: &str = "The file was received.";
/// ... when the file is empty (declared so, or the body ended with nothing)
/// or its body could not be read.
pub(super) const NOTHING_TO_SAVE: &str =
    "The file is empty, or its body could not be read. Nothing was saved.";
/// ... when the file is larger than the entrance takes.
pub(super) const TOO_BIG: &str = "The file is larger than this computer takes. Nothing was saved.";
/// ... when the transfer failed: the address may have been used or run out.
pub(super) const NOT_SAVED: &str =
    "The file could not be received. This address may have been used or run out; ask for a new one.";

pub(super) fn said(status: u16, text: &'static str) -> Served {
    Served::Said { status, text }
}

/// Why the reading of the body of an upload did not end with a file.
pub(super) enum Refused {
    /// The body ended with nothing.
    Empty,
    /// The body is larger than the entrance takes.
    TooBig,
    /// The body could not be read (the sender went away).
    Broken,
    /// The piece could not be written.
    Disk,
}

/// What the sender of an upload that came to nothing is told.
pub(super) fn told_for(refused: Refused) -> Served {
    match refused {
        Refused::Empty | Refused::Broken => said(400, NOTHING_TO_SAVE),
        Refused::TooBig => said(413, TOO_BIG),
        Refused::Disk => said(503, NOT_SAVED),
    }
}

/// Read `body` piece by piece into `file`: no piece is kept in memory beyond
/// the one in hand, and no more than [`MAX_FILE_BYTES`] is written. How many
/// bytes were written, when the body ended with some. `file` is a file whose
/// writes are done in the blocking pool (`tokio::fs::File`): no write of a
/// piece runs on a runtime thread, so that a disk that hangs cannot hold the
/// threads the rest of the service runs on.
pub(super) async fn pump<B, W>(body: &mut B, file: &mut W, transfer: &Transfer) -> Result<u64, Refused>
where
    B: Body<Data = Bytes> + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut total: u64 = 0;
    loop {
        let Some(frame) = body.frame().await else { break };
        let Ok(frame) = frame else { return Err(Refused::Broken) };
        let Ok(data) = frame.into_data() else { continue };
        total += data.len() as u64;
        if total > MAX_FILE_BYTES {
            return Err(Refused::TooBig);
        }
        if file.write_all(&data).await.is_err() {
            return Err(Refused::Disk);
        }
        transfer.sent.fetch_add(data.len() as u64, Ordering::SeqCst);
    }
    if total == 0 {
        return Err(Refused::Empty);
    }
    if file.flush().await.is_err() {
        return Err(Refused::Disk);
    }
    Ok(total)
}

/// `PUT`: take the link and receive the file it is for, read from `body` piece
/// by piece (the body does not go through the collectors of the other routes
/// and their bounds: its bounds are [`MAX_FILE_BYTES`] and the transfer's own
/// time). `file_name` is the header `x-file-name`.
///
/// Before the link is claimed (it stays waiting, nothing is written): no free
/// place for a transfer is `Busy`, a declared length of nothing is 400 and one
/// above [`MAX_FILE_BYTES`] is 413; none of these counts as a wrong address,
/// and none tells anything about a link. From the claim on, the transfer is
/// one thing with one end ([`Transfer`]) and every way out of this function
/// ends it: the guard `pressing` is dropped with the request.
pub async fn receive<B>(
    remote: &Arc<Remote>,
    settings: &Settings,
    ticket: Option<&str>,
    file_name: Option<&str>,
    mut body: B,
) -> Served
where
    B: Body<Data = Bytes> + Unpin,
{
    let lang = Lang::of(settings);
    let now = remote.now();
    let Some(slot) = remote.files().slot() else { return Served::Busy };
    match body.size_hint().exact() {
        Some(0) => return said(400, NOTHING_TO_SAVE),
        Some(declared) if declared > MAX_FILE_BYTES => return said(413, TOO_BIG),
        _ => {}
    }
    let Some(ticket) = ticket else { return wrong(remote, lang, now) };
    let form = secret::form_of(ticket);
    let Some(found) = remote.files().claim(&form, now, Direction::Upload) else {
        return wrong(remote, lang, now);
    };
    let ending = Ending::of(remote, form, Direction::Upload);
    let pressing = Transfer::begin(slot, ending, in_sight_question(remote, &found));
    if out_of_sight(remote, &found.session, found.made_at) {
        // Out of sight at the moment it was claimed: the address opens
        // nothing, is counted like one that does not, and is over for good.
        pressing.fail();
        return wrong(remote, lang, now);
    }
    let LinkKind::Upload { folder } = found.kind else {
        // Not reached: a link of the other direction is not claimed above.
        pressing.fail();
        return gone(lang);
    };
    // The folder is made and opened, and the piece made, in the blocking pool.
    let started = tokio::task::spawn_blocking(move || Piece::start(&folder).map(|started| (started, folder)))
        .await
        .ok()
        .flatten();
    let Some(((piece, file), folder)) = started else {
        return said(503, NOT_SAVED);
    };
    let mut written = Written::new(file);
    let transfer = pressing.transfer().clone();
    let mut over = transfer.over.subscribe();
    let pumped = tokio::select! {
        pumped = pump(&mut body, &mut written, &transfer) => pumped,
        // The transfer ended by itself (its time, the watch): nothing more is read.
        () = async { let _ = over.wait_for(|over| *over).await; } => return said(503, NOT_SAVED),
    };
    let total = match pumped {
        Ok(total) => total,
        Err(refused) => return told_for(refused),
    };
    // From the last byte on, the end is taken out of the transfer first: the
    // clock, the watch and the drop of this request find it ended and do
    // nothing. One step in the blocking pool then owns the end, the piece and
    // the written file (which is closed there): it asks again whether the
    // transfer is still wanted, puts the file under its name and does the
    // ending. It is not undone when this request is dropped (a blocking
    // closure is not cancelled), and no disk operation happens under the
    // transfer's lock.
    let stamp = remote.now();
    let name = saved_name(file_name);
    let Some(taken) = transfer.take_end() else {
        return said(503, NOT_SAVED);
    };
    let Some(file) = written.into_std() else {
        return said(503, NOT_SAVED);
    };
    let step = move || last_step(taken, piece, file, &folder, stamp, &name, total);
    match tokio::task::spawn_blocking(step).await {
        Ok(true) => said(201, RECEIVED),
        _ => said(503, NOT_SAVED),
    }
}

/// The last step of an upload, run in the blocking pool by the one that took
/// the end of the transfer: close the written file, ask whether the transfer
/// is still wanted (its link kept, its session in sight, its maker admitted:
/// the question the watch asks, [`Transfer::wanted`]), put the file under its
/// name and do the ending (received, with where it is; or failed, and the
/// piece is removed). No file is put under its name once the session is out
/// of sight, but for one instant: a hide between the question and the rename
/// is not seen. Whether the file was put in place.
pub(super) fn last_step(
    taken: Taken,
    mut piece: Piece,
    file: std::fs::File,
    folder: &Path,
    stamp: DateTime<Utc>,
    name: &str,
    total: u64,
) -> bool {
    drop(file);
    if !taken.transfer().wanted() {
        piece.remove_now();
        taken.conclude(End::Failed);
        return false;
    }
    match piece.put(stamp, name) {
        Some(saved) => {
            let received = Received { path: folder.join(&saved), name: saved, bytes: total };
            taken.conclude(End::Received(received));
            true
        }
        None => {
            piece.remove_now();
            taken.conclude(End::Failed);
            false
        }
    }
}

/// The `Content-Disposition` of a download: an attachment, with the name
/// written the way RFC 5987 does it (`filename*=UTF-8''…`): every byte of
/// the name's UTF-8 that is not one of the characters that may stand as
/// they are is written as `%` and two hexadecimal digits. A name can hold
/// anything (a quote, a line break), and none of it can end the header.
pub fn content_disposition(name: &str) -> String {
    const PLAIN: &[u8] = b"!#$&+-.^_`|~";
    let mut encoded = String::with_capacity(name.len());
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || PLAIN.contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename*=UTF-8''{encoded}")
}
