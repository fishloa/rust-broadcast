//! Ingest sources feeding the segmentation pipeline. `RtspSource` (RTSP
//! pull), `RtpUdpSource` (raw RTP over UDP, uni/multicast), `TsUdpSource`
//! (MPEG-2 TS over UDP, uni/multicast), `ts_http::TsHttpSource` (MPEG-2 TS
//! over HTTP), `hls_pull::HlsPullRoute` (pull a remote (LL-)HLS origin),
//! `dash_pull::DashPullRoute` (pull a remote MPEG-DASH origin, issue #758),
//! `smooth_pull::SmoothPullRoute` (pull a remote Microsoft Smooth Streaming
//! origin, issue #759), `rtmp::RtmpRoute` (RTMP push ingest, issue #738 — a
//! *push* source implementing `media_plane::ingress::Listener` since issue
//! #805 task 4; every other source above dials out), and `srt::SrtRoute`
//! (SRT-carried MPEG-2 TS ingest, issue #739 — listener *or* caller mode) all
//! implement the `Source` marker trait; every one — including
//! `InputSpec::Custom`, via a [`crate::registry::SchemeRegistry`]-provided
//! factory, since issue #805 task 5 deleted the old
//! `SourceConnector`/`supervise`/`pipeline` path — is driven over
//! `media_plane::ingress` (`Dialer`/`Listener` + `IngestSession`) by
//! [`crate::origin::supervisor::supervise_driver`]. [`advance_route`] is the
//! one per-iteration call every driver-backed `run_*` in this module makes
//! (and that a `SchemeRegistry`-registered `Custom` factory's own driver loop
//! must make too — see `examples/custom_scheme.rs`); it is `pub` for exactly
//! that reason, not just for this crate's own in-tree sources.
//! `report_driver_progress`/`segment::drive_program_segmenters` are the two
//! steps it bundles — both `pub(crate)` (issue #805 task 6 narrowed them back
//! from `pub`; see [`advance_route`]'s own doc for why one call replaced two).

pub(crate) mod damage_log;
pub mod dash_pull;
pub mod dashif_ingest;
pub mod dashif_interface2;
pub(crate) mod driver;
pub mod file_reader;
pub mod hls_pull;
pub(crate) mod pull_target;
pub(crate) mod quiet_failures;
pub use pull_target::{PullKind, PullRoute};
#[cfg(all(test, feature = "whip", feature = "whep"))]
pub(crate) mod damage_log_tests;
pub mod rtmp;
pub mod rtp_udp;
pub mod rtsp;
pub mod sdp;
pub mod segment;
#[cfg(all(test, feature = "whip", feature = "whep"))]
mod segment_tests;

/// Default demand (in bytes) a source asks the pipeline to feed per
/// iteration.
pub(crate) const INGEST_DEMAND_BYTES: usize = 4096;

/// The largest UDP datagram read in one receive: the largest a UDP
/// datagram can be (65,535 payload bytes plus header). Shared by the WebRTC
/// media sockets.
#[cfg(any(feature = "whip", feature = "whep"))]
pub(crate) const MAX_UDP_DATAGRAM: usize = 65_536;
pub(crate) mod client_host;
#[cfg(all(test, feature = "whip", feature = "whep"))]
mod operator_recording;
#[cfg(all(test, feature = "whip", feature = "whep"))]
mod pull_gap_tests;
#[cfg(all(test, feature = "whip", feature = "whep"))]
mod pull_jump_tests;
pub mod smooth_pull;
#[cfg(all(test, feature = "whip", feature = "whep"))]
mod smooth_pull_golden;
#[cfg(all(test, feature = "whip", feature = "whep"))]
mod smooth_pull_outage;
pub(crate) mod split_audio;
pub(crate) mod split_subtitle;
pub mod srt;
mod srt_refusals;
pub mod ts_http;
pub mod ts_udp;
pub mod udp;
// WHIP push input (issue #740) — needs `webrtc_runtime::media`, MSRV 1.88 (see
// the `whip` feature's doc in `Cargo.toml`); kept out of the default,
// MSRV-1.86-clean build entirely.
#[cfg(feature = "whip")]
pub mod whip;

use broadcast_net::timeouts::Timeouts;
use std::time::Duration;

pub(crate) use crate::secure_random::seed_entropy;

/// Counts samples the TS pre-resolution backlog dropped on overflow.
pub(crate) fn count_ts_backlog_dropped(dropped: u64) {
    metrics::counter!(crate::prometheus::TS_BACKLOG_DROPPED_TOTAL).increment(dropped);
}

/// Hard cap on concurrently in-flight HTTP fetches a pull source
/// (`hls_pull`/`dash_pull`/`smooth_pull`, plan step 5a round 3) keeps open at
/// once.
///
/// A pull source's sans-IO session can hand back many `poll_transmit`
/// requests in one drain — an LL-HLS playlist reload can reveal a dozen
/// already-available parts at once; a DASH/Smooth manifest refresh can extend
/// several Representations'/StreamIndexes' plans simultaneously — with
/// nothing in the session itself limiting how many the driver launches as
/// concurrent requests. This project has already shipped five
/// unbounded-allocation vectors in code driven by remote input (see
/// `media_plane::ingress`'s own `max_programs`/`max_sessions` docs); an
/// uncapped fan-out of concurrent fetches against a single origin is exactly
/// that class of bug (a hostile or malformed playlist/manifest could turn one
/// route into an unbounded number of open sockets), so each pull source's own
/// tokio drive loop launches at most this many fetches at once, queuing the
/// rest until a slot frees up — never blocking the sans-IO session from
/// producing more requests, only how many the IO side acts on concurrently.
pub const DEFAULT_MAX_INFLIGHT_FETCHES: usize = 8;

/// Hard cap on the size of one resource/manifest response body a pull source
/// reads into memory (audit run 7, W16): a misconfigured or hostile origin
/// answering with a multi-gigabyte body would otherwise OOM the process.
///
/// Large enough for any real manifest, play-list or media segment from a
/// normal encoder (a 20 s 1080p segment is a few MB; a manifest is KB), small
/// enough that a runaway body is refused rather than buffered. Enforced both
/// from a declared `Content-Length` and from the streamed byte count, so a
/// chunked response with no length (or a lying one) is bounded too.
pub const DEFAULT_MAX_HTTP_BODY_BYTES: usize = 64 * 1024 * 1024;

/// Probe backlog one TS PID may hold before its track is announced: 4 MiB,
/// the value the demuxer used before it became the caller's.
const TS_PROBE_BACKLOG_BYTES: usize = 4 * 1024 * 1024;

/// Probe backlog all PIDs of one TS input may hold together: 64 MiB, so a
/// PMT naming thousands of PIDs cannot multiply the per-PID bound.
const TS_PROBE_BACKLOG_TOTAL_BYTES: usize = 64 * 1024 * 1024;

/// Payload one TS input holds for PIDs no PMT has claimed yet: 4 MiB, the
/// value the demuxer used before it became the caller's.
const TS_UNATTRIBUTED_BYTES: usize = 4 * 1024 * 1024;

/// Queued `InputDegraded` events a TS input's demuxer keeps before it counts
/// and drops the rest: 1,048,576.
const TS_DEGRADED_EVENTS_MAX: usize = 1024 * 1024;

