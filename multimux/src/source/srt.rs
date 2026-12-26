//! SRT (Secure Reliable Transport) ingest source (issue #739; ported onto
//! the media-plane ingress traits at plan step 5a): an [`srt_runtime::io`]
//! socket (listener or caller mode) carrying an MPEG-2 Transport Stream,
//! feeding the shared [`media_plane::ts_session::TsIngestSession`].
//!
//! Like [`crate::source::ts_udp`] and [`crate::source::ts_http`], this module
//! owns **only the transport** — all PAT/PMT/PES demuxing and
//! `DemuxEvent`→`SessionEvent` translation (including the B5 mid-stream
//! `NewProgram` handling) lives in [`media_plane::ts_session`]. Before this
//! port this file carried its own near-identical copy of that drain loop.
//!
//! SRT has two connection modes ([`draft-sharabayko-srt-01`] §3), and after
//! this port they are **no longer symmetric in how well they fit the plane**:
//!
//! - **Caller** ([`SrtRoute::new_caller`], [`run_srt_caller`]): dials out to
//!   a remote SRT listener. Fits [`Dialer`] cleanly — see below.
//! - **Listener** ([`SrtRoute::new_listener`], [`run_srt_listener_once`]):
//!   binds a UDP port and accepts inbound Callers. **Deliberately does not
//!   implement [`media_plane::ingress::Listener`]** — see
//!   [Why listener mode is not a `Listener` yet](#why-listener-mode-is-not-a-listener-yet).
//!
//! # Caller mode
//!
//! [`run_srt_caller`] opens a relay-mode [`broadcast_client::Session`] on `srt://remote` and
//! runs it through the shared session host (`crate::source::client_host`): the session owns
//! the INDUCTION/CONCLUSION handshake, the ARQ receiver and TSBPD delivery, and the host performs
//! its connected UDP socket.
//!
//! # Listener mode
//!
//! Listener mode still uses `srt_runtime::io` (`SrtListener`/`SrtSocket`), because
//! `broadcast-client`'s session is a caller.
//!
//! # The listener's sans-IO gap
//!
//! `srt_runtime::io` composes the sans-IO `ListenerHandshake`, `arq::Receiver` and
//! `tsbpd::TsbpdScheduler` inside a private `Driver` that owns the socket on a spawned task; the
//! only public handle, `SrtSocket`, is a pair of `mpsc` channels. A sans-IO listener session, as
//! `broadcast-client` has for the caller, is the prerequisite for the listener redesign below.
//!
//! # Why listener mode is not a `Listener` yet
//!
//! [`media_plane::ingress::Listener`] is `poll_accept() -> Result<Option<Session>>`
//! — a **non-blocking** poll, so [`media_plane::ingress::ListenDriver`] can
//! admit and drive up to `max_sessions` concurrently. `SrtListener::accept`
//! is `pub async fn accept(&mut self)` — a blocking `.await` with no
//! `poll_accept`/`try_accept` variant — and it takes `&mut self`, so it
//! cannot even be shared without a `Mutex`. Worse, internally the listener
//! and *every* accepted connection share one `UdpSocket` (`drain_completed`
//! hands each new connection an `Arc::clone` of it), so "accept another
//! while N are live" is not a `multimux` concern at all: it is a
//! demultiplexing responsibility inside `srt-runtime`.
//!
//! So this module keeps listener mode at today's semantics —
//! [`run_srt_listener_once`] accepts exactly one Caller and drives it, which
//! is precisely what the pre-5a `connect()` did — and does **not** pretend
//! to satisfy a trait it cannot honour. The scoped cost of closing this is
//! recorded in this crate's CHANGELOG rather than guessed at here.
//!
//! # Encryption
//!
//! With a passphrase ([`SrtRoute::with_encryption`]) `srt-runtime` negotiates
//! the keys, follows the peer's key refreshes and decrypts the payload
//! (`draft-sharabayko-srt-01` §6). There is no fallback: a listener refuses a
//! Caller that does not encrypt or has another passphrase, a caller refuses
//! such a listener, a packet sent in the clear on an encrypted connection is
//! dropped and counted as damage, and a listener without a passphrase refuses a
//! Caller that encrypts. What a listener refused is logged with a limit.
//!
//! # The end of a stream, and what was lost
//!
//! A Caller that closes cleanly loses nothing: `srt-runtime` delivers the
//! packets still waiting for their play time, at most one latency after the
//! Caller left, and only then reports the end. What it had to give up on is
//! counted and logged as this route's damage.
//!
//! [`draft-sharabayko-srt-01`]: https://datatracker.ietf.org/doc/html/draft-sharabayko-srt-01

#[cfg(all(test, feature = "whip", feature = "whep"))]
use broadcast_core::ids::TrackId;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::stage;
use broadcast_net::net::UdpOptions;
use media_plane::ingress::{Dialer, HandshakePolicy, IngestDriver};
use media_plane::trunk::TrunkConfig;
use srt_runtime::HandshakeConfig;
use srt_runtime::io::{IoConfig, SrtEvent, SrtListener, SrtSocket, SrtSocketConfig};
use std::num::NonZeroU32;

/// The tokio adapter's sizes, timers and listener bounds every SRT socket of this crate runs
/// with: the `Server` preset. An encrypted connection takes no packet sent in the clear.
pub(crate) fn io_config() -> IoConfig {
    IoConfig::for_profile(broadcast_core::Profile::Server).with_cleartext_refused()
}
use tokio::sync::{Mutex, OnceCell};

use crate::error::{MultimuxError, Result};
use crate::source::client_host::{EventIngest, SessionLabels, SessionStep};
use crate::source::srt_refusals::SrtRefusalLog;
use crate::source::{Source, Timeouts};
use media_plane::ts_session::TsIngestSession;

