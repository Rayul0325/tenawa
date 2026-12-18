//! The far path of uploads: a file for the folder of a session that lives on a
//! joined computer, put there through the main computer.
//!
//! It is added **beside** the path of this computer's own sessions
//! ([`receive`], [`landing`], [`Piece`], [`last_step`]) and beside the far path
//! of downloads (`far.rs`), and takes nothing of either that takes a path of
//! this computer's disk. A link for a folder of a joined computer
//! ([`FarLanding`], [`LinkKind::FarUpload`]) holds the name of the computer, the
//! id of the joined connection that had the name before the computer was asked,
//! the folder **as the text** the computer answered (for the tool's answer) and
//! the mark it answered, kept as it came: no path, nothing that [`landing`] or
//! [`Piece::start`] take. A far upload makes nothing on this computer's disk and
//! asks this computer's engine nothing about a session of its own.
//!
//! # The making
//!
//! `file_link` with `upload` and the id of a session of a joined computer
//! ([`FileLink::far_upload`]) asks the hub whether that computer can carry
//! files; then which joined connection has its name; then the computer where a
//! file may land ([`tenawa_link::Hub::file_landing`], which only reads: the
//! computer judges the session by its own search). The link is kept in the one
//! memory by the one counting, with a `request`, as a near upload link is.
//!
//! # The page and the button
//!
//! The page ([`get`]) asks the computer whether the session is hidden, as the
//! page of a far download does, and uses nothing up. The button ([`put`]) keeps
//! the order of [`receive`]: a place first, then a declared length of nothing
//! (400) or above the bound (413), both before anything is claimed or asked;
//! then, before the claim, the state of the computer: another connection under
//! its name, none, or a computer known not to carry files, and **the link is not
//! claimed** (the page's answer, the link stays waiting). From the claim on,
//! every failure ends the transfer as failed, so the link is over and not left
//! claimed.
//!
//! # The end of a far upload
//!
//! The browser's body goes through this computer's memory into the stream of
//! the transfer ([`tenawa_link::PieceSink`]), and does not go onto this computer's
//! disk. The joined computer takes it into a piece, and says how many bytes it
//! holds when the body has ended; the hub asks [`FarAsker`] whether to put the
//! file under its name. The asker says yes only when all of this holds, in this
//! order: the writer here ended whole and said so (its total was recorded
//! **before** the stream was finished); the joined computer's count is that
//! total; the end could be taken out of the transfer (from then on the clock,
//! the watch and a dropped request find it ended and do nothing); and the
//! transfer is still wanted (its link kept, its maker admitted). Otherwise it is
//! "drop it", and the transfer is concluded as failed. The asker does nothing
//! that waits, so it is not cut at any point by the hub's limit for it.
//!
//! What a far upload came to is concluded by [`drive`], a task that is not
//! cancelled when the browser's request is: it holds the hub's handle until
//! the answer of the take order has come (or the transfer ended by itself, the
//! clock or the watch, and the handle is let go: that cuts the stream and the
//! joined computer removes its piece). **The answer of the take order is the
//! authority**: a saved file is `received`, with what the joined computer said;
//! any error, or no answer within the time the transfer has left and a short
//! question's time, is `failed`. A lost answer may hide a file that **is**
//! there: `failed` says the main computer was not told that it is.

use super::*;
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use tenawa_link::wire::{Landed, Saved, WireCaller};
use tenawa_link::{EndAsker, FileCarry, Hub, PieceSink, Upload};

/// The sentence of a far session when this computer has no hub (it cannot be
/// the main computer): the answer this computer gave before uploads were served.
const NOT_YET: &str = "Putting a file into a session on another computer is not available yet.";

/// The folder where a file may land in a session on a joined computer, as that
/// computer answered when it was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FarLanding {
    host: String,
    /// The id of the `member` connection that had the name `host` before the
    /// computer was asked where a file may land: the joined computer this link is
    /// of. It is kept with the link and compared with the connection that has the
    /// name at each use; no order carries it.
    connection: String,
    /// The folder, as the text the computer said (for the tool's answer).
    folder: String,
    /// What only the joined computer reads: kept as it came, handed back with the
    /// order to take.
    mark: serde_json::Value,
}

impl FarLanding {
    /// The folder `landed` that the computer `host`, the joined connection `connection`, answered.
    pub(super) fn new(host: &str, connection: &str, landed: Landed) -> FarLanding {
        FarLanding {
            host: host.to_string(),
            connection: connection.to_string(),
            folder: landed.folder,
            mark: landed.mark,
        }
    }

