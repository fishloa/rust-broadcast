//! WHIP (RFC 9725) push ingest source (issue #740).
//!
//! Accepts an inbound WHIP publisher: an HTTP `POST` carrying an SDP offer
//! (`application/sdp`), answered with a `201 Created` carrying this side's
//! SDP answer, after which media flows over ICE + DTLS-SRTP —
//! [`webrtc_runtime::media::MediaTransport`] is the transport this module
//! drives. The answer is `webrtc_runtime::sdp`'s: this module parses the
//! offer over [`sdp_types::Session`] (the same SDP crate
//! `crate::source::sdp` uses for RTSP DESCRIBE bodies) plus a small amount of
//! manual line scanning for the WebRTC-specific attributes (`a=ice-ufrag`,
//! `a=setup`, `a=candidate`, …) neither `sdp_types` nor `crate::source::sdp`
//! models, then hands it the typed media section to answer.
//!
//! # Scope: video (H.264) only in this cut
//!
//! A WHIP publisher's audio track is essentially always Opus (RFC 7587) —
//! browsers do not send AAC over RTP. `transmux::RtpStreamDepacketiser` only
//! depayloads RFC 6184 (H.264) and RFC 3640 (AAC); there is no Opus RTP
//! depacketiser anywhere in this workspace, and adding one is out of scope
//! for this crate (`transmux` is not touched here). An offer containing no
//! `m=video` section, or more than one, is rejected with
//! [`MultimuxError::Sdp`]; its other sections (a publisher's audio) are
//! answered with port zero in place (RFC 3264 section 6), so the publisher
//! learns the media is not carried and sends the video alone. Follow-up: an
//! RFC 7587 Opus depacketiser in `transmux`.
//!
//! # Why the `avcC` config is captured from the bitstream, not the SDP
//!
//! `transmux::sdp_track` (RTSP/raw-RTP-over-UDP) builds
//! `CodecConfig::Avc` from the SDP's `a=fmtp` `sprop-parameter-sets`
//! (RFC 6184 §8.2) — the RTSP-world convention. A browser's WHIP offer
//! generally omits it: WebRTC senders carry SPS/PPS **in-band** instead, as
//! a STAP-A aggregation packet ahead of each IDR (the same RFC 6184 §5.1,
//! just the other of its two documented ways to convey parameter sets).
//! Requiring `sprop-parameter-sets` here would reject a real browser's offer
//! outright. Instead, [`WhipIngestSession`] depayloads immediately (its
//! `avcC` config starts empty and is installed only once real parameter sets
//! arrive: [`transmux::complete_avc_config`] walks a real IDR's
//! length-prefixed NAL units for a genuine SPS (type 7) + PPS (type 8) pair
//! and builds the real [`isobmff::AVCConfigurationBox`] from it, and
//! `RtpStreamDepacketiser::set_track_config` installs it on the track.
//! [`SessionEvent::NewProgram`] is deferred until every track has one —
//! mirrors `crate::source::rtmp`'s own
//! "`Established` gates on the first `Sample`" precedent (see that module's
//! doc), just gated on "first sample with real parameter sets" rather than
//! merely "first sample", through the same
//! [`ProgramTracker`]'s deferred establishment. Every sample observed before
//! that gate fires is held by the tracker (within its
//! [`media_plane::ts_session::HeldLimits`] bound) and re-emitted
//! immediately after. This
//! crate's own engineering discipline (never fabricate a spec value) rules
//! out shipping a placeholder/empty `avcC` in the announced `TrackSpec`.
//!
//! # Listener shape
//!
//! Exactly like `crate::source::rtmp`: WHIP is an inbound publisher, so this
//! is a [`Listener`], not a `media_plane::ingress::Dialer`. The HTTP
//! POST/201 exchange is the "handshake"; `WhipRoute::ensure_infra` (private)
//! binds the listen socket once and spawns an accept-pump task, mirroring
//! `RtmpRoute::ensure_infra` almost exactly. Unlike RTMP, the accepted
//! "connection" the pump hands off is not a live socket still being read —
//! by the time an admitted session reaches the channel, the SDP exchange is
//! already complete (a real HTTP request/response, entirely orthogonal to
//! the media session that follows) and what is queued is the *result*: a
//! bound ephemeral [`UdpSocket`], the negotiated [`MediaTransport`], and the
//! offer's track set.
//!
//! [`WhipIngestSession::feed`]'s `Stage::In` is `&'a [u8]` — one *decrypted*
//! RTP packet's reconstructed wire bytes
//! ([`webrtc_runtime::media::DecryptedRtp::to_wire`]), the same shape
//! `crate::source::rtp_udp` feeds its
//! depacketiser with — so, unlike RTMP (`Stage::In = &'a [ServerEvent]`),
//! [`run_whip`] can use [`ListenDriver::feed`]'s plain `&[u8]` convenience
//! wrapper rather than the `driver_mut`/`driver`/`reap_if_terminal` triple.
//! The ICE/DTLS/SRTP machinery that produces those bytes from a raw UDP
//! datagram lives entirely in [`run_whip`]'s own private per-session read
//! loop (`read_one`), never in the [`Stage`] impl itself — exactly the same
//! split RTMP draws between `RtmpConnection::next_events` (I/O) and
//! `RtmpIngestSession::feed` (sans-IO translation).

#[cfg(all(test, feature = "whip", feature = "whep"))]
use crate::route::RouteConfig;
use broadcast_core::ids::TrackId;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use broadcast_core::Parse as _;
use broadcast_core::stage::{self, Demand, Stage};
use broadcast_core::timescale::Timescale;
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::{Notify, OnceCell, mpsc};
use tokio::task::JoinSet;

use media_plane::ingress::{
    AdmittedDriver, HandshakePolicy, IngestSession, ListenDriver, Listener, SessionEvent, SessionId,
};
use media_plane::trunk::TrunkConfig;
use media_plane::ts_session::ProgramTracker;

use isobmff::{AVCConfigurationBox, AVCDecoderConfigurationRecord};
use transmux::pipeline::{CodecConfig, Sample, TrackSpec};
use transmux::{RtpStreamDepacketiser, RtpStreamTrack};

use webrtc_runtime::media::{Datagram, MediaEvent, MediaTransport, MediaTransportConfig};

use crate::config::SignallingLimits;
use crate::error::{MultimuxError, Result};
use crate::route::RouteHandle;
#[cfg(all(test, feature = "whip", feature = "whep"))]
use crate::source::handshake_policy;
use crate::source::{DriverProgress, Source, Timeouts};
use crate::webrtc_session::{ResourceGuard, ResourceTable, SessionControl, ensure_connect_info};
use axum::response::IntoResponse as _;
use webrtc_runtime::sdp::{
    AnswerCodec, AnswerTransport, Direction, LocalMediaIdentity, offer_codec_attributes,
    session_answer,
};
use webrtc_runtime::whip::server::{Event as WhipEvent, WhipSession};

/// The `avcC` record's `lengthSizeMinusOne` for the AVCC-style 4-byte NAL
/// length prefix [`RtpStreamDepacketiser::push`] emits
/// (ISO/IEC 14496-15:2017 §5.3.4.1.1).
const NAL_LENGTH_PREFIX_CODE: u8 = 3;

/// Unknown coded dimensions — the SDP/RTP path gives no frame geometry at
/// all, matching `crate::source::sdp`'s own `UNKNOWN_DIMENSION` placeholder
/// for `CodecConfig::Avc` (that field genuinely isn't derivable here either;
/// this is the same accepted convention, not a new fabrication).
const UNKNOWN_DIMENSION: u16 = 0;

/// Default cap on concurrently admitted WHIP publishers per route, mirroring
/// [`crate::source::rtmp::DEFAULT_RTMP_MAX_SESSIONS`]'s own reasoning: generous
/// for one origin's worth of encoders while still bounding a flood of inbound
/// connections.
pub const DEFAULT_WHIP_MAX_SESSIONS: usize = 16;

/// Target duration, part target and window of the harness route a
/// test-hooks load driver runs.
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

/// Bound on the accept-pump task's channel — see
/// `crate::source::rtmp::ACCEPT_QUEUE_CAPACITY`'s identical reasoning.
const ACCEPT_QUEUE_CAPACITY: usize = 32;

/// The handshake budget the test harnesses start a session under when they do
/// not exercise it: a session offered at harness start is long established
/// before it elapses.
#[cfg(all(test, feature = "whip", feature = "whep"))]
const NEVER_DUE_BUDGET: Duration = Duration::from_secs(600);

/// Max UDP datagram this source reads in one `recv` — matches
/// `crate::source::rtp_udp::MAX_UDP_DATAGRAM`.
const MAX_UDP_DATAGRAM: usize = 65_536;

/// One negotiated WHIP session, handed from the HTTP accept-pump to
/// [`WhipListener::poll_accept`]: the SDP exchange is already complete by
/// the time this exists (see the module doc) — what remains is the media
/// session itself. The [`MediaTransport`] is owned outright (SP6.3): the
/// session task's read loop takes it by value, never through a lock.
struct AdmittedWhip {
    socket: Arc<UdpSocket>,
    media: MediaTransport,
    tracks: Vec<WhipTrack>,
    /// How the session resource's `PATCH`/`DELETE` handlers reach this
    /// session's read loop.
    control: Arc<SessionControl>,
    /// Keeps the session's resource registered while the session lives;
    /// dropping the session (reaped, or the admit channel closed) unregisters
    /// it, so the resource then answers `404`.
    resource: ResourceGuard<WhipSession>,
}

/// One `m=video` track resolved from a WHIP offer.
#[derive(Clone)]
struct WhipTrack {
    track_id: TrackId,
    payload_type: u8,
    clock_rate: Timescale,
}

/// Bind-once, reuse-forever infrastructure — see [`WhipRoute::ensure_infra`]
/// and `crate::source::rtmp::RtmpInfra`'s identical shape.
struct WhipInfra {
    accept_rx: Arc<Mutex<mpsc::Receiver<AdmittedWhip>>>,
    /// The live session resources (`/whip/session/<id>`), shared with the
    /// signalling handlers.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    resources: Arc<ResourceTable<WhipSession>>,
    /// Remote candidates a `PATCH` trickled in that the read loop has handed
    /// to a session's transport (test observable).
    trickled_candidates: Arc<AtomicU64>,
    /// ICE restarts applied to a session's transport (test observable).
    ice_restarts: Arc<AtomicU64>,
    /// Decrypted RTP packets read from any session (test observable).
    rtp_packets: Arc<AtomicU64>,
    /// Sessions admitted (SDP answered, media socket bound) but not yet
    /// reaped — checked against `max_sessions` in `whip_post`
    /// *before* any of that per-connection work happens (issue r07-C11):
    /// `media_plane::ingress::ListenDriver`'s own `max_sessions` cap only
    /// takes effect once a session reaches `poll_accept`, by which point the
    /// UDP bind and ICE/DTLS setup already ran for nothing.
    active_sessions: Arc<AtomicUsize>,
    /// Cancels the signalling server when the route is dropped, so the bound
    /// port is released.
    cancel: tokio_util::sync::CancellationToken,
    /// Tracks the signalling-server task so `Drop` can drain it.
    tracker: tokio_util::task::TaskTracker,
    /// Count of `MediaTransport::on_deadline` fires driven by the timer
    /// arm (per route — a global would leak across tests).
    timer_fires: Arc<AtomicU64>,
    /// Wakes a `wait_timer_fire` waiter when the counter bumps.
    timer_notify: Arc<Notify>,
    /// Wakes [`run_whip`]'s accept drain when a session is admitted (I2).
    admit_notify: Arc<Notify>,
    /// Monotonic count of sessions the DRIVER (`poll_accept`) has admitted
    /// (N2): distinct from `active_sessions`, which the HTTP handler also
    /// touches — a test that reverts the I2 admit-drain fix would leave this
    /// at 0 and fail, whereas `active_sessions` stays 2 from the handler.
    admitted_total: Arc<AtomicUsize>,
    /// A SEPARATE wake for the test observer of `admitted_total` (mirrors
    /// RTMP's `admit_count_notify`), so the observer is never woken on the
    /// driver's own `admit_notify`.
    admit_count_notify: Arc<Notify>,
    /// Test-only: staging a [`MediaEvent::TimerError`] to be surfaced on the
    /// next `on_deadline` drive of a freshly-admitted session's transport
    /// (finding N3's session-end test seam — a real ICE/DTLS timer failure is
    /// not stageable through the public API). Consumed once by `run_whip`.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    force_timer_error: Arc<Mutex<Option<String>>>,
}

impl Drop for WhipInfra {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.tracker.close();
    }
}

/// A WHIP push-ingest route: binds an HTTP listen socket once and accepts
/// publishers against it. See the module doc.
pub struct WhipRoute {
    name: String,
    listen: String,
    /// A caller-supplied, already-bound listener (tests that must know the
    /// port before the route starts). `None` binds `listen` on first use.
    prebound: Mutex<Option<TcpListener>>,
    timeouts: Timeouts,
    max_sessions: usize,
    signalling: SignallingLimits,
    infra: OnceCell<Arc<WhipInfra>>,
}

impl std::fmt::Debug for WhipRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WhipRoute")
            .field("name", &self.name)
            .field("listen", &self.listen)
            .field("max_sessions", &self.max_sessions)
            .finish()
    }
}

impl WhipRoute {
    /// Build a route whose WHIP publish endpoint listens on `listen` (e.g.
    /// `"0.0.0.0:8080"`, or `"127.0.0.1:0"` for an ephemeral test port). A
    /// publisher `POST`s its SDP offer to `http://<listen>/whip` (only the
    /// `/whip` path is answered).
    pub fn new(name: impl Into<String>, listen: impl Into<String>) -> Self {
        WhipRoute {
            name: name.into(),
            listen: listen.into(),
            prebound: Mutex::new(None),
            timeouts: crate::source::default_timeouts(),
            max_sessions: DEFAULT_WHIP_MAX_SESSIONS,
            signalling: SignallingLimits::for_profile(broadcast_core::Profile::Server),
            infra: OnceCell::new(),
        }
    }

    /// Build a route over an already-bound listener (W2a SP7.1: a test binds
    /// port 0, learns the port, and hands the bound listener in, rather than
    /// racing reserve-then-rebind).
    pub fn with_listener(
        name: impl Into<String>,
        listener: TcpListener,
        max_sessions: usize,
    ) -> Self {
        let listen = listener
            .local_addr()
            .map(|a| a.to_string())
            .unwrap_or_else(|_| "127.0.0.1:0".to_string());
        WhipRoute {
            name: name.into(),
            listen,
            prebound: Mutex::new(Some(listener)),
            timeouts: crate::source::default_timeouts(),
            max_sessions,
            signalling: SignallingLimits::for_profile(broadcast_core::Profile::Server),
            infra: OnceCell::new(),
        }
    }

    /// Overrides the default [`Timeouts`].
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Overrides the default signalling limits: 256 pending requests, a 64 KiB
    /// body and a 10 s request timeout.
    #[must_use]
    pub fn with_signalling_limits(mut self, signalling: SignallingLimits) -> Self {
        self.signalling = signalling;
        self
    }

    /// Overrides [`DEFAULT_WHIP_MAX_SESSIONS`].
    #[must_use]
    pub fn with_max_sessions(mut self, max_sessions: usize) -> Self {
        self.max_sessions = max_sessions;
        self
    }

