//! Shared PCR-discontinuity classification — the per-PID PCR memory around
//! [`dvb_conformance::rules::pcr_discontinuity_exceeds`], the ETSI TR 101 290
//! v1.4.1 Table 5.0b indicator 2.3b (`PCR_discontinuity_indicator_error`)
//! predicate.
//!
//! Both [`super::pcr_restamp`] (Interpolate mode's sane/corrupt decision) and
//! [`super::pcr_honor`] (setting `discontinuity_indicator` on a genuine break)
//! need the *same* answer to "is this PCR delta a genuine, unflagged
//! discontinuity, per the TR 101 290 100 ms threshold?". ts-fix does **not**
//! re-derive that threshold: the predicate and the default limit are
//! `dvb-conformance`'s, so any future tuning there is picked up here for free.
//!
//! # Spec
//!
//! ETSI TR 101 290 v1.4.1 §5.2.2, Table 5.0b, indicator 2.3b. ISO/IEC 13818-1
//! (= ITU-T H.222.0) §2.4.3.5 (`discontinuity_indicator`).

use alloc::collections::BTreeMap;

use broadcast_common::clock33::Clock27;
use dvb_conformance::Config;
use dvb_conformance::rules::pcr_discontinuity_exceeds;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::TsPacket;

/// Incremental TR 101 290 §5.2.2 indicator 2.3b classifier.
pub(crate) struct PcrDiscDetector {
    last_pcr: BTreeMap<Pid, Clock27>,
    limit: core::time::Duration,
}

impl PcrDiscDetector {
    /// Create a detector using `dvb-conformance`'s default 100 ms
    /// PCR-discontinuity threshold (TR 101 290 v1.4.1 Table 5.0b note under
    /// indicator 2.3b).
    pub(crate) fn new() -> Self {
        Self {
            last_pcr: BTreeMap::new(),
            limit: Config::default().pcr_discontinuity_limit,
        }
    }

    /// Feed one **original, unmodified** 188-byte TS packet.
    ///
    /// Returns `Some(pid)` when this packet carries a PCR on `pid` that
    /// differs from the previous PCR on that PID by more than the TR 101 290
    /// threshold with `discontinuity_indicator == 0` (a genuine, unflagged
    /// break; flagged breaks never qualify). Returns `None` otherwise (no PCR
    /// on this packet, delta within tolerance, or a legally flagged
    /// discontinuity).
    ///
    /// Must be called on every packet in stream order (including ones this
    /// caller ultimately treats specially, e.g. flagged discontinuities) so
    /// the per-PID PCR state stays in sync with the true input timeline.
    pub(crate) fn feed(&mut self, packet: &[u8]) -> Option<Pid> {
        let ts = TsPacket::parse(packet).ok()?;
        let Some(Ok(af)) = ts.adaptation_field() else {
            return None;
        };
        let clock = af.pcr?.to_clock27().ok()?;
        let pid = ts.header.pid;
        let previous = self.last_pcr.insert(pid, clock)?;
        (!af.discontinuity_indicator && pcr_discontinuity_exceeds(previous, clock, self.limit))
            .then_some(pid)
    }
}