    /// The name of the computer the folder is on.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The folder, as the computer told it.
    pub fn folder(&self) -> &str {
        &self.folder
    }

    /// The id of the joined connection the link was made for.
    #[cfg(test)]
    #[cfg(unix)]
    pub(super) fn connection(&self) -> &str {
        &self.connection
    }

    /// What the computer answered, to hand back to it.
    pub(super) fn landed(&self) -> Landed {
        Landed { folder: self.folder.clone(), mark: self.mark.clone() }
    }

    /// Whether the joined connection that has the name now is the one this link
    /// was made for. Not another computer under the same name, and not none.
    fn is_of_the_computer_there_now(&self, hub: &Hub) -> bool {
        hub.member_connection(&self.host).as_deref() == Some(self.connection.as_str())
    }

    /// Whether the folder of the session `session` may be shown to whoever holds a
    /// link made at `made_at`: the computer there now is the one the link was made
    /// for, it can carry files, and it says that the session is not hidden and did
    /// not end hidden since the link was made. No answer is a hidden session.
    async fn in_sight(&self, hub: &Hub, session: &str, made_at: DateTime<Utc>) -> bool {
        if !self.is_of_the_computer_there_now(hub) {
            return false;
        }
        if hub.can_carry_files(&self.host) != FileCarry::Yes {
            return false;
        }
        let Some(marks) = hub.hidden_of(&self.host).await else { return false };
        let mut hidden = tenawa_tools::HiddenSessions::new();
        hidden.add_now(&self.host, marks);
        let host = Some(self.host.as_str());
        !(hidden.hides(host, session) || hidden.ended_hidden(host, session, made_at))
    }
}

impl FileLinks {
    /// [`FileLinks::make_upload`] for a link of a folder on a joined computer.
    pub(super) fn make_far_upload(
        &self,
        form: String,
        request: String,
        maker: &str,
        session: &str,
        far: FarLanding,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, Full> {
        self.push(form, Some(request), maker, session, LinkKind::FarUpload(far), now)
    }

    /// What became of the far upload `request` that the connection `maker` made, and the
    /// folder it is for, in one look; `None` when there is no such upload, it is of this
    /// computer's own disk, or another connection made it.
    fn far_status(&self, request: &str, maker: &str, now: DateTime<Utc>) -> Option<(Status, FarLanding)> {
        let links = self.links();
        let link =
            links.iter().find(|link| link.request.as_deref() == Some(request) && link.maker == maker)?;
        match &link.kind {
            LinkKind::FarUpload(far) => Some((link.status_at(now), far.clone())),
            _ => None,
        }
    }
}

impl FileLink {
    /// `upload` for the session `found`, which lives on another computer: the part
    /// of the tool after the session is known. The refusals, in this order: this
    /// computer has no hub; the computer is out of reach or not heard from yet
    /// (`host_unavailable`: nothing was sent); it does not say that it can carry
    /// files (`unsupported`: nothing was sent); no joined connection has its name
    /// (`host_unavailable`: nothing was sent); what the computer says to the
    /// question where a file may land, as it came. Nothing is made on this
    /// computer's disk.
    pub(super) async fn far_upload(
        &self,
        call: &Call,
        maker: &str,
        addresses: &Addresses,
        found: &FoundSession,
    ) -> ToolResult {
        let Some(hub) = self.links.hub() else { return Err(unsupported(NOT_YET)) };
        let host = found.row.host.as_str();
        let session = tenawa_session::local_address(host, &found.row.id);
        match hub.can_carry_files(host) {
            FileCarry::Yes => {}
            FileCarry::OutOfReach | FileCarry::NotHeard => {
                return Err(ToolError::new(
                    ErrorCode::HostUnavailable,
                    format!(
                        "The computer \"{host}\" is out of reach, or has not been heard from yet; nothing was sent to it."
                    ),
                ));
            }
            FileCarry::NoWord => {
                return Err(unsupported(format!(
                    "The computer \"{host}\" does not say that it can carry files (it runs an earlier version, or is not ready yet); nothing was sent to it."
                )));
            }
        }
        // Which joined computer the name stands for, before it is asked anything: an answer of
        // the computer that was replaced meanwhile is of that one.
        let Some(connection) = hub.member_connection(host) else {
            return Err(ToolError::new(
                ErrorCode::HostUnavailable,
                format!("The computer \"{host}\" is out of reach; nothing was sent to it."),
            ));
        };
        let leaving = WireCaller::leaving(call.host(), call.caller());
        let landed = hub.file_landing(host, leaving, session).await?;

        let (ticket, request) = secret::new_file_ticket()
            .and_then(|ticket| Ok((ticket, secret::new_file_request()?)))
            .map_err(|error| {
                ToolError::new(ErrorCode::Internal, format!("tenawa could not make an address: {error}."))
            })?;
        let folder = landed.folder.clone();
        let far = FarLanding::new(host, &connection, landed);
        let ends_at = self
            .links
            .make_far_upload(secret::form_of(&ticket), request.clone(), maker, session, far, call.now())
            .map_err(too_many_links)?;
        let url = format!("{}?ticket={ticket}", addresses.endpoint(FILE_PATH));
        Ok(json!({"url": url, "request": request, "folder": folder, "expires_at": rfc3339(ends_at)}))
    }

