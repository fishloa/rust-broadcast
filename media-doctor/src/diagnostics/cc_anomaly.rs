//! `CcAnomalyCheck` — flags continuity_counter anomalies per PID.
//!
//! ITU-T H.222.0 §2.4.3.3 (cited via `private/specs-verified/mpeg/mpeg-ts/`): the 4-bit
//! continuity_counter increments by 1 (mod 16) for each payload-bearing
//! packet (adaptation_field_control `01` or `11`) of the same PID. A repeat
//! of the same CC is legal only as "two, and only two" consecutive
//! packets, byte-identical to the original except for a re-encoded PCR
//! field — a third consecutive repeat is itself a continuity fault, not a
//! legal duplicate. An anomaly is flagged when a packet's CC is not the
//! expected +1 AND it is **not** a legal duplicate (or is a second,
//! illegal, consecutive repeat) AND **not** a signalled discontinuity
//! (discontinuity_indicator == 1).
//!
//! The §2.4.3.3 rule itself is `dvb_conformance::rules::ContinuityCounterTracker`,
//! which owns the duplicate byte-identity test ([`mpeg_ts::ts_dup`]) and the
//! cardinality of a legal repeat; this module only decodes the packet and
//! renders the finding.
//!
//! Non-payload-bearing packets (AFC `00` or `10`) do not advance the CC; an
//! adaptation-only packet (AFC `10`) must repeat the PID's last CC value.

use alloc::boxed::Box;

use crate::report::{Finding, Location, Severity};
use crate::{Diagnostic, DiagnosticScan, PmtStreamIndex, Report};
use dvb_conformance::rules::{CcObservation, ContinuityCounterTracker};
use mpeg_ts::ts::TsPacket;

/// Checks each PID's continuity_counter for anomalies per §2.4.3.3.
///
/// Flags an Error finding when the CC sequence is broken, excluding:
/// - Legal duplicates (same CC + byte-identical packet, PCR excepted) — but
///   only the first repeat; a second consecutive repeat is itself flagged.
/// - Signalled discontinuities (discontinuity_indicator == 1)
#[derive(Debug, Clone, Copy)]
pub struct CcAnomalyCheck;

impl Diagnostic for CcAnomalyCheck {
    fn scan(&self, _pmt: &PmtStreamIndex) -> Box<dyn DiagnosticScan> {
        Box::new(CcAnomalyScan {
            tracker: ContinuityCounterTracker::new(),
            index: 0,
        })
    }
}

/// One streaming pass of [`CcAnomalyCheck`].
struct CcAnomalyScan {
    tracker: ContinuityCounterTracker,
    index: usize,
}

impl DiagnosticScan for CcAnomalyScan {
    fn feed(&mut self, raw: &[u8], report: &mut Report) {
        let i = self.index;
        self.index += 1;

        let Ok(pkt) = TsPacket::parse(raw) else {
            return;
        };

        let hdr = &pkt.header;
        let pid = hdr.pid;

        // Skip null packets — CC is undefined (§2.4.3.3).
        if pid == mpeg_ts::pid::well_known::NULL {
            return;
        }

        let discontinuity =
            matches!(pkt.adaptation_field(), Some(Ok(af)) if af.discontinuity_indicator);
        let verdict = self.tracker.observe(
            pid,
            CcObservation::new(
                hdr.continuity_counter.value(),
                hdr.has_payload(),
                discontinuity,
                raw,
            ),
        );
        if !verdict.is_error() {
            return;
        }
        let detail = alloc::format!("PID 0x{pid:04X}: {verdict} (§2.4.3.3)");
        report.push(Finding::new(
            Severity::Error,
            Location::at_pid(i, pid),
            "cc-anomaly",
            detail,
        ));
    }
}