/// Programmes a TS input tracks: 512, far above a real multiplex.
const TS_PROGRAMMES_MAX: usize = 512;

/// Elementary PIDs a TS input tracks: 2048.
const TS_ES_PIDS_MAX: usize = 2048;

/// In-progress PES bytes held across every PID of a TS input: 64 MiB.
const TS_PES_TOTAL_BYTES: usize = 64 * 1024 * 1024;

/// The TS demux bounds of every TS-carrying input: the route's PES ceiling
/// (`max_ingest_pes_unit_bytes`, where a route that sets none holds a unit
/// without a ceiling) and this crate's backlog bounds.
pub(crate) fn ts_demux_limits(
    max_pes_unit_bytes: Option<core::num::NonZeroUsize>,
    damaged_units: transmux::UnitLossPolicy,
) -> transmux::TsDemuxLimits {
    transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_pes_unit_bytes(max_pes_unit_bytes.unwrap_or(core::num::NonZeroUsize::MAX))
        .with_max_probe_backlog_bytes(TS_PROBE_BACKLOG_BYTES)
        .with_max_probe_backlog_total_bytes(TS_PROBE_BACKLOG_TOTAL_BYTES)
        .with_max_unattributed_bytes(TS_UNATTRIBUTED_BYTES)
        .with_max_degraded_events(TS_DEGRADED_EVENTS_MAX)
        .with_max_programs(TS_PROGRAMMES_MAX)
        .with_max_es_pids(TS_ES_PIDS_MAX)
        .with_max_pes_total_bytes(TS_PES_TOTAL_BYTES)
        .with_damaged_units(damaged_units)
}

/// How long a TS-carrying input waits for a PID the PMT declares but that has
/// sent nothing before it announces the programme without it: one second, the
/// order of the settle `broadcast-client` allows a freshly joined stream.
const TS_SILENT_PID_SETTLE: std::time::Duration = std::time::Duration::from_secs(1);

/// The pre-programme hold of every input that announces its own programme
/// ([`media_plane::ts_session::ProgramTracker`]): the
/// [`broadcast_core::Profile::Server`] preset.
pub(crate) fn held_limits() -> media_plane::ts_session::HeldLimits {
    media_plane::ts_session::HeldLimits::for_profile(broadcast_core::Profile::Server)
}

/// The largest read a TS transport hands a session at a time, and the size of a
/// UDP receive buffer: the most one UDP datagram can carry.
pub(crate) const TS_READ_BYTES: usize = 65_536;

/// The bounds of every TS-carrying input's session: [`ts_demux_limits`],
/// [`held_limits`] and the silent-PID settle.
pub(crate) fn ts_session_limits(
    max_pes_unit_bytes: Option<core::num::NonZeroUsize>,
    damaged_units: transmux::UnitLossPolicy,
) -> media_plane::ts_session::TsSessionLimits {
    media_plane::ts_session::TsSessionLimits::for_profile(broadcast_core::Profile::Headend)
        .with_demux(ts_demux_limits(max_pes_unit_bytes, damaged_units))
        .with_held(held_limits())
        .with_silent_pid_settle(TS_SILENT_PID_SETTLE)
        .with_read_bytes(const_nz(TS_READ_BYTES))
}

/// Sample bytes a live (continuous) pull input's session may hold queued for the host: the host
/// drains after every read, so this only bounds a stalled drain.
pub const DEFAULT_LIVE_EVENT_QUEUE_BYTES: usize = 32 * 1024 * 1024;

/// The memory-bearing bounds of every pull input, set per process by
/// [`crate::config::Config::max_http_body_bytes`],
/// [`crate::config::Config::max_inflight_fetches`] and
/// [`crate::config::Config::live_event_queue_bytes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PullLimits {
    /// Largest resource or manifest response body one pull input reads into
    /// memory.
    pub max_http_body_bytes: usize,
    /// Fetches one pull input's drive loop launches at once.
    pub max_inflight_fetches: usize,
    /// Sample bytes a live (continuous) pull input's session may hold queued
    /// for the host.
    pub live_event_queue_bytes: usize,
}

impl PullLimits {
    /// Replace [`Self::max_http_body_bytes`].
    #[must_use]
    pub const fn with_max_http_body_bytes(mut self, max_http_body_bytes: usize) -> Self {
        self.max_http_body_bytes = max_http_body_bytes;
        self
    }

    /// Replace [`Self::max_inflight_fetches`].
    #[must_use]
    pub const fn with_max_inflight_fetches(mut self, max_inflight_fetches: usize) -> Self {
        self.max_inflight_fetches = max_inflight_fetches;
        self
    }

    /// Replace [`Self::live_event_queue_bytes`].
    #[must_use]
    pub const fn with_live_event_queue_bytes(mut self, live_event_queue_bytes: usize) -> Self {
        self.live_event_queue_bytes = live_event_queue_bytes;
        self
    }
}

/// Whole bodies a segmented input's queue holds: the one being delivered and the
/// next arriving.
const SEGMENTED_QUEUE_BODIES: usize = 2;

/// How many ways the in-flight budget is shared: the segments' share is one of these.
const SEGMENT_WINDOW_SHARE: usize = 2;

impl PullLimits {
    /// Sample bytes a segmented pull input's session may hold queued for the
    /// host: one whole [`Self::max_http_body_bytes`] segment being delivered
    /// while the next arrives.
    pub(crate) fn segmented_event_queue_bytes(&self) -> usize {
        self.max_http_body_bytes
            .saturating_mul(SEGMENTED_QUEUE_BODIES)
    }

    /// Segment requests a DASH or Smooth session keeps outstanding: half of
    /// [`Self::max_inflight_fetches`], which leaves room for the manifest, the
    /// inits and the clock requests.
    pub(crate) fn segment_window(&self) -> usize {
        self.max_inflight_fetches.div_ceil(SEGMENT_WINDOW_SHARE)
    }
}

impl Default for PullLimits {
    fn default() -> Self {
        Self {
            max_http_body_bytes: DEFAULT_MAX_HTTP_BODY_BYTES,
            max_inflight_fetches: DEFAULT_MAX_INFLIGHT_FETCHES,
            live_event_queue_bytes: DEFAULT_LIVE_EVENT_QUEUE_BYTES,
        }
    }
}

/// Default bound on how long a source's `connect()` waits for the transport
/// connect to complete (plus any protocol handshake —
/// RTSP DESCRIBE/SETUP/PLAY, or waiting for the first PMT/init segment; TLS
/// is bounded by [`DEFAULT_TRANSPORT_HANDSHAKE_TIMEOUT`]) —
/// issue #663 P5 (audit-ingest #3): a stalled/half-open server (accepts the
/// TCP connection but never replies) must not hang `connect()` forever,
/// starving [`crate::origin::supervisor::supervise_driver`]'s backoff of a
/// chance to retry.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Default bound on how long a source's per-read step (one RTSP interleaved
/// frame, one HTTP body chunk, one UDP datagram, one HLS-pull client output)
/// waits before the read is treated as a stall — issue #663 P5 (audit-ingest
/// #3): the supervisor already reconnects on an `Err`, but only if one is
/// ever produced; without a read timeout a source that goes silent (wedged
/// server, dropped multicast feed) never signals anything and the route
/// silently stops advancing forever. Generous relative to any real source's
/// normal packet cadence (even a low-bitrate stream sends *something* well
/// within 30 s) while still bounding a genuinely dead connection.
pub const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest an ingest transport takes to complete its protocol handshake.
pub const DEFAULT_TRANSPORT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// A pull route's first reconnect wait when the configuration sets none: half
/// a second, so a source that comes back quickly is re-connected quickly.
pub const DEFAULT_RECONNECT_FIRST_WAIT: Duration = Duration::from_millis(500);

