//! The far path of file links: a file of a session that lives on a joined
//! computer, downloaded through the main computer.
//!
//! It is added **beside** the path of this computer's own sessions and shares
//! no function that takes a path of this computer's disk with it. A link for a
//! far file ([`FarFile`], [`LinkKind::Far`]) holds the name of the computer,
//! what that computer answered when it was asked to look at the file (its name,
//! its size and a mark that only that computer reads, kept as it came) and
//! nothing else: no path, nothing that [`resolve`], [`landing`] or
//! [`Source::open_same`] take. The type makes it impossible to hand a far
//! answer to a function of this computer's disk.
//!
//! # The making
//!
//! `file_link` with `download` and the id of a session of a joined computer
//! ([`FileLink::far_download`]) asks the hub whether that computer can carry
//! files; if it can, the hub asks it to look at the file (the joined computer
//! judges the session by its own search, and the file by its own
//! [`resolve`]); an answer above [`MAX_FILE_BYTES`] is refused here, because
//! this computer does not trust the size check of another computer. The link
//! is then kept in the one memory by the one counting.
//!
//! # The page and the button
//!
//! The page ([`page`]) asks the computer whether the session is hidden, and
//! uses nothing up. The button ([`press`]) takes a place for a transfer first,
//! as for a near link, and then looks at the link without taking it: when the
//! computer is known to be out of reach, not heard from yet, or without the
//! word, **the link is not claimed** and the answer is the page of an address
//! that opens nothing (a link that is claimed can never be waiting again). From
//! the claim on, any failure ends the transfer as failed, so that the link is
//! over and never left claimed, and the place is free.
//!
//! The hub's handle of the transfer ([`tenawa_link::Download`]) is let go of at
//! the moment the transfer ends, for whatever reason, and not when the
//! browser's connection lets go of the body: a connection that is revoked or a
//! link that is forgotten cuts the stream from the joined computer within the
//! watch interval even if the browser reads nothing. Whether the session is
//! hidden is watched by the joined computer's own run every two seconds; what
//! this computer's transfer watches is what it can know: that its link is still
//! kept and that the connection that made it is still admitted.
//!
//! Nothing of a ticket leaves this module: the hub is given the computer, the
//! session, what the computer answered to the look, the age of the link and the
//! size, and nothing else.

use super::*;
use std::time::Duration;
use tenawa_link::wire::{Looked, WireCaller};
use tenawa_link::{FileCarry, Pieces};

/// The sentence of a far session when this computer has no hub (it cannot be
/// the main computer): what was always answered.
const NOT_YET: &str = "Files of a session on another computer are not available yet.";

/// A file of a session on a joined computer, as that computer answered when it
/// was asked to look at it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FarFile {
    host: String,
    /// The id of the `member` connection that had the name `host` before the
    /// computer was asked to look: the joined computer this link is of. A name
    /// is not a computer: another one may join under it later. It is kept with the
    /// link and compared with the connection that has the name at each use; no
    /// order carries it.
    connection: String,
    name: String,
    size: u64,
    /// What only the joined computer reads: kept as it came, handed back with
    /// the order to send.
    mark: serde_json::Value,
}

impl FarFile {
    /// The file `looked` that the computer `host`, the joined connection
    /// `connection`, answered.
    pub(super) fn new(host: &str, connection: &str, looked: Looked) -> FarFile {
        FarFile {
            host: host.to_string(),
            connection: connection.to_string(),
            name: looked.name,
            size: looked.size,
            mark: looked.mark,
        }
    }

    /// The id of the joined connection the link was made for.
    #[cfg(test)]
    #[cfg(unix)]
    pub(super) fn connection(&self) -> &str {
        &self.connection
    }

    /// Whether the joined connection that has the name now is the one this link
    /// was made for. Not another computer under the same name, and not none.
    fn is_of_the_computer_there_now(&self, hub: &tenawa_link::Hub) -> bool {
        hub.member_connection(&self.host).as_deref() == Some(self.connection.as_str())
    }