/// An SRT-over-MPEG-TS route, in either listener (bind + accept) or caller
/// (dial out) mode — see the module doc. Replaces the old (pre-5a)
/// `SrtSource`.
pub struct SrtRoute {
    name: String,
    /// Listener bind address (`Some`) — mutually exclusive with `remote`.
    /// Enforced by [`crate::config::InputSpec::Srt`]'s `validate`.
    listen: Option<String>,
    /// Caller dial-out address (`Some`) — mutually exclusive with `listen`.
    remote: Option<String>,
    stream_id: Option<String>,
    latency: Option<Duration>,
    encryption: crate::config::SrtEncryptionSpec,
    /// The socket options of the route's UDP socket; `UdpOptions::new()` (every
    /// option at the system's value) unless the config sets them.
    udp: UdpOptions,
    timeouts: Timeouts,
    /// Config-supplied ceiling on one PID's in-progress PES unit; `None` (the
    /// demux default) is unlimited.
    max_pes_unit_bytes: Option<std::num::NonZeroUsize>,
    damaged_units: transmux::UnitLossPolicy,
    /// Sample bytes the session may hold queued for the host.
    live_event_queue_bytes: usize,
    /// Bind-once, reuse-forever (listener mode only) — see the module doc.
    /// [`SrtListener::accept`] takes `&mut self`, hence the `Mutex` (an
    /// `OnceCell` alone only gives shared access).
    listener: OnceCell<BoundListener>,
}

#[derive(Clone)]
struct BoundListener {
    listener: Arc<Mutex<SrtListener>>,
    refusals: Arc<Mutex<SrtRefusalLog>>,
}

/// Manual `Debug`: `listener`'s inner `SrtListener` has no `Debug` impl of
/// its own to derive over.
impl std::fmt::Debug for SrtRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SrtRoute")
            .field("name", &self.name)
            .field("listen", &self.listen)
            .field("remote", &self.remote)
            .field("stream_id", &self.stream_id)
            .field("latency", &self.latency)
            .field("encryption", &self.encryption)
            .finish()
    }
}

impl SrtRoute {
    /// Build a listener-mode route: binds `listen` (lazily, on first accept)
    /// and accepts the next Caller — see the module doc.
    pub fn new_listener(name: impl Into<String>, listen: impl Into<String>) -> Self {
        SrtRoute {
            name: name.into(),
            listen: Some(listen.into()),
            remote: None,
            stream_id: None,
            latency: None,
            encryption: Default::default(),
            udp: UdpOptions::new(),
            timeouts: crate::source::default_timeouts(),
            max_pes_unit_bytes: None,
            damaged_units: transmux::UnitLossPolicy::DeliverFlagged,
            live_event_queue_bytes: crate::source::DEFAULT_LIVE_EVENT_QUEUE_BYTES,
            listener: OnceCell::new(),
        }
    }

    /// Build a caller-mode route: dials `remote` fresh on every connect.
    pub fn new_caller(name: impl Into<String>, remote: impl Into<String>) -> Self {
        SrtRoute {
            name: name.into(),
            listen: None,
            remote: Some(remote.into()),
            stream_id: None,
            latency: None,
            encryption: Default::default(),
            udp: UdpOptions::new(),
            timeouts: crate::source::default_timeouts(),
            max_pes_unit_bytes: None,
            damaged_units: transmux::UnitLossPolicy::DeliverFlagged,
            live_event_queue_bytes: crate::source::DEFAULT_LIVE_EVENT_QUEUE_BYTES,
            listener: OnceCell::new(),
        }
    }

    /// Sets the Stream ID to advertise (`draft-sharabayko-srt-01` §3.2.1.3)
    /// — caller mode only.
    #[must_use]
    pub fn with_stream_id(mut self, id: Option<String>) -> Self {
        self.stream_id = id;
        self
    }

    /// Overrides the negotiated TSBPD latency (`draft-sharabayko-srt-01`
    /// §4.3.1.2); `None` keeps [`srt_runtime::HandshakeConfig::for_profile`]'s value.
    #[must_use]
    pub fn with_latency(mut self, latency: Option<Duration>) -> Self {
        self.latency = latency;
        self
    }

    /// Encrypts the route's connections: a peer without the same passphrase
    /// is refused.
    #[must_use]
    pub fn with_encryption(mut self, encryption: crate::config::SrtEncryptionSpec) -> Self {
        self.encryption = encryption;
        self
    }

    /// Sets the socket options of the route's UDP socket (`SO_RCVBUF`, reuse).
    #[must_use]
    pub fn with_udp_options(mut self, udp: UdpOptions) -> Self {
        self.udp = udp;
        self
    }

    /// Overrides the default [`Timeouts`].
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Sets what the TS demuxer does with a damaged access unit.
    #[must_use]
    pub fn with_damaged_units(mut self, damaged_units: transmux::UnitLossPolicy) -> Self {
        self.damaged_units = damaged_units;
        self
    }

    /// Sets the config-supplied PES unit ceiling; `None` is unlimited.
    #[must_use]
    pub fn with_max_pes_unit_bytes(mut self, max: Option<std::num::NonZeroUsize>) -> Self {
        self.max_pes_unit_bytes = max;
        self
    }

    /// Sets the sample bytes the session may hold queued for the host, from
    /// the configuration.
    #[must_use]
    pub fn with_live_event_queue_bytes(mut self, bytes: usize) -> Self {
        self.live_event_queue_bytes = bytes;
        self
    }

    fn handshake_config(&self) -> Result<HandshakeConfig> {
        let mut cfg = srt_runtime::handshake_sm::HandshakeConfig::for_profile(
            broadcast_core::Profile::Server,
        )
        .with_stream_id(self.stream_id.clone());
        if let Some(latency) = self.latency {
            cfg.latency = latency;
        }
        self.encryption
            .apply(cfg)
            .map_err(|e| MultimuxError::Connect {
                reason: format!("srt: {e}"),
            })
    }

    async fn ensure_listener(&self) -> Result<BoundListener> {
        let listen = self.listen.as_ref().ok_or_else(|| MultimuxError::Connect {
            reason: "srt: accept_listener on a caller-mode route".into(),
        })?;
        let cfg = self.handshake_config()?;
        self.listener
            .get_or_try_init(|| async {
                SrtListener::bind(
                    listen.as_str(),
                    SrtSocketConfig::new(cfg.clone(), io_config(), self.udp.clone()),
                )
                .await
                .inspect(|l| match l.recv_buffer_size() {
                    Ok(granted) => tracing::info!(
                        route = %self.name,
                        recv_buffer_requested = self.udp.recv_buffer_bytes.map(NonZeroU32::get),
                        recv_buffer_granted = granted,
                        "SRT listener receive buffer"
                    ),
                    Err(e) => tracing::warn!(
                        route = %self.name,
                        error = %e,
                        "SRT listener receive buffer unreadable"
                    ),
                })
                .map(|l| BoundListener {
                    refusals: Arc::new(Mutex::new(SrtRefusalLog::new(
                        self.name.clone(),
                        self.encryption.is_on(),
                        l.refusals(),
                    ))),
                    listener: Arc::new(Mutex::new(l)),
                })
                .map_err(|e| MultimuxError::Connect {
                    reason: format!("srt: bind {listen}: {e}"),
                })
            })
            .await
            .cloned()
    }