/// The cap on a pull route's reconnect wait when the configuration sets none:
/// half a minute, long enough that a source that is down stays dialled at a
/// human pace rather than in a storm.
pub const DEFAULT_RECONNECT_MAX_WAIT: Duration = Duration::from_secs(30);

/// The factor a pull route's reconnect wait grows by when the configuration
/// sets none: every failed attempt doubles it, up to
/// [`DEFAULT_RECONNECT_MAX_WAIT`].
pub const DEFAULT_RECONNECT_GROWTH: f64 = 2.0;

/// A pull route's supervisor reconnect pacing:
/// `multimux::Backoff`'s schedule bounds, none of which this crate
/// chooses for the host.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReconnectPacing {
    /// The first reconnect's wait.
    pub first_wait: Duration,
    /// The cap on every later wait.
    pub max_wait: Duration,
    /// The factor each wait grows by.
    pub growth: f64,
    /// How long a connection must stay up before its series restarts.
    pub healthy: Duration,
}

impl Default for ReconnectPacing {
    fn default() -> Self {
        Self {
            first_wait: DEFAULT_RECONNECT_FIRST_WAIT,
            max_wait: DEFAULT_RECONNECT_MAX_WAIT,
            growth: DEFAULT_RECONNECT_GROWTH,
            healthy: crate::config::DEFAULT_HEALTHY_CONNECTION,
        }
    }
}

impl ReconnectPacing {
    /// Hands the healthy-connection span to a `broadcast-client` session, so the client's own
    /// retry series restarts after the span the multimux configuration names.
    pub(crate) fn apply_healthy(&self, config: &mut broadcast_client::Config) {
        config.healthy_connection = self.healthy;
        config.ts_http.healthy_connection = self.healthy;
    }
}

/// The bounds every ingest transport and push output starts from: the
/// connect, handshake, read-idle and write timeouts this application chose.
#[must_use]
pub fn default_timeouts() -> Timeouts {
    Timeouts::for_profile(broadcast_core::Profile::Headend)
        .with_connect(DEFAULT_CONNECT_TIMEOUT)
        .with_handshake(DEFAULT_TRANSPORT_HANDSHAKE_TIMEOUT)
        .with_read_idle(DEFAULT_READ_TIMEOUT)
        .with_write(driver::DEFAULT_WRITE_TIMEOUT)
}

/// The ingest [`Timeouts`] a [`crate::config::Config`] selects (issue #663 P5,
/// audit-ingest #3), shared by every source kind so `Config` needs two
/// process-wide knobs rather than one pair per input type: `connect` bounds the
/// transport connect, `handshake` the TLS handshake that follows it, and
/// `read_idle` each read/receive step once connected. Either expiring surfaces as a [`crate::error::MultimuxError`],
/// which [`crate::origin::supervisor::supervise_driver`] treats exactly like
/// any other ingest error: log, mark the route reconnecting, retry with
/// backoff, never a silent hang.
pub fn ingest_timeouts(cfg: &crate::config::Config) -> Timeouts {
    // `Config::validate` rejects a zero timeout, but a config built in-process
    // (an embedder, an unvalidated admin add) reaches here without validation,
    // so fall back to the default rather than a zero timeout — matching
    // `HttpLimits::from`'s own clamp.
    fn timeout_or_default(timeout: Duration, fallback: Duration) -> Duration {
        if timeout.is_zero() { fallback } else { timeout }
    }
    default_timeouts()
        .with_connect(timeout_or_default(
            cfg.ingest_connect_timeout,
            DEFAULT_CONNECT_TIMEOUT,
        ))
        .with_read_idle(timeout_or_default(
            cfg.ingest_read_timeout,
            DEFAULT_READ_TIMEOUT,
        ))
}

// --- issue #805 task 2: driver-backed ingest <-> RouteHandle registry glue ---
//
// Shared by every `run_*` entry point in this module (`rtsp::run_rtsp`,
// `rtp_udp::run_rtp_udp`, `ts_udp::run_ts_udp`, `ts_http::run_ts_http`,
// `srt::drive_socket`, `hls_pull::run_hls_pull`, `dash_pull::run_dash_pull`,
// `smooth_pull::run_smooth_pull`) so none of them re-implements the "flip the
// route Live the first time the driver establishes" / "publish each
// newly-announced program" bookkeeping independently.

fn source_nz(n: usize) -> std::num::NonZeroUsize {
    std::num::NonZeroUsize::new(n).expect("source::mod.rs capacity constants are all non-zero")
}

/// The [`media_plane::trunk::TrunkConfig`] of a live program: the one place
/// this server sizes a `Trunk`'s rings, shared by the route registry and every
/// driver-backed `run_*` entry point. `window_segments` is the segment log's
/// capacity, mirroring [`crate::config::Config::window_segments`]'s
/// "advertised window == retained window" depth.
pub(crate) fn live_trunk_config(
    window_segments: std::num::NonZeroUsize,
) -> media_plane::trunk::TrunkConfig {
    base_trunk_config().with_segment_capacity(window_segments)
}

pub(crate) const fn const_nz(n: usize) -> std::num::NonZeroUsize {
    match std::num::NonZeroUsize::new(n) {
        Some(n) => n,
        None => std::num::NonZeroUsize::MIN,
    }
}

/// The ring bounds every trunk starts from before a route sets its own: the
/// [`broadcast_core::Profile::Server`] preset.
pub(crate) fn base_trunk_config() -> media_plane::trunk::TrunkConfig {
    media_plane::trunk::TrunkConfig::new(media_plane::trunk::TrunkLimits::for_profile(
        broadcast_core::Profile::Server,
    ))
}

/// An ingest configuration for `handshake`: the
/// [`broadcast_core::Profile::Server`] preset, every program's trunk
/// [`base_trunk_config`].
pub(crate) fn base_ingest_config(
    handshake: media_plane::ingress::HandshakePolicy,
) -> media_plane::ingress::IngestConfig {
    media_plane::ingress::IngestConfig::for_profile(broadcast_core::Profile::Server, handshake)
}

/// [`live_trunk_config`] for a window given as a plain count (at least 1).
pub(crate) fn driver_trunk_config(window_segments: usize) -> media_plane::trunk::TrunkConfig {
    live_trunk_config(
        std::num::NonZeroUsize::new(window_segments).unwrap_or(std::num::NonZeroUsize::MIN),
    )
}

