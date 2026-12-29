//! Push output driver (issue #744) — relay/restream ingested media to a
//! **downstream** server (an SRT Listener, RTMP publish, or RTSP
//! ANNOUNCE/RECORD) rather than serving it over HTTP.
//!
//! The first push protocol in the workspace, this module introduces the push
//! driver infrastructure the RTMP and RTSP transports also build on
//! (`PushTransport` now has three implementors: SRT, RTMP, RTSP):
//!
//! - [`PushTransport`] — the async trait a concrete push protocol implements
//!   (`connect`, `send`, `write_message`, optional `setup`, `close`) — the
//!   byte/socket layer.
//! - [`egress::PushTransportEgress`] — [`media_plane::PushEgress`] over a
//!   [`PushTransport`] (issue #942): negotiates which tracks the wire
//!   container can carry and muxes drained samples into wire messages,
//!   sans-IO — see that module's own doc for why this is a composed layer,
//!   not a duplicate of `PushTransport`.
//! - [`ReconnectEngine`] — the exponential-backoff reconnect FSM shared by
//!   every push transport.
//! - [`PushMetrics`] — the counters a push task keeps (samples sent/dropped,
//!   bytes sent, reconnects) for observability.
//! - [`drive_push`] — the async main loop: subscribe to a [`Trunk`]'s sample
//!   ring and hand every drained item, connect/setup outcome and flush result
//!   to a [`media_plane::push_session::PushSession`], which owns every
//!   decision; `drive_push` performs the awaits (connect, setup, the bounded
//!   flush, backoff), pushes the queued wire messages out over the real
//!   transport every iteration, and reconnects on failure with
//!   [`ReconnectPolicy`](broadcast_net::backoff::ReconnectPolicy) backoff.
//!
//! This is the *reverse* of the ingest path: instead of demuxing inbound media
//! and publishing samples into a `Trunk`, a push driver subscribes to a
//! `Trunk`'s samples and muxes them outbound. Each transport picks its own
//! wire container through [`PushTransport::media_muxer`]: SRT and RTSP keep a
//! [`TsMuxStage`] and emit whole 188-byte TS packets, RTMP keeps an
//! `RtmpMuxStage` and emits FLV `VIDEODATA`/`AUDIODATA` payloads framed into
//! RTMP messages (issue #934) — every push path frames one sample at a time and
//! never builds a whole batch.
//!
//! The supervisor/origin wiring (spawning a push task per configured route)
//! is live: `crate::origin::spawn_push_outputs` spawns one [`drive_push`]
//! task per `srt_push`/`rtmp_push`/`rtsp_push` output on a route
//! (`src/origin/mod.rs`), and `crate::origin::admin` starts/stops those tasks
//! as routes are added/removed at runtime.

pub(crate) mod cmaf;
pub(crate) mod dashif;
pub(crate) mod egress;
pub(crate) mod pacer;
pub mod rtmp;
pub mod rtsp;
pub mod srt;
pub(crate) mod status;
pub mod udp;

pub use pacer::{PacerSpec, pacer_defaults};
pub use status::PushOutputReport;
pub use udp::{UdpPushError, UdpTransport, UdpTransportConfig};

/// The wall clock as time since the Unix epoch, the NTP timestamp source of
/// the RTP sender reports (RFC 3550 §6.4.1).
pub(crate) fn unix_now() -> std::time::Duration {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
}

/// A connection's initial RTP sequence number (RFC 3550 §5.1 leaves it to
/// the sender; drawn from the OS random source like the SSRC).
pub(crate) fn rtp_initial_seq() -> u16 {
    let space = broadcast_common::modular::Modulus::new::<{ u16::BITS }>();
    u16::try_from(space.reduce(u64::from(crate::secure_random::ssrc()))).unwrap_or(0)
}

/// What a push session's TS muxer holds back while the PCR track is silent:
/// 64 MiB, multimux's own default.
const TS_MUX_HELD_LIMIT_BYTES: u64 = 64 << 20;

/// The largest PCR gap a push session's TS muxer fills with PCR-only packets:
/// 10 s, multimux's own default; a larger gap is marked discontinuous.
const TS_MUX_MAX_PCR_FILL: std::time::Duration = std::time::Duration::from_secs(10);

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use media_plane::push_session::{
    FlushResult, PushDecision, PushErrorClass, PushErrorKind, PushSession, ReconnectCause,
};
use media_plane::trunk::Trunk;
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

use egress::FlushOutcome;
pub use egress::PushTransportEgress;

use crate::config::PushFormat;
use broadcast_core::ids::TrackId;
use broadcast_core::stage;
use broadcast_core::stage::Stage;
use transmux::ir::{Sample, TrackSpec};
use transmux::mux_stage::{InterleaveOrder, InterleaveStage, MuxInput, MuxOutput};
use transmux::{DEFAULT_PSI_INTERVAL, TsMuxStage};

use crate::defaults::{
    PUSH_CLOSE_FLUSH_TIMEOUT, PUSH_FLUSH_TIMEOUT, TRUNK_WAKE_CAP, push_interleave_limits,
};

pub use rtmp::{DroppedTrack, RtmpPushError, RtmpTransport, RtmpTransportConfig};
pub use rtsp::{RtspPushError, RtspTransport, RtspTransportConfig};
pub(crate) use srt::validate_srt_url;
pub use srt::{SrtTransport, SrtTransportConfig};

/// Error from the push egress's framing/write path — distinguishes a muxing
/// failure (not a connection problem: `drive_push` drops the sample without
/// forcing a reconnect) from a transport-level send/protocol failure
/// (`drive_push` reconnects).
///
/// Generic over no transport type — every [`PushTransport::Error`] already
/// requires `std::error::Error + Send + Sync + 'static` (the trait bound),
/// so it boxes into `Transport` uniformly regardless of which transport
/// raised it.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum SendMediaError {
    /// Muxing/framing the sample failed — no connection to blame, so it is
    /// dropped without forcing a reconnect.
    #[error("push mux failed: {0}")]
    Mux(#[from] MuxError),
    /// The transport's own send/protocol call failed.
    #[error("push send failed: {0}")]
    Transport(Box<dyn std::error::Error + Send + Sync>),
}

impl PushErrorKind for SendMediaError {
    fn kind(&self) -> PushErrorClass {
        match self {
            SendMediaError::Mux(_) => PushErrorClass::DropItem,
            SendMediaError::Transport(_) => PushErrorClass::Reconnect,
        }
    }
}

/// How one bounded message write ended ([`PushTransport::write_message_within`]).
#[non_exhaustive]
#[derive(Debug)]
pub enum WriteOutcome<E> {
    /// Every wire write of the message completed.
    Written,
    /// One individual wire write did not complete within its limit.
    TimedOut,
    /// The transport reported a failure.
    Failed(E),
}