    /// The address the listener is actually bound to, binding it first if
    /// needed — a test hands this to its Caller instead of reserving a port
    /// and racing to re-bind it.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) async fn bound_addr(&self) -> Result<std::net::SocketAddr> {
        let listener = self.ensure_listener().await?.listener;
        let guard = listener.lock().await;
        guard.local_addr().map_err(|e| MultimuxError::Connect {
            reason: format!("srt: local address: {e}"),
        })
    }
}

impl Source for SrtRoute {
    fn stream_name(&self) -> &str {
        &self.name
    }
}

/// Constructs a [`TsIngestSession`] — performs **no I/O**. The SRT
/// handshake lives in [`accept_listener`]; see the module
/// doc for why it cannot move onto `poll_transmit`/`feed`.
#[derive(Clone, Copy, Debug, Default)]
pub struct SrtDialer {
    /// The route's config-supplied PES unit ceiling; `None` is unlimited.
    max_pes_unit_bytes: Option<core::num::NonZeroUsize>,
    damaged_units: transmux::UnitLossPolicy,
}

impl SrtDialer {
    /// A dialer whose session bounds one PID's in-progress PES unit at `max`
    /// bytes; `None` is the demux's unlimited default.
    pub fn new(max_pes_unit_bytes: Option<core::num::NonZeroUsize>) -> Self {
        SrtDialer {
            max_pes_unit_bytes,
            damaged_units: transmux::UnitLossPolicy::DeliverFlagged,
        }
    }

    /// This dialer with the policy for a damaged access unit set.
    #[must_use]
    pub fn with_damaged_units(mut self, damaged_units: transmux::UnitLossPolicy) -> Self {
        self.damaged_units = damaged_units;
        self
    }
}

impl Dialer for SrtDialer {
    type Session = TsIngestSession;
    /// Construction cannot fail — the accept itself belongs to
    /// [`accept_listener`], the I/O side.
    type Error = Infallible;

    fn dial(&mut self) -> core::result::Result<TsIngestSession, Infallible> {
        Ok(TsIngestSession::new(crate::source::ts_session_limits(
            self.max_pes_unit_bytes,
            self.damaged_units,
        ))
        .with_backlog_drop_observer(crate::source::count_ts_backlog_dropped))
    }
}

/// Binds `route`'s listener (once ever, lazily) and accepts the next inbound
/// Caller.
///
/// Deliberately **unbounded**: waiting for an inbound Caller to show up is
/// idle (nothing is wrong), not stalled — the same reasoning the pre-5a
/// `connect()` used, preserved so the accept side's behaviour is unchanged
/// by this port. The post-accept read is bounded by
/// [`Timeouts::read_idle`] in the drive loop's first bounded read.
pub async fn accept_listener(route: &SrtRoute) -> Result<SrtSocket> {
    let listener = route.ensure_listener().await?.listener;

    // Guard dropped at the end of this call, before any read loop — an
    // accepted-but-unresolved connection must never hold the listener lock.
    let mut guard = listener.lock().await;
    guard.accept().await.map_err(|e| MultimuxError::Connect {
        reason: format!("srt: accept: {e}"),
    })
}

/// The SRT source's [`IngestStep`](crate::source::driver::IngestStep): one
/// bounded payload receive, feeding the driver and the route's DVR EIT
/// tracker. Fires the one-shot `on_driver` handoff after the first payload.
pub(crate) struct SrtStep<F: FnOnce(&IngestDriver<TsIngestSession>)> {
    pub sock: SrtSocket,
    pub start: tokio::time::Instant,
    pub route_handle: std::sync::Arc<crate::route::RouteHandle>,
    pub handoff: Option<F>,
}

impl<F: FnOnce(&IngestDriver<TsIngestSession>) + Send>
    crate::source::driver::IngestStep<TsIngestSession> for SrtStep<F>
{
    async fn step(
        &mut self,
        driver: &mut IngestDriver<TsIngestSession>,
        window: Duration,
    ) -> crate::source::driver::StepOutcome {
        use crate::source::driver::StepOutcome;
        let payload = match tokio::time::timeout(window, self.sock.recv_event()).await {
            Ok(Ok(Some(SrtEvent::Payload(payload)))) => payload,
            Ok(Ok(Some(SrtEvent::Damage(damage)))) => {
                driver.session_mut().damage(damage);
                return StepOutcome::Received;
            }
            Ok(Ok(Some(_))) => return StepOutcome::Received,
            Ok(Ok(None)) => return StepOutcome::Eof,
            Ok(Err(e)) => {
                return StepOutcome::Failed(MultimuxError::Connect {
                    reason: format!("srt recv: {e}"),
                });
            }
            Err(_) => return StepOutcome::Idle,
        };
        let now = stage::Instant::from_instant(
            self.start.into_std(),
            tokio::time::Instant::now().into_std(),
        );
        driver.feed(&payload, now);
        self.route_handle.feed_si_ts(&payload);
        if let Some(f) = self.handoff.take() {
            f(driver);
        }
        StepOutcome::Received
    }

    fn stalled(&self, read: Duration) -> MultimuxError {
        MultimuxError::Connect {
            reason: format!("srt recv: no data within {read:?}"),
        }
    }
}

