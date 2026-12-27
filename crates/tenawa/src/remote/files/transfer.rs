//! One transfer, from the claim of its link to its one end, and the body of an answer that is a file.

use super::*;

/// How many bytes of a file are read for one piece of the answer.
pub(super) const CHUNK: usize = 64 * 1024;

/// What is done when a transfer ends: the link is marked, and one line goes
/// to the service's log with the direction and the number of bytes: no
/// ticket, no address, no name.
pub(super) struct Ending {
    links: FileLinks,
    form: String,
    log: crate::upkeep::Log,
    direction: Direction,
    /// The service's clock: when the transfer ended.
    now: Box<dyn Fn() -> DateTime<Utc> + Send + Sync>,
}

impl Ending {
    /// The end of the transfer of the link `form`, in `direction`.
    pub(super) fn of(remote: &Arc<Remote>, form: String, direction: Direction) -> Ending {
        let clock = remote.clone();
        Ending {
            links: remote.files().clone(),
            form,
            log: remote.log(),
            direction,
            now: Box::new(move || clock.now()),
        }
    }

    fn end(self, moved: u64, end: End) {
        self.links.finish(&self.form, end, (self.now)());
        self.log.line(&format!("file transfer ended: {}, {moved} bytes", self.direction.word()));
    }
}

/// What a transfer holds until it ends.
struct Open {
    ending: Ending,
    /// The transfer place: free at the end.
    slot: OwnedSemaphorePermit,
    /// Whoever reads the body, to be woken when the transfer ends.
    waker: Option<Waker>,
}

/// One transfer, from the claim of its link to its end: shared by the
/// request that pressed ([`Pressing`]), the body of the answer, and a task of
/// its own that keeps the clock and the watch. See the module documentation.
pub(super) struct Transfer {
    /// Whether the link of this transfer is still kept (a lookup under the
    /// lock of the memory): looked at before every piece, and by the watch.
    kept: Box<dyn Fn() -> bool + Send + Sync>,
    /// Whether the session is in sight and the connection that made the link
    /// still admitted (reads files: the hide marks, the settings and the
    /// connections): asked by the watch on its interval and, for an upload,
    /// by the last step right before the file is given its name.
    in_sight: Box<dyn Fn() -> bool + Send + Sync>,
    /// `None` once the transfer has ended.
    open: Mutex<Option<Open>>,
    /// The bytes handed over (or written) so far.
    pub(super) sent: AtomicU64,
    /// Becomes true at the end, to stop the task of the transfer's own.
    pub(super) over: watch::Sender<bool>,
}

