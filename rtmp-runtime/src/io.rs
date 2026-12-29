//! Async `tokio` socket adapter over the engine contract (`broadcast_net::connection`,
//! `broadcast_net::driver`) for RTMP: client and server.
//!
//! [`engine::Client`] and [`engine::Server`] own
//! the crate's sans-IO sessions and the protocol's timers; [`broadcast_net::driver::Driver`]
//! moves their bytes over any stream. This module turns those into the `async` surface:
//! `AsyncRtmpServer`/`RtmpConnection` and `AsyncRtmpClient`.
//!
//! Every awaited IO is bounded by [`Timeouts`]. A deadline expiry is an [`io::Error`] of kind
//! [`io::ErrorKind::TimedOut`]; a session's protocol error is [`io::ErrorKind::InvalidData`].

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use broadcast_net::connection::Connection;
use broadcast_net::driver::{Driver, DriverConfig, DriverError, Step};
use broadcast_net::timeouts::Timeouts;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream, ToSocketAddrs};

use crate::amf0::Amf0Value;
use crate::client::{ClientEvent, RtmpClientConfig as SessionClientConfig};
use crate::codec::io_err;
use crate::engine::{self, Disconnect};
use crate::ids::Timestamp;
use crate::server::ServerEvent;
use crate::target::RtmpTarget;

const PROFILE: Profile = Profile::Server;

/// The engine's timers for the caller's bounds.
fn engine_timings(timeouts: &Timeouts) -> engine::Timings {
    engine::Timings::for_profile(PROFILE)
        .with_handshake(timeouts.handshake)
        .with_read_idle(timeouts.read_idle)
}

fn timed_out(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, format!("RTMP {what} timed out"))
}

/// What an [`AsyncRtmpServer`] is configured by: the sans-IO session settings
/// and the [`Timeouts`] on every awaited I/O. Build it with
/// [`RtmpServerConfig::new`], then `with_session`.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RtmpServerConfig {
    /// The settings each accepted connection's [`ServerSession`](crate::server::ServerSession) is
    /// built from.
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
    /// [`ServerSession`](crate::server::ServerSession) for each accepted connection, and its
    /// [`Timeouts`] bound every awaited I/O of that connection.
    pub async fn bind<A: ToSocketAddrs>(addr: A, config: RtmpServerConfig) -> io::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        Ok(Self { listener, config })
    }

    /// Accepts the next inbound connection and wraps it with a fresh
    /// [`ServerSession`](crate::server::ServerSession) built from this server's
    /// [`RtmpServerConfig::session`].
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

/// The io error an engine command's refusal is to this adapter.
fn engine_error(error: engine::EngineError) -> io::Error {
    match error {
        engine::EngineError::Encode(error) => io_err(error),
        other => io::Error::new(io::ErrorKind::InvalidInput, other.to_string()),
    }
}

/// The io error a driver fault is to this adapter.
fn driver_error(error: DriverError) -> io::Error {
    match error {
        DriverError::Io(error) => error,
        DriverError::WriteTimeout => timed_out("write"),
        _ => timed_out("write"),
    }
}

/// The io error an end of the connection is to this adapter: a timeout names what it was for, a
/// protocol error of the session is `InvalidData`, and a clean end is `None`.
fn disconnect_error(reason: &Disconnect) -> Option<io::Error> {
    match reason {
        Disconnect::Timeout { what } => Some(timed_out(what)),
        Disconnect::Protocol(error) => Some(io_err(error.clone())),
        Disconnect::Damage(_) => Some(io::Error::new(
            io::ErrorKind::InvalidData,
            "the damage policy refused the stream",
        )),
        Disconnect::Closed => None,
    }
}

/// What an engine event is to the batch reader: `is_eof` marks the session's own end of the
/// stream (`Closed` on the client, `Eof` on the server), the last batch this connection hands
/// out.
trait Side {
    type Session;
    fn is_eof(event: &Self::Session) -> bool;
}

impl Side for ClientEvent {
    type Session = ClientEvent;
    fn is_eof(event: &Self::Session) -> bool {
        matches!(event, ClientEvent::Closed)
    }
}

impl Side for ServerEvent {
    type Session = ServerEvent;
    fn is_eof(event: &Self::Session) -> bool {
        matches!(event, ServerEvent::Eof)
    }
}