/// Why framing a sample failed: the muxer's own error, or a track/codec the
/// transport cannot carry at all.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum MuxError {
    /// The TS muxer refused the sample.
    #[error(transparent)]
    Package(#[from] transmux::Error),
    /// The transport's own write failed.
    #[error(transparent)]
    Transport(Box<dyn std::error::Error + Send + Sync>),
    /// The FLV framing an RTMP push needs refused the batch.
    #[error(transparent)]
    Flv(#[from] transmux::FlvError),
    /// The RTMP framing an RTMP push needs refused the batch.
    #[error(transparent)]
    Rtmp(#[from] transmux::RtmpFlvError),
    /// The transport carries none of the offered codecs.
    #[error("no track is carriable on this transport")]
    NoCarriableTrack,
    /// The transport has no per-connection muxer to frame a sample through.
    #[error("the transport has no per-connection muxer")]
    NoMuxer,
}

/// One per-connection sample muxer, as a transport hands it out.
///
/// Both per-sample muxers the push transports own — a TS push's
/// [`TsMuxStage`] and RTMP's [`transmux::RtmpMuxStage`] — speak
/// [`MuxInput`]/[`MuxOutput`], so this trait is their one object-safe view:
/// [`PushTransport::media_muxer`] returns it and
/// [`egress::PushTransportEgress`] is its one driver (announce the negotiated
/// track set, feed one drained sample at a time, drain what is ready each
/// driving-loop iteration, finish at the end of the stream).
///
/// The state lives and dies with the transport, so a reconnect (a new
/// transport, a new [`PushTransportEgress`]) starts a fresh stream with fresh
/// PSI, continuity counters and chunk-stream state.
pub trait MediaMuxer {
    /// Announce (or update) the track set this connection carries; an
    /// identical set is a no-op.
    ///
    /// # Errors
    /// The muxer's own error when the set cannot be added to its stream.
    fn set_tracks(&mut self, tracks: &[TrackSpec]) -> Result<(), SendMediaError>;

    /// Mux one drained sample, returning every wire message it completed.
    ///
    /// # Errors
    /// The muxer's own error.
    fn encode_sample(
        &mut self,
        track: TrackId,
        sample: &Sample,
    ) -> Result<Vec<bytes::Bytes>, SendMediaError>;

    /// Return every message the muxer can already emit without giving up its
    /// decode-order hold: called once per driving-loop iteration, it never
    /// releases a sample that an earlier sample of another track may still
    /// precede.
    ///
    /// # Errors
    /// The muxer's own error.
    fn drain_ready(&mut self) -> Result<Vec<bytes::Bytes>, SendMediaError>;

    /// The stream ended: release everything the muxer holds, in order, and
    /// return every message that completes.
    ///
    /// # Errors
    /// The muxer's own error.
    fn finish(&mut self) -> Result<Vec<bytes::Bytes>, SendMediaError>;

    /// The source timeline broke before the next sample: frame the transport's
    /// own in-stream marker (a TS `discontinuity_indicator`, an RTMP timestamp
    /// rebase) and return every wire message that completes.
    ///
    /// # Errors
    /// The muxer's own error.
    fn discontinuity(&mut self) -> Result<Vec<bytes::Bytes>, SendMediaError>;
}

/// Count and log every damage report a push's decode-order interleave made
/// since the last call: samples released out of order at its count limit, or
/// a silent track given up on past [`PUSH_INTERLEAVE_MAX_LEAD`](crate::defaults::PUSH_INTERLEAVE_MAX_LEAD).
pub(crate) fn report_interleave_damage(interleave: &mut InterleaveStage) {
    while let Some(damage) = interleave.take_damage() {
        metrics::counter!(crate::prometheus::PUSH_INTERLEAVE_DAMAGE_TOTAL).increment(1);
        tracing::warn!(
            what = damage.what(),
            releases = interleave.degraded_releases(),
            "push interleave reached its limit"
        );
    }
}

/// The per-connection MPEG-2 TS muxer a TS push transport feeds one sample at
/// a time (issue #1024, Phase 4): a decode-order [`InterleaveStage`] in front
/// of one [`TsMuxStage`] carrying continuity counters, the PCR and the PSI
/// schedule across samples, and the track set it last announced.
///
/// A pushed stream's samples arrive in demuxer emission order, where one
/// track runs ahead of another (an audio track arriving before the video it
/// follows in time); the interleave merges them into decode order, which is
/// the order [`TsMuxStage`] requires, so the PCR-only fills it emits follow
/// stream time instead of overshooting a track that arrives late.
pub(crate) struct TsPushMux {
    interleave: InterleaveStage,
    stage: TsMuxStage,
    announced: Vec<TrackSpec>,
}

impl TsPushMux {
    fn new() -> Self {
        Self {
            interleave: InterleaveStage::new(push_interleave_limits(), InterleaveOrder::Arrival),
            stage: TsMuxStage::new(
                Some(DEFAULT_PSI_INTERVAL),
                TS_MUX_HELD_LIMIT_BYTES,
                TS_MUX_MAX_PCR_FILL,
            ),
            announced: Vec::new(),
        }
    }

    fn take_ready(&mut self) -> Vec<bytes::Bytes> {
        let mut out = Vec::new();
        while let Some(item) = self.stage.poll() {
            if let MuxOutput::Bytes(chunk) = item {
                out.push(chunk);
            }
        }
        out
    }

    /// Feed one input through the decode-order interleave into the TS muxer
    /// and collect every whole TS packet the muxer emits.
    fn feed(&mut self, input: MuxInput) -> Result<Vec<bytes::Bytes>, SendMediaError> {
        self.interleave
            .feed(input, stage::Instant::ZERO)
            .map_err(MuxError::Package)?;
        report_interleave_damage(&mut self.interleave);
        while let Some(ordered) = self.interleave.poll() {
            self.stage
                .feed(ordered, stage::Instant::ZERO)
                .map_err(MuxError::Package)?;
        }
        Ok(self.take_ready())
    }

    /// The PID that carries the PCR of the announced track set (ISO/IEC
    /// 13818-1 §2.4.4.9 `PCR_PID`), once a carriable track is announced.
    pub(crate) fn pcr_pid(&self) -> Option<mpeg_ts::pid::Pid> {
        self.stage.pcr_pid()
    }
}

impl MediaMuxer for TsPushMux {
    fn set_tracks(&mut self, tracks: &[TrackSpec]) -> Result<(), SendMediaError> {
        if self.announced == tracks {
            return Ok(());
        }
        for spec in tracks {
            self.feed(MuxInput::Track(Box::new(spec.clone())))?;
        }
        self.announced = tracks.to_vec();
        Ok(())
    }

    /// Feed one sample and collect every whole TS packet the stage emits.
    fn encode_sample(
        &mut self,
        track: TrackId,
        sample: &Sample,
    ) -> Result<Vec<bytes::Bytes>, SendMediaError> {
        self.feed(MuxInput::Sample {
            track,
            sample: sample.clone(),
        })
    }

    /// Close the TS muxer's own packet window (it waits for the next
    /// PCR-carrying sample, so an idle stream would otherwise leave the last
    /// few frames queued) without feeding the interleave a flush: the samples
    /// it holds wait for the track that may still precede them.
    fn drain_ready(&mut self) -> Result<Vec<bytes::Bytes>, SendMediaError> {
        self.stage
            .feed(MuxInput::Flush, stage::Instant::ZERO)
            .map_err(MuxError::Package)?;
        Ok(self.take_ready())
    }

    fn finish(&mut self) -> Result<Vec<bytes::Bytes>, SendMediaError> {
        self.feed(MuxInput::Flush)
    }

    /// Mark the next packet of every carried PID with the adaptation field's
    /// `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.5).
    fn discontinuity(&mut self) -> Result<Vec<bytes::Bytes>, SendMediaError> {
        self.feed(MuxInput::Discontinuity { track: None })
    }
}

/// A concrete push transport: the wire protocol half of a push output.
///
/// Mirrors the ingest side's *socket-as-handle* shape (e.g.
/// [`srt_runtime::io::SrtSocket`]) — [`connect`](Self::connect) dials out to
/// the downstream server, [`media_muxer`](Self::media_muxer) hands out the
/// connection's per-sample muxer, and [`close`](Self::close) tears the
/// connection down.
#[async_trait::async_trait]
pub trait PushTransport: Send + 'static {
    /// The transport's per-connection configuration
    /// (e.g. [`SrtTransportConfig`] for SRT).
    type Config: Send + Sync + Clone;
    /// The transport's connection/send error type.
    type Error: std::error::Error + Send + Sync + 'static;

    /// Dial out to the downstream server at `url`, using `config`.
    async fn connect(url: &str, config: &Self::Config) -> Result<Self, Self::Error>
    where
        Self: Sized;

    /// Push one application payload to the downstream server.
    ///
    /// The low-level "write these bytes" primitive.
    /// **Its contract is "frame `data`
    /// as this transport's own idea of one payload"**, not "write these
    /// bytes verbatim" — for SRT/RTSP that's the same thing (there is no
    /// separate framing step), but RTMP's override always wraps `data` in a
    /// *new* `send_video` chunk-stream message (issue #934: distinct typed
    /// messages per elementary stream), so it must never be called with
    /// bytes the connection muxer already framed — see
    /// [`write_message`](Self::write_message) for that case.
    async fn send(&mut self, data: &[u8]) -> Result<(), Self::Error>;

    /// Write one already wire-ready message **verbatim** — no framing, no
    /// encoding, just bytes to the socket (issue #942). This is what
    /// [`egress::PushTransportEgress::flush_transmit`] calls to actually
    /// transmit what [`media_muxer`](Self::media_muxer) produced, and it is
    /// deliberately a *different* method from [`send`](Self::send): for
    /// SRT/RTSP the default forwarding to `send` is correct (their `send` is
    /// already a raw write, no framing side effect), but RTMP's `send` is
    /// not — its whole job is to wrap `data` in a fresh chunk-stream
    /// message, which would double-frame a message the muxer already
    /// produced (RTMP overrides this instead).
    async fn write_message(&mut self, message: &[u8]) -> Result<(), Self::Error> {
        self.send(message).await
    }

    /// [`write_message`](Self::write_message) with each individual wire write
    /// (one datagram, one RTP packet, one protocol write) bounded by `limit`:
    /// a stalled peer times out after `limit`, while a wait the transport's
    /// own schedule asks for (PCR pacing) is never counted against it, and
    /// never cut by `limit`. A message interrupted part-way through resumes
    /// from its first unsent write on the next call. The default bounds the
    /// whole `write_message` call.
    async fn write_message_within(
        &mut self,
        message: &[u8],
        limit: Duration,
    ) -> WriteOutcome<Self::Error> {
        match tokio::time::timeout(limit, self.write_message(message)).await {
            Ok(Ok(())) => WriteOutcome::Written,
            Ok(Err(error)) => WriteOutcome::Failed(error),
            Err(_) => WriteOutcome::TimedOut,
        }
    }

    /// Serve the connection while nothing is being written: answer what the
    /// peer sends that needs an answer, and notice a failure the peer reports
    /// or a close. Resolves only with the error that ended the connection;
    /// never resolves while it is healthy. Cancel-safe: the driver drops it at
    /// every wake-up. Default: a transport that never reads has nothing to
    /// serve and never resolves.
    async fn service(&mut self) -> Self::Error {
        std::future::pending().await
    }

    /// Whether a message write cut off part-way (its future dropped by a
    /// cancel or a timeout) can be resumed: the next write of the same message
    /// continues from its first unsent wire write, so the peer never sees a
    /// partial unit. Default `false`: the peer's view of the stream may end
    /// mid-message, and nothing may be written after it.
    fn resumes_interrupted_writes(&self) -> bool {
        false
    }

    /// Whether a closing command written after a message write was cut off
    /// mid-message would corrupt the stream the peer sees: `true` for
    /// byte-stream transports (RTMP, RTSP interleaved over TCP), where the
    /// peer parses every byte as one continuous stream and a command after a
    /// partial message would be misframed; `false` for message transports
    /// (SRT, UDP/RTP), whose graceful close is its own stream message (SRT
    /// shutdown, a datagram) that still runs after a cut-off tail, bounded by
    /// what is left of the close deadline. Default `false`.
    fn cut_off_cancels_closing_command(&self) -> bool {
        false
    }

    /// Optional session setup before the first `send` — e.g.
    /// RTMP's `connect`/`createStream`/`publish` (issue #934: also where the
    /// AVC/AAC sequence headers + `onMetaData` are sent, once), or RTSP's
    /// `ANNOUNCE`/`RECORD`.
    async fn setup(&mut self, _tracks: &[TrackSpec]) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Whether this transport's wire container can carry `config` at all
    /// (issue #942: the structured vocabulary [`PushTransportEgress`]'s
    /// `negotiate`/`renegotiate` need to refuse a track truthfully,
    /// replacing the ad-hoc warn-once-then-silently-drop logic
    /// `push::rtmp::RtmpTransport` used to carry on its own). Default
    /// `true`: MPEG-2 TS carries essentially any `transmux::CodecConfig`
    /// SRT/RTSP push hand it, opaque PES included — RTMP is the one transport
    /// whose wire container (FLV) has a real, narrow codec set and overrides
    /// this.
    fn supports_codec(&self, _config: &transmux::CodecConfig) -> bool {
        true
    }

    /// The per-connection muxer this transport frames with: a `TsPushMux` for
    /// the TS pushes (SRT, RTSP), `Some` once `setup` created it for RTMP.
    /// `None` means the connection has no muxer yet (`setup` has not run), so
    /// there is nothing to frame a sample through.
    ///
    /// [`egress::PushTransportEgress`] is the one driver: it announces the
    /// negotiated track set, feeds one drained sample at a time and drains what
    /// is ready each iteration, so no push path builds a whole batch.
    fn media_muxer(&mut self) -> Option<&mut dyn MediaMuxer> {
        None
    }

    /// Tear this transport down (free the handle/abort its driver task).
    fn close(&mut self);

    /// Drain and tear down. Transports that can acknowledge a tail override this; the default
    /// uses the synchronous close.
    async fn close_gracefully(&mut self) -> Result<(), Self::Error> {
        self.close();
        Ok(())
    }

    /// [`close_gracefully`](Self::close_gracefully) bounded by `limit`: the
    /// share that is left of the close's one deadline (`PUSH_CLOSE_FLUSH_TIMEOUT`
    /// from the start of the close) after the held tail was written. A
    /// transport whose graceful close sends something to the peer (RTMP's
    /// closing commands) must finish inside `limit`; past it the connection
    /// is closed the synchronous way. The default races `close_gracefully`
    /// against `limit` and closes synchronously when it elapses.
    async fn close_gracefully_within(&mut self, limit: Duration) -> Result<(), Self::Error> {
        match tokio::time::timeout(limit, self.close_gracefully()).await {
            Ok(result) => result,
            Err(_) => {
                self.close();
                Ok(())
            }
        }
    }
}

/// The reconnect state machine shared by every push transport, over
/// `broadcast_common`'s one
/// [`ConnectionState`](broadcast_net::backoff::ConnectionState) (issue #4243): the attempt
/// budget and the caller's healthy span are this engine's, the counting and
/// the healthy-reset rule are the shared type's.
///
/// - [`Ready`](Self::Ready) — connected (or never connected), push normally.
/// - [`Backoff`](Self::Backoff) — disconnected; waiting until `resume_at`
///   before dialing out again.
/// - [`Failed`](Self::Failed) — gave up permanently after exceeding
///   [`ReconnectPolicy::limit`](broadcast_net::backoff::ReconnectPolicy::limit).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReconnectState {
    /// Connected (or never had a connection to tear down yet).
    Ready,
    /// Disconnected; do not dial again until `resume_at`.
    Backoff {
        /// Absolute instant at which the next reconnect attempt is allowed,
        /// in the caller's monotonic clock.
        resume_at: Instant,
    },
    /// Gave up permanently (exceeded `max_attempts`).
    Failed,
}

