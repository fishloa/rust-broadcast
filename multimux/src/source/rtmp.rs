//! RTMP push ingest source (issue #738; ported onto `media_plane::ingress`'s
//! [`Listener`] trait at issue #805 task 4 — the last of the nine input
//! kinds to move onto the driver-backed architecture; see this crate's
//! CHANGELOG and `docs/superpowers/specs/2026-07-26-media-plane-architecture.md`
//! §8 for why RTMP was deliberately left on the old `SourceConnector` path
//! until every other kind (and the registry reconciliation it depends on)
//! was already proven).
//!
//! # Why `Listener`, not `Dialer`
//!
//! Every other source in this module dials out. RTMP is the opposite: it
//! binds a listen port and *accepts* inbound publishers, which is exactly
//! what [`media_plane::ingress::Listener`] models — `poll_accept() ->
//! Result<Option<Session>>`, a non-blocking poll so
//! [`media_plane::ingress::ListenDriver`] can admit and drive up to
//! `max_sessions` connections **concurrently**.
//!
//! # Bridging a blocking-async `accept()` into a non-blocking `poll_accept()`
//!
//! `rtmp_runtime::io::AsyncRtmpServer::accept` is `pub async fn accept(&self)
//! -> io::Result<RtmpConnection>` — a blocking `.await`, no `try_accept`
//! variant. `RtmpRoute::ensure_infra` (private) bridges it with an
//! **accept-pump task**: spawned once (alongside the listen bind — see
//! "Bind once" below), it loops `server.accept().await` and sends each
//! accepted [`RtmpConnection`] into a bounded [`tokio::sync::mpsc`] channel;
//! `RtmpListener::poll_accept` drains it with `try_recv()` — `Empty` maps to
//! `Ok(None)`, which [`Listener::poll_accept`]'s own contract spells out as
//! "nothing waiting right now", not an error or end-of-input.
//!
//! # Why `RtmpIngestSession` isn't fed raw bytes
//!
//! Every other byte-stream `IngestSession` in this crate states `type In<'a>
//! = &'a [u8]` and does its own wire-protocol parsing inside `feed`. RTMP
//! does not, because [`RtmpConnection::next_events`] already **is** the
//! read-parse-reply cycle: it reads a socket chunk, drives the sans-IO
//! `rtmp_runtime::server::ServerSession` internally, writes whatever reply
//! bytes that produced straight back to the socket, and only then hands back
//! the resulting [`ServerEvent`]s. There is no raw `TcpStream` to extract
//! from an already-constructed `RtmpConnection` (its fields are private —
//! deliberately, since a caller reimplementing the read/reply loop over its
//! socket would just be recreating what `next_events` already does), so
//! [`RtmpIngestSession`] instead states `type In<'a> = &'a [ServerEvent]`:
//! [`run_rtmp`]'s own per-session task awaits `next_events()` (the genuinely
//! async, I/O-performing half) and hands the resulting events to
//! [`Stage::feed`] (the sans-IO translation half, no different in kind from
//! any other session's byte-parsing `feed`, just parsing pre-parsed events
//! instead of bytes). [`IngestSession::poll_transmit`] is therefore never
//! overridden here (its `None` default is exactly right): every reply RTMP
//! needs is already written by `next_events` itself before this session ever
//! sees the events it produced.
//!
//! Because `Stage::In` isn't `&[u8]`, [`media_plane::ingress::ListenDriver`]'s
//! own `feed`/`on_deadline`/`finish` convenience wrappers (pinned to `&[u8]`)
//! don't fit; [`run_rtmp`] instead uses `ListenDriver::driver_mut`/`driver`/
//! `reap_if_terminal` (added alongside this port — see that method's own doc
//! in `media-plane/src/ingress/mod.rs` for why).
//!
//! # Why listener mode *is* a `Listener` here, unlike SRT
//!
//! `multimux::source::srt`'s module doc has a whole section, "Why listener
//! mode is not a `Listener` yet", explaining that `SrtListener::accept` takes
//! `&mut self` (so it cannot be shared without a `Mutex`) and — the harder
//! blocker — the listener and *every* accepted connection share one
//! `UdpSocket`, making "accept another while N are live" a demultiplexing
//! problem inside `srt-runtime` itself, not a `multimux` concern at all.
//! **Neither applies to RTMP**: `AsyncRtmpServer::accept` takes `&self` (so
//! the server can be `Arc`-shared across the accept-pump task and this
//! module without any additional locking), and each accepted connection owns
//! its own `TcpStream` — concurrent accept is not a demultiplexing problem
//! here, it is exactly what `AsyncRtmpServer`/`RtmpConnection` were already
//! built to support. The blocker SRT's doc describes is specific to
//! `srt-runtime`'s current public API, not a general objection to a push
//! source implementing `Listener` — RTMP is the proof.
//!
//! # This fixes a real, documented defect
//!
//! Before this port, `crate::origin::supervisor::supervise` awaited
//! `RtmpSource::connect()` **sequentially** against a bind-once, reused
//! listener: a publisher that completed the handshake and then went idle
//! (never sending a media tag, or going silent mid-stream) held `connect()`/
//! `next_samples()` open for up to its own timeout, and because `supervise`
//! never called `connect()` again until that one call returned, **no other
//! publisher could be accepted in the meantime** — one stalled connection
//! wedged the entire route (`#738 T11b review, Critical`; previously
//! mitigated only by `Timeouts` eventually giving up on that one
//! connection). [`run_rtmp`]'s `ListenDriver` admits and drives up to
//! `max_sessions` sessions **concurrently** — each session's read is its own
//! independent `tokio` task that owns its connection and hands outcomes to the
//! route's publisher over a bounded channel, so one stalled publisher's task
//! simply waits on its socket while every other session's task keeps reading,
//! even while the publisher is busy segmenting. See this module's
//! `second_publisher_is_served_while_first_is_stalled_at_handshake` test.
//!
//! # Preserved behaviours (unchanged by this port)
//!
//! - **Bind once, reuse until the pump ends.** `RtmpRoute::ensure_infra`
//!   binds the listen socket lazily and spawns the accept-pump task once;
//!   every subsequent [`run_rtmp`] call (a new attempt from
//!   `crate::origin::supervisor::supervise_driver`) reuses the same bound
//!   socket and pump — never a `:1935` re-bind race against the supervisor's
//!   backoff loop. A transient `accept()` error never ends the pump; if the
//!   pump does end, the next call rebinds rather than reusing a receiver
//!   nothing feeds.
//! - **`Established` gates on the first `Sample`, not the first
//!   `TrackAdded`.** FLV carries no PMT-style "this many tracks are coming"
//!   declaration (see [`transmux::flv_stream`]'s module doc, "No
//!   `TracksResolved`"), so [`RtmpIngestSession`] leans on that module's own
//!   documented **ordering assumption** (Annex E: a track's AVC/AAC
//!   sequence-header tag always precedes that track's media tags) and waits
//!   for the first [`transmux::DemuxEvent::Sample`] before announcing
//!   [`SessionEvent::NewProgram`]/[`SessionEvent::Established`] — exactly
//!   what [`SessionEvent::Established`]'s own doc in `media-plane`
//!   prescribes, naming RTMP as this case verbatim ("gating on the first
//!   `DemuxEvent::Sample`, exactly as those docs suggest"). The gate is
//!   [`ProgramTracker`]'s deferred establishment: the read batch that carries
//!   the first sample announces every track declared by the end of that
//!   batch; a track declared in a later batch is ignored.
//! - **The first sample is never dropped.** Every [`DemuxEvent::Sample`]
//!   observed *before* the first-sample gate fires is held by the tracker
//!   and re-emitted as [`SessionEvent::Sample`]
//!   immediately after the [`SessionEvent::NewProgram`]/[`SessionEvent::Established`]
//!   pair that same `feed` call produces — nothing observed during
//!   establishment is silently discarded. See this module's
//!   `first_sample_observed_during_establishment_is_not_dropped` test.
//! - **Timeouts still bound reads.** [`Timeouts::read_idle`] wraps every
//!   [`RtmpConnection::next_events`] call (`with_timeouts`, mirroring every
//!   other source in this module); on expiry that session is ended (treated
//!   the same as a clean EOF — see `read_one`'s doc for why the exact
//!   `HealthState` distinction from a genuine transport error isn't
//!   preserved, only the "reads don't hang forever" property), freeing its
//!   `max_sessions` slot for the next publisher.

#[cfg(all(test, feature = "whip", feature = "whep"))]
use crate::route::RouteConfig;
use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

#[cfg(all(test, feature = "whip", feature = "whep"))]
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{self, Demand, Stage};
use rtmp_runtime::io::{AcceptedRtmpConnection, AsyncRtmpServer, RtmpConnection, RtmpServerConfig};
use rtmp_runtime::server::ServerEvent;
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use tokio::task::JoinSet;
#[cfg(all(test, feature = "whip", feature = "whep"))]
use transmux::pipeline::{Sample, TrackSpec};
use transmux::{DemuxEvent, StreamingFlvDemux};

use media_plane::ingress::{
    AdmittedDriver, HandshakePolicy, IngestSession, ListenDriver, Listener, ProgramId,
    SessionEvent, SessionId,
};
use media_plane::trunk::TrunkConfig;
use media_plane::ts_session::ProgramTracker;

use crate::error::{MultimuxError, Result};
use crate::route::RouteHandle;
use crate::source::{DriverProgress, Source, Timeouts};

/// Default cap on concurrently admitted RTMP publishers per route
/// ([`Listener::max_sessions`]) — generous for a single origin's worth of
/// cameras/encoders while still bounding a flood of inbound TCP connections
/// (the same class of unbounded-allocation vector `media_plane::ingress`'s
/// own `max_sessions`/`max_programs` docs describe).
pub const DEFAULT_RTMP_MAX_SESSIONS: usize = 16;

/// Target duration, part target and window of the harness route a test-seams
/// load driver runs.
#[cfg(all(test, feature = "whip", feature = "whep"))]
const HARNESS_TARGET_DURATION: Duration = Duration::from_secs(1);
#[cfg(all(test, feature = "whip", feature = "whep"))]
const HARNESS_PART_TARGET: Duration = Duration::from_millis(500);
#[cfg(all(test, feature = "whip", feature = "whep"))]
const HARNESS_WINDOW_SEGMENTS: usize = 8;

/// Ring slots of the harness `Trunk`.
#[cfg(all(test, feature = "whip", feature = "whep"))]
const HARNESS_TIMED_SLOTS: usize = 64;
#[cfg(all(test, feature = "whip", feature = "whep"))]
const HARNESS_SPARSE_SLOTS: usize = 16;
#[cfg(all(test, feature = "whip", feature = "whep"))]
const HARNESS_SEGMENT_SLOTS: usize = 8;
#[cfg(all(test, feature = "whip", feature = "whep"))]
const HARNESS_EVENT_SLOTS: usize = 8;
#[cfg(all(test, feature = "whip", feature = "whep"))]
const HARNESS_PART_SLOTS: usize = 8;

/// Bound on the accept-pump task's channel — see [`RtmpRoute::ensure_infra`].
/// A publisher that completes its TCP handshake is queued here until
/// [`RtmpListener::poll_accept`] drains it (whether or not a `max_sessions`
/// slot is free); this is *separate* from `max_sessions` (which bounds
/// concurrently **admitted** sessions) and exists so a burst of connects
/// arriving faster than they're drained cannot grow this channel without
/// bound.
const ACCEPT_QUEUE_CAPACITY: usize = 32;

/// Read outcomes one session may have queued for the route's publisher before
/// its read task waits.
const OUTCOMES_PER_SESSION: usize = 4;