/// One `next_events` of an adapter: flush what the engine queued (reading what the peer sends
/// meanwhile and keeping the events a read fed), then wait for the next input or the engine's
/// deadline, and return the events of that read (possibly none: a read that finished no
/// message). `Ok(None)` once the connection ended.
///
/// `events` pulls the engine's events apart into session events and an end reason.
async fn next_batch<S, C, D>(
    driver: &mut Driver<S, C>,
    closed: &mut bool,
    ready: &mut Option<Vec<D::Session>>,
    ended: &mut Option<Disconnect>,
    failed: &mut Option<(io::ErrorKind, String)>,
    mut events: impl FnMut(&mut C, &mut Vec<D::Session>, &mut Option<Disconnect>),
) -> io::Result<Option<Vec<D::Session>>>
where
    S: AsyncRead + AsyncWrite + Unpin,
    C: Connection,
    D: Side,
{
    if let Some((kind, message)) = failed.take() {
        *closed = true;
        return Err(io::Error::new(kind, message));
    }
    if *closed {
        return Ok(None);
    }
    loop {
        // 1. Flush what the engine queued, reading what the peer sends meanwhile.
        while driver.queued() > 0 || driver.engine().queued() > 0 {
            match driver.step().await {
                Ok(Step::Progress) => {
                    if driver.took_input() {
                        events(
                            driver.engine_mut(),
                            ready.get_or_insert_with(Vec::new),
                            ended,
                        );
                    }
                }
                Ok(Step::Over) => {
                    *closed = true;
                    events(
                        driver.engine_mut(),
                        ready.get_or_insert_with(Vec::new),
                        ended,
                    );
                    if ready.as_ref().is_some_and(Vec::is_empty) {
                        *ready = None;
                    }
                    if let Some(reason) = ended.as_ref()
                        && let Some(error) = disconnect_error(reason)
                    {
                        return Err(error);
                    }
                    return Ok(ready.take());
                }
                Err(error) => {
                    *closed = true;
                    events(
                        driver.engine_mut(),
                        ready.get_or_insert_with(Vec::new),
                        ended,
                    );
                    if ready.as_ref().is_some_and(|batch| !batch.is_empty()) {
                        let error = driver_error(error);
                        *failed = Some((error.kind(), error.to_string()));
                        return Ok(ready.take());
                    }
                    return Err(driver_error(error));
                }
                Ok(_) => {}
            }
        }
        if let Some(batch) = ready.take() {
            return finish::<D>(batch, closed);
        }
        if let Some(reason) = ended.take() {
            *closed = true;
            if let Some(error) = disconnect_error(&reason) {
                return Err(error);
            }
            return Ok(None);
        }
        // 2. Wait for input or the engine's deadline.
        match driver.step().await {
            Ok(Step::Progress) => {
                events(
                    driver.engine_mut(),
                    ready.get_or_insert_with(Vec::new),
                    ended,
                );
                if driver.queued() > 0 || driver.engine().queued() > 0 {
                    // flush what this read queued before handing out the batch
                    continue;
                }
                if let Some(reason) = ended.take() {
                    if let Some(batch) = ready.take()
                        && batch.iter().any(D::is_eof)
                    {
                        *closed = true;
                        return Ok(Some(batch));
                    }
                    *closed = true;
                    if let Some(error) = disconnect_error(&reason) {
                        return Err(error);
                    }
                    return Ok(None);
                }
            }
            Ok(Step::Over) => {
                *closed = true;
                events(
                    driver.engine_mut(),
                    ready.get_or_insert_with(Vec::new),
                    ended,
                );
                if ready.as_ref().is_some_and(Vec::is_empty) {
                    *ready = None;
                }
                if let Some(reason) = ended.as_ref()
                    && let Some(error) = disconnect_error(reason)
                {
                    return Err(error);
                }
                return Ok(ready.take());
            }
            Err(error) => {
                *closed = true;
                events(
                    driver.engine_mut(),
                    ready.get_or_insert_with(Vec::new),
                    ended,
                );
                if ready.as_ref().is_some_and(|batch| !batch.is_empty()) {
                    let error = driver_error(error);
                    *failed = Some((error.kind(), error.to_string()));
                    return Ok(ready.take());
                }
                return Err(driver_error(error));
            }
            Ok(_) => {}
        }
    }
}

/// Closes the connection after the session's last event or a batch that ended the stream.
fn finish<D: Side>(
    batch: Vec<D::Session>,
    closed: &mut bool,
) -> io::Result<Option<Vec<D::Session>>> {
    if batch.iter().any(D::is_eof) {
        *closed = true;
    }
    Ok(Some(batch))
}

