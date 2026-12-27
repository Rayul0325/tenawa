//! What a link is for, and the memory of the links ([`FileLinks`]): which there are, where each is in its
//! life, and what is kept of an upload that is over. In memory only, and without a clock of its own.

use super::*;

#[cfg(test)]
thread_local! {
    /// Something a test lets happen once inside [`FileLinks::claim`], between
    /// its look at the link and its change of the link's state.
    pub(super) static BETWEEN_THE_LOOK_AND_THE_CHANGE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
/// Something a test lets happen once at the end of the transfer of a link
/// (by the form of its ticket), at the moment the registry is told how it
/// came out, before the record is changed: what the disk looks like then.
pub(super) static AT_THE_END_OF: std::sync::LazyLock<Mutex<std::collections::HashMap<String, TestHook>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

#[cfg(test)]
type TestHook = Box<dyn FnOnce() + Send>;

/// A file as it was when its link was made: where it is (the canonical
/// path), and what it was (device, inode, size and time of last change), so
/// that a file put in its place later is not sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub(super) path: PathBuf,
    pub(super) device: u64,
    pub(super) inode: u64,
    pub(super) size: u64,
    pub(super) changed_s: i64,
    pub(super) changed_ns: i64,
}

impl Source {
    #[cfg(unix)]
    pub(super) fn of(path: PathBuf, meta: &std::fs::Metadata) -> Source {
        Source {
            path,
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.len(),
            changed_s: meta.mtime(),
            changed_ns: meta.mtime_nsec(),
        }
    }

    /// Whether `meta` is of the file this was made from.
    #[cfg(unix)]
    fn is(&self, meta: &std::fs::Metadata) -> bool {
        meta.dev() == self.device
            && meta.ino() == self.inode
            && meta.len() == self.size
            && meta.mtime() == self.changed_s
            && meta.mtime_nsec() == self.changed_ns
    }

    /// The file's name, as a person is told it.
    pub fn name(&self) -> String {
        self.path.file_name().map_or_else(String::new, |name| name.to_string_lossy().into_owned())
    }

    /// The file's size in bytes, as it was when the link was made.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Open the file for a transfer. It is refused (`None`) unless it is
    /// still the file the link was made for: what is at the path must be a
    /// regular file (not a symbolic link: the canonical path made at the
    /// making holds none, so one that is there now was put there since; not a
    /// folder; not a pipe, which would be waited on for ever when opened),
    /// and what is opened must have the device, inode, size and time of last
    /// change it had.
    ///
    /// (The standard library cannot open without following a final
    /// symbolic link. A link put in the place of the file between the look
    /// and the open is caught by the comparison after the open: it leads to
    /// another file, or to the same one, which is then the file that was
    /// meant.)
    #[cfg(unix)]
    pub(super) fn open_same(&self) -> Option<std::fs::File> {
        if !std::fs::symlink_metadata(&self.path).ok()?.file_type().is_file() {
            return None;
        }
        let file = std::fs::File::open(&self.path).ok()?;
        self.is(&file.metadata().ok()?).then_some(file)
    }
}

impl Source {
    /// Windows: no link is made for a file of this computer yet (see
    /// [`resolve`]), so no file is ever opened for one.
    #[cfg(windows)]
    pub(super) fn open_same(&self) -> Option<std::fs::File> {
        None
    }
}

/// What a link is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkKind {
    /// One file is sent.
    Download(Source),
    /// One file is sent that is on another computer, a joined one. It holds
    /// no path of this computer's disk and nothing that a function of this
    /// computer's disk takes: only what that computer answered when the link
    /// was made ([`FarFile`]).
    Far(FarFile),
    /// One file is received into this folder: the canonical start folder of
    /// the session and `tenawa-received` (which need not be there yet).
    Upload { folder: PathBuf },
    /// One file is received into a folder on another computer, a joined one. It
    /// holds no path of this computer's disk and nothing that a function of this
    /// computer's disk takes: only what that computer answered when the link was
    /// made ([`FarLanding`]).
    FarUpload(FarLanding),
}

/// Which way a transfer goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// A file goes out (`POST`).
    Download,
    /// A file comes in (`PUT`).
    Upload,
}

impl Direction {
    /// The word the service log and the tool use for it.
    pub(super) fn word(self) -> &'static str {
        match self {
            Direction::Download => "download",
            Direction::Upload => "upload",
        }
    }
}

impl LinkKind {
    /// Which way a transfer of this link goes.
    pub fn direction(&self) -> Direction {
        match self {
            LinkKind::Download(_) | LinkKind::Far(_) => Direction::Download,
            LinkKind::Upload { .. } | LinkKind::FarUpload(_) => Direction::Upload,
        }
    }
}

