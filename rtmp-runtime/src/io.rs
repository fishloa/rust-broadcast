//! Async `tokio` socket adapter driving the sans-IO ingest server session
//! over a real `tokio::net::TcpStream` — the Layer-2 adapter (see
//! `private/specs-verified/rtmp/rtmp-runtime/rtmp.md` § Layer-2 adapter; mirrors the
//! `rtsp_runtime::io` tokio adapter shape in this same workspace).
//!
//! [`ServerSession`] never touches a socket: it turns inbound bytes into
//! `(reply bytes, [`ServerEvent`]s)`. This module owns the stream as a
//! [`tokio_util::codec::Framed`] whose decoder feeds every inbound chunk to
//! [`ServerSession::handle_data`], writes the reply bytes back, and returns
//! the events — no business logic beyond that plumbing.
//!
//! [`ServerSession::handle_data`] buffers partial handshake/chunk input
//! internally (see its doc comment), so unlike an RTSP or HTTP adapter this
//! one does not need to detect message boundaries itself: any chunk size,
//! split anywhere, is fine to feed straight through.
//!
//! Every awaited IO is bounded by [`Timeouts`] (W1 SP1.3).

use std::future::poll_fn;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::Poll;

use futures_util::{Sink, SinkExt, Stream, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream, ToSocketAddrs};
use tokio::time::{Instant, Sleep};
use tokio_util::codec::Framed;

use crate::amf0::Amf0Value;
use crate::client::{ClientEvent, ClientSession, RtmpClientConfig as SessionClientConfig};
use crate::codec::{ClientCodec, RtmpSession, ServerCodec, SessionCodec, io_err};
use crate::ids::Timestamp;
use crate::server::{ServerEvent, ServerSession};
use crate::target::RtmpTarget;
use broadcast_net::timeouts::Timeouts;

fn timed_out(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, format!("RTMP {what} timed out"))
}

/// What an [`AsyncRtmpServer`] is configured by: the sans-IO session settings
/// and the [`Timeouts`] on every awaited I/O. Build it with
/// [`RtmpServerConfig::new`], then `with_session`.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RtmpServerConfig {
    /// The settings each accepted connection's [`ServerSession`] is built from.
    pub session: crate::server::RtmpServerConfig,
    /// Bounds on every awaited I/O of every accepted connection.
    pub timeouts: Timeouts,
}

impl RtmpServerConfig {
    /// A config with the caller's `session` settings and `timeouts`.
    #[must_use]
    pub fn new(session: crate::server::RtmpServerConfig, timeouts: Timeouts) -> Self {
        RtmpServerConfig { session, timeouts }
    }

    /// Replace [`RtmpServerConfig::session`].
    #[must_use]
    pub fn with_session(mut self, session: crate::server::RtmpServerConfig) -> Self {
        self.session = session;
        self
    }

    /// Replace [`RtmpServerConfig::timeouts`].
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }
}

/// A `tokio::net::TcpListener` that accepts inbound RTMP publishers and hands
/// back a driven [`RtmpConnection`] per connection.
#[derive(Debug)]
pub struct AsyncRtmpServer {
    listener: TcpListener,
    config: RtmpServerConfig,
}

impl AsyncRtmpServer {
    /// Binds a listen address (e.g. `"0.0.0.0:1935"`, the IANA-assigned RTMP
    /// port). The config's session settings are cloned into a fresh
    /// [`ServerSession`] for each accepted connection, and its [`Timeouts`]
    /// bound every awaited I/O of that connection.
    pub async fn bind<A: ToSocketAddrs>(addr: A, config: RtmpServerConfig) -> io::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        Ok(Self { listener, config })
    }

    /// Accepts the next inbound connection and wraps it with a fresh
    /// [`ServerSession`] built from this server's [`RtmpServerConfig::session`].
    pub async fn accept(&self) -> io::Result<AcceptedRtmpConnection> {
        let (stream, peer) = self.listener.accept().await?;
        Ok(AcceptedRtmpConnection::new(
            RtmpConnection::from_stream(
                stream,
                RtmpServerConfig {
                    session: self.config.session.clone(),
                    timeouts: self.config.timeouts,
                },
            ),
            peer,
        ))
    }

    /// The address this server is actually bound to (useful for `":0"`
    /// ephemeral-port binds).
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }
}

