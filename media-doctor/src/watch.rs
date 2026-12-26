//! Continuous, packet-incremental ingest + Prometheus metrics — the
//! `media-doctor watch` live compliance probe (GitHub issue #665,
//! `docs/history/IDEAS-2026-07.md` item #4).
//!
//! # Scope (v1)
//!
//! The full product-vision idea is "watch an SRT/UDP feed ... Prometheus /
//! Grafana". This story deliberately covers **UDP only** (plain
//! unicast/multicast raw-MPEG-TS-over-UDP, the transport countless real
//! broadcast/IPTV chains already use) — SRT needs `srt-runtime`'s sans-IO
//! handshake/ARQ engine and is a natural follow-up issue, not this one.
//!
//! # Design: testable without a socket
//!
//! Everything in this module is pure, `no_std`+`alloc` ingest/accounting
//! logic: [`WatchState::feed_datagram`] takes a raw byte slice (a UDP
//! payload, or any other chunking of a byte stream) and updates the
//! accumulated metrics; [`WatchState::snapshot`] returns the accumulated
//! figures as a typed [`WatchSnapshot`], which the `metrics` feature turns into
//! Prometheus text exposition format (`render_metrics`). Neither function
//! touches a socket. The `cli`-gated binary (`src/bin/media-doctor.rs`) is a
//! thin shell around this: a `UdpSocket` ingest loop on the main thread feeding
//! the state, and a metrics HTTP server (hyper, `metrics_server`) that serves
//! the latest rendered body from a separate thread; `WatchState` itself is
//! never shared. This mirrors `rtsp-runtime`'s sans-IO split: the
//! protocol/ingest logic is a driveable state machine, and the I/O is a
//! separate, thin, swappable layer.
//!
//! # Pipeline
//!
//! Each UDP datagram (some whole number of 188-byte TS packets — commonly
//! but not always 7, ~1316 bytes) is split into sync-byte-aligned 188-byte
//! packets by [`mpeg_ts::resync::TsResync`] (which also tolerates a
//! datagram that doesn't start on a packet boundary, or drops/reorders).
//! Each recovered packet is then fed to:
//!
//! - [`dvb_conformance::ConformanceMonitor`] — the full ETSI TR 101 290
//!   indicator set (sync loss, continuity-count, PCR repetition/discontinuity,
//!   PTS repetition, CRC, transport_error, PAT/PMT/PID/CAT/SI-repetition
//!   errors), timed against **wall-clock arrival time** (not stream-embedded
//!   PCR) — for a live probe the question is "is this indicator's real-time
//!   deadline being met on the wire *now*", which wall-clock answers more
//!   directly than a PCR-derived clock.
//! - [`dvb_si::demux::SiDemux`] — PAT/PMT discovery, so PMT-declared
//!   SCTE-35 (`stream_type` `0x86`), H.264/HEVC, and AAC-ADTS PIDs are found
//!   dynamically rather than assumed at a fixed PID.
//! - A per-PID SCTE-35 `splice_insert` open/closed tracker (same shape as
//!   [`crate::Scte35Check`], simplified for a running probe: no
//!   end-of-stream-only "unbalanced" report — a live probe never reaches
//!   "end of stream", so "currently open" is exposed as a live gauge
//!   instead).
//! - A per-PID decode-timestamp (DTS, else PTS) backward-jump tracker (same
//!   check as [`crate::PtsCheck`], restructured to hold state across calls
//!   instead of scanning a whole buffer).
//! - A per-PID declared-codec-vs-bitstream-framing tracker (same check as
//!   [`crate::CodecSignallingCheck`]: PMT says H.264/HEVC/AAC-ADTS but the
//!   elementary stream never once looks like that codec's framing).
//!
//! # What's NOT separately re-wired here, and why
//!
//! [`crate::PcrCheck`] and [`crate::CcAnomalyCheck`] are **not** duplicated
//! as separate incremental trackers: `ConformanceMonitor` already computes
//! the TR 101 290 `PCR_repetition_error`/`PCR_discontinuity_indicator_error`
//! and `Continuity_count_error` indicators from the same per-packet data —
//! re-implementing the same arithmetic a second time would only add drift
//! risk for no new information. Their signal is exposed via
//! `media_doctor_conformance_events_total{indicator=...}`.
//!
//! [`crate::PatPmtVersionCheck`], [`crate::FpsCadenceCheck`],
//! [`crate::ParamSetsCheck`], [`crate::InterlaceCheck`], and
//! [`crate::SyncByteCheck`] are whole-capture-shaped (version-change history,
//! VUI-vs-measured-cadence, wire-order-before-first-IDR, a content fact, and
//! "no sync byte at all in this file" respectively) and are left as
//! one-shot `check` diagnostics for v1.

use alloc::collections::BTreeSet;
use alloc::collections::btree_map::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;
use mpeg_ts::pid::Pid;

use crate::diagnostics::codec_common::has_adts_sync;
use broadcast_bitstream::iter_annexb_nals;
use dvb_conformance::{Config as ConformanceConfig, ConformanceMonitor};
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::tables::AnyTableSection;
use dvb_si::tables::pmt::StreamType;
use mpeg_pes::{PesAssembler, PesPacket};
use mpeg_ts::resync::TsResync;
use mpeg_ts::ts::{ScramblingControl, TS_PACKET_SIZE, TsPacket};
use scte35_splice::SpliceTracker;

/// Embedded: a few SI versions on a small device. Provisional until measured (#4834): a media-doctor check would exercise it.
const WATCH_SI_GATE_CAPACITY_EMBEDDED: core::num::NonZeroUsize =
    match core::num::NonZeroUsize::new(256) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    };
/// Device: one service's SI tables.
const WATCH_SI_GATE_CAPACITY_DEVICE: core::num::NonZeroUsize =
    match core::num::NonZeroUsize::new(1024) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    };
/// Server: a few programs' SI tables.
const WATCH_SI_GATE_CAPACITY_SERVER: core::num::NonZeroUsize =
    match core::num::NonZeroUsize::new(8192) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    };
/// Headend: a full SI/EPG table set.
const WATCH_SI_GATE_CAPACITY_HEADEND: core::num::NonZeroUsize =
    match core::num::NonZeroUsize::new(65_536) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    };

/// Embedded: few conformance keys on a small device. Provisional until measured (#4834): a media-doctor check would exercise it.
const WATCH_CONFORMANCE_KEYS_EMBEDDED: core::num::NonZeroUsize =
    match core::num::NonZeroUsize::new(64) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    };
/// Device: one service's PIDs.
const WATCH_CONFORMANCE_KEYS_DEVICE: core::num::NonZeroUsize =
    match core::num::NonZeroUsize::new(256) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    };
/// Server: a few programs' PIDs.
const WATCH_CONFORMANCE_KEYS_SERVER: core::num::NonZeroUsize =
    match core::num::NonZeroUsize::new(1024) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    };
/// Headend: up to 2048 PIDs.
const WATCH_CONFORMANCE_KEYS_HEADEND: core::num::NonZeroUsize =
    match core::num::NonZeroUsize::new(2048) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    };

/// Embedded: a small splice tracker. Provisional until measured (#4834): a media-doctor check would exercise it.
const WATCH_SCTE35_OPEN_EVENTS_EMBEDDED: core::num::NonZeroUsize =
    match core::num::NonZeroUsize::new(64) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    };
/// Device: one service's open cues.
const WATCH_SCTE35_OPEN_EVENTS_DEVICE: core::num::NonZeroUsize =
    match core::num::NonZeroUsize::new(256) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    };
/// Server: a few programs' open cues.
const WATCH_SCTE35_OPEN_EVENTS_SERVER: core::num::NonZeroUsize =
    match core::num::NonZeroUsize::new(1024) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    };
/// Headend: the full multiplex's open cues.
const WATCH_SCTE35_OPEN_EVENTS_HEADEND: core::num::NonZeroUsize =
    match core::num::NonZeroUsize::new(2048) {
        Some(n) => n,
        None => core::num::NonZeroUsize::MIN,
    };

/// Caller-supplied bounds for a [`WatchState`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct WatchLimits {
    /// The SI demultiplexer's configuration, whose gate capacity bounds the
    /// version gates it retains.
    pub si: SiDemuxConfig,
    /// The conformance monitor's configuration, whose key cap bounds the
    /// wire-keyed SI timers and EIT P/F sub-tables it keeps.
    pub conformance: ConformanceConfig,
    /// Bound of each SCTE-35 PID's splice tracker.
    pub scte35: scte35_splice::TrackerLimits,
    /// Bound of the observed HLS reload window, when `watch` is fed
    /// successive Media Playlists.
    pub hls_reload: crate::HlsReloadLimits,
    /// Maximum number of cross-reload HLS findings kept in the watch report.
    pub report_cap: usize,
}

impl WatchLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            si: SiDemuxConfig::for_profile(profile).with_gate_capacity(profile.select(
                WATCH_SI_GATE_CAPACITY_EMBEDDED,
                WATCH_SI_GATE_CAPACITY_DEVICE,
                WATCH_SI_GATE_CAPACITY_SERVER,
                WATCH_SI_GATE_CAPACITY_HEADEND,
            )),
            conformance: ConformanceConfig::for_profile(profile).with_max_tracked_si_keys(
                profile.select(
                    WATCH_CONFORMANCE_KEYS_EMBEDDED,
                    WATCH_CONFORMANCE_KEYS_DEVICE,
                    WATCH_CONFORMANCE_KEYS_SERVER,
                    WATCH_CONFORMANCE_KEYS_HEADEND,
                ),
            ),
            scte35: scte35_splice::TrackerLimits::for_profile(profile).with_max_open_events(
                profile.select(
                    WATCH_SCTE35_OPEN_EVENTS_EMBEDDED,
                    WATCH_SCTE35_OPEN_EVENTS_DEVICE,
                    WATCH_SCTE35_OPEN_EVENTS_SERVER,
                    WATCH_SCTE35_OPEN_EVENTS_HEADEND,
                ),
            ),
            hls_reload: crate::HlsReloadLimits::for_profile(profile),
            report_cap: profile.select(
                WATCH_REPORT_CAP_EMBEDDED,
                WATCH_REPORT_CAP_DEVICE,
                WATCH_REPORT_CAP_SERVER,
                WATCH_REPORT_CAP_HEADEND,
            ),
        }
    }
    /// Replace [`Self::si`].
    #[must_use]
    pub fn with_si(mut self, si: SiDemuxConfig) -> Self {
        self.si = si;
        self
    }

    /// Replace the SI demultiplexer's gate capacity, `si`'s one bound.
    #[must_use]
    pub fn with_si_gate_capacity(mut self, si_gate_capacity: core::num::NonZeroUsize) -> Self {
        self.si = self.si.with_gate_capacity(si_gate_capacity);
        self
    }

    /// Replace [`Self::conformance`].
    #[must_use]
    pub fn with_conformance(mut self, conformance: ConformanceConfig) -> Self {
        self.conformance = conformance;
        self
    }

    /// Replace the conformance monitor's key cap, `conformance`'s one bound.
    #[must_use]
    pub fn with_conformance_keys(mut self, conformance_keys: core::num::NonZeroUsize) -> Self {
        self.conformance = self.conformance.with_max_tracked_si_keys(conformance_keys);
        self
    }

    /// Replace [`Self::scte35`].
    #[must_use]
    pub const fn with_scte35(mut self, scte35: scte35_splice::TrackerLimits) -> Self {
        self.scte35 = scte35;
        self
    }

    /// Replace [`Self::hls_reload`].
    #[must_use]
    pub const fn with_hls_reload(mut self, hls_reload: crate::HlsReloadLimits) -> Self {
        self.hls_reload = hls_reload;
        self
    }

    /// Set the interval at which the caller may re-read the playlist.
    ///
    /// Pacing belongs to the caller: the watch library only enforces the
    /// value it is given and never prescribes a number of its own. A positive
    /// interval allows one reload per interval at most; [`Duration::ZERO`]
    /// disables reloading entirely (it maps to no interval, so
    /// [`crate::WatchState::hls_reload_due`] is always false). Zero never means "reload on
    /// every datagram".
    #[must_use]
    pub const fn with_hls_reload_interval(mut self, interval: Duration) -> Self {
        self.hls_reload.reload_interval = if interval.is_zero() {
            None
        } else {
            Some(interval)
        };
        self
    }

    /// Replace [`Self::report_cap`].
    #[must_use]
    pub const fn with_report_cap(mut self, report_cap: usize) -> Self {
        self.report_cap = report_cap;
        self
    }
}

/// Embedded: cross-reload findings kept for a small device.
const WATCH_REPORT_CAP_EMBEDDED: usize = 256;
/// Device: cross-reload findings kept for one service.
const WATCH_REPORT_CAP_DEVICE: usize = 1024;
/// Server: cross-reload findings kept for a live origin.
const WATCH_REPORT_CAP_SERVER: usize = 4096;
/// Headend: cross-reload findings kept for a full multiplex.
const WATCH_REPORT_CAP_HEADEND: usize = 16_384;

/// Lock after five consecutive sync bytes at a 188-, 192- or 204-byte stride
/// (the values `TsResync` always used).
const RESYNC: mpeg_ts::resync::ResyncConfig = mpeg_ts::resync::ResyncConfig::standard()
    .with_confirmations(
        match core::num::NonZeroUsize::new(mpeg_ts::resync::LOCK_CONFIRMATIONS) {
            Some(n) => n,
            None => core::num::NonZeroUsize::MIN,
        },
    )
    .with_strides(&mpeg_ts::resync::PacketStride::ALL)
    .with_unlocked(mpeg_ts::resync::Unlocked::KeepWindow);

