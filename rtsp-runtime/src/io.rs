//! Async real-socket IO adapter over the sans-IO engine — RFC 2326 transport.
//!
//! The sans-IO [`ClientSession`] / [`ServerSession`] engines never touch a
//! socket: they turn method calls into request/response *bytes* and consume
//! inbound *bytes* into typed events. This module is the thin layer that
//! actually moves those bytes over a [`tokio`] socket — it owns the stream,
//! writes what the session produces, reads the peer's reply (buffering partial
//! reads until a full RTSP message or interleaved `$`-frame parses, per §10.12),
//! feeds it back through [`ClientSession::handle_data`] /
//! [`ServerSession::handle_request`], and returns the resulting events. The
//! engine stays pure; the adapter is pure plumbing.
//!
//! Both the client and server are generic over the stream type
//! (`S: AsyncRead + AsyncWrite + Unpin`), so the identical driver logic runs over
//! a plain [`tokio::net::TcpStream`] and over a TLS stream.
//!
//! # `rtsp://` vs `rtsps://`
//!
//! Plain RTSP (`rtsp://`) is carried over TCP on default port **554**
//! ([`crate::RTSP_DEFAULT_PORT`]). RTSP-over-TLS (`rtsps://`) wraps the TCP stream in a
//! TLS session *before* any RTSP is exchanged and uses default port **322**
//! ([`crate::RTSPS_DEFAULT_PORT`], per the IANA `rtsps` assignment). The TLS entry
//! points ([`AsyncRtspClient::connect_tls`], [`AsyncRtspServer::accept_tls`]) are
//! gated behind the `tls` feature; everything else is behind `tokio`.

use std::collections::VecDeque;
use std::time::Duration;

use futures_util::FutureExt;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::PlaySession;
use broadcast_core::stage;
use broadcast_net::connection::Connection as _;
use broadcast_net::driver::Step;
use broadcast_net::timeouts::Timeouts;
use tokio::net::TcpStream;

use crate::client::{ClientEvent, ClientSession};
use crate::codec::bounded;
use crate::config::RtspClientIoConfig;
use crate::error::{Error, IoContext, Result};
use crate::server::ServerEvent;
use crate::server_config::RtspServerConfig;
use crate::transport::{Transport, TransportSpec};
use crate::{Method, StatusCode};

/// The epoch [`now_us`] measures from: fixed when the first client is built,
/// or at the first clock read if that comes earlier. (An epoch is needed
/// because tokio's paused-clock `Instant` has an arbitrary zero; the value
/// itself carries no wall-clock meaning.)
static NOW_EPOCH: std::sync::LazyLock<tokio::time::Instant> =
    std::sync::LazyLock::new(tokio::time::Instant::now);

/// The adapter's monotonic clock as a [`stage::Instant`] (nanoseconds since
/// `NOW_EPOCH`, the same base the tokio [`sleep_until`](tokio::time::sleep_until)
/// deadlines are computed on). Pass it as `now` to the paced interleaved send
/// methods so the caller's clock and the adapter's wait share one base.
#[must_use]
pub fn pacing_now() -> stage::Instant {
    let elapsed = NOW_EPOCH.elapsed();
    stage::Instant::from_nanos(u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX))
}

/// Wait until the adapter's pacing clock reaches `deadline`, without holding
/// an [`AsyncRtspClient`] across the wait, so RTCP reads and keepalives keep
/// flowing while a paced send waits for its next packet.
///
/// The wait is `tokio::time::Instant::now() + wait` on the **current**
/// monotonic time base — never the process epoch plus a wait, which would
/// return at once and spin the caller. A deadline already reached returns at
/// once.
pub async fn sleep_until_pacing(deadline: stage::Instant) {
    let now = pacing_now();
    if let Some(wait) = deadline.checked_duration_since(now)
        && !wait.is_zero()
    {
        tokio::time::sleep_until(tokio::time::Instant::now() + wait).await;
    }
}

/// Maps a tokio IO error into the crate error type.
pub(crate) fn io_err(context: IoContext, source: std::io::Error) -> Error {
    Error::Io { context, source }
}

/// The engine's report for input that ended inside a message: the old adapter gave that as
/// `Error::Io` with `UnexpectedEof` (a peer that closed mid-frame).
fn is_cut_off(damage: &broadcast_core::damage::Damage) -> bool {
    damage.kind() == broadcast_core::damage::DamageKind::InputTruncated
        && damage.what() == "RTSP message"
}

// ===========================================================================
// Client
// ===========================================================================

const PROFILE: broadcast_core::Profile = broadcast_core::Profile::Server;

/// The engine's `Timings` and `Bounds` for the adapter: the adapter keeps its own read-idle and
/// handshake bounds (the engine's `Timings` are off), and the engine's session keepalive and
/// session timeout run from its session. The queue bound is the engine's preset.
fn engine_timings() -> crate::v1::Timings {
    crate::v1::Timings::for_profile(PROFILE)
        .with_read_idle(Duration::ZERO)
        .with_handshake(Duration::ZERO)
        .with_session_timeout(Duration::ZERO)
        .with_keepalive(Duration::ZERO)
}

fn engine_bounds() -> crate::v1::Bounds {
    crate::v1::Bounds::for_profile(PROFILE)
}

/// Whether the connection ended, and how.
enum Ended {
    Open,
    Closed,
    Failed(Error),
}

/// The adapter's error for a driver fault: a stalled write is `Timeout { what: "write" }`, an io
/// error is `Io` of the context it happened in.
fn driver_fault(fault: broadcast_net::driver::DriverError, context: IoContext) -> Error {
    match fault {
        broadcast_net::driver::DriverError::Io(source) => io_err(context, source),
        _ => Error::Timeout { what: "write" },
    }
}

/// One wait of the adapter: the driver's step against the adapter's deadline.
enum Waited<C> {
    Stepped(std::result::Result<Step, broadcast_net::driver::DriverError>),
    TimedOut(C),
}

async fn wait_step<S, C, T>(
    driver: &mut broadcast_net::driver::Driver<S, C>,
    due: tokio::time::Instant,
    on_timeout: T,
) -> Waited<T>
where
    S: AsyncRead + AsyncWrite + Unpin,
    C: broadcast_net::connection::Connection,
{
    let step = driver.step();
    tokio::pin!(step);
    tokio::select! {
        biased;
        result = &mut step => Waited::Stepped(result),
        () = tokio::time::sleep_until(due) => Waited::TimedOut(on_timeout),
    }
}