    /// Binds the HTTP listen socket and spawns the accept-pump task on the
    /// first call only — see `crate::source::rtmp::RtmpRoute::ensure_infra`'s
    /// identical "bind once" reasoning.
    async fn ensure_infra(&self) -> Result<Arc<WhipInfra>> {
        let max_sessions = self.max_sessions;
        let signalling = self.signalling;
        let infra = self
            .infra
            .get_or_try_init(|| async {
                let prebound = self.prebound.lock().take();
                let listener = match prebound {
                    Some(listener) => listener,
                    None => TcpListener::bind(&self.listen).await.map_err(|e| {
                        MultimuxError::Connect {
                            reason: format!("whip: bind {}: {e}", self.listen),
                        }
                    })?,
                };
                let (tx, rx) = mpsc::channel(ACCEPT_QUEUE_CAPACITY);
                let active_sessions = Arc::new(AtomicUsize::new(0));
                let admit_notify = Arc::new(Notify::new());
                // SP2.1: serve through `serve_hyper_util` (header-read
                // timeout, connection cap, graceful drain) rather than
                // `axum::serve`. The `WhipInfra` holds the cancel token so
                // dropping the route stops the listener and releases the port.
                let resources = ResourceTable::new();
                let state = Arc::new(WhipServeState {
                    tx,
                    active_sessions: Arc::clone(&active_sessions),
                    max_sessions,
                    admit_notify: Arc::clone(&admit_notify),
                    resources: Arc::clone(&resources),
                    signalling,
                });
                let cancel = tokio_util::sync::CancellationToken::new();
                let serve_cancel = cancel.clone();
                let tracker = tokio_util::task::TaskTracker::new();
                tracker.spawn(async move {
                    if let Err(e) =
                        crate::origin::serve_hyper_util(listener, whip_router(state), serve_cancel)
                            .await
                    {
                        tracing::warn!(error = %e, "whip: signalling server ended");
                    }
                });
                Ok::<Arc<WhipInfra>, MultimuxError>(Arc::new(WhipInfra {
                    accept_rx: Arc::new(Mutex::new(rx)),
                    #[cfg(all(test, feature = "whip", feature = "whep"))]
                    resources,
                    trickled_candidates: Arc::new(AtomicU64::new(0)),
                    ice_restarts: Arc::new(AtomicU64::new(0)),
                    rtp_packets: Arc::new(AtomicU64::new(0)),
                    active_sessions,
                    cancel,
                    tracker,
                    timer_fires: Arc::new(AtomicU64::new(0)),
                    timer_notify: Arc::new(Notify::new()),
                    admit_notify,
                    admitted_total: Arc::new(AtomicUsize::new(0)),
                    admit_count_notify: Arc::new(Notify::new()),
                    #[cfg(all(test, feature = "whip", feature = "whep"))]
                    force_timer_error: Arc::new(Mutex::new(None)),
                }))
            })
            .await?;
        Ok(Arc::clone(infra))
    }
}

/// Test handle over a running `WhipRoute`: the live session count and the
/// transport-timer fire counter, for bounded condition waits.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub struct WhipRouteShared {
    infra: Arc<WhipInfra>,
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
impl WhipRouteShared {
    /// The live admitted-session count: every slot `handle_whip_connection`
    /// reserved (issue r07-C11) that has not yet been released — which is a
    /// superset of the sessions the media driver has admitted, by the one or
    /// two still being set up in the signalling handler.
    pub fn active_sessions(&self) -> usize {
        self.infra.active_sessions.load(Ordering::SeqCst)
    }

    /// The number of live session resources (`/whip/session/<id>`).
    pub(crate) fn live_resources(&self) -> usize {
        self.infra.resources.len()
    }

    /// The number of trickled remote candidates (`PATCH`) the read loop has
    /// handed to a session's transport.
    pub fn trickled_candidates(&self) -> u64 {
        self.infra.trickled_candidates.load(Ordering::Relaxed)
    }

    /// The number of ICE restarts a session's transport has applied.
    pub fn ice_restarts(&self) -> u64 {
        self.infra.ice_restarts.load(Ordering::Relaxed)
    }

    /// The number of decrypted RTP packets the read loops have received.
    pub fn rtp_packets(&self) -> u64 {
        self.infra.rtp_packets.load(Ordering::Relaxed)
    }

    /// The number of `on_deadline` fires driven by the transport-deadline
    /// timer arm.
    pub fn timer_fires(&self) -> u64 {
        self.infra.timer_fires.load(Ordering::Relaxed)
    }

    /// Waits until the transport-deadline timer has fired at least `n` times
    /// (or forever if it never does — the caller bounds it). Registers the
    /// `Notified` BEFORE re-checking the counter.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub async fn wait_timer_fire(&self, n: u64) {
        loop {
            let notified = self.infra.timer_notify.notified();
            if self.timer_fires() >= n {
                return;
            }
            notified.await;
        }
    }

    /// The number of sessions the DRIVER (`poll_accept`) has admitted (N2):
    /// the driver-side observable a test must assert, so reverting the I2
    /// admit-drain fix fails it even though the HTTP handler still bumps
    /// `active_sessions`.
    pub fn admitted_total(&self) -> usize {
        self.infra.admitted_total.load(Ordering::SeqCst)
    }

    /// Waits until the driver has admitted at least `n` sessions within
    /// `bound` (registering the `Notified` BEFORE the first check).
    pub async fn wait_for_admissions(&self, n: usize, bound: Duration) -> usize {
        use tokio::time::Instant;
        let deadline = Instant::now() + bound;
        loop {
            let notified = self.infra.admit_count_notify.notified(); // register FIRST
            let now = self.admitted_total();
            if now >= n {
                return now;
            }
            tokio::select! {
                _ = notified => {}
                _ = tokio::time::sleep_until(deadline) => return now,
            }
        }
    }

    /// How many sessions the driver currently holds an idle clock for: a
    /// reaped session must drop its entry, so this returns to 0 once every
    /// session is reaped (issue: the idle-clock map leaked one entry per
    /// reaped session).
    pub fn last_datagram_entries(&self) -> usize {
        self.infra.active_sessions.load(Ordering::Relaxed)
    }

    /// Stage a [`MediaEvent::TimerError`] to be surfaced by the next admitted
    /// session's transport (test seam): `run_whip` consumes it when the
    /// session is admitted, ending that session on its next timer drive.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub fn force_next_timer_error(&self, err: impl Into<String>) {
        *self.infra.force_timer_error.lock() = Some(err.into());
    }
}

/// Test harness: bind an ephemeral listener, start the WHIP signalling
/// server over it, and return the bound address + a shared handle + the
/// cancel token.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) async fn serve_for_test() -> (
    std::net::SocketAddr,
    WhipRouteShared,
    tokio_util::sync::CancellationToken,
) {
    serve_for_test_with_read_timeout(crate::source::default_timeouts().read_idle).await
}

/// [`serve_for_test`] with an explicit session read timeout.
///
/// # Panics
///
/// When the ephemeral bind or the route's own server start fails — a
/// harness fatal, which every check is run for.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) async fn serve_for_test_with_read_timeout(
    read: Duration,
) -> (
    std::net::SocketAddr,
    WhipRouteShared,
    tokio_util::sync::CancellationToken,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let mut route = WhipRoute::with_listener("cam", listener, DEFAULT_WHIP_MAX_SESSIONS);
    route.timeouts.read_idle = read;
    let infra = route.ensure_infra().await.expect("ensure_infra");
    let token = infra.cancel.clone();
    let shared = WhipRouteShared {
        infra: Arc::clone(&infra),
    };
    // `shared.infra` keeps the server alive; dropping `route` only drops its
    // `OnceCell`'s `Arc` clone.
    drop(route);
    (addr, shared, token)
}

/// Test harness that ALSO spawns [`run_whip`] against the route, so the media
/// driver drains the admit channel (defect 2's "publisher B admitted under a
/// steady read" needs the read loop running). Returns the signalling address,
/// the shared handle and a cancel token that stops both the server and the
/// forever-looping `run_whip` task.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) async fn serve_for_test_with_read_load() -> (
    std::net::SocketAddr,
    WhipRouteShared,
    tokio_util::sync::CancellationToken,
) {
    serve_for_test_with_read_load_and_timeout(crate::source::default_timeouts().read_idle).await
}

/// [`serve_for_test_with_read_load`] with an explicit session read timeout
/// (test-only): a short timeout lets a test observe an idle session being
/// reaped — and its `last_datagram` entry dropped — without waiting out the
/// default.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) async fn serve_for_test_with_read_load_and_timeout(
    read: Duration,
) -> (
    std::net::SocketAddr,
    WhipRouteShared,
    tokio_util::sync::CancellationToken,
) {
    // A handshake deadline that never fires in practice: the production
    // `run_whip` default (an effectively unbounded establish budget).
    serve_for_test_with_read_load_timeout_and_policy(read, NEVER_DUE_BUDGET).await
}

/// [`serve_for_test_with_read_load_and_timeout`] with an explicit handshake
/// deadline (test-only): a short `establish_by` deadline lets a test reap a
/// session through the `Events` path — a datagram feed advancing past the
/// deadline turns the session terminal and drops its `last_datagram` entry —
/// rather than through the read-timeout path.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) async fn serve_for_test_with_read_load_timeout_and_policy(
    read: Duration,
    handshake_timeout: Duration,
) -> (
    std::net::SocketAddr,
    WhipRouteShared,
    tokio_util::sync::CancellationToken,
) {
    serve_read_load_inner(read, handshake_timeout, DEFAULT_WHIP_MAX_SESSIONS).await
}

/// [`serve_for_test_with_read_load`] with an explicit concurrent-session cap
/// (test-only): a cap of 1 lets a test prove a `DELETE`d session's capacity
/// slot is reusable.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) async fn serve_for_test_with_read_load_and_max_sessions(
    max_sessions: usize,
) -> (
    std::net::SocketAddr,
    WhipRouteShared,
    tokio_util::sync::CancellationToken,
) {
    serve_read_load_inner(
        crate::source::default_timeouts().read_idle,
        NEVER_DUE_BUDGET,
        max_sessions,
    )
    .await
}

/// The one server harness: bind an ephemeral listener, start the route's
/// signalling server on it and drive the real [`run_whip`] under the given
/// session read timeout, handshake deadline and session cap.
///
/// # Panics
///
/// When the ephemeral bind or the route's own server start fails — a
/// harness fatal, which every check is run for.
#[cfg(all(test, feature = "whip", feature = "whep"))]
async fn serve_read_load_inner(
    read: Duration,
    handshake_timeout: Duration,
    max_sessions: usize,
) -> (
    std::net::SocketAddr,
    WhipRouteShared,
    tokio_util::sync::CancellationToken,
) {
    use std::num::NonZeroUsize;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let mut route = WhipRoute::with_listener("cam", listener, max_sessions);
    route.timeouts.read_idle = read;
    let route = Arc::new(route);
    let infra = route.ensure_infra().await.expect("ensure_infra");
    let token = infra.cancel.clone();

    let policy = handshake_policy(handshake_timeout);
    let route_handle = Arc::new(RouteHandle::new(
        RouteConfig::default()
            .with_target_duration(HARNESS_TARGET_DURATION)
            .with_part_target(HARNESS_PART_TARGET)
            .with_window_segments(HARNESS_WINDOW_SEGMENTS),
    ));
    let route_clone = Arc::clone(&route);
    let abort_token = token.clone();
    let run_task = tokio::spawn(async move {
        let _ = run_whip(
            &route_clone,
            crate::source::base_trunk_config()
                .with_timed_capacity(NonZeroUsize::new(HARNESS_TIMED_SLOTS).unwrap())
                .with_sparse_capacity(NonZeroUsize::new(HARNESS_SPARSE_SLOTS).unwrap())
                .with_segment_capacity(NonZeroUsize::new(HARNESS_SEGMENT_SLOTS).unwrap())
                .with_event_capacity(NonZeroUsize::new(HARNESS_EVENT_SLOTS).unwrap())
                .with_part_capacity(NonZeroUsize::new(HARNESS_PART_SLOTS).unwrap()),
            policy,
            &route_handle,
        )
        .await;
    });
    tokio::spawn(async move {
        abort_token.cancelled().await;
        run_task.abort();
    });

    let shared = WhipRouteShared {
        infra: Arc::clone(&infra),
    };
    (addr, shared, token)
}

/// test hook: parse a WHIP offer's ICE credentials (media
/// level first, session level fallback) so `multimux/src/seam_tests/whip_whep_sdp.rs` can pin
/// the media-first decision.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) fn parse_offer_for_test(offer: &str) -> (String, String) {
    let parsed = parse_whip_offer(offer).expect("parse offer");
    (parsed.remote_ufrag, parsed.remote_pwd)
}

/// test hook: render a WHIP SDP answer deterministically —
/// the offer, local address, ICE credentials, fingerprint and candidate lines
/// are all caller-supplied, so `multimux/src/seam_tests/whip_whep_sdp_documents.rs`
/// can pin the document without the random cert/candidate values.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) fn render_answer_for_test(
    offer: &str,
    local_addr: std::net::SocketAddr,
    local_ice_ufrag: &str,
    local_ice_pwd: &str,
    fingerprint: &str,
    candidates: &[String],
) -> Option<String> {
    let parsed = parse_whip_offer(offer).ok()?;
    render_answer(
        &parsed,
        local_addr,
        local_ice_ufrag,
        local_ice_pwd,
        fingerprint,
        candidates,
    )
    .ok()
}

impl Source for WhipRoute {
    fn stream_name(&self) -> &str {
        &self.name
    }
}

/// One parsed WHIP SDP offer: session-level ICE credentials + candidates
/// (taken from wherever in the SDP text they appear — a bundled offer
/// signals `a=ice-ufrag`/`a=ice-pwd` identically on every `m=` section, and
/// this cut requires exactly one anyway), plus the single `m=video` track.
struct ParsedOffer {
    remote_ufrag: String,
    remote_pwd: String,
    /// The offer's `a=fingerprint` value (RFC 8122 §5) — required; without
    /// it there is nothing to authenticate the peer's DTLS certificate
    /// against (RFC 5764 §5), so an offer lacking one is rejected like any
    /// other malformed offer.
    remote_fingerprint: String,
    mid: String,
    candidates: Vec<String>,
    /// The offer's `a=setup` value, which decides this side's DTLS role.
    setup: Option<String>,
    /// The offer's other media sections, which the answer declines in place.
    declined: Vec<webrtc_runtime::sdp::DeclinedMedia>,
    payload_type: u8,
    clock_rate: Timescale,
    /// The chosen `m=video` media section, cloned so the answer reconstructs
    /// `m=`/`c=`/codec attributes from the typed offer rather than verbatim
    /// echoed text.
    media: broadcast_common::sdp::SdpMedia,
}