/// What a file that was put in place came to: what `status` tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Received {
    /// The full path of the file.
    pub path: PathBuf,
    /// Its name: the time and the cleaned name.
    pub name: String,
    /// How many bytes it holds.
    pub bytes: u64,
}

/// How a transfer ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// The last byte of a download was handed over.
    Whole,
    /// The file of an upload was put in place.
    Received(Received),
    /// Cut, refused, too slow, or given out.
    Failed,
}

/// Where a link is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Nobody has pressed the button, or sent a file.
    Waiting,
    /// A request took it: the file is being sent or received (or was refused).
    Claimed,
    /// The last byte was handed to the connection, or the received file was
    /// put in place.
    Done,
    /// The transfer was cut, refused or too slow.
    Failed,
}

#[derive(Debug)]
pub(super) struct Link {
    /// The SHA-256 of the ticket.
    pub(super) form: String,
    pub(super) kind: LinkKind,
    /// The address of the session on this computer.
    session: String,
    /// The id of the connection that made it.
    pub(super) maker: String,
    /// What `status` is asked with: only an upload link has one.
    pub(super) request: Option<String>,
    ends_at: DateTime<Utc>,
    state: State,
    /// When its transfer ended, once it has.
    ended_at: Option<DateTime<Utc>>,
    /// What an upload that was received came to.
    received: Option<Received>,
}

impl Link {
    /// Whether it still counts as one of the links alive at `now`.
    fn alive(&self, now: DateTime<Utc>) -> bool {
        match self.state {
            State::Waiting => self.ends_at > now,
            State::Claimed => true,
            State::Done | State::Failed => false,
        }
    }

    /// What `status` tells of it at `now`.
    pub(super) fn status_at(&self, now: DateTime<Utc>) -> Status {
        let state = match self.state {
            State::Waiting if self.ends_at > now => "waiting",
            State::Waiting => "expired",
            State::Claimed => "receiving",
            State::Done => "received",
            State::Failed => "failed",
        };
        Status {
            state,
            session: self.session.clone(),
            made_at: self.made_at(),
            received: self.received.clone(),
        }
    }

    /// When it was made.
    fn made_at(&self) -> DateTime<Utc> {
        self.ends_at - TimeDelta::seconds(FILE_LINK_LIFE_S)
    }

    /// When it was over at `now`: its transfer ended, or its time passed
    /// unused. `None` while it waits in time or is being used.
    fn over_at(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self.state {
            State::Waiting => (self.ends_at <= now).then_some(self.ends_at),
            State::Claimed => None,
            State::Done | State::Failed => Some(self.ended_at.unwrap_or(self.ends_at)),
        }
    }

    /// Whether it is kept only for its result at `now`: an upload link that
    /// is over.
    fn is_result(&self, now: DateTime<Utc>) -> bool {
        matches!(self.kind, LinkKind::Upload { .. } | LinkKind::FarUpload(_)) && self.over_at(now).is_some()
    }

    /// Whether the memory still keeps it at `now`. A link being used is kept
    /// until its transfer ends. A download link is kept until its time is
    /// over. An upload link is kept [`RESULT_KEPT_S`] seconds after it is over.
    fn kept_at(&self, now: DateTime<Utc>) -> bool {
        match (&self.kind, self.state) {
            (_, State::Claimed) => true,
            (LinkKind::Download(_) | LinkKind::Far(_), _) => self.ends_at > now,
            (LinkKind::Upload { .. } | LinkKind::FarUpload(_), _) => {
                self.over_at(now).is_none_or(|over| over + TimeDelta::seconds(RESULT_KEPT_S) > now)
            }
        }
    }
}

/// The links alive are as many as may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Full {
    /// When the next one may be made, at the earliest.
    pub retry_after_s: u64,
}

/// What a request finds behind an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub kind: LinkKind,
    /// The address of the session on this computer.
    pub session: String,
    /// When the link was made.
    pub made_at: DateTime<Utc>,
    /// The id of the connection that made it.
    pub maker: String,
}

/// What `status` finds behind a `request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// `waiting`, `receiving`, `received`, `failed` or `expired`.
    pub state: &'static str,
    /// The address of the session on this computer.
    pub session: String,
    /// When the link was made.
    pub made_at: DateTime<Utc>,
    /// What came in, when something did.
    pub received: Option<Received>,
}