/// An async RTSP client that owns a socket and drives the RTSP 1.0 client engine
/// ([`crate::v1::Client`]) through [`broadcast_net::driver::Driver`].
///
/// Each request method (`options`/`describe`/`setup`/`play`/`pause`/`teardown`)
/// queues the request the engine builds, drives the connection, and returns the
/// [`ClientEvent::Response`] for it. A Digest `401` is answered transparently:
/// the engine queues the retried request and the adapter waits for its answer,
/// so the caller only sees the final [`ClientEvent::Response`].
///
/// Interleaved media (`$`-framed RTP/RTCP, §10.12) is pulled with
/// [`recv_interleaved`](Self::recv_interleaved).
#[derive(Debug)]
pub struct AsyncRtspClient<S> {
    driver: broadcast_net::driver::Driver<S, crate::v1::Client>,
    /// Media events surfaced while awaiting a response (e.g. interleaved frames
    /// arriving between control messages), buffered for `recv_interleaved`.
    pending_media: VecDeque<ClientEvent>,
    /// The session events the engine gave that no call has consumed yet: a cancelled exchange
    /// leaves a response for a later call here.
    pending_events: VecDeque<ClientEvent>,
    timeouts: Timeouts,
    limits: crate::limits::RtspLimits,
    /// The one deadline covering a whole inbound read: reset only when a
    /// frame is decoded, so a keepalive wake in
    /// [`recv_interleaved`](Self::recv_interleaved) cannot restart
    /// [`Timeouts::read_idle`] and leave a silent server undetected. `None`
    /// means the interval does not fit the clock, so no deadline exists and
    /// the read has no timer (it never fires).
    idle_deadline: Option<tokio::time::Instant>,
    /// A paced packet was queued with the engine and taken from its pacer, but the flush that
    /// sends it has not completed (it was cancelled): the next pump flushes it first and never
    /// feeds it again.
    paced_unflushed: bool,
    /// The connection ended; the engine's reason, for the calls after.
    ended: Option<crate::v1::Disconnect>,
    /// A decode error the pusher's drain saw and held back for the next read.
    deferred_error: Option<Error>,
    /// The `CSeq` each request id was sent with (a `401` retry keeps the id under a new one).
    cseq_by_id: std::collections::HashMap<u64, u32>,
    /// The next `CSeq` the engine's session will hand out.
    known_cseq: u32,
}

impl AsyncRtspClient<TcpStream> {
    /// Connects a plain-TCP (`rtsp://`) client to `addr`.
    ///
    /// `addr` is any [`tokio::net::ToSocketAddrs`]; for the RTSP default port use
    /// `(host, RTSP_DEFAULT_PORT)`.
    ///
    /// `config` is an [`RtspClientIoConfig`], e.g. one carrying
    /// [`Credentials`](broadcast_auth::Credentials).
    pub async fn connect<A: tokio::net::ToSocketAddrs>(
        addr: A,
        config: RtspClientIoConfig,
    ) -> Result<Self> {
        let stream = bounded(config.timeouts.connect, "connect", async {
            TcpStream::connect(addr)
                .await
                .map_err(|e| io_err(IoContext::Connect, e))
        })
        .await?;
        Ok(Self::from_stream(stream, config))
    }
}

