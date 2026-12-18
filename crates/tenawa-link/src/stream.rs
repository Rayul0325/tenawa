//! The two halves of the stream of one transfer: pieces of bytes that go in
//! order from one side to the other.
//!
//! A file crosses the line as one stream per transfer, and this is what the
//! stream is made of on either side of it. The halves know nothing of HTTP
//! ([`crate::https`] is the only place that does) and nothing of what a file
//! is: they are bytes in order, bounded in how many are in flight, in how
//! many may be sent, and cut when the main computer's table of transfers lets
//! go of the transfer ([`crate::hub`]).
//!
//! - [`PieceSink`] is the half that puts pieces in. It is an
//!   [`AsyncWrite`], so that anything that writes a file can write a stream
//!   (`pump` of the file module), and it has [`PieceSink::send`] for a caller
//!   that already holds the pieces.
//! - [`Pieces`] is the half that takes them out. It is an [`AsyncRead`] (what
//!   `FileBody::over` reads), a [`Body`] (the body of a request or of an
//!   answer) and has [`Pieces::next`].
//!
//! A stream that ends is the end of the pieces ([`Pieces::next`] is `None`).
//! A stream that breaks is told to whoever reads it, always: as an error piece
//! when there was room for one, and otherwise by a mark that both halves share
//! and the reading half gives as an error once, after the pieces that are still in
//! the stream and before its end ([`PieceSink::fail`]). Whoever needs to know whether a
//! stream that ended is whole counts the bytes: the stream does not know what
//! was meant to come.

use bytes::Bytes;
use futures_util::task::AtomicWaker;
use http_body::{Body, Frame};
use std::future::{Future, poll_fn};
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc;

/// How many pieces may wait between the two halves: the one that writes waits
/// when this many are not yet read.
pub const PIECES_IN_FLIGHT: usize = 8;
/// The most bytes one write of [`AsyncWrite`] makes one piece of.
const PIECE_BYTES: usize = 64 * 1024;

type Piece = io::Result<Bytes>;
/// What a break left behind for the reading half: the kind and the words of its error.
type Mark = Arc<Mutex<Option<(io::ErrorKind, String)>>>;
type Reserving =
    Pin<Box<dyn Future<Output = Result<mpsc::OwnedPermit<Piece>, mpsc::error::SendError<()>>> + Send>>;

/// Why a piece could not be put into a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    /// More bytes than the stream may hold.
    #[error("more bytes than the stream may hold")]
    TooMuch,
    /// Nobody reads the stream any more.
    #[error("nobody reads the stream any more")]
    Gone,
    /// The main computer let go of the transfer the stream belongs to.
    #[error("the transfer was cut")]
    Cut,
}

impl From<SendError> for io::Error {
    fn from(error: SendError) -> io::Error {
        let kind = match error {
            SendError::TooMuch => io::ErrorKind::InvalidData,
            SendError::Gone => io::ErrorKind::BrokenPipe,
            SendError::Cut => io::ErrorKind::ConnectionAborted,
        };
        io::Error::new(kind, error)
    }
}

/// Whether the transfer that a stream half belongs to was let go of. Set once
/// ([`Cut::cut`]), and wakes whoever waits on a half of that stream.
#[derive(Debug)]
pub(crate) struct Cut {
    cut: AtomicBool,
    waker: AtomicWaker,
}

impl Cut {
    pub(crate) fn new() -> Arc<Cut> {
        Arc::new(Cut { cut: AtomicBool::new(false), waker: AtomicWaker::new() })
    }

    pub(crate) fn cut(&self) {
        self.cut.store(true, Ordering::SeqCst);
        self.waker.wake();
    }

    fn poll_cut(&self, cx: &mut Context<'_>) -> Poll<()> {
        self.waker.register(cx.waker());
        if self.cut.load(Ordering::SeqCst) { Poll::Ready(()) } else { Poll::Pending }
    }

    async fn cut_when_it_is(&self) {
        poll_fn(|cx| self.poll_cut(cx)).await;
    }
}