struct Shared {
    links: Mutex<Vec<Link>>,
    /// Where the entrance listens, once it does (what [`Remote`]
    /// knows; the settings alone cannot say).
    bound: Mutex<Option<SocketAddr>>,
    slots: Arc<Semaphore>,
    /// The hub of the joined computers, on the main computer: what the files
    /// of a session on a joined computer go through. Set once, when the
    /// service is put together.
    hub: std::sync::OnceLock<tenawa_link::Hub>,
}

/// The memory of the file links of one service. Cheap to clone.
#[derive(Clone)]
pub struct FileLinks {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for FileLinks {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("FileLinks").finish_non_exhaustive()
    }
}

impl Default for FileLinks {
    fn default() -> FileLinks {
        FileLinks::new()
    }
}

/// Forget the oldest of the records that are kept only for their result
/// while more than [`MAX_RESULTS`] are.
fn trim_results(links: &mut Vec<Link>, now: DateTime<Utc>) {
    let mut results: Vec<(DateTime<Utc>, usize)> = links
        .iter()
        .enumerate()
        .filter(|(_, link)| link.is_result(now))
        .filter_map(|(index, link)| link.over_at(now).map(|over| (over, index)))
        .collect();
    if results.len() <= MAX_RESULTS {
        return;
    }
    results.sort();
    let mut oldest: Vec<usize> =
        results[..results.len() - MAX_RESULTS].iter().map(|(_, index)| *index).collect();
    oldest.sort_unstable_by(|left, right| right.cmp(left));
    for index in oldest {
        links.remove(index);
    }
}

impl FileLinks {
    /// An empty memory that knows no entrance.
    pub fn new() -> FileLinks {
        FileLinks {
            shared: Arc::new(Shared {
                links: Mutex::new(Vec::new()),
                bound: Mutex::new(None),
                slots: Arc::new(Semaphore::new(MAX_TRANSFERS)),
                hub: std::sync::OnceLock::new(),
            }),
        }
    }

    pub(super) fn links(&self) -> std::sync::MutexGuard<'_, Vec<Link>> {
        self.shared.links.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Where the entrance listens: told by [`Remote`] whenever that
    /// changes.
    pub(crate) fn set_bound(&self, bound: Option<SocketAddr>) {
        *self.shared.bound.lock().unwrap_or_else(PoisonError::into_inner) = bound;
    }

