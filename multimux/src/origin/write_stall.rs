//! When a client that does not take its response loses the connection (#5186).
//!
//! **The connection.** [`StallGuard`] wraps the accepted socket. While the HTTP
//! library has bytes the socket does not accept, the client must take at least
//! [`MIN_WRITE_BYTES_PER_SEC`] averaged over one `idle_write_timeout`;
//! otherwise the write fails and the connection closes, with every response,
//! permit and connection slot it holds. The rule counts bytes, not body frames,
//! so a whole segment in one frame is no different from many small ones, and it
//! covers the flush after the last frame. It does not run while there is
//! nothing to write: an idle keep-alive connection, a blocking reload and an
//! in-progress segment waiting for its next part have their own bounds.
//!
//! **One HTTP/2 stream.** A peer can withhold the flow-control window of one
//! stream (RFC 9113 §5.2) while the socket keeps writing for others (#4953).
//! [`DeliveredBody`] hands an HTTP/2 body over in pieces of
//! [`STREAM_PIECE_BYTES`]; a stream of which no piece leaves for the socket
//! within `idle_write_timeout` ends its connection.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes, HttpBody};
use http_body::{Frame, SizeHint};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::watch;
use tokio::time::{Instant, Sleep};

use super::limit::{ConnectionShutdown, StreamGuard};

/// The slowest client the origin keeps writing to, in bytes a second averaged
/// over one `idle_write_timeout` (30 KiB in the default 30 s). It bounds a
/// client that reads a byte at a time, which makes progress for ever. Far below
/// any link that can play media. A client whose receive buffer is full reports
/// progress in steps of up to about 400 kB and nothing in between, so with the
/// default timeout a reader of a long body under about 15 kB/s can be cut
/// although it is above this rate. Linux has no signal for it either: until the
/// next step the client answers each window probe with a window of zero, and
/// every field of `TCP_INFO` moves as it does for a client that never reads.
pub const MIN_WRITE_BYTES_PER_SEC: u32 = 1024;

/// How much of an HTTP/2 body is handed over at a time: the HTTP/2 default
/// maximum frame size (RFC 9113 §6.5.2, `SETTINGS_MAX_FRAME_SIZE`). It is also
/// the least a stream must take within one `idle_write_timeout`.
pub(crate) const STREAM_PIECE_BYTES: usize = 16 * 1024;

/// How much unsent data the kernel may hold for one connection. Linux reports a
/// full send buffer writable only once a third of it is free, over a megabyte
/// after a fast start, which a slow reader takes longer than the deadline to
/// drain: it would look stalled. With this bound the socket is writable again
/// after half of it has left (`tcp(7)`, `tcp_notsent_lowat`).
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) const MAX_UNSENT_BYTES: u32 = 128 * 1024;

/// Make a slow reader's progress visible at the socket.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn report_progress_early(stream: &tokio::net::TcpStream) {
    if let Err(error) = socket2::SockRef::from(stream).set_tcp_notsent_lowat(MAX_UNSENT_BYTES) {
        tracing::debug!(%error, "origin: TCP_NOTSENT_LOWAT not set");
    }
}

/// Make a slow reader's progress visible at the socket.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub(crate) fn report_progress_early(_stream: &tokio::net::TcpStream) {}

/// A socket whose writes fail once the peer has stopped taking them.
pub(crate) struct StallGuard<S> {
    inner: S,
    idle: Duration,
    required: u64,
    blocked: Option<Blocked>,
    timer: Option<Pin<Box<Sleep>>>,
}

/// The current measuring window of a socket that has refused a write.
struct Blocked {
    since: Instant,
    written: u64,
}

impl Blocked {
    fn now() -> Self {
        Self {
            since: Instant::now(),
            written: 0,
        }
    }
}

impl<S> StallGuard<S> {
    pub(crate) fn new(inner: S, idle: Duration) -> Self {
        let required = (idle.as_secs_f64() * f64::from(MIN_WRITE_BYTES_PER_SEC)) as u64;
        Self {
            inner,
            idle,
            required: required.max(1),
            blocked: None,
            timer: None,
        }
    }

    fn observe(
        &mut self,
        cx: &mut Context<'_>,
        result: Poll<io::Result<usize>>,
    ) -> Poll<io::Result<usize>> {
        match result {
            Poll::Ready(Ok(n)) => {
                if let Some(blocked) = &mut self.blocked {
                    blocked.written = blocked.written.saturating_add(n as u64);
                    if blocked.written >= self.required {
                        *blocked = Blocked::now();
                    }
                }
                Poll::Ready(Ok(n))
            }
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending => self.poll_stalled(cx).map(Err),
        }
    }