/// The half of a stream that puts pieces in. See the module documentation.
pub struct PieceSink {
    tx: mpsc::Sender<Piece>,
    /// How many bytes were put in.
    sent: u64,
    /// How many may be put in at most.
    limit: u64,
    cut: Option<Arc<Cut>>,
    /// The place that a write of [`AsyncWrite`] is reserving.
    reserving: Option<Reserving>,
    /// Where a break is left for the reading half.
    mark: Mark,
}

impl std::fmt::Debug for PieceSink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("PieceSink").field("sent", &self.sent).field("limit", &self.limit).finish()
    }
}

/// The half of a stream that takes pieces out. See the module documentation.
pub struct Pieces {
    rx: mpsc::Receiver<Piece>,
    /// What is left of the piece that [`AsyncRead`] was in the middle of.
    held: Bytes,
    cut: Option<Arc<Cut>>,
    /// An error piece was handed out, or the transfer was cut: nothing follows.
    over: bool,
    /// Where a break is left by the writing half.
    mark: Mark,
}

impl std::fmt::Debug for Pieces {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Pieces").finish_non_exhaustive()
    }
}

/// A stream: its two halves, bounded in how many pieces are in flight and
/// otherwise free.
pub fn pieces() -> (PieceSink, Pieces) {
    let (tx, rx) = mpsc::channel(PIECES_IN_FLIGHT);
    let mark: Mark = Arc::new(Mutex::new(None));
    (
        PieceSink { tx, sent: 0, limit: u64::MAX, cut: None, reserving: None, mark: mark.clone() },
        Pieces { rx, held: Bytes::new(), cut: None, over: false, mark },
    )
}

impl PieceSink {
    /// This half may put in `limit` bytes at most, and is cut with `cut`.
    pub(crate) fn bounded(mut self, limit: u64, cut: Arc<Cut>) -> PieceSink {
        self.limit = limit;
        self.cut = Some(cut);
        self
    }

    /// How many bytes were put in so far.
    pub fn sent(&self) -> u64 {
        self.sent
    }

    /// Put one piece in, waiting while too many are not yet read.
    pub async fn send(&mut self, piece: Bytes) -> Result<(), SendError> {
        let len = piece.len() as u64;
        if self.sent.saturating_add(len) > self.limit {
            return Err(SendError::TooMuch);
        }
        let reserved = self.tx.reserve();
        let permit = match &self.cut {
            Some(cut) => tokio::select! {
                biased;
                () = cut.cut_when_it_is() => return Err(SendError::Cut),
                permit = reserved => permit,
            },
            None => reserved.await,
        };
        permit.map_err(|_| SendError::Gone)?.send(Ok(piece));
        self.sent += len;
        Ok(())
    }

    /// The stream broke: whoever reads it is told, always, and nobody waits. A mark with the kind and the
    /// words of `error` is left for the reading half before this half is let go; the reader reads the pieces
    /// that are still in the stream first and then gets the error, once, where the stream would have
    /// ended. (An error piece is also put in when there is room for one: the reader sees it at once.)
    pub fn fail(self, error: io::Error) {
        *self.mark.lock().unwrap_or_else(PoisonError::into_inner) = Some((error.kind(), error.to_string()));
        let _ = self.tx.try_send(Err(error));
    }

    /// The stream ends here, whole as far as this half knows: the reading
    /// half sees its end.
    pub fn finish(self) {}
}