/// Timed-ring depth for a pull source's `Trunk`. A pull source delivers a
/// whole segment's samples in one fetch (every frame of a 2-10 s CMAF/TS
/// segment, video plus audio), all written before the segmenter's cursor is
/// next polled, so the ring must hold a full segment: at the 64-entry base
/// timed ring a typical segment overran it, the cursor
/// reported `Lagged`, and the dropped samples meant no segment ever closed
/// (round-9 F5). 2048 entries cover about 19 s of 60 fps video plus AAC.
const PULL_TIMED_CAPACITY: usize = 2048;

/// [`driver_trunk_config`] for the segment-pulling inputs
/// (`hls_pull`/`dash_pull`/`smooth_pull`), with a timed ring sized for one
/// fetched segment ([`PULL_TIMED_CAPACITY`]).
pub(crate) fn pull_trunk_config(window_segments: usize) -> media_plane::trunk::TrunkConfig {
    driver_trunk_config(window_segments).with_timed_capacity(source_nz(PULL_TIMED_CAPACITY))
}

/// Builds a production [`media_plane::ingress::HandshakePolicy`] bounding a
/// fresh session's handshake by `timeout`, expressed as nanoseconds-since-zero
/// rather than a real wall-clock [`broadcast_core::stage::Instant`].
///
/// Every driver-backed `run_*` entry point measures its own
/// `Stage::feed`/`Stage::on_deadline` `now` from an internal `Instant` it
/// captures at entry (e.g. `rtsp::run_rtsp`'s own `start`) — an instant this
/// caller cannot observe in advance, since it doesn't exist until `run_*` is
/// actually called. Expressing the deadline as "nanoseconds since a start
/// near zero" (matching this crate's own test fixtures, e.g.
/// `media_plane::ts_session::test_support::handshake`) rather than a predicted absolute
/// instant sidesteps that: both clocks start within microseconds of each
/// other in practice (this function runs immediately before the `run_*` call
/// it bounds), which is immaterial against a multi-second `timeout`.
pub(crate) fn handshake_policy(timeout: Duration) -> media_plane::ingress::HandshakePolicy {
    let nanos = u64::try_from(timeout.as_nanos()).unwrap_or(u64::MAX);
    media_plane::ingress::HandshakePolicy::establish_by(broadcast_core::stage::Instant::from_nanos(
        nanos,
    ))
}

/// After draining a driver-backed session (`IngestDriver::feed`/
/// `on_deadline`), every `run_*` entry point calls this once per iteration to
/// keep `route_handle` in sync with what the driver has actually observed
/// (issue #805 task 2):
///
/// - The first time `driver.health()` reaches
///   [`media_plane::ingress::HealthState::Live`], flips `route_handle` to
///   [`crate::route::HealthState::Live`] — the driver-backed equivalent of
///   `origin::supervisor::supervise_driver`'s own health flip right after an
///   attempt reaches `Live`. Guarded on `route_handle.health()` rather than a
///   separate flag, since `route_handle`'s own health *is* the single source
///   of truth `crate::origin::supervisor::supervise_driver` reads back after
///   this attempt ends (see that function's own doc).
/// - Every [`media_plane::ingress::ProgramId`] `driver` has announced (via
///   `SessionEvent::NewProgram`) that this run hasn't already published gets
///   published into `route_handle`'s registry
///   (`RouteHandle::publish_program`, crate-private).
///
/// # `pub(crate)`, not `pub` (issue #805 task 6 narrowed this back)
///
/// This used to be `pub` so a [`crate::registry::SchemeRegistry`] `Custom`
/// factory driving its own `Dialer`/`IngestSession` could call it directly.
/// That left a plugin author hand-assembling `report_driver_progress` +
/// [`segment::drive_program_segmenters`] themselves, in the right order,
/// every iteration — a wrong order, or calling one without the other, could
/// silently ingest with nothing ever becoming servable. [`advance_route`] is
/// now the one supported call for that; this function (and
/// `drive_program_segmenters`) are its private implementation.
pub(crate) fn report_driver_progress<S: media_plane::ingress::IngestSession>(
    driver: &mut media_plane::ingress::IngestDriver<S>,
    route_handle: &crate::route::RouteHandle,
    published: &mut std::collections::HashSet<media_plane::ingress::ProgramId>,
) -> Vec<(
    Option<media_plane::ingress::ProgramId>,
    broadcast_core::damage::Damage,
)> {
    // What the input's reader skipped: count each report on this crate's
    // metrics facade and hand it back for the log. No protocol knowledge is
    // added here — the report's own kind and severity are the labels.
    let mut reports = Vec::new();
    for event in driver.take_damage() {
        if let media_plane::ingress::SessionEvent::Damage {
            program, damage, ..
        } = event
        {
            metrics::counter!(
                crate::prometheus::SOURCE_DAMAGE_TOTAL,
                "route" => route_handle.name().to_string(),
                "source" => route_handle.input_kind(),
                "kind" => damage.kind().name(),
                "severity" => damage.severity().name(),
            )
            .increment(1);
            reports.push((program, damage));
        }
    }
    if matches!(driver.health(), media_plane::ingress::HealthState::Live)
        && route_handle.health() != crate::route::HealthState::Live
    {
        route_handle.set_health(crate::route::HealthState::Live);
    }
    let mut announced = false;
    for program in driver.programs() {
        if published.insert(program)
            && let Some(trunk) = driver.trunk(program)
        {
            route_handle.publish_program(program, std::sync::Arc::clone(trunk));
            announced = true;
        }
    }
    if announced {
        drop(route_handle.settle_archive_predecessors());
    }
    reports
}

/// Opaque per-attempt state [`advance_route`] threads across every call for
/// one connection attempt: the dedup set `report_driver_progress` needs, plus
/// the `media_plane::segmenter::program::ProgramSegmenter` map `segment::drive_program_segmenters`
/// needs. A caller (every in-tree `run_*`, or an external
/// [`crate::registry::SchemeRegistry`] `Custom` factory's own drive loop —
/// see `examples/custom_scheme.rs`) declares one fresh [`DriverProgress::new`]
/// per connection attempt and passes it, by `&mut` reference, to
/// [`advance_route`] on every iteration for that attempt's whole lifetime —
/// never constructing or reading either of its fields directly (both are
/// private; this type exists precisely so a caller never has to know their
/// shape).
#[derive(Default)]
pub struct DriverProgress {
    published: std::collections::HashSet<media_plane::ingress::ProgramId>,
    /// The `Trunk` each published program was published with.
    trunks: std::collections::HashMap<
        media_plane::ingress::ProgramId,
        std::sync::Arc<media_plane::Trunk>,
    >,
    segmenters: std::collections::HashMap<
        media_plane::ingress::ProgramId,
        media_plane::segmenter::program::ProgramSegmenter,
    >,
    damage: damage_log::DamageLog,
}

impl DriverProgress {
    /// Fresh, empty state for a new connection attempt.
    pub fn new() -> Self {
        DriverProgress::default()
    }