/// Half of the 33-bit PTS/DTS range: the threshold distinguishing a genuine
/// backward jump from a legal wrap (ISO/IEC 13818-1 §2.4.3.7). The modulus
/// itself comes from [`broadcast_common::clock33`] — the shared owner of this
/// math, rather than a second hand-rolled `1 << 33` (audit MD-W10).
const PTS_WRAP_MIDPOINT: u64 = broadcast_common::clock33::WRAP_33BIT_HALF;

/// Nanoseconds in one tick of the 90 kHz program clock (ANSI/SCTE 35 §9.2).
const NANOS_PER_TICK: u128 = 1_000_000_000 / broadcast_common::clock33::PTS_HZ as u128;

/// Which framing/timing rules apply to a tracked elementary-stream PID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EsKind {
    /// PMT declared H.264 (`0x1B`) or HEVC (`0x24`) — Annex B NAL framing.
    Video,
    /// PMT declared AAC-ADTS (`0x0F`) — ADTS sync framing.
    AudioAdts,
}

/// Per-PID elementary-stream tracking: PES reassembly + the codec-framing and
/// decode-timestamp state carried across packets.
struct EsTrack {
    kind: EsKind,
    assembler: PesAssembler,
    /// At least one access unit has been reassembled at all.
    any_au: bool,
    /// At least one access unit looked like the declared codec's framing.
    structured: bool,
    /// Previous decode timestamp (DTS, else PTS), 33-bit raw ticks.
    prev_decode: Option<u64>,
    /// A backward decode-timestamp jump has been observed on this PID.
    decode_anomaly: bool,
    /// `PesAssembler` dropped bytes on this PID (a continuity gap that
    /// discarded the unit in progress, a short bounded unit, trailing bytes
    /// past a finished unit, or the unit cap).
    pes_damaged: bool,
}

impl EsTrack {
    fn new(kind: EsKind) -> Self {
        Self {
            kind,
            assembler: PesAssembler::new(crate::PES_UNIT_BYTES),
            any_au: false,
            structured: false,
            prev_decode: None,
            decode_anomaly: false,
            pes_damaged: false,
        }
    }
}

/// One TR 101 290 indicator's accumulated event count, as exposed by
/// [`WatchState::snapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConformanceSample {
    /// The indicator's name (e.g. `Continuity_count_error`).
    pub indicator: &'static str,
    /// The indicator's priority tier (e.g. `first priority`).
    pub priority: &'static str,
    /// The TR 101 290 clause the indicator comes from.
    pub clause: &'static str,
    /// Events observed so far.
    pub count: u64,
}

/// A per-PID boolean figure in a [`WatchSnapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PidFlag {
    /// The elementary PID.
    pub pid: Pid,
    /// `true` for a codec-signalling mismatch / a decode-timestamp anomaly.
    pub set: bool,
}

/// A typed, `no_std` copy of every figure [`WatchState`] has accumulated —
/// what the Prometheus exposition (`render_metrics`, feature `metrics`)
/// publishes. Counters are monotonic totals; the per-PID lists only carry
/// PIDs that currently have something to report.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct WatchSnapshot {
    /// Well-formed 188-byte TS packets processed.
    pub packets: u64,
    /// Ingest datagrams fed.
    pub datagrams: u64,
    /// Times TS byte-stream sync was lost and reacquired.
    pub resync_events: u64,
    /// Bytes dropped before/while reacquiring sync.
    pub dropped_bytes: u64,
    /// Whether the TR 101 290 monitor currently considers the stream in sync.
    pub in_sync: bool,
    /// Per-indicator TR 101 290 event counts, in indicator-name order.
    pub conformance: Vec<ConformanceSample>,
    /// SCTE-35 `splice_insert` events observed (cancelled ones excluded).
    pub scte35_events: u64,
    /// Currently-unmatched SCTE-35 `splice_insert` events.
    pub scte35_open: u64,
    /// SCTE-35 `splice_insert` cues carrying a target at or ahead of the
    /// program's most recent decode timestamp.
    pub scte35_in_future: u64,
    /// SCTE-35 `splice_insert` cues carrying a target that had already
    /// elapsed when they arrived.
    pub scte35_in_past: u64,
    /// SCTE-35 `splice_insert` cues with no target time at all
    /// (`splice_immediate_flag` or `time_specified_flag == 0`).
    pub scte35_immediate: u64,
    /// Non-monotonic decode-timestamp events observed.
    pub pts_dts_anomalies: u64,
    /// Codec-signalling mismatch per PID (only PIDs with at least one access
    /// unit observed).
    pub codec_signalling: Vec<PidFlag>,
    /// Decode-timestamp anomaly per PID (only PIDs with a decode timestamp
    /// seen).
    pub pts_dts_anomaly: Vec<PidFlag>,
    /// PES-assembly damage reports (`PesAssembler::take_damage`) observed.
    pub pes_damage: u64,
    /// PIDs on which `PesAssembler` dropped bytes.
    pub pes_damaged: Vec<PidFlag>,
    /// Ingest clock of the most recently processed packet, in seconds.
    pub last_packet_clock_seconds: f64,
    /// Successive Media Playlists observed through
    /// [`WatchState::observe_hls_reload`].
    pub hls_reload_reloads: u64,
    /// Cross-reload HLS findings observed.
    pub hls_reload_findings: u64,
    /// Cross-reload HLS findings observed, by rule id `(rule_id, count)`.
    pub hls_reload_rule_findings: Vec<(String, u64)>,
}

/// The continuous ingest + metrics accumulator driving `media-doctor watch`.
///
/// Feed raw byte chunks (UDP datagrams, or any other framing of a live TS
/// byte stream) with [`feed_datagram`](Self::feed_datagram); read the current
/// accumulated state at any time with [`snapshot`](Self::snapshot).
/// Never touches a socket — see the module docs for the split with the `cli`
/// glue that does.
pub struct WatchState {
    resync: TsResync,
    conformance: ConformanceMonitor,
    demux: SiDemux,
    es_tracks: BTreeMap<u16, EsTrack>,
    scte35_limits: scte35_splice::TrackerLimits,
    scte35_tracks: BTreeMap<u16, SpliceTracker>,
    /// Each program's current declaration: `program_number ->
    /// (version_number, elementary_pid -> stream_type)`. A new
    /// `version_number` means the program's stream set may have changed, so
    /// its tracks are reconciled against the new PMT (audit MD-W8).
    pmt_generations: BTreeMap<u16, (u8, BTreeMap<Pid, StreamType>)>,
    /// Which programs currently declare each elementary PID, and with which
    /// `stream_type`. A PID shared by two programs must stay tracked while
    /// either still declares it, and when one leaves its *kind* is restored
    /// from the remaining declarers — both answerable from this one map, where
    /// the count alone needed a scan of every program per PID (audit a20-45).
    pid_declarers: BTreeMap<Pid, BTreeMap<u16, StreamType>>,
    datagrams_total: u64,
    scte35_events_total: u64,
    scte35_in_future_total: u64,
    scte35_in_past_total: u64,
    scte35_immediate_total: u64,
    pts_dts_anomalies_total: u64,
    pes_damage_total: u64,
    hls_reload: crate::HlsReloadState,
    hls_reload_interval: Option<Duration>,
    next_hls_reload: Option<Duration>,
    hls_reload_report: crate::Report,
    hls_reload_rule_counts: BTreeMap<String, u64>,
    last_clock: Duration,
}

impl WatchState {
    /// Create an empty accumulator bounded by `limits`.
    #[must_use]
    pub fn new(limits: WatchLimits) -> Self {
        Self {
            resync: TsResync::new(RESYNC),
            conformance: ConformanceMonitor::with_config(limits.conformance),
            demux: SiDemux::new(limits.si),
            es_tracks: BTreeMap::new(),
            scte35_limits: limits.scte35,
            scte35_tracks: BTreeMap::new(),
            pmt_generations: BTreeMap::new(),
            pid_declarers: BTreeMap::new(),
            datagrams_total: 0,
            scte35_events_total: 0,
            scte35_in_future_total: 0,
            scte35_in_past_total: 0,
            scte35_immediate_total: 0,
            pts_dts_anomalies_total: 0,
            pes_damage_total: 0,
            hls_reload: crate::HlsReloadState::new(limits.hls_reload),
            hls_reload_interval: limits.hls_reload.reload_interval,
            next_hls_reload: None,
            hls_reload_report: crate::Report::with_cap(limits.report_cap),
            hls_reload_rule_counts: BTreeMap::new(),
            last_clock: Duration::ZERO,
        }
    }

    /// Offer one successive Media Playlist reload of the same live stream.
    ///
    /// Findings come from the cross-reload rules of RFC 8216bis §6.2.1 and
    /// §6.2.2 and are accumulated in the metrics snapshot as well as
    /// returned to the caller.
    #[must_use]
    pub fn observe_hls_reload(
        &mut self,
        playlist: &broadcast_hls::MediaPlaylist,
    ) -> alloc::vec::Vec<crate::Finding> {
        let findings = self.hls_reload.observe(playlist);
        self.record_hls_reload_findings(findings.clone());
        findings
    }

    /// Whether the caller should re-read the playlist at this ingest clock.
    /// The first datagram starts the sequence; later re-reads are one
    /// `reload_interval` apart, so a datagram flood cannot trigger one read
    /// per datagram. With no caller-supplied interval (the default) reloading
    /// is never due.
    #[must_use]
    pub fn hls_reload_due(&self, clock: Duration) -> bool {
        let Some(interval) = self.hls_reload_interval else {
            return false;
        };
        if interval.is_zero() {
            return false;
        }
        self.next_hls_reload.is_none_or(|due| clock >= due)
    }

    /// Offer one paced reload, advancing the watch's reload clock only when
    /// the caller actually re-read and parsed the playlist.
    #[must_use]
    pub fn observe_hls_reload_at(
        &mut self,
        playlist: &broadcast_hls::MediaPlaylist,
        clock: Duration,
    ) -> alloc::vec::Vec<crate::Finding> {
        if let Some(interval) = self.hls_reload_interval {
            self.next_hls_reload = Some(clock.saturating_add(interval));
        }
        self.observe_hls_reload(playlist)
    }

    /// Advance the reload clock after a failed re-read. A failure is not a
    /// reload and does not change the findings, but it must not make the next
    /// datagram re-read the file immediately.
    pub fn note_hls_reload_attempt(&mut self, clock: Duration) {
        if let Some(interval) = self.hls_reload_interval {
            self.next_hls_reload = Some(clock.saturating_add(interval));
        }
    }

    /// The bounded report of cross-reload HLS findings accumulated so far.
    #[must_use]
    pub fn report(&self) -> &crate::Report {
        &self.hls_reload_report
    }

    /// Record findings already emitted by [`Self::observe_hls_reload`]. Only
    /// needed by callers that obtain findings another way (e.g. a paced
    /// re-read that failed before observation).
    pub fn record_hls_reload_findings(&mut self, findings: alloc::vec::Vec<crate::Finding>) {
        for finding in findings {
            *self
                .hls_reload_rule_counts
                .entry(finding.rule_id.clone())
                .or_default() += 1;
            self.hls_reload_report.push(finding);
        }
    }

    /// Feed one raw byte chunk (a UDP datagram payload, or any other framing
    /// of a live byte stream) at wall-clock arrival time `clock` (elapsed
    /// time since ingest started — must be monotonically non-decreasing
    /// across calls, matching [`dvb_conformance::ConformanceMonitor::feed`]'s
    /// contract).
    ///
    /// The payload need not be 188-byte-aligned or start on a packet
    /// boundary: [`mpeg_ts::resync::TsResync`] recovers sync-byte-aligned
    /// 188-byte TS packets from whatever bytes are actually present, buffering
    /// any leftover bytes for the next call.
    pub fn feed_datagram(&mut self, payload: &[u8], clock: Duration) {
        self.datagrams_total += 1;
        let packets = self.resync.feed(payload);
        let _ = self.resync.take_losses();
        for packet in &packets {
            self.feed_ts_packet(packet, clock);
        }
    }

    /// Feed one already-aligned 188-byte TS packet.
    fn feed_ts_packet(&mut self, packet: &[u8; TS_PACKET_SIZE], clock: Duration) {
        self.last_clock = clock;

        let _ = self.conformance.feed(packet, clock);

        let Ok(ts_packet) = TsPacket::parse(packet) else {
            return;
        };
        let pid = ts_packet.header.pid;

        // PAT/PMT discovery: pick up PMT-declared SCTE-35/video/audio PIDs
        // dynamically rather than assuming a fixed PID.
        //
        // A PMT's `version_number` changes whenever its contents change
        // (ETSI EN 300 468 §5.1), so a new version means the program's stream
        // set may be different. The old code only ever *added* tracks
        // (`entry().or_insert…`), so a moved PID kept its old `EsKind` and
        // reported `codec-signalling-mismatch` forever, a removed SCTE-35 PID
        // kept being tracked, and a stale `prev_decode` survived the codec
        // change (audit MD-W8).
        //
        // Reconciling naively — dropping and recreating the whole program —
        // is also wrong: a version bump that changes nothing about a PID
        // would reset its open SCTE-35 events, its decode-timestamp baseline
        // and its codec-framing evidence, and would drop a PID that another
        // program still declares. So the update is per PID:
        //
        // - a PID whose declared `stream_type` is unchanged keeps its state;
        // - a PID whose `stream_type` moved is re-created (its framing and
        //   timestamp state belonged to the old codec);
        // - a PID no longer declared by ANY program stops being tracked.
        //
        // `pid_declarers` is what makes the last rule safe for a PID two
        // programs share: it is dropped only when no program declares it.
        let events: Vec<_> = self.demux.feed(packet).collect();
        for ev in events {
            match ev.table_section() {
                Ok(AnyTableSection::PmtSection(pmt)) => {
                    let declared: alloc::vec::Vec<(Pid, StreamType)> = pmt
                        .streams
                        .iter()
                        .map(|s| (s.elementary_pid, s.stream_type))
                        .collect();
                    self.apply_pmt_declaration(pmt.program_number, pmt.version_number, &declared);
                }
                // A PAT's program list is what says which programs still
                // exist: a program that disappears from it must release its
                // PIDs, or its tracks are held for the life of the process.
                Ok(AnyTableSection::PatSection(pat)) => {
                    let present: BTreeSet<u16> = pat
                        .entries
                        .iter()
                        .map(|e| e.program_number)
                        .filter(|&p| p != dvb_si::tables::pat::PROGRAM_NUMBER_NIT)
                        .collect();
                    self.retain_programs(&present);
                }
                _ => {}
            }
        }

        if self.scte35_tracks.contains_key(&pid.value()) {
            self.feed_scte35(pid, &ts_packet);
        }
        if self.es_tracks.contains_key(&pid.value()) {
            self.feed_es(pid, &ts_packet);
        }
    }