/// The bind-once, reuse-forever infrastructure [`RtmpRoute::ensure_infra`]
/// builds exactly once and every [`run_rtmp`] attempt shares — see the
/// module doc's "Bind once" note.
struct RtmpInfra {
    /// Shared with every `run_rtmp` attempt via `Arc`; guarded by a
    /// synchronous [`Mutex`] (never held across an `.await`) so
    /// [`RtmpListener::poll_accept`] — which [`Listener::poll_accept`]
    /// requires to be non-blocking — can `try_recv()` without an executor
    /// bridge.
    accept_rx: Arc<Mutex<mpsc::Receiver<AcceptedRtmpConnection>>>,
    /// Fired whenever the accept pump has queued a connection, so the drive
    /// loop admits it immediately instead of waiting out a fixed poll
    /// interval (defect 2: a steady read load starved the sleep-poll arm).
    admit_notify: Arc<tokio::sync::Notify>,
    /// Live admitted-session count (not monotonic — decremented on reap).
    session_count: Arc<AtomicUsize>,
    /// Monotonic total of sessions ever admitted (a session reaped for an
    /// invalid early handshake is still "accepted" for defect-2 purposes).
    admitted_total: Arc<AtomicUsize>,
    /// A SEPARATE wake for the test observer of `admitted_total` (I9): the
    /// drive loop never waits on it, so a test's bounded wait can never steal
    /// the loop's own `admit_notify` permit (or vice versa).
    admit_count_notify: Arc<tokio::sync::Notify>,
    /// Tracks the accept-pump task so `Drop` can cancel and drain it
    /// (defect 3: an untracked pump leaked a bound listen socket).
    tracker: tokio_util::task::TaskTracker,
    cancel: tokio_util::sync::CancellationToken,
    /// Set by the accept pump as it ends, so the next [`RtmpRoute::ensure_infra`]
    /// rebinds instead of reusing a listener whose pump is gone.
    dead: Arc<AtomicBool>,
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    local_addr: std::net::SocketAddr,
}

impl Drop for RtmpInfra {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.tracker.close();
    }
}

/// How [`RtmpRoute::ensure_infra`] obtains accepted publishers: the runtime's
/// own bound server, or a caller-supplied listener the runtime does not own
/// (its `AsyncRtmpServer` has no constructor from one).
enum RtmpAcceptor {
    Server(Arc<AsyncRtmpServer>),
    Listener {
        listener: Arc<tokio::net::TcpListener>,
        config: Box<RtmpServerConfig>,
    },
}

impl RtmpAcceptor {
    async fn accept(&self) -> std::io::Result<AcceptedRtmpConnection> {
        match self {
            RtmpAcceptor::Server(server) => server.accept().await,
            RtmpAcceptor::Listener { listener, config } => {
                let (stream, peer) = listener.accept().await?;
                Ok(AcceptedRtmpConnection::new(
                    RtmpConnection::from_stream(stream, (**config).clone()),
                    peer,
                ))
            }
        }
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    fn local_addr(&self) -> std::io::Result<std::net::SocketAddr> {
        match self {
            RtmpAcceptor::Server(server) => server.local_addr(),
            RtmpAcceptor::Listener { listener, .. } => listener.local_addr(),
        }
    }
}

/// An RTMP push-ingest route: binds `listen` once and accepts publishers
/// against it, gated by an optional `app`/`stream_key` (see
/// [`Self::with_app`]/[`Self::with_stream_key`]). Replaces the pre-#805
/// task-4 `RtmpSource`; [`run_rtmp`] is the new, `Listener`-backed drive loop.
pub struct RtmpRoute {
    name: String,
    listen: String,
    /// A caller-supplied, already-bound listener. `None` binds `listen` on
    /// first use.
    prebound: Mutex<Option<tokio::net::TcpListener>>,
    app: Option<String>,
    stream_key: Option<String>,
    timeouts: Timeouts,
    max_sessions: usize,
    /// Bind-once, reuse-forever until the accept pump ends — see the module
    /// doc.
    infra: AsyncMutex<Option<Arc<RtmpInfra>>>,
}

/// Manual `Debug` (rather than `#[derive(Debug)]`), mirroring
/// [`crate::source::ts_http::TsHttpRoute`]'s: `stream_key` is redacted even
/// though it's a shared secret rather than a password, for the same reason
/// — it should never turn up verbatim in a log line.
impl std::fmt::Debug for RtmpRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RtmpRoute")
            .field("name", &self.name)
            .field("listen", &self.listen)
            .field("app", &self.app)
            .field("stream_key", &self.stream_key.as_ref().map(|_| "***"))
            .field("max_sessions", &self.max_sessions)
            .finish()
    }
}

impl RtmpRoute {
    /// Build a route listening on `listen` (e.g. `"0.0.0.0:1935"`, or
    /// `"127.0.0.1:0"` for an ephemeral test port).
    pub fn new(name: impl Into<String>, listen: impl Into<String>) -> Self {
        RtmpRoute {
            name: name.into(),
            listen: listen.into(),
            prebound: Mutex::new(None),
            app: None,
            stream_key: None,
            timeouts: crate::source::default_timeouts(),
            max_sessions: DEFAULT_RTMP_MAX_SESSIONS,
            infra: AsyncMutex::new(None),
        }
    }

    /// Build a route over an already-bound listener, so a caller that must
    /// know the port before the route starts (a test) does not have to
    /// reserve one and race to re-bind it. `rtmp-runtime`'s
    /// [`AsyncRtmpServer`] exposes only `bind`, so the pre-bound listener is
    /// accepted here instead.
    pub fn with_listener(name: impl Into<String>, listener: tokio::net::TcpListener) -> Self {
        let listen = listener
            .local_addr()
            .map(|addr| addr.to_string())
            .unwrap_or_else(|_| "127.0.0.1:0".to_string());
        RtmpRoute {
            name: name.into(),
            listen,
            prebound: Mutex::new(Some(listener)),
            app: None,
            stream_key: None,
            timeouts: crate::source::default_timeouts(),
            max_sessions: DEFAULT_RTMP_MAX_SESSIONS,
            infra: AsyncMutex::new(None),
        }
    }

    /// Overrides the default [`Timeouts`]: `connect` bounds how long a
    /// still-establishing session (no `Sample` observed yet) may sit before
    /// [`HandshakePolicy::establish_by`] reaps it; `read` bounds every
    /// individual [`RtmpConnection::next_events`] call.
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Requires the publisher's `connect` `app` name to match exactly, if
    /// set — enforced by [`RtmpIngestSession::feed`] once the first
    /// `Connected { app }` event arrives.
    #[must_use]
    pub fn with_app(mut self, app: Option<String>) -> Self {
        self.app = app;
        self
    }

    /// Requires the publisher's `publish` stream key to match exactly, if
    /// set — passed straight through as
    /// [`rtmp_runtime::server::RtmpServerConfig::expected_stream_key`], so a mismatched key is
    /// rejected by the sans-IO session itself (`NetStream.Publish.BadName`)
    /// before this source ever sees a `Publish`/`Media` event.
    #[must_use]
    pub fn with_stream_key(mut self, stream_key: Option<String>) -> Self {
        self.stream_key = stream_key;
        self
    }

    /// Overrides [`DEFAULT_RTMP_MAX_SESSIONS`] — the [`Listener::max_sessions`]
    /// bound.
    #[must_use]
    pub fn with_max_sessions(mut self, max_sessions: usize) -> Self {
        self.max_sessions = max_sessions;
        self
    }

    /// The address the route's listen socket is actually bound to, binding it
    /// first if needed — a test hands this to its publisher instead of
    /// reserving a port and racing to re-bind it.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) async fn bound_addr(&self) -> Result<std::net::SocketAddr> {
        Ok(self.ensure_infra().await?.local_addr)
    }

    /// Binds the listen socket and spawns the accept-pump task on the first
    /// call only; every later call — a fresh [`run_rtmp`] attempt — is handed
    /// a clone of the same shared receiver, never re-binding, until that pump
    /// ends on a listen-socket error. A later call then binds afresh instead
    /// of reusing a receiver whose pump is gone (which would fail every
    /// attempt at once on `Disconnected`). See the module doc's "Bind once"
    /// note.
    async fn ensure_infra(&self) -> Result<Arc<RtmpInfra>> {
        let mut slot = self.infra.lock().await;
        if let Some(infra) = slot
            .as_ref()
            .filter(|infra| !infra.dead.load(Ordering::SeqCst))
            .cloned()
        {
            return Ok(infra);
        }
        let config = RtmpServerConfig::new(
            rtmp_runtime::server::RtmpServerConfig::for_profile(broadcast_core::Profile::Server),
            self.timeouts,
        )
        .with_session(
            rtmp_runtime::server::RtmpServerConfig::for_profile(broadcast_core::Profile::Server)
                .with_expected_stream_key(self.stream_key.clone())
                .with_enhanced(Some(transmux::flv_ingest_caps())),
        );
        let prebound = self.prebound.lock().take();
        let acceptor = match prebound {
            Some(listener) => RtmpAcceptor::Listener {
                listener: Arc::new(listener),
                config: Box::new(config),
            },
            None => RtmpAcceptor::Server(Arc::new(
                AsyncRtmpServer::bind(self.listen.as_str(), config)
                    .await
                    .map_err(|e| MultimuxError::Connect {
                        reason: format!("rtmp: bind {}: {e}", self.listen),
                    })?,
            )),
        };
        #[cfg(all(test, feature = "whip", feature = "whep"))]
        let local_addr = acceptor.local_addr().map_err(|e| MultimuxError::Connect {
            reason: format!("rtmp: local address of {}: {e}", self.listen),
        })?;
        let (tx, rx) = mpsc::channel(ACCEPT_QUEUE_CAPACITY);
        // Defect 3: the accept pump is TRACKED and cancel-aware, so dropping
        // the route stops it and releases the listen socket.
        let admit_notify = Arc::new(tokio::sync::Notify::new());
        let cancel = tokio_util::sync::CancellationToken::new();
        let dead = Arc::new(AtomicBool::new(false));
        let tracker = tokio_util::task::TaskTracker::new();
        let accept_source = {
            let acceptor = Arc::new(acceptor);
            move || {
                let acceptor = Arc::clone(&acceptor);
                async move { acceptor.accept().await }
            }
        };
        tracker.spawn(accept_pump(
            accept_source,
            tx,
            Arc::clone(&admit_notify),
            cancel.clone(),
            Arc::clone(&dead),
        ));
        let infra = Arc::new(RtmpInfra {
            accept_rx: Arc::new(Mutex::new(rx)),
            admit_notify,
            session_count: Arc::new(AtomicUsize::new(0)),
            admitted_total: Arc::new(AtomicUsize::new(0)),
            admit_count_notify: Arc::new(tokio::sync::Notify::new()),
            tracker,
            cancel,
            dead,
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            local_addr,
        });
        *slot = Some(Arc::clone(&infra));
        Ok(infra)
    }
}

/// The accept pump: forwards every accepted connection to `tx`, waking the
/// drive loop through `admit_notify`. A listen-socket error is transient
/// (`EMFILE`/`ENFILE` under a connection flood, `ECONNABORTED` when a queued
/// peer resets first), so it backs off and keeps accepting rather than
/// ending the route for good; only cancel (or a drive loop that stopped
/// receiving) ends the pump. `dead` is set on every exit so
/// [`RtmpRoute::ensure_infra`] rebinds on the next attempt.
async fn accept_pump<C, F, Fut>(
    mut accept: F,
    tx: mpsc::Sender<C>,
    admit_notify: Arc<tokio::sync::Notify>,
    cancel: tokio_util::sync::CancellationToken,
    dead: Arc<AtomicBool>,
) where
    C: Send + 'static,
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::io::Result<C>> + Send,
{
    loop {
        let accepted = tokio::select! {
            () = cancel.cancelled() => break,
            accepted = accept() => accepted,
        };
        match accepted {
            Ok(conn) => {
                let sent = tokio::select! {
                    () = cancel.cancelled() => break,
                    sent = tx.send(conn) => sent,
                };
                if sent.is_err() {
                    // No `RtmpListener` is receiving any more (every
                    // `run_rtmp` attempt using this route has ended) —
                    // nothing left to pump for.
                    break;
                }
                // Wake the drive loop so it admits this connection at once
                // (defect 2), rather than waiting out a fixed poll interval
                // that a steady read load can starve.
                admit_notify.notify_one();
            }
            Err(e) => {
                tracing::warn!(error = %e, "rtmp: accept error; backing off and continuing");
                tokio::select! {
                    () = cancel.cancelled() => break,
                    () = tokio::time::sleep(crate::origin::ACCEPT_BACKOFF) => {}
                }
            }
        }
    }
    dead.store(true, Ordering::SeqCst);
}