    /// The name of the computer the file is on.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The file's name, as the computer told it.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The file's size in bytes, as the computer told it when the link was made.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// What the computer answered to the look, to hand back to it.
    pub(super) fn looked(&self) -> Looked {
        Looked { name: self.name.clone(), size: self.size, mark: self.mark.clone() }
    }
}

/// A file of a joined computer on its way out.
pub struct FarDownload {
    pub name: String,
    pub size: u64,
    pub body: FileBody<Pieces>,
}

impl FileLink {
    /// `download` for the session `found`, which lives on another computer:
    /// the part of the tool after the session is known. The refusals, in this
    /// order: this computer has no hub; the computer is out of reach or not
    /// heard from yet (`host_unavailable`: nothing was sent); it does not say
    /// that it can carry files (`unsupported`: nothing was sent); what the
    /// computer says to the look, as it came; a file above [`MAX_FILE_BYTES`].
    pub(super) async fn far_download(
        &self,
        call: &Call,
        maker: &str,
        path: &str,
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
        // Which joined computer the name stands for, before it is asked anything: a
        // look answered by the computer that was replaced meanwhile is of that one.
        let Some(connection) = hub.member_connection(host) else {
            return Err(ToolError::new(
                ErrorCode::HostUnavailable,
                format!("The computer \"{host}\" is out of reach; nothing was sent to it."),
            ));
        };
        let leaving = WireCaller::leaving(call.host(), call.caller());
        let looked = hub.file_look(host, leaving, session, path).await?;
        // The size check of another computer is not trusted.
        if looked.size > MAX_FILE_BYTES {
            return Err(invalid(format!("That file is larger than {} MiB.", MAX_FILE_BYTES / (1024 * 1024))));
        }

        let ticket = secret::new_file_ticket().map_err(|error| {
            ToolError::new(ErrorCode::Internal, format!("tenawa could not make an address: {error}."))
        })?;
        let (name, bytes) = (looked.name.clone(), looked.size);
        let far = FarFile::new(host, &connection, looked);
        let ends_at = self
            .links
            .make(secret::form_of(&ticket), maker, session, LinkKind::Far(far), call.now())
            .map_err(too_many_links)?;
        let url = format!("{}?ticket={ticket}", addresses.endpoint(FILE_PATH));
        Ok(json!({"url": url, "name": name, "bytes": bytes, "expires_at": rfc3339(ends_at)}))
    }
}

/// The link behind `ticket` when it is waiting and a link for a file of a
/// joined computer.
fn far_waiting(remote: &Remote, ticket: &str) -> Option<(Found, FarFile)> {
    let found = remote.files().peek(&secret::form_of(ticket), remote.now())?;
    let LinkKind::Far(far) = &found.kind else { return None };
    let far = far.clone();
    Some((found, far))
}

/// `GET` of an address: the page of a waiting link. A link for a file of a
/// joined computer is answered here, by asking that computer; any other link
/// goes to [`look`], as it always did.
pub async fn page(
    remote: &Remote,
    settings: &Settings,
    addresses: &Addresses,
    ticket: Option<&str>,
) -> Served {
    let Some((found, far)) = ticket.and_then(|ticket| far_waiting(remote, ticket)) else {
        return look(remote, settings, addresses, ticket);
    };
    let (lang, now) = (Lang::of(settings), remote.now());
    // (`far_waiting` has found it: there is a ticket.)
    let ticket = ticket.unwrap_or_default();
    // The computer must be one that carries files, and must say that the
    // session is not hidden and did not end hidden since the link was made:
    // no answer is a hidden session.
    let Some(hub) = remote.files().hub() else { return wrong(remote, lang, now) };
    // The computer that has the name now must be the one the link was made for:
    // nothing is asked of another.
    if !far.is_of_the_computer_there_now(hub) {
        return wrong(remote, lang, now);
    }
    if hub.can_carry_files(far.host()) != FileCarry::Yes {
        return wrong(remote, lang, now);
    }
    let Some(marks) = hub.hidden_of(far.host()).await else { return wrong(remote, lang, now) };
    let mut hidden = tenawa_tools::HiddenSessions::new();
    hidden.add_now(far.host(), marks);
    let host = Some(far.host());
    if hidden.hides(host, &found.session) || hidden.ended_hidden(host, &found.session, found.made_at) {
        return wrong(remote, lang, now);
    }
    let action = format!("{}?ticket={ticket}", addresses.endpoint(FILE_PATH));
    Served::Page { status: 200, html: page::download(lang, far.name(), far.size(), &action) }
}