/// One accepted RTMP connection: a stream (an erased [`BoxStream`] by
/// default) driving the RTMP [`engine::Server`].
///
/// [`next_events`](Self::next_events) is the whole surface: read a chunk,
/// drive the engine, write the reply, return the events.
#[derive(Debug)]
pub struct RtmpConnection<S = BoxStream> {
    driver: Driver<S, engine::Server>,
    /// The last batch ended with `Eof` or the peer closed: every later call is `None`.
    closed: bool,
    /// The events of a read that waits for its reply to be written; they survive a cancel.
    ready: Option<Vec<ServerEvent>>,
    /// The end reason of the engine, kept until the events before it are handed out.
    ended: Option<Disconnect>,
    /// An error of the driver, returned once the events the engine gave before it were
    /// handed out: its kind and message (an `io::Error` is not `UnwindSafe`, and the client and
    /// connection must stay so).
    failed: Option<(io::ErrorKind, String)>,
}

impl<S> RtmpConnection<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    fn build(stream: S, config: RtmpServerConfig) -> Self {
        let timings = engine_timings(&config.timeouts);
        let bounds = engine::Bounds::for_profile(PROFILE);
        let mut engine = engine::Server::new(config.session, timings, bounds);
        let _ = engine.on_connected(Instant::ZERO);
        Self {
            driver: Driver::new(
                stream,
                engine,
                DriverConfig::for_profile(PROFILE).with_write(config.timeouts.write),
            ),
            closed: false,
            ready: None,
            ended: None,
            failed: None,
        }
    }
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
        Self::build(erased, config)
    }
}