    /// `status`: what became of an upload. A link for a folder of a joined
    /// computer is answered here, by asking that computer; any other goes to
    /// [`FileLink::status`] unchanged.
    pub(super) async fn status_of(&self, call: &Call, input: &Input) -> ToolResult {
        let maker = FileLink::maker_of(call)?;
        let request = input.required_text("request")?;
        let Some((found, far)) = self.links.far_status(request, maker, call.now()) else {
            return self.status(call, input);
        };
        // One answer for everything that is not to be told: an unknown request, another
        // connection's, another computer under the name, a computer that cannot carry files or
        // does not say whether the session is hidden, and a session that is hidden now or ended
        // hidden since the link was made.
        let seen = match self.links.hub() {
            Some(hub) => far.in_sight(hub, &found.session, found.made_at).await,
            None => false,
        };
        if !seen {
            return Err(no_such_upload());
        }
        let mut answer = json!({"state": found.state});
        if let Some(received) = found.received {
            answer["path"] = json!(received.path.to_string_lossy());
            answer["name"] = json!(received.name);
            answer["bytes"] = json!(received.bytes);
        }
        Ok(answer)
    }
}

/// The link behind `ticket` when it is waiting and a link for a folder of a
/// joined computer.
fn far_waiting(remote: &Remote, ticket: &str) -> Option<(Found, FarLanding)> {
    let found = remote.files().peek(&secret::form_of(ticket), remote.now())?;
    let LinkKind::FarUpload(far) = &found.kind else { return None };
    let far = far.clone();
    Some((found, far))
}

/// `GET` of an address: the page of a waiting link. A link for a folder of a
/// joined computer is answered here, by asking that computer; any other link
/// goes to [`page`] unchanged.
pub async fn get(
    remote: &Remote,
    settings: &Settings,
    addresses: &Addresses,
    ticket: Option<&str>,
) -> Served {
    let Some((found, far)) = ticket.and_then(|ticket| far_waiting(remote, ticket)) else {
        return page(remote, settings, addresses, ticket).await;
    };
    let (lang, now) = (Lang::of(settings), remote.now());
    let seen = match remote.files().hub() {
        Some(hub) => far.in_sight(hub, &found.session, found.made_at).await,
        None => false,
    };
    if !seen {
        return wrong(remote, lang, now);
    }
    Served::UploadPage(page::upload(lang))
}

/// What a transfer of a far upload asks while it is under way, besides whether its
/// link is still kept: whether the connection that made the link is still
/// admitted (`server::still_admitted`, the one definition). Whether the session
/// is hidden is not asked here: that is a mark of the joined computer, and its
/// own run watches it.
pub(super) fn still_admitted_question(
    remote: &Arc<Remote>,
    found: &Found,
) -> impl Fn() -> bool + Send + 'static {
    let remote = remote.clone();
    let maker = tenawa_tools::Caller::connection("file transfer", tenawa_core::Level::Full)
        .with_connection_id(found.maker.clone());
    move || super::super::server::still_admitted(remote.store(), &maker)
}

/// How long a stream that the joined computer was told to open may take to
/// come: the time of a short question of the line.
fn stream_wait() -> Duration {
    tenawa_link::Timing::default().ask
}

/// What one far upload shares between the request that reads the browser's
/// body, the asker the hub asks at the end and the task that concludes it.
pub(super) struct FarPut {
    transfer: Arc<Transfer>,
    /// How many bytes the writer here ended whole with: set when the body was
    /// pumped to its end, **before** the stream was finished.
    whole: Mutex<Option<u64>>,
    /// The end, once it was taken out of the transfer for a yes: held here and
    /// not by the future of the asker, which the hub may cut.
    ended: Mutex<Option<Taken>>,
    /// What the joined computer refused the take order with, when it refused.
    refusal: Mutex<Option<ErrorCode>>,
    /// Whether the transfer came to a file that was put under its name.
    received: AtomicBool,
}