/// What the server reported that ends a publish: an `_error` or a status
/// other than `NetStream.Publish.Start` (the `code` and `description` it sent),
/// or a close of the connection (`code` `"closed"`). Carried as the source of
/// the [`io::Error`] the sending calls of [`AsyncRtmpClient`] return, so a
/// caller can read the server's words with
/// `error.get_ref().and_then(|e| e.downcast_ref::<ServerStatus>())`.
///
/// The text is the server's own and unchecked: a caller that logs it caps its
/// length and strips control characters first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerStatus {
    /// The status code, e.g. `NetStream.Publish.BadName`.
    pub code: String,
    /// The description that came with it; may be empty.
    pub description: String,
}

impl std::fmt::Display for ServerStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RTMP server status {}: {}", self.code, self.description)
    }
}

impl std::error::Error for ServerStatus {}

/// The `code` of a [`ServerStatus`] reporting that the server closed the session.
pub const STATUS_CLOSED: &str = "closed";

#[derive(Debug)]
struct Driver<S, T: RtmpSession> {
    framed: Framed<S, SessionCodec<T>>,
    /// Events decoded but not yet handed to the caller. Set synchronously
    /// together with the reply bytes, so a cancelled flush leaves both in place
    /// for the next call.
    ready: Option<Vec<<T as RtmpSession>::Event>>,
    /// Once set, the connection is done (clean EOF, an end-of-stream event, a
    /// prior `RtmpError` or a timeout) and further calls return `None` without
    /// touching the socket again.
    closed: bool,
    handshake_deadline: Option<Instant>,
    /// Armed when a wait starts and cleared only when a batch with events is handed
    /// out, so `read_idle` bounds a whole frame/batch, not each (possibly empty) chunk
    /// a peer drips. Once the media phase begins it is cleared only by media bytes (a
    /// message still being reassembled included), never by an event or a ping.
    idle_deadline: Option<Instant>,
    /// Set once an event begins the media phase: from then on `idle_deadline` restarts only
    /// when media bytes arrive, not for any event or other traffic.
    media_phase: bool,
    media_mark: u64,
    timeouts: Timeouts,
    /// Started when a servicing wait leaves bytes unwritten, so a peer that
    /// never reads cannot hold the connection past `timeouts.write`; kept here
    /// because the waiting future is cancelled and recreated by the caller.
    stall: Option<Instant>,
}

impl<S: AsyncRead + AsyncWrite + Unpin, T: RtmpSession> Driver<S, T> {
    fn new(framed: Framed<S, SessionCodec<T>>, timeouts: Timeouts) -> Self {
        Self {
            framed,
            ready: None,
            closed: false,
            handshake_deadline: Some(Instant::now() + timeouts.handshake),
            idle_deadline: None,
            media_phase: false,
            media_mark: 0,
            timeouts,
            stall: None,
        }
    }