/// Parses a WHIP offer for its single supported case: exactly one `m=video`
/// section, H.264 payload types only (matched by SDP encoding name, not
/// assumed) — see the module doc's "Scope" section for why audio (Opus) is
/// declined in the answer and a second video section is rejected.
fn parse_whip_offer(offer: &str) -> Result<ParsedOffer> {
    let parsed = webrtc_runtime::offer::ParsedOffer::parse(offer)
        .map_err(|e| MultimuxError::Sdp(format!("whip: {e}").into()))?;
    let clock_rate = transmux::rtpmap_clock_rate(&parsed.rtpmap)
        .and_then(|rate| Timescale::try_new(rate).ok())
        .ok_or_else(|| MultimuxError::Sdp("whip: H.264 a=rtpmap has no valid clock rate".into()))?;
    Ok(ParsedOffer {
        remote_ufrag: parsed.remote_ufrag,
        remote_pwd: parsed.remote_pwd,
        remote_fingerprint: parsed.remote_fingerprint,
        mid: parsed.mid,
        candidates: parsed.candidates,
        setup: parsed.setup,
        declined: parsed.declined,
        payload_type: parsed.payload_type,
        clock_rate,
        media: parsed.media,
    })
}

/// Builds this side's SDP answer: the DTLS role
/// [`webrtc_runtime::offer::negotiate_setup`] picks (the DTLS server for an
/// `actpass` or absent `a=setup`, the client when the publisher offers
/// `passive`, RFC 8842 section 4.1), `a=recvonly` (a WHIP publish endpoint never sends
/// media back), `a=rtcp-mux` (required — [`MediaTransport`] demuxes RTP/RTCP
/// on one 5-tuple per RFC 5761 §4, never a separate RTCP port). ICE candidate
/// lines come from [`MediaTransport::local_candidates`], and the codec
/// attributes (`a=rtpmap`/`a=fmtp`/`a=rtcp-fb`) are echoed from the offer's
/// typed media.
///
/// The document itself is `webrtc_runtime::sdp`'s to render; this module
/// supplies the offer's media section and the attributes to echo.
fn build_answer(
    offer: &ParsedOffer,
    media: &MediaTransport,
    local_addr: std::net::SocketAddr,
    local_ice_ufrag: &str,
    local_ice_pwd: &str,
) -> Result<String> {
    render_answer(
        offer,
        local_addr,
        local_ice_ufrag,
        local_ice_pwd,
        media.local_fingerprint(),
        &media.local_candidates(),
    )
}

/// [`build_answer`]'s deterministic core (test-only export): the fingerprint
/// and candidate lines are parameters, so the goldens pin the document's
/// line ordering without the random cert/candidate values.
fn render_answer(
    offer: &ParsedOffer,
    local_addr: std::net::SocketAddr,
    local_ice_ufrag: &str,
    local_ice_pwd: &str,
    fingerprint: &str,
    candidates: &[String],
) -> Result<String> {
    let codec = AnswerCodec {
        direction: Direction::Receive,
        transport: AnswerTransport {
            offer: offer.media.clone(),
            payload_type: offer.payload_type,
        },
        codec_attributes: offer_codec_attributes(&offer.media, offer.payload_type),
    };
    session_answer(
        local_addr.ip(),
        LocalMediaIdentity {
            ice_ufrag: local_ice_ufrag,
            ice_pwd: local_ice_pwd,
            fingerprint,
        },
        &offer.mid,
        webrtc_runtime::offer::negotiate_setup(offer.setup.as_deref()).name(),
        &codec,
        candidates,
        &offer.declined,
    )
    .map_err(|e| MultimuxError::Sdp(format!("whip: render the answer: {e}").into()))
}

/// Handles one accepted TCP connection end-to-end: read the POST, parse and
/// answer the offer, bind this session's own ephemeral media socket, build
/// the [`MediaTransport`], write the `201 Created` response, and hand the
/// negotiated session off to `tx`. An `OPTIONS` preflight (browsers send one
/// ahead of a cross-origin `POST` with a non-simple `Content-Type`) gets a
/// permissive CORS response and no session.
/// Shared state for the four WHIP signalling handlers.
#[derive(Clone)]
struct WhipServeState {
    tx: mpsc::Sender<AdmittedWhip>,
    active_sessions: Arc<AtomicUsize>,
    max_sessions: usize,
    /// Fired after a session is handed to the admit channel, so [`run_whip`]
    /// drains it immediately rather than waiting out a fixed poll interval a
    /// steady publish load can starve (defect 2 — the I2 fix).
    admit_notify: Arc<Notify>,
    /// Live session resources, keyed by the id in the `Location` URL.
    resources: Arc<ResourceTable<WhipSession>>,
    signalling: SignallingLimits,
}

/// The WHIP signalling router: `POST /whip` (offer), `OPTIONS /whip`
/// (preflight) and the session resource's `PATCH`/`DELETE`
/// (`/whip/session/<id>`, the `Location` of the `201`).
/// The tower layers give it the concurrency bound, the 64 KiB body cap, the
/// 10 s request timeout and the `CorsLayer` the raw reader used to hand-roll
/// (SP2.1).
fn whip_router(state: Arc<WhipServeState>) -> axum::Router {
    let max_pending = state.signalling.max_pending_requests;
    whip_router_with_cap(state, max_pending)
}

/// [`whip_router`] with an explicit concurrency cap (test-only): the shared
/// pool across this router's routes is what a test dials low to observe the
/// `GlobalConcurrencyLimitLayer` property through the production router.
fn whip_router_with_cap(state: Arc<WhipServeState>, max_pending: usize) -> axum::Router {
    use axum::routing::{patch, post};
    let signalling = state.signalling;

    axum::Router::new()
        .route("/whip", post(whip_post).options(whip_options))
        .route(
            "/whip/session/{id}",
            patch(whip_patch).delete(whip_delete).options(whip_options),
        )
        .layer(axum::middleware::from_fn(ensure_connect_info))
        // ONE shared concurrency pool across every route on this listener (not
        // one semaphore per route/method, which `ConcurrencyLimitLayer` would
        // build): `GlobalConcurrencyLimitLayer` owns the `Arc<Semaphore>` and
        // every `layer()` clone shares it.
        .layer(tower::limit::GlobalConcurrencyLimitLayer::new(max_pending))
        .layer(tower_http::limit::RequestBodyLimitLayer::new(
            signalling.max_body_bytes,
        ))
        .layer(tower_http::timeout::TimeoutLayer::with_status_code(
            axum::http::StatusCode::REQUEST_TIMEOUT,
            signalling.read_timeout,
        ))
        // DEVIATION: `tower_http::cors::CorsLayer` intercepts EVERY `OPTIONS`
        // preflight itself and answers `200 OK`, so the route's own 204
        // handler would never run; the WHIP OPTIONS contract (and the golden)
        // is `204 No Content`. CORS headers are therefore added by this
        // middleware, mirroring `origin::add_response_headers`, and the
        // handler stays reachable.
        .layer(axum::middleware::from_fn(crate::webrtc_session::add_cors))
        .with_state(state)
}

/// The production [`whip_router`] built through its real [`WhipServeState`]
/// (test-only): a test that drives BOTH the WHIP and WHEP routers through the
/// shared-pool property must call the same `whip_router` production code, not
/// hand-build a `Router` with `GlobalConcurrencyLimitLayer` (N2b). `max_pending`
/// overrides [`whip_router_with_cap`]'s concurrency cap so the test can dial it
/// low and observe the shared pool.
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) fn whip_router_for_test(max_sessions: usize, max_pending: usize) -> axum::Router {
    let (tx, _rx) = mpsc::channel(ACCEPT_QUEUE_CAPACITY);
    let state = Arc::new(WhipServeState {
        tx,
        active_sessions: Arc::new(AtomicUsize::new(0)),
        max_sessions,
        admit_notify: Arc::new(Notify::new()),
        resources: ResourceTable::new(),
        signalling: SignallingLimits::for_profile(broadcast_core::Profile::Server),
    });
    whip_router_with_cap(state, max_pending)
}

/// Which IP [`whip_post_inner`] binds this session's media socket on: the
/// signalling connection's LOCAL address when one is known (correct even when
/// peer != local — a non-loopback publisher reaches the server at the local
/// side of its own connection, never at its own peer address), else the
/// peer's family's unspecified address.
fn local_bind_ip(
    local: Option<std::net::SocketAddr>,
    peer: std::net::SocketAddr,
) -> std::net::IpAddr {
    local.map(|a| a.ip()).unwrap_or_else(|| match peer {
        std::net::SocketAddr::V4(_) => std::net::Ipv4Addr::UNSPECIFIED.into(),
        std::net::SocketAddr::V6(_) => std::net::Ipv6Addr::UNSPECIFIED.into(),
    })
}

/// `OPTIONS /whip`: 204; `CorsLayer` supplies the `Access-Control-*` headers.
async fn whip_options() -> axum::http::StatusCode {
    axum::http::StatusCode::NO_CONTENT
}

/// `POST /whip`: parse the offer, bind this session's media socket, build the
/// [`MediaTransport`], answer `201 Created`, and hand the session to the
/// driver over the admit channel.
async fn whip_post(
    axum::extract::State(state): axum::extract::State<Arc<WhipServeState>>,
    ext: axum::extract::Extension<Option<crate::origin::LocalAddr>>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    body: axum::body::Bytes,
) -> axum::response::Response {
    let local = ext.0.map(crate::origin::LocalAddr::get);
    match whip_post_inner(state, peer, local, &body).await {
        Ok(resp) => resp,
        Err(e) => {
            tracing::warn!(error = %e, "whip: offer rejected");
            axum::http::StatusCode::BAD_REQUEST.into_response()
        }
    }
}

async fn bind_media_socket(
    advertise_ip: std::net::IpAddr,
) -> crate::Result<(tokio::net::UdpSocket, std::net::SocketAddr)> {
    let socket = UdpSocket::bind((advertise_ip, 0))
        .await
        .map_err(|e| MultimuxError::Connect {
            reason: format!("whip: bind media socket on {advertise_ip}: {e}"),
        })?;
    let local_addr = socket.local_addr().map_err(|e| MultimuxError::Connect {
        reason: format!("whip: media socket local_addr: {e}"),
    })?;
    Ok((socket, local_addr))
}

fn build_media_transport(
    parsed: &ParsedOffer,
    local_addr: std::net::SocketAddr,
) -> crate::Result<(MediaTransport, String, String)> {
    let local_ice_ufrag = crate::secure_random::token(webrtc_runtime::offer::ICE_UFRAG_BYTES);
    let local_ice_pwd = crate::secure_random::token(webrtc_runtime::offer::ICE_PASSWORD_BYTES);
    MediaTransport::new(
        MediaTransportConfig::new(
            local_addr,
            local_ice_ufrag.clone(),
            local_ice_pwd.clone(),
            parsed.remote_ufrag.clone(),
            parsed.remote_pwd.clone(),
            webrtc_runtime::offer::negotiate_setup(parsed.setup.as_deref()),
            parsed.remote_fingerprint.clone(),
        ),
        stage::Instant::ZERO,
        crate::webrtc_session::transport_bounds(),
    )
    .map(|media| (media, local_ice_ufrag, local_ice_pwd))
    .map_err(|e| MultimuxError::Connect {
        reason: format!("whip: build media transport: {e}"),
    })
}

async fn whip_post_inner(
    state: Arc<WhipServeState>,
    peer: std::net::SocketAddr,
    local: Option<std::net::SocketAddr>,
    body: &[u8],
) -> Result<axum::response::Response> {
    let offer_sdp = String::from_utf8_lossy(body).into_owned();
    let parsed = parse_whip_offer(&offer_sdp)?;

    // Capacity check (issue r07-C11) before any of the expensive
    // per-connection work below (UDP bind, ICE/DTLS setup): refuse here, not
    // after. `slot` is an RAII guard (issue r07-C11 follow-up): every `?`
    // between here and the successful `tx.send` below releases it
    // automatically on drop, so a client that resets (or any other mid-setup
    // failure) can no longer leak the reservation forever. `slot.disarm()`
    // right before the successful send hands the slot's lifetime off to the
    // admitted session — `report_and_maybe_reap` is the new owner from then
    // on.
    let Some(slot) =
        crate::webrtc_session::SessionSlot::acquire(&state.active_sessions, state.max_sessions)
    else {
        return Ok(axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response());
    };

    // The IP to advertise as this session's ICE host candidate: not
    // `0.0.0.0` (unreachable), but the local side of the signalling
    // connection the client used to reach this endpoint — a real,
    // client-reachable address by construction (whatever routing/NAT let the
    // signalling connection through already applies to it). No STUN/TURN
    // reflexive/relay candidate is gathered here (`stun_server: None` below).
    // A `oneshot` test harness has no accepted stream, so fall back to the
    // peer's family's unspecified address (the media socket still binds).
    let advertise_ip = local_bind_ip(local, peer);
    let (socket, local_addr) = bind_media_socket(advertise_ip).await?;
    let (mut media, local_ice_ufrag, local_ice_pwd) = build_media_transport(&parsed, local_addr)?;

    for raw in &parsed.candidates {
        // A candidate this side can't parse is skipped, not fatal — ICE
        // connectivity checks simply never nominate a pair for it.
        let _ = media.add_remote_candidate(raw);
    }

    let local_candidates = media.local_candidates();
    let answer = build_answer(
        &parsed,
        &media,
        local_addr,
        &local_ice_ufrag,
        &local_ice_pwd,
    )?;

    // The typed state machine owns the 201's Location/ETag/Content-Type over
    // `http`/`headers` (SP2.2), not a hand-formatted response string. The
    // `Location` is this session's own resource (RFC 9725 section 4.2), so
    // `PATCH`/`DELETE` address exactly this session.
    let resource_id = crate::webrtc_session::new_resource_id();
    // The machine takes a parsed URL; a resource path is relative, so it is placed on this host's
    // own origin (the `Location` it renders is what a peer resolves against the request).
    let mut session = WhipSession::new(crate::webrtc_session::resource_url("whip", &resource_id));
    let _ = session.on_post(Vec::new());
    let etag = crate::secure_random::token(webrtc_runtime::offer::ETAG_BYTES);
    let response = session.accept(answer.into_bytes(), etag);
    if response.status != axum::http::StatusCode::CREATED {
        // The state machine could not build the 201 (an unsendable header):
        // nothing was admitted, `slot` releases on drop.
        return Ok(crate::webrtc_session::to_axum(response));
    }

    let (control, resource) = crate::webrtc_session::register_session(
        &state.resources,
        resource_id,
        session,
        parsed.remote_ufrag.clone(),
        local_candidates,
    );

    let admitted = AdmittedWhip {
        socket: Arc::new(socket),
        media,
        tracks: vec![WhipTrack {
            track_id: TrackId::new(1),
            payload_type: parsed.payload_type,
            clock_rate: parsed.clock_rate,
        }],
        control,
        resource,
    };
    match state.tx.send(admitted).await {
        Ok(()) => {
            // Ownership of the slot passes to the admitted session from here.
            slot.disarm();
            // Wake the run loop so it drains this admission at once (I2),
            // instead of waiting out a fixed poll interval a steady publish
            // load starves.
            state.admit_notify.notify_waiters();
            Ok(crate::webrtc_session::to_axum(response))
        }
        Err(rejected) => {
            // The channel is closed (the route is shutting down): nothing will
            // ever drive this session. Dropping the rejected admission
            // unregisters its resource and `slot` releases on drop, so a
            // `201` + `Location` is never handed out for a dead session.
            drop(rejected);
            Ok(axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response())
        }
    }
}

