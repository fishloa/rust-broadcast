//! `PtsCheck` — flags non-monotonic decode timestamps and forbidden
//! `PTS_DTS_flags == 01` (ITU-T H.222.0 / ISO/IEC 13818-1 §2.4.3.7).
//!
//! The monotonic clock of an elementary stream is the **decode timestamp**: DTS
//! when present, otherwise PTS. PTS *presentation* order legitimately reorders
//! when B-frames are present, so a backward PTS accompanied by a DTS is NOT a
//! fault. The check therefore tracks the decode timestamp per PID and flags only
//! a genuine backward step (33-bit-wrap-aware). `PTS_DTS_flags` is a 2-bit code
//! (`00`=none, `10`=PTS, `11`=PTS+DTS); `01` is forbidden.
//!
//! The timestamp values and their order come from `mpeg-pes`'s typed header;
//! the 33-bit wrap judgement is `broadcast_common::clock33`, shared with every
//! other user of that clock.
//!
//! Only real PES PIDs are examined: a reassembled unit is treated as a PES only
//! when it starts with the `00 00 01` prefix + a PES stream_id with an optional
//! header (0xBD / 0xC0-0xEF). PSI/SI PIDs (PAT/PMT/EIT/SDT) carry table sections,
//! not PES, and are skipped.
//!
//! # Checks
//!
//! - **dts-backward** / **pts-backward** (Error): the decode timestamp goes
//!   backward on a PID beyond a legal 33-bit wrap (`dts-backward` when a DTS is
//!   present, `pts-backward` for a PTS-only stream).
//! - **pts-forbidden-flags** (Error): `PTS_DTS_flags == 0b01` in a PES header.
//!
//! A signalled TS-layer discontinuity (`discontinuity_indicator == 1`) resets
//! the per-PID baseline so a jump across the discontinuity is not flagged.

use alloc::boxed::Box;
use alloc::collections::btree_map::BTreeMap;
use mpeg_ts::pid::Pid;

use crate::report::{Finding, Location, Severity};
use crate::{Diagnostic, DiagnosticScan, PmtStreamIndex, Report};
use mpeg_pes::PesPacket;
use mpeg_ts::ts::TsPacket;

/// `private_stream_1`, which carries a PES optional header
/// (ISO/IEC 13818-1 §2.4.3.7 Table 2-22).
const STREAM_ID_PRIVATE_STREAM_1: u8 = 0xBD;

/// Lowest audio `stream_id` with a PES optional header (§2.4.3.7 Table 2-22).
const STREAM_ID_AUDIO_MIN: u8 = 0xC0;

/// Highest stream `stream_id` with a PES optional header, covering audio
/// (`0xC0`-`0xDF`) and video (`0xE0`-`0xEF`).
const STREAM_ID_AUDIO_MAX: u8 = 0xEF;

/// `packet_start_code_prefix` (ISO/IEC 13818-1 §2.4.3.2).
const PES_START_CODE: [u8; 3] = [0x00, 0x00, 0x01];

/// Offset of `stream_id` after the `packet_start_code_prefix`.
const PES_STREAM_ID_OFFSET: usize = 3;

/// Shortest PES header that can carry an optional header: start code,
/// `stream_id`, `PES_packet_length`, flags and `PES_header_data_length`
/// (ISO/IEC 13818-1 §2.4.3.6).
const PES_MIN_HEADER_LEN: usize = 9;

/// Which timestamp kind we track per PID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TsValue {
    raw: u64,
    initialised: bool,
}

/// Per-PID PES reassembly and PTS/DTS tracking state.
#[derive(Debug)]
struct PtsPidState {
    /// PES assembler for this PID.
    assembler: mpeg_pes::PesAssembler,
    /// Previous raw decode timestamp (DTS, else PTS) on this PID, 33-bit.
    prev_decode: TsValue,
}

impl Default for PtsPidState {
    fn default() -> Self {
        Self {
            assembler: mpeg_pes::PesAssembler::new(crate::PES_UNIT_BYTES),
            prev_decode: TsValue {
                raw: 0,
                initialised: false,
            },
        }
    }
}