    /// Apply one program's declaration directly, the way a PMT section does.
    ///
    /// Exposed (crate-internal) so the reconciliation can be driven without
    /// going through `SiDemux`'s version gate — a mux can re-declare a PID
    /// without the gate having to see a new version.
    fn apply_pmt_declaration(
        &mut self,
        program_number: u16,
        version_number: u8,
        declared: &[(Pid, StreamType)],
    ) {
        let declared: BTreeMap<Pid, StreamType> = declared.iter().copied().collect();
        let previous = self
            .pmt_generations
            .insert(program_number, (version_number, declared.clone()));
        if previous
            .as_ref()
            .is_some_and(|(version, old)| *version == version_number && *old == declared)
        {
            return;
        }
        let old_declared = previous.map(|(_, old)| old).unwrap_or_default();
        for old_pid in old_declared.keys() {
            if !declared.contains_key(old_pid) {
                self.release_pid(program_number, *old_pid);
            }
        }
        for (&elem_pid, &stream_type) in &declared {
            self.pid_declarers
                .entry(elem_pid)
                .or_default()
                .insert(program_number, stream_type);
            if old_declared.get(&elem_pid) == Some(&stream_type) {
                continue;
            }
            self.retrack(elem_pid, stream_type);
        }
    }

    /// (Re-)create the tracker for `elem_pid` under `stream_type`, clearing
    /// any tracker of the other kind.
    fn retrack(&mut self, elem_pid: Pid, stream_type: StreamType) {
        match stream_type {
            StreamType::Scte35 => {
                self.es_tracks.remove(&elem_pid.value());
                self.scte35_tracks
                    .entry(elem_pid.value())
                    .or_insert_with(|| SpliceTracker::new(self.scte35_limits));
            }
            StreamType::H264 | StreamType::Hevc => {
                self.scte35_tracks.remove(&elem_pid.value());
                self.es_tracks
                    .insert(elem_pid.value(), EsTrack::new(EsKind::Video));
            }
            StreamType::AacAdts => {
                self.scte35_tracks.remove(&elem_pid.value());
                self.es_tracks
                    .insert(elem_pid.value(), EsTrack::new(EsKind::AudioAdts));
            }
            _ => {
                self.es_tracks.remove(&elem_pid.value());
                self.scte35_tracks.remove(&elem_pid.value());
            }
        }
    }

    /// Drop every program not in `present`, releasing the PIDs it declared.
    ///
    /// Clearing a program's `pmt_generations` entry is what lets a later
    /// re-appearance of the same `program_number` be treated as a fresh
    /// declaration (and so be re-tracked) rather than compared against a
    /// stale generation.
    fn retain_programs(&mut self, present: &BTreeSet<u16>) {
        let gone: Vec<u16> = self
            .pmt_generations
            .keys()
            .copied()
            .filter(|p| !present.contains(p))
            .collect();
        for program_number in gone {
            let Some((_, declared)) = self.pmt_generations.remove(&program_number) else {
                continue;
            };
            for elem_pid in declared.keys() {
                self.release_pid(program_number, *elem_pid);
            }
        }
    }

    /// Drop one reference to `pid`. When the count reaches zero the PID's
    /// trackers go; while it is still non-zero the PID stays tracked, but its
    /// *kind* is restored to that of a remaining declarer.
    ///
    /// The restore matters because two programs may declare the same PID with
    /// different `stream_type`s: `retrack` is last-declarer-wins, so when that
    /// declarer leaves, the PID would otherwise keep a codec nothing declares
    /// any more.
    fn release_pid(&mut self, program_number: u16, pid: Pid) {
        let Some(declarers) = self.pid_declarers.get_mut(&pid) else {
            return;
        };
        declarers.remove(&program_number);
        // Keyed by program number, so the first remaining declarer is the
        // lowest-numbered one, exactly the choice the per-program scan made.
        if let Some(&stream_type) = declarers.values().next() {
            self.retrack(pid, stream_type);
            return;
        }
        self.pid_declarers.remove(&pid);
        self.es_tracks.remove(&pid.value());
        self.scte35_tracks.remove(&pid.value());
    }

    /// Reassemble + parse `splice_info_section`s on a PMT-declared SCTE-35
    /// PID, tracking each `splice_event_id`'s open/closed state and judging
    /// where each cue's target time lands.
    fn feed_scte35(&mut self, pid: Pid, ts_packet: &TsPacket<'_>) {
        let Some(payload) = ts_packet.payload else {
            return;
        };
        let now_pts = self.reference_now();
        let Some(track) = self.scte35_tracks.get_mut(&pid.value()) else {
            return;
        };
        let events_total = &mut self.scte35_events_total;
        let future_total = &mut self.scte35_in_future_total;
        let past_total = &mut self.scte35_in_past_total;
        let immediate_total = &mut self.scte35_immediate_total;
        let _ = track.feed(
            payload,
            ts_packet.header.pusi,
            ts_packet.header.continuity_counter,
            ts_packet
                .adaptation_field()
                .and_then(Result::ok)
                .is_some_and(|af| af.discontinuity_indicator),
            |observation| {
                *events_total += 1;
                match scte35_splice::classify_cue_timing(
                    observation.event.times.as_slice(),
                    now_pts,
                ) {
                    scte35_splice::CueTiming::Immediate => *immediate_total += 1,
                    scte35_splice::CueTiming::InFuture => *future_total += 1,
                    scte35_splice::CueTiming::InPast => *past_total += 1,
                    _ => {}
                }
            },
        );
    }

    /// The reference "now" for judging a cue's target time: the highest
    /// decode timestamp any tracked elementary PID has reached, on the same
    /// 33-bit 90 kHz clock (ANSI/SCTE 35 §9.2) a cue's target is coded on.
    /// Until an access unit has carried one, ingest clock [`Self::now`]
    /// stands in, the same fallback `compliance-probe` uses.
    fn reference_now(&self) -> u64 {
        let ingest = u64::try_from(self.last_clock.as_nanos() / NANOS_PER_TICK).unwrap_or(u64::MAX);
        let mut now: Option<u64> = None;
        for track in self.es_tracks.values() {
            let Some(prev) = track.prev_decode else {
                continue;
            };
            now = Some(match now {
                Some(current)
                    if broadcast_common::clock33::wrapping_forward_distance(current, prev)
                        <= broadcast_common::clock33::WRAP_33BIT_HALF =>
                {
                    prev
                }
                Some(current) => current,
                None => prev,
            });
        }
        now.unwrap_or(ingest)
    }

    /// Reassemble PES on a PMT-declared video/audio PID, checking codec
    /// framing and decode-timestamp monotonicity on each completed unit.
    fn feed_es(&mut self, pid: Pid, ts_packet: &TsPacket<'_>) {
        let mut discontinuity = false;
        if ts_packet.header.has_adaptation()
            && let Some(Ok(af)) = ts_packet.adaptation_field()
        {
            discontinuity = af.discontinuity_indicator;
        }

        let Some(track) = self.es_tracks.get_mut(&pid.value()) else {
            return;
        };
        if discontinuity {
            // A signalled TS-layer discontinuity resets the decode-timestamp
            // baseline (mirrors PtsCheck) — the jump across it is legitimate,
            // not an anomaly. Codec-framing state (any_au/structured) is a
            // content fact and is not reset.
            //
            // Reset only: this packet's payload is still fed below. The
            // discontinuity packet is normally the start of the first PES
            // after the break, so returning here would drop that access unit
            // and leave the first post-break timestamp unchecked (audit
            // MD-W5).
            track.assembler = PesAssembler::new(crate::PES_UNIT_BYTES);
            track.prev_decode = None;
        }

        if ts_packet.header.scrambling != ScramblingControl::NotScrambled {
            return;
        }
        let Some(payload) = ts_packet.payload else {
            return;
        };
        if payload.is_empty() {
            return;
        }

        let continuity = Some(mpeg_ts::unit::Continuity::new(
            ts_packet.header.continuity_counter,
            discontinuity,
        ));
        track
            .assembler
            .feed(ts_packet.header.pusi, payload, continuity);
        let units: Vec<Vec<u8>> = core::iter::from_fn(|| track.assembler.pop()).collect();
        let damages = track.assembler.take_damage();
        if !damages.is_empty() {
            track.pes_damaged = true;
            self.pes_damage_total = self
                .pes_damage_total
                .saturating_add(u64::try_from(damages.len()).unwrap_or(u64::MAX));
        }
        for pes_bytes in units {
            self.process_es_unit(pid, &pes_bytes);
        }
    }

    /// Check one reassembled PES unit's ES-payload framing and decode
    /// timestamp against the tracked PID's running state.
    fn process_es_unit(&mut self, pid: Pid, pes_bytes: &[u8]) {
        let Ok(pes) = PesPacket::parse(pes_bytes) else {
            return;
        };
        let Some(track) = self.es_tracks.get_mut(&pid.value()) else {
            return;
        };
        track.any_au = true;
        match track.kind {
            EsKind::Video => {
                if iter_annexb_nals(pes.payload).next().is_some() {
                    track.structured = true;
                }
            }
            EsKind::AudioAdts => {
                if has_adts_sync(pes.payload) {
                    track.structured = true;
                }
            }
        }

        let Some(header) = pes.header else {
            return;
        };
        let (raw, present) = match (header.dts, header.pts) {
            (Some(dts), _) => (dts.ticks(), true),
            (None, Some(pts)) => (pts.ticks(), true),
            (None, None) => (0, false),
        };
        if !present {
            return;
        }

        if let Some(prev) = track.prev_decode {
            let delta = broadcast_common::clock33::wrapping_forward_distance(prev, raw);
            if delta != 0 && delta > PTS_WRAP_MIDPOINT {
                track.decode_anomaly = true;
                self.pts_dts_anomalies_total += 1;
            }
        }
        track.prev_decode = Some(raw);
    }