    async fn next_events(&mut self) -> io::Result<Option<Vec<T::Event>>> {
        if self.closed {
            return Ok(None);
        }
        loop {
            match tokio::time::timeout(self.timeouts.write, self.framed.flush()).await {
                Err(_) => {
                    self.closed = true;
                    return Err(timed_out("write"));
                }
                Ok(Err(e)) => {
                    self.closed = true;
                    return Err(e);
                }
                Ok(Ok(())) => {}
            }
            if let Some(events) = self.ready.take() {
                if events.iter().any(T::opens_stream) {
                    self.handshake_deadline = None;
                }
                if events.iter().any(T::is_eof) {
                    self.closed = true;
                }
                if !events.is_empty() && !self.media_phase {
                    self.idle_deadline = None;
                }
                self.media_phase |= events.iter().any(T::starts_media);
                return Ok(Some(events));
            }
            let read_idle = self.timeouts.read_idle;
            let idle = *self
                .idle_deadline
                .get_or_insert_with(|| Instant::now() + read_idle);
            let (deadline, what) = match self.handshake_deadline {
                Some(h) if h < idle => (h, "handshake"),
                _ => (idle, "read"),
            };
            match tokio::time::timeout_at(deadline, self.framed.next()).await {
                Err(_) => {
                    self.closed = true;
                    return Err(timed_out(what));
                }
                Ok(None) => {
                    self.closed = true;
                    return Ok(None);
                }
                Ok(Some(Err(e))) => {
                    self.closed = true;
                    return Err(e);
                }
                Ok(Some(Ok(events))) => {
                    let media = self.framed.codec().session().media_bytes();
                    if self.media_phase && media > self.media_mark {
                        self.idle_deadline = None;
                    }
                    self.media_mark = media;
                    let reply = self.framed.codec_mut().take_reply();
                    self.framed.write_buffer_mut().extend_from_slice(&reply);
                    self.ready = Some(events);
                }
            }
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Driver<S, ClientSession> {
    /// Reads what the server sent and answers it (the session's reply is queued
    /// in the same synchronous step, so a cancel loses none) until the write
    /// buffer is empty (`until_flushed`) or the connection ends. Events that do
    /// not end the publish are dropped; one that does ends the wait with its
    /// [`ServerStatus`]. Both directions are polled in one task, so a server
    /// that is blocked writing to a client that is blocked writing cannot hold
    /// the pair.
    ///
    /// Cancel-safe: all state is in `self`, and nothing is held across a
    /// suspension but the polled futures themselves.
    async fn service(&mut self, until_flushed: bool) -> io::Result<()> {
        if self.closed {
            return Err(closed_error());
        }
        let mut timer: Option<Pin<Box<Sleep>>> = None;
        let result = poll_fn(|cx| {
            loop {
                match Pin::new(&mut self.framed).poll_next(cx) {
                    Poll::Ready(Some(Ok(events))) => {
                        let reply = self.framed.codec_mut().take_reply();
                        self.framed.write_buffer_mut().extend_from_slice(&reply);
                        if let Some(status) = events.iter().find_map(fatal_status) {
                            return Poll::Ready(Err(status_error(status)));
                        }
                        continue;
                    }
                    Poll::Ready(Some(Err(e))) => return Poll::Ready(Err(e)),
                    Poll::Ready(None) => return Poll::Ready(Err(closed_error())),
                    Poll::Pending => {}
                }
                break;
            }
            match Pin::new(&mut self.framed).poll_flush(cx) {
                Poll::Ready(Ok(())) => {
                    self.stall = None;
                    timer = None;
                    if until_flushed {
                        Poll::Ready(Ok(()))
                    } else {
                        Poll::Pending
                    }
                }
                Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
                Poll::Pending => {
                    let write = self.timeouts.write;
                    let deadline = *self.stall.get_or_insert_with(|| Instant::now() + write);
                    let timer =
                        timer.get_or_insert_with(|| Box::pin(tokio::time::sleep_until(deadline)));
                    match timer.as_mut().poll(cx) {
                        Poll::Ready(()) => Poll::Ready(Err(timed_out("write"))),
                        Poll::Pending => Poll::Pending,
                    }
                }
            }
        })
        .await;
        if result.is_err() {
            self.closed = true;
        }
        result
    }
}

fn fatal_status(event: &ClientEvent) -> Option<ServerStatus> {
    match event {
        ClientEvent::Error { code, description } => Some(ServerStatus {
            code: code.clone(),
            description: description.clone(),
        }),
        ClientEvent::Closed => Some(ServerStatus {
            code: STATUS_CLOSED.to_owned(),
            description: String::new(),
        }),
        _ => None,
    }
}

fn status_error(status: ServerStatus) -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, status)
}

fn closed_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::UnexpectedEof,
        ServerStatus {
            code: STATUS_CLOSED.to_owned(),
            description: String::new(),
        },
    )
}

/// An erased, transport-agnostic inbound byte stream: an accepted TCP socket,
/// a TLS stream wrapping one, or a test's in-memory pipe.
pub trait RtmpStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> RtmpStream for T {}

/// `RtmpConnection`'s default stream type — the erased form — so a caller
/// naming one `RtmpConnection` does not name its transport.
pub type BoxStream = Pin<Box<dyn RtmpStream>>;

/// A connection [`AsyncRtmpServer::accept`] just took off its listen socket:
/// the publisher's address (which its erased stream cannot report) and the
/// connection itself.
pub struct AcceptedRtmpConnection {
    peer: SocketAddr,
    conn: RtmpConnection,
}

impl core::fmt::Debug for AcceptedRtmpConnection {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AcceptedRtmpConnection")
            .field("peer", &self.peer)
            .finish_non_exhaustive()
    }
}