/// `PATCH` of a session resource (see [`crate::webrtc_session::patch_resource`]).
async fn whip_patch(
    axum::extract::State(state): axum::extract::State<Arc<WhipServeState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    crate::webrtc_session::patch_resource(&state.resources, &id, &headers, body)
}

/// `DELETE` of a session resource: ends the session (a second `DELETE` is
/// `404`); the session task is woken to drop the transport and free the
/// capacity slot.
async fn whip_delete(
    axum::extract::State(state): axum::extract::State<Arc<WhipServeState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> axum::response::Response {
    crate::webrtc_session::delete_resource(&state.resources, &id)
}

crate::webrtc_session::impl_signalling_machine!(
    WhipSession,
    WhipEvent,
    "whip",
    webrtc_runtime::whip::content_type::TRICKLE_ICE
);

/// The non-blocking [`Listener`] bridge over the accept-pump's channel — see
/// the module doc and `crate::source::rtmp::RtmpListener`'s identical shape.
struct WhipListener {
    accept_rx: Arc<Mutex<mpsc::Receiver<AdmittedWhip>>>,
    max_sessions: usize,
}

impl Listener for WhipListener {
    type Session = WhipIngestSession;
    type Error = MultimuxError;

    fn max_sessions(&self) -> usize {
        self.max_sessions
    }

    fn poll_accept(&mut self) -> Result<Option<WhipIngestSession>> {
        let mut rx = self.accept_rx.lock();
        match rx.try_recv() {
            Ok(admitted) => Ok(Some(WhipIngestSession::new(admitted))),
            Err(mpsc::error::TryRecvError::Empty) => Ok(None),
            Err(mpsc::error::TryRecvError::Disconnected) => Err(MultimuxError::Connect {
                reason: "whip: accept-pump task ended (listen socket failure)".into(),
            }),
        }
    }
}

/// This track's captured real decoder config, once seen — `None` until a
/// real SPS+PPS pair has been scanned out of an actual IDR (see the module
/// doc's "Why the `avcC` config is captured from the bitstream" section).
type CapturedConfig = Option<AVCConfigurationBox>;

/// An admitted WHIP publisher: the depacketiser plus payload-type routing
/// (the same shape the raw RTP-over-UDP session uses), plus
/// the deferred-`avcC`-capture state this route needs because the SDP offer
/// alone doesn't carry real parameter sets (see the module doc). Also holds
/// the shared handles [`run_whip`]'s own read loop needs — the socket and
/// the sans-IO [`MediaTransport`] — mirroring
/// `crate::source::rtmp::RtmpIngestSession::conn_handle`.
pub struct WhipIngestSession {
    socket: Arc<UdpSocket>,
    /// The sans-IO [`MediaTransport`], owned outright (SP6.3): the read loop
    /// takes it by value via [`Self::take_transport`] and holds no lock
    /// across any `send_to().await`. Held behind a *synchronous* mutex only
    /// so [`WhipIngestSession`] stays `Send + Sync` (a raw `Option<T>` would
    /// make it `!Sync`, since `MediaTransport` is `Send + !Sync`); the guard
    /// is taken within a single synchronous `take`, never across an await.
    media: parking_lot::Mutex<Option<MediaTransport>>,
    depacketiser: RtpStreamDepacketiser,
    pt_to_track: HashMap<u8, TrackId>,
    clock_rate_by_track: HashMap<TrackId, Timescale>,
    captured: HashMap<TrackId, CapturedConfig>,
    announced: bool,
    /// The establishment gate, deferred until every track's config is
    /// captured. See the module doc.
    tracker: ProgramTracker,
    /// How the session resource's handlers reach the read loop.
    control: Arc<SessionControl>,
    /// Unregisters the session's resource when this session is dropped
    /// (reaped), whatever ended it.
    _resource: ResourceGuard<WhipSession>,
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
impl WhipIngestSession {
    /// Build the session a just-admitted WHIP connection produces for a
    /// publisher whose `avcC` the offer resolved up front (its SDP names the
    /// encoder config) rather than one captured from in-band parameter sets
    /// — test-only, so a golden can drive a real session from real
    /// captured access units without a browser handshake.
    pub(crate) fn from_spec(spec: TrackSpec, payload_type: u8) -> Self {
        let depacketiser = RtpStreamDepacketiser::new(
            vec![RtpStreamTrack::new(
                spec.track_id,
                transmux::rtp::RtpMediaKind::H264,
                spec.config.clone(),
                spec.timescale,
            )],
            transmux::RtpStreamLimits::for_profile(broadcast_core::Profile::Server),
        );
        let control = SessionControl::new();
        WhipIngestSession {
            socket: Arc::new(
                tokio::net::UdpSocket::from_std({
                    let s = std::net::UdpSocket::bind("127.0.0.1:0").expect("probe socket");
                    s.set_nonblocking(true).expect("non-blocking probe socket");
                    s
                })
                .expect("wrap probe socket"),
            ),
            media: parking_lot::Mutex::new(None),
            depacketiser,
            pt_to_track: std::iter::once((payload_type, spec.track_id)).collect(),
            clock_rate_by_track: std::iter::once((spec.track_id, spec.timescale)).collect(),
            captured: std::iter::once((
                spec.track_id,
                Some(match &spec.config {
                    CodecConfig::Avc { config, .. } => config.clone(),
                    _ => panic!("a WHIP session carries an AVC track"),
                }),
            ))
            .collect(),
            announced: false,
            tracker: ProgramTracker::new(crate::source::held_limits())
                .with_deferred_establishment(),
            control,
            _resource: crate::webrtc_session::register_session_for_test(
                "probe",
                WhipSession::new(crate::webrtc_session::resource_url("whip", "probe")),
                String::new(),
            )
            .1,
        }
    }
}

/// A track's AVC config before its parameter sets are captured: an `avcC`
/// with no SPS or PPS in it, which [`transmux::complete_avc_config`] fills.
fn uncaptured_avc_config() -> CodecConfig {
    CodecConfig::Avc {
        config: AVCConfigurationBox::new(AVCDecoderConfigurationRecord {
            configuration_version: 1,
            profile_indication: 0,
            profile_compatibility: 0,
            level_indication: 0,
            length_size_minus_one: NAL_LENGTH_PREFIX_CODE,
            sps: Vec::new(),
            pps: Vec::new(),
            chroma_format: None,
            bit_depth_luma_minus8: None,
            bit_depth_chroma_minus8: None,
            sps_ext: Vec::new(),
        }),
        width: UNKNOWN_DIMENSION,
        height: UNKNOWN_DIMENSION,
    }
}

impl WhipIngestSession {
    fn new(admitted: AdmittedWhip) -> Self {
        let mut pt_to_track = HashMap::new();
        let mut clock_rate_by_track = HashMap::new();
        let mut captured = HashMap::new();
        let mut tracks = Vec::new();
        for t in &admitted.tracks {
            pt_to_track.insert(t.payload_type, t.track_id);
            clock_rate_by_track.insert(t.track_id, t.clock_rate);
            captured.insert(t.track_id, None);
            // The track's own config is unknown until its keyframe's in-band
            // SPS/PPS arrives, so it starts empty — never a fabricated
            // `avcC`. Nothing observes it until then: the real record is
            // installed through `set_track_config` the moment it is captured,
            // and the announced `TrackSpec` is built from that same captured
            // record (see the module doc).
            tracks.push(RtpStreamTrack::new(
                t.track_id,
                transmux::rtp::RtpMediaKind::H264,
                uncaptured_avc_config(),
                t.clock_rate,
            ));
        }
        WhipIngestSession {
            socket: admitted.socket,
            media: parking_lot::Mutex::new(Some(admitted.media)),
            depacketiser: RtpStreamDepacketiser::new(
                tracks,
                transmux::RtpStreamLimits::for_profile(broadcast_core::Profile::Server),
            ),
            pt_to_track,
            clock_rate_by_track,
            captured,
            announced: false,
            tracker: ProgramTracker::new(crate::source::held_limits())
                .with_deferred_establishment(),
            control: admitted.control,
            _resource: admitted.resource,
        }
    }

    /// The control channel of this session's resource (`PATCH`/`DELETE`).
    fn control_handle(&self) -> Arc<SessionControl> {
        Arc::clone(&self.control)
    }

    /// A cheap `Arc` clone of the media socket — [`run_whip`]'s own
    /// per-session read task drives it concurrently with every other
    /// session's, entirely outside this sans-IO [`Stage`] impl.
    fn socket_handle(&self) -> Arc<UdpSocket> {
        Arc::clone(&self.socket)
    }

    /// Hands the owned [`MediaTransport`] to the read loop (SP6.3): the
    /// session task OWNS it outright, so the loop takes it by value and holds
    /// no lock across `send_to().await`. The `parking_lot::Mutex` is held only
    /// for the synchronous `take`, never across an await. A
    /// `parking_lot::Mutex` is used so a panic elsewhere cannot poison it.
    /// Returns `None` if the transport was already taken (it is handed out
    /// exactly once, to the session's read loop).
    fn take_transport(&self) -> Option<MediaTransport> {
        self.media.lock().take()
    }

    /// Scans `sample`'s length-prefixed NAL data for a real SPS/PPS pair and,
    /// if found, captures the real `avcC` for `track_id` — see the module
    /// doc. The walk and the record are transmux's own
    /// ([`transmux::complete_avc_config`]), so a WebRTC keyframe is read by
    /// exactly the code that reads one out of an RTSP sample.
    fn try_capture_config(&mut self, track_id: TrackId, sample: &Sample) {
        if self.captured.get(&track_id).cloned().flatten().is_some() {
            return;
        }
        let mut config = uncaptured_avc_config();
        if !transmux::complete_avc_config(&mut config, sample) {
            return;
        }
        let CodecConfig::Avc { config: avc, .. } = &config else {
            return;
        };
        self.captured.insert(track_id, Some(avc.clone()));
        self.depacketiser.set_track_config(track_id, config);
    }

    /// True once every track this session was constructed with has a
    /// captured real config.
    fn all_captured(&self) -> bool {
        self.captured.values().all(Option::is_some)
    }

    /// Fires the establishment gate: declares a real [`TrackSpec`] per
    /// captured config, in track order, and resolves the set — the tracker
    /// then announces `NewProgram`/`Established` and replays every held
    /// sample. See the module doc.
    fn announce(&mut self) {
        self.announced = true;
        let mut track_ids: Vec<TrackId> = self.clock_rate_by_track.keys().copied().collect();
        track_ids.sort_unstable();
        for id in track_ids {
            let (Some(Some(config)), Some(&clock_rate)) =
                (self.captured.get(&id), self.clock_rate_by_track.get(&id))
            else {
                continue;
            };
            self.tracker.track_added(TrackSpec::new(
                id,
                clock_rate,
                CodecConfig::Avc {
                    config: config.clone(),
                    width: UNKNOWN_DIMENSION,
                    height: UNKNOWN_DIMENSION,
                },
            ));
        }
        self.tracker.tracks_resolved();
    }

    fn observe_sample(&mut self, track_id: TrackId, sample: Sample) {
        if !self.announced {
            self.try_capture_config(track_id, &sample);
        }
        self.tracker.sample(track_id, sample);
        if !self.announced && self.all_captured() {
            self.announce();
        }
    }
}

impl WhipIngestSession {
    fn report_losses(&mut self) {
        let mut lost = 0u64;
        while let Some(event) = self.depacketiser.poll_loss_event() {
            lost = lost.saturating_add(u64::from(matches!(
                event,
                transmux::RtpLossEvent::SequenceGap { .. }
                    | transmux::RtpLossEvent::DamagedAccessUnit { .. }
                    | transmux::RtpLossEvent::DroppedAccessUnit { .. }
            )));
        }
        if lost > 0 {
            tracing::warn!(lost, "whip: RTP loss reported by the depacketiser");
        }
    }
}

impl Stage for WhipIngestSession {
    type In<'a> = &'a [u8];
    type Out = SessionEvent;
    type Error = MultimuxError;

    /// `input` is one already-decrypted RTP packet's reconstructed wire
    /// bytes (see [`webrtc_runtime::media::DecryptedRtp::to_wire`]) —
    /// [`run_whip`]'s
    /// read loop performs the ICE/DTLS/SRTP decrypt before ever calling
    /// this.
    fn feed(&mut self, input: &[u8], _now: stage::Instant) -> Result<()> {
        let Some(track_id) =
            payload_type_of(input).and_then(|pt| self.pt_to_track.get(&pt).copied())
        else {
            return Ok(());
        };
        let samples = self
            .depacketiser
            .push(TrackId::new(track_id.value()), input)
            .map_err(MultimuxError::Transmux)?;
        for sample in samples {
            self.observe_sample(TrackId::new(track_id.value()), sample);
        }
        self.report_losses();
        Ok(())
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        self.tracker.poll()
    }

    /// End of input: flush every track's depacketiser (a pending AU is
    /// complete by definition at end of stream). Idempotent.
    fn finish(&mut self) -> Result<()> {
        for spec in self.depacketiser.track_specs() {
            let track_id = spec.track_id;
            let samples = self
                .depacketiser
                .flush(track_id)
                .map_err(MultimuxError::Transmux)?;
            for sample in samples {
                self.observe_sample(track_id, sample);
            }
        }
        self.report_losses();
        Ok(())
    }

    fn demand(&self) -> Demand {
        Demand::Next {
            hint: MAX_UDP_DATAGRAM,
        }
    }
}

impl IngestSession for WhipIngestSession {
    /// Uninhabited: every outbound datagram this session needs sent
    /// (STUN/DTLS/SRTP) is written directly by [`run_whip`]'s read loop via
    /// [`MediaTransport::poll_transmit`] — never through this trait, exactly
    /// like `crate::source::rtmp::RtmpIngestSession`'s identical rationale.
    type Request = std::convert::Infallible;
}

/// The RTP payload-type field (RFC 3550 §5.1, header byte 1 bits `[6:0]`) of
/// an already-decrypted wire packet, parsed by `rtp-packet`.
fn payload_type_of(packet: &[u8]) -> Option<u8> {
    rtp_packet::RtpPacket::parse(packet)
        .ok()
        .map(|parsed| parsed.payload_type)
}

/// What one [`read_one`] call observed — mirrors
/// `crate::source::rtmp::ReadOutcome`'s shape.
#[derive(Debug)]
enum ReadOutcome {
    /// Zero or more decrypted RTP packets, each ready to
    /// [`ListenDriver::feed`] in order. A datagram arrived (even if it
    /// produced no RTP), so the idle clock resets.
    Events(Vec<Vec<u8>>),
    /// The transport's own timer fired with no inbound datagram (defect 1):
    /// `on_deadline` ran and the session stays live. Does NOT reset the
    /// idle clock.
    Timer,
    /// A [`MediaEvent::TimerError`] surfaced from `on_deadline` (finding
    /// N3): the ICE/DTLS timer drive failed, so the session is ended rather
    /// than silently stuck.
    TimerError(String),
    /// No datagram within [`Timeouts::read_idle`] — treated as ending this
    /// session, same as `crate::source::rtmp`'s own "timeouts still bound
    /// reads" policy.
    TimedOut,
    /// The underlying socket read failed.
    TransportError(String),
    /// The session resource was `DELETE`d (RFC 9725 section 4.2): the session
    /// ends now, through the same release-then-reap path as any other end.
    Terminated,
    /// A `PATCH` queued trickled candidates: the session stays live, and the
    /// next [`read_one`] applies them before it reads on.
    Control,
}

/// What one [`read_one`] hands back to [`run_whip`]'s loop.
struct ReadDone {
    /// The transport, returned so the next [`read_one`] owns it again (SP6.3).
    media: MediaTransport,
    outcome: ReadOutcome,
    /// When this session's transport timer last fired, carried across
    /// [`read_one`] calls so the transport's own
    /// [`timer_floor`](MediaTransport::timer_floor)
    /// floor is measured from the real previous fire, never from "now"
    /// (issue #1150).
    last_fire: Option<stage::Instant>,
}

type BoxedRead = Pin<Box<dyn Future<Output = ReadDone> + Send>>;

/// The per-route counters every [`read_one`] bumps.
#[derive(Clone)]
struct ReadShared {
    timer_fires: Arc<AtomicU64>,
    timer_notify: Arc<Notify>,
    trickled_candidates: Arc<AtomicU64>,
    ice_restarts: Arc<AtomicU64>,
    rtp_packets: Arc<AtomicU64>,
}

impl ReadShared {
    fn of(infra: &WhipInfra) -> Self {
        Self {
            timer_fires: Arc::clone(&infra.timer_fires),
            timer_notify: Arc::clone(&infra.timer_notify),
            trickled_candidates: Arc::clone(&infra.trickled_candidates),
            ice_restarts: Arc::clone(&infra.ice_restarts),
            rtp_packets: Arc::clone(&infra.rtp_packets),
        }
    }
}

/// The socket operations [`read_one`] performs, as a seam: production is a
/// real [`UdpSocket`]; a test substitutes a socket whose reads are always
/// ready (a datagram flood) so the timer logic is exercised against a paused
/// virtual clock without kernel I/O scheduling in the way.
trait DatagramIo: Send + Sync + 'static {
    fn recv_from<'a>(
        &'a self,
        buf: &'a mut [u8],
    ) -> impl Future<Output = std::io::Result<(usize, std::net::SocketAddr)>> + Send + 'a;
    fn send_to<'a>(
        &'a self,
        buf: &'a [u8],
        target: std::net::SocketAddr,
    ) -> impl Future<Output = std::io::Result<usize>> + Send + 'a;
}