    /// A typed, `no_std` copy of every accumulated figure — what the
    /// Prometheus exposition (`render_metrics`, feature `metrics`) publishes.
    #[must_use]
    pub fn snapshot(&self) -> WatchSnapshot {
        let conformance_stats = self.conformance.stats();
        let resync_stats = self.resync.stats();
        WatchSnapshot {
            packets: conformance_stats.packets,
            datagrams: self.datagrams_total,
            resync_events: resync_stats.resyncs,
            dropped_bytes: resync_stats.dropped_bytes,
            in_sync: conformance_stats.in_sync,
            conformance: self
                .conformance
                .indicator_counts()
                .into_iter()
                .map(|c| ConformanceSample {
                    indicator: c.indicator,
                    priority: c.priority,
                    clause: c.clause,
                    count: c.count,
                })
                .collect(),
            scte35_events: self.scte35_events_total,
            scte35_open: self
                .scte35_tracks
                .values()
                .map(|t| u64::try_from(t.open_count()).unwrap_or(u64::MAX))
                .sum(),
            scte35_in_future: self.scte35_in_future_total,
            scte35_in_past: self.scte35_in_past_total,
            scte35_immediate: self.scte35_immediate_total,
            pts_dts_anomalies: self.pts_dts_anomalies_total,
            codec_signalling: self
                .es_tracks
                .iter()
                .filter(|(_, t)| t.any_au)
                .map(|(&pid, t)| PidFlag {
                    pid: Pid::from_wire_masked(pid),
                    set: !t.structured,
                })
                .collect(),
            pts_dts_anomaly: self
                .es_tracks
                .iter()
                .filter(|(_, t)| t.prev_decode.is_some())
                .map(|(&pid, t)| PidFlag {
                    pid: Pid::from_wire_masked(pid),
                    set: t.decode_anomaly,
                })
                .collect(),
            pes_damage: self.pes_damage_total,
            pes_damaged: self
                .es_tracks
                .iter()
                .filter(|(_, t)| t.pes_damaged)
                .map(|(&pid, _)| PidFlag {
                    pid: Pid::from_wire_masked(pid),
                    set: true,
                })
                .collect(),
            last_packet_clock_seconds: self.last_clock.as_secs_f64(),
            hls_reload_reloads: self.hls_reload.reloads(),
            hls_reload_findings: self.hls_reload.findings_total(),
            hls_reload_rule_findings: self
                .hls_reload_rule_counts
                .iter()
                .map(|(rule, &count)| (rule.clone(), count))
                .collect(),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    pub(crate) fn test_si_gate_capacity() -> WatchLimits {
        const KEYS: core::num::NonZeroUsize = match core::num::NonZeroUsize::new(65_536) {
            Some(n) => n,
            None => core::num::NonZeroUsize::MIN,
        };
        WatchLimits::for_profile(broadcast_core::Profile::Headend)
            .with_si_gate_capacity(KEYS)
            .with_conformance_keys(KEYS)
            .with_scte35(
                scte35_splice::TrackerLimits::for_profile(broadcast_core::Profile::Headend)
                    .with_max_open_events(match core::num::NonZeroUsize::new(1024) {
                        Some(n) => n,
                        None => core::num::NonZeroUsize::MIN,
                    }),
            )
    }

    use super::*;
    use alloc::string::String;
    use mpeg_ts::ts::{AdaptationFieldControl, ContinuityCounter, ScramblingControl};

    #[cfg(feature = "metrics")]
    /// Parse Prometheus text into (family -> (help, type)) and
    /// (series -> value), where a series key is `name` plus its labels sorted.
    /// `# clauses:` comment lines (a media-doctor extension the exporter does
    /// not emit) are ignored.
    pub(crate) fn parse_exposition(
        text: &str,
    ) -> (BTreeMap<String, (String, String)>, BTreeMap<String, f64>) {
        let mut meta: BTreeMap<String, (String, String)> = BTreeMap::new();
        let mut series = BTreeMap::new();
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("# HELP ") {
                let (name, help) = rest.split_once(' ').unwrap();
                meta.entry(name.into()).or_default().0 = help.into();
            } else if let Some(rest) = line.strip_prefix("# TYPE ") {
                let (name, ty) = rest.split_once(' ').unwrap();
                meta.entry(name.into()).or_default().1 = ty.into();
            } else if line.starts_with('#') || line.is_empty() {
                continue;
            } else {
                let (key, value) = line.rsplit_once(' ').unwrap();
                let key = match key.split_once('{') {
                    Some((name, labels)) => {
                        let mut l: Vec<&str> = labels.trim_end_matches('}').split("\",").collect();
                        l.sort_unstable();
                        alloc::format!("{name}{{{}}}", l.join("\","))
                    }
                    None => key.into(),
                };
                series.insert(key, value.parse::<f64>().unwrap());
            }
        }
        (meta, series)
    }

    #[cfg(feature = "metrics")]
    /// Drop the `# HELP`/`# TYPE` entries of families that have no sample —
    /// the exporter writes a family's headers only together with a sample, an accepted difference from the old hand-written renderer.
    pub(crate) fn drop_header_only_families(
        meta: &mut BTreeMap<String, (String, String)>,
        series: &BTreeMap<String, f64>,
    ) {
        meta.retain(|name, _| series.keys().any(|k| family_of(k) == name));
    }

    #[cfg(feature = "metrics")]
    /// The family a series key belongs to (`name{labels}` -> `name`).
    fn family_of(series_key: &str) -> &str {
        series_key
            .split_once('{')
            .map_or(series_key, |(name, _)| name)
    }

    /// Render `state` as Prometheus-style `name value` lines. With the
    /// `metrics` feature this is the real exporter exposition; without it a
    /// minimal test-only rendering of [`WatchState::snapshot`] in the same
    /// line shape, so every WatchState behaviour test below still runs (and
    /// asserts the same figures) under `--no-default-features --features std`.
    #[cfg(feature = "metrics")]
    fn render(state: &WatchState) -> String {
        crate::watch_metrics::render(state)
    }

    #[cfg(not(feature = "metrics"))]
    fn render(state: &WatchState) -> String {
        use core::fmt::Write as _;
        let s = state.snapshot();
        let mut out = String::new();
        let _ = writeln!(out, "media_doctor_packets_total {}", s.packets);
        let _ = writeln!(out, "media_doctor_datagrams_total {}", s.datagrams);
        let _ = writeln!(out, "media_doctor_resync_events_total {}", s.resync_events);
        let _ = writeln!(out, "media_doctor_dropped_bytes_total {}", s.dropped_bytes);
        let _ = writeln!(
            out,
            "media_doctor_conformance_in_sync {}",
            u8::from(s.in_sync)
        );
        for c in &s.conformance {
            let _ = writeln!(
                out,
                "media_doctor_conformance_events_total{{indicator=\"{}\",priority=\"{}\"}} {}",
                c.indicator, c.priority, c.count
            );
        }
        let _ = writeln!(out, "media_doctor_scte35_events_total {}", s.scte35_events);
        let _ = writeln!(out, "media_doctor_scte35_open_events {}", s.scte35_open);
        let _ = writeln!(
            out,
            "media_doctor_scte35_cues_total{{timing=\"in_future\"}} {}",
            s.scte35_in_future
        );
        let _ = writeln!(
            out,
            "media_doctor_scte35_cues_total{{timing=\"in_past\"}} {}",
            s.scte35_in_past
        );
        let _ = writeln!(
            out,
            "media_doctor_scte35_cues_total{{timing=\"immediate\"}} {}",
            s.scte35_immediate
        );
        let _ = writeln!(
            out,
            "media_doctor_pts_dts_anomalies_total {}",
            s.pts_dts_anomalies
        );
        for f in &s.codec_signalling {
            let _ = writeln!(
                out,
                "media_doctor_codec_signalling_mismatch{{pid=\"0x{:04X}\"}} {}",
                f.pid,
                u8::from(f.set)
            );
        }
        for f in &s.pts_dts_anomaly {
            let _ = writeln!(
                out,
                "media_doctor_pts_dts_anomaly{{pid=\"0x{:04X}\"}} {}",
                f.pid,
                u8::from(f.set)
            );
        }
        let _ = writeln!(
            out,
            "media_doctor_last_packet_clock_seconds {}",
            s.last_packet_clock_seconds
        );
        out
    }

    #[test]
    fn empty_state_exposes_every_unlabelled_family_before_any_datagram() {
        let text = render(&WatchState::new(test_si_gate_capacity()));
        for name in [
            "media_doctor_packets_total",
            "media_doctor_datagrams_total",
            "media_doctor_resync_events_total",
            "media_doctor_dropped_bytes_total",
            "media_doctor_conformance_in_sync",
            "media_doctor_scte35_events_total",
            "media_doctor_scte35_open_events",
            "media_doctor_pts_dts_anomalies_total",
            "media_doctor_last_packet_clock_seconds",
        ] {
            assert!(
                metric_value(&text, name).is_some(),
                "family {name} missing on a fresh state:\n{text}"
            );
        }
    }

    /// PMT PID every synthetic PMT fixture is carried on.
    const PAT_PMT_PID: Pid = Pid::from_const(0x0100);
    /// Elementary PID the synthetic fixtures declare.
    const SHARED_PID: Pid = Pid::from_const(0x0101);
    /// SCTE-35 cue PID the synthetic fixtures declare.
    const CUE_PID: Pid = Pid::from_const(0x0102);
    /// An unrelated elementary PID, used where a program must stop
    /// referencing `SHARED_PID`.
    const OTHER_PID: Pid = Pid::from_const(0x0103);

    /// PMT declaring one H.264 video PID.
    const SINGLE_H264_PMT: u8 = 0;
    /// PMT declaring one AAC-ADTS PID.
    const SINGLE_AAC_PMT: u8 = 1;
    /// PMT declaring an H.264 PID and an SCTE-35 cue PID.
    const WITH_CUE_PMT: u8 = 2;

    /// Advance the resynchroniser past its lock threshold with null packets,
    /// then declare the synthetic PMT PID with a real PAT so `SiDemux` will
    /// forward that PID's sections.
    fn lock_stride(
        state: &mut WatchState,
        feed: &mut impl FnMut(&mut WatchState, &[u8; TS_PACKET_SIZE]),
    ) {
        use broadcast_core::Serialize;
        use dvb_si::tables::pat::{PatEntry, PatSection};
        let pat = PatSection::new(1, 0, true, 0, 0, alloc::vec![PatEntry::new(1, PAT_PMT_PID)]);
        let mut pat_bytes = alloc::vec![0u8; pat.serialized_len()];
        let n = pat.serialize_into(&mut pat_bytes).expect("serialize PAT");
        pat_bytes.truncate(n);
        feed(
            state,
            &section_packet(dvb_si::tables::pat::PID, 0, &pat_bytes),
        );
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS {
            let mut null = [0xFFu8; TS_PACKET_SIZE];
            let header = mpeg_ts::ts::TsHeader {
                tei: false,
                pusi: false,
                pid: mpeg_ts::pid::well_known::NULL,
                scrambling: ScramblingControl::NotScrambled,
                adaptation_field_control: AdaptationFieldControl::PayloadOnly,
                continuity_counter: ContinuityCounter::try_new(0).expect("4-bit counter"),
            };
            header.serialize_into(&mut null).unwrap();
            feed(state, &null);
        }
    }

    /// A PAT section packet listing `programs`, at `version`.
    fn pat_packet(programs: &[u16], version: u8) -> [u8; TS_PACKET_SIZE] {
        use broadcast_core::Serialize;
        use dvb_si::tables::pat::{PatEntry, PatSection};
        let pat = PatSection::new(
            1,
            version,
            true,
            0,
            0,
            programs
                .iter()
                .map(|&program_number| PatEntry::new(program_number, PAT_PMT_PID))
                .collect(),
        );
        let mut bytes = alloc::vec![0u8; pat.serialized_len()];
        let n = pat.serialize_into(&mut bytes).expect("serialize PAT");
        bytes.truncate(n);
        section_packet(dvb_si::tables::pat::PID, version, &bytes)
    }

    /// A section-bearing TS packet.
    fn section_packet(pid: Pid, cc: u8, section: &[u8]) -> [u8; TS_PACKET_SIZE] {
        use mpeg_ts::ts::TsHeader;
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        let header = TsHeader {
            tei: false,
            pusi: true,
            pid,
            scrambling: ScramblingControl::NotScrambled,
            adaptation_field_control: AdaptationFieldControl::PayloadOnly,
            continuity_counter: ContinuityCounter::from_wire_masked(cc & 0x0F),
        };
        header.serialize_into(&mut pkt).unwrap();
        pkt[4] = 0x00; // pointer_field
        pkt[5..5 + section.len()].copy_from_slice(section);
        pkt
    }

    /// Build a `(elementary_pid, stream_type)` declaration from one of the
    /// `SINGLE_*`/`WITH_CUE_PMT` shapes.
    fn pmt_shape(shape: u8) -> alloc::vec::Vec<(Pid, StreamType)> {
        match shape {
            SINGLE_H264_PMT => alloc::vec![(SHARED_PID, StreamType::H264)],
            SINGLE_AAC_PMT => alloc::vec![(SHARED_PID, StreamType::AacAdts)],
            WITH_CUE_PMT => alloc::vec![
                (SHARED_PID, StreamType::H264),
                (CUE_PID, StreamType::Scte35),
            ],
            other => panic!("unknown PMT shape {other}"),
        }
    }

    /// A PMT section packet for program 1, version `version`, declaring
    /// `shape`.
    fn pmt_section_packet(shape: u8, pmt_pid: Pid, version: u8, cc: &[u8]) -> [u8; TS_PACKET_SIZE] {
        use broadcast_core::Serialize;
        use dvb_si::descriptors::any::DescriptorLoop;
        use dvb_si::tables::pmt::{PmtSection, PmtStream};
        let streams: alloc::vec::Vec<PmtStream<'_>> = pmt_shape(shape)
            .into_iter()
            .map(|(pid, stream_type)| PmtStream::new(stream_type, pid, DescriptorLoop::new(&[])))
            .collect();
        let pmt = PmtSection::new(
            1,
            dvb_si::tables::SectionVersion::new(version, true, 0, 0),
            streams
                .first()
                .map(|s| s.elementary_pid)
                .unwrap_or(mpeg_ts::pid::well_known::NULL),
            DescriptorLoop::new(&[]),
            streams,
        );
        let mut bytes = alloc::vec![0u8; pmt.serialized_len()];
        let n = pmt.serialize_into(&mut bytes).expect("serialize PMT");
        bytes.truncate(n);
        section_packet(pmt_pid, cc.first().copied().unwrap_or(0), &bytes)
    }

    /// A PMT section packet for a specific `program_number`.
    fn pmt_section_packet_for_program(
        program_number: u16,
        pmt_pid: Pid,
        version: u8,
        elem_pid: Pid,
        cc: &[u8],
    ) -> [u8; TS_PACKET_SIZE] {
        use broadcast_core::Serialize;
        use dvb_si::descriptors::any::DescriptorLoop;
        use dvb_si::tables::pmt::{PmtSection, PmtStream};
        let pmt = PmtSection::new(
            program_number,
            dvb_si::tables::SectionVersion::new(version, true, 0, 0),
            elem_pid,
            DescriptorLoop::new(&[]),
            alloc::vec![PmtStream::new(
                StreamType::H264,
                elem_pid,
                DescriptorLoop::new(&[])
            )],
        );
        let mut bytes = alloc::vec![0u8; pmt.serialized_len()];
        let n = pmt.serialize_into(&mut bytes).expect("serialize PMT");
        bytes.truncate(n);
        section_packet(pmt_pid, cc.first().copied().unwrap_or(0), &bytes)
    }

    /// A PES packet carrying `payload` on `pid`, wrapped in one TS packet.
    fn pes_packet(pid: Pid, cc: u8, stream_id: u8, payload: &[u8]) -> [u8; TS_PACKET_SIZE] {
        use mpeg_ts::ts::TsHeader;
        let pes_len = 9 + payload.len();
        let mut pes = alloc::vec![0x00, 0x00, 0x01, stream_id];
        pes.extend_from_slice(&((pes_len - 6) as u16).to_be_bytes());
        pes.push(0x80);
        pes.push(0x00); // no PTS/DTS
        pes.push(0x00);
        pes.extend_from_slice(payload);
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        let header = TsHeader {
            tei: false,
            pusi: true,
            pid,
            scrambling: ScramblingControl::NotScrambled,
            adaptation_field_control: AdaptationFieldControl::PayloadOnly,
            continuity_counter: ContinuityCounter::from_wire_masked(cc & 0x0F),
        };
        header.serialize_into(&mut pkt).unwrap();
        pkt[4..4 + pes.len()].copy_from_slice(&pes);
        pkt
    }

    /// A PES packet on `pid` whose payload is an Annex B access unit (a NAL
    /// start code), i.e. video framing.
    fn video_packet(pid: Pid, cc: u8) -> [u8; TS_PACKET_SIZE] {
        pes_packet(pid, cc, 0xE0, &[0x00, 0x00, 0x00, 0x01, 0x65, 0xAA])
    }

    /// A PES packet on `pid` whose payload is an ADTS frame, i.e. audio
    /// framing.
    fn adts_packet(pid: Pid, cc: u8) -> [u8; TS_PACKET_SIZE] {
        pes_packet(pid, cc, 0xC0, &[0xFF, 0xF1, 0x50, 0x80, 0x00, 0xE0, 0xFC])
    }

    /// A `splice_info_section` with a `splice_insert` on `pid`.
    fn scte35_packet(pid: Pid, event_id: u32, out: bool) -> [u8; TS_PACKET_SIZE] {
        use broadcast_core::Serialize;
        use scte35_splice::SpliceInfoSection;
        use scte35_splice::commands::{AnyCommand, SpliceInsert};
        use scte35_splice::descriptor_loop::SpliceDescriptorLoop;
        let sis = SpliceInfoSection::new_clear(
            AnyCommand::SpliceInsert(SpliceInsert {
                splice_event_id: event_id,
                out_of_network_indicator: out,
                mode: scte35_splice::commands::SpliceMode::Program(
                    scte35_splice::commands::ProgramSplice::Immediate,
                ),
                ..SpliceInsert::default()
            }),
            SpliceDescriptorLoop::new(&[]),
        );
        let mut bytes = alloc::vec![0u8; sis.serialized_len()];
        let n = sis.serialize_into(&mut bytes).expect("serialize SCTE-35");
        bytes.truncate(n);
        section_packet(pid, 0, &bytes)
    }

    /// Read a committed real-capture fixture from the workspace `fixtures/`
    /// directory (shared across crates, one level up from this crate root).
    /// Split `bytes` into fixed-size chunks, simulating UDP datagrams without
    /// opening a socket. The last chunk may be shorter.
    fn chunks(bytes: &[u8], size: usize) -> Vec<&[u8]> {
        bytes.chunks(size).collect()
    }

    /// The exit-gate test: feed a real broadcast capture
    /// (`fixtures/ts/m6-single.ts`, exactly 1264 whole 188-byte packets)
    /// chunked into 1316-byte pieces (the common "7 TS packets per UDP
    /// payload" convention) as if it arrived over UDP, and check the
    /// resulting Prometheus exposition text against fully-known-in-advance
    /// facts about the fixture.
    #[test]
    fn watches_real_fixture_and_produces_sane_metrics() {
        let bytes = test_fixtures::read("ts/m6-single.ts");
        assert_eq!(
            bytes.len() % TS_PACKET_SIZE,
            0,
            "fixture must be whole TS packets"
        );
        let expected_packets = bytes.len() / TS_PACKET_SIZE;

        let mut state = WatchState::new(test_si_gate_capacity());
        let mut clock = Duration::ZERO;
        for datagram in chunks(&bytes, 7 * TS_PACKET_SIZE) {
            state.feed_datagram(datagram, clock);
            clock += Duration::from_millis(1);
        }

        let text = render(&state);

        // Every packet in a whole-packet-count real capture, split on exact
        // TS_PACKET_SIZE multiples, must come out the other end — the
        // resync must not drop or duplicate a single one.
        assert_eq!(
            metric_value(&text, "media_doctor_packets_total"),
            Some(expected_packets as f64),
            "packets_total must match the fixture's real packet count:\n{text}"
        );
        assert_eq!(
            metric_value(&text, "media_doctor_datagrams_total"),
            Some(chunks(&bytes, 7 * TS_PACKET_SIZE).len() as f64)
        );
        // A clean, real, exactly-188-aligned capture fed in exact 7-packet
        // chunks must never need a resync.
        assert_eq!(
            metric_value(&text, "media_doctor_resync_events_total"),
            Some(0.0)
        );
        assert_eq!(
            metric_value(&text, "media_doctor_dropped_bytes_total"),
            Some(0.0)
        );

        // The TR 101 290 monitor must have actually run (packets fed).
        assert!(text.contains("media_doctor_conformance_in_sync"));

        // The metrics text must be non-empty and contain the documented
        // metric family names (a scrape-shape smoke test).
        for name in [
            "media_doctor_packets_total",
            "media_doctor_datagrams_total",
            "media_doctor_scte35_events_total",
            "media_doctor_scte35_open_events",
            "media_doctor_pts_dts_anomalies_total",
            "media_doctor_last_packet_clock_seconds",
        ] {
            assert!(
                text.contains(name),
                "missing metric family {name} in:\n{text}"
            );
        }
    }

    /// A datagram that doesn't start on a packet boundary (leading garbage
    /// before the first sync byte) must still resync and recover packets,
    /// and the resync must be visible in the metrics.
    #[test]
    fn misaligned_datagram_resyncs_and_still_counts_packets() {
        let bytes = test_fixtures::read("ts/m6-single.ts");
        let mut misaligned = alloc::vec![0xAAu8; 37];
        misaligned.extend_from_slice(&bytes[..20 * TS_PACKET_SIZE]);

        let mut state = WatchState::new(test_si_gate_capacity());
        state.feed_datagram(&misaligned, Duration::ZERO);
        let text = render(&state);

        // 20 real packets in, minus whatever partial tail didn't complete a
        // full packet after the 37-byte offset -- most must still come out.
        let packets = metric_value(&text, "media_doctor_packets_total").unwrap();
        assert!(
            packets >= 15.0,
            "expected the resynchroniser to recover most of the 20 fed packets, got {packets}"
        );
        assert_eq!(
            metric_value(&text, "media_doctor_dropped_bytes_total"),
            Some(37.0),
            "the 37 leading garbage bytes must be counted as dropped"
        );
    }

    /// Garbage input must never panic, and must report an honestly empty
    /// snapshot.
    #[test]
    fn garbage_datagram_never_panics() {
        let mut state = WatchState::new(test_si_gate_capacity());
        state.feed_datagram(&[0u8; 4096], Duration::ZERO);
        let text = render(&state);
        assert_eq!(metric_value(&text, "media_doctor_packets_total"), Some(0.0));
    }

    /// End-to-end SCTE-35 pipeline: PAT -> PMT (declaring stream_type 0x86 on
    /// a PID) -> a real `splice_info_section` built by scte35-splice's own
    /// serializer, fed as a sequence of "datagrams" (one TS packet each).
    /// None of the committed real captures declare an SCTE-35 stream in
    /// their PMT (see `demo/src/lib.rs`'s equivalent test), so this
    /// synthesizes the PMT-declared-PID scenario while keeping every
    /// section spec-correct by construction.
    #[test]
    fn scte35_declared_in_pmt_is_reassembled_and_counted() {
        use broadcast_common::clock33::Clock33;
        use broadcast_core::Serialize;
        use dvb_si::descriptors::DescriptorLoop;
        use dvb_si::tables::pat::{PatEntry, PatSection};
        use dvb_si::tables::pmt::{PmtSection, PmtStream};
        use mpeg_ts::pid::well_known as wk;
        use mpeg_ts::ts::TsHeader;
        use scte35_splice::SpliceInfoSection;
        use scte35_splice::commands::{AnyCommand, ProgramSplice, SpliceInsert, SpliceMode};
        use scte35_splice::descriptor_loop::SpliceDescriptorLoop;
        use scte35_splice::time::SpliceTime;

        const PMT_PID: Pid = Pid::from_const(0x0100);
        const SCTE35_PID: Pid = Pid::from_const(0x0101);
        const VIDEO_PID: Pid = Pid::from_const(0x0103);

        /// A section-bearing TS packet with an explicit continuity counter.
        fn ts_packet(pid: Pid, cc: u8, section: &[u8]) -> [u8; TS_PACKET_SIZE] {
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            let header = TsHeader {
                tei: false,
                pusi: true,
                pid,
                scrambling: ScramblingControl::NotScrambled,
                adaptation_field_control: AdaptationFieldControl::PayloadOnly,
                continuity_counter: ContinuityCounter::from_wire_masked(cc & 0x0F),
            };
            header.serialize_into(&mut pkt).unwrap();
            pkt[4] = 0x00; // pointer_field
            pkt[5..5 + section.len()].copy_from_slice(section);
            pkt
        }

        /// A single-packet PES (no pointer_field) at the start of the payload.
        fn pes_ts_packet(pid: Pid, cc: u8, pes: &[u8]) -> [u8; TS_PACKET_SIZE] {
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            let header = TsHeader {
                tei: false,
                pusi: true,
                pid,
                scrambling: ScramblingControl::NotScrambled,
                adaptation_field_control: AdaptationFieldControl::PayloadOnly,
                continuity_counter: ContinuityCounter::from_wire_masked(cc & 0x0F),
            };
            header.serialize_into(&mut pkt).unwrap();
            pkt[4..4 + pes.len()].copy_from_slice(pes);
            pkt
        }

        /// A PES with one PTS (`pts_dts_flags = 10`) so `feed_es` records a
        /// decode timestamp for `reference_now`.
        fn video_pes_with_pts(pts: u64, payload: &[u8]) -> alloc::vec::Vec<u8> {
            const HDR_LEN: usize = 5;
            let pes_len = 9 + HDR_LEN + payload.len();
            let mut pes = alloc::vec![0x00, 0x00, 0x01, 0xE0];
            pes.extend_from_slice(&((pes_len - 6) as u16).to_be_bytes());
            pes.push(0x80); // flags1: marker + no special flags
            pes.push(0x80); // flags2: PTS_DTS_flags = 10
            pes.push(HDR_LEN as u8);
            pes.extend_from_slice(&mpeg_pes::Pts::try_new(pts).unwrap().to_field_bytes());
            pes.extend_from_slice(payload);
            pes
        }

        /// A `splice_insert` section with the given event id and splice mode.
        fn splice_insert_section(event_id: u32, mode: SpliceMode) -> alloc::vec::Vec<u8> {
            let sis = SpliceInfoSection::new_clear(
                AnyCommand::SpliceInsert(SpliceInsert {
                    splice_event_id: event_id,
                    out_of_network_indicator: true,
                    mode,
                    ..SpliceInsert::default()
                }),
                SpliceDescriptorLoop::new(&[]),
            );
            sis.try_to_bytes().unwrap()
        }

        let pat = PatSection::new(1, 0, true, 0, 0, alloc::vec![PatEntry::new(1, PMT_PID)]);
        let mut pat_bytes = alloc::vec![0u8; pat.serialized_len()];
        pat.serialize_into(&mut pat_bytes).unwrap();

        let pmt = PmtSection::new(
            1,
            dvb_si::tables::SectionVersion::new(0, true, 0, 0),
            wk::NULL,
            DescriptorLoop::new(&[]),
            alloc::vec![
                PmtStream::new(StreamType::Scte35, SCTE35_PID, DescriptorLoop::new(&[])),
                PmtStream::new(StreamType::H264, VIDEO_PID, DescriptorLoop::new(&[])),
            ],
        );
        let mut pmt_bytes = alloc::vec![0u8; pmt.serialized_len()];
        pmt.serialize_into(&mut pmt_bytes).unwrap();

        // A prior video decode timestamp at 10 s sets the reference "now";
        // the three cues classify against it: no time -> immediate, +1 s ->
        // in_future, -1 s -> in_past. `PesAssembler` completes a unit only
        // when the *next* PUSI arrives, so two video PES packets are fed: the
        // second flushes the first, whose PTS becomes `prev_decode`.
        let video_pes = video_pes_with_pts(900_000, &[0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x00]);
        let video_pes_next =
            video_pes_with_pts(930_000, &[0x00, 0x00, 0x01, 0x41, 0x9A, 0x00, 0x00]);
        let immediate = splice_insert_section(42, SpliceMode::Program(ProgramSplice::Immediate));
        let future = splice_insert_section(
            43,
            SpliceMode::Program(ProgramSplice::At(SpliceTime::at(
                Clock33::try_new(1_000_000).expect("within the 33-bit clock"),
            ))),
        );
        let past = splice_insert_section(
            44,
            SpliceMode::Program(ProgramSplice::At(SpliceTime::at(
                Clock33::try_new(800_000).expect("within the 33-bit clock"),
            ))),
        );

        let mut state = WatchState::new(test_si_gate_capacity());
        let mut clock = Duration::ZERO;
        // mpeg_ts::resync::TsResync (the same resynchroniser feed_datagram
        // uses) only declares packet-stride lock once it has seen
        // `LOCK_CONFIRMATIONS` (5) consecutive sync bytes at that stride —
        // exactly like a real live probe needs a few clean packets before it
        // starts trusting the byte stream. Two null-PID filler packets after
        // the seven meaningful ones bring the total past 5, so lock is
        // reached and every packet is emitted within this test.
        for packet in [
            ts_packet(wk::PAT, 0, &pat_bytes),
            ts_packet(PMT_PID, 0, &pmt_bytes),
            pes_ts_packet(VIDEO_PID, 0, &video_pes),
            pes_ts_packet(VIDEO_PID, 1, &video_pes_next),
            ts_packet(SCTE35_PID, 0, &immediate),
            ts_packet(SCTE35_PID, 1, &future),
            ts_packet(SCTE35_PID, 2, &past),
            ts_packet(wk::NULL, 0, &[]),
            ts_packet(wk::NULL, 1, &[]),
        ] {
            state.feed_datagram(&packet, clock);
            clock += Duration::from_millis(1);
        }

        let text = render(&state);
        assert_eq!(
            metric_value(&text, "media_doctor_scte35_events_total"),
            Some(3.0)
        );
        let immediate_count = labelled_metric_value(
            &text,
            "media_doctor_scte35_cues_total",
            "timing=\"immediate\"",
        );
        let future_count = labelled_metric_value(
            &text,
            "media_doctor_scte35_cues_total",
            "timing=\"in_future\"",
        );
        let past_count = labelled_metric_value(
            &text,
            "media_doctor_scte35_cues_total",
            "timing=\"in_past\"",
        );
        assert_eq!(immediate_count, Some(1.0), "immediate cue counter:\n{text}");
        assert_eq!(future_count, Some(1.0), "in-future cue counter:\n{text}");
        assert_eq!(past_count, Some(1.0), "in-past cue counter:\n{text}");
        assert_eq!(
            immediate_count.unwrap() + future_count.unwrap() + past_count.unwrap(),
            3.0,
            "every cue must land in exactly one timing bucket",
        );
        assert_eq!(
            metric_value(&text, "media_doctor_scte35_open_events"),
            Some(3.0),
            "three unmatched 'out' cues show as open:\n{text}"
        );
    }

    /// Audit MD-W3, `watch` side: an auto-return "out" (`break_duration`
    /// with `auto_return = true`) closes at its own duration, and a matched
    /// out->in pair closes too, so neither leaves an entry behind. The
    /// open-events gauge must read 0, and repeatedly cycling both kinds of
    /// event must not grow the per-PID map.
    ///
    /// Before the fix the map held one entry per `splice_event_id` for the
    /// life of the process, and an auto-return out was counted as open
    /// forever (`media_doctor_scte35_open_events` only ever grew).
    #[test]
    fn scte35_auto_return_and_matched_pairs_do_not_stay_open() {
        use broadcast_core::Serialize;
        use dvb_si::descriptors::DescriptorLoop;
        use dvb_si::tables::pat::{PatEntry, PatSection};
        use dvb_si::tables::pmt::{PmtSection, PmtStream};
        use mpeg_ts::pid::well_known as wk;
        use mpeg_ts::ts::TsHeader;
        use scte35_splice::SpliceInfoSection;
        use scte35_splice::commands::{AnyCommand, SpliceInsert};
        use scte35_splice::descriptor_loop::SpliceDescriptorLoop;
        use scte35_splice::time::BreakDuration;

        const PMT_PID: Pid = Pid::from_const(0x0100);
        const SCTE35_PID: Pid = Pid::from_const(0x0101);
        const CYCLES: u32 = 20;

        fn ts_packet(pid: Pid, cc: u8, section: &[u8]) -> [u8; TS_PACKET_SIZE] {
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            let header = TsHeader {
                tei: false,
                pusi: true,
                pid,
                scrambling: ScramblingControl::NotScrambled,
                adaptation_field_control: AdaptationFieldControl::PayloadOnly,
                continuity_counter: ContinuityCounter::from_wire_masked(cc & 0x0F),
            };
            header.serialize_into(&mut pkt).unwrap();
            pkt[4] = 0x00; // pointer_field
            pkt[5..5 + section.len()].copy_from_slice(section);
            pkt
        }

        fn section(event_id: u32, out: bool, auto_return: Option<bool>) -> alloc::vec::Vec<u8> {
            SpliceInfoSection::new_clear(
                AnyCommand::SpliceInsert(SpliceInsert {
                    splice_event_id: event_id,
                    out_of_network_indicator: out,
                    mode: scte35_splice::commands::SpliceMode::Program(
                        scte35_splice::commands::ProgramSplice::Immediate,
                    ),
                    break_duration: auto_return
                        .map(|auto_return| BreakDuration::new(auto_return, 90_000)),
                    ..SpliceInsert::default()
                }),
                SpliceDescriptorLoop::new(&[]),
            )
            .try_to_bytes()
            .unwrap()
        }

        let pat = PatSection::new(1, 0, true, 0, 0, alloc::vec![PatEntry::new(1, PMT_PID)]);
        let mut pat_bytes = alloc::vec![0u8; pat.serialized_len()];
        pat.serialize_into(&mut pat_bytes).unwrap();

        let pmt = PmtSection::new(
            1,
            dvb_si::tables::SectionVersion::new(0, true, 0, 0),
            wk::NULL,
            DescriptorLoop::new(&[]),
            alloc::vec![PmtStream::new(
                StreamType::Scte35,
                SCTE35_PID,
                DescriptorLoop::new(&[])
            )],
        );
        let mut pmt_bytes = alloc::vec![0u8; pmt.serialized_len()];
        pmt.serialize_into(&mut pmt_bytes).unwrap();

        let mut state = WatchState::new(test_si_gate_capacity());
        let mut clock = Duration::ZERO;
        let mut cc = 0u8;
        let mut feed = |state: &mut WatchState, pid: Pid, sec: &[u8], clock: &mut Duration| {
            state.feed_datagram(&ts_packet(pid, cc, sec), *clock);
            *clock += Duration::from_millis(1);
            cc = cc.wrapping_add(1) & 0x0F;
        };

        // Lock needs 5 consecutive sync bytes at the stride first.
        for _ in 0..5 {
            state.feed_datagram(&ts_packet(wk::NULL, 0, &[]), clock);
            clock += Duration::from_millis(1);
        }
        feed(&mut state, wk::PAT, &pat_bytes, &mut clock);
        feed(&mut state, PMT_PID, &pmt_bytes, &mut clock);

        for cycle in 0..CYCLES {
            // A distinct auto-return break per cycle: each must close itself.
            feed(
                &mut state,
                SCTE35_PID,
                &section(1000 + cycle, true, Some(true)),
                &mut clock,
            );
            // A distinct explicit out/in pair per cycle: each must close.
            let event_id = 2000 + cycle;
            feed(
                &mut state,
                SCTE35_PID,
                &section(event_id, true, None),
                &mut clock,
            );
            feed(
                &mut state,
                SCTE35_PID,
                &section(event_id, false, None),
                &mut clock,
            );
        }

        let text = render(&state);
        assert_eq!(
            metric_value(&text, "media_doctor_scte35_events_total"),
            Some(f64::from(CYCLES * 3)),
            "every section must be counted:
{text}",
        );
        assert_eq!(
            metric_value(&text, "media_doctor_scte35_open_events"),
            Some(0.0),
            "auto-return breaks and matched out/in pairs leave nothing open, and the map must not retain closed events:
{text}",
        );
    }

    /// Audit MD-W5, `watch` side: a TS-layer discontinuity resets the
    /// decode-timestamp baseline but must still feed the discontinuity
    /// packet's own payload — that packet normally carries the first PES
    /// after the break, and its timestamp baselines every later comparison.
    #[test]
    fn discontinuity_packet_payload_is_still_fed() {
        use broadcast_core::Serialize;
        use dvb_si::descriptors::DescriptorLoop;
        use dvb_si::tables::pat::{PatEntry, PatSection};
        use dvb_si::tables::pmt::{PmtSection, PmtStream};
        use mpeg_ts::pid::well_known as wk;
        use mpeg_ts::ts::TsHeader;

        const PMT_PID: Pid = Pid::from_const(0x0100);
        const VIDEO_PID: Pid = Pid::from_const(0x0101);

        /// A PES packet with the given PTS (`pts_dts_flags = 10`) — encoded
        /// with `mpeg-pes`'s own field serializer, never a hand-rolled one.
        fn pes_with_pts(stream_id: u8, pts: u64, payload: &[u8]) -> alloc::vec::Vec<u8> {
            const HDR_LEN: usize = 5; // 5-byte PTS, no stuffing
            let pes_len = 9 + HDR_LEN + payload.len();
            let mut pes = alloc::vec![0x00, 0x00, 0x01, stream_id];
            pes.extend_from_slice(&((pes_len - 6) as u16).to_be_bytes());
            pes.push(0x80); // flags1: marker + no special flags
            pes.push(0x80); // flags2: PTS_DTS_flags = 10
            pes.push(HDR_LEN as u8);
            pes.extend_from_slice(&mpeg_pes::Pts::try_new(pts).unwrap().to_field_bytes());
            pes.extend_from_slice(payload);
            pes
        }

        fn ts_packet(pid: Pid, cc: u8, pes: &[u8], discontinuity: bool) -> [u8; TS_PACKET_SIZE] {
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            let header = TsHeader {
                tei: false,
                pusi: true,
                pid,
                scrambling: ScramblingControl::NotScrambled,
                adaptation_field_control: AdaptationFieldControl::AdaptationAndPayload,
                continuity_counter: ContinuityCounter::from_wire_masked(cc & 0x0F),
            };
            header.serialize_into(&mut pkt).unwrap();
            pkt[4] = 1; // adaptation_field_length: flags byte only
            pkt[5] = if discontinuity { 0x80 } else { 0x00 };
            pkt[6..6 + pes.len()].copy_from_slice(pes);
            pkt
        }

        let pat = PatSection::new(1, 0, true, 0, 0, alloc::vec![PatEntry::new(1, PMT_PID)]);
        let mut pat_bytes = alloc::vec![0u8; pat.serialized_len()];
        pat.serialize_into(&mut pat_bytes).unwrap();

        let pmt = PmtSection::new(
            1,
            dvb_si::tables::SectionVersion::new(0, true, 0, 0),
            VIDEO_PID,
            DescriptorLoop::new(&[]),
            alloc::vec![PmtStream::new(
                StreamType::H264,
                VIDEO_PID,
                DescriptorLoop::new(&[])
            )],
        );
        let mut pmt_bytes = alloc::vec![0u8; pmt.serialized_len()];
        pmt.serialize_into(&mut pmt_bytes).unwrap();

        fn section_packet(pid: Pid, cc: u8, section: &[u8]) -> [u8; TS_PACKET_SIZE] {
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            let header = TsHeader {
                tei: false,
                pusi: true,
                pid,
                scrambling: ScramblingControl::NotScrambled,
                adaptation_field_control: AdaptationFieldControl::PayloadOnly,
                continuity_counter: ContinuityCounter::from_wire_masked(cc & 0x0F),
            };
            header.serialize_into(&mut pkt).unwrap();
            pkt[4] = 0x00; // pointer_field
            pkt[5..5 + section.len()].copy_from_slice(section);
            pkt
        }

        let mut state = WatchState::new(test_si_gate_capacity());
        let mut clock = Duration::ZERO;
        // Reach packet-stride lock first.
        for _ in 0..5 {
            let mut null = [0xFFu8; TS_PACKET_SIZE];
            let header = TsHeader {
                tei: false,
                pusi: false,
                pid: wk::NULL,
                scrambling: ScramblingControl::NotScrambled,
                adaptation_field_control: AdaptationFieldControl::PayloadOnly,
                continuity_counter: ContinuityCounter::try_new(0).expect("4-bit counter"),
            };
            header.serialize_into(&mut null).unwrap();
            state.feed_datagram(&null, clock);
            clock += Duration::from_millis(1);
        }
        state.feed_datagram(&section_packet(wk::PAT, 0, &pat_bytes), clock);
        clock += Duration::from_millis(1);
        state.feed_datagram(&section_packet(PMT_PID, 0, &pmt_bytes), clock);
        clock += Duration::from_millis(1);

        // PTS 90_000, then a discontinuity carrying PTS 500_000, then a PTS
        // stepping BACKWARD from it. A PUSI packet completes the PES *before*
        // it, so the discontinuity is placed on the packet that follows a
        // clean 100_000 / 400_000 pair — the reset it performs must still
        // leave its own PTS 400_000 as the baseline for the backward step.
        for (cc, pts, disc) in [
            (0u8, 50_000u64, false),
            (1, 500_000, true),
            (2, 400_000, false),
            (3, 100_000, false),
        ] {
            let pes = pes_with_pts(0xE0, pts, &[0xAA; 16]);
            state.feed_datagram(&ts_packet(VIDEO_PID, cc, &pes, disc), clock);
            clock += Duration::from_millis(1);
        }

        let text = render(&state);
        // Each PES is bounded (`PES_packet_length` set) and completes inside its
        // own packet now that `PesAssembler` closes at the stated length (#5048),
        // so the last PES (100 000, a step back from 400 000) is checked too:
        // 2 anomalies, not 1 (before, the last PES was only delivered by the
        // next PUSI and never flushed here).
        assert_eq!(
            metric_value(&text, "media_doctor_pts_dts_anomalies_total"),
            Some(2.0),
            "the discontinuity packet's PTS must baseline the next comparison, so the backward step after it is reported:
{text}",
        );
    }

    /// Audit MD-W8: a PMT version change rebuilds the program's track set. A
    /// PID that moves from H.264 to AAC must be re-tracked as audio — before
    /// the fix it kept `EsKind::Video` forever and reported
    /// `codec-signalling-mismatch` on every audio access unit.
    #[test]
    fn pmt_version_change_retracks_a_pid_whose_codec_moved() {
        use broadcast_core::Serialize;
        use dvb_si::descriptors::DescriptorLoop;
        use dvb_si::tables::pat::{PatEntry, PatSection};
        use dvb_si::tables::pmt::{PmtSection, PmtStream};
        use mpeg_ts::pid::well_known as wk;
        use mpeg_ts::ts::TsHeader;

        const PMT_PID: Pid = Pid::from_const(0x0100);
        const MIXED_PID: Pid = Pid::from_const(0x0101);

        fn section_packet(pid: Pid, cc: u8, section: &[u8]) -> [u8; TS_PACKET_SIZE] {
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            let header = TsHeader {
                tei: false,
                pusi: true,
                pid,
                scrambling: ScramblingControl::NotScrambled,
                adaptation_field_control: AdaptationFieldControl::PayloadOnly,
                continuity_counter: ContinuityCounter::from_wire_masked(cc & 0x0F),
            };
            header.serialize_into(&mut pkt).unwrap();
            pkt[4] = 0x00; // pointer_field
            pkt[5..5 + section.len()].copy_from_slice(section);
            pkt
        }

        let pat = PatSection::new(1, 0, true, 0, 0, alloc::vec![PatEntry::new(1, PMT_PID)]);
        let mut pat_bytes = alloc::vec![0u8; pat.serialized_len()];
        pat.serialize_into(&mut pat_bytes).unwrap();

        let pmt_for = |version: u8, stream_type: StreamType| -> alloc::vec::Vec<u8> {
            let pmt = PmtSection::new(
                1,
                dvb_si::tables::SectionVersion::new(version, true, 0, 0),
                MIXED_PID,
                DescriptorLoop::new(&[]),
                alloc::vec![PmtStream::new(
                    stream_type,
                    MIXED_PID,
                    DescriptorLoop::new(&[])
                )],
            );
            let mut bytes = alloc::vec![0u8; pmt.serialized_len()];
            pmt.serialize_into(&mut bytes).unwrap();
            bytes
        };

        /// One ADTS access unit (0xFFF… sync) in a PES packet.
        fn audio_pes() -> alloc::vec::Vec<u8> {
            let payload = [0xFFu8, 0xF1, 0x50, 0x80, 0x00, 0xE0, 0xFC];
            let pes_len = 9 + payload.len();
            let mut pes = alloc::vec![0x00, 0x00, 0x01, 0xC0];
            pes.extend_from_slice(&((pes_len - 6) as u16).to_be_bytes());
            pes.push(0x80);
            pes.push(0x00);
            pes.push(0x00);
            pes.extend_from_slice(&payload);
            pes
        }

        fn audio_packet(cc: u8) -> [u8; TS_PACKET_SIZE] {
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            let header = TsHeader {
                tei: false,
                pusi: true,
                pid: MIXED_PID,
                scrambling: ScramblingControl::NotScrambled,
                adaptation_field_control: AdaptationFieldControl::PayloadOnly,
                continuity_counter: ContinuityCounter::from_wire_masked(cc & 0x0F),
            };
            header.serialize_into(&mut pkt).unwrap();
            let pes = audio_pes();
            pkt[4..4 + pes.len()].copy_from_slice(&pes);
            pkt
        }

        let mut state = WatchState::new(test_si_gate_capacity());
        let mut clock = Duration::ZERO;
        let mut feed = |state: &mut WatchState, packet: &[u8; TS_PACKET_SIZE]| {
            state.feed_datagram(packet, clock);
            clock += Duration::from_millis(1);
        };

        for _ in 0..5 {
            let mut null = [0xFFu8; TS_PACKET_SIZE];
            let header = TsHeader {
                tei: false,
                pusi: false,
                pid: wk::NULL,
                scrambling: ScramblingControl::NotScrambled,
                adaptation_field_control: AdaptationFieldControl::PayloadOnly,
                continuity_counter: ContinuityCounter::try_new(0).expect("4-bit counter"),
            };
            header.serialize_into(&mut null).unwrap();
            feed(&mut state, &null);
        }

        // Generation 0: the PID is declared H.264, so one video-framed unit
        // is not "structured" and the mismatch gauge reads 1.
        feed(&mut state, &section_packet(wk::PAT, 0, &pat_bytes));
        feed(
            &mut state,
            &section_packet(PMT_PID, 0, &pmt_for(0, StreamType::H264)),
        );
        // A PES unit on the PID: the pre-change track treats it as video.
        feed(&mut state, &audio_packet(0));
        feed(&mut state, &audio_packet(1));

        let before = render(&state);
        assert!(
            before.contains(&alloc::format!(
                "media_doctor_codec_signalling_mismatch{{pid=\"0x{MIXED_PID:04X}\"}} 1"
            )),
            "the PID is declared H.264 and its unit is not video-framed:
{before}",
        );

        // Generation 1: the same PID is now declared AAC ADTS. Its earlier
        // state must be discarded — the audio framing now matches.
        feed(
            &mut state,
            &section_packet(PMT_PID, 1, &pmt_for(1, StreamType::AacAdts)),
        );
        feed(&mut state, &audio_packet(2));
        feed(&mut state, &audio_packet(3));
        // A PUSI packet completes the previous unit, so the last one needs a
        // following packet: reuse an audio packet.
        feed(&mut state, &audio_packet(4));

        let after = render(&state);
        assert!(
            after.contains(&alloc::format!(
                "media_doctor_codec_signalling_mismatch{{pid=\"0x{MIXED_PID:04X}\"}} 0"
            )),
            "after the PMT version change the PID is re-tracked as audio and its ADTS framing matches:
{after}",
        );
    }

    /// A PMT version bump whose PID declaration is unchanged must NOT reset
    /// the PID's running state (audit MD-W8 follow-up): the open SCTE-35
    /// event and the decode-timestamp baseline both survive.
    #[test]
    fn pmt_version_bump_with_unchanged_pids_keeps_state() {
        let mut state = WatchState::new(test_si_gate_capacity());
        let mut clock = Duration::ZERO;
        let mut feed = |state: &mut WatchState, packet: &[u8; TS_PACKET_SIZE]| {
            state.feed_datagram(packet, clock);
            clock += Duration::from_millis(1);
        };
        lock_stride(&mut state, &mut feed);

        // Generation 0: an SCTE-35 cue PID and a video PID.
        feed(
            &mut state,
            &pmt_section_packet(WITH_CUE_PMT, PAT_PMT_PID, 0, &[0xC0]),
        );
        // An open SCTE-35 event on the cue PID.
        feed(&mut state, &scte35_packet(CUE_PID, 7, true));

        let before = render(&state);
        assert!(
            before.contains("media_doctor_scte35_open_events 1"),
            "the out event must be open:
{before}",
        );

        // Generation 1: identical declaration, version bumped.
        feed(
            &mut state,
            &pmt_section_packet(WITH_CUE_PMT, PAT_PMT_PID, 1, &[0xC0]),
        );

        let after = render(&state);
        assert!(
            after.contains("media_doctor_scte35_open_events 1"),
            "a version bump that changes no PID must not close the open              event:
{after}",
        );
    }

    /// A PID shared by two programs must stay tracked while either still
    /// declares it: one program dropping it must not remove the other's
    /// track.
    #[test]
    fn pid_shared_by_two_programs_survives_one_dropping_it() {
        let mut state = WatchState::new(test_si_gate_capacity());
        let mut clock = Duration::ZERO;
        let mut feed = |state: &mut WatchState, packet: &[u8; TS_PACKET_SIZE]| {
            state.feed_datagram(packet, clock);
            clock += Duration::from_millis(1);
        };
        lock_stride(&mut state, &mut feed);

        // Program 1 declares SHARED_PID; program 2 declares it as well.
        feed(
            &mut state,
            &pmt_section_packet_for_program(1, PAT_PMT_PID, 0, SHARED_PID, &[0]),
        );
        feed(
            &mut state,
            &pmt_section_packet_for_program(2, PAT_PMT_PID, 0, SHARED_PID, &[1]),
        );

        // Program 1's next generation drops SHARED_PID entirely. Program 2's
        // declaration is untouched, so the PID must remain tracked.
        // Program 1's new generation declares an unrelated elementary PID, so
        // it no longer references SHARED_PID.
        let empty_pmt = pmt_section_packet_for_program(1, PAT_PMT_PID, 1, OTHER_PID, &[2]);
        feed(&mut state, &empty_pmt);

        // Video access units on the shared PID: it must still be tracked
        // (program 2 declares it), so the mismatch gauge is emitted once the
        // first unit completes (the second PUSI flushes the first).
        feed(&mut state, &video_packet(SHARED_PID, 0));
        feed(&mut state, &video_packet(SHARED_PID, 1));

        let text = render(&state);
        assert!(
            text.contains(&alloc::format!(
                "media_doctor_codec_signalling_mismatch{{pid=\"0x{SHARED_PID:04X}\"}}"
            )),
            "the PID is still declared by program 2 and must stay tracked:
{text}",
        );
    }

    /// A stream_type change is reconciled even when the version number the
    /// PMT carries did not move — the generation key includes the
    /// declaration, not just the version.
    ///
    /// Bites on the *kind*, not just the gauge: the PID is declared AAC and
    /// fed ADTS, so if it were still tracked as video its framing would never
    /// match. No video is fed, so nothing else can set `structured`.
    #[test]
    fn stream_type_change_without_version_bump_is_reconciled() {
        let mut state = WatchState::new(test_si_gate_capacity());
        let mut clock = Duration::ZERO;
        let mut feed = |state: &mut WatchState, packet: &[u8; TS_PACKET_SIZE]| {
            state.feed_datagram(packet, clock);
            clock += Duration::from_millis(1);
        };
        lock_stride(&mut state, &mut feed);

        // First declaration: video. Nothing is fed on the PID yet.
        feed(
            &mut state,
            &pmt_section_packet(SINGLE_H264_PMT, PAT_PMT_PID, 3, &[0]),
        );

        // Re-declared as AAC at the SAME version number.
        state.apply_pmt_declaration(1, 3, &[(SHARED_PID, StreamType::AacAdts)]);

        // Only ADTS is fed. A track still holding EsKind::Video would never
        // become `structured`, so the gauge would read 1.
        feed(&mut state, &adts_packet(SHARED_PID, 0));
        feed(&mut state, &adts_packet(SHARED_PID, 1));

        let text = render(&state);
        assert!(
            text.contains(&alloc::format!(
                "media_doctor_codec_signalling_mismatch{{pid=\"0x{SHARED_PID:04X}\"}} 0"
            )),
            "the PID must be re-tracked as AAC so its ADTS framing matches; got:
{text}",
        );
    }

    /// A program that disappears from the PAT must release its PIDs: they
    /// stop being tracked, and its generation entry is cleared so a later
    /// re-appearance is treated as a fresh declaration.
    #[test]
    fn program_leaving_the_pat_releases_its_pids() {
        let mut state = WatchState::new(test_si_gate_capacity());
        state.apply_pmt_declaration(1, 0, &[(SHARED_PID, StreamType::H264)]);
        assert!(
            state.es_tracks.contains_key(&SHARED_PID.value()),
            "the PID must be tracked while program 1 declares it",
        );

        // The PAT no longer lists program 1.
        state.retain_programs(&BTreeSet::new());
        assert!(
            !state.es_tracks.contains_key(&SHARED_PID.value()),
            "a program that left the PAT must stop being tracked",
        );
        assert!(
            !state.scte35_tracks.contains_key(&SHARED_PID.value()),
            "and its SCTE-35 tracker, if any, must go too",
        );
        assert!(
            !state.pmt_generations.contains_key(&1),
            "its generation entry must be cleared",
        );
        assert!(
            !state.pid_declarers.contains_key(&SHARED_PID),
            "and its reference count released",
        );
    }

    /// Two programs declaring the same PID with different `stream_type`s:
    /// the last declarer wins while both are present, and when it leaves the
    /// PID is restored to the type the remaining declarer gave it.
    #[test]
    fn shared_pid_type_is_restored_when_a_declarer_leaves() {
        let mut state = WatchState::new(test_si_gate_capacity());

        // Program 1 declares AAC; program 2 then declares the same PID as
        // H.264, so H.264 is current.
        state.apply_pmt_declaration(1, 0, &[(SHARED_PID, StreamType::AacAdts)]);
        state.apply_pmt_declaration(2, 0, &[(SHARED_PID, StreamType::H264)]);
        // Program 2 leaves the PAT.
        state.retain_programs(&BTreeSet::from([1]));
        assert!(
            state.es_tracks.contains_key(&SHARED_PID.value()),
            "program 1 still declares the PID, so it stays tracked",
        );
        assert_eq!(
            state.es_tracks.get(&SHARED_PID.value()).map(|t| t.kind),
            Some(EsKind::AudioAdts),
            "the PID must be restored to the type program 1 declares",
        );
    }

    /// The per-PID declarer index is maintained incrementally (audit a20-45):
    /// every program that declares a PID is recorded with its own
    /// `stream_type`, so releasing one program answers "what do the others
    /// declare?" from that PID's own entry instead of scanning every program.
    #[test]
    fn pid_declarers_are_indexed_per_program() {
        let mut state = WatchState::new(test_si_gate_capacity());
        state.apply_pmt_declaration(1, 0, &[(SHARED_PID, StreamType::AacAdts)]);
        state.apply_pmt_declaration(2, 0, &[(SHARED_PID, StreamType::H264)]);
        assert_eq!(
            state.pid_declarers.get(&SHARED_PID).cloned(),
            Some(BTreeMap::from([
                (1, StreamType::AacAdts),
                (2, StreamType::H264)
            ]))
        );

        state.retain_programs(&BTreeSet::from([2]));
        assert_eq!(
            state.pid_declarers.get(&SHARED_PID).cloned(),
            Some(BTreeMap::from([(2, StreamType::H264)])),
            "the departed program's declaration must be gone from the index"
        );
    }

    /// A full PAT section's worth of programs sharing one PID: reconciling the
    /// PAT must leave exactly the surviving declarers recorded for that PID,
    /// and keep it tracked while any of them is present (audit a20-45).
    #[test]
    fn many_programs_sharing_one_pid_reconcile_to_exactly_the_survivors() {
        const PROGRAMS: u16 = 253;

        let mut state = WatchState::new(test_si_gate_capacity());
        for program in 1..=PROGRAMS {
            state.apply_pmt_declaration(program, 0, &[(SHARED_PID, StreamType::H264)]);
        }
        assert_eq!(
            state.pid_declarers.get(&SHARED_PID).map(BTreeMap::len),
            Some(usize::from(PROGRAMS)),
            "every declaring program must be recorded"
        );

        let survivors: BTreeSet<u16> = (1..=PROGRAMS).filter(|program| program % 2 == 0).collect();
        state.retain_programs(&survivors);

        let declarers = state
            .pid_declarers
            .get(&SHARED_PID)
            .expect("one program still declares the PID");
        assert_eq!(declarers.len(), survivors.len());
        assert!(declarers.keys().all(|program| survivors.contains(program)));
        assert!(
            state.es_tracks.contains_key(&SHARED_PID.value()),
            "the PID stays tracked while a surviving program declares it"
        );
    }

    /// The same release, driven through the real PAT path: a second PAT
    /// generation that drops the program must release its PIDs via
    /// `feed_datagram`, not only via a direct `retain_programs` call.
    #[test]
    fn pat_dropping_a_program_releases_its_pids() {
        let mut state = WatchState::new(test_si_gate_capacity());
        let mut clock = Duration::ZERO;
        let mut feed = |state: &mut WatchState, packet: &[u8; TS_PACKET_SIZE]| {
            state.feed_datagram(packet, clock);
            clock += Duration::from_millis(1);
        };
        lock_stride(&mut state, &mut feed);

        // Generation 0: the PAT lists the NIT entry (program 0) plus programs
        // 1 and 2, whose PMTs declare PIDs A and B. Every listed program must
        // be kept — only the NIT entry is not a program.
        feed(&mut state, &pat_packet(&[0, 1, 2], 0));
        feed(
            &mut state,
            &pmt_section_packet_for_program(1, PAT_PMT_PID, 0, SHARED_PID, &[0]),
        );
        feed(
            &mut state,
            &pmt_section_packet_for_program(2, PAT_PMT_PID, 0, OTHER_PID, &[0]),
        );
        assert!(
            state.es_tracks.contains_key(&SHARED_PID.value()),
            "the PID is declared by program 1 and must be tracked",
        );
        assert!(
            state.es_tracks.contains_key(&OTHER_PID.value()),
            "the PID is declared by program 2 and must be tracked",
        );
        assert_eq!(state.pmt_generations.len(), 2);

        // A repeat of the same program list (a new PAT generation) must keep
        // both programs' PIDs.
        feed(&mut state, &pat_packet(&[0, 1, 2], 1));
        assert!(
            state.es_tracks.contains_key(&SHARED_PID.value()),
            "a repeated identical PAT keeps program 1's PID",
        );
        assert!(
            state.es_tracks.contains_key(&OTHER_PID.value()),
            "a repeated identical PAT keeps program 2's PID",
        );

        // Generation 2: the PAT keeps program 1 but drops program 2.
        feed(&mut state, &pat_packet(&[0, 1], 2));

        assert!(
            state.es_tracks.contains_key(&SHARED_PID.value()),
            "a program the PAT still lists must keep its PIDs",
        );
        assert!(
            !state.es_tracks.contains_key(&OTHER_PID.value()),
            "a PAT generation that drops the program must release its PIDs",
        );
        assert!(
            state.pmt_generations.contains_key(&1),
            "the surviving program keeps its generation entry",
        );
        assert!(
            !state.pmt_generations.contains_key(&2),
            "the dropped program's generation entry is cleared",
        );
    }

    /// The shared cue-timing rule (`scte35_splice::classify_cue_timing`) is
    /// what `compliance-probe` reports through its own names: this watch
    /// tallies the same three outcomes.
    #[test]
    fn scte35_cue_timing_classifies_against_the_reference_now() {
        use scte35_splice::{CueTiming, classify_cue_timing};
        let now = 90_000u64 * 10;
        assert_eq!(classify_cue_timing(&[], now), CueTiming::Immediate);
        assert_eq!(classify_cue_timing(&[now], now), CueTiming::InFuture);
        assert_eq!(
            classify_cue_timing(&[now + 90_000, now - 90_000], now),
            CueTiming::InPast,
            "one elapsed component makes the whole cue late"
        );
    }

    /// Reference "now" comes from the highest decode timestamp seen, and
    /// falls back to the ingest clock before any access unit has carried one.
    #[test]
    fn reference_now_prefers_a_decode_timestamp_and_falls_back_to_the_clock() {
        let mut null_packet = [0xFFu8; TS_PACKET_SIZE];
        null_packet[0] = mpeg_ts::ts::TS_SYNC_BYTE;
        null_packet[1] = 0x1F;
        null_packet[2] = 0xFF;
        null_packet[3] = 0x10;
        let mut state = WatchState::new(test_si_gate_capacity());
        state.feed_ts_packet(&null_packet, Duration::from_secs(3));
        // A 3 s ingest clock is ~270 000 ticks of the 90 kHz program clock
        // (3 * 90 000). Asserted literally so a wrong NANOS_PER_TICK cannot
        // move both sides of the comparison; the exact figure is 270 002
        // because the nanosecond-to-tick divisor truncates.
        assert_eq!(
            state.reference_now(),
            270_002,
            "with no decode timestamp yet, the ingest clock stands in"
        );

        state.es_tracks.insert(
            0x0101,
            EsTrack {
                prev_decode: Some(90_000),
                ..EsTrack::new(EsKind::Video)
            },
        );
        assert_eq!(state.reference_now(), 90_000);
    }

    /// Build a state holding one video `EsTrack` per `(pid, prev_decode)`.
    fn state_with_prev_decodes(tracks: &[(u16, u64)]) -> WatchState {
        let mut state = WatchState::new(test_si_gate_capacity());
        for &(pid, prev) in tracks {
            state.es_tracks.insert(
                pid,
                EsTrack {
                    prev_decode: Some(prev),
                    ..EsTrack::new(EsKind::Video)
                },
            );
        }
        state
    }

    /// The reference "now" is the highest decode timestamp across every
    /// track, wrap-aware, not the first or the last in `BTreeMap` order.
    #[test]
    fn reference_now_takes_the_highest_decode_timestamp_across_tracks() {
        use broadcast_common::clock33::WRAP_33BIT;

        // 180 000 wins whichever PID it lands on: iteration order must not
        // decide "now".
        for tracks in [
            &[(0x0101u16, 90_000u64), (0x0102, 180_000)][..],
            &[(0x0101, 180_000), (0x0102, 90_000)][..],
        ] {
            let state = state_with_prev_decodes(tracks);
            assert_eq!(state.reference_now(), 180_000, "tracks {tracks:?}");
        }

        // A step forward across the 33-bit wrap is forward: the later value
        // is 5, not `WRAP_33BIT - 10`.
        for tracks in [
            &[(0x0101u16, WRAP_33BIT - 10), (0x0102, 5)][..],
            &[(0x0101, 5), (0x0102, WRAP_33BIT - 10)][..],
        ] {
            let state = state_with_prev_decodes(tracks);
            assert_eq!(state.reference_now(), 5, "tracks {tracks:?}");
        }
    }

    /// A forward decode-timestamp step of exactly half the 33-bit range is
    /// still forward (no anomaly); one tick more is a backward jump.
    #[test]
    fn decode_timestamp_half_range_boundary_is_forward() {
        use broadcast_common::clock33::WRAP_33BIT_HALF;
        use mpeg_ts::ts::TsHeader;

        const PID: Pid = Pid::from_const(0x0200);

        fn packet_with_pts(pid: Pid, cc: u8, pts: u64) -> [u8; TS_PACKET_SIZE] {
            const HDR_LEN: usize = 5;
            let payload = [0x00u8, 0x00, 0x01, 0x65];
            let pes_len = 9 + HDR_LEN + payload.len();
            let mut pes = alloc::vec![0x00, 0x00, 0x01, 0xE0];
            pes.extend_from_slice(&((pes_len - 6) as u16).to_be_bytes());
            pes.push(0x80); // flags1: marker + no special flags
            pes.push(0x80); // flags2: PTS_DTS_flags = 10
            pes.push(HDR_LEN as u8);
            pes.extend_from_slice(&mpeg_pes::Pts::try_new(pts).unwrap().to_field_bytes());
            pes.extend_from_slice(&payload);
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            let header = TsHeader {
                tei: false,
                pusi: true,
                pid,
                scrambling: ScramblingControl::NotScrambled,
                adaptation_field_control: AdaptationFieldControl::PayloadOnly,
                continuity_counter: ContinuityCounter::from_wire_masked(cc & 0x0F),
            };
            header.serialize_into(&mut pkt).unwrap();
            pkt[4..4 + pes.len()].copy_from_slice(&pes);
            pkt
        }

        /// Decode-timestamp anomalies after the second unit carries `second`.
        fn anomalies_after(second: u64) -> u64 {
            let mut state = WatchState::new(test_si_gate_capacity());
            state
                .es_tracks
                .insert(PID.value(), EsTrack::new(EsKind::Video));
            let clock = Duration::ZERO;
            // PTS 0 starts a unit; the second PUSI flushes it as the first
            // decode timestamp (no baseline); the third flushes `second`.
            state.feed_ts_packet(&packet_with_pts(PID, 0, 0), clock);
            state.feed_ts_packet(&packet_with_pts(PID, 1, second), clock);
            state.feed_ts_packet(&packet_with_pts(PID, 2, second), clock);
            state.pts_dts_anomalies_total
        }

        assert_eq!(
            anomalies_after(WRAP_33BIT_HALF),
            0,
            "exactly half the range is a forward step",
        );
        assert_eq!(
            anomalies_after(WRAP_33BIT_HALF + 1),
            1,
            "one tick past half the range is backward",
        );
    }

    /// Extract the bare numeric value of a metric with no labels from
    /// rendered Prometheus text (test-only helper).
    fn metric_value(text: &str, name: &str) -> Option<f64> {
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix(name) {
                let rest = rest.trim_start();
                if rest.starts_with('{') {
                    continue;
                }
                return rest.trim().parse().ok();
            }
        }
        None
    }