impl Transfer {
    /// A transfer begins with the claim of its link: it holds `slot` and
    /// does `ending` at its end. A task of its own is started that ends it,
    /// as failed, [`TRANSFER_TIME`] from now (whether or not anybody reads
    /// the body, or sends one), and as soon as its link is no longer kept or
    /// `in_sight` says no, both asked every [`WATCH_EVERY`]. (Whether the link
    /// is kept is also looked at before every piece of a download; what
    /// `in_sight` asks reads files: the hide marks, the settings and the
    /// connections. It is asked on the interval only.) The task ends with the
    /// transfer.
    pub(super) fn begin(
        slot: OwnedSemaphorePermit,
        ending: Ending,
        in_sight: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Pressing {
        let (links, form) = (ending.links.clone(), ending.form.clone());
        let transfer = Arc::new(Transfer {
            kept: Box::new(move || links.holds(&form)),
            in_sight: Box::new(in_sight),
            open: Mutex::new(Some(Open { ending, slot, waker: None })),
            sent: AtomicU64::new(0),
            over: watch::Sender::new(false),
        });
        let deadline = tokio::time::Instant::now() + TRANSFER_TIME;
        tokio::spawn(keep(transfer.clone(), deadline));
        Pressing { transfer, armed: true }
    }

    /// End the transfer, once: the first call does what the end does, the
    /// later ones nothing.
    pub(super) fn end(&self, whole: bool) {
        self.end_with(if whole { End::Whole } else { End::Failed });
    }

    /// [`Transfer::end`] with the way it came out.
    fn end_with(&self, end: End) {
        let open = self.open.lock().unwrap_or_else(PoisonError::into_inner).take();
        let Some(open) = open else { return };
        self.conclude(open, end);
    }

    /// Whether the transfer is still wanted: its link is still kept, its
    /// session is in sight and the connection that made the link is still
    /// admitted. What the watch asks every [`WATCH_EVERY`], and what the last
    /// step of an upload asks right before the file is given its name.
    pub(super) fn wanted(&self) -> bool {
        (self.kept)() && (self.in_sight)()
    }

    /// Take the end out of the transfer: what a transfer holds until it
    /// ends (the place, what the end does), or `None` when something has
    /// ended it already. From then on the clock, the watch and the drop of
    /// the request's hold find it ended and do nothing; whoever took it ends
    /// the transfer with [`Taken::conclude`], and a [`Taken`] that is dropped
    /// without that ends it as failed. Nothing is done to the disk here, and
    /// the lock is let go before this returns.
    pub(super) fn take_end(self: &Arc<Self>) -> Option<Taken> {
        let open = self.open.lock().unwrap_or_else(PoisonError::into_inner).take()?;
        Some(Taken { transfer: self.clone(), open: Some(open) })
    }

    /// What the end does, for the one who took the transfer's `open` part.
    fn conclude(&self, open: Open, end: End) {
        let Open { ending, slot, waker } = open;
        ending.end(self.sent.load(Ordering::SeqCst), end);
        drop(slot);
        self.over.send_replace(true);
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// Whether the transfer is still under way; if it is, `waker` is woken
    /// when it ends.
    pub(super) fn under_way(&self, waker: &Waker) -> bool {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(open) = open.as_mut() else { return false };
        match &mut open.waker {
            Some(known) if known.will_wake(waker) => {}
            slot => *slot = Some(waker.clone()),
        }
        true
    }
}

/// The end of a transfer, taken out of it ([`Transfer::take_end`]). Whoever
/// holds it ends the transfer with [`Taken::conclude`]; if it is dropped
/// without that (the closure that holds it is dropped unrun, or unwinds), the
/// transfer ends as failed: no path leaves the link claimed or its place
/// taken.
pub(super) struct Taken {
    transfer: Arc<Transfer>,
    open: Option<Open>,
}

impl Taken {
    /// The transfer this end is of.
    pub(super) fn transfer(&self) -> &Transfer {
        &self.transfer
    }

    /// End the transfer the way it came out.
    pub(super) fn conclude(mut self, end: End) {
        if let Some(open) = self.open.take() {
            self.transfer.conclude(open, end);
        }
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        if let Some(open) = self.open.take() {
            self.transfer.conclude(open, End::Failed);
        }
    }
}

/// The task of a transfer's own: it ends the transfer, as failed, at
/// `deadline`, and when it is no longer wanted ([`Transfer::wanted`]); and it
/// ends itself with the transfer.
async fn keep(transfer: Arc<Transfer>, deadline: tokio::time::Instant) {
    let mut over = transfer.over.subscribe();
    loop {
        tokio::select! {
            () = async { let _ = over.wait_for(|over| *over).await; } => return,
            () = tokio::time::sleep_until(deadline) => {
                transfer.end(false);
                return;
            }
            () = tokio::time::sleep(WATCH_EVERY) => {
                if !transfer.wanted() {
                    transfer.end(false);
                    return;
                }
            }
        }
    }
}

/// The hold of the request that pressed, until a body exists: a refusal
/// ends the transfer as failed ([`Pressing::fail`]), and the body takes over
/// the transfer ([`Pressing::body`]). A request that is dropped while it
/// waits (hyper drops the request of a client that went away) is neither:
/// then this ends the transfer as failed when it is dropped. No path leaves
/// a link claimed. (The request of an upload keeps this to its return: what
/// it has not ended itself, dropping it ends as failed.)
pub(super) struct Pressing {
    transfer: Arc<Transfer>,
    /// Whether dropping it ends the transfer.
    armed: bool,
}

impl Pressing {
    /// The request is refused: the transfer has failed.
    pub(super) fn fail(mut self) {
        self.armed = false;
        self.transfer.end(false);
    }

    /// A body exists: it holds the transfer from here on.
    pub(super) fn body(mut self) -> Arc<Transfer> {
        self.armed = false;
        self.transfer.clone()
    }

    /// The transfer, which this holds until it is dropped.
    pub(super) fn transfer(&self) -> &Arc<Transfer> {
        &self.transfer
    }
}

impl Drop for Pressing {
    fn drop(&mut self) {
        if self.armed {
            self.transfer.end(false);
        }
    }
}

/// The body of an answer that is a file: read from the file piece by
/// piece as the connection takes it.
///
/// It sends exactly the size the link was made for. It looks at the
/// transfer before every piece, and ends early (so that the connection,
/// which promised that many bytes, is cut, and the person sees an incomplete
/// download) when the transfer has ended for any reason, when the file gives
/// out, or when it cannot be read; and when it is dropped before its end,
/// which is what a client that went away does. The time limit and the watch
/// are the transfer's own: they do not wait for the body to be read.
pub struct FileBody<R = tokio::fs::File> {
    file: R,
    left: u64,
    pub(super) transfer: Arc<Transfer>,
}

impl FileBody {
    pub(super) fn new(file: std::fs::File, size: u64, transfer: Arc<Transfer>) -> FileBody {
        FileBody::over(tokio::fs::File::from_std(file), size, transfer)
    }
}

impl<R> FileBody<R> {
    /// A body that reads `size` bytes from `reader`.
    pub(super) fn over(reader: R, size: u64, transfer: Arc<Transfer>) -> FileBody<R> {
        FileBody { file: reader, left: size, transfer }
    }
}

impl<R> Drop for FileBody<R> {
    fn drop(&mut self) {
        // Dropped before its end: what a client that went away does.
        self.transfer.end(false);
    }
}

impl<R: AsyncRead + Unpin> Body for FileBody<R> {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let this = &mut *self;
        let transfer = &this.transfer;
        if !transfer.under_way(cx.waker()) {
            return Poll::Ready(None);
        }
        if !(transfer.kept)() {
            // Its connection is revoked or removed: nothing more is handed over.
            transfer.end(false);
            return Poll::Ready(None);
        }
        if this.left == 0 {
            transfer.end(true);
            return Poll::Ready(None);
        }
        let want = usize::try_from(this.left).map_or(CHUNK, |left| left.min(CHUNK));
        let mut buffer = vec![0u8; want];
        let mut read = ReadBuf::new(&mut buffer);
        match Pin::new(&mut this.file).poll_read(cx, &mut read) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(())) => {
                let got = read.filled().len();
                if got == 0 {
                    // The file is shorter than it was.
                    transfer.end(false);
                    return Poll::Ready(None);
                }
                buffer.truncate(got);
                this.left -= got as u64;
                transfer.sent.fetch_add(got as u64, Ordering::SeqCst);
                if this.left == 0 {
                    // The last piece is on its way: nothing is left to send.
                    transfer.end(true);
                }
                Poll::Ready(Some(Ok(Frame::data(Bytes::from(buffer)))))
            }
            Poll::Ready(Err(_)) => {
                transfer.end(false);
                Poll::Ready(None)
            }
        }
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left)
    }
}