impl<S> AsyncRtspClient<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    /// Wraps an already-connected stream (plain or TLS) with `config`.
    pub fn from_stream(stream: S, config: RtspClientIoConfig) -> Self {
        Self::from_stream_after(stream, config, &[])
    }

    /// Wraps a stream on which `received` was read already: those bytes are read first, before the
    /// stream is. This is how a connection goes on in RTSP 1.0 after a version probe (feature
    /// `rtsp2`): `received` is the `leftover` of its outcome, and
    /// [`RtspClientConfig::with_initial_cseq`](crate::RtspClientConfig::with_initial_cseq) takes its
    /// `next_cseq`.
    pub fn from_stream_after(stream: S, config: RtspClientIoConfig, received: &[u8]) -> Self {
        std::sync::LazyLock::force(&NOW_EPOCH);
        let timeouts = config.timeouts;
        let limits = config.session.limits();
        let mut engine =
            crate::v1::Client::from_session(config.session, engine_timings(), engine_bounds());
        let _ = engine.on_connected(stage::Instant::ZERO);
        if !received.is_empty() {
            engine.on_data(received, stage::Instant::ZERO);
        }
        let mut client = AsyncRtspClient {
            driver: broadcast_net::driver::Driver::new(
                stream,
                engine,
                broadcast_net::driver::DriverConfig::for_profile(PROFILE)
                    .with_write(timeouts.write),
            ),
            pending_media: VecDeque::new(),
            pending_events: VecDeque::new(),
            timeouts,
            limits,
            idle_deadline: tokio::time::Instant::now().checked_add(timeouts.read_idle),
            paced_unflushed: false,
            ended: None,
            deferred_error: None,
            cseq_by_id: std::collections::HashMap::new(),
            known_cseq: 0,
        };
        client.known_cseq = client.driver.engine().session().peek_next_cseq();
        client.absorb_engine_events();
        client
    }

    /// The timeouts this adapter applies.
    pub fn timeouts(&self) -> Timeouts {
        self.timeouts
    }

    /// The current session state.
    pub fn state(&self) -> crate::SessionState {
        self.driver.engine().state()
    }

    /// The negotiated session id, once a SETUP response has been processed.
    pub fn session_id(&self) -> Option<crate::SessionId> {
        self.driver.engine().session_id()
    }

    /// Borrows the underlying sans-IO session (read-only inspection).
    pub fn session(&self) -> &ClientSession {
        self.driver.engine().session()
    }

    fn now(&self) -> stage::Instant {
        self.driver.now()
    }

    /// Media and damage wait in `pending_media`, bounded by
    /// [`RtspLimits::max_pending_media_frames`](crate::RtspLimits::max_pending_media_frames).
    fn push_media(&mut self, event: ClientEvent) {
        if self.pending_media.len() >= self.limits.max_pending_media_frames {
            self.pending_media.pop_front();
        }
        self.pending_media.push_back(event);
    }

    /// Drives the driver until everything the engine queued is written, bounded by
    /// `timeouts.write`; reads what the peer sends meanwhile. Returns `Ok(false)` when the
    /// connection ended (its events are absorbed).
    async fn flush_queued(&mut self) -> Result<bool> {
        let deadline = tokio::time::Instant::now() + self.timeouts.write;
        loop {
            if self.driver.queued() == 0 && self.driver.engine().queued() == 0 {
                self.absorb_engine_events();
                return Ok(self.ended.is_none());
            }
            match tokio::time::timeout_at(deadline, self.driver.flush()).await {
                Err(_) => return Err(Error::Timeout { what: "write" }),
                Ok(Err(fault)) => return Err(driver_fault(fault, IoContext::Socket)),
                Ok(Ok(closed)) => {
                    self.absorb_engine_events();
                    if closed {
                        return Ok(self.ended.is_none());
                    }
                }
            }
        }
    }

    /// Drains the engine's events into the adapter: a response (with the `CSeq` the engine sent
    /// its request with) or media into the queues, the end of the connection into `ended`.
    fn absorb_engine_events(&mut self) {
        while let Some(event) = self.driver.engine_mut().next_event() {
            match event {
                crate::v1::ClientEvent::Response {
                    request,
                    cseq,
                    method,
                    status,
                    body,
                } => {
                    let _ = request;
                    self.pending_events.push_back(ClientEvent::Response {
                        cseq,
                        method,
                        status,
                        body,
                    });
                }
                crate::v1::ClientEvent::ServerRequest { .. } => {}
                crate::v1::ClientEvent::KeepAliveRefused { method, status } => {
                    self.pending_events.push_back(ClientEvent::Response {
                        cseq: 0,
                        method,
                        status,
                        body: Vec::new(),
                    });
                }
                crate::v1::ClientEvent::Media { channel, data } => {
                    self.pending_events
                        .push_back(ClientEvent::MediaData { channel, data });
                }
                crate::v1::ClientEvent::Damage(damage) => {
                    self.pending_events.push_back(ClientEvent::Damage(damage));
                }
                crate::v1::ClientEvent::Disconnected(disconnect) => {
                    self.ended = Some(disconnect);
                }
            }
        }
        self.sync_retries();
    }

    /// A `401` retry re-sends the same request under a new `CSeq`: when the session has made a
    /// retry the adapter sees it in `retried_from`, and the request id's `CSeq` follows it.
    fn sync_retries(&mut self) {
        let session = self.driver.engine().session();
        let next = session.peek_next_cseq();
        let mut fresh: Vec<(u32, u32)> = Vec::new();
        let mut cseq = self.known_cseq;
        while cseq < next {
            if let Some(old) = session.retried_from(cseq) {
                fresh.push((old, cseq));
            }
            cseq = cseq.wrapping_add(1);
        }
        self.known_cseq = next;
        for (old, new) in fresh {
            for cseq in self.cseq_by_id.values_mut() {
                if *cseq == old {
                    *cseq = new;
                }
            }
        }
    }

    /// The `RequestId` the engine gives the request it next builds: counted from 0, one a
    /// request. The CSeq it is sent with is `session.peek_next_cseq()` before the command.
    fn issue(
        &mut self,
        method: Method,
        build: impl FnOnce(
            &mut crate::v1::Client,
            stage::Instant,
        ) -> std::result::Result<crate::v1::RequestId, crate::v1::EngineError>,
    ) -> Result<crate::v1::RequestId> {
        let cseq = self.driver.engine().session().peek_next_cseq();
        let now = self.now();
        let id = match build(self.driver.engine_mut(), now) {
            Ok(id) => id,
            Err(error) => return Err(self.engine_error(method, error)),
        };
        self.cseq_by_id.insert(id.get(), cseq);
        let next = self.driver.engine().session().peek_next_cseq();
        if next != cseq.wrapping_add(1) {
            self.sync_retries();
        }
        Ok(id)
    }

    /// The adapter's error for a command the engine refused.
    fn engine_error(&self, method: Method, error: crate::v1::EngineError) -> Error {
        match error {
            crate::v1::EngineError::Session(error) => error,
            crate::v1::EngineError::NotAllowed { .. } => Error::MethodNotValidInState {
                method,
                state: self.state(),
            },
            crate::v1::EngineError::QueueFull { .. } => io_err(
                IoContext::Socket,
                std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "the engine's write queue is full: poll it",
                ),
            ),
        }
    }

    /// Sends one request through the engine and waits for its answer: the response to `id`,
    /// whatever else the server sends meanwhile (a `401` retry keeps the request id, and the
    /// engine re-sends the retried request itself).
    ///
    /// The answer is awaited for at most [`Timeouts::read_idle`] from the request (a retried
    /// request has its own). A stray response (a duplicate, or one for a request a previous,
    /// abandoned call sent) is dropped. Media and damage go to `pending_media`.
    async fn exchange(&mut self, id: crate::v1::RequestId) -> Result<ClientEvent> {
        if !self.flush_queued().await? {
            return Err(self.no_answer_error());
        }
        let mut deadline = tokio::time::Instant::now() + self.timeouts.read_idle;
        let mut cseq = self.cseq_by_id.get(&id.get()).copied();
        loop {
            let Some(event) = self.next_event_by(Some(deadline)).await? else {
                return Err(self.no_answer_error());
            };
            match event {
                ClientEvent::Response { cseq: answered, .. }
                    if Some(answered) == self.cseq_by_id.get(&id.get()).copied() =>
                {
                    return Ok(event);
                }
                ClientEvent::Response { .. } | ClientEvent::ServerRequest { .. } => {}
                ClientEvent::MediaData { .. } | ClientEvent::Damage(_) => self.push_media(event),
                ClientEvent::AuthRetry { .. } => {}
            }
            // A `401` retry re-sends the request under a new `CSeq`: the retried request has a
            // `read_idle` limit of its own.
            let now_cseq = self.cseq_by_id.get(&id.get()).copied();
            if now_cseq != cseq {
                cseq = now_cseq;
                deadline = tokio::time::Instant::now() + self.timeouts.read_idle;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(Error::Timeout { what: "read" });
            }
        }
    }

    /// The next session event, with the adapter's read-idle deadline applied: the deadline
    /// covers a whole read and is reset when an event (a frame) is decoded. A timeout is
    /// `Error::Timeout { what: "read" }`; the end of the connection is `Ok(None)` for a clean
    /// close, or the engine's error.
    async fn next_event_by(
        &mut self,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<Option<ClientEvent>> {
        if let Some(error) = self.deferred_error.take() {
            return Err(error);
        }
        loop {
            if let Some(event) = self.pending_events.pop_front() {
                self.idle_deadline =
                    tokio::time::Instant::now().checked_add(self.timeouts.read_idle);
                return Ok(Some(event));
            }
            if let Some(reason) = self.ended.take() {
                return self.ended_outcome(reason);
            }
            let due = match deadline {
                Some(deadline) => deadline,
                None => tokio::time::Instant::now() + Duration::from_secs(u32::MAX.into()),
            };
            match wait_step(&mut self.driver, due, ()).await {
                Waited::TimedOut(()) => {
                    if deadline.is_some() {
                        return Err(Error::Timeout { what: "read" });
                    }
                }
                Waited::Stepped(Ok(Step::Over)) | Waited::Stepped(Ok(_)) => {
                    self.absorb_engine_events();
                    if self.driver.engine().queued() > 0 || self.driver.queued() > 0 {
                        self.flush_queued().await?;
                    }
                }
                Waited::Stepped(Err(fault)) => return Err(driver_fault(fault, IoContext::Read)),
            }
        }
    }

    /// What the end of the connection is to a read.
    fn ended_outcome(&mut self, reason: crate::v1::Disconnect) -> Result<Option<ClientEvent>> {
        match reason {
            crate::v1::Disconnect::Closed => Ok(None),
            crate::v1::Disconnect::Protocol(error) => Err(error),
            crate::v1::Disconnect::Timeout { what } => Err(Error::Timeout { what }),
            crate::v1::Disconnect::SessionTimeout => Err(io_err(
                IoContext::Read,
                std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "the server's RTSP session timed out",
                ),
            )),
            _ => Ok(None),
        }
    }

    /// The error a request with no answer on a connection that closed is: the peer closed
    /// before answering (or the engine's own reason).
    fn no_answer_error(&mut self) -> Error {
        match self.ended.take() {
            Some(crate::v1::Disconnect::Protocol(error)) => error,
            Some(crate::v1::Disconnect::Timeout { what }) => Error::Timeout { what },
            Some(crate::v1::Disconnect::SessionTimeout) => io_err(
                IoContext::Read,
                std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "the server's RTSP session timed out",
                ),
            ),
            _ => io_err(
                IoContext::Read,
                std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "peer closed connection before response",
                ),
            ),
        }
    }

    /// Sends `OPTIONS` and awaits the response.
    pub async fn options(&mut self, uri: &str) -> Result<ClientEvent> {
        let id = self.issue(Method::Options, |engine, now| engine.options(uri, now))?;
        self.exchange(id).await
    }

    /// Sends `DESCRIBE` (with `Accept: application/sdp`) and awaits the response.
    pub async fn describe(&mut self, uri: &str) -> Result<ClientEvent> {
        let id = self.issue(Method::Describe, |engine, now| engine.describe(uri, now))?;
        self.exchange(id).await
    }

    /// Sends `SETUP` carrying `transport` and awaits the response.
    pub async fn setup(&mut self, uri: &str, transport: &Transport) -> Result<ClientEvent> {
        let id = self.issue(Method::Setup, |engine, now| {
            engine.setup(uri, transport, now)
        })?;
        self.exchange(id).await
    }

    /// Sends `PLAY` and awaits the response.
    pub async fn play(&mut self, uri: &str) -> Result<ClientEvent> {
        let id = self.issue(Method::Play, |engine, now| engine.play(uri, now))?;
        self.exchange(id).await
    }

    /// Sends `PAUSE` and awaits the response.
    pub async fn pause(&mut self, uri: &str) -> Result<ClientEvent> {
        let id = self.issue(Method::Pause, |engine, now| engine.pause(uri, now))?;
        self.exchange(id).await
    }

    /// Sends `TEARDOWN` and awaits the response.
    pub async fn teardown(&mut self, uri: &str) -> Result<ClientEvent> {
        let id = self.issue(Method::Teardown, |engine, now| engine.teardown(uri, now))?;
        self.exchange(id).await
    }

    /// Sends `GET_PARAMETER` (empty body = liveness ping) and awaits the response.
    pub async fn get_parameter(&mut self, uri: &str, body: &[u8]) -> Result<ClientEvent> {
        let id = self.issue(Method::GetParameter, |engine, now| {
            engine.get_parameter(uri, body, now)
        })?;
        self.exchange(id).await
    }

    /// Sends `ANNOUNCE` carrying `sdp` and awaits the response (RFC 2326
    /// §10.3) — the first request of an RTSP push (`ANNOUNCE` -> `SETUP` ->
    /// [`record`](Self::record)).
    pub async fn announce(&mut self, uri: &str, sdp: &str) -> Result<ClientEvent> {
        let id = self.issue(Method::Announce, |engine, now| {
            engine.announce(uri, sdp, now)
        })?;
        self.exchange(id).await
    }

    /// Sends `RECORD` and awaits the response (RFC 2326 §10.11) — starts the
    /// media push negotiated by a preceding [`announce`](Self::announce) +
    /// [`setup`](Self::setup).
    pub async fn record(&mut self, uri: &str) -> Result<ClientEvent> {
        let id = self.issue(Method::Record, |engine, now| engine.record(uri, now))?;
        self.exchange(id).await
    }

    /// Publishes a stream in one call: `ANNOUNCE` carrying `sdp` (RFC 2326
    /// §10.3), `SETUP` on the track's control URL (`trackID=0` appended to
    /// `url`, Appendix C.1.1) with an interleaved `mode=record` transport
    /// (§12.39), then `RECORD` (§10.11).
    ///
    /// `interleaved_channel` is the RTP channel; RTCP takes the next one, as
    /// [`TransportSpec::rtp_avp_tcp_interleaved`] pairs them. Every request is
    /// sent in that order with `url` as the presentation URI and the control
    /// URL only on `SETUP`, so the sequence a server sees is fixed.
    ///
    /// Fails with [`Error::UnexpectedResponse`] on the first request that is
    /// answered with anything but a 2xx, naming the method, and with
    /// [`Error::InvalidUrl`] for a `url` with no authority to derive the
    /// control URL on.
    pub async fn start_record(
        &mut self,
        url: &url::Url,
        sdp: &str,
        interleaved_channel: u8,
    ) -> Result<()> {
        let clean = broadcast_auth::strip_userinfo(url).map_err(Error::from)?;
        let uri = clean.as_str();
        let control = crate::sdp::control_url(&clean)?;
        let rtcp = interleaved_channel
            .checked_add(1)
            .ok_or(Error::InterleavedChannelExhausted)?;
        let mut spec = TransportSpec::rtp_avp_tcp_interleaved(interleaved_channel, rtcp);
        spec.mode = vec![crate::TransportMode::Record];
        let transport = crate::Transport::single(spec);

        expect_success(Method::Announce, self.announce(uri, sdp).await?)?;
        expect_success(Method::Setup, self.setup(&control, &transport).await?)?;
        expect_success(Method::Record, self.record(uri).await?)?;
        Ok(())
    }

    /// Pulls a stream in one call: `DESCRIBE` (RFC 2326 §10.2), `SETUP` for
    /// each media section with a usable `a=control` (§10.4), then `PLAY` (§10.5).
    ///
    /// Relative `a=control` values resolve against the `Content-Base` of the
    /// DESCRIBE response, else its `Content-Location`, else `url` (Appendix
    /// C.1.1), kept with a trailing slash so a value appends rather than
    /// replaces the last path segment. A media control that crosses
    /// `url`'s authority is not set up and is listed in
    /// [`PlaySession::skipped`]. `PLAY` goes to the session-level `a=control`
    /// (`*` is the base); an absent session-level control, or one on another
    /// authority, leaves `PLAY` on `url`.
    ///
    /// Each track is offered the interleaved pair `first_channel + 2n` /
    /// `first_channel + 2n + 1`; the channel the server answers with is the one
    /// recorded in [`crate::PlayTrack::channel`].
    ///
    /// At most `max_setups` media sections are set up; the rest are listed as over the limit.
    ///
    /// # Errors
    ///
    /// [`Error::UnexpectedResponse`] for the first non-2xx answer,
    /// [`Error::InvalidSdp`] when the body is not UTF-8 or not an SDP,
    /// [`Error::InterleavedChannelExhausted`] when the pairs no longer fit in a
    /// `u8`, and [`Error::InterleavedChannelCollision`] when the server
    /// assigns one channel to two tracks.
    pub async fn start_play(
        &mut self,
        url: &url::Url,
        first_channel: u8,
        max_setups: usize,
    ) -> Result<PlaySession> {
        let clean = broadcast_auth::strip_userinfo(url).map_err(Error::from)?;
        let (status, body) = match self.describe(clean.as_str()).await? {
            crate::client::ClientEvent::Response { status, body, .. } => (status, body),
            other => return Err(Error::UnexpectedEvent { event: other }),
        };
        if !status.is_success() {
            return Err(Error::UnexpectedResponse {
                method: Method::Describe,
                status,
            });
        }
        let sdp = String::from_utf8(body)
            .map_err(|e| Error::InvalidSdp(crate::error::SdpParseError::Utf8(e.to_string())))?;
        let mut plan = crate::PlayPlan::from_describe_limited(
            &clean,
            self.session().content_base(),
            None,
            &sdp,
            first_channel,
            max_setups,
            self.limits.max_sdp_bytes,
        )?;

        let mut refused: Option<StatusCode> = None;
        let mut index = 0usize;
        while index < plan.setups().len() {
            let Some(setup) = plan.setups().get(index) else {
                break;
            };
            let (control, transport) = (setup.control.clone(), setup.transport.clone());
            match self.setup(&control, &transport).await? {
                crate::client::ClientEvent::Response { status, .. } if status.is_success() => {
                    let negotiated = self
                        .driver
                        .engine_mut()
                        .session_mut()
                        .take_negotiated_transport();
                    plan.accept_setup(index, negotiated.as_ref())?;
                    index = index.saturating_add(1);
                }
                crate::client::ClientEvent::Response { status, .. } => {
                    refused = Some(status);
                    plan.refuse_setup(index)?;
                }
                other => return Err(Error::UnexpectedEvent { event: other }),
            }
        }
        if plan.setups().is_empty()
            && let Some(status) = refused
        {
            return Err(Error::UnexpectedResponse {
                method: Method::Setup,
                status,
            });
        }

        match self.play(plan.play_uri()).await? {
            crate::client::ClientEvent::Response { status, .. } if status.is_success() => {}
            crate::client::ClientEvent::Response { status, .. } => {
                return Err(Error::UnexpectedResponse {
                    method: Method::Play,
                    status,
                });
            }
            other => return Err(Error::UnexpectedEvent { event: other }),
        }

        Ok(plan.into_session(sdp))
    }

    /// Sends `payload` as an interleaved (`$`-framed) media packet on `channel`
    /// (§10.12) — the mirror of the server's
    /// [`AsyncRtspServer::send_interleaved`], for an RTSP push that delivers
    /// media interleaved over the control connection. The frame is built by
    /// [`crate::interleaved::InterleavedFrame::new`] and the write is bounded
    /// by [`Timeouts::write`].
    ///
    /// Before the write this drives the push keepalive (see
    /// [`poll_keepalive`](Self::poll_keepalive)) and drains any server→client
    /// bytes already buffered, so a SEND-ONLY pusher that only ever calls this
    /// method still refreshes its session and does not let the peer's
    /// responses/notifications fill the socket buffer (RFC 2326 §12.37).
    ///
    /// **A `Timeout`/cancelled write leaves a partial `$` frame and the connection is dead** —
    /// an interleaved frame cannot be resynchronised mid-flight, so the caller must reconnect
    /// rather than retry.
    pub async fn send_interleaved(&mut self, channel: u8, payload: &[u8]) -> Result<()> {
        self.poll_keepalive().await?;
        self.drain_inbound().await?;
        self.driver
            .engine_mut()
            .send_frame(channel, payload)
            .map_err(|error| self.engine_error(Method::Options, error))?;
        if !self.flush_queued().await? {
            return Err(self.no_answer_error());
        }
        Ok(())
    }

    /// Queue one access unit's RTP packets in `pacer`:
    /// [`RtpSendPacer::push_frame`](buffering_runtime::pacer::RtpSendPacer::push_frame)
    /// plus the pacing decisions it produced
    /// ([`RtpPacingEvent`](buffering_runtime::pacer::RtpPacingEvent)). Queueing
    /// does no I/O and never blocks.
    ///
    /// `send_ts` is the frame's decode timestamp (DTS) rescaled to the RTP
    /// clock, never its RTP timestamp, which steps back on every reordered
    /// frame; `now` is [`pacing_now`] on the adapter's clock.
    ///
    /// # Errors
    /// [`Error::Pacing`] carrying the pacer's refusal (an empty frame, or a
    /// send clock that went back); the queue is unchanged.
    pub fn queue_interleaved_paced<P, const HZ: u32>(
        &mut self,
        pacer: &mut buffering_runtime::pacer::RtpSendPacer<P, HZ>,
        packets: Vec<P>,
        send_ts: u32,
        now: stage::Instant,
    ) -> Result<Vec<buffering_runtime::pacer::RtpPacingEvent>> {
        pacer.push_frame(packets, send_ts, now)?;
        Ok(pacer.take_events())
    }

    /// Write the interleaved media frames (§10.12) due at `now` and return
    /// the next deadline the pacer holds, or `None` when nothing is queued.
    ///
    /// The caller drives pacing with this and never holds the client across a
    /// wait: poll, drop the borrow, sleep on the current monotonic time base
    /// to the returned deadline (or to its next frame), then poll again —
    /// RTCP reads and keepalives keep flowing between polls. The producer
    /// never waits for a whole frame.
    ///
    /// Cancel safety: each due packet is queued with the engine and only then taken from the
    /// pacer, and the frames queued are flushed together. A pump cancelled before a queue
    /// completes leaves the packet in the pacer; one cancelled during the flush has already
    /// taken its packets, which stay queued (a partly written frame included, the write resumes
    /// at its offset) until the next pump completes the flush, so a packet is never sent twice
    /// and never lost.
    ///
    /// # Errors
    /// A write error leaves the connection dead as in
    /// [`send_interleaved`](Self::send_interleaved).
    pub async fn pump_interleaved_paced<P: AsRef<[u8]>, const HZ: u32>(
        &mut self,
        channel: u8,
        pacer: &mut buffering_runtime::pacer::RtpSendPacer<P, HZ>,
        now: stage::Instant,
    ) -> Result<Option<stage::Instant>> {
        if pacer.peek(now).is_some() {
            self.poll_keepalive().await?;
            self.drain_inbound().await?;
        }
        while let Some(packet) = pacer.peek(now) {
            self.driver
                .engine_mut()
                .send_frame(channel, packet.as_ref())
                .map_err(|error| self.engine_error(Method::Options, error))?;
            pacer.take_released();
            self.paced_unflushed = true;
        }
        if self.paced_unflushed {
            if !self.flush_queued().await? {
                return Err(self.no_answer_error());
            }
            self.paced_unflushed = false;
        }
        Ok(pacer.next_deadline())
    }

    /// Drive the RTSP keepalive for a SEND-ONLY pusher: if the session's
    /// keepalive deadline ([`ClientSession::next_deadline`]) has passed, queue the liveness ping
    /// now — a `GET_PARAMETER` (RFC 2326 §10.6). A no-op otherwise. Honours the crate's rule
    /// that **only requests we send** count as keepalive activity (inbound media/responses never
    /// do), and the same half-timeout floor inside `next_deadline`.
    ///
    /// [`send_interleaved`](Self::send_interleaved) calls this automatically;
    /// call it directly from a pusher loop that sends media by any other path
    /// (e.g. a separate RTCP/`send` split), or when the media flow is idle.
    pub async fn poll_keepalive(&mut self) -> Result<()> {
        let now = self.now();
        if let Err(error) = self.driver.engine_mut().keepalive(now) {
            return Err(self.engine_error(Method::Options, error));
        }
        self.absorb_engine_events();
        if self.driver.queued() > 0 || self.driver.engine().queued() > 0 {
            self.flush_queued().await?;
        }
        if let Some(reason) = self.ended.take() {
            return match reason {
                crate::v1::Disconnect::Closed => Ok(()),
                crate::v1::Disconnect::Protocol(error) => Err(error),
                crate::v1::Disconnect::Timeout { what } => Err(Error::Timeout { what }),
                _ => Ok(()),
            };
        }
        Ok(())
    }

    /// Non-blockingly read whatever the peer has already sent (control
    /// responses and interleaved media), applying session state and queueing
    /// media frames — so a send-only pusher keeps the socket drained without
    /// parking on a read.
    ///
    /// A control response that indicates the session is gone — `454 Session
    /// Not Found` (RFC 2326 §11.3.2) — is surfaced as
    /// [`Error::SessionNotFound`]. A read or decode error is kept, not reported here: the next
    /// `recv_interleaved` call returns it as itself.
    ///
    /// At most [`RtspLimits::max_drain_items`](crate::limits::RtspLimits::max_drain_items) items are consumed per call, so a peer that
    /// floods interleaved frames cannot make this loop unbounded — the excess
    /// stays buffered for the next call.
    pub(crate) async fn drain_inbound(&mut self) -> Result<()> {
        for _ in 0..self.limits.max_drain_items {
            let stepped = self.driver.step().now_or_never();
            match stepped {
                None => return Ok(()),
                Some(Ok(Step::Over)) => {
                    self.absorb_engine_events();
                    return self.drained();
                }
                Some(Ok(_)) => {
                    self.absorb_engine_events();
                    self.drained()?;
                }
                Some(Err(fault)) => {
                    self.absorb_engine_events();
                    self.deferred_error = Some(driver_fault(fault, IoContext::Read));
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// Moves what the engine gave into the pusher's queues: media and damage to
    /// `pending_media` (bounded), a `454 Session Not Found` response is surfaced as the error,
    /// anything else is dropped (a pusher has no request to correlate).
    fn drained(&mut self) -> Result<()> {
        let mut error = None;
        while let Some(event) = self.pending_events.pop_front() {
            match event {
                ClientEvent::Response {
                    method,
                    status: StatusCode::SessionNotFound,
                    ..
                } => error = Some(Error::SessionNotFound { method }),
                ClientEvent::Response { .. } | ClientEvent::ServerRequest { .. } => {}
                ClientEvent::MediaData { .. } | ClientEvent::Damage(_) => self.push_media(event),
                ClientEvent::AuthRetry { .. } => {}
            }
        }
        match error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Receives the next interleaved media frame ([`ClientEvent::MediaData`])
    /// or the damage report about it ([`ClientEvent::Damage`]), driving the
    /// socket until one is available (§10.12).
    ///
    /// The two come in wire order, so a report for junk between frames is
    /// returned before the frame that follows the junk.
    ///
    /// Returns `Ok(None)` if the peer closes the connection cleanly before a
    /// frame arrives. Any control responses interleaved with media are consumed
    /// and their state transitions applied, but not returned here.
    ///
    /// While waiting, a keepalive is sent at half the session
    /// timeout ([`ClientSession::next_deadline`]), so an idle-but-healthy
    /// stream does not lose its session.
    pub async fn recv_interleaved(&mut self) -> Result<Option<ClientEvent>> {
        enum Woke {
            Frame(Result<Option<ClientEvent>>),
            Keepalive,
        }
        loop {
            if let Some(event) = self.pending_media.pop_front() {
                return Ok(Some(event));
            }
            let deadline = self
                .driver
                .engine()
                .session()
                .next_deadline()
                .map(|due| self.driver.deadline(due));
            let woke = {
                let next = self.next_event_by(self.idle_deadline);
                tokio::pin!(next);
                match deadline {
                    Some(d) => tokio::select! {
                        r = &mut next => Woke::Frame(r),
                        _ = tokio::time::sleep_until(d) => Woke::Keepalive,
                    },
                    None => Woke::Frame(next.await),
                }
            };
            match woke {
                Woke::Frame(r) => match r? {
                    None if self.driver.engine().session().has_buffered_input() => {
                        return Err(io_err(
                            IoContext::Read,
                            std::io::Error::new(
                                std::io::ErrorKind::UnexpectedEof,
                                "peer closed connection mid-message",
                            ),
                        ));
                    }
                    None => return Ok(None),
                    Some(ClientEvent::Damage(damage)) if is_cut_off(&damage) => {
                        return Err(io_err(
                            IoContext::Read,
                            std::io::Error::new(
                                std::io::ErrorKind::UnexpectedEof,
                                "peer closed connection mid-message",
                            ),
                        ));
                    }
                    Some(ev @ (ClientEvent::MediaData { .. } | ClientEvent::Damage(_))) => {
                        return Ok(Some(ev));
                    }
                    Some(_) => {}
                },
                Woke::Keepalive => {
                    let now = self.now();
                    if let Err(error) = self.driver.engine_mut().keepalive(now) {
                        return Err(self.engine_error(Method::Options, error));
                    }
                    self.absorb_engine_events();
                    if self.driver.queued() > 0 || self.driver.engine().queued() > 0 {
                        self.flush_queued().await?;
                    }
                }
            }
        }
    }
}
#[cfg(feature = "tls")]
impl AsyncRtspClient<crate::tls::TlsClientStream<TcpStream>> {
    /// Connects an `rtsps://` (TLS) client to `addr`, verifying the server
    /// against `tls` and presenting `server_name` for SNI/cert validation.
    ///
    /// For the public-CA default trust store use
    /// [`TlsClientConfig::platform_roots`](crate::tls::TlsClientConfig::platform_roots). For a
    /// self-signed camera cert, name that cert in
    /// [`TlsRoots::Certificates`](crate::tls::TlsRoots::Certificates). For the `rtsps` default
    /// port use `(host, RTSPS_DEFAULT_PORT)`.
    pub async fn connect_tls<A: tokio::net::ToSocketAddrs>(
        addr: A,
        server_name: &str,
        tls: &crate::tls::TlsClientConfig,
        config: RtspClientIoConfig,
    ) -> Result<Self> {
        let addr = addr;
        connect_tls_via(
            async move {
                TcpStream::connect(addr)
                    .await
                    .map_err(|e| io_err(IoContext::Connect, e))
            },
            server_name,
            tls,
            config,
        )
        .await
    }
}

/// TLS client setup over any dialled transport: `connect` bounds the dial,
/// `handshake` the TLS handshake. Generic so the bounds are testable without a network.
#[cfg(feature = "tls")]
async fn connect_tls_via<T>(
    dial: impl std::future::Future<Output = Result<T>>,
    server_name: &str,
    tls: &crate::tls::TlsClientConfig,
    config: RtspClientIoConfig,
) -> Result<AsyncRtspClient<crate::tls::TlsClientStream<T>>>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    let timeouts = config.timeouts;
    let tcp = bounded(timeouts.connect, "connect", dial).await?;
    let stream = bounded(
        timeouts.handshake,
        "handshake",
        crate::tls::connect(tcp, server_name, tls),
    )
    .await?;
    Ok(AsyncRtspClient::from_stream(stream, config))
}

// ===========================================================================
// Server
// ===========================================================================

/// An async RTSP server connection that owns a socket and drives the RTSP 1.0 server engine
/// ([`crate::v1::Server`]) through [`broadcast_net::driver::Driver`].
///
/// Reads requests off the socket, the engine answers them and the adapter writes the response
/// bytes back and returns the events. Every awaited IO is bounded by [`Timeouts`].
///
/// Both constructors, [`from_stream`](Self::from_stream) (an accepted plain
/// or TLS stream; [`from_stream` (plain TCP)](AsyncRtspServer::<TcpStream>::from_stream)
/// takes it without one) and [`accept_tls`](Self::accept_tls) (an `rtsps://`
/// server), take an [`RtspServerConfig`]. A default config's session takes its
/// ids from the OS random source; when that is unavailable the `SETUP` that
/// needs an id fails with [`Error::RandomSource`].
#[derive(Debug)]
pub struct AsyncRtspServer<S> {
    driver: broadcast_net::driver::Driver<S, crate::v1::Server>,
    timeouts: Timeouts,
    first_request_seen: bool,
    /// Events the engine gave that wait to be handed out: one request's (or one frame's) batch.
    ready: VecDeque<ServerEvent>,
    /// The connection ended; the engine's reason.
    ended: Option<crate::v1::Disconnect>,
}

#[cfg(feature = "tls")]
impl AsyncRtspServer<crate::tls::TlsServerStream<TcpStream>> {
    /// Performs the TLS handshake over an accepted TCP connection (an
    /// `rtsps://` server), then wraps the TLS stream with a fresh session.
    ///
    /// `handshake` of the config's [`Timeouts`] bounds the TLS handshake.
    pub async fn accept_tls(
        stream: TcpStream,
        tls: &crate::tls::TlsServerConfig,
        config: RtspServerConfig,
    ) -> Result<Self> {
        accept_tls_via(stream, tls, config).await
    }
}

/// TLS server setup over any accepted transport; `handshake` bounds the handshake.
#[cfg(feature = "tls")]
async fn accept_tls_via<T>(
    stream: T,
    tls: &crate::tls::TlsServerConfig,
    config: RtspServerConfig,
) -> Result<AsyncRtspServer<crate::tls::TlsServerStream<T>>>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    let tls = bounded(
        config.timeouts.handshake,
        "handshake",
        crate::tls::accept(stream, tls),
    )
    .await?;
    AsyncRtspServer::from_stream(tls, config)
}

impl<S> AsyncRtspServer<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    /// Wraps an already-connected stream (plain or TLS) with `config`.
    pub fn from_stream(stream: S, config: RtspServerConfig) -> Result<Self> {
        let timeouts = config.timeouts;
        let mut engine = crate::v1::Server::new(config, engine_timings(), engine_bounds())?;
        let _ = engine.on_connected(stage::Instant::ZERO);
        Ok(AsyncRtspServer {
            driver: broadcast_net::driver::Driver::new(
                stream,
                engine,
                broadcast_net::driver::DriverConfig::for_profile(PROFILE)
                    .with_write(timeouts.write),
            ),
            timeouts,
            first_request_seen: false,
            ready: VecDeque::new(),
            ended: None,
        })
    }

    /// The timeouts this adapter applies.
    pub fn timeouts(&self) -> Timeouts {
        self.timeouts
    }

    /// The current session state.
    pub fn state(&self) -> crate::SessionState {
        self.driver.engine().state()
    }

    /// The allocated session id, once a SETUP has been handled.
    pub fn session_id(&self) -> Option<crate::SessionId> {
        self.driver.engine().session_id()
    }

    /// Mutable access to the underlying stream, for writing raw bytes (e.g.
    /// deliberately fragmenting an interleaved frame, or sending several frames
    /// back-to-back) alongside the framed [`send_interleaved`](Self::send_interleaved)
    /// helper.
    pub fn stream_mut(&mut self) -> &mut S {
        self.driver.stream_mut()
    }

    /// Drains the engine's events into `ready`: the session's events and damage as they are; the
    /// end of the connection into `ended`.
    fn absorb_engine_events(&mut self) {
        while let Some(event) = self.driver.engine_mut().next_event() {
            match event {
                crate::v1::ServerEvent::Session(event) => self.ready.push_back(event),
                crate::v1::ServerEvent::Damage(_) => {}
                crate::v1::ServerEvent::Disconnected(disconnect) => self.ended = Some(disconnect),
            }
        }
    }

    /// Pops the next batch out of `ready`: one request's events (up to its `RequestAccepted` or
    /// `MethodNotValid`, with any `SessionSetup` that came before), or one interleaved frame as
    /// `MediaData`.
    fn take_batch(&mut self) -> Option<Vec<ServerEvent>> {
        let first = self.ready.front()?;
        if let ServerEvent::MediaData { .. } = first {
            return self.ready.pop_front().map(|event| vec![event]);
        }
        let mut batch = Vec::new();
        while let Some(event) = self.ready.pop_front() {
            let ends = matches!(
                event,
                ServerEvent::RequestAccepted { .. } | ServerEvent::MethodNotValid { .. }
            );
            batch.push(event);
            if ends {
                break;
            }
        }
        Some(batch)
    }

    /// Writes what the engine queued, bounded by `timeouts.write`; reads what the peer sends
    /// meanwhile. `Ok(false)` when the connection ended.
    async fn flush_queued(&mut self) -> Result<bool> {
        let deadline = tokio::time::Instant::now() + self.timeouts.write;
        loop {
            if self.driver.queued() == 0 && self.driver.engine().queued() == 0 {
                self.absorb_engine_events();
                return Ok(self.ended.is_none());
            }
            match tokio::time::timeout_at(deadline, self.driver.flush()).await {
                Err(_) => return Err(Error::Timeout { what: "write" }),
                Ok(Err(fault)) => return Err(driver_fault(fault, IoContext::Socket)),
                Ok(Ok(closed)) => {
                    self.absorb_engine_events();
                    if closed {
                        return Ok(self.ended.is_none());
                    }
                }
            }
        }
    }

    /// The end of the connection, taken once.
    fn ended_error(&mut self) -> Ended {
        match self.ended.take() {
            None => Ended::Open,
            Some(crate::v1::Disconnect::Closed) => Ended::Closed,
            Some(crate::v1::Disconnect::Protocol(error)) => Ended::Failed(error),
            Some(crate::v1::Disconnect::Timeout { what }) => Ended::Failed(Error::Timeout { what }),
            Some(crate::v1::Disconnect::SessionTimeout) => Ended::Failed(io_err(
                IoContext::Read,
                std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "the server's RTSP session timed out",
                ),
            )),
            Some(_) => Ended::Closed,
        }
    }

    /// Reads the next complete request or interleaved frame, handling a
    /// request (the engine answers it, the adapter writes the answer back) and returning the
    /// produced events, or surfacing an interleaved `$`-frame as
    /// [`ServerEvent::MediaData`].
    ///
    /// The FIRST call on a connection waits at most [`Timeouts::handshake`]
    /// for a complete request; later calls wait at most
    /// [`Timeouts::read_idle`]. A frame must complete inside that single
    /// deadline, so a client dripping bytes cannot hold the connection forever.
    ///
    /// Cancel-safe: dropping the future while the response is being written
    /// loses neither the response bytes nor the events; the next call finishes
    /// the write and returns them.
    ///
    /// Returns `Ok(None)` when the peer closes the connection cleanly before a
    /// full request or frame arrives.
    pub async fn next_request(&mut self) -> Result<Option<Vec<ServerEvent>>> {
        let limit = if self.first_request_seen {
            self.timeouts.read_idle
        } else {
            self.timeouts.handshake
        };
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let flushed = self.flush_queued().await?;
            if let Some(batch) = self.take_batch() {
                self.first_request_seen = true;
                return Ok(Some(batch));
            }
            match self.ended_error() {
                Ended::Failed(error) => return Err(error),
                Ended::Closed => return Ok(None),
                Ended::Open => {}
            }
            if !flushed {
                return Ok(None);
            }
            match tokio::time::timeout_at(deadline, self.driver.step()).await {
                Err(_) => return Err(Error::Timeout { what: "read" }),
                Ok(Err(fault)) => return Err(driver_fault(fault, IoContext::Read)),
                Ok(Ok(_)) => {
                    self.absorb_engine_events();
                }
            }
        }
    }

    /// Sends an interleaved (`$`-framed) media frame to the client on `channel`
    /// (§10.12), e.g. an RTP or RTCP packet during PLAY.
    pub async fn send_interleaved(&mut self, channel: u8, payload: &[u8]) -> Result<()> {
        self.driver
            .engine_mut()
            .send_frame(channel, payload)
            .map_err(|error| match error {
                crate::v1::EngineError::Session(error) => error,
                _ => match error {
                    crate::v1::EngineError::QueueFull { .. } => io_err(
                        IoContext::Socket,
                        std::io::Error::new(
                            std::io::ErrorKind::WouldBlock,
                            "the write queue is full",
                        ),
                    ),
                    _ => Error::MethodNotValidInState {
                        method: Method::Options,
                        state: self.state(),
                    },
                },
            })?;
        if !self.flush_queued().await? {
            match self.ended_error() {
                Ended::Failed(error) => return Err(error),
                Ended::Closed => {
                    return Err(io_err(
                        IoContext::Socket,
                        std::io::Error::new(
                            std::io::ErrorKind::ConnectionAborted,
                            "the connection ended",
                        ),
                    ));
                }
                Ended::Open => {}
            }
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "tls"))]
mod tls_timeout_tests {
    //! The rtsps connect / handshake bounds (review: untested). Paused virtual time over
    //! in-memory pipes; the peer is alive but silent.
    use super::*;
    use crate::tls::{TlsClientConfig, TlsIdentity, TlsServerConfig};
    use tokio::io::{DuplexStream, duplex};

