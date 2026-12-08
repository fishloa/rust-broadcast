//! A live probe for an MPEG-2 transport stream: ETSI TR 101 290 priority 1,
//! 2 and 3 indicators (through `dvb-conformance`), a per-PID PCR drift and
//! jitter estimate, SCTE-35 `splice_insert` cue sanity (future, past,
//! immediate or malformed against the programme's PTS), and `media-doctor`'s
//! structural checks. Every result is recorded through the `metrics` facade,
//! so a host that installs a Prometheus recorder (as `multimux` does) exposes
//! it with no more work; a Grafana dashboard ships in
//! `dashboards/compliance-probe.json`.
//!
//! [`Probe`] is fed 188-byte packets with an arrival time the caller supplies,
//! and that clock is part of the measurement: most indicators are timeouts.
//! With `std` the probe attaches to `media-plane` through bounded,
//! non-blocking cursors (a `ByteTap` for the raw wire bytes, a `Trunk` event
//! cursor for SCTE-35), never holding a second copy of the stream. Every bound
//! is the caller's ([`PcrLimits`], the monitor's table size). The PCR drift is
//! a software-clock signal and is not TR 101 290 indicator 2.4, which needs
//! hardware arrival timing and is not emitted.
//!
//! # Quickstart
//!
//! Check a committed capture. A file has no arrival time, so the caller
//! assumes 40 µs per packet (about 37.6 Mbit/s):
//!
//! ```rust
//! use std::time::Duration;
//! use compliance_probe::{PcrLimits, Probe};
//! use mpeg_ts::reader::PacketReader;
//! use mpeg_ts::resync::ResyncConfig;
//! use std::fs::File;
//! use std::num::NonZeroUsize;
//!
//! let file = File::open("../fixtures/ts/m6-single.ts").unwrap();
//! let read_chunk = NonZeroUsize::new(1 << 20).unwrap();
//! let pcr_limits = PcrLimits::for_profile(broadcast_core::Profile::Server)
//!     .with_discontinuity_guard(Duration::from_secs(10))
//!     .with_ewma_alpha(0.1);
//! let mut probe = Probe::new(NonZeroUsize::new(1024).unwrap(), pcr_limits);
//! for (i, packet) in PacketReader::new(file, read_chunk, ResyncConfig::standard()).enumerate() {
//!     probe.feed_ts_packet(&packet.unwrap(), Duration::from_micros(i as u64 * 40));
//! }
//! let stats = probe.conformance_stats();
//! assert_eq!(stats.packets, 1264);
//! assert!(stats.in_sync);
//! ```
//!
//! # How do I...
//!
//! - Check a TS file or buffer for TR 101 290 errors: [`Probe`],
//!   [`Probe::feed_ts_packet`], [`Probe::conformance_stats`],
//!   `examples/fixture_report.rs`.
//! - Probe a live input inside a `media-plane` origin:
//!   [`Probe::drain_byte_tap`], [`trunk_bridge::TrunkBridge`],
//!   `examples/byte_tap_live.rs`.
//! - Judge SCTE-35 cues against the programme clock:
//!   [`scte35::check_section`], [`Scte35Sanity`],
//!   `examples/cues_and_structure.rs`.
//! - Run the structural checks over a window: [`run_structural_checks`],
//!   `examples/cues_and_structure.rs`.
//! - Judge the cues a trunk already parsed: [`Probe::drain_event_cursor`],
//!   [`Probe::note_media_time`]; no example yet.
//! - Name the metrics on a dashboard or an alert: [`metric_names`]; the
//!   shipped dashboard is `dashboards/compliance-probe.json`.
//!
//! # Modules
//!
//! - [`conformance`]: PCR drift and jitter per PID, and its limits.
//! - [`scte35`]: SCTE-35 cue sanity on the wire path.
//! - [`structural`]: `media-doctor`'s structural checks over a window.
//! - [`trunk_bridge`] (feature `std`): the `media-plane` attachment points.
//! - [`metric_names`]: the Prometheus metric names this crate records.
//!
//! # Choosing limits
//!
//! `PcrLimits` here has no `Default`. It offers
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
//! # Feature flags
//!
//! - `std` (default): metric recording through `metrics` and the
//!   [`trunk_bridge`]. Without it the crate is `no_std` with `alloc`: every
//!   check still runs, nothing is recorded.
//!
//! # Spec citations
//!
//! ETSI TR 101 290 V1.4.1 (2020-06), as implemented by `dvb-conformance`;
//! ANSI/SCTE 35 2023r1 §9.6.1 and §9.7.3.1 (`splice_insert`, `pts_time`);
//! ITU-T H.222.0 (08/2023) §2.4.2.2 (PCR) and §2.4.3.4 and §2.4.3.5
//! (`discontinuity_indicator`).
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

extern crate alloc;

pub mod conformance;
pub mod metric_names;
mod record;
pub mod scte35;
pub mod structural;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod trunk_bridge;

pub use conformance::PcrSample;
pub use scte35::Scte35Sanity;
pub use structural::run_structural_checks;

use core::time::Duration;

pub use conformance::PcrLimits;
use conformance::PcrTracker;
use dvb_conformance::{Config as ConformanceConfig, ConformanceMonitor, Stats as ConformanceStats};
use mpeg_ts::ts::TsPacket;
use record::{record_counter, record_gauge};