/// The reconnect engine: [`ReconnectState`] + the attempt budget + the
/// workspace's one reconnect state
/// ([`ConnectionState`](broadcast_net::backoff::ConnectionState)) on the
/// policy's own step table (`broadcast_net::backoff::RetrySchedule`,
/// issue #2471 — the same state the origin supervisor and the client adapters
/// use).
#[derive(Debug, Clone)]
pub struct ReconnectEngine {
    state: ReconnectState,
    connection: broadcast_net::backoff::ConnectionState,
    /// The [`Instant`] the connection state's clock is measured from.
    epoch: Instant,
    policy: broadcast_net::backoff::ReconnectPolicy,
    /// A zero policy waits nothing at all, not one millisecond: a push that
    /// has asked for no backoff should not pay a timer wait on every retry.
    backoff_disabled: bool,
}

impl ReconnectEngine {
    /// Start in [`ReconnectState::Ready`] (nothing to reconnect to yet) and
    /// restart the series after a connection that stayed up for
    /// [`crate::config::DEFAULT_HEALTHY_CONNECTION`].
    ///
    /// A policy whose schedule the shared
    /// [`RetrySchedule`](broadcast_net::backoff::RetrySchedule) rejects (a cap
    /// past its ceiling) falls back to a zero schedule — never on a validated
    /// config, so this stays infallible rather than panicking or returning an
    /// error the push loop has nowhere to route.
    pub fn new(policy: broadcast_net::backoff::ReconnectPolicy) -> Self {
        let schedule = policy
            .backoff
            .schedule(crate::source::seed_entropy())
            .unwrap_or_else(|_| {
                broadcast_net::backoff::RetrySchedule::no_delay(crate::source::seed_entropy())
            });
        let backoff_disabled =
            policy.backoff.steps.iter().all(|d| d.is_zero()) && policy.backoff.cap.is_zero();
        Self {
            state: ReconnectState::Ready,
            connection: broadcast_net::backoff::ConnectionState::new(
                schedule,
                crate::config::DEFAULT_HEALTHY_CONNECTION,
            ),
            epoch: Instant::now(),
            policy,
            backoff_disabled,
        }
    }

    /// Whether a dial-out should happen now.
    pub fn should_connect(&self) -> bool {
        match self.state {
            ReconnectState::Ready => true,
            ReconnectState::Failed => false,
            ReconnectState::Backoff { resume_at } => Instant::now() >= resume_at,
        }
    }

    /// A connection was established. The attempt counter is not reset here:
    /// it restarts only once the connection has stayed up for the engine's
    /// healthy span (see [`Self::on_disconnect`]).
    pub fn on_connect(&mut self) {
        self.on_connect_at(Instant::now());
    }

    fn on_connect_at(&mut self, now: Instant) {
        let since = now.saturating_duration_since(self.epoch);
        self.connection.connected(stage::Instant::from_micros(
            u64::try_from(since.as_micros()).unwrap_or(u64::MAX),
        ));
        self.state = ReconnectState::Ready;
    }

    /// The connection dropped (or a dial-out failed) — enter backoff,
    /// increment the attempt counter, and go permanently [`Failed`](ReconnectState::Failed) once
    /// `max_attempts` is exceeded.
    ///
    /// Backoff follows the policy's schedule (its step table, then the cap)
    /// and jittered.
    ///
    /// A connection that had stayed up for the engine's healthy span first
    /// restarts the series from its floor.
    pub fn on_disconnect(&mut self) {
        self.on_disconnect_at(Instant::now());
    }

    fn on_disconnect_at(&mut self, now: Instant) {
        let since = now.saturating_duration_since(self.epoch);
        let retry = self.connection.disconnected(stage::Instant::from_micros(
            u64::try_from(since.as_micros()).unwrap_or(u64::MAX),
        ));
        let wait = if self.backoff_disabled {
            Duration::ZERO
        } else {
            retry.delay
        };
        if self.policy.exhausted(retry.attempt) {
            self.state = ReconnectState::Failed;
            return;
        }
        self.state = ReconnectState::Backoff {
            resume_at: now + wait,
        };
    }

    /// Whether the engine has given up permanently.
    pub fn is_failed(&self) -> bool {
        self.state == ReconnectState::Failed
    }

    /// Time until the next dial-out, or [`Duration::ZERO`] if a dial-out
    /// should happen immediately / the engine is ready.
    pub fn time_until_retry(&self) -> Duration {
        match self.state {
            ReconnectState::Ready | ReconnectState::Failed => Duration::ZERO,
            ReconnectState::Backoff { resume_at } => {
                resume_at.saturating_duration_since(Instant::now())
            }
        }
    }

    /// The current engine state.
    pub fn state(&self) -> &ReconnectState {
        &self.state
    }

    /// How many consecutive failures the current series has counted.
    pub fn attempts(&self) -> u32 {
        self.connection.attempts()
    }
}

/// What an HTTP push whose receiver refused its credentials does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefusalStep {
    /// Keep going without requests for this long.
    Wait(Duration),
    /// The wait is over: start the session again.
    Resume,
    /// The reconnect policy's attempts are used up.
    GiveUp,
}

/// The reconnect policy of an HTTP push (`dashif_push`, `dashif_cmaf_push`)
/// whose session stopped on a 401 or 403: the same [`ReconnectEngine`] the
/// RTSP, RTMP and SRT pushes back off with.
#[derive(Debug)]
pub(crate) struct RefusalBackoff {
    engine: ReconnectEngine,
    waiting: bool,
}

impl RefusalBackoff {
    pub(crate) fn new(policy: broadcast_net::backoff::ReconnectPolicy) -> Self {
        Self {
            engine: ReconnectEngine::new(policy),
            waiting: false,
        }
    }

    /// Called on every turn of the push loop while its session is stopped.
    pub(crate) fn on_stopped(&mut self) -> RefusalStep {
        if !self.waiting {
            self.waiting = true;
            self.engine.on_disconnect();
            if self.engine.is_failed() {
                return RefusalStep::GiveUp;
            }
        }
        if self.engine.should_connect() {
            self.waiting = false;
            self.engine.on_connect();
            RefusalStep::Resume
        } else {
            RefusalStep::Wait(self.engine.time_until_retry())
        }
    }