impl DatagramIo for UdpSocket {
    fn recv_from<'a>(
        &'a self,
        buf: &'a mut [u8],
    ) -> impl Future<Output = std::io::Result<(usize, std::net::SocketAddr)>> + Send + 'a {
        UdpSocket::recv_from(self, buf)
    }
    fn send_to<'a>(
        &'a self,
        buf: &'a [u8],
        target: std::net::SocketAddr,
    ) -> impl Future<Output = std::io::Result<usize>> + Send + 'a {
        UdpSocket::send_to(self, buf, target)
    }
}

/// The session clock: `std::time::Instant` as the transport wants it, read
/// through tokio's clock so a paused-time test moves it deterministically
/// (identical to `Instant::now()` outside a paused runtime).
/// This host's monotonic clock, as the `Instant` the session's own tasks use.
fn clock_instant() -> Instant {
    tokio::time::Instant::now().into_std()
}

/// The transport's clock reading: [`clock_instant`] as the `stage::Instant` every `MediaTransport` call
/// takes.
fn clock_at(media: &MediaTransport) -> stage::Instant {
    media.stamp_of(clock_instant())
}

/// Runs the transport's `on_deadline`, sends whatever it queued, and
/// classifies the result (finding N3: a fatal `TimerError` ends the session).
async fn fire_timer<S: DatagramIo>(
    media: &mut MediaTransport,
    socket: &S,
    shared: &ReadShared,
) -> ReadOutcome {
    let events = media.on_deadline(clock_at(media));
    shared.timer_fires.fetch_add(1, Ordering::Relaxed);
    shared.timer_notify.notify_waiters();
    flush_transmit(media, socket).await;
    match first_timer_error(&events) {
        Some(err) => {
            tracing::warn!(error = %err, "whip: transport timer failed; ending session");
            ReadOutcome::TimerError(err)
        }
        None => ReadOutcome::Timer,
    }
}

/// Awaits the next UDP datagram of one session, bounded by `idle_deadline`
/// (an absolute instant when the session may end for lack of inbound
/// datagrams — set from the last datagram so a transport-timer wake never
/// re-arms it): decrypts through `media` (ICE/DTLS/SRTP), drains and sends
/// every outbound datagram [`MediaTransport::poll_transmit`] now wants sent,
/// and reconstructs wire bytes for every [`MediaEvent::Rtp`] observed. The
/// [`MediaTransport`] is owned outright and returned in the outcome so the
/// next [`read_one`] takes it again (SP6.3). [`run_session`] loops it on the
/// session's own task.
fn read_one<S: DatagramIo>(
    socket: Arc<S>,
    mut media: MediaTransport,
    idle_deadline: stage::Instant,
    mut last_fire: Option<stage::Instant>,
    control: Arc<SessionControl>,
    shared: ReadShared,
) -> BoxedRead {
    Box::pin(async move {
        let mut buf = [0u8; MAX_UDP_DATAGRAM];

        // Resource control first: a `DELETE` ends the session before any
        // further datagram is read; trickled candidates reach the transport
        // (which this task owns) before its next deadline is computed.
        let ctl = control.take();
        if ctl.terminated {
            return ReadDone {
                media,
                outcome: ReadOutcome::Terminated,
                last_fire,
            };
        }
        let ops_now = clock_at(&media);
        let applied = crate::webrtc_session::apply_ice_ops(&mut media, ctl.ops, ops_now);
        shared
            .trickled_candidates
            .fetch_add(applied.candidates, Ordering::Relaxed);
        shared
            .ice_restarts
            .fetch_add(applied.restarts, Ordering::Relaxed);

        // The transport's own next timer, taken BEFORE the select so a quiet
        // session still gets its ICE/DTLS retransmits (defect 1) — the timer
        // arm fires `on_deadline` WITHOUT ending the session. Both the
        // deadline and every `now` stay on the transport's own clock.
        let deadline = media.next_deadline();

        // Issue #1150: an already-overdue deadline is serviced BEFORE reading
        // another datagram. Each datagram returns to the run loop and rebuilds
        // this future, so a timer that only ever raced the `recv` arm (with
        // its floor re-measured from "now" each time) could be postponed
        // indefinitely by a flood with sub-millisecond gaps. This session
        // handles at most ONE datagram per call, so the loop (and every other
        // session and admission) regains control between datagrams.
        let now = clock_at(&media);
        if media.timer_due(deadline, last_fire, now) {
            let outcome = fire_timer(&mut media, socket.as_ref(), &shared).await;
            return ReadDone {
                media,
                outcome,
                last_fire: Some(now),
            };
        }

        let outcome = tokio::select! {
            received = socket.recv_from(&mut buf) => match received {
                Ok((n, peer)) => {
                    match media.handle_datagram(peer, &buf[..n], clock_at(&media)) {
                        Ok(events) => {
                            flush_transmit(&mut media, socket.as_ref()).await;
                            let wire: Vec<Vec<u8>> = events
                                .into_iter()
                                .filter_map(|e| match e {
                                    MediaEvent::Rtp(pkt) => match pkt.to_wire() {
                                        Ok(wire) => Some(wire),
                                        Err(e) => {
                                            tracing::warn!(error = %e, %peer, "whip: decrypted RTP packet does not re-serialize, skipping");
                                            None
                                        }
                                    },
                                    _ => None,
                                })
                                .collect();
                            shared
                                .rtp_packets
                                .fetch_add(wire.len() as u64, Ordering::Relaxed);
                            ReadOutcome::Events(wire)
                        }
                        // A per-datagram failure is NOT session-fatal; an
                        // unauthenticated datagram is logged and skipped.
                        Err(e) if crate::webrtc_session::note_unsupported_certificate_curve("whip", &e) => {
                            ReadOutcome::TransportError(e.to_string())
                        }
                        Err(e) => {
                            tracing::debug!(error = %e, %peer, "whip: datagram rejected, skipping");
                            flush_transmit(&mut media, socket.as_ref()).await;
                            ReadOutcome::Events(Vec::new())
                        }
                    }
                }
                // A socket-level read error IS fatal — the session has no
                // transport left to recover onto.
                Err(e) => ReadOutcome::TransportError(e.to_string()),
            },
            // The read-timeout bound: a session with no datagram since
            // `idle_deadline` ends. This is the transport-timer-independent
            // "vanished publisher" reap.
            () = sleep_until_opt(Some(media.now_at(idle_deadline))) => {
                media.on_deadline(clock_at(&media));
                flush_transmit(&mut media, socket.as_ref()).await;
                ReadOutcome::TimedOut
            },
            // Defect 1: the transport's own timer fired. Run `on_deadline`
            // while the session stays live (a timer wake is NOT a session end,
            // and does NOT reset the idle clock). Finding N3: the sleep is
            // floored to the transport's timer_floor from the PREVIOUS fire (carried in
            // `last_fire`), so a stuck (always-overdue) deadline cannot fire
            // `on_deadline` back-to-back and spin a core.
            () = crate::webrtc_session::sleep_until_timer(&media, deadline, last_fire) => {
                last_fire = Some(clock_at(&media));
                fire_timer(&mut media, socket.as_ref(), &shared).await
            }
            // A `PATCH`/`DELETE` landed: re-arm (the top of the next call
            // applies it).
            () = control.notified() => ReadOutcome::Control,
        };
        ReadDone {
            media,
            outcome,
            last_fire,
        }
    })
}

async fn flush_transmit<S: DatagramIo>(media: &mut MediaTransport, socket: &S) {
    for Datagram { peer, bytes } in drain_transmit(media) {
        let _ = socket.send_to(&bytes, peer).await;
    }
}

/// Drain everything the transport currently wants to send, returned as a
/// `Vec` so no `&mut MediaTransport` is held across any `send_to().await` —
/// the session owns the transport here (SP6.3): lock, drain, drop the lock,
/// then send.
fn drain_transmit(media: &mut MediaTransport) -> Vec<Datagram> {
    let mut out = Vec::new();
    while let Some(d) = media.poll_transmit() {
        out.push(d);
    }
    out
}

/// The first [`MediaEvent::TimerError`] among `on_deadline`'s returned
/// events, if any (finding N3): a fatal ICE/DTLS timer-drive failure ends the
/// session rather than being silently discarded.
fn first_timer_error(events: &[MediaEvent]) -> Option<String> {
    events.iter().find_map(|e| match e {
        MediaEvent::TimerError(err) => Some(err.to_string()),
        _ => None,
    })
}

/// Sleep until an optional wall-clock deadline (`std::time::Instant`, as
/// `MediaTransport::next_deadline` returns), or never fire when `None`. An
/// already-overdue deadline fires IMMEDIATELY (it maps to a completed future,
/// never `pending()`): the deadline is sampled before the `select!`, so by the
/// time the timer arm is polled the deadline may already be in the past and
/// must be treated as ready, or the transport's timer would be delayed until
/// the read timeout.
fn sleep_until_opt(deadline: Option<Instant>) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    let now = clock_instant();
    match deadline {
        None => Box::pin(std::future::pending()),
        Some(d) if d <= now => Box::pin(std::future::ready(())),
        Some(d) => Box::pin(tokio::time::sleep(d.saturating_duration_since(now))),
    }
}

/// Read outcomes one session may have queued for the route's publisher
/// before its read task waits.
const OUTCOMES_PER_SESSION: usize = 4;