/// Checks decode-timestamp monotonicity and forbidden `PTS_DTS_flags` per PES PID.
///
/// Flags findings when:
/// - the decode timestamp (DTS, else PTS) goes backward on a PID (legal B-frame
///   PTS reordering is never flagged; only real PES PIDs are examined).
/// - a PES header has `PTS_DTS_flags == 0b01`, which is forbidden.
///
/// A signalled TS-layer discontinuity (`discontinuity_indicator == 1`) resets
/// the baseline and does NOT produce backward-jump errors across the break.
#[derive(Debug, Clone, Copy)]
pub struct PtsCheck;

impl Diagnostic for PtsCheck {
    fn scan(&self, _pmt: &PmtStreamIndex) -> Box<dyn DiagnosticScan> {
        Box::new(PtsScan {
            pid_states: BTreeMap::new(),
            index: 0,
        })
    }
}

/// One streaming pass of [`PtsCheck`].
struct PtsScan {
    pid_states: BTreeMap<Pid, PtsPidState>,
    index: usize,
}

impl DiagnosticScan for PtsScan {
    fn feed(&mut self, raw: &[u8], report: &mut Report) {
        let i = self.index;
        self.index += 1;

        let Ok(pkt) = TsPacket::parse(raw) else {
            return;
        };

        let pid = pkt.header.pid;

        // Check for TS-layer discontinuity: if present, reset the entire
        // PES state (assembler + baseline) so the jump across the
        // discontinuity is not flagged — then **fall through** and feed
        // this packet's payload. The discontinuity packet is normally the
        // `payload_unit_start_indicator` start of the first PES after the
        // break, so skipping it would silently drop that access unit and
        // leave the first post-break timestamp unbaselined and unchecked
        // (audit MD-W5).
        if pkt.header.has_adaptation()
            && let Some(Ok(af)) = pkt.adaptation_field()
            && af.discontinuity_indicator
        {
            self.pid_states.remove(&pid);
        }

        let payload = match pkt.payload {
            Some(p) => p,
            None => return,
        };

        if payload.is_empty() {
            return;
        }

        let pus = pkt.header.pusi;

        let state = self.pid_states.entry(pid).or_default();
        if let Some(pes_bytes) = state.assembler.feed(pus, payload) {
            check_pes(&pes_bytes, i, pid, report, &mut state.prev_decode);
        }
    }

    fn finish(&mut self, report: &mut Report) {
        let last = self.index.saturating_sub(1);
        for (&pid, state) in self.pid_states.iter_mut() {
            if let Some(pes_bytes) = state.assembler.flush() {
                check_pes(&pes_bytes, last, pid, report, &mut state.prev_decode);
            }
        }
    }
}

/// Stream IDs that carry a PES optional header with PTS/DTS
/// (ISO/IEC 13818-1 §2.4.3.7 Table 2-22): `private_stream_1` (0xBD),
/// audio (0xC0-0xDF), video (0xE0-0xEF). All other stream_ids (padding,
/// program_stream_map, etc.) — and any payload that is not a PES at all
/// (PSI/SI section data on PIDs like PAT/PMT/EIT) — are skipped.
fn is_pes_with_optional_header(stream_id: u8) -> bool {
    stream_id == STREAM_ID_PRIVATE_STREAM_1
        || (STREAM_ID_AUDIO_MIN..=STREAM_ID_AUDIO_MAX).contains(&stream_id)
}