    /// How many consecutive refusals the current series has counted.
    pub(crate) fn attempts(&self) -> u32 {
        self.engine.attempts()
    }
}

/// The counters a push task keeps, for observability/health.
#[derive(Debug, Default)]
pub struct PushMetrics {
    samples_sent: AtomicU64,
    samples_dropped: AtomicU64,
    bytes_sent: AtomicU64,
    reconnect_count: AtomicU32,
}

impl PushMetrics {
    /// Total samples successfully pushed downstream.
    pub fn samples_sent(&self) -> u64 {
        self.samples_sent.load(Ordering::Relaxed)
    }
    /// Total samples dropped while disconnected / backed off.
    pub fn samples_dropped(&self) -> u64 {
        self.samples_dropped.load(Ordering::Relaxed)
    }
    /// Total payload bytes successfully pushed downstream.
    pub fn bytes_sent(&self) -> u64 {
        self.bytes_sent.load(Ordering::Relaxed)
    }
    /// Total successful reconnects.
    pub fn reconnect_count(&self) -> u32 {
        self.reconnect_count.load(Ordering::Relaxed)
    }
}

/// Logs the "some tracks excluded" fact a `negotiate`/`renegotiate`
/// `NegotiationOutcome::Accepted` carries whenever its `TrackSelection`
/// names fewer tracks than were proposed — the structured replacement for
/// `push::rtmp::RtmpTransport`'s old `warned_refused_tracks` flag (issue
/// #942): the selection itself is the "which tracks, and how many were
/// excluded" fact, so there is nothing left to track privately inside the
/// transport.
fn log_partial_selection(url: &str, carried: usize, proposed: usize) {
    if carried < proposed {
        tracing::warn!(
            url = %url,
            carried,
            proposed,
            "push output cannot carry every track in this program; excluded tracks are \
             dropped from this push"
        );
    }
}

/// Close a live egress gracefully: release everything its muxer still holds
/// ([`PushTransportEgress::finish`]), write it within [`PUSH_CLOSE_FLUSH_TIMEOUT`],
/// then close the transport. A reconnect or failure retires its egress
/// without this, because that transport is dead: the samples its muxer held
/// are discarded with it. So is the tail of an egress whose last write was cut
/// off mid-message ([`PushTransportEgress::write_cut_off`]): a tail written
/// after a partial message would reach the peer as a corrupt stream, so the
/// transport is closed without it. The closing command is dropped the same
/// way only for a byte-stream transport
/// ([`PushTransport::cut_off_cancels_closing_command`]); a message transport
/// still sends its graceful close, within what is left of the one deadline.
///
/// A paced transport (UDP/RTP) keeps pacing the tail on its PCR schedule:
/// [`PUSH_CLOSE_FLUSH_TIMEOUT`] bounds the whole tail write, its pacing waits
/// included (unlike a driving-loop flush, where only each wire write is
/// bounded), so a tail longer than the bound is cut there and the close still
/// ends inside the egress rebind grace. The decode-order interleave can hold
/// more than its lead of media: a track that keeps sending is waited for
/// however far behind it runs, and only the interleave's sample and byte
/// limits bound that hold, so a tail can be longer than the bound and is cut
/// at it, on a whole datagram.
///
/// `url` is the destination, whose secrets are kept out of what is logged.
pub(crate) async fn finish_and_close<T: PushTransport>(
    egress: &mut PushTransportEgress<T>,
    url: &str,
) {
    let deadline = tokio::time::Instant::now() + PUSH_CLOSE_FLUSH_TIMEOUT;
    if egress.write_cut_off() {
        tracing::warn!("push close drops the held tail: the last write was cut off mid-message");
    } else {
        write_held_tail(egress, deadline, url).await;
        if egress.write_cut_off() {
            tracing::warn!("push close cut the held tail at the deadline mid-message");
        }
    }
    if egress.write_cut_off() && egress.transport_mut().cut_off_cancels_closing_command() {
        tracing::warn!(
            "push close drops the closing command: the last write was cut off mid-message"
        );
        egress.transport_mut().close();
        return;
    }
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    if let Err(error) = egress
        .transport_mut()
        .close_gracefully_within(remaining)
        .await
    {
        let error =
            crate::redact::scrub_destination_secrets(&crate::error::with_causes(&error), url);
        tracing::warn!(error, "push close failed");
    }
}

async fn write_held_tail<T: PushTransport>(
    egress: &mut PushTransportEgress<T>,
    deadline: tokio::time::Instant,
    url: &str,
) {
    let scrub = |error: &dyn std::error::Error| {
        crate::redact::scrub_destination_secrets(&crate::error::with_causes(error), url)
    };
    match egress.finish() {
        Ok(()) => match tokio::time::timeout_at(deadline, egress.flush_transmit()).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(error = %scrub(&error), "push close could not write the held tail");
            }
            Err(_) => tracing::warn!(
                timeout = ?PUSH_CLOSE_FLUSH_TIMEOUT,
                "push close timed out writing the held tail"
            ),
        },
        Err(error) => tracing::error!(error = %scrub(&error), "push mux finish failed; closing"),
    }
}

async fn close_connected<T: PushTransport>(
    session: &mut PushSession<PushTransportEgress<T>>,
    url: &str,
) {
    if let Some(egress) = session.egress_mut() {
        finish_and_close(egress, url).await;
    }
}

async fn retire_egress<T: PushTransport>(
    mut egress: PushTransportEgress<T>,
    written: &mut u64,
    graceful_to: Option<&str>,
) {
    if let Some(url) = graceful_to {
        finish_and_close(&mut egress, url).await;
    } else {
        egress.transport_mut().close();
    }
    *written = written.saturating_add(egress.bytes_sent());
}

fn flush_result(outcome: &FlushOutcome) -> FlushResult {
    match outcome {
        FlushOutcome::Flushed => FlushResult::Flushed,
        FlushOutcome::Cancelled => FlushResult::Cancelled,
        FlushOutcome::TimedOut => FlushResult::TimedOut,
        FlushOutcome::Failed(_) | FlushOutcome::MuxFailed(_) => FlushResult::Failed,
    }
}

/// What one push run has told its [`status::PushOutputStatus`] so far.
struct Reporting {
    status: Option<Arc<status::PushOutputStatus>>,
    seen: Seen,
}

#[derive(Clone, Copy, Default)]
struct Seen {
    sent: u64,
    dropped: u64,
    bytes: u64,
    reconnects: u64,
}

impl Reporting {
    fn new(status: Option<Arc<status::PushOutputStatus>>) -> Self {
        Self {
            status,
            seen: Seen::default(),
        }
    }

    fn state(&self, state: status::PushState) {
        if let Some(status) = &self.status {
            status.set_state(state);
        }
    }

    fn failed(&self, state: status::PushState, error: &str) {
        if let Some(status) = &self.status {
            status.set_error(error.to_owned());
            status.set_state(state);
        }
    }

    fn observe<T: PushTransport>(
        &mut self,
        session: &mut PushSession<PushTransportEgress<T>>,
        written: u64,
    ) {
        let Some(status) = &self.status else {
            return;
        };
        let counters = session.counters();
        let connected = session.egress_mut().map_or(0, |egress| egress.bytes_sent());
        let now = Seen {
            sent: counters.samples_sent,
            dropped: counters.samples_dropped,
            bytes: written.saturating_add(connected),
            reconnects: u64::from(counters.connects.saturating_sub(1)),
        };
        status.add_units_sent(now.sent.saturating_sub(self.seen.sent));
        status.add_units_dropped(now.dropped.saturating_sub(self.seen.dropped));
        status.add_bytes_sent(now.bytes.saturating_sub(self.seen.bytes));
        status.add_reconnects(now.reconnects.saturating_sub(self.seen.reconnects));
        self.seen = Seen {
            sent: self.seen.sent.max(now.sent),
            dropped: self.seen.dropped.max(now.dropped),
            bytes: self.seen.bytes.max(now.bytes),
            reconnects: self.seen.reconnects.max(now.reconnects),
        };
    }
}

fn publish_metrics<T: PushTransport>(
    metrics: PushMetrics,
    session: &mut PushSession<PushTransportEgress<T>>,
    written: u64,
    reporting: &mut Reporting,
) -> PushMetrics {
    reporting.observe(session, written);
    let counters = session.counters();
    metrics
        .samples_sent
        .store(counters.samples_sent, Ordering::Relaxed);
    metrics
        .samples_dropped
        .store(counters.samples_dropped, Ordering::Relaxed);
    metrics
        .reconnect_count
        .store(counters.connects, Ordering::Relaxed);
    let connected = session.egress_mut().map_or(0, |egress| egress.bytes_sent());
    metrics
        .bytes_sent
        .store(written.saturating_add(connected), Ordering::Relaxed);
    metrics
}

/// The main push loop: subscribe to `trunk`'s sample ring and push its
/// samples to the downstream server over `T`, reconnecting on failure per
/// `reconnect` (issue #744).
///
/// Issue #942: routes every sample through a [`PushTransportEgress<T>`]
/// (`media_plane::PushEgress` over `T`) rather than muxing/sending directly.
/// Every decision is the [`PushSession`]'s (`media_plane::push_session`): this
/// loop only performs the awaits it cannot — connect, setup, the bounded
/// flush, backoff — and logs/redacts/measures what the decisions report.
///
/// Returns the [`PushMetrics`] accumulated for the lifetime of this task.
/// Cancellation is cooperative via `cancel` — the loop checks it between
/// drain steps (never mid-`send`).
///
/// Drives one push task from a trunk to its destination until cancellation, returning its accumulated metrics.
pub async fn drive_push<T: PushTransport>(
    trunk: Arc<Trunk>,
    url: String,
    config: T::Config,
    _format: PushFormat,
    reconnect: broadcast_net::backoff::ReconnectPolicy,
    cancel: CancellationToken,
) -> PushMetrics {
    let _ = _format;
    drive_push_counted::<T>(trunk, url, config, reconnect, cancel, None, None).await
}