impl AsyncWrite for PieceSink {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        if let Some(cut) = &this.cut
            && cut.poll_cut(cx).is_ready()
        {
            return Poll::Ready(Err(SendError::Cut.into()));
        }
        let take = buf.len().min(PIECE_BYTES);
        if this.sent.saturating_add(take as u64) > this.limit {
            return Poll::Ready(Err(SendError::TooMuch.into()));
        }
        let reserving = this.reserving.get_or_insert_with(|| Box::pin(this.tx.clone().reserve_owned()));
        let Poll::Ready(permit) = reserving.as_mut().poll(cx) else { return Poll::Pending };
        this.reserving = None;
        let Ok(permit) = permit else { return Poll::Ready(Err(SendError::Gone.into())) };
        permit.send(Ok(Bytes::copy_from_slice(&buf[..take])));
        this.sent += take as u64;
        Poll::Ready(Ok(take))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl Pieces {
    /// This half is cut with `cut`.
    pub(crate) fn cut_with(mut self, cut: Arc<Cut>) -> Pieces {
        self.cut = Some(cut);
        self
    }

    fn poll_piece(&mut self, cx: &mut Context<'_>) -> Poll<Option<Piece>> {
        if self.over {
            return Poll::Ready(None);
        }
        if let Some(cut) = &self.cut
            && cut.poll_cut(cx).is_ready()
        {
            self.over = true;
            return Poll::Ready(Some(Err(SendError::Cut.into())));
        }
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(Err(error))) => {
                self.over = true;
                Poll::Ready(Some(Err(error)))
            }
            // The end of the stream: whole, unless a break left its mark. (The one place that every way of
            // reading goes through: `next`, `AsyncRead` and `Body`.)
            Poll::Ready(None) => {
                let mark = self.mark.lock().unwrap_or_else(PoisonError::into_inner).take();
                match mark {
                    Some((kind, words)) => {
                        self.over = true;
                        Poll::Ready(Some(Err(io::Error::new(kind, words))))
                    }
                    None => Poll::Ready(None),
                }
            }
            other => other,
        }
    }

    /// The next piece, `None` at the end of the stream.
    pub async fn next(&mut self) -> Option<io::Result<Bytes>> {
        poll_fn(|cx| self.poll_piece(cx)).await
    }
}

impl AsyncRead for Pieces {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        while this.held.is_empty() {
            match this.poll_piece(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Ready(Some(Err(error))) => return Poll::Ready(Err(error)),
                Poll::Ready(Some(Ok(piece))) => this.held = piece,
            }
        }
        let take = this.held.len().min(buf.remaining());
        buf.put_slice(&this.held.split_to(take));
        Poll::Ready(Ok(()))
    }
}

impl Body for Pieces {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        self.poll_piece(cx).map(|piece| piece.map(|piece| piece.map(Frame::data)))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn pieces_come_out_in_the_order_they_went_in_and_end_when_the_writer_goes() {
        let (mut sink, mut pieces) = pieces();
        let writing = tokio::spawn(async move {
            for part in ["ab", "cd", "ef"] {
                sink.send(Bytes::from(part)).await.unwrap();
            }
            assert_eq!(sink.sent(), 6);
        });
        let mut read = Vec::new();
        while let Some(piece) = pieces.next().await {
            read.extend_from_slice(&piece.unwrap());
        }
        writing.await.unwrap();
        assert_eq!(read, b"abcdef");
    }

    #[tokio::test]
    async fn a_stream_is_a_writer_and_a_reader_too_and_more_is_cut_into_pieces() {
        let (mut sink, mut pieces) = pieces();
        let whole: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
        let sent = whole.clone();
        let writing = tokio::spawn(async move {
            sink.write_all(&sent).await.unwrap();
            sink.shutdown().await.unwrap();
        });
        let mut read = Vec::new();
        pieces.read_to_end(&mut read).await.unwrap();
        writing.await.unwrap();
        assert_eq!(read, whole);
    }

    #[tokio::test]
    async fn a_writer_is_stopped_at_its_bound_and_when_its_transfer_is_cut() {
        // The bound: ten bytes in, and not an eleventh.
        let (sink, mut pieces) = pieces();
        let mut sink = sink.bounded(10, Cut::new());
        sink.write_all(b"0123456789").await.unwrap();
        let over = sink.write_all(b"!").await.unwrap_err();
        assert_eq!(over.kind(), io::ErrorKind::InvalidData);
        assert_eq!(sink.sent(), 10);
        drop(sink);
        let mut taken = Vec::new();
        pieces.read_to_end(&mut taken).await.unwrap();
        assert_eq!(taken, b"0123456789");
        // The cut: nothing more goes in.
        let (sink, _pieces) = super::pieces();
        let cut = Cut::new();
        let mut sink = sink.bounded(10, cut.clone());
        sink.write_all(b"ab").await.unwrap();
        cut.cut();
        let stopped = sink.write_all(b"cd").await.unwrap_err();
        assert_eq!(stopped.kind(), io::ErrorKind::ConnectionAborted);
    }