    /// Extract the numeric value of a labelled metric sample line, matching
    /// the exact label set `{labels}` (test-only helper).
    fn labelled_metric_value(text: &str, name: &str, labels: &str) -> Option<f64> {
        let want = alloc::format!("{name}{{{labels}}}");
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix(want.as_str()) {
                return rest.trim().parse().ok();
            }
        }
        None
    }
}

#[cfg(test)]
mod watch_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn presets_pin_the_server_and_headend_values() {
        let server = WatchLimits::for_profile(Profile::Server);
        assert_eq!(server.si.gate_capacity().get(), 8192);
        assert_eq!(server.conformance.max_tracked_si_keys.get(), 1024);
        assert_eq!(server.scte35.max_open_events.get(), 1024);
        let headend = WatchLimits::for_profile(Profile::Headend);
        assert_eq!(headend.si.gate_capacity().get(), 65_536);
        assert_eq!(headend.conformance.max_tracked_si_keys.get(), 2048);
        assert_eq!(headend.scte35.max_open_events.get(), 2048);
    }

    #[test]
    fn no_profile_presets_a_reload_interval() {
        for profile in Profile::ALL {
            let limits = crate::HlsReloadLimits::for_profile(profile);
            assert_eq!(
                limits.reload_interval, None,
                "a profile may never imply reload-per-datagram"
            );
            let watch = WatchLimits::for_profile(profile);
            assert_eq!(watch.hls_reload.reload_interval, None);
            let state = WatchState::new(watch);
            assert!(
                !state.hls_reload_due(Duration::from_secs(60)),
                "no caller interval means reloading is never due"
            );
        }
        let explicit = WatchLimits::for_profile(Profile::Embedded)
            .with_hls_reload_interval(Duration::from_secs(2));
        assert_eq!(
            explicit.hls_reload.reload_interval,
            Some(Duration::from_secs(2))
        );
        let zero =
            WatchLimits::for_profile(Profile::Embedded).with_hls_reload_interval(Duration::ZERO);
        assert_eq!(
            zero.hls_reload.reload_interval, None,
            "a zero interval disables reloading, never reload-per-datagram"
        );
        let frozen = WatchState::new(zero);
        assert!(!frozen.hls_reload_due(Duration::ZERO));
        assert!(!frozen.hls_reload_due(Duration::from_secs(60)));
    }

    #[test]
    fn caps_grow_with_the_profile() {
        let values = Profile::ALL.map(|p| {
            let l = WatchLimits::for_profile(p);
            [
                l.si.gate_capacity().get(),
                l.conformance.max_tracked_si_keys.get(),
                l.scte35.max_open_events.get(),
            ]
        });
        assert!(
            values
                .windows(2)
                .all(|w| w[0].iter().zip(w[1].iter()).all(|(a, b)| a <= b))
        );
    }
}