impl AcceptedRtmpConnection {
    /// Wrap an already-accepted connection with the peer it came from.
    pub fn new(conn: RtmpConnection, peer: SocketAddr) -> Self {
        Self { peer, conn }
    }

    /// The remote address of the publisher.
    pub fn peer_addr(&self) -> SocketAddr {
        self.peer
    }

    /// The connection, ready for [`RtmpConnection::next_events`].
    pub fn into_connection(self) -> RtmpConnection {
        self.conn
    }
}

/// One accepted RTMP connection: a stream (an erased [`BoxStream`] by
/// default) driving a [`ServerSession`].
///
/// [`next_events`](Self::next_events) is the whole surface: read a chunk,
/// drive the session, write the reply, return the events.
#[derive(Debug)]
pub struct RtmpConnection<S = BoxStream> {
    driver: Driver<S, ServerSession>,
}

impl RtmpConnection<BoxStream> {
    /// Wraps an already-connected stream, erasing its type, and drives the
    /// session `config` carries: the constructor [`AsyncRtmpServer::accept`]
    /// uses, so one `RtmpConnection` names the connection whatever the
    /// transport. [`RtmpServerConfig::new`] carries a fresh session (a
    /// [`RtmpServerConfig`]) and the caller's [`Timeouts`].
    pub fn from_stream<S>(stream: S, config: RtmpServerConfig) -> Self
    where
        S: RtmpStream + 'static,
    {
        let erased: BoxStream = Box::pin(stream);
        Self {
            driver: Driver::new(
                Framed::new(erased, ServerCodec::new(ServerSession::new(config.session))),
                config.timeouts,
            ),
        }
    }

    /// Reads one chunk from the socket, drives [`ServerSession::handle_data`],
    /// writes the reply bytes back (all of them), and returns the resulting
    /// events.
    ///
    /// Returns `Ok(None)` when the connection is finished: the peer closed
    /// the socket (clean EOF), or the most recent batch of events included
    /// [`ServerEvent::Eof`] (so the caller sees that final batch once, then
    /// `None` on the next call). Once a call returns `None`, every
    /// subsequent call also returns `None` without reading the socket again.
    ///
    /// Cancel-safe: dropping the future at any await point loses neither a reply
    /// byte nor an event (the reply sits in the framed write buffer, the events
    /// in `self`, until a later call delivers them).
    ///
    /// # Errors
    /// An [`io::Error`] from the underlying socket read/write, or a mapped
    /// [`RtmpError`](crate::RtmpError) (kind [`io::ErrorKind::InvalidData`])
    /// from [`ServerSession::handle_data`]. On an `RtmpError` the session is
    /// unrecoverable (per `handle_data`'s own doc): this connection is torn
    /// down immediately — marked closed and not driven further, even if the
    /// caller keeps calling `next_events`. A deadline expiry
    /// ([`Timeouts`]) is [`io::ErrorKind::TimedOut`] and closes the
    /// connection too.
    pub async fn next_events(&mut self) -> io::Result<Option<Vec<ServerEvent>>> {
        self.driver.next_events().await
    }
}

/// What an [`AsyncRtmpClient`] is configured by: the publish target and the
/// session settings and the [`Timeouts`] on every awaited I/O. Build it with
/// `RtmpClientConfig::new` and `with_timeouts`.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RtmpClientConfig {
    /// The server to publish to (app, stream key, `tcUrl`).
    pub target: RtmpTarget,
    /// The settings the [`ClientSession`] is built from; `app`, `stream_key` and `tc_url` are
    /// replaced by the `target`'s.
    pub session: SessionClientConfig,
    /// Bounds on every awaited I/O; `connect` bounds the DNS lookup and TCP
    /// connect.
    pub timeouts: Timeouts,
}

impl RtmpClientConfig {
    /// A config publishing to `target` with the caller's `session` settings, bounded by the
    /// caller's `timeouts`.
    pub fn new(target: RtmpTarget, session: SessionClientConfig, timeouts: Timeouts) -> Self {
        RtmpClientConfig {
            target,
            session,
            timeouts,
        }
    }

    /// Replace [`RtmpClientConfig::timeouts`].
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }
}

/// A publishing RTMP client over a stream (a [`TcpStream`] by default): the
/// adapter for [`ClientSession`], mirroring
/// [`RtmpConnection`]. Every awaited IO is bounded by the config's [`Timeouts`].
#[derive(Debug)]
pub struct AsyncRtmpClient<S = TcpStream> {
    driver: Driver<S, ClientSession>,
}