    fn poll_stalled(&mut self, cx: &mut Context<'_>) -> Poll<io::Error> {
        let since = self.blocked.get_or_insert_with(Blocked::now).since;
        loop {
            let left = self.idle.saturating_sub(since.elapsed());
            if left.is_zero() {
                return Poll::Ready(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the client stopped taking its response",
                ));
            }
            let timer = self
                .timer
                .get_or_insert_with(|| Box::pin(tokio::time::sleep(left)));
            std::task::ready!(timer.as_mut().poll(cx));
            self.timer = None;
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for StallGuard<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for StallGuard<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.inner).poll_write(cx, buf);
        self.observe(cx, result)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.inner).poll_write_vectored(cx, bufs);
        self.observe(cx, result)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    /// Called by the HTTP library only once the socket has accepted everything
    /// it had, so the measuring window ends here.
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.blocked = None;
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// What one HTTP/2 response is waiting for.
#[derive(Default)]
struct Delivery {
    /// Pieces handed to the HTTP library and not yet written to the socket.
    undelivered: usize,
    /// Pieces written so far.
    delivered: u64,
    /// The body had nothing to give when it was last asked.
    producing: bool,
}

impl Delivery {
    fn waits_for_client(&self) -> bool {
        self.undelivered > 0 || !self.producing
    }
}

/// One response's delivery state, shared by its body and the pieces of it that
/// the HTTP library holds; the stream counts as open until all are gone.
struct Stream {
    delivery: watch::Sender<Delivery>,
    _open: StreamGuard,
}

/// One piece of a body, which reports its delivery when the HTTP library lets
/// go of it.
struct Piece {
    bytes: Bytes,
    stream: Arc<Stream>,
}

impl AsRef<[u8]> for Piece {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

impl Drop for Piece {
    fn drop(&mut self) {
        self.stream.delivery.send_modify(|d| {
            d.undelivered = d.undelivered.saturating_sub(1);
            d.delivered = d.delivered.wrapping_add(1);
        });
    }
}

/// An HTTP/2 response body whose connection ends when the client stops taking
/// this one stream.
pub(crate) struct DeliveredBody {
    inner: Body,
    rest: Bytes,
    stream: Arc<Stream>,
}

impl DeliveredBody {
    pub(crate) fn new(
        inner: Body,
        idle: Duration,
        shutdown: ConnectionShutdown,
        open: StreamGuard,
    ) -> Self {
        let (delivery, state) = watch::channel(Delivery::default());
        if !inner.is_end_stream() {
            tokio::spawn(end_when_stalled(state, idle, shutdown));
        }
        Self {
            inner,
            rest: Bytes::new(),
            stream: Arc::new(Stream {
                delivery,
                _open: open,
            }),
        }
    }

    fn set_producing(&self, producing: bool) {
        self.stream.delivery.send_if_modified(|d| {
            let changed = d.producing != producing;
            d.producing = producing;
            changed
        });
    }

    fn next_piece(&mut self) -> Bytes {
        let bytes = self.rest.split_to(self.rest.len().min(STREAM_PIECE_BYTES));
        if bytes.is_empty() {
            return bytes;
        }
        self.stream.delivery.send_modify(|d| d.undelivered += 1);
        Bytes::from_owner(Piece {
            bytes,
            stream: Arc::clone(&self.stream),
        })
    }
}

/// Ends the connection once the client has taken no piece for `idle`. Returns
/// when the body and all its pieces are gone.
async fn end_when_stalled(
    mut state: watch::Receiver<Delivery>,
    idle: Duration,
    shutdown: ConnectionShutdown,
) {
    let mut delivered = state.borrow().delivered;
    let mut since = Instant::now();
    loop {
        let waits_for_client = {
            let now = state.borrow_and_update();
            if now.delivered != delivered {
                delivered = now.delivered;
                since = Instant::now();
            }
            now.waits_for_client()
        };
        let changed = if waits_for_client {
            let left = idle.saturating_sub(since.elapsed());
            match tokio::time::timeout(left, state.changed()).await {
                Ok(changed) => changed,
                Err(_) => {
                    tracing::debug!("origin: an HTTP/2 stream stalled; closing its connection");
                    shutdown.cancel();
                    return;
                }
            }
        } else {
            let changed = state.changed().await;
            since = Instant::now();
            changed
        };
        if changed.is_err() {
            return;
        }
    }
}

impl HttpBody for DeliveredBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let this = self.get_mut();
        if this.rest.is_empty() {
            let polled = Pin::new(&mut this.inner).poll_frame(cx);
            this.set_producing(polled.is_pending());
            match std::task::ready!(polled) {
                Some(Ok(frame)) => match frame.into_data() {
                    Ok(data) => this.rest = data,
                    Err(trailers) => return Poll::Ready(Some(Ok(trailers))),
                },
                ended => return Poll::Ready(ended),
            }
        }
        Poll::Ready(Some(Ok(Frame::data(this.next_piece()))))
    }

    fn is_end_stream(&self) -> bool {
        self.rest.is_empty() && self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        let rest = self.rest.len() as u64;
        let inner = self.inner.size_hint();
        let mut hint = SizeHint::new();
        hint.set_lower(inner.lower().saturating_add(rest));
        if let Some(upper) = inner.upper() {
            hint.set_upper(upper.saturating_add(rest));
        }
        hint
    }
}