/// Check a single assembled unit for PTS/DTS issues.
///
/// The unit is only treated as a PES when it begins with the
/// `packet_start_code_prefix` (`00 00 01`) followed by a stream_id that carries
/// an optional header. This guard is essential: `PtsCheck` sees *every* PID, and
/// PSI/SI PIDs (PAT/PMT/EIT/SDT) carry table sections, not PES — without the
/// guard their section bytes get misread as a PES header.
///
/// Timing is validated on the **decode timestamp** (DTS when present, otherwise
/// PTS): decode order is the monotonic clock. PTS alone is *presentation* order
/// and legitimately reorders when B-frames are present, so a "backward PTS" is
/// NOT a fault and is never flagged when a DTS accompanies it.
fn check_pes(
    pes_bytes: &[u8],
    packet_index: usize,
    pid: Pid,
    report: &mut Report,
    prev_decode: &mut TsValue,
) {
    // Gate: must be a real PES with an optional header.
    if pes_bytes.len() < PES_MIN_HEADER_LEN || pes_bytes[..PES_START_CODE.len()] != PES_START_CODE {
        return;
    }
    let stream_id = pes_bytes[PES_STREAM_ID_OFFSET];
    if !is_pes_with_optional_header(stream_id) {
        return;
    }

    let pes = match PesPacket::parse(pes_bytes) {
        Ok(pes) => pes,
        Err(mpeg_pes::Error::ForbiddenPtsDtsFlags) => {
            report.push(Finding::new(
                Severity::Error,
                Location::at_pid(packet_index, pid),
                "pts-forbidden-flags",
                alloc::format!(
                    "Forbidden PTS_DTS_flags == 0b01 on PID 0x{pid:04X} \
                     (stream_id 0x{stream_id:02X}) — ITU-T H.222.0 §2.4.3.7",
                ),
            ));
            return;
        }
        Err(_) => return,
    };
    let Some(ref header) = pes.header else {
        return;
    };

    // The decode clock is DTS when present, else PTS. (When only PTS is present
    // there is no B-frame reordering signalled, so PTS == the decode order.)
    let (raw, present, kind) = match (header.dts, header.pts) {
        (Some(dts), _) => (dts.ticks(), true, "DTS"),
        (None, Some(pts)) => (pts.ticks(), true, "PTS"),
        (None, None) => (0, false, ""),
    };
    if !present {
        return;
    }

    if prev_decode.initialised
        && let Some(delta) = backward_step(prev_decode.raw, raw)
    {
        let rule = if kind == "DTS" {
            "dts-backward"
        } else {
            "pts-backward"
        };
        report.push(Finding::new(
            Severity::Error,
            Location::at_pid(packet_index, pid),
            rule,
            alloc::format!(
                "Non-monotonic {} (decode order) on PID 0x{:04X}: raw {} → {} (backward delta {})",
                kind,
                pid,
                prev_decode.raw,
                raw,
                delta,
            ),
        ));
    }
    prev_decode.raw = raw;
    prev_decode.initialised = true;
}