    /// Where the entrance listens now; `None` while it does not.
    pub fn bound(&self) -> Option<SocketAddr> {
        *self.shared.bound.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Let the files of the sessions on joined computers go through `hub`
    /// (the main computer's, which is the only one that has one). Without
    /// it, a session on another computer gets no link.
    pub fn set_hub(&self, hub: tenawa_link::Hub) {
        let _ = self.shared.hub.set(hub);
    }

    /// The hub of the joined computers, when this computer has one.
    pub fn hub(&self) -> Option<&tenawa_link::Hub> {
        self.shared.hub.get()
    }

    /// Keep a new link, alive until [`FILE_LINK_LIFE_S`] seconds after
    /// `now`: returns when that is. `form` is the SHA-256 of its ticket,
    /// `maker` the id of the connection that asked, `session` the address of
    /// the session on this computer. `Err` when [`MAX_FILE_LINKS`] are alive.
    pub fn make(
        &self,
        form: String,
        maker: &str,
        session: &str,
        kind: LinkKind,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, Full> {
        self.push(form, None, maker, session, kind, now)
    }

    /// [`FileLinks::make`] for an upload link into `folder`, which `status`
    /// finds by `request`.
    pub fn make_upload(
        &self,
        form: String,
        request: String,
        maker: &str,
        session: &str,
        folder: PathBuf,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, Full> {
        self.push(form, Some(request), maker, session, LinkKind::Upload { folder }, now)
    }

    pub(super) fn push(
        &self,
        form: String,
        request: Option<String>,
        maker: &str,
        session: &str,
        kind: LinkKind,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, Full> {
        let mut links = self.links();
        let alive: Vec<&Link> = links.iter().filter(|link| link.alive(now)).collect();
        if alive.len() >= MAX_FILE_LINKS {
            let soonest = alive.iter().map(|link| link.ends_at).min().unwrap_or(now);
            let wait = soonest.signed_duration_since(now).num_seconds();
            return Err(Full { retry_after_s: u64::try_from(wait).unwrap_or(0).max(1) });
        }
        let ends_at = now + TimeDelta::seconds(FILE_LINK_LIFE_S);
        links.push(Link {
            form,
            kind,
            session: session.to_string(),
            maker: maker.to_string(),
            request,
            ends_at,
            state: State::Waiting,
            ended_at: None,
            received: None,
        });
        trim_results(&mut links, now);
        Ok(ends_at)
    }

    /// What `form` leads to while its link waits and has not run out: for a
    /// page. Nothing is used up.
    pub fn peek(&self, form: &str, now: DateTime<Utc>) -> Option<Found> {
        let links = self.links();
        let link = links.iter().find(|link| link.form == form)?;
        (link.state == State::Waiting && link.ends_at > now).then(|| found(link))
    }

    /// Take the link `form` for a transfer in `direction`, once: it must be
    /// of that direction, waiting, and not have run out. A link of the other
    /// direction is left as it is. The check and the change of state are one
    /// step under the lock, so that of two requests at the same moment one
    /// finds it waiting.
    pub fn claim(&self, form: &str, now: DateTime<Utc>, direction: Direction) -> Option<Found> {
        let mut links = self.links();
        let link = links.iter_mut().find(|link| link.form == form)?;
        if link.kind.direction() != direction {
            return None;
        }
        if link.state != State::Waiting || link.ends_at <= now {
            return None;
        }
        #[cfg(test)]
        if let Some(meanwhile) = BETWEEN_THE_LOOK_AND_THE_CHANGE.with(|hook| hook.borrow_mut().take()) {
            meanwhile();
        }
        link.state = State::Claimed;
        Some(found(link))
    }

    /// The transfer of a claimed link is over at `now`: it came to `end`. A
    /// link that is not claimed is left as it is.
    pub fn finish(&self, form: &str, end: End, now: DateTime<Utc>) {
        #[cfg(test)]
        if let Some(hook) = AT_THE_END_OF.lock().unwrap_or_else(PoisonError::into_inner).remove(form) {
            hook();
        }
        let mut links = self.links();
        if let Some(link) = links.iter_mut().find(|link| link.form == form && link.state == State::Claimed) {
            link.ended_at = Some(now);
            match end {
                End::Whole => link.state = State::Done,
                End::Received(received) => {
                    link.state = State::Done;
                    link.received = Some(received);
                }
                End::Failed => link.state = State::Failed,
            }
        }
        trim_results(&mut links, now);
    }

    /// What became of the upload `request` that the connection `maker`
    /// made; `None` when there is no such upload, or another connection made
    /// it.
    pub fn status(&self, request: &str, maker: &str, now: DateTime<Utc>) -> Option<Status> {
        let links = self.links();
        let link =
            links.iter().find(|link| link.request.as_deref() == Some(request) && link.maker == maker)?;
        Some(link.status_at(now))
    }

    /// The connection `id` is revoked or removed: what it made is no longer
    /// served, and what became of its uploads is no longer told.
    pub fn connection_gone(&self, id: &str) {
        self.links().retain(|link| link.maker != id);
    }

    /// Whether a link of this form is still kept: it is not once the
    /// connection that made it is revoked or removed, or the sweep forgot it.
    pub fn holds(&self, form: &str) -> bool {
        self.links().iter().any(|link| link.form == form)
    }

    /// Forget what is over at `now`: a download link whose time is over, an
    /// upload link whose result has been kept [`RESULT_KEPT_S`] seconds, and
    /// the oldest results beyond [`MAX_RESULTS`]. A link that is being used
    /// stays until its transfer ends.
    pub fn sweep(&self, now: DateTime<Utc>) {
        let mut links = self.links();
        links.retain(|link| link.kept_at(now));
        trim_results(&mut links, now);
    }

    /// A place for one more transfer, if there is one. It is given back when
    /// the permit is dropped.
    pub fn slot(&self) -> Option<OwnedSemaphorePermit> {
        self.shared.slots.clone().try_acquire_owned().ok()
    }

    /// The state of the link of this ticket, for the tests.
    #[cfg(test)]
    pub(crate) fn state_of(&self, ticket: &str) -> Option<State> {
        let form = secret::form_of(ticket);
        self.links().iter().find(|link| link.form == form).map(|link| link.state)
    }

    /// The state of the link of this form, for the tests.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn state_of_form(&self, form: &str) -> Option<State> {
        self.links().iter().find(|link| link.form == form).map(|link| link.state)
    }

    /// How many links are kept, for the tests.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn kept(&self) -> usize {
        self.links().len()
    }

    /// How many links count as alive at `now`, for the tests.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn alive(&self, now: DateTime<Utc>) -> usize {
        self.links().iter().filter(|link| link.alive(now)).count()
    }
}

fn found(link: &Link) -> Found {
    Found {
        kind: link.kind.clone(),
        session: link.session.clone(),
        made_at: link.made_at(),
        maker: link.maker.clone(),
    }
}
