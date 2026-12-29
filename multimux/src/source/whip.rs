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
#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests;

use broadcast_core::damage::{Damage, DamageKind, Severity};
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

/// The SSRC this side stamps the Picture Loss Indications it sends its
/// publisher with (RFC 3550 §8.1: one per stream; a single value for every
/// session is enough since each publisher is its own receiver).
const PLI_SENDER_SSRC: u32 = 0x5748_4950;

/// One Picture Loss Indication naming `media_ssrc` as a compound packet
/// (RFC 4585 §6.3.1).
fn pli_compound(media_ssrc: rtp_packet::Ssrc) -> rtp_packet::rtcp::CompoundPacket {
    let pli = rtp_packet::rtcp::PictureLossIndication::new(
        rtp_packet::Ssrc::new(PLI_SENDER_SSRC),
        media_ssrc,
    );
    rtp_packet::rtcp::CompoundPacket::new(vec![rtp_packet::rtcp::RtcpPacket::PayloadFeedback(
        rtp_packet::rtcp::PayloadFeedback::PictureLossIndication(pli),
    )])
    .expect("a one-packet compound")
}

/// Queue a PLI for each of `ssrcs` on `media` and send what the transport
/// then writes out.
async fn send_keyframe_requests<S: DatagramIo>(
    media: &mut MediaTransport,
    socket: &S,
    keyframes: &KeyframeRequests,
) {
    for media_ssrc in keyframes.take_due() {
        if let Err(e) = media.queue_rtcp(&pli_compound(media_ssrc)) {
            tracing::debug!(error = %e, "whip: could not queue a keyframe request");
        }
    }
    flush_transmit(media, socket).await;
}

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
    /// Whether this publisher's offer negotiated the Picture Loss Indication
    /// (RFC 4585 §4.2); when it did not, none is sent.
    pli_negotiated: bool,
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
    /// Shortest time between two keyframe requests to the publisher, and the
    /// longest a stream may go without a keyframe before one is asked
    /// (the route's target segment duration, which is what an output cut at
    /// keyframes then becomes).
    keyframe_request_min_spacing: Duration,
    segment_target: Duration,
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
            keyframe_request_min_spacing: crate::defaults::WHIP_KEYFRAME_REQUEST_MIN_SPACING,
            segment_target: crate::config::default_target_duration(),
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
            keyframe_request_min_spacing: crate::defaults::WHIP_KEYFRAME_REQUEST_MIN_SPACING,
            segment_target: crate::config::default_target_duration(),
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

    /// Overrides the route's target segment duration (by default the config's
    /// `target_duration_secs`, 4 s): the longest the publisher may go without a
    /// keyframe before a Picture Loss Indication asks for one.
    #[must_use]
    pub fn with_segment_target(mut self, segment_target: Duration) -> Self {
        self.segment_target = segment_target;
        self
    }

    /// Overrides the shortest time between two keyframe requests to the
    /// publisher (by default one second).
    #[must_use]
    pub fn with_keyframe_request_min_spacing(mut self, minimum_spacing: Duration) -> Self {
        self.keyframe_request_min_spacing = minimum_spacing;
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
    serve_read_load_inner(
        read,
        handshake_timeout,
        DEFAULT_WHIP_MAX_SESSIONS,
        SignallingLimits::for_profile(broadcast_core::Profile::Server),
    )
    .await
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
        SignallingLimits::for_profile(broadcast_core::Profile::Server),
    )
    .await
}