impl FarPut {
    pub(super) fn new(transfer: Arc<Transfer>) -> FarPut {
        FarPut {
            transfer,
            whole: Mutex::new(None),
            ended: Mutex::new(None),
            refusal: Mutex::new(None),
            received: AtomicBool::new(false),
        }
    }

    fn lock<T>(cell: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        cell.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The writer here ended whole with `total` bytes: that is recorded first, and then the
    /// stream is finished (finishing it is what ends the answer body, and the joined computer's
    /// end can be asked for right after). The one place where the two happen, in this order.
    fn end_whole(&self, sink: PieceSink, total: u64) {
        self.ended_whole(total);
        sink.finish();
    }

    /// The writer here ended whole with `total` bytes.
    pub(super) fn ended_whole(&self, total: u64) {
        *FarPut::lock(&self.whole) = Some(total);
    }

    /// Whether the file that holds `bytes` bytes is to be put under its name. Nothing here waits.
    fn put_it(&self, bytes: u64) -> bool {
        // The writer here ended whole, and said how much it sent.
        let Some(total) = *FarPut::lock(&self.whole) else {
            self.transfer.end(false);
            return false;
        };
        // What the joined computer holds is what was sent.
        if bytes != total {
            self.transfer.end(false);
            return false;
        }
        // The end is taken first: the clock, the watch and a dropped request find the
        // transfer ended and do nothing while the link and its maker are asked.
        let Some(taken) = self.transfer.take_end() else { return false };
        if !taken.transfer().wanted() {
            taken.conclude(End::Failed);
            return false;
        }
        *FarPut::lock(&self.ended) = Some(taken);
        true
    }

    /// The transfer came to `saved` (what the joined computer answered to the take
    /// order), or to nothing. The end that was taken for a yes is concluded with it;
    /// without one there is no file to tell of, whatever the computer says.
    pub(super) fn conclude(&self, saved: Option<Saved>) {
        let taken = FarPut::lock(&self.ended).take();
        match (taken, saved) {
            (Some(taken), Some(saved)) => {
                // Before the end is concluded: the request wakes when `over` is told and reads this
                // flag; set after it, a file that is received would be answered as a failed one (503).
                self.received.store(true, Ordering::SeqCst);
                let received =
                    Received { path: PathBuf::from(saved.path), name: saved.name, bytes: saved.bytes };
                taken.conclude(End::Received(received));
            }
            (Some(taken), None) => taken.conclude(End::Failed),
            (None, _) => self.transfer.end(false),
        }
    }

    /// What the request answers when the transfer came to nothing: the page of an
    /// address that opens nothing, counted, when the joined computer said that the
    /// session is not in sight there; a short plain answer, uncounted, otherwise.
    fn refused(&self, remote: &Remote, lang: Lang, now: DateTime<Utc>) -> Served {
        if *FarPut::lock(&self.refusal) == Some(ErrorCode::NotFound) {
            wrong(remote, lang, now)
        } else {
            said(503, NOT_SAVED)
        }
    }
}

/// The question the hub asks when the joined computer says that the body has
/// ended: see the module documentation.
pub(super) struct FarAsker(pub(super) Arc<FarPut>);

impl EndAsker for FarAsker {
    fn ended(&self, bytes: u64) -> tenawa_tools::BoxFuture<'_, bool> {
        Box::pin(std::future::ready(self.0.put_it(bytes)))
    }
}

/// The take order, and what it came to: runs until the joined computer has
/// answered it, or until the transfer has ended by itself (the clock, the watch,
/// the browser's request that went away, "drop it"), and then lets go of the
/// hub's handle. Not cancelled when the request is.
async fn drive(shared: Arc<FarPut>, upload: Arc<Upload>, session: String, landed: Landed, order: TakeOrder) {
    let mut over = shared.transfer.over.subscribe();
    let answer = tokio::select! {
        answer = upload.take(&session, &landed, &order.name, order.declared, order.age_s) => answer,
        // Whatever ended the transfer, the handle goes with this task: that cuts the stream.
        () = async { let _ = over.wait_for(|over| *over).await; } => return,
    };
    match answer {
        Ok(saved) => shared.conclude(Some(saved)),
        Err(refused) => {
            // Before the end is concluded: the request wakes when `over` is told and reads the
            // code in `refused`; set after it, a `not_found` would be answered as the uncounted 503.
            *FarPut::lock(&shared.refusal) = Some(refused.code);
            shared.conclude(None);
        }
    }
}