/// Drives an already-open `sock` through a fresh [`TsIngestSession`] until
/// the peer shuts down or a read fails — shared by both modes, since once
/// the socket exists caller and listener are identical.
///
/// `on_driver` is invoked once, immediately after the **first** payload has
/// been fed, so a caller can subscribe to a [`media_plane::trunk::Trunk`]
/// the moment one exists: a `Trunk` subscription starts from *now* and sees
/// no backlog, so subscribing only after this function returns would observe
/// nothing.
///
/// Returns `Ok(())` on a clean peer shutdown (the driver is left
/// [`media_plane::ingress::HealthState::Ended`]) and `Err` on a genuine
/// failure.
///
/// `route_handle` is the driver-backed registry side of issue #805 task 2 —
/// see `crate::source::rtsp::run_rtsp`'s own doc for what
/// `crate::source::report_driver_progress` does with it each iteration
/// (called alongside, not instead of, `on_driver`).
///
/// `max_pes_unit_bytes` bounds one PID's in-progress PES unit (the route's
/// config-supplied ceiling); `None` is the demux's unlimited default.
pub async fn drive_socket(
    sock: SrtSocket,
    read_timeout: Duration,
    max_pes_unit_bytes: Option<core::num::NonZeroUsize>,
    damaged_units: transmux::UnitLossPolicy,
    trunk_config: TrunkConfig,
    handshake: HandshakePolicy,
    route_handle: &std::sync::Arc<crate::route::RouteHandle>,
    on_driver: impl FnOnce(&IngestDriver<TsIngestSession>) + Send,
) -> Result<()> {
    let mut dialer = SrtDialer::new(max_pes_unit_bytes).with_damaged_units(damaged_units);
    let session = dialer
        .dial()
        .unwrap_or_else(|never: Infallible| match never {});
    let driver = IngestDriver::new(
        session,
        crate::source::base_ingest_config(handshake).with_trunk(trunk_config),
    );
    let mut step = SrtStep {
        sock,
        start: tokio::time::Instant::now(),
        route_handle: std::sync::Arc::clone(route_handle),
        handoff: Some(on_driver),
    };
    // SRT has no `poll_transmit`; the scaffold still bounds the (unused)
    // write half (defect 4 discipline).
    let mut sink = tokio::io::sink();
    let err = crate::source::driver::run_ingest_scaffold(
        driver,
        route_handle,
        tokio_util::sync::CancellationToken::new(),
        crate::source::default_timeouts()
            .with_connect(read_timeout)
            .with_read_idle(read_timeout),
        &mut sink,
        &mut step,
        |never: Infallible| match never {},
    )
    .await;
    // A clean peer shutdown ends the session `Ended`; the scaffold reports
    // that as a `Connect { "session ended .." }` error (there is no
    // `Ok(())` return path), so map it back to the pre-migration `Ok(())`.
    match err {
        MultimuxError::Connect { reason } if reason.starts_with("session ended") => Ok(()),
        other => Err(other),
    }
}