impl Source for RtmpRoute {
    fn stream_name(&self) -> &str {
        &self.name
    }
}

/// The non-blocking [`Listener`] bridge over the accept-pump's channel — see
/// the module doc.
struct RtmpListener {
    accept_rx: Arc<Mutex<mpsc::Receiver<AcceptedRtmpConnection>>>,
    app: Option<String>,
    max_sessions: usize,
}

impl Listener for RtmpListener {
    type Session = RtmpIngestSession;
    type Error = MultimuxError;

    fn max_sessions(&self) -> usize {
        self.max_sessions
    }

    fn poll_accept(&mut self) -> Result<Option<RtmpIngestSession>> {
        let mut rx = self.accept_rx.lock();
        match rx.try_recv() {
            Ok(conn) => Ok(Some(RtmpIngestSession::new(
                conn.into_connection(),
                self.app.clone(),
            ))),
            Err(mpsc::error::TryRecvError::Empty) => Ok(None),
            Err(mpsc::error::TryRecvError::Disconnected) => Err(MultimuxError::Connect {
                reason: "rtmp: accept-pump task ended (listen socket failure)".into(),
            }),
        }
    }
}

/// An admitted RTMP publisher: its accepted [`RtmpConnection`] until
/// [`run_rtmp`] moves it into the session's own read task (see the module
/// doc's "Why `RtmpIngestSession` isn't fed raw bytes") plus the FLV
/// demux state that translates [`ServerEvent`]s into [`SessionEvent`]s.
pub struct RtmpIngestSession {
    /// In a `Mutex` only so the session is `Sync` (`RtmpConnection` is not);
    /// it is never locked, only reached through `&mut self`.
    conn: Mutex<Option<RtmpConnection>>,
    app: Option<String>,
    demux: StreamingFlvDemux,
    /// The [`DemuxEvent`] -> [`SessionEvent`] translation state.
    events: FlvEvents,
}

/// Translates the FLV demux's [`DemuxEvent`]s into [`SessionEvent`]s — the
/// state half of [`RtmpIngestSession`], split out so it needs no socket and is
/// unit-testable by feeding it events directly. The gate is the shared
/// [`ProgramTracker`] with deferred establishment: a batch that carried a
/// sample resolves the track set declared by the end of that batch.
struct FlvEvents {
    tracker: ProgramTracker,
    pending: VecDeque<SessionEvent>,
    /// The track set last announced, as the tests observe it.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    specs: Vec<TrackSpec>,
}

impl Default for FlvEvents {
    fn default() -> Self {
        FlvEvents {
            tracker: ProgramTracker::new(crate::source::held_limits())
                .with_deferred_establishment(),
            pending: VecDeque::new(),
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            specs: Vec::new(),
        }
    }
}

impl RtmpIngestSession {
    /// The accepted connection, handed over once to [`run_rtmp`]'s
    /// per-session read task, which owns it outright (no lock) and calls
    /// [`RtmpConnection::next_events`] concurrently with every other
    /// session's, entirely outside this sans-IO [`Stage`] impl. See the
    /// module doc. `None` after the first call.
    fn take_connection(&mut self) -> Option<RtmpConnection> {
        self.conn.get_mut().take()
    }

    fn new(conn: RtmpConnection, app: Option<String>) -> Self {
        RtmpIngestSession {
            conn: Mutex::new(Some(conn)),
            app,
            demux: StreamingFlvDemux::new(transmux::FlvDemuxLimits::for_profile(
                broadcast_core::Profile::Server,
            )),
            events: FlvEvents::default(),
        }
    }

    /// Drains every [`DemuxEvent`] the FLV demux has ready, translating it
    /// into [`SessionEvent`]s queued on `pending` — shared by [`Self::feed`]
    /// and [`Self::finish`]. See the module doc's "`Established` gates on the
    /// first `Sample`" / "first sample is never dropped" notes for exactly
    /// what this does before vs. after establishment.
    fn drain_demux(&mut self) {
        let mut batch = Vec::new();
        while let Some(ev) = self.demux.poll_event() {
            batch.push(ev);
        }
        self.events.ingest(batch);
    }

    /// Read the next batch of events off the connection — the read `run_rtmp`
    /// drives per session — test-only, so a golden can step a real
    /// session one protocol read at a time.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) async fn next_events_for_test(
        &mut self,
    ) -> std::io::Result<Option<Vec<ServerEvent>>> {
        match self.conn.get_mut().as_mut() {
            Some(conn) => conn.next_events().await,
            None => Ok(None),
        }
    }
}

/// A session over an already-established connection — test-only.
#[cfg(all(test, feature = "whip", feature = "whep"))]
impl RtmpIngestSession {
    /// Build the session a just-accepted connection produces.
    pub fn from_connection(conn: RtmpConnection) -> Self {
        Self::new(conn, None)
    }
}

impl FlvEvents {
    /// Translate one batch of demux events (see the module doc's
    /// "`Established` gates on the first `Sample`").
    fn ingest(&mut self, batch: Vec<DemuxEvent>) {
        for ev in batch {
            match ev {
                DemuxEvent::TrackAdded(spec) => self.tracker.track_added(spec),
                DemuxEvent::Sample {
                    track_id, sample, ..
                } => self.tracker.sample(track_id, sample),
                DemuxEvent::TrackUpdated(spec) => self.tracker.track_updated(spec),
                _ => {}
            }
        }
        if self.tracker.holds_samples() {
            self.tracker.tracks_resolved();
        }
        while let Some(event) = self.tracker.poll() {
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            if let SessionEvent::NewProgram { tracks, .. }
            | SessionEvent::TracksChanged { tracks, .. } = &event
            {
                self.specs.clone_from(tracks);
            }
            self.pending.push_back(event);
        }
    }
}

impl Stage for RtmpIngestSession {
    type In<'a> = &'a [ServerEvent];
    type Out = SessionEvent;
    type Error = MultimuxError;

    fn feed(&mut self, events: &[ServerEvent], _now: stage::Instant) -> Result<()> {
        for event in events {
            match event {
                ServerEvent::Connected { app }
                    if let Some(expected) = &self.app
                        && app != expected =>
                {
                    return Err(MultimuxError::Connect {
                        reason: format!(
                            "rtmp: app {app:?} does not match configured app {expected:?}"
                        ),
                    });
                }
                ServerEvent::Media { flv } => {
                    self.demux.feed(flv)?;
                }
                // The RTMP session's own report reaches the origin through
                // the same channel every other source uses, so a host sees
                // one vocabulary whatever the input protocol.
                ServerEvent::Damage(damage) => {
                    self.events.pending.push_back(SessionEvent::damage(
                        Some(ProgramId::new(0)),
                        (**damage).clone(),
                    ));
                }
                // `ServerEvent` is `#[non_exhaustive]`; `Publish`/`Eof` need
                // no reaction here — `Eof` is observed at the transport
                // level (`RtmpConnection::next_events` returning `Ok(None)`)
                // and drives `Self::finish` instead.
                _ => {}
            }
        }
        self.drain_demux();
        Ok(())
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        self.events.pending.pop_front()
    }

    fn finish(&mut self) -> Result<()> {
        if let Err(error) = self.demux.finish() {
            tracing::warn!(error = %error, "rtmp: the published FLV stream ended incomplete");
        }
        self.drain_demux();
        Ok(())
    }

    fn demand(&self) -> Demand {
        Demand::Next {
            hint: crate::source::INGEST_DEMAND_BYTES,
        }
    }
}

impl IngestSession for RtmpIngestSession {
    /// Uninhabited: `RtmpConnection::next_events` already writes every reply
    /// byte the RTMP protocol needs (see the module doc), so this session
    /// never has anything of its own to send — `poll_transmit`'s `None`
    /// default is exactly right, and there is no real value to name here.
    type Request = Infallible;
}

/// What one read of a session's connection observed.
enum ReadOutcome {
    /// A batch of parsed (and already replied-to) events, ready to `feed`.
    Events(Vec<ServerEvent>),
    /// The connection ended cleanly.
    Eof,
    /// The underlying read/parse failed.
    TransportError(String),
    /// No data within [`Timeouts::read_idle`] — see the module doc's
    /// "Timeouts still bound reads" note for why this is treated the same
    /// as [`Self::Eof`] rather than surfacing a distinct `HealthState::Failed`.
    TimedOut,
}

/// Session `id`'s own read task: owns `conn` and hands every outcome to the
/// route's publisher over `tx`, a bounded channel, so a slow publisher applies
/// back-pressure here instead of growing a queue. Each read is bounded by
/// `read_timeout`. Ends after a terminal outcome (EOF, error, idle timeout) or
/// when the receiver is gone.
async fn read_session(
    id: SessionId,
    mut conn: RtmpConnection,
    read_timeout: Duration,
    tx: mpsc::Sender<(SessionId, ReadOutcome)>,
) {
    loop {
        let outcome = match tokio::time::timeout(read_timeout, conn.next_events()).await {
            Ok(Ok(Some(events))) => ReadOutcome::Events(events),
            Ok(Ok(None)) => ReadOutcome::Eof,
            Ok(Err(e)) => ReadOutcome::TransportError(e.to_string()),
            Err(_) => ReadOutcome::TimedOut,
        };
        let terminal = !matches!(outcome, ReadOutcome::Events(_));
        if tx.send((id, outcome)).await.is_err() || terminal {
            return;
        }
    }
}

/// Publish and segment session `id`'s programs once its read made progress,
/// then release them if that left it terminal — the order `AdmittedDriver`
/// documents (its programs must reach the route before its slot frees).
async fn advance(
    admitted: &mut AdmittedDriver<RtmpListener, DriverProgress>,
    id: SessionId,
    route_handle: &Arc<RouteHandle>,
) {
    let Some((driver, state)) = admitted.session_parts(id) else {
        return;
    };
    crate::source::advance_route(driver, route_handle, state).await;
    if !driver.health().is_running() {
        crate::source::release_route(driver, route_handle);
    }
}

/// Test harness handle over a running `RtmpRoute`: the monotonic admission
/// count and the accept-pump notify, for a bounded condition wait.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub struct RtmpRouteShared {
    admitted_total: Arc<AtomicUsize>,
    admit_count_notify: Arc<tokio::sync::Notify>,
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
impl RtmpRouteShared {
    /// The total number of sessions ever admitted (monotonic — a session
    /// reaped for an invalid early handshake is still "accepted").
    pub fn session_count(&self) -> usize {
        self.admitted_total.load(Ordering::SeqCst)
    }

    /// Polls until `n` sessions have ever been admitted (or `bound` elapses).
    /// The `Notified` future is CREATED BEFORE the count check (`event_listener`
    /// idiom): creating it after the check can miss a notification that fires
    /// between the check and the `await` — a lost wakeup waiting out the whole
    /// bound.
    pub async fn wait_for_sessions(&self, n: usize, bound: Duration) -> std::io::Result<usize> {
        let deadline = tokio::time::Instant::now() + bound;
        loop {
            let notified = self.admit_count_notify.notified(); // register FIRST
            let count = self.session_count();
            if count >= n {
                return Ok(count);
            }
            tokio::select! {
                _ = notified => {}
                _ = tokio::time::sleep_until(deadline) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        format!("only {count}/{n} sessions admitted"),
                    ));
                }
            }
        }
    }
}