impl AsyncRtmpClient<TcpStream> {
    /// DNS + TCP connect bounded by the config's `timeouts.connect`; `publish`
    /// is NOT started.
    ///
    /// An `rtmps` target is refused: this adapter opens plain TCP, and sending
    /// RTMP in the clear to a TLS port (443) would leak the stream key. Wrap a
    /// TLS stream and use [`AsyncRtmpClient::from_stream`] instead.
    pub async fn connect(config: RtmpClientConfig) -> io::Result<Self> {
        if config.target.tls {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "rtmps needs a TLS stream: wrap one and use AsyncRtmpClient::from_stream",
            ));
        }
        let stream = tokio::time::timeout(config.timeouts.connect, async {
            let addrs = config.target.resolve().await?;
            TcpStream::connect(&addrs[..]).await
        })
        .await
        .map_err(|_| timed_out("connect"))??;
        Ok(Self::from_stream(stream, config))
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRtmpClient<S> {
    /// Wraps an already-connected stream (e.g. a TLS one, for an `rtmps`
    /// target); the handshake bytes are queued and go out with the first call
    /// that flushes.
    pub fn from_stream(stream: S, config: RtmpClientConfig) -> Self {
        let mut cfg = config.session;
        cfg.app = config.target.app.clone();
        cfg.stream_key = config.target.stream_key.clone();
        cfg.tc_url = Some(config.target.tc_url().to_owned());
        let mut codec = ClientCodec::new(ClientSession::new(cfg));
        let c0c1 = codec.session_mut().start();
        let mut framed = Framed::new(stream, codec);
        framed.write_buffer_mut().extend_from_slice(&c0c1);
        Self {
            driver: Driver::new(framed, config.timeouts),
        }
    }

    /// Runs handshake -> connect -> createStream -> publish; returns once the
    /// server accepted the publish. Bounded by [`Timeouts::handshake`] as a
    /// whole. A server error (`ClientEvent::Error`) is
    /// [`io::ErrorKind::ConnectionRefused`].
    pub async fn publish(&mut self) -> io::Result<()> {
        loop {
            let Some(events) = self.next_events().await? else {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "peer closed during publish",
                ));
            };
            for e in &events {
                match e {
                    ClientEvent::Publishing => return Ok(()),
                    ClientEvent::Error { code, description } => {
                        return Err(io::Error::new(
                            io::ErrorKind::ConnectionRefused,
                            format!("{code}: {description}"),
                        ));
                    }
                    _ => {}
                }
            }
        }
    }

    /// Queues one already-framed message and writes it under `timeouts.write`,
    /// reading and answering the server meanwhile (see [`service`](Self::service)).
    /// A cancel during the flush leaves the message queued (sent by the next
    /// call), never half-framed.
    ///
    /// # Errors
    /// The write failed or timed out, or the server ended the publish: an
    /// error whose source is a [`ServerStatus`].
    async fn queue(&mut self, bytes: Vec<u8>) -> io::Result<()> {
        self.driver
            .framed
            .write_buffer_mut()
            .extend_from_slice(&bytes);
        match tokio::time::timeout(self.driver.timeouts.write, self.driver.service(true)).await {
            Err(_) => Err(timed_out("write")),
            Ok(r) => r,
        }
    }

    /// [`queue`](Self::queue) without reading: the closing commands, whose
    /// answers (`NetStream.Unpublish.Success`) are not failures.
    async fn queue_plain(&mut self, bytes: Vec<u8>) -> io::Result<()> {
        self.driver
            .framed
            .write_buffer_mut()
            .extend_from_slice(&bytes);
        match tokio::time::timeout(self.driver.timeouts.write, self.driver.framed.flush()).await {
            Err(_) => Err(timed_out("write")),
            Ok(r) => r,
        }
    }

    /// Reads what the server sends and answers it (`PingRequest`, the
    /// acknowledgement window, chunk size changes) for as long as the connection
    /// lives, and returns only when it ends: a server error or status that ends
    /// the publish or a close ([`ServerStatus`] as the source), a read or write
    /// failure, or a reply the server will not read within `timeouts.write`.
    /// Silence is not a failure, so a source that delivers nothing still has its
    /// pings answered. Sending ([`write_frame`](Self::write_frame) and the
    /// other `send_*`) services the connection itself; call this while nothing
    /// is being sent.
    ///
    /// Cancel-safe: dropping the future loses neither a reply nor an event.
    pub async fn service(&mut self) -> io::Error {
        match self.driver.service(false).await {
            Err(e) => e,
            Ok(()) => closed_error(),
        }
    }

    /// Sends one audio message (FLV audio tag body) at `timestamp`, carried on
    /// the wire as whole milliseconds.
    ///
    /// The adapter reads inbound traffic (server acks, pings, errors) while it
    /// writes, and in [`service`](Self::service) while the caller sends nothing.
    pub async fn send_audio(&mut self, timestamp: Timestamp, data: &[u8]) -> io::Result<()> {
        let bytes = self.encode_audio(timestamp, data)?;
        self.queue(bytes).await
    }

    /// Sends one video message (FLV video tag body) at `timestamp`, carried on
    /// the wire as whole milliseconds.
    pub async fn send_video(&mut self, timestamp: Timestamp, data: &[u8]) -> io::Result<()> {
        let bytes = self.encode_video(timestamp, data)?;
        self.queue(bytes).await
    }

    /// Sends `@setDataFrame`/`onMetaData` stream metadata.
    pub async fn send_metadata(&mut self, metadata: &[(String, Amf0Value)]) -> io::Result<()> {
        let bytes = self.encode_metadata(metadata)?;
        self.queue(bytes).await
    }

    /// Sans-IO half of [`send_audio`](Self::send_audio): the chunk-stream-framed
    /// message bytes for one audio tag, **without writing**. Lets a caller
    /// driving its own egress (e.g. `multimux`'s `PushTransportEgress`) frame a
    /// message now and write it verbatim later via
    /// [`write_frame`](Self::write_frame).
    pub fn encode_audio(&mut self, timestamp: Timestamp, data: &[u8]) -> io::Result<Vec<u8>> {
        self.driver
            .framed
            .codec_mut()
            .session_mut()
            .send_audio(timestamp, data)
            .map_err(io_err)
    }

    /// Sans-IO half of [`send_video`](Self::send_video) — see
    /// [`encode_audio`](Self::encode_audio).
    pub fn encode_video(&mut self, timestamp: Timestamp, data: &[u8]) -> io::Result<Vec<u8>> {
        self.driver
            .framed
            .codec_mut()
            .session_mut()
            .send_video(timestamp, data)
            .map_err(io_err)
    }

    /// Sans-IO half of [`send_metadata`](Self::send_metadata) — see
    /// [`encode_audio`](Self::encode_audio).
    pub fn encode_metadata(&mut self, metadata: &[(String, Amf0Value)]) -> io::Result<Vec<u8>> {
        self.driver
            .framed
            .codec_mut()
            .session_mut()
            .send_metadata(metadata)
            .map_err(io_err)
    }

    /// Sans-IO half of sending one message of a
    /// [`publish_open`](crate::flv::publish_open) plan — see
    /// [`encode_audio`](Self::encode_audio).
    pub fn encode_publish_message(
        &mut self,
        message: &crate::flv::PublishMessage,
    ) -> io::Result<Vec<u8>> {
        self.driver
            .framed
            .codec_mut()
            .session_mut()
            .send_publish_message(message)
            .map_err(io_err)
    }

    /// The Enhanced RTMP capabilities the server stated in `connect`'s
    /// `_result` (empty before the reply or from a legacy server); check a
    /// publish against them with
    /// [`EnhancedCaps::check_publish`](crate::ertmp::EnhancedCaps::check_publish).
    #[must_use]
    pub fn server_caps(&mut self) -> &crate::ertmp::EnhancedCaps {
        self.driver.framed.codec_mut().session_mut().server_caps()
    }

    /// Sans-IO half of [`close_publish`](Self::close_publish): the
    /// chunk-stream-framed closing commands (`FCUnpublish`, then
    /// `deleteStream`) without writing them.
    pub fn encode_close_publish(&mut self) -> io::Result<Vec<u8>> {
        self.driver
            .framed
            .codec_mut()
            .session_mut()
            .close_publish()
            .map_err(io_err)
    }

    /// Ends the publish: writes the closing command sequence (`FCUnpublish`,
    /// then `deleteStream`) the session engine builds, bounded by
    /// [`Timeouts::write`], so the server learns the stream ended before the
    /// socket closes.
    pub async fn close_publish(&mut self) -> io::Result<()> {
        let bytes = self.encode_close_publish()?;
        self.queue_plain(bytes).await
    }

    /// Writes one already-framed message verbatim (the async half of the
    /// `encode_*` methods above), bounded by [`Timeouts::write`].
    pub async fn write_frame(&mut self, bytes: Vec<u8>) -> io::Result<()> {
        self.queue(bytes).await
    }

    /// Next batch of server events (acks, errors, close); `Ok(None)` at EOF.
    /// Same deadline rules and cancel-safety as [`RtmpConnection::next_events`].
    pub async fn next_events(&mut self) -> io::Result<Option<Vec<ClientEvent>>> {
        self.driver.next_events().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn timeouts() -> Timeouts {
        Timeouts::for_profile(broadcast_core::Profile::Headend)
            .with_connect(Duration::from_secs(10))
            .with_handshake(Duration::from_secs(10))
            .with_read_idle(Duration::from_secs(30))
            .with_write(Duration::from_secs(10))
    }

    const FIXTURE: &str = "rtmp/obs-publish.bin";

    /// Replays the real captured `ffmpeg` publish (T8's `obs-publish.bin`)
    /// over an actual loopback TCP socket, driving `AsyncRtmpServer`/
    /// `RtmpConnection` end to end: a spawned client task writes the fixture
    /// bytes and drains the server's replies, while the server side accepts
    /// the connection and loops `next_events` until the connection closes.
    ///
    /// This is the online counterpart of `transmux/tests/it/rtmp_ingest_fixture.rs`'s offline
    /// replay — it proves the tokio adapter (not just the sans-IO session)
    /// actually drives a real publish to `Connected` -> `Publish` -> `Media`.
    #[tokio::test]
    async fn loopback_replay_of_real_publish_reaches_connected_publish_media() {
        let fixture = std::fs::read(test_fixtures::path(FIXTURE))
            .expect("read ../fixtures/rtmp/obs-publish.bin");

        let server = AsyncRtmpServer::bind(
            "127.0.0.1:0",
            RtmpServerConfig::new(crate::server::RtmpServerConfig::default(), timeouts()),
        )
        .await
        .expect("bind ephemeral loopback port");
        let addr = server.local_addr().expect("local_addr");

        // Client task: play back the captured publisher's raw bytes, and
        // drain whatever the server writes back (so the server's writes
        // never block on an unread socket buffer), counting the bytes
        // received — this is what proves `next_events` actually wrote the
        // session's reply bytes to the socket, not just decoded events.
        let client = tokio::spawn(async move {
            let mut stream = TcpStream::connect(addr).await.expect("connect loopback");
            stream
                .write_all(&fixture)
                .await
                .expect("write fixture bytes");
            let mut sink = [0u8; 8192];
            let mut replied_bytes = 0usize;
            loop {
                match stream.read(&mut sink).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => replied_bytes += n,
                }
            }
            replied_bytes
        });

        let mut conn = server
            .accept()
            .await
            .expect("accept the client connection")
            .into_connection();
        let mut events = Vec::new();
        while let Some(batch) = conn
            .next_events()
            .await
            .expect("next_events must not error")
        {
            events.extend(batch);
        }
        // Close the server-side socket so the client's drain loop observes
        // EOF and the spawned task actually finishes.
        drop(conn);
        let replied_bytes = client.await.expect("client task must not panic");

        // The handshake alone (S0 + S1 + S2, §5.2) is 1 + 1536 + 1536 = 3073
        // bytes; `connect`/`createStream`/`publish` each add a reply on top.
        // If `next_events` failed to write the reply bytes back, the client
        // would observe a bare EOF and this would be 0.
        const HANDSHAKE_REPLY_LEN: usize = 1 + 1536 + 1536;
        assert!(
            replied_bytes >= HANDSHAKE_REPLY_LEN,
            "next_events must write the session's reply bytes back to the socket \
             (expected at least the {HANDSHAKE_REPLY_LEN}-byte S0+S1+S2 handshake reply), \
             got {replied_bytes} bytes"
        );

        assert!(
            events
                .iter()
                .any(|e| matches!(e, ServerEvent::Connected { app } if app == "live")),
            "must emit Connected{{app: \"live\"}} over the real socket; got {events:?}"
        );
        assert!(
            events.iter().any(
                |e| matches!(e, ServerEvent::Publish { stream_key, .. } if stream_key == "testkey")
            ),
            "must emit Publish{{stream_key: \"testkey\", ..}} over the real socket; got {events:?}"
        );
        let media_count = events
            .iter()
            .filter(|e| matches!(e, ServerEvent::Media { .. }))
            .count();
        assert!(
            media_count >= 1,
            "must emit at least one Media event over the real socket, got {media_count}"
        );
    }

    /// I2: the sans-IO `encode_video`/`encode_audio`/`encode_metadata` +
    /// `write_frame` split round-trips through the server's chunk parser, and
    /// two video frames exercise chunk-header compression (the second message
    /// reuses the first's chunk-stream basic header via a type-2/3 header).
    #[tokio::test]
    async fn encode_then_write_frames_decode_on_the_server_with_header_compression() {
        let server = AsyncRtmpServer::bind(
            "127.0.0.1:0",
            RtmpServerConfig::new(crate::server::RtmpServerConfig::default(), timeouts()),
        )
        .await
        .expect("bind");
        let addr = server.local_addr().expect("addr");
        let target = RtmpTarget::from_parts(&format!("rtmp://{addr}/live"), "live", "testkey")
            .expect("target");

        // Drive the server concurrently: `publish` needs the server to answer
        // the handshake/connect/createStream/publish exchange as the client
        // sends.
        let server_task = tokio::spawn(async move {
            let mut conn = server.accept().await.expect("accept").into_connection();
            // Collect the raw FLV bodies in arrival order, so the test can
            // check both the count AND the payload bytes/order (a
            // header-compression bug that still yields 2 events would
            // otherwise pass).
            let mut medias: Vec<Vec<u8>> = Vec::new();
            let is_video = |m: &Vec<u8>| m.contains(&0xAA) || m.contains(&0xBB);
            while medias.iter().filter(|m| is_video(m)).count() < 2 {
                match conn.next_events().await {
                    Ok(Some(batch)) => {
                        for e in batch {
                            if let ServerEvent::Media { flv } = e {
                                medias.push(flv);
                            }
                        }
                    }
                    Ok(None) | Err(_) => break,
                }
            }
            medias
        });

        let config =
            RtmpClientConfig::new(target.clone(), SessionClientConfig::default(), timeouts())
                .with_timeouts(
                    timeouts()
                        .with_connect(Duration::from_secs(30))
                        .with_handshake(Duration::from_secs(30)),
                );
        assert_eq!(config.target.stream_key, "testkey");
        let mut client = AsyncRtmpClient::connect(config).await.expect("connect");
        client.publish().await.expect("publish");

        // Two video messages (FLV AVCVIDEOPACKET bodies) via the sans-IO
        // encode half, then the write half — the shape `multimux`'s egress
        // uses.
        let frame_a = client
            .encode_video(Timestamp::from_millis(0), &[0x17, 0x01, 0, 0, 0, 0xAA])
            .expect("encode a");
        let frame_b = client
            .encode_video(Timestamp::from_millis(33), &[0x17, 0x01, 0, 0, 0, 0xBB])
            .expect("encode b");
        // A metadata message too.
        let meta = client
            .encode_metadata(&[("width".to_string(), crate::amf0::Amf0Value::Number(1280.0))])
            .expect("encode meta");
        for bytes in [meta, frame_a, frame_b] {
            client.write_frame(bytes).await.expect("write_frame");
        }

        let medias = server_task.await.expect("server join");
        // Filter to the two VIDEO frames we sent (the metadata message is also
        // a media event on some paths), preserving arrival order.
        let video: Vec<&Vec<u8>> = medias
            .iter()
            .filter(|m| m.contains(&0xAA) || m.contains(&0xBB))
            .collect();
        assert_eq!(
            video.len(),
            2,
            "both encoded video frames must decode on the server (chunk-header compression exercised): {medias:?}"
        );
        // Order + payload bytes: 0xAA first, then 0xBB — a reordered or
        // corrupt stream fails this.
        assert!(
            video[0].contains(&0xAA) && video[1].contains(&0xBB),
            "frames must arrive in order with their own payloads: {medias:?}"
        );
    }
}