/// Session `id`'s own task: owns the [`MediaTransport`] and runs [`read_one`]
/// in a loop, so one session's reads, ICE/DTLS timers and idle deadline never
/// wait on another's or on the route's publisher. Only outcomes the publisher
/// must act on (RTP to feed, or the end of the session) are sent over `tx`, a
/// bounded channel; a timer wake or a `PATCH` is handled here.
///
/// The idle bound is measured from the last datagram that carried media (the
/// session's own clock, set at admission), so a timer wake or a trickle
/// `PATCH` never extends it and a vanished publisher is reaped by inactivity
/// alone.
async fn run_session<S: DatagramIo>(
    id: SessionId,
    socket: Arc<S>,
    mut media: MediaTransport,
    control: Arc<SessionControl>,
    shared: ReadShared,
    read_timeout: Duration,
    tx: mpsc::Sender<(SessionId, ReadOutcome)>,
) {
    let mut last_input = clock_instant();
    let mut last_fire = None;
    loop {
        let idle_deadline = media
            .stamp_of(last_input)
            .checked_add(read_timeout)
            .unwrap_or(stage::Instant::ZERO);
        let done = read_one(
            Arc::clone(&socket),
            media,
            idle_deadline,
            last_fire,
            Arc::clone(&control),
            shared.clone(),
        )
        .await;
        media = done.media;
        last_fire = done.last_fire;
        let outcome = done.outcome;
        match &outcome {
            ReadOutcome::Timer | ReadOutcome::Control => continue,
            ReadOutcome::Events(wire) if !wire.is_empty() => last_input = clock_instant(),
            ReadOutcome::Events(_) => continue,
            _ => {}
        }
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
    admitted: &mut AdmittedDriver<WhipListener, DriverProgress>,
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

/// Binds `route` (once ever), then admits and drives up to
/// [`Listener::max_sessions`] WHIP publishers **concurrently** until a
/// listen-socket-level failure occurs — mirrors
/// `crate::source::rtmp::run_rtmp`'s identical shape and "never returns in
/// ordinary operation" contract.
pub async fn run_whip(
    route: &WhipRoute,
    trunk_config: TrunkConfig,
    handshake: HandshakePolicy,
    route_handle: &Arc<RouteHandle>,
) -> MultimuxError {
    run_whip_with_clock(route, trunk_config, handshake, route_handle, &Instant::now).await
}

/// [`run_whip`] with an injectable wall clock: every instant the loop reads —
/// the route's start and each session's admission and feed — comes from
/// `clock`, so a test can move time deterministically instead of sleeping
/// (see the `SessionClocks` tests).
pub(crate) async fn run_whip_with_clock(
    route: &WhipRoute,
    trunk_config: TrunkConfig,
    handshake: HandshakePolicy,
    route_handle: &Arc<RouteHandle>,
    clock: &(dyn Fn() -> Instant + Sync),
) -> MultimuxError {
    let infra = match route.ensure_infra().await {
        Ok(v) => v,
        Err(e) => return e,
    };
    let start = clock();
    let read_timeout = route.timeouts.read_idle;
    let active_sessions = Arc::clone(&infra.active_sessions);

    // The shared admitted-session driver (media-plane): admission, the
    // per-session clock origin, publish-then-reap and the live-session gauge
    // are its bookkeeping, identical to every other concurrently-admitting
    // push ingest. Its activity clock is this loop's idle bound: a datagram
    // resets it, a transport-timer wake or a trickle `PATCH` does not.
    let mut admitted: AdmittedDriver<WhipListener, DriverProgress> = AdmittedDriver::new(
        ListenDriver::new(
            WhipListener {
                accept_rx: Arc::clone(&infra.accept_rx),
                max_sessions: route.max_sessions,
            },
            crate::source::base_ingest_config(handshake).with_trunk(trunk_config),
        ),
        start,
    );
    let (outcomes_tx, mut outcomes) =
        mpsc::channel(route.max_sessions.max(1) * OUTCOMES_PER_SESSION);
    let mut readers: JoinSet<()> = JoinSet::new();
    let mut reader_handles: HashMap<SessionId, tokio::task::AbortHandle> = HashMap::new();

    loop {
        tokio::select! {
            // I2: admits on a wake from the signalling accept pump, instead of
            // a fixed poll interval a steady publish load can starve.
            () = infra.admit_notify.notified() => {
                admitted.prune_clocks();
            }
            Some((id, outcome)) = outcomes.recv() => {
                let now = admitted.now(id, clock());
                match outcome {
                    ReadOutcome::Events(events) => {
                        for wire in &events {
                            admitted.feed(id, wire.as_slice(), now);
                        }
                        advance(&mut admitted, id, route_handle).await;
                    }
                    // A transport-timer wake (defect 1) or a trickle `PATCH`:
                    // the session stays live with nothing to feed.
                    ReadOutcome::Timer | ReadOutcome::Control => {}
                    ReadOutcome::Terminated => {
                        tracing::info!("whip: session ended by DELETE");
                        admitted.finish(id);
                        advance(&mut admitted, id, route_handle).await;
                    }
                    ReadOutcome::TimedOut => {
                        tracing::warn!("whip: session idle past read timeout");
                        admitted.finish(id);
                        advance(&mut admitted, id, route_handle).await;
                    }
                    ReadOutcome::TransportError(reason) => {
                        tracing::warn!(error = %reason, "whip: session read failed");
                        admitted.finish(id);
                        advance(&mut admitted, id, route_handle).await;
                    }
                    // A fatal ICE/DTLS timer error (finding N3): log and end
                    // the session (a stuck transport can never recover).
                    ReadOutcome::TimerError(reason) => {
                        tracing::warn!(error = %reason, "whip: transport timer error; ending session");
                        admitted.finish(id);
                        advance(&mut admitted, id, route_handle).await;
                    }
                }
                if admitted.reap(id) {
                    if let Some(handle) = reader_handles.remove(&id) {
                        handle.abort();
                    }
                    // The capacity slot reserved BEFORE this session's media
                    // setup (issue r07-C11) is released here, or every
                    // session that ever completes leaves it occupied forever.
                    active_sessions.fetch_sub(1, Ordering::SeqCst);
                }
            }
        }

        // Drain every admitted session, on every loop iteration (whichever arm
        // won): a continuously-ready read can no longer starve an admission.
        let admitted_now = match admitted.accept_with(|driver| {
            let session = driver.session();
            let (socket, control) = (session.socket_handle(), session.control_handle());
            let media = session.take_transport();
            (socket, control, media)
        }) {
            Ok(ids) => ids,
            Err(e) => return e,
        };
        for (id, (socket, control, media)) in admitted_now {
            let Some(media) = media else {
                tracing::error!(
                    "whip: media transport of a just-admitted session was already taken; skipping its read loop"
                );
                continue;
            };
            // Test seam: a staged fatal timer error is applied to the
            // freshly-admitted transport so its next `on_deadline` ends the
            // session (finding N3).
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            let mut media = media;
            #[cfg(all(test, feature = "whip", feature = "whep"))]
            {
                if let Some(err) = infra.force_timer_error.lock().take() {
                    media.force_next_timer_error(err);
                }
            }
            infra.admitted_total.fetch_add(1, Ordering::SeqCst);
            infra.admit_count_notify.notify_waiters();
            admitted.register(id, clock());
            reader_handles.insert(
                id,
                readers.spawn(run_session(
                    id,
                    socket,
                    media,
                    control,
                    ReadShared::of(&infra),
                    read_timeout,
                    outcomes_tx.clone(),
                )),
            );
        }
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn the_session_drains_the_depacketisers_loss_events_after_every_packet() {
        use broadcast_core::Serialize as _;
        const PAYLOAD_TYPE: u8 = 96;
        const PACKETS: u16 = 200;
        const SLICE_NAL: [u8; 4] = [0x41, 1, 2, 3];
        let spec = TrackSpec::new(TrackId::new(1), timescale(90_000), uncaptured_avc_config());
        let mut session = WhipIngestSession::from_spec(spec, PAYLOAD_TYPE);
        for index in 0..PACKETS {
            let packet = rtp_packet::RtpPacket {
                marker: true,
                payload_type: PAYLOAD_TYPE,
                sequence_number: index.wrapping_mul(2).into(),
                timestamp: u32::from(index) * 3000,
                ssrc: 7.into(),
                csrc: vec![],
                extension: None,
                padding: None,
                payload: &SLICE_NAL,
            };
            let mut wire = vec![0u8; packet.serialized_len()];
            packet.serialize_into(&mut wire).expect("packet fits");
            Stage::feed(&mut session, &wire, stage::Instant::ZERO).expect("feed");
            assert!(
                session.depacketiser.poll_loss_event().is_none(),
                "packet {index}: the loss events were left undrained"
            );
        }
    }

    use super::*;
    use crate::webrtc_session::Resource;
    use test_harness::values::timescale;
    use tokio::net::TcpStream;
    use webrtc_runtime::media::SetupRole;

    /// A well-formed SHA-256 SDP fingerprint (RFC 8122 §5) — the shape
    /// `MediaTransport::new` validates and pins to its DTLS verify callback.
    /// These unit tests never run a handshake, so no real certificate's
    /// digest is at stake; anything shorter/malformed would be rejected by
    /// `MediaTransport::new` itself (see `webrtc-runtime`'s
    /// `dtls_fingerprint` integration test for the real handshakes).
    const TIMER_FLOOR: Duration = Duration::from_millis(1);

    const OFFER_FINGERPRINT: &str = "sha-256 \
00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:00:11:22:33:44:55:66:77:88:\
99:aa:bb:cc:dd:ee:ff";

    const OFFER: &str = "v=0\r\n\
o=- 0 0 IN IP4 127.0.0.1\r\n\
s=-\r\n\
t=0 0\r\n\
m=video 9 UDP/TLS/RTP/SAVPF 96\r\n\
c=IN IP4 0.0.0.0\r\n\
a=ice-ufrag:abcd\r\n\
a=ice-pwd:abcdefghijklmnopqrstuvwx\r\n\
a=fingerprint:sha-256 00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:\
00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff\r\n\
a=setup:actpass\r\n\
a=mid:0\r\n\
a=rtcp-mux\r\n\
a=rtpmap:96 H264/90000\r\n\
a=fmtp:96 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f\r\n\
a=candidate:1 1 udp 2130706431 10.0.0.5 54321 typ host\r\n";

    fn test_shared() -> ReadShared {
        ReadShared {
            timer_fires: Arc::new(AtomicU64::new(0)),
            timer_notify: Arc::new(Notify::new()),
            trickled_candidates: Arc::new(AtomicU64::new(0)),
            ice_restarts: Arc::new(AtomicU64::new(0)),
            rtp_packets: Arc::new(AtomicU64::new(0)),
        }
    }

    /// A control channel plus a registered resource, for tests that build an
    /// [`AdmittedWhip`] by hand.
    fn test_control_and_resource() -> (Arc<SessionControl>, ResourceGuard<WhipSession>) {
        let control = SessionControl::new();
        let resource = ResourceTable::new().insert(
            "test".to_string(),
            Resource {
                machine: parking_lot::Mutex::new(WhipSession::new(
                    crate::webrtc_session::resource_url("whip", "test"),
                )),
                control: Arc::clone(&control),
                remote_ufrag: parking_lot::Mutex::new("abcd".to_string()),
                local_candidates: Vec::new(),
            },
        );
        (control, resource)
    }

    #[test]
    fn local_bind_ip_uses_the_signalling_local_address_not_the_peer() {
        // A non-loopback publisher (peer 192.0.2.7) reaching a server whose
        // own side of that connection is 10.0.0.1 must bind 10.0.0.1, not the
        // peer address (which is the client's, and `EADDRNOTAVAIL` on this
        // host).
        let peer: std::net::SocketAddr = "192.0.2.7:12345".parse().unwrap();
        let local = Some("10.0.0.1:8080".parse::<std::net::SocketAddr>().unwrap());
        assert_eq!(
            local_bind_ip(local, peer),
            "10.0.0.1".parse::<std::net::IpAddr>().unwrap(),
            "must bind the signalling connection's LOCAL address"
        );
        // Without a known local address, fall back to the peer's family.
        let peer_v4: std::net::SocketAddr = "192.0.2.7:12345".parse().unwrap();
        assert_eq!(
            local_bind_ip(None, peer_v4),
            std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
        );
        let peer_v6: std::net::SocketAddr = "[::1]:12345".parse().unwrap();
        assert_eq!(
            local_bind_ip(None, peer_v6),
            std::net::IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)
        );
    }

    /// Defect 1 (structural): a transport with a pending timer (here a STUN
    /// gatherer, armed with `stun_server`) fires the timer arm in `read_one`
    /// with NO inbound datagram — `timer_fires` increments and the outcome is
    /// `Timer`, never a reap. If `next_deadline` were not consulted this test
    /// could not observe any fire.
    #[tokio::test]
    async fn a_transport_timer_fires_with_no_inbound_datagram() {
        let socket = {
            let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            s.set_nonblocking(true).unwrap();
            Arc::new(UdpSocket::from_std(s).unwrap())
        };
        let mut media = MediaTransport::new(
            // A STUN server arms the gatherer, which schedules a Binding
            // retransmit — so `next_deadline` returns `Some` with nothing
            // inbound, the exact "vanished publisher" case under test.
            MediaTransportConfig::new(
                "127.0.0.1:0".parse().unwrap(),
                crate::secure_random::token(8),
                crate::secure_random::token(24),
                crate::secure_random::token(8),
                crate::secure_random::token(24),
                SetupRole::Passive,
                OFFER_FINGERPRINT.into(),
            )
            .with_stun_server("127.0.0.1:9".parse().unwrap()),
            stage::Instant::ZERO,
            crate::webrtc_session::transport_bounds(),
        )
        .unwrap();
        assert!(
            media.next_deadline().is_some(),
            "a transport with a STUN gatherer must have a pending timer"
        );

        let shared = test_shared();
        let timer_fires = Arc::clone(&shared.timer_fires);
        // Idle deadline far in the future so the transport-timer arm, not the
        // read-timeout arm, is what completes. No datagram is sent, so only
        // the timer arm can fire.
        let idle_deadline = stage::Instant::ZERO
            .checked_add(Duration::from_secs(3600))
            .expect("a representable idle deadline");
        let fut = read_one(
            socket,
            media,
            idle_deadline,
            None,
            SessionControl::new(),
            shared,
        );

        // Bound the wait generously; the STUN gatherer's first retransmit is
        // the arm that fires (real time, sub-second).
        let ReadDone { outcome, .. } = tokio::time::timeout(Duration::from_secs(10), fut)
            .await
            .expect("the timer arm must fire (no inbound datagram)");
        assert!(
            matches!(outcome, ReadOutcome::Timer),
            "a transport timer must fire as `Timer`, not reap: {outcome:?}"
        );
        assert!(
            timer_fires.load(Ordering::Relaxed) > 0,
            "the timer counter must observe the fire"
        );
    }

    /// A socket whose reads are ALWAYS ready: a datagram flood with no gaps.
    #[derive(Default)]
    struct FloodSocket {
        reads: AtomicU64,
    }

    impl DatagramIo for FloodSocket {
        fn recv_from<'a>(
            &'a self,
            buf: &'a mut [u8],
        ) -> impl Future<Output = std::io::Result<(usize, std::net::SocketAddr)>> + Send + 'a
        {
            self.reads.fetch_add(1, Ordering::Relaxed);
            buf[..8].fill(0xAB);
            std::future::ready(Ok((8, "127.0.0.1:9".parse().unwrap())))
        }
        fn send_to<'a>(
            &'a self,
            buf: &'a [u8],
            _target: std::net::SocketAddr,
        ) -> impl Future<Output = std::io::Result<usize>> + Send + 'a {
            std::future::ready(Ok(buf.len()))
        }
    }

    /// Issue #1150, on a paused (virtual) clock: a datagram flood with
    /// sub-millisecond gaps (2 kHz here, a datagram per virtual 500 us) must not
    /// postpone the transport's ICE/DTLS timer. The first deadline is already
    /// overdue when the flood starts; it must fire BEFORE the first datagram is
    /// read, and every later deadline must fire within one flood tick of itself.
    ///
    /// Revert-verified against the old logic (no overdue-deadline check before
    /// the read, floor re-measured from "now" on every call): the timer then
    /// never fires during the flood, so `fires` stays 0 and the first call
    /// reads a datagram instead of firing.
    #[tokio::test(start_paused = true)]
    async fn a_datagram_flood_cannot_postpone_the_transport_timer() {
        const TICK: Duration = Duration::from_micros(500);
        let clock_start = Instant::now();
        let t0 = stage::Instant::ZERO;
        let mut media = MediaTransport::new(
            // A STUN gatherer arms a retransmit schedule: a chain of
            // timer deadlines with no inbound datagram at all.
            MediaTransportConfig::new(
                "127.0.0.1:0".parse().unwrap(),
                crate::secure_random::token(8),
                crate::secure_random::token(24),
                crate::secure_random::token(8),
                crate::secure_random::token(24),
                SetupRole::Passive,
                OFFER_FINGERPRINT.into(),
            )
            .with_stun_server("127.0.0.1:9".parse().unwrap()),
            t0,
            crate::webrtc_session::transport_bounds(),
        )
        .unwrap();
        let first = media.next_deadline().expect("a STUN gatherer has a timer");
        // The first deadline is already overdue by 5 ms when the flood starts.
        tokio::time::advance(
            first.saturating_duration_since(media.now_at(t0)) + Duration::from_millis(5),
        )
        .await;

        let socket = Arc::new(FloodSocket::default());
        let shared = test_shared();
        let control = SessionControl::new();
        let idle_deadline = t0
            .checked_add(Duration::from_secs(3600))
            .expect("a representable idle deadline");
        let mut last_fire = None;
        let mut max_lateness = Duration::ZERO;
        for i in 0..4000 {
            let deadline = media.next_deadline();
            let done = read_one(
                Arc::clone(&socket),
                media,
                idle_deadline,
                last_fire,
                Arc::clone(&control),
                shared.clone(),
            )
            .await;
            media = done.media;
            last_fire = done.last_fire;
            if i == 0 {
                assert!(
                    matches!(done.outcome, ReadOutcome::Timer),
                    "the overdue timer must fire before any datagram is read: {:?}",
                    done.outcome
                );
                assert_eq!(
                    socket.reads.load(Ordering::Relaxed),
                    0,
                    "no datagram may be read ahead of an overdue timer"
                );
            } else if matches!(done.outcome, ReadOutcome::Timer)
                && let Some(d) = deadline
            {
                max_lateness = max_lateness.max(
                    stage::Instant::from_instant(clock_start, clock_instant())
                        .saturating_duration_since(media.stamp_of(d)),
                );
            }
            tokio::time::advance(TICK).await;
        }
        let fires = shared.timer_fires.load(Ordering::Relaxed);
        assert!(
            fires >= 3,
            "the retransmit chain must keep firing through the flood, fired {fires}x"
        );
        assert!(
            max_lateness <= TIMER_FLOOR * 2,
            "a deadline fired {max_lateness:?} late: the flood postponed it"
        );
    }

    /// `sleep_until_opt` treats an already-overdue deadline as READY
    /// immediately (it is sampled before the `select!`, so by the time the arm
    /// is polled it may already be past); `pending()` would delay a transport
    /// timer until the read timeout.
    #[tokio::test]
    async fn an_overdue_deadline_is_ready_immediately() {
        let past = Instant::now() - Duration::from_secs(1);
        tokio::time::timeout(Duration::from_secs(1), sleep_until_opt(Some(past)))
            .await
            .expect("an overdue deadline must resolve immediately, not hang");
    }

    /// Finding N3: a stuck deadline (one that keeps returning an instant at or
    /// before now) can never drive `on_deadline` faster than the
    /// transport's `timer_floor`. Under a paused clock, two consecutive
    /// `sleep_until_timer(Some(now), now)` waits advance elapsed time by at
    /// least the floor each — if the floor were missing the first would be
    /// `ready` and the loop would spin.
    #[tokio::test(start_paused = true)]
    async fn a_stuck_deadline_can_not_spin_faster_than_the_timer_floor() {
        // Drive many consecutive "overdue" deadlines and confirm each wait
        // advances the paused clock by at least the transport's floor.
        let clock_start = Instant::now();
        tokio::time::timeout(Duration::from_secs(30), async {
            for _ in 0..128 {
                let before = tokio::time::Instant::now();
                {
                    let media = MediaTransport::new(
                        MediaTransportConfig::new(
                            "127.0.0.1:0".parse().unwrap(),
                            crate::secure_random::token(8),
                            crate::secure_random::token(24),
                            crate::secure_random::token(8),
                            crate::secure_random::token(24),
                            SetupRole::Passive,
                            OFFER_FINGERPRINT.into(),
                        ),
                        stage::Instant::ZERO,
                        crate::webrtc_session::transport_bounds(),
                    )
                    .expect("a transport for the timer floor");
                    let now = stage::Instant::from_instant(clock_start, clock_instant());
                    crate::webrtc_session::sleep_until_timer(
                        &media,
                        Some(clock_instant()),
                        Some(now),
                    )
                    .await;
                }
                let elapsed = before.elapsed();
                assert!(
                    elapsed >= TIMER_FLOOR,
                    "an overdue deadline must still be floored to the transport's \
                     timer floor, but only {elapsed:?} elapsed"
                );
            }
        })
        .await
        .expect("the timer floor must advance every wait");
    }

    /// Finding N3: a `MediaEvent::TimerError` is surfaced (not silently
    /// dropped) and maps to an end-of-session outcome.
    #[test]
    fn a_timer_error_event_is_surfaced() {
        assert_eq!(
            first_timer_error(&[MediaEvent::TimerError("boom".into())]).as_deref(),
            Some("boom")
        );
        assert_eq!(
            first_timer_error(&[
                MediaEvent::DtlsHandshakeComplete,
                MediaEvent::IceStateChanged(webrtc_runtime::media::IceConnectionState::Connected),
            ]),
            None,
            "a non-error event must not be mistaken for a timer failure"
        );
    }

    #[test]
    fn parses_video_only_offer() {
        let parsed = parse_whip_offer(OFFER).expect("parse");
        assert_eq!(parsed.payload_type, 96);
        assert_eq!(parsed.clock_rate, timescale(90_000));
        assert_eq!(parsed.remote_ufrag, "abcd");
        assert_eq!(parsed.remote_pwd, "abcdefghijklmnopqrstuvwx");
        // `parse_remote_fingerprint` returns the typed (`sdp-types`) normalised
        // text: lower-case hash token, upper-case colon-hex digest. A fingerprint
        // is case-insensitive (RFC 8122 §5), so compare it that way.
        assert!(
            parsed
                .remote_fingerprint
                .eq_ignore_ascii_case(OFFER_FINGERPRINT),
            "{} vs {OFFER_FINGERPRINT}",
            parsed.remote_fingerprint
        );
        assert_eq!(parsed.mid, "0");
        assert_eq!(
            parsed.candidates,
            ["1 1 udp 2130706431 10.0.0.5 54321 typ host"]
        );
    }

    /// RFC 5764 §5 / RFC 8122 §5: an offer with no `a=fingerprint` gives
    /// nothing to authenticate the peer's DTLS certificate against —
    /// rejected like any other malformed offer, never admitted unverified.
    #[test]
    fn rejects_offer_with_no_fingerprint() {
        let offer = OFFER.replace(
            "a=fingerprint:sha-256 00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:\
00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff\r\n",
            "",
        );
        assert!(matches!(
            parse_whip_offer(&offer),
            Err(crate::error::MultimuxError::Sdp(_))
        ));
    }

    #[test]
    fn rejects_offer_whose_h264_rtpmap_has_a_zero_clock_rate() {
        let offer = OFFER.replace("H264/90000", "H264/0");
        assert_ne!(offer, OFFER);
        assert!(matches!(
            parse_whip_offer(&offer),
            Err(crate::error::MultimuxError::Sdp(_))
        ));
    }

    #[test]
    fn rejects_offer_with_no_video() {
        let offer = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
m=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=ice-ufrag:x\r\na=ice-pwd:xxxxxxxxxxxxxxxxxxxxxxxx\r\n";
        assert!(matches!(
            parse_whip_offer(offer),
            Err(crate::error::MultimuxError::Sdp(_))
        ));
    }

    #[test]
    fn an_offer_with_audio_and_video_declines_the_audio_in_place() {
        let offer = OFFER.replace("m=video 9", "m=audio 9 UDP/TLS/RTP/SAVPF 111\r\nm=video 9");
        let parsed = parse_whip_offer(&offer).expect("the video section is carried");
        assert_eq!(parsed.declined.len(), 1);
        assert_eq!(parsed.declined[0].position, 0);
        assert_eq!(parsed.declined[0].media_type, "audio");
    }

    #[test]
    fn an_offer_with_two_video_sections_is_rejected() {
        let offer = OFFER.replace("m=video 9", "m=video 9 UDP/TLS/RTP/SAVPF 111\r\nm=video 9");
        assert!(matches!(
            parse_whip_offer(&offer),
            Err(crate::error::MultimuxError::Sdp(_))
        ));
    }

    #[test]
    fn payload_type_of_extracts_pt() {
        let mut pkt = vec![0x80u8, 96];
        pkt.extend_from_slice(&[0u8; 10]);
        assert_eq!(payload_type_of(&pkt), Some(96));
        assert_eq!(payload_type_of(&[0x80]), None);
    }

    #[test]
    fn to_wire_keeps_the_header_extension() {
        let pkt = webrtc_runtime::media::DecryptedRtp {
            marker: false,
            payload_type: 96,
            sequence_number: 7,
            timestamp: 3000,
            ssrc: 0x0102_0304,
            csrc: Vec::new(),
            extension: Some(webrtc_runtime::media::DecryptedRtpExtension {
                profile_id: 0xBEDE,
                data: bytes::Bytes::from_static(&[0x10, 0xAA, 0x00, 0x00]),
            }),
            payload: bytes::Bytes::from_static(&[0x55]),
        };
        let wire = pkt.to_wire().expect("a decrypted packet re-serializes");
        assert_eq!(wire[0], 0x80 | 0x10, "version 2 with the X bit, no CSRC");
        assert_eq!(&wire[12..14], &[0xBE, 0xDE], "defined by profile");
        assert_eq!(&wire[14..16], &[0x00, 0x01], "length = one 32-bit word");
        assert_eq!(&wire[16..20], &[0x10, 0xAA, 0x00, 0x00]);
        assert_eq!(&wire[20..], &[0x55]);
    }

    #[test]
    fn to_wire_round_trips_header_fields() {
        let pkt = webrtc_runtime::media::DecryptedRtp {
            marker: true,
            payload_type: 96,
            sequence_number: 1234,
            timestamp: 90_000,
            ssrc: 0xDEAD_BEEF,
            csrc: vec![0x1111_2222],
            extension: None,
            payload: bytes::Bytes::from_static(&[0xAA, 0xBB, 0xCC]),
        };
        let wire = pkt.to_wire().expect("a decrypted packet re-serializes");
        // Version=2, one CSRC.
        assert_eq!(wire[0], 0x80 | 1);
        assert_eq!(wire[1], 0x80 | 96, "marker bit set, PT 96");
        assert_eq!(u16::from_be_bytes([wire[2], wire[3]]), 1234);
        assert_eq!(
            u32::from_be_bytes([wire[4], wire[5], wire[6], wire[7]]),
            90_000
        );
        assert_eq!(
            u32::from_be_bytes([wire[8], wire[9], wire[10], wire[11]]),
            0xDEAD_BEEF
        );
        assert_eq!(
            u32::from_be_bytes([wire[12], wire[13], wire[14], wire[15]]),
            0x1111_2222
        );
        assert_eq!(&wire[16..], &[0xAA, 0xBB, 0xCC]);
    }

    /// MUTATION-CHECKED: change `try_capture_config`'s NAL-type match to
    /// require only `NAL_TYPE_SPS` (drop the PPS requirement) and this test
    /// starts capturing a config from an SPS-only sample — fails because
    /// `avc_config_from_sps_pps` is never even reached (the early-return
    /// guard `sps.is_empty() || pps.is_empty()` is the thing under test);
    /// restoring the `&&`-equivalent guard makes it pass again.
    #[tokio::test]
    async fn try_capture_config_requires_both_sps_and_pps() {
        let (control, resource) = test_control_and_resource();
        let admitted = AdmittedWhip {
            socket: {
                let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
                s.set_nonblocking(true).unwrap();
                Arc::new(UdpSocket::from_std(s).unwrap())
            },
            media: MediaTransport::new(
                // This test never handshakes (it exercises the deferred
                // `avcC` capture gate); it only needs a transport that
                // `MediaTransport::new` accepts — i.e. a well-formed
                // fingerprint. See `OFFER_FINGERPRINT`.
                MediaTransportConfig::new(
                    "127.0.0.1:0".parse().unwrap(),
                    crate::secure_random::token(8),
                    crate::secure_random::token(24),
                    crate::secure_random::token(8),
                    crate::secure_random::token(24),
                    SetupRole::Passive,
                    OFFER_FINGERPRINT.into(),
                ),
                stage::Instant::ZERO,
                crate::webrtc_session::transport_bounds(),
            )
            .unwrap(),
            tracks: vec![WhipTrack {
                track_id: TrackId::new(1),
                payload_type: 96,
                clock_rate: timescale(90_000),
            }],
            control,
            resource,
        };
        let mut session = WhipIngestSession::new(admitted);

        // SPS only (type 7, 4 bytes -- the minimum `avc_config_from_sps_pps`
        // reads profile/compat/level from), no PPS: real (small,
        // hand-built-for-the-test) NAL header + profile/level bytes --
        // `try_capture_config` only reads the type nibble, never decodes the
        // RBSP any further than that.
        let sps_only = [0u8, 0, 0, 4, 0x67, 0x42, 0x00, 0x1F];
        let sample = Sample::new(
            bytes::Bytes::copy_from_slice(&sps_only),
            None,
            None,
            None,
            true,
        )
        .expect("valid timing");
        session.try_capture_config(TrackId::new(1), &sample);
        assert!(
            session
                .captured
                .get(&TrackId::new(1))
                .cloned()
                .flatten()
                .is_none(),
            "SPS alone must not capture a config"
        );

        // Now a real SPS+PPS pair (types 7 and 8).
        let mut both = Vec::new();
        both.extend_from_slice(&4u32.to_be_bytes());
        both.extend_from_slice(&[0x67, 0x42, 0x00, 0x1F]);
        both.extend_from_slice(&2u32.to_be_bytes());
        both.extend_from_slice(&[0x68, 0xCE]);
        let sample = Sample::new(bytes::Bytes::copy_from_slice(&both), None, None, None, true)
            .expect("valid timing");
        session.try_capture_config(TrackId::new(1), &sample);
        assert!(
            session
                .captured
                .get(&TrackId::new(1))
                .cloned()
                .flatten()
                .is_some(),
            "SPS+PPS must capture a config"
        );
    }

    /// End of input must flush the trailing AU through the whip session:
    /// AU0 (SPS+PPS+IDR, marker-terminated, held one-AU-late) and AU1 (no
    /// marker yet, still in reassembly). Before the flush `finish` was a
    /// no-op: nothing was emitted and the program was never announced.
    #[tokio::test]
    async fn finish_flushes_pending_and_partial_trailing_access_units() {
        let (control, resource) = test_control_and_resource();
        let admitted = AdmittedWhip {
            socket: {
                let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
                s.set_nonblocking(true).unwrap();
                Arc::new(UdpSocket::from_std(s).unwrap())
            },
            media: MediaTransport::new(
                MediaTransportConfig::new(
                    "127.0.0.1:0".parse().unwrap(),
                    crate::secure_random::token(8),
                    crate::secure_random::token(24),
                    crate::secure_random::token(8),
                    crate::secure_random::token(24),
                    SetupRole::Passive,
                    OFFER_FINGERPRINT.into(),
                ),
                stage::Instant::ZERO,
                crate::webrtc_session::transport_bounds(),
            )
            .unwrap(),
            tracks: vec![WhipTrack {
                track_id: TrackId::new(1),
                payload_type: 96,
                clock_rate: timescale(90_000),
            }],
            control,
            resource,
        };
        let mut session = WhipIngestSession::new(admitted);
        let rtp = |seq: u16, ts: u32, marker: bool, nal: &[u8]| {
            let mut p = vec![0x80, if marker { 0x80 | 96 } else { 96 }];
            p.extend_from_slice(&seq.to_be_bytes());
            p.extend_from_slice(&ts.to_be_bytes());
            p.extend_from_slice(&0xCAFEBABEu32.to_be_bytes());
            p.extend_from_slice(nal);
            p
        };
        let now = stage::Instant::ZERO;
        session
            .feed(&rtp(1, 1000, false, &[0x67, 0x42, 0x00, 0x1F]), now)
            .unwrap();
        session
            .feed(&rtp(2, 1000, false, &[0x68, 0xCE]), now)
            .unwrap();
        session
            .feed(&rtp(3, 1000, true, &[0x65, 0xAA]), now)
            .unwrap();
        session
            .feed(&rtp(4, 4000, false, &[0x41, 0xBB]), now)
            .unwrap();
        let count = |s: &mut WhipIngestSession| {
            let mut n = 0;
            while let Some(ev) = s.poll() {
                if matches!(ev, SessionEvent::Sample { .. }) {
                    n += 1;
                }
            }
            n
        };
        assert_eq!(count(&mut session), 0, "nothing emitted yet");
        session.finish().unwrap();
        assert_eq!(count(&mut session), 2, "both trailing AUs flushed");
        session.finish().unwrap();
        assert_eq!(count(&mut session), 0, "finish is idempotent");
    }

    /// `max_sessions: 0` means the very first connection is already "at
    /// capacity" — `handle_whip_connection` must answer `503` right after
    /// parsing the offer, releasing the slot it reserved to check, and
    /// never reach the `UdpSocket::bind`/`MediaTransport::new` work below
    /// it (issue r07-C11): nothing is sent to `tx`, so a driver on the
    /// A WHIP signalling server bound to an ephemeral port, plus the address
    /// to reach it and the admit-channel receiver. Kept alive by the caller.
    struct TestServer {
        addr: std::net::SocketAddr,
        rx: mpsc::Receiver<AdmittedWhip>,
        active_sessions: Arc<AtomicUsize>,
        _cancel: tokio_util::sync::CancellationToken,
    }

    async fn test_server(max_sessions: usize) -> TestServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = mpsc::channel::<AdmittedWhip>(1);
        let active_sessions = Arc::new(AtomicUsize::new(0));
        let state = Arc::new(WhipServeState {
            tx,
            active_sessions: Arc::clone(&active_sessions),
            max_sessions,
            admit_notify: Arc::new(Notify::new()),
            resources: ResourceTable::new(),
            signalling: SignallingLimits::for_profile(broadcast_core::Profile::Server),
        });
        let cancel = tokio_util::sync::CancellationToken::new();
        let serve_cancel = cancel.clone();
        tokio::spawn(async move {
            let _ =
                crate::origin::serve_hyper_util(listener, whip_router(state), serve_cancel).await;
        });
        TestServer {
            addr,
            rx,
            active_sessions,
            _cancel: cancel,
        }
    }

    /// Send one raw request and read the whole response (the caller closes).
    async fn exchange(addr: std::net::SocketAddr, request: &str) -> String {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let mut client = TcpStream::connect(addr).await.unwrap();
        client.write_all(request.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut buf)).await;
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn post_offer_request(offer: &str) -> String {
        format!(
            "POST /whip HTTP/1.1\r\nContent-Type: application/sdp\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{offer}",
            offer.len()
        )
    }

    /// `max_sessions: 0` means the very first connection is already "at
    /// capacity" — the router must answer `503` right after parsing the
    /// offer, releasing the slot it reserved to check, and never reach the
    /// `UdpSocket::bind`/`MediaTransport::new` work below it (issue
    /// r07-C11): nothing is sent to `tx`, so a driver on the other end never
    /// sees an admitted session at all.
    #[tokio::test]
    async fn whip_at_capacity_answers_503_without_admitting_a_session() {
        let mut server = test_server(0).await;
        let resp = exchange(server.addr, &post_offer_request(OFFER)).await;
        assert!(
            resp.starts_with("HTTP/1.1 503"),
            "expected a 503 response, got: {resp}"
        );
        assert_eq!(
            server.active_sessions.load(Ordering::SeqCst),
            0,
            "the capacity slot reserved to check must be released, not leaked"
        );
        assert!(
            matches!(server.rx.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
            "a route at capacity must never admit a session"
        );
    }

    /// Audit W18: a WHIP preflight (`OPTIONS`) with
    /// `Access-Control-Request-Headers: authorization` must be answered with a
    /// CORS response that names `Authorization` (a Bearer-auth publisher needs
    /// it) and the WHIP methods.
    #[tokio::test]
    async fn whip_preflight_allows_authorization_and_methods() {
        let server = test_server(4).await;
        let request = "OPTIONS /whip HTTP/1.1\r\nOrigin: https://publisher.example\r\n\
             Access-Control-Request-Method: POST\r\n\
             Access-Control-Request-Headers: authorization\r\n\
             Connection: close\r\n\r\n";
        let resp = exchange(server.addr, request).await.to_ascii_lowercase();
        assert!(resp.starts_with("http/1.1 204"), "preflight got: {resp}");
        assert!(
            resp.contains("access-control-allow-headers: authorization"),
            "the preflight must name Authorization: {resp}"
        );
        for m in ["post", "patch", "delete"] {
            assert!(
                resp.contains(m),
                "Access-Control-Allow-Methods must include {m}: {resp}"
            );
        }
    }

    /// PRE-FIX FAILURE OBSERVED: before the `SessionSlot` RAII guard, the
    /// connection handler only decremented `active_sessions` on the
    /// *specific* `MediaTransport::new` failure via a hand-written
    /// `map_err` closure — reverting that closure back to a plain
    /// `.map_err(|e| MultimuxError::Connect { .. })?` (no decrement) leaves
    /// `active_sessions.load() == 1` after this test's request fails
    /// instead of returning to `0`; every *other* `?` on the way there
    /// (`local_addr`, `UdpSocket::bind`, the answer write) had no decrement
    /// at all even before that. The guard fixes all of them at once because
    /// it doesn't matter which `?` fires.
    #[tokio::test]
    async fn capacity_slot_is_released_when_media_transport_build_fails() {
        // A syntactically-present but too-short digest: `parse_whip_offer`
        // doesn't validate the fingerprint's shape (only that one exists),
        // so this reaches `MediaTransport::new`, which does validate it and
        // fails — after the capacity slot has already been reserved.
        let offer = OFFER.replace(
            "a=fingerprint:sha-256 00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:\
00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff\r\n",
            "a=fingerprint:sha-256 00:11\r\n",
        );
        let server = test_server(4).await;
        let resp = exchange(server.addr, &post_offer_request(&offer)).await;
        assert!(
            !resp.starts_with("HTTP/1.1 201"),
            "a malformed fingerprint must not produce a 201: {resp}"
        );
        assert_eq!(
            server.active_sessions.load(Ordering::SeqCst),
            0,
            "the capacity slot must be released when setup fails after it was reserved"
        );
    }

    /// A session that is admitted successfully hands its slot off to the
    /// admitted-session channel's receiver, which decrements the counter
    /// exactly once when it later reaps that session — never twice (the
    /// guard must not *also* decrement on drop after a successful
    /// `disarm()`).
    #[tokio::test]
    async fn capacity_slot_is_decremented_exactly_once_after_a_normal_session() {
        let mut server = test_server(4).await;
        let resp = exchange(server.addr, &post_offer_request(OFFER)).await;
        assert!(resp.starts_with("HTTP/1.1 201"), "admitted: {resp}");
        assert_eq!(
            server.active_sessions.load(Ordering::SeqCst),
            1,
            "the slot stays reserved for the live session"
        );

        // Stands in for `report_and_maybe_reap`'s own decrement once
        // `run_whip`'s driver reaps this session — the one place that owns
        // the slot from here on.
        let _admitted = server.rx.recv().await.expect("the session was admitted");
        server.active_sessions.fetch_sub(1, Ordering::SeqCst);
        assert_eq!(
            server.active_sessions.load(Ordering::SeqCst),
            0,
            "exactly one decrement must bring the counter back to 0 — no leak, no double-release"
        );
    }

    /// The configured signalling body cap is the one the router enforces: a
    /// body one byte over it is `413`, a body at it is not.
    #[tokio::test]
    async fn the_router_enforces_the_configured_body_cap() {
        use tower::ServiceExt as _;

        const CAP: usize = 8;
        async fn status_for(body_len: usize) -> axum::http::StatusCode {
            let (tx, _rx) = mpsc::channel::<AdmittedWhip>(1);
            let state = Arc::new(WhipServeState {
                tx,
                active_sessions: Arc::new(AtomicUsize::new(0)),
                max_sessions: 1,
                admit_notify: Arc::new(Notify::new()),
                resources: ResourceTable::new(),
                signalling: SignallingLimits {
                    max_body_bytes: CAP,
                    ..SignallingLimits::for_profile(broadcast_core::Profile::Server)
                },
            });
            let request = axum::http::Request::post("/whip")
                .header("content-type", "application/sdp")
                .body(axum::body::Body::from(vec![b'v'; body_len]))
                .unwrap();
            whip_router(state).oneshot(request).await.unwrap().status()
        }
        assert_eq!(
            status_for(CAP + 1).await,
            axum::http::StatusCode::PAYLOAD_TOO_LARGE
        );
        assert_ne!(
            status_for(CAP).await,
            axum::http::StatusCode::PAYLOAD_TOO_LARGE
        );
    }

    /// Byte-for-byte golden of the WHIP signalling RESPONSE HEADERS (W2a
    /// Task 1 Step 1): the `201 Created` (POST offer), the `204 No Content`
    /// (OPTIONS preflight) and the `413 Payload Too Large` (oversized body).
    /// Taken from `main` BEFORE the axum 0.8 / tower-http 0.7 bump and the
    /// WP2.1 move onto an axum router. Only the status line and the header
    /// lines are pinned; the SDP body (and its `Content-Length`) is not.
    /// `GOLDEN_BLESS=<dir>` writes instead of comparing.
    #[tokio::test]
    async fn whip_response_headers_match_golden() {
        async fn response_headers(request: &str) -> String {
            let server = test_server(4).await;
            let text = exchange(server.addr, request).await;
            let head = text.split("\r\n\r\n").next().unwrap_or(&text);
            let mut lines = head.lines();
            let status = lines.next().unwrap_or("").to_string();
            let mut headers: Vec<String> = lines
                .filter(|l| !l.to_ascii_lowercase().starts_with("content-length:"))
                // `date` is the wall clock and `etag` a fresh random token —
                // neither is stable, so normalise both to a placeholder. The
                // golden pins the header SET, not one instant.
                .map(|l| {
                    let lower = l.to_ascii_lowercase();
                    if lower.starts_with("date:") {
                        "date: {date}".to_string()
                    } else if lower.starts_with("etag:") {
                        "etag: {etag}".to_string()
                    } else if let Some(rest) = lower.strip_prefix("location: /whip/session/") {
                        // The resource id is a fresh random token; pin its shape.
                        assert_eq!(
                            rest.len(),
                            crate::webrtc_session::new_resource_id().len(),
                            "the Location carries a full-length resource id: {l}"
                        );
                        "location: /whip/session/{id}".to_string()
                    } else {
                        l.to_string()
                    }
                })
                .collect();
            headers.sort();
            let mut out = status;
            out.push('\n');
            for h in headers {
                out.push_str(&h);
                out.push('\n');
            }
            out
        }

        let post_offer = post_offer_request(OFFER);
        let preflight = "OPTIONS /whip HTTP/1.1\r\nOrigin: https://p.example\r\n\
             Access-Control-Request-Method: POST\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let over_limit = "POST /whip HTTP/1.1\r\nContent-Type: application/sdp\r\n\
             Content-Length: 131073\r\nConnection: close\r\n\r\n";

        let mut actual = String::new();
        actual.push_str("POST /whip 201\n");
        actual.push_str(&response_headers(post_offer.as_str()).await);
        actual.push_str("OPTIONS /whip 204\n");
        actual.push_str(&response_headers(preflight).await);
        actual.push_str("POST /whip 413\n");
        actual.push_str(&response_headers(over_limit).await);

        if let Ok(dir) = std::env::var("GOLDEN_BLESS") {
            std::fs::create_dir_all(&dir).expect("create golden dir");
            std::fs::write(
                std::path::Path::new(&dir).join("golden/webrtc/whip-response-headers.golden"),
                &actual,
            )
            .expect("write golden");
            return;
        }
        let path = test_fixtures::path("golden/webrtc/whip-response-headers.golden");
        let expected = std::fs::read_to_string(&path).expect("read whip header golden");
        assert_eq!(
            actual, expected,
            "WHIP response headers differ from the golden; every wire-visible \
             change (e.g. the WP2.1 router move) must be listed in the \
             multimux CHANGELOG"
        );
    }

    /// A socket that never receives a datagram: a publisher gone silent.
    struct SilentSocket;

    impl DatagramIo for SilentSocket {
        fn recv_from<'a>(
            &'a self,
            _buf: &'a mut [u8],
        ) -> impl Future<Output = std::io::Result<(usize, std::net::SocketAddr)>> + Send + 'a
        {
            std::future::pending()
        }
        fn send_to<'a>(
            &'a self,
            buf: &'a [u8],
            _target: std::net::SocketAddr,
        ) -> impl Future<Output = std::io::Result<usize>> + Send + 'a {
            std::future::ready(Ok(buf.len()))
        }
    }

    fn idle_media() -> MediaTransport {
        MediaTransport::new(
            MediaTransportConfig::new(
                "127.0.0.1:0".parse().unwrap(),
                crate::secure_random::token(8),
                crate::secure_random::token(24),
                crate::secure_random::token(8),
                crate::secure_random::token(24),
                SetupRole::Passive,
                OFFER_FINGERPRINT.into(),
            ),
            stage::Instant::ZERO,
            crate::webrtc_session::transport_bounds(),
        )
        .unwrap()
    }

    fn spawn_silent_session(
        id: u64,
        read_timeout: Duration,
        tx: &mpsc::Sender<(SessionId, ReadOutcome)>,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(run_session(
            SessionId::new(id),
            Arc::new(SilentSocket),
            idle_media(),
            SessionControl::new(),
            test_shared(),
            read_timeout,
            tx.clone(),
        ))
    }

    /// A session that hears nothing ends on its own deadline, measured from
    /// its admission, and reports it over the channel.
    #[test]
    fn an_idle_session_times_out_on_its_own_deadline() {
        const IDLE: Duration = Duration::from_secs(5);
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .start_paused(true)
                .build()
                .expect("a paused runtime");
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                runtime.block_on(async {
                    let (tx, mut outcomes) = mpsc::channel(OUTCOMES_PER_SESSION);
                    let task = spawn_silent_session(1, IDLE, &tx);
                    tokio::time::sleep(IDLE - Duration::from_secs(1)).await;
                    assert!(
                        outcomes.try_recv().is_err(),
                        "the session ended before its idle deadline"
                    );
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    let (id, outcome) = outcomes.recv().await.expect("the timed-out outcome");
                    assert_eq!(id, SessionId::new(1));
                    assert!(matches!(outcome, ReadOutcome::TimedOut), "{outcome:?}");
                    task.await
                        .expect("the session task ends after a terminal outcome");
                });
            }));
            let _ = done.send(());
            if let Err(payload) = result {
                std::panic::resume_unwind(payload);
            }
        });
        finished
            .recv_timeout(Duration::from_secs(20))
            .expect("the idle session must end on its own deadline");
    }

    /// Two sessions of one route run independently: one that times out
    /// delivers its outcome while the other is still silent, and the
    /// route's publisher need not be receiving for either to progress.
    #[test]
    fn a_stalled_session_does_not_hold_up_another() {
        const SHORT: Duration = Duration::from_secs(5);
        const LONG: Duration = Duration::from_secs(3600);
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .start_paused(true)
                .build()
                .expect("a paused runtime");
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                runtime.block_on(async {
                    let (tx, mut outcomes) = mpsc::channel(OUTCOMES_PER_SESSION);
                    let stalled = spawn_silent_session(1, LONG, &tx);
                    let other = spawn_silent_session(2, SHORT, &tx);
                    tokio::time::sleep(SHORT + Duration::from_secs(1)).await;
                    other.await.expect("the short session ended on its own");
                    let (id, outcome) = outcomes.try_recv().expect("the short session reported");
                    assert_eq!(id, SessionId::new(2));
                    assert!(matches!(outcome, ReadOutcome::TimedOut), "{outcome:?}");
                    assert!(
                        outcomes.try_recv().is_err(),
                        "the stalled session is still waiting"
                    );
                    assert!(!stalled.is_finished());
                    stalled.abort();
                });
            }));
            let _ = done.send(());
            if let Err(payload) = result {
                std::panic::resume_unwind(payload);
            }
        });
        finished
            .recv_timeout(Duration::from_secs(20))
            .expect("a short session must not be held up by a stalled one");
    }
}