impl<S> RtmpConnection<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    /// Reads one chunk from the socket, drives the session through [`engine::Server`], writes
    /// the reply bytes back (all of them), and returns the resulting events.
    ///
    /// Returns `Ok(None)` when the connection is finished: the peer closed
    /// the socket (clean EOF), or the most recent batch of events included
    /// `ServerEvent::Eof` (so the caller sees that final batch once, then
    /// `None` on the next call). Once a call returns `None`, every
    /// subsequent call also returns `None` without reading the socket again.
    ///
    /// Cancel-safe: dropping the future at any await point loses neither a reply
    /// byte nor an event.
    ///
    /// # Errors
    /// An [`io::Error`] from the underlying socket read/write, or a mapped
    /// [`RtmpError`](crate::RtmpError) (kind [`io::ErrorKind::InvalidData`])
    /// from [`engine::Server`]. On an `RtmpError` the session is
    /// unrecoverable: this connection is torn down immediately — marked closed
    /// and not driven further, even if the caller keeps calling `next_events`. A
    /// deadline expiry ([`Timeouts`]) is [`io::ErrorKind::TimedOut`] and closes
    /// the connection too.
    pub async fn next_events(&mut self) -> io::Result<Option<Vec<ServerEvent>>> {
        next_batch::<S, _, ServerEvent>(
            &mut self.driver,
            &mut self.closed,
            &mut self.ready,
            &mut self.ended,
            &mut self.failed,
            |engine, ready, ended| {
                while let Some(event) = engine.next_event() {
                    match event {
                        engine::ServerEvent::Session(event) => ready.push(event),
                        engine::ServerEvent::Disconnected(reason) => *ended = Some(reason),
                    }
                }
            },
        )
        .await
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
    /// The settings the [`crate::client::ClientSession`] is built from; `app`, `stream_key` and `tc_url` are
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
/// adapter for the RTMP [`engine::Client`], mirroring
/// [`RtmpConnection`]. Every awaited IO is bounded by the config's [`Timeouts`].
///
/// End the publish with [`close_publish`](Self::close_publish): it writes the closing
/// commands and ends the connection gracefully, reading what the server still sends (its
/// acknowledgements) until it closes. Dropping the client without it may lose media still in
/// flight: the kernel resets a socket dropped with unread answers.
#[derive(Debug)]
pub struct AsyncRtmpClient<S = TcpStream> {
    driver: Driver<S, engine::Client>,
    closed: bool,
    /// The events of a read that waits for its reply to be written; they survive a cancel.
    ready: Option<Vec<ClientEvent>>,
    /// The end reason of the engine, kept until the events before it are handed out.
    ended: Option<Disconnect>,
    /// An error of the driver, returned once the events the engine gave before it were
    /// handed out: its kind and message (an `io::Error` is not `UnwindSafe`, and the client and
    /// connection must stay so).
    failed: Option<(io::ErrorKind, String)>,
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
        let timings = engine_timings(&config.timeouts);
        let bounds = engine::Bounds::for_profile(PROFILE);
        let mut engine = engine::Client::new(cfg, timings, bounds);
        let now = Instant::ZERO;
        let _ = engine.on_connected(now);
        Self {
            driver: Driver::new(
                stream,
                engine,
                DriverConfig::for_profile(PROFILE).with_write(config.timeouts.write),
            ),
            closed: false,
            ready: None,
            ended: None,
            failed: None,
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

    /// Writes what the engine queued and reads the server's answers meanwhile; the server
    /// ending the publish is an error whose source is a [`ServerStatus`].
    ///
    /// A cancel during the write loses nothing: the engine's `Send` resumes at its offset.
    ///
    /// # Errors
    /// The write failed, made no progress for `timeouts.write`, or the server ended the
    /// publish: an error whose source is a [`ServerStatus`].
    async fn flush_reading(&mut self) -> io::Result<()> {
        if self.closed {
            return Err(closed_error());
        }
        loop {
            if let Some(status) = self.take_fatal_status() {
                self.closed = true;
                return Err(status_error(status));
            }
            if self.driver.queued() == 0 && self.driver.engine().queued() == 0 {
                return Ok(());
            }
            match self.driver.step().await {
                Ok(Step::Over) => {
                    self.closed = true;
                    return Err(closed_error());
                }
                Ok(_) => {}
                Err(error) => {
                    self.closed = true;
                    return Err(driver_error(error));
                }
            }
        }
    }

    /// Takes the server's error or close off the engine's events, if one came; the other events
    /// are dropped, as `service` has none to hand out.
    fn take_fatal_status(&mut self) -> Option<ServerStatus> {
        let mut status = None;
        while let Some(event) = self.driver.engine_mut().next_event() {
            match event {
                engine::ClientEvent::Session(ClientEvent::Error { code, description }) => {
                    status = Some(ServerStatus { code, description });
                }
                engine::ClientEvent::Session(ClientEvent::Closed) => {
                    status = Some(ServerStatus {
                        code: STATUS_CLOSED.to_owned(),
                        description: String::new(),
                    });
                }
                _ => {}
            }
        }
        status
    }

    /// [`flush_reading`](Self::flush_reading) without reading: the closing commands, whose
    /// answers (`NetStream.Unpublish.Success`) are not failures.
    async fn queue_plain(&mut self) -> io::Result<()> {
        loop {
            if self.driver.queued() == 0 && self.driver.engine().queued() == 0 {
                return Ok(());
            }
            match self.driver.step().await {
                Ok(Step::Over) => {
                    self.closed = true;
                    return Err(closed_error());
                }
                Ok(_) => {}
                Err(error) => {
                    self.closed = true;
                    return Err(driver_error(error));
                }
            }
        }
    }

    /// Writes one already-framed message and reads the server's answers meanwhile.
    async fn queue(&mut self, bytes: Vec<u8>) -> io::Result<()> {
        self.write_encoded(bytes)?;
        self.flush_reading().await
    }

    /// Queues already-framed bytes with the engine.
    fn write_encoded(&mut self, bytes: Vec<u8>) -> io::Result<()> {
        self.driver
            .engine_mut()
            .write_frame(bytes, Instant::ZERO)
            .map_err(engine_error)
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
        if self.closed {
            return closed_error();
        }
        loop {
            let step = self.driver.step().await;
            if let Some(status) = self.take_fatal_status() {
                self.closed = true;
                return status_error(status);
            }
            match step {
                Ok(Step::Over) => {
                    self.closed = true;
                    return closed_error();
                }
                Ok(_) => {}
                Err(error) => {
                    self.closed = true;
                    return driver_error(error);
                }
            }
        }
    }

    /// Sends one audio message (FLV audio tag body) at `timestamp`, carried on
    /// the wire as whole milliseconds.
    ///
    /// The adapter reads inbound traffic (server acks, pings, errors) while it
    /// writes, and in [`service`](Self::service) while the caller sends nothing.
    pub async fn send_audio(&mut self, timestamp: Timestamp, data: &[u8]) -> io::Result<()> {
        self.driver
            .engine_mut()
            .send_audio(timestamp, data, Instant::ZERO)
            .map_err(engine_error)?;
        self.flush_reading().await
    }

    /// Sends one video message (FLV video tag body) at `timestamp`, carried on
    /// the wire as whole milliseconds.
    pub async fn send_video(&mut self, timestamp: Timestamp, data: &[u8]) -> io::Result<()> {
        self.driver
            .engine_mut()
            .send_video(timestamp, data, Instant::ZERO)
            .map_err(engine_error)?;
        self.flush_reading().await
    }

    /// Sends `@setDataFrame`/`onMetaData` stream metadata.
    pub async fn send_metadata(&mut self, metadata: &[(String, Amf0Value)]) -> io::Result<()> {
        self.driver
            .engine_mut()
            .send_metadata(metadata, Instant::ZERO)
            .map_err(engine_error)?;
        self.flush_reading().await
    }

    /// Sans-IO half of [`send_audio`](Self::send_audio): the chunk-stream-framed
    /// message bytes for one audio tag, **without writing**. Lets a caller
    /// driving its own egress (e.g. `multimux`'s `PushTransportEgress`) frame a
    /// message now and write it verbatim later via
    /// [`write_frame`](Self::write_frame).
    pub fn encode_audio(&mut self, timestamp: Timestamp, data: &[u8]) -> io::Result<Vec<u8>> {
        self.driver
            .engine_mut()
            .session_mut()
            .send_audio(timestamp, data)
            .map_err(io_err)
    }

    /// Sans-IO half of [`send_video`](Self::send_video) — see
    /// [`encode_audio`](Self::encode_audio).
    pub fn encode_video(&mut self, timestamp: Timestamp, data: &[u8]) -> io::Result<Vec<u8>> {
        self.driver
            .engine_mut()
            .session_mut()
            .send_video(timestamp, data)
            .map_err(io_err)
    }

    /// Sans-IO half of [`send_metadata`](Self::send_metadata) — see
    /// [`encode_audio`](Self::encode_audio).
    pub fn encode_metadata(&mut self, metadata: &[(String, Amf0Value)]) -> io::Result<Vec<u8>> {
        self.driver
            .engine_mut()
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
            .engine_mut()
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
        self.driver.engine_mut().session_mut().server_caps()
    }

    /// Sans-IO half of [`close_publish`](Self::close_publish): the
    /// chunk-stream-framed closing commands (`FCUnpublish`, then
    /// `deleteStream`) without writing them.
    pub fn encode_close_publish(&mut self) -> io::Result<Vec<u8>> {
        self.driver
            .engine_mut()
            .session_mut()
            .close_publish()
            .map_err(io_err)
    }

    /// Ends the publish: writes the closing command sequence (`FCUnpublish`,
    /// then `deleteStream`) the session engine builds, bounded by
    /// [`Timeouts::write`], shuts the write side, and reads what the server
    /// still sends (its acknowledgements) and throws it away until the server
    /// closes, all within [`Timeouts::write`]. The server learns the stream
    /// ended and no answer is thrown away with a reset.
    pub async fn close_publish(&mut self) -> io::Result<()> {
        let bytes = self.encode_close_publish()?;
        self.write_encoded(bytes)?;
        self.queue_plain().await?;
        self.closed = true;
        let bound = self.driver.config().write;
        broadcast_net::driver::close_gracefully(self.driver.stream_mut(), bound).await
    }

    /// Writes one already-framed message verbatim (the async half of the
    /// `encode_*` methods above), bounded by [`Timeouts::write`].
    pub async fn write_frame(&mut self, bytes: Vec<u8>) -> io::Result<()> {
        self.queue(bytes).await
    }

    /// Next batch of server events (acks, errors, close); `Ok(None)` at EOF.
    /// Same deadline rules and cancel-safety as [`RtmpConnection::next_events`].
    pub async fn next_events(&mut self) -> io::Result<Option<Vec<ClientEvent>>> {
        next_batch::<S, _, ClientEvent>(
            &mut self.driver,
            &mut self.closed,
            &mut self.ready,
            &mut self.ended,
            &mut self.failed,
            |engine, ready, ended| {
                while let Some(event) = engine.next_event() {
                    match event {
                        engine::ClientEvent::Session(event) => ready.push(event),
                        engine::ClientEvent::Disconnected(reason) => *ended = Some(reason),
                    }
                }
            },
        )
        .await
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
