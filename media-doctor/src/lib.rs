//! Lint-style diagnostics for MPEG-2 transport streams, fMP4 and CMAF codec
//! signalling, HLS playlists and DASH MPDs. Each [`Diagnostic`] checks one
//! rule and records [`Finding`]s (severity, [`Location`], a stable `rule_id`
//! and a message citing the clause) in a [`Report`]: TS sync, PAT and PMT
//! versioning, continuity counters, PCR, PTS and DTS, SCTE-35 splice pairing,
//! PMT `stream_type` against the elementary stream, parameter sets, frame
//! cadence and interlace. [`check_hls_playlist`] and [`check_dash_mpd`]
//! validate manifests against RFC 8216bis and ISO/IEC 23009-1, and
//! [`check_mp4_file`] streams an MP4 through `transmux`'s `Mp4Demux`.
//! [`WatchState`] is the live monitor behind the `watch` command: TR 101 290
//! through `dvb-conformance`, SCTE-35 and PTS anomalies, rendered as
//! Prometheus text.
//!
//! Inputs are read in bounded pieces: [`DiagnosticRunner`] takes one packet at
//! a time and an MP4 is read by byte range, so a capture is never held whole,
//! and the caller bounds every report and parser. The `cli` feature builds the
//! `media-doctor` binary (`check`, `check-hls`, `check-dash`, `watch`), and
//! `net` the UDP ingest and the metrics HTTP endpoint it uses.
//! `compliance-probe` reuses these checks.
//!
//! # Quickstart
//!
//! Run five TS diagnostics over a committed capture, one packet at a time:
//!
//! ```
//! use media_doctor::{
//!     CcAnomalyCheck, Diagnostic, DiagnosticRunner, PatPmtVersionCheck, PcrCheck,
//!     PmtStreamIndex, PtsCheck, Report, SyncByteCheck,
//! };
//! use mpeg_ts::reader::PacketReader;
//! use mpeg_ts::resync::ResyncConfig;
//!
//! let checks: [&dyn Diagnostic; 5] = [
//!     &SyncByteCheck,
//!     &PatPmtVersionCheck,
//!     &CcAnomalyCheck,
//!     &PcrCheck,
//!     &PtsCheck,
//! ];
//! let mut runner = DiagnosticRunner::new(&checks, &PmtStreamIndex::empty(), 1_000);
//! let file = std::fs::File::open("../fixtures/ts/h264-aac.ts").unwrap();
//! let read_chunk = std::num::NonZeroUsize::new(1 << 20).unwrap();
//! for packet in PacketReader::new(file, read_chunk, ResyncConfig::standard()) {
//!     runner.feed(&packet.unwrap());
//! }
//! let mut report = Report::with_cap(1_000);
//! runner.finish(&mut report);
//! assert!(report.findings().is_empty(), "a clean capture has no findings");
//! ```
//!
//! # How do I...
//!
//! - Check a TS capture: [`DiagnosticRunner`], [`SyncByteCheck`],
//!   [`CcAnomalyCheck`], [`PcrCheck`], [`PtsCheck`], `examples/check_ts.rs`.
//! - Check codec signalling against the PMT: [`PmtStreamCollector`],
//!   [`CodecSignallingCheck`], [`ParamSetsCheck`]; no example yet.
//! - Report the header facts a track states (HDR, profile and level, field
//!   order, time code, AC-3 dialogue level, HRD): [`TrackFactsCheck`],
//!   [`emit_spec_facts`], [`emit_sample_facts`]; no example yet.
//! - Lint an HLS playlist: [`check_hls_playlist`],
//!   `examples/check_playlists.rs`.
//! - Validate a DASH MPD: [`check_dash_mpd`], `examples/check_mpd.rs`.
//! - Check an MP4's `avcC`/`hvcC` against its SPS: [`check_mp4_file`],
//!   `examples/check_mp4.rs`.
//! - Monitor a live feed and render Prometheus text: [`WatchState`],
//!   [`render_metrics`] (feature `metrics`), `examples/watch_offline.rs`.
//! - Serve the metrics over HTTP from a UDP input: [`udp`] and
//!   [`metrics_server`] (feature `net`), the `media-doctor watch` command; no
//!   example yet.
//! - Decode a data track's samples while checking: [`payload`]; no example
//!   yet.
//! - Write a diagnostic of my own: [`Diagnostic`], [`DiagnosticScan`]; no
//!   example yet.
//!
//! # Choosing limits
//!
//! No limit struct here has a `Default`. Each one offers
//! `for_profile(broadcast_core::Profile)`, a complete preset whose every
//! number is a documented constant, and a typed `with_*` setter per field:
//!
//! | Profile | Sized for |
//! |---|---|
//! | `Embedded` | one program, a few hundred MB of memory, 32-bit or wasm32, few elementary streams (values checked against the 256 MiB budget where exercised, #4834) |
//! | `Device` | single-service playback on a phone, tablet, TV or desktop, about 30 s of read-ahead |
//! | `Server` | a live origin or HLS server carrying several programs |
//! | `Headend` | a whole multiplex with full SI/EPG, up to 2048 PIDs |
//!
//! The presets: `WatchLimits` and `metrics_server::MetricsServerConfig`.
//!
//! # Modules
//!
//! The diagnostics, validators, [`Report`] types and [`WatchState`] are at
//! the crate root. The public modules are:
//!
//! - [`mp4_stream`] (feature `std`): MP4 checks streamed through `Mp4Demux`.
//! - [`payload`] (feature `std`): data-track payload plug-ins.
//! - [`udp`] (feature `net`): the UDP and multicast bind for `watch`.
//! - [`metrics_server`] (feature `net`): the metrics HTTP endpoint.
//! - [`cli`] (feature `cli`): the binary's subcommands.
//!
//! # Feature flags
//!
//! - `std` (default): the standard library, the MP4 and payload modules, and
//!   `dash`. Without it the crate is `no_std` with `alloc`.
//! - `dash`: [`check_dash_mpd`], over `broadcast-dash`; implies `std`.
//! - `serde`: serde on the report types.
//! - `metrics`: [`render_metrics`] and [`publish_metrics`] through the
//!   `metrics` facade and a Prometheus exporter.
//! - `net`: the UDP ingest and the HTTP endpoint; implies `metrics`.
//! - `cli`: the `media-doctor` binary; implies `net` and `serde`.
//! - `test-support`: whole-buffer helpers for tests (`run_all`,
//!   `Diagnostic::run`); not for production input.
//!
//! # Spec citations
//!
//! ISO/IEC 13818-1 (§2.4.3.3 continuity, §2.4.3.5 PCR, §2.4.3.7 PTS and DTS,
//! §2.4.4 PSI); ETSI TR 101 290 through `dvb-conformance`; ANSI/SCTE 35;
//! RFC 8216 and RFC 8216bis §4 for HLS
//! (`private/specs-verified/ietf/specs/ietf_draft_pantos_hls_rfc8216bis.txt`);
//! ISO/IEC 23009-1 §5.3 for DASH; ISO/IEC 14496-15:2017 for `avcC` and `hvcC`.
#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;