/// [`drive_push`] that also keeps `status` up to date while it runs.
pub(crate) async fn drive_push_reporting<T: PushTransport>(
    trunk: Arc<Trunk>,
    url: String,
    config: T::Config,
    reconnect: broadcast_net::backoff::ReconnectPolicy,
    cancel: CancellationToken,
    status: Arc<status::PushOutputStatus>,
) -> PushMetrics {
    drive_push_counted::<T>(trunk, url, config, reconnect, cancel, None, Some(status)).await
}

/// A push driver's loop-iteration counter. Production passes `None`; the
/// backoff test hands its own driver a `Some`, so the turns it reads are
/// that driver's alone and another test's driver cannot move them.
type TurnCounter = Option<Arc<AtomicU64>>;

async fn drive_push_counted<T: PushTransport>(
    trunk: Arc<Trunk>,
    url: String,
    config: T::Config,
    reconnect: broadcast_net::backoff::ReconnectPolicy,
    cancel: CancellationToken,
    turns: TurnCounter,
    status: Option<Arc<status::PushOutputStatus>>,
) -> PushMetrics {
    // The destination as it may appear in a log line: a push URL carries
    // credentials in its userinfo and a stream key in its path/query, none of
    // which may reach the logs (audit T14, #1142).
    let log_url = crate::redact::redact_destination(&url);
    // Transport errors may echo what they were asked to dial; scrub every
    // secret derived from the URL out of their text before logging.
    let scrub = |err: &dyn std::error::Error| {
        crate::redact::scrub_destination_secrets(&crate::error::with_causes(err), &url)
    };
    let metrics = PushMetrics::default();
    let mut reporting = Reporting::new(status);
    let mut session: PushSession<PushTransportEgress<T>> = PushSession::new();
    let mut engine = ReconnectEngine::new(reconnect);
    let mut cursor = trunk.subscribe();
    // Bytes egresses the session has handed back wrote before they were
    // closed; the connected egress's own count is added on top.
    let mut written_bytes = 0u64;
    // `Trunk` samples are already `transmux::Sample`s; the track set we mux
    // against comes straight from the trunk.

    loop {
        if let Some(turns) = &turns {
            turns.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        if cancel.is_cancelled() {
            close_connected(&mut session, &url).await;
            return publish_metrics(metrics, &mut session, written_bytes, &mut reporting);
        }

        // Wait for samples, or a bounded wake-up, before draining — the
        // 250 ms cap keeps cancellation / track-set changes noticed. Both
        // arms are real `.await`s so this never parks the runtime worker, and
        // the whole wait is raced against `cancel` so a shutdown returns
        // promptly rather than after the next tick (defect 5).
        let mut serviced: Option<FlushOutcome> = None;
        tokio::select! {
            () = cancel.cancelled() => {
                close_connected(&mut session, &url).await;
                return publish_metrics(metrics, &mut session, written_bytes, &mut reporting);
            }
            error = async {
                match session.egress_mut() {
                    Some(egress) => egress.transport_mut().service().await,
                    None => std::future::pending().await,
                }
            } => {
                tracing::warn!(url = %log_url, error = %scrub(&error), "push connection ended by the server; reconnecting");
                serviced = Some(FlushOutcome::Failed(MuxError::Transport(Box::new(error))));
            }
            () = async {
                match trunk.listen() {
                    Some(listener) => {
                        let _ = tokio::time::timeout(TRUNK_WAKE_CAP, listener).await;
                    }
                    // No free waiter slot: park until one frees — never a
                    // fixed 50 ms sleep-poll (B10b). Still capped at the same
                    // 250 ms as the `Some` arm so a slot that frees between
                    // `listen()` returning `None` and `waiter_slot_freed()`
                    // registering (or a lost wake for any reason) cannot stall
                    // the push — and its queued flush/renegotiate — forever on
                    // an idle source.
                    None => {
                        if let Some(freed) = trunk.waiter_slot_freed() {
                            let _ = tokio::time::timeout(TRUNK_WAKE_CAP, freed).await;
                        }
                    }
                }
            } => {}
        }

        while let Some(item) = cursor.poll() {
            match session.on_item(&item) {
                PushDecision::Continue => {}
                PushDecision::Renegotiated { carried, proposed } => {
                    log_partial_selection(&log_url, carried, proposed);
                }
                PushDecision::RenegotiateRefused { reason } => {
                    tracing::warn!(
                        url = %log_url,
                        reason,
                        "push renegotiate refused; continuing on the previous track \
                         selection"
                    );
                }
                PushDecision::MuxDropped(error) => {
                    tracing::error!(error = %scrub(&error), "push mux failed; dropping sample");
                }
                PushDecision::Reconnect { egress, cause } => {
                    match &cause {
                        ReconnectCause::Send(err) => {
                            tracing::warn!(url = %log_url, error = %scrub(err), "push send failed; reconnecting");
                            reporting.failed(status::PushState::BackingOff, &scrub(err));
                        }
                        ReconnectCause::Renegotiate(err) => {
                            tracing::warn!(url = %log_url, error = %scrub(err), "push renegotiate failed; closing");
                            reporting.failed(status::PushState::Refused, &scrub(err));
                        }
                        _ => reporting.state(status::PushState::BackingOff),
                    }
                    retire_egress(egress, &mut written_bytes, None).await;
                    engine.on_disconnect();
                }
                _ => {}
            }
        }

        if engine.is_failed() {
            // Drained the cursor above; give up permanently.
            reporting.state(status::PushState::GivenUp);
            if let PushDecision::Stop { egress } = session.on_give_up()
                && let Some(egress) = egress
            {
                retire_egress(egress, &mut written_bytes, None).await;
            }
            return publish_metrics(metrics, &mut session, written_bytes, &mut reporting);
        }

        // Connect / reconnect when due and not already connected.
        if engine.should_connect()
            && !session.is_connected()
            && session.pending_setup_mut().is_none()
        {
            let connect_result = tokio::select! {
                () = cancel.cancelled() => {
                    // Cancelled mid-connect (defect 5): do not wait out a
                    // transport connect that may block for its own timeout.
                    close_connected(&mut session, &url).await;
                    return publish_metrics(metrics, &mut session, written_bytes, &mut reporting);
                }
                result = T::connect(&url, &config) => result,
            };
            match connect_result {
                Ok(conn) => {
                    let (generation, tracks_now) = trunk.tracks_with_generation();
                    match session.on_connected(
                        PushTransportEgress::new(conn),
                        generation,
                        &tracks_now,
                    ) {
                        PushDecision::NeedsSetup => {
                            let setup = match session.pending_setup_mut() {
                                Some(pending) => {
                                    let selected = pending.selected_tracks().to_vec();
                                    Some(pending.transport_mut().setup(&selected).await)
                                }
                                None => None,
                            };
                            match setup {
                                Some(Ok(())) => {
                                    if let PushDecision::Connected { carried, proposed } =
                                        session.on_setup(true)
                                    {
                                        log_partial_selection(&log_url, carried, proposed);
                                        reporting.state(status::PushState::Live);
                                        engine.on_connect();
                                    }
                                }
                                Some(Err(err)) => {
                                    tracing::warn!(url = %log_url, error = %scrub(&err), "push setup failed; closing");
                                    reporting.failed(status::PushState::Refused, &scrub(&err));
                                    if let PushDecision::Reconnect { egress, .. } =
                                        session.on_setup(false)
                                    {
                                        retire_egress(egress, &mut written_bytes, None).await;
                                        engine.on_disconnect();
                                    }
                                }
                                None => {}
                            }
                        }
                        PushDecision::Backoff { egress, cause } => {
                            reporting.state(status::PushState::Refused);
                            if let Some(err) = cause {
                                tracing::warn!(url = %log_url, error = %scrub(&err), "push negotiate failed; backing off");
                                reporting.failed(status::PushState::Refused, &scrub(&err));
                            }
                            retire_egress(egress, &mut written_bytes, None).await;
                            engine.on_disconnect();
                        }
                        PushDecision::Redundant { egress } => {
                            retire_egress(egress, &mut written_bytes, None).await;
                        }
                        _ => {}
                    }
                }
                Err(e) => {
                    tracing::warn!(url = %log_url, error = %scrub(&e), "push connect failed; backing off");
                    reporting.failed(status::PushState::BackingOff, &scrub(&e));
                    engine.on_disconnect();
                }
            }
        }

        reporting.observe(&mut session, written_bytes);

        // Flush whatever `send` queued this iteration (the async half —
        // see `PushTransportEgress::flush_transmit`'s own doc); otherwise
        // sleep out the backoff (cancellation-aware).
        if let Some(egress) = session.egress_mut() {
            let ended = serviced.is_some();
            let outcome = match serviced.take() {
                Some(outcome) => outcome,
                None => {
                    egress
                        .flush_transmit_bounded(&cancel, PUSH_FLUSH_TIMEOUT)
                        .await
                }
            };
            match &outcome {
                FlushOutcome::Failed(_) if ended => {}
                FlushOutcome::Failed(err) => {
                    tracing::warn!(url = %log_url, error = %scrub(err), "push send failed while flushing; reconnecting");
                }
                FlushOutcome::TimedOut => {
                    tracing::warn!(url = %log_url, timeout = ?PUSH_FLUSH_TIMEOUT, "push send stalled; reconnecting");
                }
                FlushOutcome::MuxFailed(error) => {
                    tracing::error!(url = %log_url, error = %scrub(error), "push mux flush failed; reconnecting");
                }
                _ => {}
            }
            match &outcome {
                FlushOutcome::Failed(err) => {
                    reporting.failed(status::PushState::BackingOff, &scrub(err));
                }
                FlushOutcome::TimedOut => {
                    reporting.failed(status::PushState::BackingOff, "push send stalled");
                }
                FlushOutcome::MuxFailed(err) => {
                    reporting.failed(status::PushState::BackingOff, &scrub(err));
                }
                _ => {}
            }
            match session.on_flush(flush_result(&outcome)) {
                PushDecision::Reconnect { egress, .. } => {
                    retire_egress(egress, &mut written_bytes, None).await;
                    engine.on_disconnect();
                }
                PushDecision::Stop { egress } => {
                    if let Some(egress) = egress {
                        retire_egress(egress, &mut written_bytes, Some(&url)).await;
                    }
                    return publish_metrics(metrics, &mut session, written_bytes, &mut reporting);
                }
                _ => {}
            }
            reporting.observe(&mut session, written_bytes);
        } else {
            let wait = engine.time_until_retry();
            if !wait.is_zero() {
                // Cancel-aware backoff (defect 5): a shutdown during the wait
                // must return promptly, not sit out the whole retry interval.
                tokio::select! {
                    () = cancel.cancelled() => {
                        close_connected(&mut session, &url).await;
                        return publish_metrics(metrics, &mut session, written_bytes, &mut reporting);
                    }
                    () = sleep(wait) => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod initial_seq_tests {
    use super::*;

    #[test]
    fn the_rtp_initial_sequence_is_drawn_from_the_os_random_source() {
        let values: std::collections::BTreeSet<u16> = (0..64).map(|_| rtp_initial_seq()).collect();
        assert!(
            values.len() > 1,
            "the initial sequence number must vary: {values:?}"
        );
    }
}

#[cfg(test)]
mod ts_push_tests;

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod status_tests;

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod tests {
    use super::*;
    use broadcast_net::backoff::ReconnectPolicy;
    use std::sync::atomic::{AtomicBool, AtomicU32};

    fn policy(max_attempts: Option<std::num::NonZeroU32>) -> ReconnectPolicy {
        let mut policy = crate::config::default_push_reconnect();
        if let Some(max) = max_attempts {
            policy = policy.with_limit(broadcast_net::backoff::RetryLimit::AtMost(max));
        }
        policy
    }

    struct SetupFailsTransport {
        immediate: Arc<AtomicBool>,
        closes: Arc<AtomicU32>,
    }

    #[derive(Debug, thiserror::Error)]
    #[error("setup always fails")]
    struct SetupFailsError;

    #[async_trait::async_trait]
    impl PushTransport for SetupFailsTransport {
        type Config = (Arc<AtomicBool>, Arc<AtomicU32>);
        type Error = SetupFailsError;

        async fn connect(_url: &str, config: &Self::Config) -> Result<Self, Self::Error> {
            Ok(Self {
                immediate: Arc::clone(&config.0),
                closes: Arc::clone(&config.1),
            })
        }

        async fn setup(&mut self, _tracks: &[transmux::TrackSpec]) -> Result<(), Self::Error> {
            Err(SetupFailsError)
        }

        async fn send(&mut self, _data: &[u8]) -> Result<(), Self::Error> {
            Ok(())
        }

        fn close(&mut self) {
            self.immediate.store(true, Ordering::Relaxed);
            self.closes.fetch_add(1, Ordering::Relaxed);
        }

        async fn close_gracefully(&mut self) -> Result<(), Self::Error> {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            self.immediate.store(false, Ordering::Relaxed);
            self.closes.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }

    #[tokio::test]
    async fn failure_driven_retirement_uses_immediate_close() {
        let immediate = Arc::new(AtomicBool::new(false));
        let closes = Arc::new(AtomicU32::new(0));
        let trunk = Trunk::new(crate::source::base_trunk_config());
        let reconnect = ReconnectPolicy::doubling(
            Duration::from_millis(1),
            Duration::from_millis(1),
            broadcast_net::backoff::RetryLimit::AtMost(2.try_into().expect("two attempts")),
        );
        let start = std::time::Instant::now();
        tokio::time::timeout(
            Duration::from_secs(2),
            drive_push::<SetupFailsTransport>(
                trunk,
                "push://unreachable/live".to_string(),
                (Arc::clone(&immediate), Arc::clone(&closes)),
                PushFormat::Ts,
                reconnect,
                CancellationToken::new(),
            ),
        )
        .await
        .expect("both failed reconnects and final give-up must return inside the linger");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "a failed push must not wait out the linger against a dead peer"
        );
        assert_eq!(
            closes.load(Ordering::Relaxed),
            2,
            "both attempts retire their egress"
        );
        assert!(
            immediate.load(Ordering::Relaxed),
            "both the failed reconnect and exhausted reconnects must close immediately"
        );
    }

    /// A [`PushTransport`] whose `connect` always fails immediately (no real
    /// I/O, no `.await` suspension) — used to keep `drive_push`'s loop body
    /// free of any *other* async wait, so the test below isolates exactly
    /// the `trunk.listen() == None` branch.
    struct AlwaysFailsTransport;

    #[derive(Debug, thiserror::Error)]
    #[error("connect always fails")]
    struct AlwaysFailsError;

    #[async_trait::async_trait]
    impl PushTransport for AlwaysFailsTransport {
        type Config = ();
        type Error = AlwaysFailsError;

        async fn connect(_url: &str, _config: &Self::Config) -> Result<Self, Self::Error> {
            Err(AlwaysFailsError)
        }

        async fn send(&mut self, _data: &[u8]) -> Result<(), Self::Error> {
            Ok(())
        }

        fn close(&mut self) {}
    }

    use test_harness::values::nz;
    /// With every `Trunk` listener slot already held, `drive_push` must not
    /// starve sibling tasks on a `current_thread` runtime.
    ///
    /// A sole waiter slot is held for the whole test so `trunk.listen()`
    /// always returns `None` inside `drive_push`; `AlwaysFailsTransport`
    /// keeps every other step in the loop free of a real `.await`
    /// suspension (zero backoff means the retry-wait is skipped too), so
    /// the only possible yield point is the `None` branch itself.
    ///
    /// Runs under `start_paused` with NO real-time sleep: virtual time only
    /// advances when the runtime is otherwise idle, so the sibling `yield_now`
    /// spin below can only make progress if `drive_push` actually returns
    /// `Poll::Pending` at the `None` branch. Cancelling afterwards returns the
    /// push.
    ///
    /// PRE-FIX FAILURE OBSERVED: `sibling_progress.load() == 0` — the
    /// counter task was never scheduled even once, because the old code's
    /// `if let Some(listener) = trunk.listen() { .. }` is a no-op when
    /// `listen()` returns `None`, and every other step (failed connect, zero
    /// backoff) resolves without a real `.await` suspension, so `drive_push`'s
    /// task never returns `Poll::Pending` and the `current_thread` executor
    /// never gets to run the sibling task.
    #[tokio::test(start_paused = true, flavor = "current_thread")]
    async fn drive_push_yields_when_no_listener_slot_is_free() {
        let trunk = Trunk::new(
            crate::source::base_trunk_config()
                .with_timed_capacity(nz(1))
                .with_sparse_capacity(nz(1))
                .with_segment_capacity(nz(1))
                .with_event_capacity(nz(1))
                .with_part_capacity(nz(1))
                .with_waiter_capacity(nz(1)),
        );
        let _held_slot = trunk.listen().expect("the sole waiter slot is free here");

        let sibling_progress = Arc::new(AtomicU64::new(0));
        let sibling_progress_task = Arc::clone(&sibling_progress);
        let sibling = tokio::spawn(async move {
            loop {
                sibling_progress_task.fetch_add(1, Ordering::Relaxed);
                tokio::task::yield_now().await;
            }
        });

        let cancel = CancellationToken::new();
        let reconnect = ReconnectPolicy::doubling(
            Duration::ZERO,
            Duration::ZERO,
            broadcast_net::backoff::RetryLimit::Forever,
        );
        let push = tokio::spawn(drive_push::<AlwaysFailsTransport>(
            trunk,
            "push://unreachable".to_string(),
            (),
            PushFormat::Ts,
            reconnect,
            cancel.clone(),
        ));

        // Let both tasks be polled repeatedly. Virtual time does NOT advance
        // here, so a `drive_push` that never yields leaves the sibling at 0.
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert!(
            sibling_progress.load(Ordering::Relaxed) > 10,
            "sibling task starved while every listener slot was held: {}",
            sibling_progress.load(Ordering::Relaxed)
        );

        cancel.cancel();
        sibling.abort();
        let _ = tokio::time::timeout(Duration::from_secs(2), push).await;
    }

    /// The default policy's step table doubles (1s, 2s, 4s, 8s, 16s) then caps
    /// at 30 s. The band holds across every attempt, and the saturated tail
    /// stays jittered in `[cap*5/6, cap]` rather than collapsing to the cap.
    #[test]
    fn backoff_doubles_each_attempt_capped_at_max() {
        let eng = ReconnectEngine::new(policy(None));
        let schedule = eng.policy.backoff.schedule(0x5EED).unwrap();
        let raw = |attempt: u32| {
            eng.policy.backoff.cap.min(
                eng.policy
                    .backoff
                    .steps
                    .get(attempt as usize)
                    .copied()
                    .unwrap_or(eng.policy.backoff.cap),
            )
        };
        for attempt in 0..40u32 {
            assert!(
                raw(attempt) >= Duration::from_secs(1) && raw(attempt) <= Duration::from_secs(30),
                "attempt {attempt}: {:?} escaped [1s, 30s]",
                raw(attempt)
            );
            assert!(schedule.delay_for_attempt(attempt) <= Duration::from_secs(30));
        }
        // At the cap the delay stays jittered in [25s, 30s], never a single
        // constant (a jitter re-clamped to the cap would collapse it to 30s).
        let capped = broadcast_net::backoff::RetrySchedule::new(
            Duration::from_secs(1),
            Duration::from_secs(30),
            2.0,
            0x5EED,
        )
        .unwrap()
        .with_offset(1);
        let mut distinct = std::collections::HashSet::new();
        for _ in 0..40 {
            let d = capped.delay_for_attempt(20);
            assert!(
                d >= Duration::from_millis(25_000) && d <= Duration::from_millis(30_000),
                "capped backoff {d:?} must stay jittered in [25s, 30s]"
            );
            distinct.insert(d.as_nanos());
        }
        assert!(distinct.len() > 1, "zero jitter at the cap");
    }

    #[test]
    fn max_attempts_triggers_failed() {
        let mut eng = ReconnectEngine::new(policy(std::num::NonZeroU32::new(3)));
        assert!(!eng.is_failed());
        for _ in 0..3 {
            eng.on_disconnect();
        }
        assert!(
            eng.is_failed(),
            "exceeding max_attempts must fail the engine"
        );
    }

    #[test]
    fn on_connect_returns_a_failed_engine_to_ready() {
        let mut eng = ReconnectEngine::new(policy(std::num::NonZeroU32::new(2)));
        eng.on_disconnect();
        eng.on_disconnect();
        assert!(eng.is_failed());
        eng.on_connect();
        assert!(!eng.is_failed());
        assert!(eng.should_connect());
    }

    /// A connection that stayed up for [`HEALTHY_CONNECTION`] first resets
    /// the attempt counter (the same rule the origin supervisor follows, from
    /// the same shared timer), so a series of short outages after a healthy
    /// session always waits the first step again.
    #[test]
    fn a_connection_that_stayed_up_restarts_the_backoff_series() {
        let mut eng = ReconnectEngine::new(policy(None));
        let healthy = Instant::now();
        eng.on_connect_at(healthy);
        eng.on_disconnect_at(healthy + crate::config::DEFAULT_HEALTHY_CONNECTION);
        assert_eq!(
            eng.attempts(),
            1,
            "a healthy connection starts the series over"
        );
        let ReconnectState::Backoff { resume_at } = eng.state else {
            panic!("a disconnect must arm a wait: {:?}", eng.state);
        };
        assert!(resume_at > healthy, "a wait is armed: {resume_at:?}");
    }

    /// A connection that drops at once is not healthy: the attempt counter
    /// keeps climbing, which is what a broken destination must do.
    #[test]
    fn a_connection_that_drops_at_once_keeps_counting() {
        let mut eng = ReconnectEngine::new(policy(std::num::NonZeroU32::new(3)));
        let mut at = Instant::now();
        for expected in 1..=3u32 {
            at += Duration::from_millis(1);
            eng.on_connect_at(at);
            at += Duration::from_millis(1);
            eng.on_disconnect_at(at);
            assert_eq!(eng.attempts(), expected);
        }
        assert!(eng.is_failed(), "the attempt budget ran out");
    }

    #[test]
    fn should_connect_respects_backoff_timing() {
        let mut eng = ReconnectEngine::new(policy(None));
        assert!(eng.should_connect());
        eng.on_disconnect();
        // In backoff, not yet resumed.
        assert!(eng.time_until_retry() > Duration::ZERO);
        assert!(!eng.should_connect() || eng.time_until_retry().is_zero());
        // Never failed.
        assert!(!eng.is_failed());
    }

    /// A destination that refuses every dial is re-dialled only after the
    /// backoff has been slept out: with a live sample stream keeping every
    /// loop wake-up immediate, the loop turns over a handful of times
    /// between two dials instead of spinning for the whole backoff (the
    /// engine still refuses to *dial* early, so dial spacing alone cannot
    /// see the difference).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failing_push_sleeps_out_its_backoff() {
        use std::sync::Mutex;
        use std::sync::atomic::Ordering;

        static DIALS: Mutex<Vec<(std::time::Instant, u64)>> = Mutex::new(Vec::new());

        struct CountingFailsTransport;

        #[derive(Debug, thiserror::Error)]
        #[error("connect always fails")]
        struct CountingFailsError;

        #[async_trait::async_trait]
        impl PushTransport for CountingFailsTransport {
            type Config = Arc<AtomicU64>;
            type Error = CountingFailsError;

            async fn connect(_url: &str, turns: &Self::Config) -> Result<Self, Self::Error> {
                DIALS
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push((std::time::Instant::now(), turns.load(Ordering::Relaxed)));
                Err(CountingFailsError)
            }

            async fn send(&mut self, _data: &[u8]) -> Result<(), Self::Error> {
                Ok(())
            }

            fn close(&mut self) {}
        }

        DIALS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        let turns = Arc::new(AtomicU64::new(0));
        let trunk = Trunk::new(crate::source::base_trunk_config().with_segment_capacity(nz(64)));
        // A live sample stream: every `trunk.listen()` resolves at once, so
        // the loop's own 250 ms wake-up cap is not what paces it.
        let publish_cancel = CancellationToken::new();
        let publisher = {
            let trunk = Arc::clone(&trunk);
            let publish_cancel = publish_cancel.clone();
            tokio::spawn(async move {
                let writer = trunk.segment_writer().expect("segment writer");
                let mut seq = 1u32;
                while !publish_cancel.is_cancelled() {
                    if writer
                        .publish_segment(media_plane::trunk::SegmentEntry::new(
                            bytes::Bytes::from(vec![0u8; 8]),
                            media_plane::ids::SegmentSeq::new(seq),
                            Duration::from_millis(5),
                            stage::Instant::from_nanos(u64::from(seq) * 5_000_000),
                            false,
                        ))
                        .is_err()
                    {
                        break;
                    }
                    seq = seq.saturating_add(1);
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
        };

        let cancel = CancellationToken::new();
        let reconnect = ReconnectPolicy::doubling(
            Duration::from_millis(300),
            Duration::from_secs(30),
            broadcast_net::backoff::RetryLimit::Forever,
        );
        let run = tokio::spawn(drive_push_counted::<CountingFailsTransport>(
            Arc::clone(&trunk),
            "srt://127.0.0.1:1/live".to_string(),
            Arc::clone(&turns),
            reconnect,
            cancel.clone(),
            Some(Arc::clone(&turns)),
            None,
        ));

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let dials = DIALS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len();
            if dials >= 2 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the push engine did not re-dial within the guard"
            );
            tokio::task::yield_now().await;
        }
        let (gap, turns) = {
            let dials = DIALS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (
                dials[1].0.duration_since(dials[0].0),
                dials[1].1.saturating_sub(dials[0].1),
            )
        };
        cancel.cancel();
        tokio::time::timeout(Duration::from_millis(100), run)
            .await
            .expect("a cancel during the backoff must return promptly")
            .expect("driver task");
        publish_cancel.cancel();
        publisher.abort();

        assert!(
            gap >= Duration::from_millis(250),
            "the two dials were {gap:?} apart, inside the 300 ms backoff floor"
        );
        assert!(
            turns <= 10,
            "the loop turned {turns} times between two dials while sleeping out a 300 ms \
             backoff (a skipped wait spins instead of sleeping)"
        );
    }

    /// A connection whose connect-time negotiation fails (a trunk with no
    /// carriable track) is closed before the backoff, not dropped unclosed:
    /// the session hands the egress back in `PushDecision::Backoff`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_negotiation_closes_the_connection() {
        static DIALS: AtomicU64 = AtomicU64::new(0);
        static CLOSES: AtomicU64 = AtomicU64::new(0);

        struct ConnectsTransport;

        #[derive(Debug, thiserror::Error)]
        #[error("never fails")]
        struct NeverFails;

        #[async_trait::async_trait]
        impl PushTransport for ConnectsTransport {
            type Config = ();
            type Error = NeverFails;

            async fn connect(_url: &str, _config: &Self::Config) -> Result<Self, Self::Error> {
                DIALS.fetch_add(1, Ordering::Relaxed);
                Ok(ConnectsTransport)
            }

            async fn send(&mut self, _data: &[u8]) -> Result<(), Self::Error> {
                Ok(())
            }

            fn close(&mut self) {
                CLOSES.fetch_add(1, Ordering::Relaxed);
            }
        }

        let trunk = Trunk::new(crate::source::base_trunk_config());
        let cancel = CancellationToken::new();
        let reconnect = ReconnectPolicy::doubling(
            Duration::from_millis(10),
            Duration::from_millis(10),
            broadcast_net::backoff::RetryLimit::Forever,
        );
        let run = tokio::spawn(drive_push::<ConnectsTransport>(
            trunk,
            "srt://127.0.0.1:1/live".to_string(),
            (),
            PushFormat::Ts,
            reconnect,
            cancel.clone(),
        ));

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while DIALS.load(Ordering::Relaxed) < 3 {
            assert!(
                std::time::Instant::now() < deadline,
                "the push did not re-dial within the guard"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(2), run)
            .await
            .expect("cancel returns promptly")
            .expect("driver task");

        assert!(
            CLOSES.load(Ordering::Relaxed) >= 2,
            "{} dials but {} closes: a connection that failed negotiation was dropped unclosed",
            DIALS.load(Ordering::Relaxed),
            CLOSES.load(Ordering::Relaxed)
        );
    }
    /// A partial selection is reported once, with the carried and proposed
    /// counts — the structured successor to the deleted per-transport
    /// refused-track warning.
    #[test]
    fn a_partial_selection_is_logged_once_with_the_excluded_count() {
        #[derive(Clone, Default)]
        struct Capture(std::sync::Arc<std::sync::Mutex<String>>);

        impl tracing::Subscriber for Capture {
            fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
                true
            }
            fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
                tracing::span::Id::from_u64(1)
            }
            fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
            fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
            fn enter(&self, _: &tracing::span::Id) {}
            fn exit(&self, _: &tracing::span::Id) {}
            fn event(&self, event: &tracing::Event<'_>) {
                struct Fields<'a>(&'a mut String);
                impl tracing::field::Visit for Fields<'_> {
                    fn record_debug(
                        &mut self,
                        field: &tracing::field::Field,
                        value: &dyn std::fmt::Debug,
                    ) {
                        use std::fmt::Write as _;
                        let _ = write!(self.0, "{}={value:?} ", field.name());
                    }
                }
                let mut line = String::new();
                event.record(&mut Fields(&mut line));
                let mut buffer = self
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                buffer.push_str(&line);
            }
        }

        let capture = Capture::default();
        let buffer = capture.0.clone();
        tracing::subscriber::with_default(capture, || {
            log_partial_selection("push://x", 1, 4);
            log_partial_selection("push://x", 4, 4);
        });
        let logs = buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert_eq!(
            logs.matches("cannot carry every track").count(),
            1,
            "the exclusion is reported once: {logs}"
        );
        assert!(logs.contains("carried=1 "), "{logs}");
        assert!(logs.contains("proposed=4 "), "{logs}");
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod close_deadline_tests {
    use super::*;
    use broadcast_core::ids::TrackId;
    use media_plane::SampleCursorItem;
    use media_plane::egress::PushEgress;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Clone, Copy)]
    enum TailWrite {
        Stalls,
        Takes(Duration),
    }

    #[derive(Default)]
    struct Record {
        grace_limits: Vec<Duration>,
        immediate_closes: usize,
    }

    struct RecordingTransport {
        record: Arc<Mutex<Record>>,
        tail: TailWrite,
        muxer: FixedMuxer,
    }

    struct FixedMuxer;

    impl crate::push::MediaMuxer for FixedMuxer {
        fn set_tracks(&mut self, _tracks: &[TrackSpec]) -> Result<(), SendMediaError> {
            Ok(())
        }

        fn encode_sample(
            &mut self,
            _track: TrackId,
            _sample: &transmux::ir::Sample,
        ) -> Result<Vec<bytes::Bytes>, SendMediaError> {
            Ok(vec![bytes::Bytes::from_static(b"m")])
        }

        fn drain_ready(&mut self) -> Result<Vec<bytes::Bytes>, SendMediaError> {
            Ok(Vec::new())
        }

        fn finish(&mut self) -> Result<Vec<bytes::Bytes>, SendMediaError> {
            Ok(Vec::new())
        }

        fn discontinuity(&mut self) -> Result<Vec<bytes::Bytes>, SendMediaError> {
            Ok(Vec::new())
        }
    }

    #[derive(Debug, thiserror::Error)]
    #[error("recording transport error")]
    struct RecordingError;

    #[async_trait::async_trait]
    impl PushTransport for RecordingTransport {
        type Config = ();
        type Error = RecordingError;

        async fn connect(_url: &str, _config: &Self::Config) -> Result<Self, Self::Error> {
            Ok(Self {
                record: Arc::new(Mutex::new(Record::default())),
                tail: TailWrite::Stalls,
                muxer: FixedMuxer,
            })
        }

        async fn send(&mut self, _data: &[u8]) -> Result<(), Self::Error> {
            match self.tail {
                TailWrite::Stalls => std::future::pending().await,
                TailWrite::Takes(t) => {
                    tokio::time::sleep(t).await;
                    Ok(())
                }
            }
        }

        fn media_muxer(&mut self) -> Option<&mut dyn crate::push::MediaMuxer> {
            Some(&mut self.muxer)
        }

        fn cut_off_cancels_closing_command(&self) -> bool {
            true
        }

        fn close(&mut self) {
            self.record.lock().expect("record").immediate_closes += 1;
        }

        async fn close_gracefully_within(&mut self, limit: Duration) -> Result<(), Self::Error> {
            self.record.lock().expect("record").grace_limits.push(limit);
            self.close();
            Ok(())
        }
    }

    fn video_spec() -> TrackSpec {
        TrackSpec::new(
            TrackId::new(1),
            test_harness::values::timescale(90_000),
            transmux::CodecConfig::Avc {
                config: isobmff::AVCConfigurationBox::new(isobmff::AVCDecoderConfigurationRecord {
                    configuration_version: 1,
                    profile_indication: 0x42,
                    profile_compatibility: 0,
                    level_indication: 0x1f,
                    length_size_minus_one: 3,
                    sps: Vec::new(),
                    pps: Vec::new(),
                    chroma_format: None,
                    bit_depth_luma_minus8: None,
                    bit_depth_chroma_minus8: None,
                    sps_ext: Vec::new(),
                }),
                width: 0,
                height: 0,
            },
        )
    }

    fn egress_with_queued_sample(
        tail: TailWrite,
        record: &Arc<Mutex<Record>>,
    ) -> PushTransportEgress<RecordingTransport> {
        let mut egress = PushTransportEgress::new(RecordingTransport {
            record: Arc::clone(record),
            tail,
            muxer: FixedMuxer,
        });
        let spec = video_spec();
        assert!(matches!(
            egress.negotiate(std::slice::from_ref(&spec)),
            media_plane::egress::NegotiationOutcome::Accepted(_)
        ));
        let sample = transmux::ir::Sample::new(
            bytes::Bytes::from_static(&[0x17, 0x01, 0, 0, 0, 0xAA]),
            Some(0),
            Some(0),
            Some(3_600),
            true,
        )
        .expect("timing");
        egress
            .send(&SampleCursorItem::Timed {
                track_id: spec.track_id,
                sample,
            })
            .expect("send");
        egress
    }

    const SECRET_URL: &str = "rtmp://admin:hunter2@cdn.example/app/STREAMKEY123?token=abc";

    struct EchoesOnClose {
        muxer: FixedMuxer,
    }

    #[derive(Debug, thiserror::Error)]
    #[error("cannot reach {SECRET_URL}: no stream STREAMKEY123 for admin")]
    struct Echo;

    #[async_trait::async_trait]
    impl PushTransport for EchoesOnClose {
        type Config = ();
        type Error = Echo;

        async fn connect(_url: &str, _config: &Self::Config) -> Result<Self, Self::Error> {
            Err(Echo)
        }

        async fn send(&mut self, _data: &[u8]) -> Result<(), Self::Error> {
            Err(Echo)
        }

        fn media_muxer(&mut self) -> Option<&mut dyn crate::push::MediaMuxer> {
            Some(&mut self.muxer)
        }

        fn close(&mut self) {}

        async fn close_gracefully_within(&mut self, _limit: Duration) -> Result<(), Self::Error> {
            Err(Echo)
        }
    }

    #[test]
    fn a_failed_close_logs_no_secret_of_the_destination() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let logs = crate::testutil::logged(|| {
            let mut egress = PushTransportEgress::new(EchoesOnClose { muxer: FixedMuxer });
            egress.negotiate(&[video_spec()]);
            runtime.block_on(finish_and_close(&mut egress, SECRET_URL));
        });
        assert!(logs.contains("push close failed"), "{logs}");
        crate::testutil::assert_no_push_secret(&logs);
    }

    /// Once the last write was cut off mid-message (the tail write timed out
    /// on a transport that cannot resume it), the closing command is skipped
    /// and the transport is closed synchronously.
    #[tokio::test(start_paused = true)]
    async fn a_cut_off_tail_closes_without_a_closing_command() {
        let record = Arc::new(Mutex::new(Record::default()));
        let mut egress = egress_with_queued_sample(TailWrite::Stalls, &record);
        let started = tokio::time::Instant::now();
        finish_and_close(&mut egress, "").await;
        assert_eq!(
            started.elapsed(),
            PUSH_CLOSE_FLUSH_TIMEOUT,
            "the cut-off tail is bounded by the close deadline"
        );
        let record = record.lock().expect("record");
        assert!(
            record.grace_limits.is_empty(),
            "no graceful close may run after a cut-off: {:?}",
            record.grace_limits
        );
        assert_eq!(
            record.immediate_closes, 1,
            "the transport is closed synchronously"
        );
    }

    /// The tail write and the closing command share one deadline of
    /// `PUSH_CLOSE_FLUSH_TIMEOUT` from the start of the close: a tail that
    /// took part of the bound leaves only the rest to the graceful close.
    #[tokio::test(start_paused = true)]
    async fn the_tail_write_and_the_closing_command_share_one_deadline() {
        const TAIL: Duration = Duration::from_secs(3);
        let record = Arc::new(Mutex::new(Record::default()));
        let mut egress = egress_with_queued_sample(TailWrite::Takes(TAIL), &record);
        let started = tokio::time::Instant::now();
        finish_and_close(&mut egress, "").await;
        assert!(
            started.elapsed() <= PUSH_CLOSE_FLUSH_TIMEOUT,
            "the close never exceeds one deadline, took {:?}",
            started.elapsed()
        );
        let record = record.lock().expect("record");
        assert_eq!(record.grace_limits.len(), 1);
        assert_eq!(
            record.grace_limits[0],
            PUSH_CLOSE_FLUSH_TIMEOUT - TAIL,
            "the closing command gets what is left of the one deadline"
        );
    }
}
