//! `SyncByteCheck` — flags TS packets whose first byte is not the sync byte
//! (ITU-T H.222.0 §2.4.3.3).

use crate::report::{Finding, Location, Severity};
use crate::{Diagnostic, DiagnosticScan, PmtStreamIndex, Report};
use alloc::boxed::Box;

/// Offset of the PID's high byte within a TS packet header
/// (ISO/IEC 13818-1 §2.4.3.2).
const TS_PID_HIGH_OFFSET: usize = 1;
/// Offset of the PID's low byte.
const TS_PID_LOW_OFFSET: usize = 2;

/// Checks that every 188-byte TS packet starts with `0x47` (the MPEG-TS sync byte).
///
/// ITU-T H.222.0 §2.4.3.3: each TS packet begins with a `sync_byte` of `0x47`.
/// Any deviation indicates corruption, stream misalignment, or a non-TS stream.
#[derive(Debug, Clone, Copy)]
pub struct SyncByteCheck;

impl Diagnostic for SyncByteCheck {
    fn scan(&self, _pmt: &PmtStreamIndex) -> Box<dyn DiagnosticScan> {
        Box::new(SyncByteScan { index: 0 })
    }
}

/// One streaming pass of [`SyncByteCheck`].
struct SyncByteScan {
    index: usize,
}

impl DiagnosticScan for SyncByteScan {
    fn feed(&mut self, packet: &[u8], report: &mut Report) {
        use mpeg_ts::pid::Pid;

        let i = self.index;
        self.index += 1;
        let Some(&found) = packet.first() else {
            return;
        };
        if !dvb_conformance::rules::sync_byte_error(packet) {
            return;
        }
        let sync = dvb_conformance::rules::SYNC_BYTE;
        report.push(Finding::new(
            Severity::Error,
            Location::at_pid(
                i,
                Pid::from_wire_masked(u16::from_be_bytes([
                    packet[TS_PID_HIGH_OFFSET],
                    packet[TS_PID_LOW_OFFSET],
                ])),
            ),
            "sync-byte",
            alloc::format!(
                "Expected sync byte 0x{sync:02X} at start of packet {i}, found 0x{found:02X}"
            ),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    fn packet(sync: u8, pid: u16) -> Vec<u8> {
        let mut pkt = vec![sync; 188];
        pkt[TS_PID_HIGH_OFFSET] = (pid >> 8) as u8 & 0x1F;
        pkt[TS_PID_LOW_OFFSET] = pid as u8;
        pkt
    }

    #[test]
    fn a_correct_sync_byte_is_silent_and_a_wrong_one_is_named() {
        let mut clean = Report::with_cap(10_000);
        SyncByteCheck.run(&packet(0x47, 0x0100), &mut clean);
        assert!(clean.is_empty(), "{clean:?}");

        let mut broken = Report::with_cap(10_000);
        SyncByteCheck.run(&packet(0x46, 0x0123), &mut broken);
        let findings = broken.findings();
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].rule_id, "sync-byte");
        assert!(
            findings[0].message.contains("found 0x46"),
            "the finding must name the byte it found: {:?}",
            findings[0].message
        );
    }

    #[test]
    fn a_capped_run_summarises_a_long_run_of_bad_packets() {
        const BAD_PACKETS: usize = 5_000;
        const CAP: usize = 8;
        let ts: Vec<u8> = (0..BAD_PACKETS)
            .flat_map(|_| packet(0x00, 0x0100))
            .collect();
        let mut report = Report::with_cap(CAP);
        crate::run_all(&ts, &[&SyncByteCheck], &mut report);
        assert_eq!(report.len(), CAP);
        assert_eq!(report.suppressed()[0].count, (BAD_PACKETS - CAP) as u64);
        assert_eq!(report.suppressed()[0].last.packet, BAD_PACKETS - 1);
    }
}