/// Bind a route on an ephemeral loopback port, start `run_rtmp` against it,
/// and return that bound address + a handle + a cancel token.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) async fn serve_for_test_with_read_load() -> (
    std::net::SocketAddr,
    Arc<RtmpRouteShared>,
    tokio_util::sync::CancellationToken,
) {
    let route = RtmpRoute::new("cam-rtmp", "127.0.0.1:0");
    let infra = route.ensure_infra().await.expect("ensure_infra");
    let addr = infra.local_addr;
    let shared = Arc::new(RtmpRouteShared {
        admitted_total: Arc::clone(&infra.admitted_total),
        admit_count_notify: Arc::clone(&infra.admit_count_notify),
    });
    let route_handle = Arc::new(RouteHandle::new(
        RouteConfig::default()
            .with_target_duration(HARNESS_TARGET_DURATION)
            .with_part_target(HARNESS_PART_TARGET)
            .with_window_segments(HARNESS_WINDOW_SEGMENTS),
    ));
    // `run_rtmp`'s task owns the route (and its `OnceCell<Arc<RtmpInfra>>`),
    // keeping the accept pump alive. The cancel token aborts the run task so
    // the test binary exits rather than hanging on a forever-looping loop.
    let token = tokio_util::sync::CancellationToken::new();
    let abort_token = token.clone();
    let run_task = tokio::spawn(async move {
        let _ = run_rtmp(
            &route,
            trunk_config_for_test(),
            handshake_for_test(),
            &route_handle,
        )
        .await;
    });
    tokio::spawn(async move {
        abort_token.cancelled().await;
        run_task.abort();
    });
    (addr, shared, token)
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
fn trunk_config_for_test() -> TrunkConfig {
    use std::num::NonZeroUsize;
    let nz = |n: usize| NonZeroUsize::new(n).unwrap();
    crate::source::base_trunk_config()
        .with_timed_capacity(nz(HARNESS_TIMED_SLOTS))
        .with_sparse_capacity(nz(HARNESS_SPARSE_SLOTS))
        .with_segment_capacity(nz(HARNESS_SEGMENT_SLOTS))
        .with_event_capacity(nz(HARNESS_EVENT_SLOTS))
        .with_part_capacity(nz(HARNESS_PART_SLOTS))
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
fn handshake_for_test() -> HandshakePolicy {
    HandshakePolicy::establish_by(stage::Instant::from_nanos(u64::MAX))
}

/// Binds `route` (once ever — see the module doc), then admits and drives up
/// to [`Listener::max_sessions`] RTMP publishers **concurrently** until a
/// listen-socket-level failure occurs. Never returns in ordinary operation —
/// unlike every dial-based `run_*` in this module (one connection per
/// attempt), a `Listener`-backed source's whole point is to keep accepting
/// across the lifetime of the route, so `crate::origin::supervisor::supervise_driver`
/// calling this again after an `Err` is the "the listen socket itself died,
/// try rebinding" path, not "the one publisher disconnected, get the next
/// one" (that no longer needs a fresh attempt at all — see concurrent
/// admission above).
///
/// `route_handle` is the driver-backed registry side of issue #805 task 2 —
/// each session's own `media_plane::ingress::IngestDriver` publishes its
/// programs and drives its segmenters exactly like every other `run_*` entry
/// point, just once per admitted session rather than once for the whole
/// call (see `report_and_maybe_reap`).
pub async fn run_rtmp(
    route: &RtmpRoute,
    trunk_config: TrunkConfig,
    handshake: HandshakePolicy,
    route_handle: &Arc<RouteHandle>,
) -> MultimuxError {
    run_rtmp_with_clock(route, trunk_config, handshake, route_handle, &Instant::now).await
}

/// [`run_rtmp`] with an injectable wall clock: every instant the loop reads —
/// the route's start and each session's admission and feed — comes from
/// `clock`, so a test can move time deterministically instead of sleeping
/// (see `AdmittedDriver`'s own clock-origin tests in media-plane).
pub(crate) async fn run_rtmp_with_clock(
    route: &RtmpRoute,
    trunk_config: TrunkConfig,
    handshake: HandshakePolicy,
    route_handle: &Arc<RouteHandle>,
    clock: &(dyn Fn() -> Instant + Sync),
) -> MultimuxError {
    let infra = match route.ensure_infra().await {
        Ok(infra) => infra,
        Err(e) => return e,
    };
    let start = clock();
    let read_timeout = route.timeouts.read_idle;
    let (outcomes_tx, mut outcomes) =
        mpsc::channel(route.max_sessions.max(1) * OUTCOMES_PER_SESSION);
    let mut readers: JoinSet<()> = JoinSet::new();
    let mut reader_handles: std::collections::HashMap<SessionId, tokio::task::AbortHandle> =
        std::collections::HashMap::new();

    // The shared admitted-session driver (media-plane): admission, the
    // per-session clock origin, publish-then-reap and the live-session gauge
    // are its bookkeeping, identical to every other concurrently-admitting
    // push ingest.
    let feed_events = trunk_config.timed_capacity.get();
    let mut admitted: AdmittedDriver<RtmpListener, DriverProgress> = AdmittedDriver::new(
        ListenDriver::new(
            RtmpListener {
                accept_rx: Arc::clone(&infra.accept_rx),
                app: route.app.clone(),
                max_sessions: route.max_sessions,
            },
            crate::source::base_ingest_config(handshake).with_trunk(trunk_config),
        ),
        start,
    );

    loop {
        // Admits on a wake-up from the accept pump AND after every read,
        // rather than a fixed poll interval (defect 2: the old 20 ms
        // sleep-poll arm was starved by a session whose read future was
        // continuously ready — `reads.next()` won the `select!` every time
        // and reset the poll sleep before it ever fired).
        tokio::select! {
            () = infra.admit_notify.notified() => {
                admitted.prune_clocks();
            }
            Some((id, outcome)) = outcomes.recv() => {
                let now = admitted.now(id, clock());
                match outcome {
                    ReadOutcome::Events(events) => {
                        for slice in events.chunks(feed_events) {
                            admitted.feed(id, slice, now);
                            advance(&mut admitted, id, route_handle).await;
                        }
                    }
                    ReadOutcome::Eof => {
                        admitted.finish(id);
                        advance(&mut admitted, id, route_handle).await;
                    }
                    ReadOutcome::TransportError(reason) => {
                        tracing::warn!(error = %reason, "rtmp: session read failed");
                        admitted.finish(id);
                        advance(&mut admitted, id, route_handle).await;
                    }
                    ReadOutcome::TimedOut => {
                        tracing::warn!("rtmp: session idle past read timeout");
                        admitted.finish(id);
                        advance(&mut admitted, id, route_handle).await;
                    }
                }
                if admitted.reap(id)
                    && let Some(handle) = reader_handles.remove(&id)
                {
                    // A session the publisher ended (a rejected feed, say)
                    // must not keep its connection open until the peer quits.
                    handle.abort();
                }
                infra
                    .session_count
                    .store(admitted.session_count(), Ordering::SeqCst);
            }
        }

        // Drain every accepted connection and queue its first read, on every
        // loop iteration (whichever arm won): a continuously-ready read can
        // no longer starve an accept.
        let admitted_now = match admitted.accept() {
            Ok(ids) => ids,
            Err(e) => return e,
        };
        for id in admitted_now {
            admitted.register(id, clock());
            let conn = admitted
                .driver_mut(id)
                .and_then(|d| d.session_mut().take_connection());
            let Some(conn) = conn else { continue };
            infra.admitted_total.fetch_add(1, Ordering::SeqCst);
            infra.admit_count_notify.notify_waiters();
            reader_handles.insert(
                id,
                readers.spawn(read_session(id, conn, read_timeout, outcomes_tx.clone())),
            );
        }
    }
}
#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;

    use media_plane::ts_session::test_support::{handshake, trunk_config};
    use rtmp_runtime::server::ServerSession;
    use test_harness::values::timescale;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use transmux::pipeline::CodecConfig;

    /// The real ffmpeg-captured RTMP publish (`app=live`, `stream_key=testkey`,
    /// H.264+AAC) — copied into this crate for hermeticity, see
    /// `../fixtures/ts/PROVENANCE.md`. Original: `../fixtures/rtmp/obs-publish.bin`.
    const FIXTURE: &str = "rtmp/obs-publish.bin";

    fn load_fixture() -> Vec<u8> {
        std::fs::read(test_fixtures::path(FIXTURE)).expect("read ../fixtures/rtmp/obs-publish.bin")
    }

    /// Replays `fixture` byte-by-byte through a fresh sans-IO `ServerSession`,
    /// returning the fixture offset at which the *first* `ServerEvent::Publish`
    /// fires — i.e. the handshake/connect/createStream/publish dance has
    /// completed but no `Media` tag has been sent yet. A client that sends
    /// only `fixture[..offset]` has therefore genuinely completed the RTMP
    /// handshake and then gone silent, never publishing any media — computed
    /// empirically (not hand-picked) so this stays correct if the fixture is
    /// ever swapped for a different capture.
    fn fixture_offset_after_publish_before_any_media(fixture: &[u8]) -> usize {
        let mut session = ServerSession::new(rtmp_runtime::server::RtmpServerConfig::for_profile(
            broadcast_core::Profile::Server,
        ));
        for (i, byte) in fixture.iter().enumerate() {
            let (_, events) = session
                .handle_data(std::slice::from_ref(byte))
                .expect("handle_data must not error while replaying a real capture");
            if events
                .iter()
                .any(|e| matches!(e, ServerEvent::Publish { .. }))
            {
                return i + 1;
            }
        }
        panic!("fixture never reaches ServerEvent::Publish");
    }

    /// Replays `fixture` byte-by-byte through a fresh `ServerSession` and FLV
    /// demux, returning the offset of the first `DemuxEvent::Sample` after
    /// both tracks are known. A client that writes only `fixture[..offset]`
    /// and then stays connected has published real media and is still live —
    /// it never reaches the capture's own close.
    fn fixture_offset_after_first_sample_with_both_tracks(fixture: &[u8]) -> usize {
        let mut session = ServerSession::new(rtmp_runtime::server::RtmpServerConfig::for_profile(
            broadcast_core::Profile::Server,
        ));
        let mut demux = StreamingFlvDemux::new(transmux::FlvDemuxLimits::for_profile(
            broadcast_core::Profile::Server,
        ));
        let mut tracks = 0usize;
        for (i, byte) in fixture.iter().enumerate() {
            let (_, events) = session
                .handle_data(std::slice::from_ref(byte))
                .expect("handle_data must not error while replaying a real capture");
            for event in events {
                if let ServerEvent::Media { flv } = event {
                    demux
                        .feed(&flv)
                        .expect("feed must not error on a real capture");
                }
            }
            while let Some(event) = demux.poll_event() {
                match event {
                    DemuxEvent::TrackAdded(_) => tracks += 1,
                    DemuxEvent::Sample { .. } if tracks >= 2 => return i + 1,
                    _ => {}
                }
            }
        }
        panic!("fixture never carries a sample after both tracks are known");
    }

    /// Connects to `addr` and writes `bytes`, draining (and discarding)
    /// whatever the server replies with so its writes never block — shared
    /// shape by every test below's client task. The route's listener is bound
    /// before its address is handed out, so the connect needs no retry.
    async fn connect_and_write(addr: std::net::SocketAddr, bytes: Vec<u8>) -> TcpStream {
        let mut stream = TcpStream::connect(addr)
            .await
            .expect("connect to the RTMP listener");
        stream.write_all(&bytes).await.expect("write publish bytes");
        stream
    }

    /// Drains (and discards) replies from `stream` until it stalls for
    /// `idle_for` or the connection closes — draining is required so the
    /// server's own writes (handshake S0/S1/S2, command-response acks) never
    /// block on an unread socket buffer.
    async fn drain_for(mut stream: TcpStream, idle_for: Duration) {
        let mut sink = [0u8; 8192];
        let _ = tokio::time::timeout(idle_for, async {
            loop {
                match stream.read(&mut sink).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        })
        .await;
    }

    /// Loopback biting test (issue #805 task 4): a real TCP client plays back
    /// the captured ffmpeg publish against a real [`RtmpRoute`] bound to an
    /// ephemeral loopback port, driven through the real [`run_rtmp`] ->
    /// `ListenDriver` machinery into a real `RouteHandle` — proving the whole
    /// chain (`AsyncRtmpServer` accept -> `StreamingFlvDemux` ->
    /// `LlHlsSegmenter` -> `RouteHandle`) actually moves real H.264/AAC
    /// samples end to end on the new `Listener`-backed path, and that both
    /// resolved tracks' specs land.
    ///
    /// MUTATION VERIFIED: removing the `newly_seen_samples.push((track_id,
    /// sample))` line in [`RtmpIngestSession::drain_demux`] (so every sample
    /// observed before establishment is discarded instead of buffered)
    /// makes this test fail with `panicked at
    /// multimux/src/source/rtmp.rs:851:9: RTMP publish must resolve both
    /// tracks into a registry-resolvable Trunk` — the fixture's very first
    /// media tags all arrive before the FLV demux has finished resolving
    /// both tracks (both sequence headers land in the same initial
    /// `next_events()` batch as several samples), so with the buffering
    /// removed, `established` never flips (no `NewProgram`/`Established`
    /// ever fires) and `resolve_route_program` never succeeds within the 10 s
    /// hang guard. Rebuilt with the mutation in place, ran `cargo test -p
    /// multimux --lib source::rtmp::tests::loopback_rtmp_publish_lands_media_in_the_trunk`,
    /// confirmed that exact panic, then reverted.
    #[tokio::test]
    async fn loopback_rtmp_publish_lands_media_in_the_trunk() {
        let route = RtmpRoute::new("cam-rtmp", "127.0.0.1:0");
        let addr = route.bound_addr().await.expect("bind the RTMP listener");
        let fixture = load_fixture();

        let route_handle = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let route_handle_for_task = Arc::clone(&route_handle);
        let run_task = tokio::spawn(async move {
            let _ = run_rtmp(&route, trunk_config(), handshake(), &route_handle_for_task).await;
        });

        let client = tokio::spawn(async move {
            let stream = connect_and_write(addr, fixture).await;
            // HANG GUARD (issue #826): drains whatever the server echoes
            // back (RTMP handshake/ack bytes) so the server's writes never
            // block. The fixture data is fully written before this point;
            // the drain exits as soon as the socket's read buffer is empty
            // and the remote side of the loopback doesn't produce more.
            drain_for(stream, Duration::from_secs(60)).await;
        });

        // Wait for the driver-minted Trunk to appear under SPTS_PROGRAM_ID
        // and carry both resolved track specs — the registry-resolvable
        // proof, mirroring every other driver-backed source's own loopback
        // test.
        //
        // HANG GUARD (issue #826): the RTMP fixture plays back at wire speed
        // over loopback TCP, so the session resolves both tracks in well
        // under a second. Raised to 60s for load tolerance — only job is to
        // fail "never lands" rather than hang, not a timing claim.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        let landed = loop {
            if let Ok(resolved) = crate::http::resolve_route_program(&route_handle)
                && resolved.trunk().tracks().len() == 2
            {
                break true;
            }
            if tokio::time::Instant::now() >= deadline {
                break false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert!(
            landed,
            "RTMP publish must resolve both tracks into a registry-resolvable Trunk"
        );

        let resolved = crate::http::resolve_route_program(&route_handle).expect("resolved");
        let specs = resolved.trunk().tracks();
        assert!(
            specs
                .iter()
                .any(|s| matches!(s.config, CodecConfig::Avc { .. })),
            "expected an AVC (video) track among {specs:?}"
        );
        assert!(
            specs
                .iter()
                .any(|s| matches!(s.config, CodecConfig::Aac { .. })),
            "expected an AAC (audio) track among {specs:?}"
        );

        client.abort();
        run_task.abort();
    }

    fn flv_spec(track_id: TrackId, width: u16, height: u16) -> TrackSpec {
        let avc = transmux::avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==")
            .expect("valid sprop");
        TrackSpec::new(
            track_id,
            timescale(1_000),
            CodecConfig::Avc {
                config: avc,
                width,
                height,
            },
        )
    }

    fn flv_size(spec: &TrackSpec) -> (u16, u16) {
        match &spec.config {
            CodecConfig::Avc { width, height, .. } => (*width, *height),
            other => panic!("expected AVC, got {other:?}"),
        }
    }

    fn flv_sample(dts: i64) -> Sample {
        Sample::new(vec![0, 0, 0, 1, 0x65], Some(dts), Some(dts), Some(40), true)
            .expect("valid timing")
    }

    /// Deferred item (#1083): an FLV publisher that re-sends a *changed*
    /// sequence header mid-stream makes the demux emit `TrackUpdated`; the
    /// session ignored it, so the init segment never followed the new
    /// config. Once established it now announces the updated track set,
    /// in stream order with the samples around it.
    #[test]
    fn a_changed_sequence_header_announces_the_new_track_set() {
        let mut flv = FlvEvents::default();
        flv.ingest(vec![
            DemuxEvent::TrackAdded(flv_spec(TrackId::new(1), 640, 360)),
            DemuxEvent::sample(TrackId::new(1), flv_sample(0)),
        ]);
        let mut seen = Vec::new();
        while let Some(ev) = flv.pending.pop_front() {
            seen.push(ev);
        }
        assert!(matches!(seen[0], SessionEvent::NewProgram { .. }));
        assert!(matches!(seen[1], SessionEvent::Established));
        assert!(matches!(seen[2], SessionEvent::Sample { .. }));

        flv.ingest(vec![
            DemuxEvent::sample(TrackId::new(1), flv_sample(40)),
            DemuxEvent::TrackUpdated(flv_spec(TrackId::new(1), 1920, 1080)),
            DemuxEvent::sample(TrackId::new(1), flv_sample(80)),
        ]);
        assert!(matches!(
            flv.pending.pop_front(),
            Some(SessionEvent::Sample { .. })
        ));
        match flv.pending.pop_front() {
            Some(SessionEvent::TracksChanged { program, tracks }) => {
                assert_eq!(program, ProgramId::new(0));
                assert_eq!(tracks.len(), 1);
                assert_eq!(flv_size(&tracks[0]), (1920, 1080));
            }
            other => panic!("expected TracksChanged, got {other:?}"),
        }
        assert!(matches!(
            flv.pending.pop_front(),
            Some(SessionEvent::Sample { .. })
        ));

        // Not yet established: the buffered spec is replaced instead.
        let mut early = FlvEvents::default();
        early.ingest(vec![
            DemuxEvent::TrackAdded(flv_spec(TrackId::new(1), 640, 360)),
            DemuxEvent::TrackUpdated(flv_spec(TrackId::new(1), 1280, 720)),
            DemuxEvent::sample(TrackId::new(1), flv_sample(0)),
        ]);
        match early.pending.pop_front() {
            Some(SessionEvent::NewProgram { tracks, .. }) => {
                assert_eq!(flv_size(&tracks[0]), (1280, 720));
            }
            other => panic!("expected NewProgram, got {other:?}"),
        }
        // An update for a track never announced is ignored.
        early.pending.clear();
        early.ingest(vec![DemuxEvent::TrackUpdated(flv_spec(
            TrackId::new(7),
            1,
            1,
        ))]);
        assert!(early.pending.is_empty());
    }

    /// A wall clock the test moves by hand; the first read signals that the
    /// run loop has taken its route-start instant.
    struct ManualClock {
        base: Instant,
        offset_ns: std::sync::atomic::AtomicU64,
        started: tokio::sync::Notify,
    }

    impl ManualClock {
        fn new() -> Arc<Self> {
            Arc::new(ManualClock {
                base: Instant::now(),
                offset_ns: std::sync::atomic::AtomicU64::new(0),
                started: tokio::sync::Notify::new(),
            })
        }
        fn now(&self) -> Instant {
            self.started.notify_one();
            self.base
                + Duration::from_nanos(self.offset_ns.load(std::sync::atomic::Ordering::SeqCst))
        }
        fn advance(&self, by: Duration) {
            let ns = u64::try_from(by.as_nanos()).expect("small advance");
            self.offset_ns
                .fetch_add(ns, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Audit r07-C6 (#1083): the handshake budget is per session, measured
    /// from admission, not from the route's start. Time is moved by hand (no
    /// sleeping): the route's loop starts at clock `t0`, the clock then
    /// advances far past the 300 ms budget, and only then does a publisher
    /// connect. It must still be admitted and land its media — previously
    /// every session was fed the route-start clock, found itself past the
    /// absolute deadline on its first feed and was reaped as
    /// `HandshakeTimedOut`.
    ///
    /// The first feed carries only the handshake/connect/publish dance (no
    /// media yet, as a real encoder's first packets): the client sends the
    /// prefix, waits for the server's own `NetStream.Publish.Start` reply — the
    /// protocol-level proof that the server has processed the prefix — and only
    /// then sends the media, so the split between the two feeds is exact, not
    /// timing luck.
    #[tokio::test]
    async fn a_publisher_connecting_after_the_route_handshake_budget_still_lands() {
        let budget = Duration::from_millis(300);
        let route = RtmpRoute::new("cam-rtmp-late", "127.0.0.1:0");
        let addr = route.bound_addr().await.expect("bind the RTMP listener");
        let fixture = load_fixture();
        let clock = ManualClock::new();

        let route_handle = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let route_handle_for_task = Arc::clone(&route_handle);
        let clock_for_task = Arc::clone(&clock);
        let run_task = tokio::spawn(async move {
            let _ = run_rtmp_with_clock(
                &route,
                trunk_config(),
                crate::source::handshake_policy(budget),
                &route_handle_for_task,
                &|| clock_for_task.now(),
            )
            .await;
        });

        // The loop has read its start instant; now the route has "been up" far
        // longer than the budget.
        //
        // HANG GUARD: the run loop only has to be scheduled once, so this
        // waits out a real hang under load, not a timing claim.
        tokio::time::timeout(Duration::from_secs(60), clock.started.notified())
            .await
            .expect("the run loop starts");
        clock.advance(budget * 100);

        let split = fixture_offset_after_publish_before_any_media(&fixture);
        let client = tokio::spawn(async move {
            let mut stream = connect_and_write(addr, fixture[..split].to_vec()).await;
            // Wait for the server's reply to `publish`.
            let mut seen = Vec::new();
            let mut buf = [0u8; 4096];
            tokio::time::timeout(Duration::from_secs(30), async {
                while !seen
                    .windows(b"NetStream.Publish.Start".len())
                    .any(|w| w == b"NetStream.Publish.Start")
                {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => panic!("connection closed before the publish reply"),
                        Ok(n) => seen.extend_from_slice(&buf[..n]),
                    }
                }
            })
            .await
            .expect("the server acknowledges the publish");
            stream
                .write_all(&fixture[split..])
                .await
                .expect("write the media tail");
            drain_for(stream, Duration::from_secs(30)).await;
        });

        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let landed = loop {
            if let Ok(resolved) = crate::http::resolve_route_program(&route_handle)
                && resolved.trunk().tracks().len() == 2
            {
                break true;
            }
            if tokio::time::Instant::now() >= deadline {
                break false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        client.abort();
        run_task.abort();
        assert!(
            landed,
            "a publisher connecting after the route's own handshake budget was reaped"
        );
    }

    /// Biting test (issue #805 task 4, the concurrency fix): a first
    /// publisher completes the RTMP handshake (`connect`/`createStream`/
    /// `publish` all succeed — proven by
    /// `fixture_offset_after_publish_before_any_media`) and then sends
    /// nothing further; a second, well-behaved publisher connects afterward
    /// and publishes the whole real fixture. Both connect against the *same*
    /// [`RtmpRoute`]/[`run_rtmp`] call. Asserts the second publisher's media
    /// still lands — proving one stalled publisher does not block another,
    /// the defect `crate::origin::supervisor::supervise`'s sequential
    /// `connect()` await had before this port (see the module doc).
    ///
    /// MUTATION VERIFIED: changing the `AcceptOutcome::Admitted(id)` arm in
    /// `run_rtmp` so a read is only ever queued for the *first* admitted
    /// session (`if reads.is_empty() { reads.push(read_one(id, conn,
    /// read_timeout)); }`, every later session admitted but never driven)
    /// reproduces the pre-port wedge at the read-scheduling level: the
    /// second (well-behaved) publisher is admitted but its `next_events()`
    /// is never even called, so its media can never reach the demux. This
    /// makes the test fail with `panicked at multimux/src/source/rtmp.rs:967:9:
    /// the second (well-behaved) publisher's media must land even while the
    /// first publisher is stalled at handshake — one stalled publisher must
    /// not block another`. Rebuilt with the mutation in place, ran `cargo
    /// test -p multimux --lib source::rtmp::tests::second_publisher_is_served_while_first_is_stalled_at_handshake`,
    /// confirmed that exact panic, then reverted.
    #[tokio::test]
    async fn second_publisher_is_served_while_first_is_stalled_at_handshake() {
        let route = RtmpRoute::new("cam-rtmp-concurrent", "127.0.0.1:0")
            .with_max_sessions(4)
            .with_timeouts(
                crate::source::default_timeouts()
                    .with_connect(crate::source::default_timeouts().connect)
                    .with_read_idle(Duration::from_secs(30)),
            );
        let addr = route.bound_addr().await.expect("bind the RTMP listener");
        let fixture = load_fixture();
        let stall_prefix_len = fixture_offset_after_publish_before_any_media(&fixture);
        assert!(
            stall_prefix_len > 0 && stall_prefix_len < fixture.len(),
            "the publish-before-media offset must be strictly inside the fixture"
        );
        let stall_prefix = fixture[..stall_prefix_len].to_vec();

        let route_handle = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let route_handle_for_task = Arc::clone(&route_handle);
        let run_task = tokio::spawn(async move {
            let _ = run_rtmp(&route, trunk_config(), handshake(), &route_handle_for_task).await;
        });

        // First client: completes the handshake/connect/publish dance, then
        // holds the socket open and sends nothing further.
        let stalled_client = tokio::spawn(async move {
            let stream = connect_and_write(addr, stall_prefix).await;
            // HANG GUARD (issue #826): drains the handshake/ack bytes the
            // server echoes back for the stalled client. The 30s read
            // timeout on the route means the server's read loop won't give
            // up for 30s; the drain here just keeps the stalled client's
            // send buffers from blocking. The test's real assertion (that
            // the second publisher's tracks resolve) does not depend on this
            // timeout.
            drain_for(stream, Duration::from_secs(60)).await;
        });

        // Give the stalled publisher a head start so it is genuinely
        // admitted (and stuck) before the well-behaved one connects — this
        // is what makes the test exercise "one already-stalled session"
        // rather than "two sessions racing to connect at the same instant".
        tokio::time::sleep(Duration::from_millis(200)).await;

        let good_client = tokio::spawn(async move {
            let stream = connect_and_write(addr, fixture).await;
            // HANG GUARD (issue #826): drains the good client's echo bytes
            // after all fixture data is written. See the same pattern in
            // `loopback_rtmp_publish_lands_media_in_the_trunk`.
            drain_for(stream, Duration::from_secs(60)).await;
        });

        // HANG GUARD (issue #826): deadline for the second publisher's
        // tracks to resolve. Loopback TCP normally resolves both tracks in
        // well under a second; raised to 60s for load tolerance since it is
        // not a timing claim.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        let landed = loop {
            if let Ok(resolved) = crate::http::resolve_route_program(&route_handle)
                && resolved.trunk().tracks().len() == 2
            {
                break true;
            }
            if tokio::time::Instant::now() >= deadline {
                break false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert!(
            landed,
            "the second (well-behaved) publisher's media must land even while \
             the first publisher is stalled at handshake — one stalled publisher \
             must not block another"
        );

        run_task.abort();
        stalled_client.abort();
        good_client.abort();
    }

    /// Biting test (issue #805 task 4): splitting the real fixture so
    /// video's and audio's sequence headers land in SEPARATE
    /// `next_events()` reads (with a real delay in between) must still
    /// resolve BOTH tracks and land BOTH tracks' samples in the Trunk — the
    /// regression `RtmpIngestSession::drain_demux`'s buffer-before-established
    /// design exists to prevent (see `connect_resolves_both_tracks...` in
    /// this crate's pre-#805-task-4 history for the original of this test).
    ///
    /// MUTATION VERIFIED: the same removal as
    /// `loopback_rtmp_publish_lands_media_in_the_trunk`'s own mutation
    /// (dropping `newly_seen_samples.push((track_id, sample))` in
    /// `RtmpIngestSession::drain_demux` instead of buffering it) makes this
    /// test fail too, with `panicked at multimux/src/source/rtmp.rs:1063:9:
    /// both tracks must resolve even when their sequence headers land in
    /// separate reads, and neither track's samples may be dropped` — chunk 1
    /// only ever carries the first track's sequence header (by construction,
    /// split at `first_track_offset`), so with the pre-establishment buffer
    /// removed, no `Sample` from either chunk ever contributes to
    /// establishing the session and `resolve_route_program` never returns
    /// `Ok`. Rebuilt with the mutation in place, ran `cargo test -p multimux
    /// --lib source::rtmp::tests::first_sample_observed_during_establishment_is_not_dropped`,
    /// confirmed that exact panic, then reverted.
    #[tokio::test]
    async fn first_sample_observed_during_establishment_is_not_dropped() {
        let fixture = load_fixture();

        // Find the fixture byte offset at which the FIRST track's
        // `DemuxEvent::TrackAdded` fires, and the offset for the SECOND.
        let (first_track_offset, _second_track_offset) = {
            let mut session =
                ServerSession::new(rtmp_runtime::server::RtmpServerConfig::for_profile(
                    broadcast_core::Profile::Server,
                ));
            let mut demux = StreamingFlvDemux::new(transmux::FlvDemuxLimits::for_profile(
                broadcast_core::Profile::Server,
            ));
            let mut offsets = Vec::new();
            for (i, byte) in fixture.iter().enumerate() {
                let (_, events) = session
                    .handle_data(std::slice::from_ref(byte))
                    .expect("handle_data must not error while replaying a real capture");
                for event in events {
                    if let ServerEvent::Media { flv } = event {
                        demux
                            .feed(&flv)
                            .expect("feed must not error on a real capture");
                    }
                }
                while let Some(ev) = demux.poll_event() {
                    if matches!(ev, DemuxEvent::TrackAdded(_)) {
                        offsets.push(i + 1);
                    }
                }
                if offsets.len() >= 2 {
                    break;
                }
            }
            assert_eq!(
                offsets.len(),
                2,
                "fixture must resolve exactly two tracks (video+audio) for this test"
            );
            (offsets[0], offsets[1])
        };

        let (chunk1, chunk2) = fixture.split_at(first_track_offset);
        let chunk1 = chunk1.to_vec();
        let chunk2 = chunk2.to_vec();

        let route = RtmpRoute::new("cam-rtmp-split", "127.0.0.1:0");
        let addr = route.bound_addr().await.expect("bind the RTMP listener");
        let route_handle = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let route_handle_for_task = Arc::clone(&route_handle);
        let run_task = tokio::spawn(async move {
            let _ = run_rtmp(&route, trunk_config(), handshake(), &route_handle_for_task).await;
        });

        let client = tokio::spawn(async move {
            let mut stream = TcpStream::connect(addr)
                .await
                .expect("connect to the RTMP listener");
            stream
                .write_all(&chunk1)
                .await
                .expect("write chunk 1 (through the first track's sequence header)");
            tokio::time::sleep(Duration::from_millis(150)).await;
            stream
                .write_all(&chunk2)
                .await
                .expect("write chunk 2 (the second track's sequence header onward)");
            drain_for(stream, Duration::from_secs(60)).await;
        });

        // HANG GUARD (issue #826): deadline for both tracks to resolve
        // despite the split writes. Loopback TCP + small fixture normally
        // resolves in well under a second; raised to 60s for load tolerance
        // since it is not a timing claim.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        let landed = loop {
            if let Ok(resolved) = crate::http::resolve_route_program(&route_handle)
                && resolved.trunk().tracks().len() == 2
            {
                break true;
            }
            if tokio::time::Instant::now() >= deadline {
                break false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert!(
            landed,
            "both tracks must resolve even when their sequence headers land in \
             separate reads, and neither track's samples may be dropped"
        );

        run_task.abort();
        client.abort();
    }

    /// Biting test (issue #805 task 4 — preserved behaviour: "Timeouts still
    /// bound reads"): a publisher that connects and never sends a single
    /// byte (not even the RTMP handshake) must not pin its `max_sessions`
    /// slot forever — every [`RtmpConnection::next_events`] call is wrapped
    /// in [`Timeouts::read_idle`], even before establishment. With
    /// `max_sessions` set to 1, a second, well-behaved publisher can only
    /// ever be admitted once the first's slot is freed, so a passing
    /// `landed` here is only possible if the read timeout genuinely reaped
    /// the idle session — not merely that `next_events` eventually returned
    /// (which nothing here would otherwise observe).
    ///
    /// MUTATION VERIFIED: changing [`read_one`]'s
    /// `tokio::time::timeout(read_timeout, ...)` to
    /// `tokio::time::timeout(Duration::from_secs(3600), ...)` (i.e.
    /// effectively removing the read bound) makes this test fail: the idle
    /// session's read future never resolves, `max_sessions == 1` is never
    /// freed, the second publisher's connection is refused and dropped
    /// before a single byte is fed to it, and `landed` stays `false` until
    /// this test's own 10 s hang guard elapses. Rebuilt with that change, ran
    /// `cargo test -p multimux --lib source::rtmp::tests::idle_publisher_is_reaped_via_read_timeout_freeing_its_slot`,
    /// confirmed the exact `assert!(landed, ...)` panic, then reverted.
    #[tokio::test]
    async fn idle_publisher_is_reaped_via_read_timeout_freeing_its_slot() {
        let route = RtmpRoute::new("cam-rtmp-idle", "127.0.0.1:0")
            .with_max_sessions(1)
            .with_timeouts(
                crate::source::default_timeouts()
                    .with_connect(crate::source::default_timeouts().connect)
                    .with_read_idle(Duration::from_millis(200)),
            );
        let addr = route.bound_addr().await.expect("bind the RTMP listener");
        let route_handle = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let route_handle_for_task = Arc::clone(&route_handle);
        let run_task = tokio::spawn(async move {
            let _ = run_rtmp(&route, trunk_config(), handshake(), &route_handle_for_task).await;
        });

        // First client: connects and holds the socket open, sending
        // nothing at all -- occupies the one available slot.
        let idle_client = tokio::spawn(async move {
            let stream = TcpStream::connect(addr)
                .await
                .expect("connect to the RTMP listener");
            tokio::time::sleep(Duration::from_secs(5)).await;
            drop(stream);
        });

        // Comfortably longer than the 200ms read timeout, so the idle
        // session has certainly already been reaped by the time the second
        // client tries to connect -- a generous margin (issue #807: not a
        // speed assertion), not a tight race.
        tokio::time::sleep(Duration::from_millis(800)).await;

        let fixture = load_fixture();
        let good_client = tokio::spawn(async move {
            let stream = connect_and_write(addr, fixture).await;
            // HANG GUARD (issue #826): drains the good client's echo bytes
            // after all fixture data is written.
            drain_for(stream, Duration::from_secs(60)).await;
        });

        // HANG GUARD (issue #826): deadline for the good client's tracks to
        // resolve after the idle session's slot has been freed by the read
        // timeout. The 200ms read timeout on the route means the slot is
        // freed within ~200ms of the idle client connecting; the 800ms
        // sleep above comfortably exceeds that. The resolution itself (~ms
        // after the good client starts writing) completes far within this
        // ceiling; raised for load tolerance since it is not a timing claim.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        let landed = loop {
            if let Ok(resolved) = crate::http::resolve_route_program(&route_handle)
                && resolved.trunk().tracks().len() == 2
            {
                break true;
            }
            if tokio::time::Instant::now() >= deadline {
                break false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert!(
            landed,
            "with max_sessions == 1, the second publisher can only be served \
             once the read timeout reaps the first (idle) session's slot -- \
             if reads were unbounded, this would hang forever"
        );

        run_task.abort();
        idle_client.abort();
        good_client.abort();
    }

    /// RTMP handshake C0 version byte.
    const RTMP_VERSION: u8 = 3;
    /// RTMP handshake C1 length.
    const HANDSHAKE_C1_LEN: usize = 1536;
    /// Handshake reply S0 + S1 + S2 length.
    const HANDSHAKE_REPLY_LEN: usize = 1 + 2 * HANDSHAKE_C1_LEN;

    /// Two sessions' read tasks answer their peers' handshakes while the
    /// route's publisher is not receiving at all: each session's reads are its
    /// own task, not futures the publisher loop polls between its own work.
    #[tokio::test]
    async fn session_reads_progress_while_the_publisher_is_not_receiving() {
        let (tx, _unread) = mpsc::channel(OUTCOMES_PER_SESSION);
        let mut readers = JoinSet::new();
        let mut clients = Vec::new();
        for id in 0..2 {
            let (client, server) = tokio::io::duplex(4 * HANDSHAKE_REPLY_LEN);
            let conn = RtmpConnection::from_stream(
                server,
                RtmpServerConfig::new(
                    rtmp_runtime::server::RtmpServerConfig::for_profile(
                        broadcast_core::Profile::Server,
                    ),
                    crate::source::default_timeouts(),
                ),
            );
            readers.spawn(read_session(
                SessionId::new(id),
                conn,
                Duration::from_secs(30),
                tx.clone(),
            ));
            clients.push(client);
        }
        for mut client in clients {
            let mut c0c1 = vec![RTMP_VERSION];
            c0c1.extend_from_slice(&[0u8; HANDSHAKE_C1_LEN]);
            client.write_all(&c0c1).await.expect("write C0+C1");
            let mut reply = vec![0u8; HANDSHAKE_REPLY_LEN];
            tokio::time::timeout(Duration::from_secs(10), client.read_exact(&mut reply))
                .await
                .expect("the handshake reply arrives with nobody receiving outcomes")
                .expect("read S0+S1+S2");
            assert_eq!(reply[0], RTMP_VERSION);
        }
    }

    /// A persistent `accept()` error must not end the pump: it backs off and
    /// keeps accepting, so the connection after the errors is still delivered
    /// and the route never goes permanently dead (audit 20 finding 1 — the
    /// old `Err` arm broke the loop on the first error). MUTATION VERIFIED:
    /// restoring `break` in the `Err` arm makes this test time out waiting
    /// for the third accepted connection.
    #[tokio::test]
    async fn the_accept_pump_backs_off_through_errors_and_keeps_accepting() {
        let (tx, mut rx) = mpsc::channel(ACCEPT_QUEUE_CAPACITY);
        let notify = Arc::new(tokio::sync::Notify::new());
        let cancel = tokio_util::sync::CancellationToken::new();
        let dead = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicUsize::new(0));
        let source_calls = Arc::clone(&calls);
        let accept = move || {
            let n = source_calls.fetch_add(1, Ordering::SeqCst);
            async move {
                if n < 2 {
                    Err(std::io::Error::from_raw_os_error(24 /* EMFILE */))
                } else {
                    Ok(n as u8)
                }
            }
        };
        let pump = tokio::spawn(accept_pump(
            accept,
            tx,
            notify,
            cancel.clone(),
            Arc::clone(&dead),
        ));
        let got = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("the pump still accepts after two listen-socket errors")
            .expect("the accepted connection is delivered");
        assert_eq!(got, 2);
        assert!(!dead.load(Ordering::SeqCst), "the pump is still running");
        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(10), pump)
            .await
            .expect("cancel ends the pump")
            .expect("pump task");
        assert!(dead.load(Ordering::SeqCst), "an ended pump is marked dead");
    }

    /// Once the pump has ended, the next `ensure_infra` binds afresh instead
    /// of handing back the cached receiver whose pump is gone (audit 20
    /// finding 1). On the old `OnceCell` shape this returns the same `Arc`
    /// forever, so every later attempt fails at once on `Disconnected`.
    #[tokio::test]
    async fn a_dead_accept_pump_is_rebound_by_the_next_ensure_infra() {
        let route = RtmpRoute::new("cam-rtmp", "127.0.0.1:0");
        let first = route.ensure_infra().await.expect("first bind");
        first.cancel.cancel();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !first.dead.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "the accept pump did not end");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let second = route.ensure_infra().await.expect("rebind");
        assert!(
            !Arc::ptr_eq(&first, &second),
            "a dead pump's infrastructure must not be reused"
        );
        second.cancel.cancel();
    }

    /// Dropping the route drops its infrastructure, which cancels the accept
    /// pump and releases the listen socket so the same port can be bound
    /// again.
    #[tokio::test]
    async fn dropping_the_route_releases_its_listen_port() {
        let route = RtmpRoute::new("cam-rtmp-drop", "127.0.0.1:0");
        let infra = route.ensure_infra().await.expect("bind");
        let addr = infra.local_addr;
        drop(infra);
        drop(route);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match std::net::TcpListener::bind(addr) {
                Ok(_) => break,
                Err(e) => {
                    assert!(
                        Instant::now() < deadline,
                        "the route drop must release the listen port: {e}"
                    );
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }
    }

    /// The `rtmp` input kind's reader damage reaches the route's damage
    /// metric: an RTMP session's own report is the same `SessionEvent::Damage`
    /// every other source publishes, and the route renders it labelled with
    /// the kind an operator configured.
    #[tokio::test]
    async fn a_session_report_reaches_the_route_damage_metric() {
        const ROUTE: &str = "rtmp-damage-probe";
        const KIND: &str = "rtmp";
        crate::prometheus::install();
        let (_client, server) = tokio::io::duplex(65_536);
        let conn = RtmpConnection::from_stream(
            server,
            RtmpServerConfig::new(
                rtmp_runtime::server::RtmpServerConfig::for_profile(
                    broadcast_core::Profile::Server,
                ),
                crate::source::default_timeouts(),
            ),
        );
        let route = std::sync::Arc::new(
            RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(Duration::from_secs(1))
                    .with_part_target(Duration::from_millis(500))
                    .with_window_segments(8),
            )
            .with_name(ROUTE)
            .with_input_kind(KIND),
        );
        let mut driver = media_plane::ingress::IngestDriver::new(
            RtmpIngestSession::new(conn, None),
            crate::source::base_ingest_config(handshake()).with_trunk(trunk_config()),
        );
        let report = broadcast_core::damage::Damage::new(
            broadcast_core::damage::DamageKind::MediaUnitDropped,
            broadcast_core::damage::Severity::Degraded,
            "RTMP message",
        );
        driver.feed(
            &[ServerEvent::Damage(Box::new(report))],
            stage::Instant::ZERO,
        );
        let mut progress = crate::source::DriverProgress::new();
        crate::source::advance_route(&mut driver, &route, &mut progress).await;
        let line = crate::testutil::rendered_line(
            "multimux_source_damage_total",
            &[("route", ROUTE), ("source", KIND)],
        );
        assert!(
            line.is_some(),
            "an RTMP session report must reach the route's damage metric"
        );
    }

    /// `next_events_for_test` hands a real batch of protocol events back.
    #[tokio::test]
    async fn next_events_for_test_reads_a_real_batch() {
        let fixture = load_fixture();
        let (mut client, server) = tokio::io::duplex(fixture.len() + 65_536);
        let conn = RtmpConnection::from_stream(
            server,
            RtmpServerConfig::new(
                rtmp_runtime::server::RtmpServerConfig::for_profile(
                    broadcast_core::Profile::Server,
                ),
                crate::source::default_timeouts(),
            ),
        );
        let mut session = RtmpIngestSession::new(conn, None);
        client
            .write_all(&fixture)
            .await
            .expect("write the publish fixture");
        let drain = tokio::spawn(async move {
            let mut sink = [0u8; 8192];
            while matches!(client.read(&mut sink).await, Ok(n) if n > 0) {}
        });
        let events = tokio::time::timeout(Duration::from_secs(10), session.next_events_for_test())
            .await
            .expect("the read must not hang")
            .expect("the read must not fail")
            .expect("the fixture carries events");
        drain.abort();
        assert!(!events.is_empty(), "the batch must carry events");
    }

    /// Every demux event a committed real FLV publish produces.
    fn real_demux_events() -> Vec<DemuxEvent> {
        let flv = test_fixtures::read("flv/av.flv");
        let mut demux = StreamingFlvDemux::new(transmux::FlvDemuxLimits::for_profile(
            broadcast_core::Profile::Server,
        ));
        demux.feed(&flv).expect("feed the FLV fixture");
        std::iter::from_fn(|| demux.poll_event()).collect()
    }

    /// Establishment is announced exactly once; a track added after it is
    /// ignored rather than joining the announced set.
    #[test]
    fn establishment_is_announced_once_and_late_tracks_are_ignored() {
        let mut events = FlvEvents::default();
        events.ingest(real_demux_events());
        let first: Vec<SessionEvent> = std::iter::from_fn(|| events.pending.pop_front()).collect();
        assert_eq!(
            first
                .iter()
                .filter(|e| matches!(e, SessionEvent::NewProgram { .. }))
                .count(),
            1,
            "the program is announced once"
        );
        assert_eq!(
            first
                .iter()
                .filter(|e| matches!(e, SessionEvent::Established))
                .count(),
            1,
            "the handshake completes once"
        );
        assert!(
            first
                .iter()
                .any(|e| matches!(e, SessionEvent::Sample { .. })),
            "the establishing samples are re-emitted"
        );
        let announced = events.specs.len();
        assert!(announced >= 2, "the fixture resolves both tracks");

        events.ingest(real_demux_events());
        let later: Vec<SessionEvent> = std::iter::from_fn(|| events.pending.pop_front()).collect();
        assert!(
            later.iter().all(|e| !matches!(
                e,
                SessionEvent::NewProgram { .. } | SessionEvent::Established
            )),
            "a later batch must not re-announce the program"
        );
        assert!(
            later
                .iter()
                .any(|e| matches!(e, SessionEvent::Sample { .. })),
            "a later batch still carries its samples"
        );
        assert_eq!(
            events.specs.len(),
            announced,
            "tracks added after establishment do not join the announced set"
        );
    }

    /// The RTMP `connect` app must match the configured one exactly.
    #[tokio::test]
    async fn a_connected_app_must_match_the_configured_one() {
        let (_client, server) = tokio::io::duplex(64);
        let conn = RtmpConnection::from_stream(
            server,
            RtmpServerConfig::new(
                rtmp_runtime::server::RtmpServerConfig::for_profile(
                    broadcast_core::Profile::Server,
                ),
                crate::source::default_timeouts(),
            ),
        );
        let mut session = RtmpIngestSession::new(conn, Some("live".to_string()));
        let err = session
            .feed(
                &[ServerEvent::Connected {
                    app: "studio".to_string(),
                }],
                stage::Instant::ZERO,
            )
            .expect_err("a mismatched app must fail the session");
        assert!(err.to_string().contains("does not match"), "{err}");
        session
            .feed(
                &[ServerEvent::Connected {
                    app: "live".to_string(),
                }],
                stage::Instant::ZERO,
            )
            .expect("the configured app is accepted");
    }

    /// A read task ends after one terminal outcome instead of reading a dead
    /// connection forever.
    #[tokio::test]
    async fn a_terminal_read_ends_the_read_session_once() {
        let (client, server) = tokio::io::duplex(64);
        let conn = RtmpConnection::from_stream(
            server,
            RtmpServerConfig::new(
                rtmp_runtime::server::RtmpServerConfig::for_profile(
                    broadcast_core::Profile::Server,
                ),
                crate::source::default_timeouts(),
            ),
        );
        drop(client);
        let (tx, mut rx) = mpsc::channel(8);
        let task = tokio::spawn(read_session(
            SessionId::new(0),
            conn,
            Duration::from_millis(100),
            tx,
        ));
        let outcome = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("one outcome arrives")
            .expect("the channel stays open");
        assert!(
            matches!(
                outcome.1,
                ReadOutcome::Eof | ReadOutcome::TransportError(_) | ReadOutcome::TimedOut
            ),
            "a closed connection is terminal"
        );
        tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .expect("the read task must end")
            .expect("join");
    }

    /// A live session stays published across advances; only when it ends is
    /// its program released.
    #[tokio::test]
    async fn a_live_session_stays_published_and_is_released_when_it_ends() {
        let route = RtmpRoute::new("cam-rtmp-release", "127.0.0.1:0");
        let addr = route.bound_addr().await.expect("bind the RTMP listener");
        let route_handle = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let handle = Arc::clone(&route_handle);
        let run_task = tokio::spawn(async move {
            let _ = run_rtmp(&route, trunk_config(), handshake(), &handle).await;
        });
        let fixture = load_fixture();
        let prefix =
            fixture[..fixture_offset_after_first_sample_with_both_tracks(&fixture)].to_vec();
        let client = tokio::spawn(async move {
            let stream = connect_and_write(addr, prefix).await;
            drain_for(stream, Duration::from_secs(60)).await;
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while crate::http::resolve_route_program(&route_handle).is_err() {
            assert!(
                Instant::now() < deadline,
                "the live program must be published"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert_eq!(
                route_handle.active_publisher_len(),
                1,
                "a live session must hold its publisher slot across advances"
            );
        }
        client.abort();
        let deadline = Instant::now() + Duration::from_secs(10);
        while route_handle.active_publisher_len() != 0 {
            assert!(
                Instant::now() < deadline,
                "an ended session must release its publisher slot"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        run_task.abort();
    }

    /// #5246: a publisher that keeps reconnecting replaces the program each time, and the
    /// sessions the window no longer lists are freed.
    #[tokio::test]
    async fn a_reconnecting_publisher_leaves_a_bounded_number_of_sessions() {
        const WINDOW: usize = 8;
        const SESSIONS: usize = 24;
        const SEGMENTS_A_SESSION: usize = 3;
        let route = RtmpRoute::new("cam-rtmp-again", "127.0.0.1:0");
        let addr = route.bound_addr().await.expect("bind the RTMP listener");
        let route_handle = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(WINDOW),
        ));
        let handle = Arc::clone(&route_handle);
        let run_task = tokio::spawn(async move {
            let _ = run_rtmp(&route, trunk_config(), handshake(), &handle).await;
        });
        let fixture = load_fixture();
        let mut trunks: Vec<std::sync::Weak<media_plane::Trunk>> = Vec::new();
        for _ in 0..SESSIONS {
            drop(connect_and_write(addr, fixture.clone()).await);
            let ended = async {
                loop {
                    if let Ok(serving) = crate::http::resolve_route_program(&route_handle) {
                        let trunk = Arc::downgrade(&serving.trunk());
                        if !trunks.iter().any(|t| t.ptr_eq(&trunk))
                            && route_handle.active_publisher_len() == 0
                        {
                            break trunk;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            let trunk = tokio::time::timeout(Duration::from_secs(20), ended)
                .await
                .expect("each connection publishes a new program and ends");
            trunks.push(trunk);
        }
        let live = trunks.iter().filter(|t| t.strong_count() > 0).count();
        let needed = WINDOW.div_ceil(SEGMENTS_A_SESSION) + 2;
        assert!(live <= needed, "{live} of {SESSIONS} sessions alive");
        run_task.abort();
    }

    /// The test trunk configuration is the small one, not `Default`.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[test]
    fn the_test_trunk_config_is_the_small_one() {
        let cfg = trunk_config_for_test();
        assert_eq!(cfg.timed_capacity.get(), 64);
        assert_eq!(cfg.sparse_capacity.get(), 16);
        assert_eq!(cfg.segment_capacity.get(), 8);
        assert_eq!(cfg.event_capacity.get(), 8);
        assert_eq!(cfg.part_capacity.get(), 8);
    }

    /// `session_count` is the live admission count and `wait_for_sessions`
    /// returns it once the requested number is reached (and times out when
    /// it is not).
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn session_count_and_wait_for_sessions_report_admissions() {
        let (addr, shared, cancel) = serve_for_test_with_read_load().await;
        assert_eq!(shared.session_count(), 0, "no session yet");
        let _first = TcpStream::connect(addr)
            .await
            .expect("connect the first publisher");
        let _second = TcpStream::connect(addr).await.expect("connect the second");
        let admitted = tokio::time::timeout(
            Duration::from_secs(10),
            shared.wait_for_sessions(2, Duration::from_secs(5)),
        )
        .await
        .expect("wait_for_sessions must not hang")
        .expect("two sessions are admitted");
        assert_eq!(admitted, 2);
        assert_eq!(shared.session_count(), 2);
        let timed_out = tokio::time::timeout(
            Duration::from_secs(10),
            shared.wait_for_sessions(3, Duration::from_millis(100)),
        )
        .await
        .expect("wait_for_sessions must not hang")
        .is_err();
        assert!(timed_out, "a third session is never admitted");
        cancel.cancel();
    }

    #[derive(Clone, Copy)]
    enum Traffic {
        Pings,
        Unsupported,
        SlowAudioFrame,
    }

    const SLOT_READ_IDLE: Duration = Duration::from_millis(300);
    const SLOT_BOUND: Duration = Duration::from_secs(6);
    const SLOW_FRAME_LEN: usize = 100;
    const SLOW_FRAME_PIECE: usize = 1;
    const SLOW_FRAME_PERIOD: Duration = Duration::from_millis(15);
    const KEEPALIVE_PERIOD: Duration = Duration::from_millis(50);
    const PUBLISH_STREAM: u32 = 1;
    const AUDIO_CSID: u32 = 4;
    const NOISE_CSID: u32 = 20;
    const DATA_AMF3: u8 = 15;
    const AAC_RAW_TAG: [u8; 2] = [0xAF, 0x01];

    /// A publisher that has sent real media, then only `traffic`: how long it held the
    /// route's one session slot (`None`: still holding when `bound` ran out).
    async fn slot_held_for(
        timeouts: Timeouts,
        traffic: Traffic,
        bound: Duration,
    ) -> Option<Duration> {
        use rtmp_runtime::chunk::{ChunkWriter, Message};
        use rtmp_runtime::ids::{ChunkStreamId, MessageStreamId, Timestamp};
        use rtmp_runtime::message::{MessageTypeId, UserControl};

        let route = RtmpRoute::new("cam-rtmp-slot", "127.0.0.1:0")
            .with_max_sessions(1)
            .with_timeouts(timeouts);
        let addr = route.bound_addr().await.expect("bind the RTMP listener");
        let infra = route.ensure_infra().await.expect("infra");
        let route_handle = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(8),
        ));
        let for_task = Arc::clone(&route_handle);
        let run_task = tokio::spawn(async move {
            let _ = run_rtmp(&route, trunk_config(), handshake(), &for_task).await;
        });
        let fixture = load_fixture();
        let prefix = fixture_offset_after_first_sample_with_both_tracks(&fixture);
        let (mut read_half, mut write_half) = TcpStream::connect(addr)
            .await
            .expect("connect to the RTMP listener")
            .into_split();
        let drain = tokio::spawn(async move {
            let mut sink = [0u8; 8192];
            while matches!(read_half.read(&mut sink).await, Ok(n) if n > 0) {}
        });
        write_half
            .write_all(&fixture[..prefix])
            .await
            .expect("write the publish");
        let began = tokio::time::Instant::now();
        while infra.session_count.load(Ordering::SeqCst) == 0 {
            assert!(began.elapsed() < Duration::from_secs(10), "admitted");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let mut writer = ChunkWriter::new();
        let message = |kind: MessageTypeId, csid: u32, payload: Vec<u8>| Message {
            chunk_stream_id: ChunkStreamId::new(csid),
            timestamp: Timestamp::ZERO,
            message_type_id: kind,
            message_stream_id: MessageStreamId::new(PUBLISH_STREAM),
            payload,
        };
        let freed = |infra: &RtmpInfra| infra.session_count.load(Ordering::SeqCst) == 0;
        let started = tokio::time::Instant::now();
        let held = match traffic {
            Traffic::SlowAudioFrame => {
                let mut payload = AAC_RAW_TAG.to_vec();
                payload.resize(SLOW_FRAME_LEN, 0);
                let wire = writer
                    .write(&message(MessageTypeId::Audio, AUDIO_CSID, payload))
                    .expect("frame");
                let (head, body) = wire.split_at(wire.len() - (SLOW_FRAME_LEN - AAC_RAW_TAG.len()));
                write_half.write_all(head).await.expect("header");
                let mut result = None;
                for piece in body.chunks(SLOW_FRAME_PIECE) {
                    write_half.write_all(piece).await.expect("piece");
                    tokio::time::sleep(SLOW_FRAME_PERIOD).await;
                    if freed(&infra) {
                        result = Some(started.elapsed());
                        break;
                    }
                }
                assert!(
                    started.elapsed() > SLOT_READ_IDLE * 3,
                    "the frame outlasts read_idle"
                );
                result
            }
            Traffic::Pings | Traffic::Unsupported => {
                let mut result = None;
                while started.elapsed() < bound {
                    let noise = match traffic {
                        Traffic::Pings => UserControl::PingRequest(1).to_message().expect("ping"),
                        _ => message(MessageTypeId::from(DATA_AMF3), NOISE_CSID, vec![0; 8]),
                    };
                    let _ = write_half
                        .write_all(&writer.write(&noise).expect("noise"))
                        .await;
                    tokio::time::sleep(KEEPALIVE_PERIOD).await;
                    if freed(&infra) {
                        result = Some(started.elapsed());
                        break;
                    }
                }
                result
            }
        };
        run_task.abort();
        drain.abort();
        held
    }

    fn slot_timeouts() -> Timeouts {
        crate::source::default_timeouts().with_read_idle(SLOT_READ_IDLE)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_publisher_that_stops_sending_media_loses_its_slot_after_the_routes_read_idle() {
        let held = slot_held_for(slot_timeouts(), Traffic::Pings, SLOT_BOUND).await;
        let held = held.expect("pings are not media: the slot is freed");
        assert!(held >= SLOT_READ_IDLE && held < SLOT_BOUND, "{held:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unsupported_messages_do_not_keep_a_publishers_slot() {
        let held = slot_held_for(slot_timeouts(), Traffic::Unsupported, SLOT_BOUND).await;
        let held = held.expect("Data AMF3 is dropped, not media: the slot is freed");
        assert!(held >= SLOT_READ_IDLE && held < SLOT_BOUND, "{held:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_large_frame_is_not_cut_by_read_idle() {
        let held = slot_held_for(slot_timeouts(), Traffic::SlowAudioFrame, SLOT_BOUND).await;
        assert_eq!(
            held, None,
            "bytes of a frame arriving steadily keep the slot"
        );
    }
}