/// What a transfer of a far link asks while it is under way, besides whether
/// its link is still kept: whether the connection that made the link is still
/// admitted (`server::still_admitted`, the one definition). Whether the session
/// is hidden is not asked here: that is a mark of the joined computer, and its
/// own run watches it.
fn still_admitted_question(remote: &Arc<Remote>, found: &Found) -> impl Fn() -> bool + Send + 'static {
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

/// `POST` of an address: take the link and send its file. A link for a file of
/// a joined computer is answered here; any other goes to [`take`], as it always
/// did.
pub async fn press(remote: &Arc<Remote>, settings: &Settings, ticket: Option<&str>) -> Served {
    match ticket {
        Some(ticket) if far_waiting(remote, ticket).is_some() => take_far(remote, settings, ticket).await,
        _ => take(remote, settings, ticket).await,
    }
}

/// [`take`] for a link for a file of a joined computer. See the module
/// documentation: a place first; the computer's state before the claim; from
/// the claim on, every failure ends the transfer.
async fn take_far(remote: &Arc<Remote>, settings: &Settings, ticket: &str) -> Served {
    let lang = Lang::of(settings);
    let now = remote.now();
    // A place for the transfer first: when none is free the link stays
    // waiting, and its holder can press the button again.
    let Some(slot) = remote.files().slot() else { return Served::Busy };
    let form = secret::form_of(ticket);
    let Some((_, far)) = far_waiting(remote, ticket) else { return wrong(remote, lang, now) };
    let Some(hub) = remote.files().hub() else { return wrong(remote, lang, now) };
    // Known out of reach, not heard from, or without the word: the link is not
    // claimed (it could never be waiting again), and the answer is the page's.
    if !far.is_of_the_computer_there_now(hub) {
        return wrong(remote, lang, now);
    }
    if hub.can_carry_files(far.host()) != FileCarry::Yes {
        return wrong(remote, lang, now);
    }
    let Some(found) = remote.files().claim(&form, now, Direction::Download) else {
        return wrong(remote, lang, now);
    };
    let ending = Ending::of(remote, form, Direction::Download);
    let pressing = Transfer::begin(slot, ending, still_admitted_question(remote, &found));
    let LinkKind::Far(far) = found.kind else {
        // Not reached: the link was looked at above.
        pressing.fail();
        return gone(lang);
    };
    let download = match hub.open_download(far.host(), far.size(), TRANSFER_TIME) {
        Ok(download) => download,
        Err(_) => {
            pressing.fail();
            return gone(lang);
        }
    };
    let age_s = u64::try_from((remote.now() - found.made_at).num_seconds()).unwrap_or(0);
    if let Err(refused) = download.send(&found.session, &far.looked(), age_s).await {
        pressing.fail();
        // The session is out of sight there: the address opens nothing, and is
        // counted like one that does not. Whatever else went wrong is not told.
        return if refused.code == ErrorCode::NotFound { wrong(remote, lang, now) } else { gone(lang) };
    }
    let reader = match download.reader(stream_wait()).await {
        Ok(reader) => reader,
        Err(_) => {
            pressing.fail();
            return gone(lang);
        }
    };
    let transfer = pressing.body();
    release_with(&transfer, download);
    let body = FileBody::over(reader, far.size(), transfer);
    Served::FarFile(Box::new(FarDownload { name: cleaned_download_name(far.name()), size: far.size(), body }))
}

/// Let go of the hub's handle of a transfer at the moment the transfer ends,
/// whatever ends it (the last piece, a body that was dropped, the clock, the
/// watch): dropping the handle removes the transfer from the hub and cuts its
/// stream. Not when the connection of the browser lets go of the body.
fn release_with(transfer: &Arc<Transfer>, download: tenawa_link::Download) {
    let mut over = transfer.over.subscribe();
    tokio::spawn(async move {
        let _ = over.wait_for(|over| *over).await;
        drop(download);
    });
}