/// Drives every per-packet/per-section check this crate implements, and
/// records what it finds through the `metrics` facade. See the crate docs
/// for the full scope and its documented gaps.
pub struct Probe {
    conformance: ConformanceMonitor,
    pcr: PcrTracker,
}

impl Probe {
    /// Build a probe with `dvb-conformance`'s TR 101 290 thresholds, the
    /// caller's bound on the monitor's wire-keyed tables
    /// ([`dvb_conformance::Config::max_tracked_si_keys`]) and the caller's PCR
    /// drift `pcr` limits.
    #[must_use]
    pub fn new(max_tracked_si_keys: core::num::NonZeroUsize, pcr: PcrLimits) -> Self {
        Self {
            conformance: ConformanceMonitor::new(max_tracked_si_keys),
            pcr: PcrTracker::new(pcr),
        }
    }

    /// Build a probe with caller-supplied TR 101 290 thresholds (PAT/PMT max
    /// intervals, PCR repetition/discontinuity limits, SI repetition
    /// intervals, …) — passed straight through to
    /// [`dvb_conformance::ConformanceMonitor::with_config`].
    #[must_use]
    pub fn with_config(config: ConformanceConfig, pcr: PcrLimits) -> Self {
        Self {
            conformance: ConformanceMonitor::with_config(config),
            pcr: PcrTracker::new(pcr),
        }
    }

    /// Feed one already sync-aligned 188-byte TS packet at caller wall-clock
    /// arrival time `t` (monotonic non-decreasing across calls — the same
    /// contract [`dvb_conformance::ConformanceMonitor::feed`] documents).
    ///
    /// Records `compliance_probe_ts_packets_total`,
    /// `compliance_probe_tr101290_events_total`,
    /// `compliance_probe_tr101290_in_sync`, and — when this packet carries a
    /// PCR on a PID a PMT has declared as its `PCR_PID` —
    /// `compliance_probe_pcr_drift_ppm`/`_jitter_ppm` for that PID. A PCR on
    /// any other PID is counted as
    /// `compliance_probe_pcr_undeclared_pid_total` instead; see
    /// [`crate::metric_names::PCR_UNDECLARED_PID_TOTAL`].
    pub fn feed_ts_packet(&mut self, packet: &[u8; mpeg_ts::ts::TS_PACKET_SIZE], t: Duration) {
        record_counter!(crate::metric_names::TS_PACKETS_TOTAL);

        for ev in self.conformance.feed(packet, t) {
            record_counter!(
                crate::metric_names::TR101290_EVENTS_TOTAL,
                "indicator" => ev.indicator.name(),
                "priority" => ev.priority.name(),
            );
        }
        let in_sync = self.conformance.stats().in_sync;
        record_gauge!(
            crate::metric_names::TR101290_IN_SYNC,
            if in_sync { 1.0 } else { 0.0 }
        );

        let Ok(ts_packet) = TsPacket::parse(packet) else {
            return;
        };
        if !ts_packet.header.has_adaptation() {
            return;
        }
        let Some(Ok(af)) = ts_packet.adaptation_field() else {
            return;
        };
        let Some(pcr) = af.pcr else {
            return;
        };
        // A PCR whose 9-bit extension is off the 27 MHz clock names no time;
        // there is nothing to measure drift against (#2656).
        let Ok(clock) = pcr.to_clock27() else {
            return;
        };
        if af.discontinuity_indicator {
            // The broadcaster has signalled that this PID's PCR series is
            // not continuous here (ISO/IEC 13818-1 §2.4.3.4) — measure a
            // fresh baseline instead of reporting drift across the jump
            // (W-CP-2).
            self.pcr.reset(ts_packet.header.pid);
        }
        if let Some(sample) = self.pcr.observe(ts_packet.header.pid, clock.ticks(), t) {
            // A stream can carry a PCR on any PID, and every distinct `pid`
            // label becomes a series the host's exporter keeps and renders
            // until it expires — so only the PIDs a PMT currently designates
            // as `PCR_PID` are exported (audit a20-37). The drift estimate
            // itself is still available for any PID through
            // `conformance::PcrSample`.
            if !self.conformance.declares_pcr_pid(sample.pid) {
                record_counter!(crate::metric_names::PCR_UNDECLARED_PID_TOTAL);
                return;
            }
            let pid_label = alloc::format!("0x{:04X}", sample.pid);
            record_gauge!(
                crate::metric_names::PCR_DRIFT_PPM,
                sample.drift_ppm,
                "pid" => pid_label.clone()
            );
            record_gauge!(
                crate::metric_names::PCR_JITTER_PPM,
                sample.jitter_ppm,
                "pid" => pid_label
            );
        }
    }

    /// The underlying [`dvb_conformance::ConformanceMonitor`]'s diagnostic
    /// counters (packets fed, events raised, current sync state).
    #[must_use]
    pub fn conformance_stats(&self) -> ConformanceStats {
        self.conformance.stats()
    }

    /// The underlying [`dvb_conformance::ConformanceMonitor`]'s accumulated
    /// per-indicator event counts — the same accounting `media-doctor watch`
    /// publishes, kept by the monitor itself under `dvb-conformance`.
    #[must_use]
    pub fn indicator_counts(&self) -> alloc::vec::Vec<dvb_conformance::IndicatorCount> {
        self.conformance.indicator_counts()
    }
}