/// [`serve_for_test_with_read_load`] with explicit signalling limits (test-only).
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) async fn serve_for_test_with_signalling(
    signalling: SignallingLimits,
) -> (
    std::net::SocketAddr,
    WhipRouteShared,
    tokio_util::sync::CancellationToken,
) {
    serve_read_load_inner(
        crate::source::default_timeouts().read_idle,
        NEVER_DUE_BUDGET,
        DEFAULT_WHIP_MAX_SESSIONS,
        signalling,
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
    signalling: SignallingLimits,
) -> (
    std::net::SocketAddr,
    WhipRouteShared,
    tokio_util::sync::CancellationToken,
) {
    use std::num::NonZeroUsize;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let mut route =
        WhipRoute::with_listener("cam", listener, max_sessions).with_signalling_limits(signalling);
    route.timeouts.read_idle = read;
    route.segment_target = HARNESS_TARGET_DURATION;
    let route = Arc::new(route);
    let infra = route.ensure_infra().await.expect("ensure_infra");
    let token = infra.cancel.clone();

    let policy = handshake_policy(handshake_timeout);
    let route_handle = Arc::new(RouteHandle::new(
        crate::route::RouteConfig::default()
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
    /// The SSRCs the offer names (`a=ssrc`), which always have a place.
    ssrcs: Vec<u32>,
    /// The offer's other media sections, which the answer declines in place.
    declined: Vec<webrtc_runtime::sdp::DeclinedMedia>,
    payload_type: u8,
    clock_rate: Timescale,
    /// Whether the offer offers the Picture Loss Indication for this payload
    /// type (`a=rtcp-fb:<pt> nack pli`, or the wildcard `*`; RFC 4585 §4.2).
    /// Nothing may be sent when the offer did not.
    pli_negotiated: bool,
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
        ssrcs: parsed.announced_ssrcs().collect(),
        remote_ufrag: parsed.remote_ufrag,
        remote_pwd: parsed.remote_pwd,
        remote_fingerprint: parsed.remote_fingerprint,
        mid: parsed.mid,
        candidates: parsed.candidates,
        setup: parsed.setup,
        declined: parsed.declined,
        pli_negotiated: webrtc_runtime::sdp::offer_allows_pli(&parsed.media, parsed.payload_type),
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
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    if let Err(e) = webrtc_runtime::whip::check_offer_content_type(&headers) {
        tracing::warn!(error = %e, "whip: offer rejected");
        return axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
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
    .map(|mut media| {
        media.announce_ssrcs(parsed.ssrcs.iter().copied());
        (media, local_ice_ufrag, local_ice_pwd)
    })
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
        pli_negotiated: parsed.pli_negotiated,
        control,
        resource,
    };
    match state.tx.send(admitted).await {
        Ok(()) => {
            // Ownership of the slot passes to the admitted session from here.
            slot.disarm();
            // Wake the run loop so it drains this admission at once (I2),
            // instead of waiting out a fixed poll interval a steady publish
            // load starves. `notify_one` stores a permit, so an admission that
            // lands while the loop is busy is not lost (#5184).
            state.admit_notify.notify_one();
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
    keyframe_policy: KeyframePolicy,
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
            Ok(admitted) => Ok(Some(WhipIngestSession::new(admitted, self.keyframe_policy))),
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
    /// When to ask the publisher for a keyframe and which media SSRCs
    /// (RFC 4585 §6.3.1); filled by [`Stage::feed`], drained by the read loop.
    keyframes: Arc<KeyframeRequests>,
    /// The route's keyframe request numbers.
    keyframe_policy: KeyframePolicy,
    /// The `now` of the last [`Stage::feed`], for a loss reported after the
    /// packet that caused it.
    last_feed_now: stage::Instant,
    /// The media SSRC last seen on each track's RTP packets.
    track_media_ssrc: HashMap<TrackId, rtp_packet::Ssrc>,
    /// Whether the publisher's offer negotiated the Picture Loss Indication
    /// (RFC 4585 §4.2); when it did not, none is sent.
    pli_negotiated: bool,
    /// Unregisters the session's resource when this session is dropped
    /// (reaped), whatever ended it.
    _resource: ResourceGuard<WhipSession>,
}

/// The keyframe request state of one WHIP session: the requester and the
/// requests the read loop has yet to send as Picture Loss Indications.
#[derive(Debug, Default)]
struct KeyframeRequests {
    requester: parking_lot::Mutex<Option<rtp_packet::KeyframeRequester>>,
    due: parking_lot::Mutex<Vec<rtp_packet::Ssrc>>,
}

impl KeyframeRequests {
    fn record(
        &self,
        event: rtp_packet::KeyframeEvent,
        now: stage::Instant,
        policy: &KeyframePolicy,
    ) {
        let mut guard = self.requester.lock();
        let requester = guard.get_or_insert_with(|| {
            rtp_packet::KeyframeRequester::new(
                rtp_packet::RequestPolicy::with_minimum_spacing(policy.minimum_spacing)
                    .with_repeat_while_unanswered(true)
                    .with_segment_target(Some(policy.segment_target)),
            )
        });
        if let Some(request) = requester.on_event(event, now) {
            self.due.lock().push(request.media_ssrc);
        }
    }

    fn change_ssrc(&self, from: rtp_packet::Ssrc, to: rtp_packet::Ssrc) {
        if let Some(requester) = self.requester.lock().as_mut() {
            requester.change_ssrc(from, to);
        }
        self.due.lock().retain(|ssrc| *ssrc != from);
    }

    fn on_timer(&self, now: stage::Instant) {
        if let Some(requester) = self.requester.lock().as_mut() {
            for request in requester.on_timer(now) {
                self.due.lock().push(request.media_ssrc);
            }
        }
    }

    fn next_deadline(&self) -> Option<stage::Instant> {
        self.requester
            .lock()
            .as_ref()
            .and_then(rtp_packet::KeyframeRequester::next_deadline)
    }

    fn take_due(&self) -> Vec<rtp_packet::Ssrc> {
        std::mem::take(&mut *self.due.lock())
    }
}

/// The numbers a WHIP session applies to its keyframe requests, from the
/// route configuration.
#[derive(Debug, Clone, Copy)]
pub(crate) struct KeyframePolicy {
    pub(crate) minimum_spacing: Duration,
    pub(crate) segment_target: Duration,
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
            keyframes: Arc::new(KeyframeRequests::default()),
            keyframe_policy: KeyframePolicy {
                minimum_spacing: crate::defaults::WHIP_KEYFRAME_REQUEST_MIN_SPACING,
                segment_target: crate::config::default_target_duration(),
            },
            last_feed_now: stage::Instant::ZERO,
            track_media_ssrc: HashMap::new(),
            pli_negotiated: true,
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
    fn new(admitted: AdmittedWhip, policy: KeyframePolicy) -> Self {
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
            keyframes: Arc::new(KeyframeRequests::default()),
            keyframe_policy: policy,
            last_feed_now: stage::Instant::ZERO,
            track_media_ssrc: HashMap::new(),
            pli_negotiated: admitted.pli_negotiated,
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

    /// The shared keyframe request state, for the read loop that sends the
    /// requests as Picture Loss Indications.
    fn keyframe_requests(&self) -> Arc<KeyframeRequests> {
        Arc::clone(&self.keyframes)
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
        while let Some(event) = self.depacketiser.poll_loss_event() {
            let what = match &event {
                transmux::RtpLossEvent::SequenceGap { .. } => "RTP packet run (lost)",
                transmux::RtpLossEvent::DamagedAccessUnit { .. } => {
                    "access unit (lost after a sequence gap)"
                }
                transmux::RtpLossEvent::DroppedAccessUnit { .. } => "access unit (incomplete)",
                _ => continue,
            };
            self.note_loss(&event);
            self.tracker.damage(Damage::new(
                DamageKind::MediaUnitDropped,
                Severity::Degraded,
                what,
            ));
        }
    }

    fn note_loss(&mut self, event: &transmux::RtpLossEvent) {
        let track_id = match event {
            transmux::RtpLossEvent::SequenceGap { track_id, .. }
            | transmux::RtpLossEvent::DamagedAccessUnit { track_id }
            | transmux::RtpLossEvent::DroppedAccessUnit { track_id, .. } => track_id,
            _ => return,
        };
        if let Some(media_ssrc) = self.track_media_ssrc.get(track_id).copied()
            && self.pli_negotiated
        {
            self.keyframes.record(
                rtp_packet::KeyframeEvent::Loss { media_ssrc },
                self.last_feed_now,
                &self.keyframe_policy,
            );
        }
    }

    fn note_unserialisable(&mut self, count: u64) {
        for _ in 0..count {
            self.tracker.damage(Damage::new(
                DamageKind::MediaUnitDropped,
                Severity::Degraded,
                "decrypted RTP packet that does not re-serialize",
            ));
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
    fn feed(&mut self, input: &[u8], now: stage::Instant) -> Result<()> {
        let Some(track_id) =
            payload_type_of(input).and_then(|pt| self.pt_to_track.get(&pt).copied())
        else {
            return Ok(());
        };
        let media_ssrc = rtp_packet::RtpPacket::parse(input)
            .ok()
            .map(|pkt| rtp_packet::Ssrc::new(pkt.ssrc.get()));
        if let Some(ssrc) = media_ssrc
            && let Some(before) = self
                .track_media_ssrc
                .insert(TrackId::new(track_id.value()), ssrc)
            && before != ssrc
        {
            self.keyframes.change_ssrc(before, ssrc);
        }
        self.last_feed_now = now;
        let samples = self
            .depacketiser
            .push(TrackId::new(track_id.value()), input)
            .map_err(MultimuxError::Transmux)?;
        for sample in samples {
            let is_keyframe = sample.flags.is_sync;
            self.observe_sample(TrackId::new(track_id.value()), sample);
            if let Some(media_ssrc) = media_ssrc
                && self.pli_negotiated
            {
                self.keyframes.record(
                    rtp_packet::KeyframeEvent::Picture {
                        media_ssrc,
                        is_keyframe,
                    },
                    now,
                    &self.keyframe_policy,
                );
            }
        }
        self.report_losses();
        Ok(())
    }

    fn on_deadline(&mut self, now: stage::Instant) -> Result<()> {
        self.keyframes.on_timer(now);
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
    Events {
        wire: Vec<Vec<u8>>,
        /// Decrypted packets that could not be written back to wire form.
        unserialisable: u64,
    },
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
    /// The publisher closed its DTLS association (`close_notify`).
    Closed,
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
    /// The DTLS handshake completed during this read.
    handshake_done: bool,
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
    keyframe_deadline: Option<stage::Instant>,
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
                handshake_done: false,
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
                handshake_done: false,
            };
        }

        let mut handshake_done = false;
        let outcome = tokio::select! {
            received = socket.recv_from(&mut buf) => match received {
                Ok((n, peer)) => {
                    match media.handle_datagram(peer, &buf[..n], clock_at(&media)) {
                        Ok(events) => {
                            flush_transmit(&mut media, socket.as_ref()).await;
                            crate::webrtc_session::note_refused_ssrc("whip", &events);
                            handshake_done = events
                                .iter()
                                .any(|e| matches!(e, MediaEvent::DtlsHandshakeComplete));
                            let closed = events.iter().any(|e| matches!(e, MediaEvent::DtlsClosed));
                            let mut unserialisable = 0u64;
                            let wire: Vec<Vec<u8>> = events
                                .into_iter()
                                .filter_map(|e| match e {
                                    MediaEvent::Rtp(pkt) => match pkt.to_wire() {
                                        Ok(wire) => Some(wire),
                                        Err(_) => {
                                            unserialisable = unserialisable.saturating_add(1);
                                            None
                                        }
                                    },
                                    _ => None,
                                })
                                .collect();
                            shared
                                .rtp_packets
                                .fetch_add(wire.len() as u64, Ordering::Relaxed);
                            if closed {
                                ReadOutcome::Closed
                            } else {
                                ReadOutcome::Events { wire, unserialisable }
                            }
                        }
                        // A per-datagram failure is NOT session-fatal; an
                        // unauthenticated datagram is logged and skipped.
                        Err(e) if crate::webrtc_session::note_unsupported_certificate_curve("whip", &e) => {
                            ReadOutcome::TransportError(e.to_string())
                        }
                        Err(e) => {
                            tracing::debug!(error = %e, %peer, "whip: datagram rejected, skipping");
                            flush_transmit(&mut media, socket.as_ref()).await;
                            ReadOutcome::Events {
                                wire: Vec::new(),
                                unserialisable: 0,
                            }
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
            // The keyframe requester's next due instant (a repeat or the
            // segment target passing): a timer wake, never a session end.
            () = sleep_until_opt(keyframe_deadline.map(|at| media.now_at(at))) => ReadOutcome::Timer,
        };
        ReadDone {
            media,
            outcome,
            last_fire,
            handshake_done,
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
/// alone. Until the DTLS handshake completes the session also ends at
/// `establish_timeout`, so an offer nobody followed up frees its slot early.
async fn run_session<S: DatagramIo>(
    id: SessionId,
    socket: Arc<S>,
    mut media: MediaTransport,
    control: Arc<SessionControl>,
    keyframes: Arc<KeyframeRequests>,
    transport_at_admit: Duration,
    shared: ReadShared,
    establish_timeout: Duration,
    read_timeout: Duration,
    tx: mpsc::Sender<(SessionId, ReadOutcome)>,
) {
    let mut last_input = clock_instant();
    let mut last_fire = None;
    let mut establish_by = media.stamp_of(last_input).checked_add(establish_timeout);
    loop {
        let idle_deadline = media
            .stamp_of(last_input)
            .checked_add(read_timeout)
            .unwrap_or(stage::Instant::ZERO);
        let idle_deadline = establish_by.map_or(idle_deadline, |by| by.min(idle_deadline));
        let keyframe_deadline = keyframes
            .next_deadline()
            .map(|driver| driver.saturating_add(transport_at_admit));
        let done = read_one(
            Arc::clone(&socket),
            media,
            idle_deadline,
            last_fire,
            Arc::clone(&control),
            keyframe_deadline,
            shared.clone(),
        )
        .await;
        media = done.media;
        last_fire = done.last_fire;
        if done.handshake_done {
            establish_by = None;
        }
        if establish_by.is_none() {
            let driver_now = clock_at(&media).saturating_sub(transport_at_admit);
            keyframes.on_timer(driver_now);
        }
        let outcome = done.outcome;
        match &outcome {
            ReadOutcome::Timer | ReadOutcome::Control => {
                send_keyframe_requests(&mut media, socket.as_ref(), &keyframes).await;
                continue;
            }
            ReadOutcome::Events { wire, .. } if !wire.is_empty() => last_input = clock_instant(),
            ReadOutcome::Events { unserialisable, .. } if *unserialisable == 0 => continue,
            ReadOutcome::Events { .. } => {}
            _ => {}
        }
        let terminal = !matches!(outcome, ReadOutcome::Events { .. });
        if tx.send((id, outcome)).await.is_err() || terminal {
            return;
        }
        send_keyframe_requests(&mut media, socket.as_ref(), &keyframes).await;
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
                keyframe_policy: KeyframePolicy {
                    minimum_spacing: route.keyframe_request_min_spacing,
                    segment_target: route.segment_target,
                },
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
                    ReadOutcome::Events { wire, unserialisable } => {
                        for packet in &wire {
                            admitted.feed(id, packet.as_slice(), now);
                        }
                        if unserialisable > 0 {
                            if let Some((driver, _)) = admitted.session_parts(id) {
                                driver.session_mut().note_unserialisable(unserialisable);
                            }
                            admitted.feed(id, &[], now);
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
                    ReadOutcome::Closed => {
                        tracing::info!("whip: session ended by the publisher (DTLS close_notify)");
                        admitted.finish(id);
                        advance(&mut admitted, id, route_handle).await;
                    }
                    ReadOutcome::TimedOut => {
                        tracing::warn!("whip: session idle past its establish or read timeout");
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
            let keyframes = session.keyframe_requests();
            (socket, control, media, keyframes)
        }) {
            Ok(ids) => ids,
            Err(e) => return e,
        };
        for (id, (socket, control, media, keyframes)) in admitted_now {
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
            let admitted_at = clock();
            let transport_at_admit = media.stamp_of(admitted_at);
            admitted.register(id, admitted_at);
            reader_handles.insert(
                id,
                readers.spawn(run_session(
                    id,
                    socket,
                    media,
                    control,
                    keyframes,
                    transport_at_admit.saturating_duration_since(stage::Instant::ZERO),
                    ReadShared::of(&infra),
                    route.signalling.establish_timeout,
                    read_timeout,
                    outcomes_tx.clone(),
                )),
            );
        }
    }
}