/// What the take order says besides the folder.
struct TakeOrder {
    /// The name the sender gave, as the header held it.
    name: String,
    declared: Option<u64>,
    age_s: u64,
}

/// `PUT` of an address: take the link and receive the file it is for. A link for
/// a folder of a joined computer is answered here; any other goes to [`receive`],
/// unchanged.
pub async fn put<B>(
    remote: &Arc<Remote>,
    settings: &Settings,
    ticket: Option<&str>,
    file_name: Option<&str>,
    body: B,
) -> Served
where
    B: Body<Data = Bytes> + Unpin,
{
    let far = ticket.and_then(|ticket| far_waiting(remote, ticket)).map(|(_, far)| far);
    match (ticket, far) {
        (Some(ticket), Some(far)) => receive_far(remote, settings, ticket, far, file_name, body).await,
        _ => receive(remote, settings, ticket, file_name, body).await,
    }
}

#[cfg(test)]
thread_local! {
    /// Something a test lets happen once in [`receive_far`], between the look at the link and
    /// its claim.
    pub(super) static BETWEEN_THE_LOOK_AND_THE_CLAIM: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// [`receive`] for a link for a folder of a joined computer. See the module
/// documentation: a place first; the declared length; the computer's state before
/// the claim; from the claim on, every failure ends the transfer.
async fn receive_far<B>(
    remote: &Arc<Remote>,
    settings: &Settings,
    ticket: &str,
    far: FarLanding,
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
    let form = secret::form_of(ticket);
    let Some(hub) = remote.files().hub() else { return wrong(remote, lang, now) };
    // Another computer under the name, none, or one known not to carry files: the link is not
    // claimed (a claimed link cannot be waiting again), and the answer is the page's.
    if !far.is_of_the_computer_there_now(hub) {
        return wrong(remote, lang, now);
    }
    if hub.can_carry_files(far.host()) != FileCarry::Yes {
        return wrong(remote, lang, now);
    }
    #[cfg(test)]
    if let Some(meanwhile) = BETWEEN_THE_LOOK_AND_THE_CLAIM.with(|hook| hook.borrow_mut().take()) {
        meanwhile();
    }
    // (Another request may have taken it since it was looked at.)
    let Some(found) = remote.files().claim(&form, now, Direction::Upload) else {
        return wrong(remote, lang, now);
    };
    let ending = Ending::of(remote, form, Direction::Upload);
    let pressing = Transfer::begin(slot, ending, still_admitted_question(remote, &found));
    let transfer = pressing.transfer().clone();
    let shared = Arc::new(FarPut::new(transfer.clone()));
    let upload = match hub.open_upload(far.host(), TRANSFER_TIME, Arc::new(FarAsker(shared.clone()))) {
        Ok(upload) => Arc::new(upload),
        Err(_) => {
            pressing.fail();
            return said(503, NOT_SAVED);
        }
    };
    let age_s = u64::try_from((remote.now() - found.made_at).num_seconds()).unwrap_or(0);
    let order = TakeOrder {
        name: file_name.unwrap_or_default().to_string(),
        declared: body.size_hint().exact(),
        age_s,
    };
    tokio::spawn(drive(shared.clone(), upload.clone(), found.session.clone(), far.landed(), order));

    // The take order runs meanwhile: the stream is waited for, and so is the end of the transfer
    // (the order is refused, the clock, the watch).
    let mut over = transfer.over.subscribe();
    let writer = tokio::select! {
        writer = upload.writer(stream_wait()) => writer.ok(),
        () = async { let _ = over.wait_for(|over| *over).await; } => None,
    };
    let Some(mut sink) = writer else {
        pressing.fail();
        return shared.refused(remote, lang, now);
    };
    let pumped = tokio::select! {
        pumped = pump(&mut body, &mut sink, &transfer) => pumped,
        // The transfer ended by itself (its time, the watch): nothing more is read.
        () = async { let _ = over.wait_for(|over| *over).await; } => return shared.refused(remote, lang, now),
    };
    match pumped {
        Ok(total) => shared.end_whole(sink, total),
        Err(refused) => return told_for(refused),
    }
    // The end is taken, and the transfer concluded, by what is not this request. This waits for it.
    let _ = over.wait_for(|over| *over).await;
    if shared.received.load(Ordering::SeqCst) {
        said(201, RECEIVED)
    } else {
        shared.refused(remote, lang, now)
    }
}