    #[tokio::test]
    async fn a_break_is_told_to_a_reader_that_is_eight_pieces_behind_whatever_way_it_reads() {
        for by_read in [false, true] {
            // Eight pieces are in the stream and unread; the ninth is refused as too much; the stream breaks.
            let (sink, mut pieces) = pieces();
            let mut sink = sink.bounded(8, Cut::new());
            for piece in 0..8u8 {
                sink.send(Bytes::from(vec![piece])).await.unwrap();
            }
            // (With a limit of the test's own: a bound that lets the ninth piece in would wait for room for ever.)
            let ninth = tokio::time::timeout(
                std::time::Duration::from_millis(200),
                sink.send(Bytes::from_static(b"!")),
            )
            .await;
            assert_eq!(
                ninth.expect("the ninth piece was neither refused nor let in"),
                Err(SendError::TooMuch)
            );
            sink.fail(io::Error::from(SendError::TooMuch));
            if by_read {
                let mut got = Vec::new();
                let read = pieces.read_to_end(&mut got).await;
                assert_eq!(got, [0, 1, 2, 3, 4, 5, 6, 7], "the eight pieces first");
                assert_eq!(read.unwrap_err().kind(), io::ErrorKind::InvalidData, "then the break");
            } else {
                for piece in 0..8u8 {
                    assert_eq!(pieces.next().await.unwrap().unwrap(), Bytes::from(vec![piece]));
                }
                let told = pieces.next().await.expect("the break is told").unwrap_err();
                assert_eq!(told.kind(), io::ErrorKind::InvalidData);
                assert!(pieces.next().await.is_none(), "and nothing follows");
            }
        }
    }

    #[tokio::test]
    async fn a_break_is_told_once_and_never_early_and_a_cut_still_comes_first() {
        // Once: there is room, so the error goes into the stream as a piece; the reader gets the piece,
        // that one error, and nothing after it (the mark is not given again).
        let (mut sink, mut pieces) = pieces();
        sink.send(Bytes::from_static(b"a")).await.unwrap();
        sink.fail(io::Error::other("broke"));
        assert_eq!(pieces.next().await.unwrap().unwrap(), Bytes::from_static(b"a"));
        assert_eq!(pieces.next().await.unwrap().unwrap_err().kind(), io::ErrorKind::Other);
        assert!(pieces.next().await.is_none(), "a reader that got its error is at its end");

        // Never early: while the writing half is alive and has not failed, nothing is told; and after it
        // fails, every piece it put in comes first.
        let (mut sink, mut pieces) = super::pieces();
        sink.send(Bytes::from_static(b"1")).await.unwrap();
        assert_eq!(pieces.next().await.unwrap().unwrap(), Bytes::from_static(b"1"));
        let waiting = tokio::time::timeout(std::time::Duration::from_millis(50), pieces.next()).await;
        assert!(waiting.is_err(), "nothing is told while the writing half is alive and well");
        sink.send(Bytes::from_static(b"2")).await.unwrap();
        sink.fail(io::Error::other("broke"));
        assert_eq!(pieces.next().await.unwrap().unwrap(), Bytes::from_static(b"2"), "its pieces first");
        assert!(pieces.next().await.unwrap().is_err());

        // A cut is an error even while pieces are still in the stream (the mark changes nothing there).
        let (sink, pieces) = super::pieces();
        let cut = Cut::new();
        let mut sink = sink.bounded(u64::MAX, Cut::new());
        let mut pieces = pieces.cut_with(cut.clone());
        sink.send(Bytes::from_static(b"x")).await.unwrap();
        sink.fail(io::Error::other("broke"));
        cut.cut();
        let told = pieces.next().await.unwrap().unwrap_err();
        assert_eq!(told.kind(), io::ErrorKind::ConnectionAborted, "the cut first, with a piece still in");
        assert!(pieces.next().await.is_none());
    }

    #[tokio::test]
    async fn a_reader_that_is_gone_ends_the_writing_and_a_broken_stream_ends_the_reading() {
        let (mut sink, pieces) = pieces();
        drop(pieces);
        assert_eq!(sink.send(Bytes::from("x")).await, Err(SendError::Gone));
        let (sink, mut pieces) = super::pieces();
        sink.fail(io::Error::other("broke"));
        let error = pieces.next().await.unwrap().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert!(pieces.next().await.is_none(), "nothing follows an error");
    }
}