/// Caller mode: dial `route`'s remote through a relay-mode [`broadcast_client::Session`] and
/// drive it until the peer shuts down or a read fails. The session owns the SRT handshake, the
/// ARQ and TSBPD delivery; the host performs its UDP socket.
///
/// Returns `Ok(())` on a clean peer shutdown and `Err` on a genuine failure.
pub async fn run_srt_caller(
    route: &SrtRoute,
    trunk_config: TrunkConfig,
    handshake: HandshakePolicy,
    route_handle: &std::sync::Arc<crate::route::RouteHandle>,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<()> {
    let remote = route
        .remote
        .as_ref()
        .ok_or_else(|| MultimuxError::Connect {
            reason: "srt: run_srt_caller on a listener-mode route".into(),
        })?;
    let mut config = broadcast_client::Config::for_profile(
        broadcast_core::Profile::Server,
        broadcast_client::SourceKind::Auto,
    )
    .into_relay();
    config.kind = broadcast_client::SourceKind::Srt;
    config.max_queued_bytes = route.live_event_queue_bytes;
    config.ts_http.ts_demux =
        crate::source::ts_demux_limits(route.max_pes_unit_bytes, route.damaged_units);
    config.srt.stream_id.clone_from(&route.stream_id);
    config.srt.udp = route.udp.clone();
    config.srt.encryption =
        route
            .encryption
            .client()
            .map_err(|(key, rule)| MultimuxError::Connect {
                reason: format!("srt: {key:?} {rule}"),
            })?;
    if let Some(latency) = route.latency {
        config.srt.latency = latency;
    }
    let mut config = config.with_timeouts(route.timeouts);
    config.srt.entropy_seed = Some(broadcast_client::SrtEntropySeed::new(
        crate::secure_random::entropy_seed(),
    ));
    let mut step = SessionStep::open(
        &format!("srt://{remote}"),
        config,
        None,
        SessionLabels::new("srt", route.timeouts),
        std::sync::Arc::clone(route_handle),
        true,
    )?;
    let driver = IngestDriver::new(
        EventIngest::new(),
        crate::source::base_ingest_config(handshake).with_trunk(trunk_config),
    );
    let mut sink = tokio::io::sink();
    let err = crate::source::driver::run_ingest_scaffold(
        driver,
        route_handle,
        cancel,
        route.timeouts,
        &mut sink,
        &mut step,
        |never: Infallible| match never {},
    )
    .await;
    match err {
        MultimuxError::Connect { reason } if reason.starts_with("session ended") => Ok(()),
        other => Err(other),
    }
}

/// Listener mode: accept **exactly one** inbound Caller and drive it, then
/// return — today's semantics, unchanged by this port. See
/// [Why listener mode is not a `Listener` yet](self#why-listener-mode-is-not-a-listener-yet)
/// for why this is not `poll_accept`-shaped.
pub async fn run_srt_listener_once(
    route: &SrtRoute,
    trunk_config: TrunkConfig,
    handshake: HandshakePolicy,
    route_handle: &std::sync::Arc<crate::route::RouteHandle>,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<()> {
    let refusals = route.ensure_listener().await?.refusals;
    let mut refusals = refusals.lock().await;
    let served = serve_one_caller(route, trunk_config, handshake, route_handle, cancel);
    tokio::select! {
        ended = served => ended,
        never = refusals.run() => match never {},
    }
}

async fn serve_one_caller(
    route: &SrtRoute,
    trunk_config: TrunkConfig,
    handshake: HandshakePolicy,
    route_handle: &std::sync::Arc<crate::route::RouteHandle>,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<()> {
    let sock = tokio::select! {
        accepted = accept_listener(route) => accepted?,
        () = cancel.cancelled() => {
            return Err(MultimuxError::Connect {
                reason: "cancelled".into(),
            });
        }
    };
    drive_socket(
        sock,
        route.timeouts.read_idle,
        route.max_pes_unit_bytes,
        route.damaged_units,
        trunk_config,
        handshake,
        route_handle,
        |_| {},
    )
    .await
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use crate::route::RouteConfig;
    use crate::testutil::drain;
    use media_plane::ingress::ProgramId;
    use media_plane::trunk::SampleCursor;
    use media_plane::ts_session::test_support::{build_ts_bytes, handshake, trunk_config};
    use parking_lot::Mutex as StdMutex;

    const LOW_LATENCY_MS: u16 = 20;

    /// Loopback biting test (issue #739): a real `SrtSocket` caller connects
    /// to a real listener-mode `SrtRoute` bound to an ephemeral loopback
    /// port and sends a muxed TS stream in SRT-payload-sized (~1316-byte,
    /// TS-packet-aligned) chunks — proving the whole chain
    /// (`SrtListener::accept` → `StreamingTsDemux` → `Trunk`) actually moves
    /// real H.264 samples, not just that the track set resolves.
    ///
    /// MUTATION-CHECKED: make `SrtStep::step` drop the payload (skip
    /// `driver.feed`) and this test's sample-count assertion fails — nothing
    /// ever reaches the `Trunk`.
    #[tokio::test]
    async fn loopback_srt_listener_publish_lands_samples_in_trunk() {
        // A short read timeout: `SrtSocket::drop` does not send the peer an
        // explicit SRT Shutdown control packet, so once the client stops
        // sending, the drive loop would otherwise wait the full default
        // 30 s read timeout before returning.
        let route = SrtRoute::new_listener("cam-srt", "127.0.0.1:0").with_timeouts(
            crate::source::default_timeouts()
                .with_connect(crate::source::default_timeouts().connect)
                .with_read_idle(Duration::from_secs(2)),
        );
        let addr = route.bound_addr().await.expect("bind the SRT listener");
        let ts_bytes = build_ts_bytes(TrackId::new(1), 0xAA, 40);

        let client = tokio::spawn(async move {
            let cfg = srt_runtime::handshake_sm::HandshakeConfig::for_profile(
                broadcast_core::Profile::Server,
            );
            let mut sock = None;
            for _ in 0..200 {
                match SrtSocket::connect(
                    addr,
                    SrtSocketConfig::new(cfg.clone(), io_config(), UdpOptions::new()),
                )
                .await
                {
                    Ok(s) => {
                        sock = Some(s);
                        break;
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
            let mut sock = sock.expect("connect to SrtRoute's listener");
            for chunk in ts_bytes.chunks(7 * 188) {
                sock.send(chunk).await.expect("send TS payload");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        });

        let cursor: Arc<StdMutex<Option<SampleCursor>>> = Arc::new(StdMutex::new(None));
        let cursor_for_cb = Arc::clone(&cursor);
        // HANG GUARD (issue #826): real-SRT listen/accept over loopback UDP
        // normally resolves in ~ms (the client retries every 10ms). Only
        // job is to fail "never accepts" rather than hang, not a timing
        // claim.
        let sock = tokio::time::timeout(Duration::from_secs(60), accept_listener(&route))
            .await
            .expect("accept must not hang")
            .expect("accept");
        let route_handle = Arc::new(crate::route::RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        ));
        // Drive to completion: the client stops sending, so the 300 ms read
        // timeout ends the loop with an `Err` — expected here, and the
        // samples have already landed by then.
        //
        // HANG GUARD (issue #826): backstop around the whole drive loop.
        // The 300 ms read timeout makes the loop return on its own well
        // within this ceiling; this only exists to fail "never returns"
        // rather than hang.
        let _ = tokio::time::timeout(
            Duration::from_secs(60),
            drive_socket(
                sock,
                Duration::from_secs(2),
                None,
                transmux::UnitLossPolicy::Drop,
                trunk_config(),
                handshake(),
                &route_handle,
                move |driver| {
                    if let Some(t) = driver.trunk(ProgramId::new(0)) {
                        *cursor_for_cb.lock() = Some(t.subscribe());
                    }
                },
            ),
        )
        .await;

        let mut guard = cursor.lock();
        let total = guard.as_mut().map(drain).unwrap_or(0);
        assert!(
            total > 0,
            "SRT publish must land real samples in the Trunk, got {total}"
        );
        client.abort();
    }

    /// The `srt` input kind's reader damage reaches the route's damage
    /// metric: a continuity gap in the published TS is lost media, and the
    /// route renders the report labelled with the kind an operator configured.
    #[tokio::test]
    async fn a_damaged_payload_reaches_the_route_damage_metric() {
        const ROUTE: &str = "srt-damage-probe";
        const KIND: &str = "srt";
        const READ_IDLE: Duration = Duration::from_secs(2);
        crate::prometheus::install();
        let route = SrtRoute::new_listener(ROUTE, "127.0.0.1:0").with_timeouts(
            crate::source::default_timeouts()
                .with_connect(crate::source::default_timeouts().connect)
                .with_read_idle(READ_IDLE),
        );
        let addr = route.bound_addr().await.expect("bind the SRT listener");
        let mut ts_bytes = build_ts_bytes(TrackId::new(1), 0xAA, 40);
        // A whole packet missing leaves the stream aligned and skips one
        // continuity counter, the loss a live SRT ingest actually sees.
        let packet = mpeg_ts::ts::TS_PACKET_SIZE;
        let victim = ts_bytes.len() / 2 / packet * packet;
        ts_bytes.drain(victim..victim + packet);

        let client = tokio::spawn(async move {
            let cfg = srt_runtime::handshake_sm::HandshakeConfig::for_profile(
                broadcast_core::Profile::Server,
            );
            let mut sock = None;
            for _ in 0..200 {
                match SrtSocket::connect(
                    addr,
                    SrtSocketConfig::new(cfg.clone(), io_config(), UdpOptions::new()),
                )
                .await
                {
                    Ok(s) => {
                        sock = Some(s);
                        break;
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
            let mut sock = sock.expect("connect to SrtRoute's listener");
            for chunk in ts_bytes.chunks(7 * packet) {
                sock.send(chunk).await.expect("send TS payload");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        });

        let sock = tokio::time::timeout(Duration::from_secs(60), accept_listener(&route))
            .await
            .expect("accept must not hang")
            .expect("accept");
        let route_handle = Arc::new(
            crate::route::RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(std::time::Duration::from_secs(4))
                    .with_part_target(std::time::Duration::from_millis(500))
                    .with_window_segments(4),
            )
            .with_name(ROUTE)
            .with_input_kind(KIND),
        );
        let _ = tokio::time::timeout(
            Duration::from_secs(60),
            drive_socket(
                sock,
                READ_IDLE,
                None,
                transmux::UnitLossPolicy::Drop,
                trunk_config(),
                handshake(),
                &route_handle,
                |_driver| {},
            ),
        )
        .await;
        client.abort();
        let line = crate::testutil::rendered_line(
            "multimux_source_damage_total",
            &[("route", ROUTE), ("source", KIND)],
        );
        assert!(
            line.is_some(),
            "a continuity gap must reach the route's damage metric"
        );
    }

    /// Loopback test for caller mode (issue #739): a real test-owned
    /// `SrtListener` accepts, and a caller-mode `SrtRoute` dials out to it —
    /// proving the caller-mode dial path also resolves real tracks and
    /// delivers real samples into the `Trunk`.
    #[tokio::test]
    async fn loopback_srt_caller_connects_and_yields_samples() {
        let listener_addr = "127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap();
        let mut listener = SrtListener::bind(
            listener_addr,
            SrtSocketConfig::new(
                srt_runtime::handshake_sm::HandshakeConfig::for_profile(
                    broadcast_core::Profile::Server,
                ),
                io_config(),
                UdpOptions::new(),
            ),
        )
        .await
        .expect("listener bind");
        let bound_addr = listener.local_addr().expect("listener local addr");

        let ts_bytes = build_ts_bytes(TrackId::new(1), 0xBB, 40);
        let server = tokio::spawn(async move {
            let mut sock = tokio::time::timeout(Duration::from_secs(30), listener.accept())
                .await
                .expect("SRT handshake: server accept must not hang")
                .expect("listener accept");
            for chunk in ts_bytes.chunks(7 * 188) {
                tokio::time::timeout(Duration::from_secs(30), sock.send(chunk))
                    .await
                    .expect("SRT data: send must not hang")
                    .expect("send TS payload");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        });

        let route = SrtRoute::new_caller("cam-srt-caller", bound_addr.to_string()).with_timeouts(
            crate::source::default_timeouts()
                .with_connect(Duration::from_secs(5))
                .with_read_idle(Duration::from_millis(300)),
        );
        let route_handle = Arc::new(crate::route::RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        ));
        let _ = tokio::time::timeout(
            Duration::from_secs(60),
            run_srt_caller(
                &route,
                trunk_config(),
                handshake(),
                &route_handle,
                tokio_util::sync::CancellationToken::new(),
            ),
        )
        .await;
        let trunk = tokio::time::timeout(Duration::from_secs(30), route_handle.await_first_trunk())
            .await
            .expect("caller-mode SRT handshake must publish a Trunk within 30 s");
        let mut cursor = trunk.subscribe_from_backlog();
        let total = drain(&mut cursor);
        assert!(
            total > 0,
            "caller-mode SRT must land real samples in the Trunk, got {total}"
        );
        server.abort();
    }

    #[tokio::test]
    async fn loopback_srt_caller_with_a_low_latency_route_connects_and_yields_samples() {
        let listener_addr = "127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap();
        let mut listener = SrtListener::bind(
            listener_addr,
            SrtSocketConfig::new(
                srt_runtime::handshake_sm::HandshakeConfig::for_profile(
                    broadcast_core::Profile::Server,
                )
                .with_latency(Duration::from_millis(u64::from(LOW_LATENCY_MS))),
                io_config(),
                UdpOptions::new(),
            ),
        )
        .await
        .expect("listener bind");
        let bound_addr = listener.local_addr().expect("listener local addr");

        let ts_bytes = build_ts_bytes(TrackId::new(1), 0xBB, 40);
        let server = tokio::spawn(async move {
            let mut sock = tokio::time::timeout(Duration::from_secs(30), listener.accept())
                .await
                .expect("SRT handshake: server accept must not hang")
                .expect("listener accept");
            for chunk in ts_bytes.chunks(7 * 188) {
                tokio::time::timeout(Duration::from_secs(30), sock.send(chunk))
                    .await
                    .expect("SRT data: send must not hang")
                    .expect("send TS payload");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        });

        let route = SrtRoute::new_caller("cam-srt-low-latency", bound_addr.to_string())
            .with_latency(Some(Duration::from_millis(u64::from(LOW_LATENCY_MS))))
            .with_timeouts(
                crate::source::default_timeouts()
                    .with_connect(Duration::from_secs(5))
                    .with_read_idle(Duration::from_millis(300)),
            );
        let route_handle = Arc::new(crate::route::RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        ));
        let _ = tokio::time::timeout(
            Duration::from_secs(60),
            run_srt_caller(
                &route,
                trunk_config(),
                handshake(),
                &route_handle,
                tokio_util::sync::CancellationToken::new(),
            ),
        )
        .await;
        let trunk = tokio::time::timeout(Duration::from_secs(30), route_handle.await_first_trunk())
            .await
            .expect("caller-mode SRT handshake must publish a Trunk within 30 s");
        let mut cursor = trunk.subscribe_from_backlog();
        let total = drain(&mut cursor);
        assert!(
            total > 0,
            "caller-mode SRT must land real samples in the Trunk, got {total}"
        );
        server.abort();
    }

    /// A publisher that holds the socket open but goes idle must not hang
    /// the drive loop forever — issue #663 P5.2, preserved from the pre-5a
    /// test of the same intent (now asserting on `run_srt_caller`'s `Err`
    /// rather than `next_samples`'s).
    #[tokio::test]
    async fn drive_socket_times_out_when_source_goes_silent() {
        const READ_TIMEOUT: Duration = Duration::from_secs(2);

        let listener_addr = "127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap();
        let mut listener = SrtListener::bind(
            listener_addr,
            SrtSocketConfig::new(
                srt_runtime::handshake_sm::HandshakeConfig::for_profile(
                    broadcast_core::Profile::Server,
                ),
                io_config(),
                UdpOptions::new(),
            ),
        )
        .await
        .expect("listener bind");
        let bound_addr = listener.local_addr().expect("listener local addr");

        let ts_bytes = build_ts_bytes(TrackId::new(1), 0xCC, 10);
        let server = tokio::spawn(async move {
            let mut sock = listener.accept().await.expect("listener accept");
            for chunk in ts_bytes.chunks(7 * 188) {
                sock.send(chunk).await.expect("send TS payload");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            // Hold the socket open, but send nothing further.
            tokio::time::sleep(Duration::from_secs(30)).await;
        });

        let route = SrtRoute::new_caller("cam-srt-idle", bound_addr.to_string()).with_timeouts(
            crate::source::default_timeouts()
                .with_connect(Duration::from_secs(5))
                .with_read_idle(READ_TIMEOUT),
        );
        let route_handle = Arc::new(crate::route::RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        ));
        // DISCRIMINATOR (issue #826): must prove the operation returns
        // through the CONFIGURED read timeout (above), not via the SRT
        // library's own internal retry/default budget. Gap widened:
        // configured read timeout raised from 150ms to 2s, assertion
        // window raised from 10s to 15s — 15s is still well below any
        // plausible fallback (SRT's internal default is 30s+). MUTATION
        // CHECKED: inflating READ_TIMEOUT to 30s makes the 15s outer
        // timeout fire first, producing `Elapsed` instead of
        // `run_srt_caller`'s own error.
        let outcome = tokio::time::timeout(
            Duration::from_secs(15),
            run_srt_caller(
                &route,
                trunk_config(),
                handshake(),
                &route_handle,
                tokio_util::sync::CancellationToken::new(),
            ),
        )
        .await
        .expect("run_srt_caller must not exceed the assertion window");
        assert!(
            matches!(outcome, Err(crate::error::MultimuxError::Connect { .. })),
            "an idle-but-open publisher must surface a read-timeout error"
        );
        server.abort();
    }

    /// A caller dialling a bound-but-never-replying remote must fail within
    /// the *configured* connect timeout, not srt-runtime's own internal
    /// handshake-retry budget (issue #739 review).
    #[tokio::test]
    async fn caller_connect_times_out_against_an_unreachable_remote() {
        const CONNECT_TIMEOUT: Duration = Duration::from_millis(200);
        let blackhole = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind blackhole");
        let addr = blackhole.local_addr().expect("local addr");

        let route = SrtRoute::new_caller("cam-srt-dead", addr.to_string()).with_timeouts(
            crate::source::default_timeouts()
                .with_connect(CONNECT_TIMEOUT)
                .with_handshake(CONNECT_TIMEOUT)
                .with_read_idle(Duration::from_secs(30)),
        );
        let route_handle = Arc::new(crate::route::RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        ));
        let started = std::time::Instant::now();
        let outcome = tokio::time::timeout(
            Duration::from_secs(60),
            run_srt_caller(
                &route,
                trunk_config(),
                handshake(),
                &route_handle,
                tokio_util::sync::CancellationToken::new(),
            ),
        )
        .await
        .expect("a blackholed dial must not hang");
        assert!(
            matches!(outcome, Err(crate::error::MultimuxError::Connect { .. })),
            "a blackholed remote must fail the dial: {outcome:?}"
        );
        assert!(
            started.elapsed() < CONNECT_TIMEOUT * 4,
            "the dial must be bounded by the CONFIGURED connect timeout, not \
             srt-runtime's internal retry budget: took {:?}",
            started.elapsed()
        );
    }

    /// Cancelling a listener route that is waiting for its Caller ends the
    /// wait at once, instead of relying on the supervisor dropping the future.
    #[tokio::test]
    async fn cancel_ends_the_wait_for_a_caller() {
        let route = SrtRoute::new_listener("cam-srt", "127.0.0.1:0");
        let route_handle = Arc::new(crate::route::RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        ));
        let cancel = tokio_util::sync::CancellationToken::new();
        let canceller = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            canceller.cancel();
        });
        let result = tokio::time::timeout(
            Duration::from_secs(60),
            run_srt_listener_once(&route, trunk_config(), handshake(), &route_handle, cancel),
        )
        .await
        .expect("cancel must end the wait for a Caller");
        assert!(
            matches!(result, Err(MultimuxError::Connect { ref reason }) if reason == "cancelled"),
            "{result:?}"
        );
    }

    #[test]
    fn handshake_config_carries_the_routes_stream_id_and_latency() {
        let route = SrtRoute::new_caller("cam", "127.0.0.1:1")
            .with_stream_id(Some("live/cam".to_string()))
            .with_latency(Some(Duration::from_millis(250)));
        let config = route.handshake_config().expect("handshake");
        assert_eq!(config.stream_id.as_deref(), Some("live/cam"));
        assert_eq!(config.latency, Duration::from_millis(250));

        let plain = SrtRoute::new_caller("cam", "127.0.0.1:1")
            .handshake_config()
            .expect("handshake");
        assert_eq!(plain.stream_id, None);
        assert_ne!(plain.latency, Duration::from_millis(250));
    }

    fn srt_route_handle() -> Arc<crate::route::RouteHandle> {
        Arc::new(crate::route::RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(Duration::from_secs(1))
                .with_part_target(Duration::from_millis(500))
                .with_window_segments(4),
        ))
    }

    async fn accepted_pair() -> (SrtSocket, SrtSocket) {
        let mut listener = SrtListener::bind(
            "127.0.0.1:0",
            SrtSocketConfig::new(
                srt_runtime::handshake_sm::HandshakeConfig::for_profile(
                    broadcast_core::Profile::Server,
                ),
                io_config(),
                UdpOptions::new(),
            ),
        )
        .await
        .expect("listener");
        let addr = listener.local_addr().expect("addr");
        let caller = tokio::spawn(async move {
            SrtSocket::connect(
                addr,
                SrtSocketConfig::new(
                    srt_runtime::handshake_sm::HandshakeConfig::for_profile(
                        broadcast_core::Profile::Server,
                    ),
                    io_config(),
                    UdpOptions::new(),
                ),
            )
            .await
        });
        let accepted = listener.accept().await.expect("accepted");
        let caller = caller
            .await
            .expect("join")
            .expect("the caller completes its handshake");
        (accepted, caller)
    }

    /// #5187: what SRT itself could not recover is this route's damage. The
    /// payloads are null packets, so the TS demuxer has nothing to report.
    #[tokio::test]
    async fn a_packet_srt_gave_up_on_reaches_the_route_damage_metric() {
        const ROUTE: &str = "srt-lost-packet-probe";
        const KIND: &str = "srt";
        const LOST: u32 = 2;
        crate::prometheus::install();
        let route = SrtRoute::new_listener(ROUTE, "127.0.0.1:0");
        let listener = route.bound_addr().await.expect("bind the SRT listener");
        let near = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let far = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let relay_addr = near.local_addr().expect("address");
        let relay = tokio::spawn(async move {
            let (mut up, mut down) = ([0u8; 2048], [0u8; 2048]);
            let (mut caller, mut first) = (None, None);
            loop {
                tokio::select! {
                    r = near.recv_from(&mut up) => {
                        let (len, from) = r.expect("relay");
                        caller = Some(from);
                        if let Ok(srt_runtime::SrtPacket::Data(d)) =
                            srt_runtime::SrtPacket::parse(&up[..len])
                            && d.seq_number.wrapping_sub(*first.get_or_insert(d.seq_number)) == LOST
                        {
                            continue;
                        }
                        far.send_to(&up[..len], listener).await.expect("relay");
                    }
                    r = far.recv_from(&mut down) => {
                        let (len, _) = r.expect("relay");
                        if let Some(caller) = caller {
                            near.send_to(&down[..len], caller).await.expect("relay");
                        }
                    }
                }
            }
        });
        let client = tokio::spawn(async move {
            let config = SrtSocketConfig::new(
                srt_runtime::HandshakeConfig::for_profile(broadcast_core::Profile::Server),
                io_config(),
                UdpOptions::new(),
            );
            let mut sock = SrtSocket::connect(relay_addr, config)
                .await
                .expect("connect");
            let mut null = [0xFFu8; mpeg_ts::ts::TS_PACKET_SIZE];
            null[..4].copy_from_slice(&[0x47, 0x1F, 0xFF, 0x10]);
            for _ in 0..10 {
                sock.send(&null).await.expect("send");
            }
            sock.close().await.expect("close");
        });
        let sock = accept_listener(&route).await.expect("accept");
        let route_handle = Arc::new(
            crate::route::RouteHandle::new(RouteConfig::default())
                .with_name(ROUTE)
                .with_input_kind(KIND),
        );
        tokio::time::timeout(
            Duration::from_secs(60),
            drive_socket(
                sock,
                Duration::from_secs(30),
                None,
                transmux::UnitLossPolicy::Drop,
                trunk_config(),
                handshake(),
                &route_handle,
                |_driver| {},
            ),
        )
        .await
        .expect("the closed Caller ends the drive")
        .expect("a clean end");
        client.await.expect("client");
        relay.abort();
        assert!(
            crate::testutil::rendered_line(
                "multimux_source_damage_total",
                &[("route", ROUTE), ("source", KIND)],
            )
            .is_some()
        );
    }

    /// A clean peer shutdown is the pre-migration `Ok(())`, not a failure the
    /// supervisor would reconnect on.
    #[tokio::test]
    async fn a_clean_srt_peer_shutdown_ends_drive_socket_with_ok() {
        let (sock, caller) = accepted_pair().await;
        drop(caller);
        let route_handle = srt_route_handle();
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            drive_socket(
                sock,
                Duration::from_secs(2),
                None,
                transmux::UnitLossPolicy::Drop,
                trunk_config(),
                handshake(),
                &route_handle,
                |_| {},
            ),
        )
        .await
        .expect("the drive loop ends at the peer's shutdown");
        assert!(result.is_ok(), "a clean shutdown is Ok, got {result:?}");
    }

    /// A peer that stays silent past the read timeout is a genuine failure,
    /// never a clean shutdown.
    #[tokio::test]
    async fn a_silent_srt_peer_fails_drive_socket() {
        let (sock, _caller) = accepted_pair().await;
        let route_handle = srt_route_handle();
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            drive_socket(
                sock,
                Duration::from_millis(200),
                None,
                transmux::UnitLossPolicy::Drop,
                trunk_config(),
                handshake(),
                &route_handle,
                |_| {},
            ),
        )
        .await
        .expect("the drive loop ends at the read timeout");
        assert!(
            matches!(result, Err(MultimuxError::Connect { .. })),
            "a read timeout is not a clean shutdown: {result:?}"
        );
    }

    /// Caller mode maps the same clean shutdown to `Ok(())`.
    #[tokio::test]
    async fn a_clean_srt_listener_shutdown_ends_run_srt_caller_with_ok() {
        let listener = SrtListener::bind(
            "127.0.0.1:0",
            SrtSocketConfig::new(
                srt_runtime::handshake_sm::HandshakeConfig::for_profile(
                    broadcast_core::Profile::Server,
                ),
                io_config(),
                UdpOptions::new(),
            ),
        )
        .await
        .expect("listener");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let mut listener = listener;
            let mut sock = listener.accept().await.expect("accepted");
            for chunk in build_ts_bytes(TrackId::new(1), 0xAA, 40).chunks(7 * 188) {
                sock.send(chunk).await.expect("send media");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            drop(sock);
        });
        let route = SrtRoute::new_caller("cam", addr.to_string()).with_timeouts(
            crate::source::default_timeouts()
                .with_connect(Duration::from_secs(2))
                .with_read_idle(Duration::from_secs(2)),
        );
        let route_handle = srt_route_handle();
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            run_srt_caller(
                &route,
                trunk_config(),
                handshake(),
                &route_handle,
                tokio_util::sync::CancellationToken::new(),
            ),
        )
        .await
        .expect("the caller ends at the listener's shutdown");
        assert!(result.is_ok(), "a clean shutdown is Ok, got {result:?}");
        let _ = server.await;
    }
}