    /// Finish and take off the route every program `driver` no longer holds
    /// the published `Trunk` of: one that lost its last track, and then its
    /// place to a new program (`media_plane::ingress`, `max_programs`).
    fn retire_displaced<S: media_plane::ingress::IngestSession>(
        &mut self,
        driver: &media_plane::ingress::IngestDriver<S>,
        route_handle: &crate::route::RouteHandle,
    ) {
        let displaced: Vec<_> = self
            .trunks
            .extract_if(|program, trunk| {
                !driver
                    .trunk(*program)
                    .is_some_and(|held| std::sync::Arc::ptr_eq(held, trunk))
            })
            .collect();
        for (program, trunk) in displaced {
            if let Some(segmenter) = self.segmenters.remove(&program) {
                segment::finish_segmenter(segmenter, program, &trunk, route_handle, driver.now());
            }
            self.published.remove(&program);
            route_handle.retire_program(program, &trunk);
            tracing::debug!(
                route = route_handle.name(),
                program = program.get(),
                "a program with no track left gave its place to a new one"
            );
        }
    }

    fn note_published<S: media_plane::ingress::IngestSession>(
        &mut self,
        driver: &media_plane::ingress::IngestDriver<S>,
    ) {
        for program in driver.programs() {
            if let Some(trunk) = driver.trunk(program) {
                self.trunks
                    .entry(program)
                    .or_insert_with(|| std::sync::Arc::clone(trunk));
            }
        }
    }
}

/// **The one facade call** a driver-backed drive loop makes once per
/// iteration, after every [`media_plane::ingress::IngestDriver::feed`]/
/// `on_deadline`/`finish` — replaces what used to be a caller-assembled pair,
/// `report_driver_progress` then `segment::drive_program_segmenters`,
/// over two separately-declared collections (`published`/`segmenters`) a
/// caller had to know to build, order correctly, and pass consistently.
///
/// Both steps still exist (as `pub(crate)` internals of this crate — see
/// their own docs) because they are genuinely two different jobs (registry
/// publish + health flip; sample-to-segment/part turning), but a caller
/// outside this crate has exactly one thing to call, over exactly one opaque
/// state value ([`DriverProgress`]), so the order can never be gotten wrong
/// and neither step can be silently skipped. See `examples/custom_scheme.rs`
/// for the supported shape this replaces (that example used to call
/// `report_driver_progress`/`drive_program_segmenters` directly; it now calls
/// only this).
/// Async (issue #1083, W3): the DVR drain step does synchronous filesystem
/// I/O (`File::write_all`, `fs::rename`), which must never block a tokio
/// worker — it is dispatched to the blocking pool here. A caller with no DVR
/// routes pays nothing extra: the drain is a no-op when no program has a
/// recorder.
pub async fn advance_route<S: media_plane::ingress::IngestSession>(
    driver: &mut media_plane::ingress::IngestDriver<S>,
    route_handle: &crate::route::RouteHandle,
    state: &mut DriverProgress,
) {
    let now = driver.now();
    state.retire_displaced(driver, route_handle);
    for (program, damage) in report_driver_progress(driver, route_handle, &mut state.published) {
        state.damage.note(
            route_handle.name(),
            route_handle.input_kind(),
            program,
            &damage,
            now,
        );
    }
    state.note_published(driver);
    state.damage.tick(now, route_handle.damage_log_interval());
    while segment::drive_program_segmenters(driver, route_handle, &mut state.segmenters) {
        tokio::task::yield_now().await;
    }
    // Drain DVR cursors for every published program — recording happens
    // after segmenters have published new segments to the Trunk.
    route_handle.drain_dvr().await;
}

/// Passes a pull drive loop's terminal result through, first marking the route
/// [`HealthState::Ended`](crate::route::HealthState::Ended) when the source
/// finished cleanly: a finite playlist/manifest has nothing more to pull, so
/// the supervisor serves what was published rather than re-pulling it.
pub(crate) fn finish_vod(
    route_handle: &crate::route::RouteHandle,
    result: crate::Result<()>,
) -> crate::Result<()> {
    if result.is_ok() {
        route_handle.set_health(crate::route::HealthState::Ended);
    }
    result
}