/// The most one reassembled PES packet may hold before it is discarded: this
/// tool's own documented bound, which `mpeg-pes` does not supply.
pub(crate) const PES_UNIT_BYTES: usize = 16 * 1024 * 1024;

mod container_codec;
// `check_dash_mpd` parses the MPD with `broadcast_dash::Mpd`, whose quick-xml
// parser is `std`-only.
#[cfg(all(feature = "std", feature = "dash"))]
mod dash_validator;
mod diagnostics;
#[cfg(all(feature = "std", feature = "dash"))]
pub mod dvb_dash;
mod hls_reload_state;
mod hls_validator;
#[cfg(feature = "net")]
pub mod metrics_server;
#[cfg(feature = "std")]
pub mod mp4_stream;
#[cfg(feature = "std")]
pub mod payload;
mod report;
/// The MISB ST 0601 payload plug-in: a data-track sample rendered as the UAS
/// Datalink Local Set's values.
#[cfg(feature = "motion-imagery-metadata")]
pub mod st0601;
mod track_fact;
#[cfg(feature = "net")]
pub mod udp;
mod watch;
#[cfg(feature = "metrics")]
mod watch_metrics;

#[cfg(any(test, feature = "test-support"))]
pub use container_codec::check_container_codec;
pub use container_codec::{ContainerCodecChecker, looks_like_isobmff};
#[cfg(all(feature = "std", feature = "dash"))]
pub use dash_validator::check_dash_mpd;
pub use diagnostics::cc_anomaly::CcAnomalyCheck;
pub use diagnostics::codec_common::{DeclaredStream, PmtStreamCollector, PmtStreamIndex};
pub use diagnostics::codec_signalling::CodecSignallingCheck;
pub use diagnostics::fps_cadence::FpsCadenceCheck;
pub use diagnostics::interlace::InterlaceCheck;
pub use diagnostics::param_sets::ParamSetsCheck;
pub use diagnostics::pat_pmt_version::PatPmtVersionCheck;
pub use diagnostics::pcr_check::PcrCheck;
pub use diagnostics::pts_check::PtsCheck;
pub use diagnostics::scte35_check::Scte35Check;
pub use diagnostics::sync_byte::SyncByteCheck;
pub use diagnostics::track_facts::{TrackFactsCheck, emit_sample_facts, emit_spec_facts};
#[cfg(all(feature = "std", feature = "dash"))]
pub use dvb_dash::DvbDashRule;
pub use hls_reload_state::{HlsReloadLimits, HlsReloadState};
pub use hls_validator::check_hls_playlist;
#[cfg(feature = "std")]
pub use mp4_stream::check_mp4_file;
pub use report::{Finding, Location, Report, Severity, StreamLocator, Suppressed};
pub use track_fact::{
    ContentLightLevelFact, DialogueLevelFact, DtsHdFact, FieldOrderFact, Hdr10Fact, HlgFact,
    HrdFact, MasteringDisplayFact, ProfileLevelFact, TimeCodeFact, TrackFact, TrackFactValue,
};
pub use watch::{ConformanceSample, PidFlag, WatchLimits, WatchSnapshot, WatchState};
#[cfg(feature = "metrics")]
pub use watch_metrics::{publish as publish_metrics, render as render_metrics};