/// The size of a backward step on the 33-bit decode clock, or `None` for a
/// legal step (including a wrap): a genuine backward jump is a forward
/// distance past half the range, and its size is the rest of the range.
fn backward_step(previous: u64, current: u64) -> Option<u64> {
    let delta = broadcast_common::clock33::wrapping_forward_distance(previous, current);
    if delta == 0 || delta <= broadcast_common::clock33::WRAP_33BIT_HALF {
        return None;
    }
    Some(broadcast_common::clock33::WRAP_33BIT - delta)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Half of the 33-bit range — the threshold that separates a genuine backward
    /// jump from a legal wrap (owned by `broadcast_common::clock33`).
    const PTS_WRAP_MIDPOINT: u64 = broadcast_common::clock33::WRAP_33BIT_HALF;

    use crate::report::Report;
    use alloc::{vec, vec::Vec};

    /// Build a TS packet (188 bytes) containing a PES fragment with the given
    /// raw PES bytes at the start of its payload (payload_unit_start=true).
    fn make_pes_packet(pid: Pid, cc: u8, pes_bytes: &[u8]) -> Vec<u8> {
        let mut pkt = vec![0x47u8; 188];
        pkt[1] = ((pid.value() >> 8) as u8) & 0x1F;
        pkt[2] = (pid.value() & 0xFF) as u8;
        // AFC=01 (payload only), PUSI=1, CC=cc.
        // Byte 1: PUSI=1 at bit 6, no adaptation
        pkt[1] |= 0x40; // payload_unit_start
        pkt[3] = 0x10 | (cc & 0x0F); // no adaptation, payload only

        let len = pes_bytes.len().min(184);
        pkt[4..4 + len].copy_from_slice(&pes_bytes[..len]);
        pkt
    }

    /// Build a complete PES packet with PTS (PTS_DTS_flags = 0b10).
    /// Returns the PES bytes (not wrapped in TS).
    fn build_pes_with_pts(stream_id: u8, pts_raw: u64, payload: &[u8]) -> Vec<u8> {
        let pts_bytes = mpeg_pes::Pts::try_new(pts_raw).unwrap().to_field_bytes();
        let _hdr_data_len = 5 + payload.len(); // 5-byte PTS + ... well, the hdr data
        // Minimal PES: no header_stuffing, no other flags.
        // flags1 = 0x80 (marker bit, no scrambling, no flags)
        // flags2 = 0x80 (PTS_DTS_flags=10)
        let hdr_len = 5u8; // PTS only, no stuffing
        let pes_len = 9 + hdr_len as usize + payload.len();
        let mut pes = Vec::with_capacity(pes_len);
        pes.extend_from_slice(&[0x00, 0x00, 0x01, stream_id]);
        let length = if pes_len > 6 { (pes_len - 6) as u16 } else { 0 };
        pes.extend_from_slice(&length.to_be_bytes());
        pes.push(0x80); // flags1: marker + no special flags
        pes.push(0x80); // flags2: PTS_DTS_flags=10
        pes.push(hdr_len); // PES_header_data_length
        pes.extend_from_slice(&pts_bytes);
        pes.extend_from_slice(payload);
        pes
    }

    /// Encode a 5-byte PTS/DTS field with the given marker nibble (0b0011 for
    /// the PTS of a PTS+DTS pair, 0b0001 for the DTS) — ISO/IEC 13818-1 §2.4.3.7.
    fn ts_field(marker: u8, v: u64) -> [u8; 5] {
        [
            (marker << 4) | ((((v >> 30) & 0x7) as u8) << 1) | 1,
            ((v >> 22) & 0xFF) as u8,
            ((((v >> 15) & 0x7F) as u8) << 1) | 1,
            ((v >> 7) & 0xFF) as u8,
            (((v & 0x7F) as u8) << 1) | 1,
        ]
    }

    /// Build a complete PES packet with both PTS and DTS (PTS_DTS_flags = 0b11).
    fn build_pes_with_pts_dts(stream_id: u8, pts: u64, dts: u64, payload: &[u8]) -> Vec<u8> {
        let hdr_len = 10u8; // 5-byte PTS + 5-byte DTS
        let pes_len = 9 + hdr_len as usize + payload.len();
        let mut pes = Vec::with_capacity(pes_len);
        pes.extend_from_slice(&[0x00, 0x00, 0x01, stream_id]);
        pes.extend_from_slice(&((pes_len - 6) as u16).to_be_bytes());
        pes.push(0x80); // flags1
        pes.push(0xC0); // flags2: PTS_DTS_flags = 0b11
        pes.push(hdr_len);
        pes.extend_from_slice(&ts_field(0b0011, pts));
        pes.extend_from_slice(&ts_field(0b0001, dts));
        pes.extend_from_slice(payload);
        pes
    }

    /// B-frame reordering: PTS goes backward while DTS advances → NOT a fault.
    #[test]
    fn bframe_pts_reorder_with_monotonic_dts_not_flagged() {
        let pid = 0x0100;
        let mut ts = Vec::new();
        // AU 0: pts=dts=90_000. AU 1: pts=87_000 (backward, reorder) dts=93_000 (forward).
        ts.extend_from_slice(&make_pes_packet(
            Pid::from_wire_masked(pid),
            0,
            &build_pes_with_pts_dts(0xE0, 90_000, 90_000, &[0xAA]),
        ));
        ts.extend_from_slice(&make_pes_packet(
            Pid::from_wire_masked(pid),
            1,
            &build_pes_with_pts_dts(0xE0, 87_000, 93_000, &[0xBB]),
        ));
        let mut report = Report::with_cap(10_000);
        PtsCheck.run(&ts, &mut report);
        assert!(
            report.findings().is_empty(),
            "B-frame PTS reorder with monotonic DTS must not be flagged, got {:?}",
            report.findings()
        );
    }

    /// Backward DTS (decode order) IS a fault.
    #[test]
    fn dts_backward_flagged() {
        let pid = 0x0100;
        let mut ts = Vec::new();
        ts.extend_from_slice(&make_pes_packet(
            Pid::from_wire_masked(pid),
            0,
            &build_pes_with_pts_dts(0xE0, 90_000, 90_000, &[0xAA]),
        ));
        // dts=84_000 < prev 90_000 → backward decode timestamp.
        ts.extend_from_slice(&make_pes_packet(
            Pid::from_wire_masked(pid),
            1,
            &build_pes_with_pts_dts(0xE0, 96_000, 84_000, &[0xBB]),
        ));
        let mut report = Report::with_cap(10_000);
        PtsCheck.run(&ts, &mut report);
        let dts_back: Vec<_> = report
            .findings()
            .iter()
            .filter(|f| f.rule_id == "dts-backward")
            .collect();
        assert_eq!(
            dts_back.len(),
            1,
            "expected one dts-backward finding, got {:?}",
            report.findings()
        );
    }

    /// Build a complete PES packet with PTS_DTS_flags = 0b01 (forbidden).
    /// The typed parse will see no-PTS, but we detect it at the raw byte level.
    fn build_pes_forbidden_flags(stream_id: u8, payload: &[u8]) -> Vec<u8> {
        // flags2 with PTS_DTS_flags = 0b01
        let pes_len = 9 + payload.len();
        let mut pes = vec![0x00, 0x00, 0x01, stream_id];
        let length = if pes_len > 6 { (pes_len - 6) as u16 } else { 0 };
        pes.extend_from_slice(&length.to_be_bytes());
        pes.push(0x80); // flags1
        pes.push(0x40); // flags2: PTS_DTS_flags=01
        pes.push(0x00); // PES_header_data_length = 0 (no PTS data follows)
        pes.extend_from_slice(payload);
        pes
    }

    /// Helper: PTS half range constant for tests.
    const PTS_MOD: u64 = 1u64 << 33;

    #[test]
    fn single_pes_no_findings() {
        let pid = 0x0100;
        let pes = build_pes_with_pts(0xE0, 90_000, &[0xAA, 0xBB]);
        let ts = make_pes_packet(Pid::from_wire_masked(pid), 0, &pes);
        let mut report = Report::with_cap(10_000);
        PtsCheck.run(&ts, &mut report);
        assert!(
            report.is_empty(),
            "single PES should produce no findings, got {:?}",
            report.findings()
        );
    }

    #[test]
    fn forward_pts_no_findings() {
        let pid = 0x0100;
        let mut ts = Vec::new();
        ts.extend_from_slice(&make_pes_packet(
            Pid::from_wire_masked(pid),
            0,
            &build_pes_with_pts(0xE0, 90_000, &[0xAA]),
        ));
        ts.extend_from_slice(&make_pes_packet(
            Pid::from_wire_masked(pid),
            1,
            &build_pes_with_pts(0xE0, 93_000, &[0xBB]),
        ));
        let mut report = Report::with_cap(10_000);
        PtsCheck.run(&ts, &mut report);
        assert!(
            report.is_empty(),
            "forward PTS should produce no findings, got {:?}",
            report.findings()
        );
    }

    #[test]
    fn backward_pts_flags_error() {
        let pid = 0x0100;
        let mut ts = Vec::new();
        ts.extend_from_slice(&make_pes_packet(
            Pid::from_wire_masked(pid),
            0,
            &build_pes_with_pts(0xE0, 90_000, &[0xAA]),
        ));
        ts.extend_from_slice(&make_pes_packet(
            Pid::from_wire_masked(pid),
            1,
            &build_pes_with_pts(0xE0, 40_000, &[0xBB]),
        ));
        let mut report = Report::with_cap(10_000);
        PtsCheck.run(&ts, &mut report);
        let bw: Vec<_> = report
            .findings()
            .iter()
            .filter(|f| f.rule_id == "pts-backward")
            .collect();
        assert_eq!(
            bw.len(),
            1,
            "expected one pts-backward finding, got {:?}",
            report.findings()
        );
        assert_eq!(bw[0].severity, Severity::Error);
    }

    #[test]
    fn legal_pts_wrap_not_flagged() {
        let pid = 0x0100;
        let mut ts = Vec::new();
        // Near the top of the 33-bit range.
        let near_wrap = PTS_MOD - 5000;
        ts.extend_from_slice(&make_pes_packet(
            Pid::from_wire_masked(pid),
            0,
            &build_pes_with_pts(0xE0, near_wrap, &[0xAA]),
        ));
        // Just past wrap.
        ts.extend_from_slice(&make_pes_packet(
            Pid::from_wire_masked(pid),
            1,
            &build_pes_with_pts(0xE0, 1000, &[0xBB]),
        ));
        let mut report = Report::with_cap(10_000);
        PtsCheck.run(&ts, &mut report);
        let bw: Vec<_> = report
            .findings()
            .iter()
            .filter(|f| f.rule_id == "pts-backward")
            .collect();
        assert!(
            bw.is_empty(),
            "legal PTS wrap should not be flagged: {:?}",
            report.findings()
        );
    }

    /// A forward step of exactly half the 33-bit range is still forward (no
    /// finding); one tick more is a backward step. Pins the boundary the
    /// wrap-vs-backward rule turns on.
    #[test]
    fn half_range_step_is_forward_not_backward() {
        fn report_after(second: u64) -> Report {
            let pid = 0x0100;
            let mut ts = Vec::new();
            ts.extend_from_slice(&make_pes_packet(
                Pid::from_wire_masked(pid),
                0,
                &build_pes_with_pts(0xE0, 0, &[0xAA]),
            ));
            ts.extend_from_slice(&make_pes_packet(
                Pid::from_wire_masked(pid),
                1,
                &build_pes_with_pts(0xE0, second, &[0xBB]),
            ));
            let mut report = Report::with_cap(10_000);
            PtsCheck.run(&ts, &mut report);
            report
        }

        let at_half = report_after(PTS_WRAP_MIDPOINT);
        assert!(
            at_half
                .findings()
                .iter()
                .all(|f| f.rule_id != "pts-backward"),
            "exactly half the range is a forward step, got {:?}",
            at_half.findings()
        );

        let past_half = report_after(PTS_WRAP_MIDPOINT + 1);
        assert_eq!(
            past_half
                .findings()
                .iter()
                .filter(|f| f.rule_id == "pts-backward")
                .count(),
            1,
            "one tick past half the range is backward, got {:?}",
            past_half.findings()
        );
    }

    #[test]
    fn forbidden_pts_dts_flags_detected() {
        let pid = 0x0100;
        let pes = build_pes_forbidden_flags(0xE0, &[0xAA, 0xBB]);
        let ts = make_pes_packet(Pid::from_wire_masked(pid), 0, &pes);
        let mut report = Report::with_cap(10_000);
        PtsCheck.run(&ts, &mut report);
        let ff: Vec<_> = report
            .findings()
            .iter()
            .filter(|f| f.rule_id == "pts-forbidden-flags")
            .collect();
        assert_eq!(
            ff.len(),
            1,
            "expected one pts-forbidden-flags finding, got {:?}",
            report.findings()
        );
        assert_eq!(ff[0].severity, Severity::Error);
    }

    #[test]
    fn discontinuity_resets_baseline() {
        let pid = 0x0100;
        // Build helper for packets with adaptation field (carrying discontinuity
        // indicator) + PES payload.
        fn make_disc_pkt(pid: Pid, cc: u8, pes_bytes: &[u8], discontinuity: bool) -> Vec<u8> {
            let mut pkt = vec![0x47u8; 188];
            pkt[1] = 0x40 | ((pid.value() >> 8) as u8) & 0x1F;
            pkt[2] = (pid.value() & 0xFF) as u8;
            pkt[3] = 0x30 | (cc & 0x0F); // AFC=11 (adaptation+payload)
            pkt[4] = 1; // adaptation_field_length = 1 (flags byte only)
            pkt[5] = if discontinuity { 0x80 } else { 0x00 };
            let len = pes_bytes.len().min(188 - 6);
            pkt[6..6 + len].copy_from_slice(&pes_bytes[..len]);
            pkt
        }

        // Packet 0: PES with PTS=90000, no discontinuity.
        let pes0 = build_pes_with_pts(0xE0, 90_000, &[0xAA]);
        // Packet 1: PES with PTS=40000, WITH discontinuity.
        // The discontinuity completely resets state (assembler + baseline),
        // so the 40000 starts fresh with no previous PTS.
        let pes1 = build_pes_with_pts(0xE0, 40_000, &[0xBB]);
        // Packet 2: PES with PTS=45000 (forward from 40000), no discontinuity.
        let pes2 = build_pes_with_pts(0xE0, 45_000, &[0xCC]);

        let mut ts = Vec::new();
        ts.extend_from_slice(&make_disc_pkt(Pid::from_wire_masked(pid), 0, &pes0, false));
        ts.extend_from_slice(&make_disc_pkt(Pid::from_wire_masked(pid), 1, &pes1, true));
        ts.extend_from_slice(&make_disc_pkt(Pid::from_wire_masked(pid), 2, &pes2, false));
        let mut report = Report::with_cap(10_000);
        PtsCheck.run(&ts, &mut report);
        let bw: Vec<_> = report
            .findings()
            .iter()
            .filter(|f| f.rule_id == "pts-backward")
            .collect();
        assert!(
            bw.is_empty(),
            "discontinuity-reset baseline should not produce backward errors: {:?}",
            report.findings()
        );
    }

    /// Audit MD-W5: the discontinuity packet's own PES must still be fed to
    /// the (freshly reset) assembler. It is normally the start of the first
    /// PES after the break, and the first post-break timestamp is the
    /// baseline every later one is compared against — skipping the packet
    /// loses that access unit entirely.
    ///
    /// Bite: with the packet skipped, the following PTS has nothing to be
    /// compared against, so a backward step after the discontinuity goes
    /// unreported.
    #[test]
    fn discontinuity_packet_payload_is_still_checked() {
        let pid = 0x0100;
        fn make_disc_pkt(pid: Pid, cc: u8, pes_bytes: &[u8], discontinuity: bool) -> Vec<u8> {
            let mut pkt = vec![0x47u8; 188];
            pkt[1] = 0x40 | ((pid.value() >> 8) as u8) & 0x1F;
            pkt[2] = (pid.value() & 0xFF) as u8;
            pkt[3] = 0x30 | (cc & 0x0F); // AFC=11 (adaptation+payload)
            pkt[4] = 1; // adaptation_field_length = 1 (flags byte only)
            pkt[5] = if discontinuity { 0x80 } else { 0x00 };
            let len = pes_bytes.len().min(188 - 6);
            pkt[6..6 + len].copy_from_slice(&pes_bytes[..len]);
            pkt
        }

        // PTS 90000, then a discontinuity carrying PTS 500000, then a PTS
        // that steps BACKWARD from 500000 — the first post-break timestamp is
        // the baseline for this comparison.
        let pes0 = build_pes_with_pts(0xE0, 90_000, &[0xAA]);
        let pes_disc = build_pes_with_pts(0xE0, 500_000, &[0xBB]);
        let pes_after = build_pes_with_pts(0xE0, 100_000, &[0xCC]);

        let mut ts = Vec::new();
        ts.extend_from_slice(&make_disc_pkt(Pid::from_wire_masked(pid), 0, &pes0, false));
        ts.extend_from_slice(&make_disc_pkt(
            Pid::from_wire_masked(pid),
            1,
            &pes_disc,
            true,
        ));
        ts.extend_from_slice(&make_disc_pkt(
            Pid::from_wire_masked(pid),
            2,
            &pes_after,
            false,
        ));

        let mut report = Report::with_cap(10_000);
        PtsCheck.run(&ts, &mut report);
        let bw: Vec<_> = report
            .findings()
            .iter()
            .filter(|f| f.rule_id == "pts-backward")
            .collect();
        assert_eq!(
            bw.len(),
            1,
            "the PTS on the discontinuity packet must baseline the next comparison, so a backward step after it is reported; got {:?}",
            report.findings()
        );
        assert!(
            bw[0].message.contains("500000"),
            "the finding must be measured against the discontinuity packet's own PTS 500000, got {:?}",
            bw[0].message
        );
    }

    /// Only stream_ids carrying a PES optional header are checked: padding /
    /// other non-PES ids (0xBE, 0xF0+) are skipped even when their bytes
    /// would decode as forbidden flags.
    #[test]
    fn stream_id_gate_selects_only_pes_with_optional_header() {
        // 0xBE bytes that would read as PTS_DTS_flags == 01 are skipped.
        let padding = build_pes_forbidden_flags(0xBE, &[0xAA]);
        let ts = make_pes_packet(Pid::from_wire_masked(0x0100), 0, &padding);
        let mut report = Report::with_cap(10_000);
        PtsCheck.run(&ts, &mut report);
        assert!(
            report.findings().is_empty(),
            "stream_id 0xBE is not a PES and must be skipped: {:?}",
            report.findings()
        );

        // 0xF3 is outside the stream-id set this check accepts (0xBD,
        // 0xC0..=0xEF); its forbidden-flag bytes must not be parsed as a PES.
        let reserved = build_pes_forbidden_flags(0xF3, &[0xAA]);
        let ts = make_pes_packet(Pid::from_wire_masked(0x0100), 0, &reserved);
        let mut report = Report::with_cap(10_000);
        PtsCheck.run(&ts, &mut report);
        assert!(
            report.findings().is_empty(),
            "stream_id 0xF3 is not an accepted PES id and must be skipped: {:?}",
            report.findings()
        );

        // 0xBD (private_stream_1) carries a DTS: a backward step is flagged.
        let mut ts = Vec::new();
        ts.extend_from_slice(&make_pes_packet(
            Pid::from_wire_masked(0x0100),
            0,
            &build_pes_with_pts_dts(0xBD, 90_000, 90_000, &[0xAA]),
        ));
        ts.extend_from_slice(&make_pes_packet(
            Pid::from_wire_masked(0x0100),
            1,
            &build_pes_with_pts_dts(0xBD, 96_000, 84_000, &[0xBB]),
        ));
        let mut report = Report::with_cap(10_000);
        PtsCheck.run(&ts, &mut report);
        assert_eq!(
            report
                .findings()
                .iter()
                .filter(|f| f.rule_id == "dts-backward")
                .count(),
            1,
            "stream_id 0xBD is a PES and a backward DTS must be flagged: {:?}",
            report.findings()
        );

        // 0xF0 is reserved/padding: skipped even with the same timestamps.
        let mut ts = Vec::new();
        ts.extend_from_slice(&make_pes_packet(
            Pid::from_wire_masked(0x0100),
            0,
            &build_pes_with_pts_dts(0xF0, 90_000, 90_000, &[0xAA]),
        ));
        ts.extend_from_slice(&make_pes_packet(
            Pid::from_wire_masked(0x0100),
            1,
            &build_pes_with_pts_dts(0xF0, 96_000, 84_000, &[0xBB]),
        ));
        let mut report = Report::with_cap(10_000);
        PtsCheck.run(&ts, &mut report);
        assert!(
            report.findings().is_empty(),
            "stream_id 0xF0 is not a PES and must be skipped: {:?}",
            report.findings()
        );
    }

    /// A PUSI packet whose payload is exactly `payload` bytes, sized by a
    /// filler adaptation field (so a sub-9-byte unit is reachable).
    fn make_short_pes_packet(pid: Pid, cc: u8, payload: &[u8]) -> Vec<u8> {
        let mut pkt = vec![0xFFu8; 188];
        pkt[0] = 0x47;
        pkt[1] = 0x40 | (((pid.value() >> 8) as u8) & 0x1F);
        pkt[2] = (pid.value() & 0xFF) as u8;
        pkt[3] = 0x30 | (cc & 0x0F); // AFC=11 (adaptation + payload)
        let af_len = 188 - 5 - payload.len();
        pkt[4] = af_len as u8;
        pkt[5] = 0x00; // adaptation flags: nothing
        let start = 5 + af_len;
        pkt[start..start + payload.len()].copy_from_slice(payload);
        pkt
    }

    /// A unit shorter than the 9-byte PES header must be skipped, not
    /// indexed past its end; a full 9-byte unit is still checked.
    #[test]
    fn short_unit_guard_does_not_panic() {
        let pid = Pid::from_wire_masked(0x0100);
        let three = [0x00u8, 0x00, 0x01];
        let four = [0x00u8, 0x00, 0x00, 0x00];
        let eight = [0x00u8; 8];
        let forbidden = build_pes_forbidden_flags(0xE0, &[]);
        assert_eq!(
            forbidden.len(),
            9,
            "the forbidden-flags PES must be exactly 9 bytes",
        );

        let mut ts = Vec::new();
        for (cc, payload) in [
            (0u8, &[0x00u8, 0x00][..]),
            (1, &three[..]),
            (2, &four[..]),
            (3, &eight[..]),
            (4, &forbidden[..]),
            (5, &[0x00u8, 0x00][..]), // flushes the 9-byte unit
        ] {
            ts.extend_from_slice(&make_short_pes_packet(pid, cc, payload));
        }

        let mut report = Report::with_cap(10_000);
        PtsCheck.run(&ts, &mut report);
        assert_eq!(
            report
                .findings()
                .iter()
                .filter(|f| f.rule_id == "pts-forbidden-flags")
                .count(),
            1,
            "only the 9-byte unit is long enough to be checked: {:?}",
            report.findings()
        );
    }
}