    fn timeouts() -> Timeouts {
        Timeouts::for_profile(broadcast_core::Profile::Headend)
            .with_connect(Duration::from_secs(3))
            .with_handshake(Duration::from_secs(4))
            .with_read_idle(Duration::from_secs(30))
            .with_write(Duration::from_secs(10))
    }

    /// Virtual-time hang guard: a missing bound fails instead of hanging the run.
    async fn guard<F: std::future::Future>(f: F) -> F::Output {
        tokio::time::timeout(Duration::from_secs(60), f)
            .await
            .expect("the connect/handshake bound did not fire")
    }

    fn server_config() -> TlsServerConfig {
        TlsServerConfig::new(TlsIdentity::new(
            vec![test_fixtures::read("tls/localhost-cert.der")],
            test_fixtures::read("tls/localhost-key.der"),
        ))
    }

    #[tokio::test(start_paused = true)]
    async fn a_dial_that_never_completes_times_out_at_connect() {
        let r = guard(connect_tls_via::<DuplexStream>(
            std::future::pending(),
            "localhost",
            &TlsClientConfig::platform_roots(),
            RtspClientIoConfig::new(crate::test_support::session(), timeouts()),
        ))
        .await;
        assert!(
            matches!(r, Err(Error::Timeout { what: "connect" })),
            "{:?}",
            r.err()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_server_times_out_the_client_tls_handshake() {
        let (client_io, _server_io) = duplex(4096);
        let r = guard(connect_tls_via(
            async { Ok(client_io) },
            "localhost",
            &TlsClientConfig::platform_roots(),
            RtspClientIoConfig::new(crate::test_support::session(), timeouts()),
        ))
        .await;
        assert!(
            matches!(r, Err(Error::Timeout { what: "handshake" })),
            "{:?}",
            r.err()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_client_times_out_the_server_tls_handshake() {
        let (_client_io, server_io) = duplex(4096);
        let r = guard(accept_tls_via(
            server_io,
            &server_config(),
            RtspServerConfig::new(crate::test_support::limits(), timeouts()),
        ))
        .await;
        assert!(
            matches!(r, Err(Error::Timeout { what: "handshake" })),
            "{:?}",
            r.err()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_silent_peer_handshake_bound_is_the_configured_four_seconds() {
        let (client_io, _server_io) = duplex(4096);
        let start = tokio::time::Instant::now();
        let r = guard(connect_tls_via(
            async { Ok(client_io) },
            "localhost",
            &TlsClientConfig::platform_roots(),
            RtspClientIoConfig::new(crate::test_support::session(), timeouts()),
        ))
        .await;
        assert!(matches!(r, Err(Error::Timeout { what: "handshake" })));
        assert_eq!(
            start.elapsed(),
            Duration::from_secs(4),
            "the handshake bound is the configured one, not the default"
        );
    }
}

fn expect_success(method: Method, event: ClientEvent) -> Result<()> {
    match event {
        ClientEvent::Response { status, .. } if status.is_success() => Ok(()),
        ClientEvent::Response { status, .. } => Err(Error::UnexpectedResponse { method, status }),
        other => Err(Error::UnexpectedEvent { event: other }),
    }
}

#[cfg(test)]
mod tests {
    use crate::SessionIdSource;

    #[test]
    fn the_os_random_id_source_varies() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..100 {
            seen.insert(
                SessionIdSource::default()
                    .next_id(0)
                    .expect("OS random source")
                    .value(),
            );
        }
        assert!(
            seen.len() > 90,
            "the OS id source did not vary: {}",
            seen.len()
        );
    }
}