/// A pluggable diagnostic check over a Transport Stream.
///
/// An implementor constructs a [`DiagnosticScan`] — the incremental pass over
/// one packet at a time — from the stream's PMT-declared set. The test-only
/// whole-buffer `run` (feature `test-support`) drives that same scan, so a
/// buffer is checked through the identical state machine a stream is.
pub trait Diagnostic {
    /// Start a streaming pass over one transport stream.
    fn scan(&self, pmt: &PmtStreamIndex) -> Box<dyn DiagnosticScan>;

    /// Whether the scan reads the PMT-declared stream set. A diagnostic that
    /// returns `true` needs the pass-1 [`PmtStreamIndex`] filled in.
    fn needs_pmt_streams(&self) -> bool {
        false
    }

    /// Check a whole TS byte buffer (contiguous 188-byte packets, no framing
    /// gaps — `ts.len()` is a multiple of 188), appending findings to
    /// `report`. A test convenience (feature `test-support`): a real input is
    /// fed through [`DiagnosticRunner`] a packet at a time.
    #[cfg(any(test, feature = "test-support"))]
    fn run(&self, ts: &[u8], report: &mut Report) {
        let pmt = if self.needs_pmt_streams() {
            PmtStreamIndex::from_ts(ts)
        } else {
            PmtStreamIndex::empty()
        };
        let mut scan = self.scan(&pmt);
        for packet in ts.chunks_exact(mpeg_ts::ts::TS_PACKET_SIZE) {
            scan.feed(packet, report);
        }
        scan.finish(report);
    }
}

/// One incremental pass of a [`Diagnostic`], fed one 188-byte packet at a time.
pub trait DiagnosticScan {
    /// Examine one TS packet.
    fn feed(&mut self, packet: &[u8], report: &mut Report);
    /// End of stream: flush any buffered state.
    fn finish(&mut self, _report: &mut Report) {}
}

/// Run every registered [`Diagnostic`] against a TS buffer. A test
/// convenience (feature `test-support`); the streaming form is
/// [`DiagnosticRunner`].
#[cfg(any(test, feature = "test-support"))]
pub fn run_all(ts: &[u8], diagnostics: &[&dyn Diagnostic], report: &mut Report) {
    let mut runner =
        DiagnosticRunner::new(diagnostics, &pmt_index_for(ts, diagnostics), report.cap());
    for packet in ts.chunks_exact(mpeg_ts::ts::TS_PACKET_SIZE) {
        runner.feed(packet);
    }
    runner.finish(report);
}

#[cfg(any(test, feature = "test-support"))]
/// The PMT-declared set `diagnostics` need: the stream's own when any of them
/// reads it, an empty index otherwise.
fn pmt_index_for(ts: &[u8], diagnostics: &[&dyn Diagnostic]) -> PmtStreamIndex {
    if diagnostics.iter().any(|d| d.needs_pmt_streams()) {
        PmtStreamIndex::from_ts(ts)
    } else {
        PmtStreamIndex::empty()
    }
}

/// A set of diagnostics driven together over a packet stream.
///
/// Construct it with the stream's [`PmtStreamIndex`] (built in a first pass by
/// [`PmtStreamCollector`]), then feed every packet once: each diagnostic keeps
/// its own state, so the input is read a bounded chunk at a time and never
/// held whole.
///
/// Each diagnostic's findings are kept in its own report and merged into the
/// caller's at [`finish`](Self::finish), so the result reads exactly as if the
/// diagnostics had run one after another over the whole stream — the input is
/// shared, the output order is not.
pub struct DiagnosticRunner {
    scans: Vec<Box<dyn DiagnosticScan>>,
    reports: Vec<Report>,
}

impl DiagnosticRunner {
    /// Build one scan per diagnostic, each keeping at most `finding_cap`
    /// findings in its own report (the rest are counted per rule).
    #[must_use]
    pub fn new(diagnostics: &[&dyn Diagnostic], pmt: &PmtStreamIndex, finding_cap: usize) -> Self {
        Self {
            scans: diagnostics.iter().map(|d| d.scan(pmt)).collect(),
            reports: diagnostics
                .iter()
                .map(|_| Report::with_cap(finding_cap))
                .collect(),
        }
    }

    /// Feed one TS packet to every scan.
    pub fn feed(&mut self, packet: &[u8]) {
        for (scan, report) in self.scans.iter_mut().zip(self.reports.iter_mut()) {
            scan.feed(packet, report);
        }
    }

    /// End of stream: flush every scan, then append every diagnostic's
    /// findings to `report` in diagnostic order.
    pub fn finish(&mut self, report: &mut Report) {
        for (scan, findings) in self.scans.iter_mut().zip(self.reports.iter_mut()) {
            scan.finish(findings);
        }
        for findings in self.reports.drain(..) {
            report.append(findings);
        }
    }
}

#[cfg(feature = "cli")]
pub mod cli;