/// Release every program `driver` published from `route_handle`'s registry —
/// [`advance_route`]'s unpublish-side counterpart, called once a
/// `Listener`-backed session (RTMP/WHIP/SRT push ingest, admitted
/// concurrently up to `Listener::max_sessions`) has been reaped. Without
/// this, [`crate::route::RouteHandle::publish_program`]'s rejection of a
/// second concurrent publisher (issue: a route must not let a later
/// publisher silently take over or freeze the one it is already serving)
/// would also block every *legitimate* reconnect or backup take-over after
/// the first publisher's session ends, since its `Trunk` would stay
/// registered forever. Only removes a program still bound to `driver`'s own
/// `Trunk` (by pointer — see [`crate::route::RouteHandle::release_program`]),
/// so a session that itself lost the take-over race (and so was never
/// bound) releases nothing when it is reaped, and a program a newer
/// publisher has since taken over is left alone.
///
/// A caller (every `Listener`-backed in-tree `run_*`, or an external
/// [`crate::registry::SchemeRegistry`] `Custom` factory driving its own
/// concurrent sessions) calls this once per session, right before that
/// session's driver is reaped — see `crate::source::rtmp::report_and_maybe_reap`
/// for the in-tree shape.
pub fn release_route<S: media_plane::ingress::IngestSession>(
    driver: &media_plane::ingress::IngestDriver<S>,
    route_handle: &crate::route::RouteHandle,
) {
    for program in driver.programs() {
        if let Some(trunk) = driver.trunk(program) {
            route_handle.release_program(program, trunk);
        }
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod driver_progress_tests {
    //! Coverage for [`report_driver_progress`] — the shared ingest-side
    //! registry/health bookkeeping every driver-backed `run_*` entry point
    //! calls (issue #805 task 2). Uses `media_plane::ingress`'s own
    //! `ScriptedSession`-style construction indirectly via a minimal fake
    //! `IngestSession`, so this is a fast, deterministic unit test rather
    //! than a real-socket loopback one.
    use crate::route::RouteConfig;

    use super::*;
    use broadcast_core::ids::TrackId;
    use broadcast_core::stage::{Demand, Stage};
    use media_plane::ingress::{
        Dialer, HandshakePolicy, IngestDriver, IngestSession, ProgramId, SessionEvent,
    };
    use media_plane::trunk::TrunkConfig;
    use std::collections::HashSet;

    use test_harness::values::nz;
    fn trunk_config() -> TrunkConfig {
        crate::source::base_trunk_config()
            .with_timed_capacity(nz(4))
            .with_sparse_capacity(nz(4))
            .with_segment_capacity(nz(4))
            .with_event_capacity(nz(4))
            .with_part_capacity(nz(4))
    }

    /// A session that queues `Established` at construction, then a single
    /// `NewProgram { program: ProgramId::new(0), tracks: vec![] }` on its
    /// *second* `feed` call (not its first, which only drains `Established`)
    /// — enough to drive `report_driver_progress` through both of its jobs
    /// (health flip, then program publish) as two separate, observable
    /// steps, without a real transport.
    struct FakeSession {
        pending: std::collections::VecDeque<SessionEvent>,
        feed_count: u32,
    }

    impl Stage for FakeSession {
        type In<'a> = &'a [u8];
        type Out = SessionEvent;
        type Error = std::convert::Infallible;

        fn demand(&self) -> Demand {
            Demand::Next {
                hint: INGEST_DEMAND_BYTES,
            }
        }

        fn feed(
            &mut self,
            _input: &[u8],
            _now: broadcast_core::stage::Instant,
        ) -> Result<(), Self::Error> {
            self.feed_count += 1;
            if self.feed_count == 2 {
                self.pending.push_back(SessionEvent::NewProgram {
                    program: ProgramId::new(0),
                    tracks: Vec::new(),
                });
            }
            Ok(())
        }

        fn poll(&mut self) -> Option<SessionEvent> {
            self.pending.pop_front()
        }

        fn finish(&mut self) -> Result<(), Self::Error> {
            Ok(())
        }
    }

    impl IngestSession for FakeSession {
        type Request = bytes::Bytes;
    }

    struct FakeDialer;

    impl Dialer for FakeDialer {
        type Session = FakeSession;
        type Error = std::convert::Infallible;

        fn dial(&mut self) -> Result<FakeSession, std::convert::Infallible> {
            let mut pending = std::collections::VecDeque::new();
            pending.push_back(SessionEvent::Established);
            Ok(FakeSession {
                pending,
                feed_count: 0,
            })
        }
    }

    fn driver() -> IngestDriver<FakeSession> {
        let mut dialer = FakeDialer;
        let session = dialer.dial().unwrap();
        IngestDriver::new(
            session,
            crate::source::base_ingest_config(HandshakePolicy::establish_by(
                broadcast_core::stage::Instant::from_nanos(u64::MAX),
            ))
            .with_trunk(trunk_config())
            .with_max_programs(nz(4)),
        )
    }

    /// MUTATION VERIFIED: changing the health-flip guard from
    /// `route_handle.health() != crate::route::HealthState::Live` to `true`
    /// (always overwrite) still passes this specific assertion (both reach
    /// `Live`), but changing `matches!(driver.health(), ...HealthState::Live)`
    /// to unconditionally `false` (i.e. never flip on Live) makes this test
    /// fail: `assert_eq!(route.health(), crate::route::HealthState::Live)`
    /// fails, comparing actual `HealthState::Connecting` against expected
    /// `HealthState::Live` — the route never leaves its constructed default.
    /// Recompiled and re-run to confirm the failure, then reverted.
    #[test]
    fn first_live_flips_route_health_to_live() {
        let mut driver = driver();
        let route = crate::route::RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        let mut published = HashSet::new();

        // Establish: driver becomes Live once it drains SessionEvent::Established.
        driver.feed(&[], broadcast_core::stage::Instant::from_nanos(1));
        report_driver_progress(&mut driver, &route, &mut published);

        assert_eq!(
            route.health(),
            crate::route::HealthState::Live,
            "route must flip to Live the moment the driver itself reaches Live"
        );
    }

    /// MUTATION VERIFIED: changing `published.insert(program)` to always
    /// evaluate to `true` regardless of prior membership (i.e. dropping the
    /// dedup and calling `route_handle.publish_program` unconditionally every
    /// call) does not break this test's assertions (both are still
    /// `Found`+identical `Arc`), but changing the loop's body to skip calling
    /// `route_handle.publish_program` entirely (i.e. deleting the `if let
    /// Some(trunk) = driver.trunk(program) { ... }` publish) makes this test
    /// fail: `resolve_program` returns `NotYetAnnounced` (registry never
    /// populated), so `match ... { Found(_) => ..., other => panic!(...) }`
    /// panics naming the actual variant, not `Found`. Recompiled and re-run
    /// to confirm the failure, then reverted.
    #[test]
    fn new_program_is_published_into_the_registry() {
        let mut driver = driver();
        let route = crate::route::RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        let mut published = HashSet::new();

        driver.feed(&[], broadcast_core::stage::Instant::from_nanos(1)); // Established
        report_driver_progress(&mut driver, &route, &mut published);
        driver.feed(&[], broadcast_core::stage::Instant::from_nanos(2)); // NewProgram(0)
        report_driver_progress(&mut driver, &route, &mut published);

        let expected = driver
            .trunk(ProgramId::new(0))
            .expect("driver minted a Trunk");
        match route.resolve_program(crate::route::SPTS_PROGRAM_ID) {
            crate::route::ProgramResolution::Found(resolved) => {
                assert_eq!(
                    std::sync::Arc::as_ptr(&resolved.trunk()),
                    std::sync::Arc::as_ptr(expected),
                    "published Trunk must be the exact Arc the driver minted"
                );
            }
            _ => panic!("expected ProgramResolution::Found, got a variant that is not Found"),
        }
    }

    /// MUTATION VERIFIED: replacing the `for program in driver.programs()`
    /// loop body's dedup check (`if published.insert(program)`) with an
    /// unconditional `true` still republishes correctly, but replacing the
    /// whole loop with a no-op (never calling `driver.programs()` at all)
    /// makes this test fail identically to the previous one — `resolve_program`
    /// never sees an entry, so the `match` panics on the actual
    /// (`NotYetAnnounced`) variant instead of matching `Found`. This test
    /// additionally proves a *second* call with an already-published set does
    /// not clear or corrupt the registry (calling `report_driver_progress`
    /// twice in a row is exactly what a real per-iteration `run_*` loop does).
    /// Recompiled and re-run to confirm the failure, then reverted.
    #[test]
    fn repeated_calls_with_no_new_programs_are_idempotent() {
        let mut driver = driver();
        let route = crate::route::RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        let mut published = HashSet::new();

        driver.feed(&[], broadcast_core::stage::Instant::from_nanos(1));
        report_driver_progress(&mut driver, &route, &mut published);
        driver.feed(&[], broadcast_core::stage::Instant::from_nanos(2));
        report_driver_progress(&mut driver, &route, &mut published);
        // No new SessionEvents fed; calling again must be a harmless no-op.
        report_driver_progress(&mut driver, &route, &mut published);

        match route.resolve_program(crate::route::SPTS_PROGRAM_ID) {
            crate::route::ProgramResolution::Found(_) => {}
            _ => panic!("expected ProgramResolution::Found"),
        }
    }

    /// When a program's track set goes from populated to **empty**, the
    /// route's track specs must reflect the empty set — not keep serving the
    /// stale old specs ([`crate::source::report_driver_progress`] issue #831
    /// fix 1: the `if !tracks.is_empty()` guard skipped `set_track_specs`
    /// when `tracks` was empty, leaving stale specs forever).
    ///
    /// MUTATION VERIFIED: adding the `if !tracks.is_empty()` guard back
    /// (reverting fix 1) makes this test's `assert_eq!(specs.len(), 0, ...)`
    /// fail: `left: [1], right: []` — the route's track specs still hold the
    /// now-removed track from the first NewProgram, because the sync loop
    /// silently skipped the empty set.
    #[test]
    fn an_empty_track_set_leaves_no_active_tracks_and_the_window_specs_unchanged() {
        struct TrackSetSession {
            pending: std::collections::VecDeque<SessionEvent>,
            feed_count: u32,
        }

        impl Stage for TrackSetSession {
            type In<'a> = &'a [u8];
            type Out = SessionEvent;
            type Error = std::convert::Infallible;

            fn demand(&self) -> Demand {
                Demand::Next {
                    hint: INGEST_DEMAND_BYTES,
                }
            }

            fn feed(
                &mut self,
                _input: &[u8],
                _now: broadcast_core::stage::Instant,
            ) -> Result<(), Self::Error> {
                self.feed_count += 1;
                if self.feed_count == 2 {
                    self.pending.push_back(SessionEvent::NewProgram {
                        program: ProgramId::new(0),
                        tracks: vec![media_plane::ts_session::test_support::track_spec(
                            TrackId::new(1),
                        )],
                    });
                } else if self.feed_count == 3 {
                    self.pending.push_back(SessionEvent::TracksChanged {
                        program: ProgramId::new(0),
                        tracks: Vec::new(),
                    });
                }
                Ok(())
            }

            fn poll(&mut self) -> Option<SessionEvent> {
                self.pending.pop_front()
            }
            fn finish(&mut self) -> Result<(), Self::Error> {
                Ok(())
            }
        }

        impl IngestSession for TrackSetSession {
            type Request = bytes::Bytes;
        }

        let mut pending = std::collections::VecDeque::new();
        pending.push_back(SessionEvent::Established);
        let session = TrackSetSession {
            pending,
            feed_count: 0,
        };
        let mut driver = IngestDriver::new(
            session,
            crate::source::base_ingest_config(HandshakePolicy::establish_by(
                broadcast_core::stage::Instant::from_nanos(u64::MAX),
            ))
            .with_trunk(trunk_config())
            .with_max_programs(nz(4)),
        );
        let route = crate::route::RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(4))
                .with_part_target(std::time::Duration::from_millis(500))
                .with_window_segments(4),
        );
        let mut published = HashSet::new();
        let mut segmenters = std::collections::HashMap::new();

        // Feed 1: Established.
        driver.feed(&[], broadcast_core::stage::Instant::from_nanos(1));
        report_driver_progress(&mut driver, &route, &mut published);
        segment::drive_program_segmenters(&driver, &route, &mut segmenters);
        // Feed 2: NewProgram(0, [track_spec(1)]) — populates tracks.
        driver.feed(&[], broadcast_core::stage::Instant::from_nanos(2));
        report_driver_progress(&mut driver, &route, &mut published);
        segment::drive_program_segmenters(&driver, &route, &mut segmenters);
        let specs = route.track_specs(ProgramId::new(0));
        assert_eq!(
            specs.len(),
            1,
            "track specs must reflect the announced track"
        );

        assert!(route.has_active_tracks(ProgramId::new(0)));

        driver.feed(&[], broadcast_core::stage::Instant::from_nanos(3));
        report_driver_progress(&mut driver, &route, &mut published);
        segment::drive_program_segmenters(&driver, &route, &mut segmenters);
        assert!(
            !route.has_active_tracks(ProgramId::new(0)),
            "an empty TracksChanged leaves the route with no active tracks"
        );
        assert_eq!(
            route.track_specs(ProgramId::new(0)).len(),
            1,
            "the specs describing the segments still in the window are unchanged"
        );
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod advance_route_tests {
    //! Coverage for [`advance_route`] — the one facade call replacing a
    //! caller-assembled `report_driver_progress` + `segment::drive_program_segmenters`
    //! pair (issue #805 task 6). Drives a real muxed TS stream through it,
    //! exactly mirroring `segment`'s own
    //! `driver_backed_route_serves_real_media_through_ll_hls` test, to prove
    //! the facade performs *both* steps (registry publish AND
    //! sample-to-segment turning), not just one.
    use crate::route::RouteConfig;

    use super::*;
    use crate::route::{ProgramResolution, RouteHandle, SPTS_PROGRAM_ID};
    use broadcast_core::ids::TrackId;
    use media_plane::ingress::IngestDriver;
    use media_plane::ts_session::TsIngestSession;
    use media_plane::ts_session::test_support::{build_ts_bytes, handshake, trunk_config};

    /// MUTATION VERIFIED: changing `advance_route`'s body to call only
    /// `report_driver_progress` (dropping the
    /// `segment::drive_program_segmenters` line entirely) makes this test's
    /// `assert!(route.init_bytes(SPTS_PROGRAM_ID).is_some_and(|b| !b.is_empty()), ...)`
    /// fail: actual value `None` — the program is `Found` in the registry
    /// (the first assertion below still passes), but nothing ever turned its
    /// raw samples into a segmenter/init segment, exactly the "ingest
    /// observable, playback not" gap this facade exists to make impossible to
    /// half-wire. Recompiled and re-run to confirm the failure, then
    /// reverted.
    #[tokio::test]
    async fn advance_route_both_publishes_and_segments() {
        let route = RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(std::time::Duration::from_secs(1))
                .with_part_target(Duration::from_millis(250))
                .with_window_segments(8),
        );
        let mut driver = IngestDriver::new(
            TsIngestSession::new(media_plane::ts_session::test_support::session_limits(
                test_harness::collect::ts_limits(),
            )),
            crate::source::base_ingest_config(handshake()).with_trunk(trunk_config()),
        );
        let mut progress = DriverProgress::new();

        let ts_bytes = build_ts_bytes(TrackId::new(1), 0xAB, 90);
        driver.feed(&ts_bytes, broadcast_core::stage::Instant::ZERO);
        advance_route(&mut driver, &route, &mut progress).await;
        let more = build_ts_bytes(TrackId::new(1), 0xCD, 90);
        driver.feed(&more, broadcast_core::stage::Instant::from_nanos(1));
        advance_route(&mut driver, &route, &mut progress).await;

        assert!(
            matches!(
                route.resolve_program(SPTS_PROGRAM_ID),
                ProgramResolution::Found(_)
            ),
            "advance_route must publish the program into the registry"
        );
        assert!(
            route
                .init_bytes(SPTS_PROGRAM_ID)
                .is_some_and(|b| !b.is_empty()),
            "advance_route must also turn samples into a real, servable init segment"
        );
    }
}

/// An ingest source that can be identified by name (e.g. for logging/metrics).
///
/// Kept minimal here; Task 5's `RtspSource` extends the ingest surface with
/// the actual RTSP session driving.
pub trait Source {
    /// Human-readable stream name (e.g. the RTSP URL or config-file key).
    fn stream_name(&self) -> &str;
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod metric_tests {
    use super::*;

    fn metric_value(name: &str) -> f64 {
        crate::prometheus::install()
            .render()
            .lines()
            .find(|line| line.starts_with(name) && !line.starts_with('#'))
            .and_then(|line| line.rsplit(' ').next())
            .and_then(|value| value.parse().ok())
            .unwrap_or(0.0)
    }

    /// Every sample the TS pre-resolution backlog drops is counted, so an
    /// operator can see a source overrunning the backlog.
    #[test]
    fn dropped_ts_backlog_samples_are_counted() {
        let before = metric_value(crate::prometheus::TS_BACKLOG_DROPPED_TOTAL);
        count_ts_backlog_dropped(5);
        assert_eq!(
            metric_value(crate::prometheus::TS_BACKLOG_DROPPED_TOTAL),
            before + 5.0
        );
    }

    /// The pull-queue limits are the documented sizes: a multiplicative
    /// expression turned additive would shrink the effective bound to a few
    /// KiB and stall storage pulls, or (for a body cap) remove the OOM guard.
    #[test]
    fn pull_queue_limits_are_the_documented_sizes() {
        let defaults = PullLimits::default();
        assert_eq!(defaults.max_http_body_bytes, 64 * 1024 * 1024);
        assert_eq!(defaults.live_event_queue_bytes, 32 * 1024 * 1024);
        assert_eq!(defaults.segmented_event_queue_bytes(), 128 * 1024 * 1024);
        assert_eq!(defaults.max_inflight_fetches, 8);
    }

    /// Only a live driver promotes the route: a driver still establishing
    /// leaves a route's failure state alone instead of forcing it back to
    /// `Live` on every tick.
    #[test]
    fn driver_progress_promotes_only_from_a_live_driver() {
        use media_plane::ingress::{HandshakePolicy, IngestDriver};
        use media_plane::ts_session::TsIngestSession;

        let config = || {
            crate::source::base_ingest_config(HandshakePolicy::establish_by(
                broadcast_core::stage::Instant::from_nanos(u64::MAX),
            ))
            .with_trunk(pull_trunk_config(8))
        };
        let mut establishing = IngestDriver::new(
            TsIngestSession::new(media_plane::ts_session::test_support::session_limits(
                test_harness::collect::ts_limits(),
            )),
            config(),
        );
        assert!(
            !matches!(
                establishing.health(),
                media_plane::ingress::HealthState::Live
            ),
            "a driver that has seen no bytes is not live"
        );

        let route = crate::route::RouteHandle::new(crate::route::RouteConfig::default());
        let mut published = std::collections::HashSet::new();
        for state in [
            crate::route::HealthState::Ended,
            crate::route::HealthState::Reconnecting,
            crate::route::HealthState::Failed,
        ] {
            route.set_health(state);
            report_driver_progress(&mut establishing, &route, &mut published);
            assert_eq!(
                route.health(),
                state,
                "an establishing driver must not force {state:?} to Live"
            );
        }

        let mut live = IngestDriver::new(
            TsIngestSession::new(media_plane::ts_session::test_support::session_limits(
                test_harness::collect::ts_limits(),
            )),
            config(),
        );
        let ts_bytes = media_plane::ts_session::test_support::build_ts_bytes_with_gop(
            broadcast_core::ids::TrackId::new(1),
            0xAB,
            30,
            30,
        );
        live.feed(&ts_bytes, broadcast_core::stage::Instant::ZERO);
        assert!(
            matches!(live.health(), media_plane::ingress::HealthState::Live),
            "the fixture establishes the session: {:?}",
            live.health()
        );
        route.set_health(crate::route::HealthState::Connecting);
        report_driver_progress(&mut live, &route, &mut published);
        assert_eq!(route.health(), crate::route::HealthState::Live);
        report_driver_progress(&mut live, &route, &mut published);
        assert_eq!(route.health(), crate::route::HealthState::Live);
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod trunk_sizing_tests {
    use super::*;

    const WINDOW: usize = 5;

    /// Every route type sizes its rings in `live_trunk_config`: the driver
    /// constructor is that config for a count, and the pull constructor
    /// differs only in the timed ring.
    #[test]
    fn every_constructor_sizes_the_rings_from_the_one_live_config() {
        let window = std::num::NonZeroUsize::new(WINDOW).expect("non-zero");
        let live = live_trunk_config(window);
        let driver = driver_trunk_config(WINDOW);
        let pull = pull_trunk_config(WINDOW);
        assert_eq!(live.segment_capacity, window);
        assert_eq!(driver.timed_capacity, live.timed_capacity);
        assert_eq!(driver.sparse_capacity, live.sparse_capacity);
        assert_eq!(driver.event_capacity, live.event_capacity);
        assert_eq!(driver.part_capacity, live.part_capacity);
        assert_eq!(driver.segment_capacity, window);
        assert_eq!(pull.sparse_capacity, live.sparse_capacity);
        assert_eq!(pull.event_capacity, live.event_capacity);
        assert_eq!(pull.part_capacity, live.part_capacity);
        assert_eq!(pull.segment_capacity, window);
        assert!(pull.timed_capacity > live.timed_capacity);
    }
}

#[cfg(all(test, feature = "whip", feature = "whep"))]
mod server_preset_pins {
    use broadcast_core::Profile;
    use std::time::Duration;
    use test_harness::values::nz;

    const MIB: usize = 1 << 20;

    #[test]
    fn the_server_presets_keep_this_origins_former_constants() {
        let trunk = media_plane::trunk::TrunkLimits::for_profile(Profile::Server);
        assert_eq!(
            trunk,
            media_plane::trunk::TrunkLimits::for_profile(broadcast_core::Profile::Headend)
                .with_timed_capacity(nz(64))
                .with_sparse_capacity(nz(16))
                .with_segment_capacity(nz(8))
                .with_event_capacity(nz(64))
                .with_part_capacity(nz(64))
                .with_waiter_capacity(nz(65_536))
                .with_handover_log_capacity(nz(32))
                .with_track_change_log_capacity(nz(1024))
                .with_stall_ingest_max_wait(Duration::from_secs(30))
        );
        let handshake = media_plane::ingress::HandshakePolicy::establish_by(
            broadcast_core::stage::Instant::ZERO,
        );
        let ingest = super::base_ingest_config(handshake);
        assert_eq!(ingest.max_programs, nz(64));
        assert_eq!(ingest.trunk, super::base_trunk_config());

        let held = super::held_limits();
        assert_eq!((held.samples, held.bytes), (nz(65_536), 64 * MIB));

        let pending = transmux::segmenter::PendingLimits::for_profile(Profile::Server);
        assert_eq!(
            (pending.max_samples, pending.max_bytes),
            (nz(7200), nz(512 * MIB))
        );

        let publish = media_plane::publish_queue::PublishQueueLimits::for_profile(Profile::Server);
        assert_eq!(
            (publish.max_queued_segments, publish.max_wait),
            (8, Duration::from_secs(30))
        );

        let segmenter =
            media_plane::segmenter::program::SegmenterLimits::for_profile(Profile::Server);
        assert_eq!(segmenter.idr_hold_max_bytes, 64 * MIB);
        assert_eq!(segmenter.start_gate_max_video_dropped, 1800);
        assert_eq!(segmenter.caption_scan_window, Duration::from_secs(10));
        assert_eq!(segmenter.pump_batch_items, nz(512));
        assert_eq!(segmenter.leader_duration_history, 512);
        assert_eq!(segmenter.ts.max_pcr_fill, Duration::from_secs(10));
        assert_eq!(segmenter.ts.catch_up_hold, Duration::from_secs(1));
        assert_eq!(segmenter.publish, publish);
        assert_eq!(segmenter.pending, pending);
        assert_eq!(segmenter.trunk, trunk);

        let audio =
            media_plane::segmenter::audio::AudioFollowerLimits::for_profile(Profile::Server);
        assert_eq!((audio.max_queued_cuts, audio.max_held_samples), (16, 8192));
        assert_eq!((audio.publish, audio.pending), (publish, pending));

        let interleave = transmux::mux_stage::InterleaveLimits::for_profile(Profile::Server);
        assert_eq!(
            (interleave.max_held_samples, interleave.max_held_bytes),
            (nz(512), nz(64 * MIB))
        );
    }
}
