//! Validate `dvb-subtitle` against real broadcast captures.
//!
//! Extracts the DVB subtitle PES (data_identifier 0x20) from the committed
//! `dvb-si` capture fixtures, reassembles each PES with `mpeg-pes`, and parses
//! the PES data field into typed segments — then proves the serializer is
//! byte-exact on real-world bytes (the round-trip invariant, on data we did
//! not author).

use std::collections::BTreeMap;
use std::fs;

use broadcast_core::{Parse, Serialize};
use dvb_subtitle::{AnySegment, ObjectDataPayload, PesDataField};
use mpeg_pes::{PesPacket, Pts, StreamId};

pub(crate) fn m6_bytes() -> Vec<u8> {
    let path = test_fixtures::path(M6);
    fs::read(path).expect("fixture m6-single.ts must be present")
}

/// Bytes of a capture: the committed public one, else the private repo
/// (skipped loudly when it is not checked out).
pub(crate) fn capture_bytes(path: &str) -> Option<Vec<u8>> {
    if path == M6 {
        return Some(m6_bytes());
    }
    test_fixtures::require_bytes(path, "fixture_subtitle")
}

const PKT: usize = 188;
const M6: &str = "ts/m6-single.ts";
const FRANCE_TNT: &str = "ts/france-tnt-uhf32-si-audio.ts";
const TF1_HEAD: &str = "ts/tf1-data-pid-pts0-head-2-mb-zenith-tv.ts";
pub(crate) const SUBTITLE_PID: u16 = 0x008C; // component in m6-single.ts carrying DVB subtitle

/// First intact subtitle data field of the public TNT capture (lazy, shared).
pub(crate) static TNT_5W_PES: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();

/// The public French TNT capture (5W, 12732 V): intact subtitle PES with
/// region, CLUT and object segments. Used by tests that need real region /
/// CLUT data when the private captures are not checked out (m6 is a lossy
/// capture: its only intact subtitle PES holds DDS, PCS and EDS).
pub(crate) const TNT_5W: (&str, &[u16]) = (
    "ts/tnt-5w-12732v-isi6-10s.ts",
    &[
        0x0096, 0x0097, 0x00FA, 0x0226, 0x0227, 0x028A, 0x028B, 0x02EE,
    ],
);

/// Every capture fixture and the subtitle PIDs on it (PMT scan, 2026-12-18).
/// `m6-single.ts` is public; the other two come from the private repo.
pub(crate) const CAPTURES: &[(&str, &[u16])] = &[
    (M6, &[SUBTITLE_PID]),
    (
        FRANCE_TNT,
        &[
            0x0096, 0x0097, 0x00FA, 0x00FB, 0x0226, 0x0227, 0x028A, 0x028B, 0x02EE,
        ],
    ),
    (TF1_HEAD, &[0x0096, 0x0097]),
];
// DVB subtitle is carried in private_stream_1 with data_identifier 0x20; the same
// PID also multiplexes padding_stream (0xBE) PES, which are not subtitle.
const PRIVATE_STREAM_1: StreamId = StreamId::new(0xBD);
const DATA_IDENTIFIER_DVB_SUBTITLE: u8 = 0x20;

/// A TS packet carrying the given PID's payload: `(pid, payload_unit_start,
/// continuity_counter, payload)`; `None` for a packet without payload or a
/// non-sync byte.
fn ts_payload(p: &[u8]) -> Option<(u16, bool, u8, &[u8])> {
    if p.len() != PKT || p[0] != 0x47 {
        return None;
    }
    let pid = (u16::from(p[1] & 0x1F) << 8) | u16::from(p[2]);
    let pusi = p[1] & 0x40 != 0;
    let cc = p[3] & 0x0F;
    let start = match (p[3] >> 4) & 0x03 {
        1 => 4,
        3 => 5 + usize::from(p[4]),
        _ => return None,
    };
    (start < PKT).then(|| (pid, pusi, cc, &p[start..]))
}

/// What the reassembly of one capture PID dropped, for the printed count.
#[derive(Default)]
pub(crate) struct Dropped {
    /// PES units whose TS packets lost packets (a continuity_counter gap).
    pub cc_gap: usize,
    /// PES units that ended short of their stated `PES_packet_length`.
    pub short: usize,
    /// Trailing packets after a PES passed its stated length (orphans).
    pub orphan: usize,
}

/// Reassemble the intact PES packets on `pid` from a TS capture.
///
/// A PES is yielded only when it is intact: every payload-bearing TS packet
/// of the unit continues the `continuity_counter` (increments by one mod 16)
/// and, when `PES_packet_length` is non-zero, that many bytes were collected.
/// A unit is cut at its stated length; packets after the unit's end (or
/// continuation packets with no start, belonging to a lost PES) are dropped
/// and counted. A lossy capture is never assembled across a gap.
pub(crate) fn subtitle_pes_counted(ts: &[u8], pid: u16) -> (Vec<Vec<u8>>, Dropped) {
    let mut out = Vec::new();
    let mut dropped = Dropped::default();
    let mut unit = Unit::default();
    for pkt in ts.chunks(PKT) {
        let Some((p, pusi, cc, payload)) = ts_payload(pkt) else {
            continue;
        };
        if p != pid {
            continue;
        }
        if pusi {
            unit.finish(&mut out, &mut dropped);
            unit.start(cc, payload);
            if unit.ready() {
                unit.finish(&mut out, &mut dropped);
            }
        } else if !unit.started {
            dropped.orphan += 1;
        } else {
            unit.continuation(cc, payload);
            if unit.ready() {
                unit.finish(&mut out, &mut dropped);
            }
        }
    }
    unit.finish(&mut out, &mut dropped);
    (out, dropped)
}

/// One PES being assembled.
#[derive(Default)]
struct Unit {
    bytes: Vec<u8>,
    started: bool,
    prev_cc: Option<u8>,
    stated: Option<usize>,
    lost: bool,
}

impl Unit {
    fn start(&mut self, cc: u8, payload: &[u8]) {
        self.bytes.clear();
        self.started = true;
        self.lost = false;
        self.prev_cc = Some(cc);
        self.stated = stmt_len(payload);
        self.bytes.extend_from_slice(payload);
    }

    fn continuation(&mut self, cc: u8, payload: &[u8]) {
        if !self.lost && self.prev_cc.is_some_and(|c| (c + 1) & 0x0F != cc) {
            self.lost = true;
        }
        self.prev_cc = Some(cc);
        if self.lost {
            return;
        }
        self.bytes.extend_from_slice(payload);
        if self.stated.is_none() && self.bytes.len() >= 6 {
            self.stated = stmt_len(&self.bytes);
        }
    }

    fn ready(&self) -> bool {
        self.started && !self.lost && self.stated.is_some_and(|n| self.bytes.len() >= n)
    }

    fn finish(&mut self, out: &mut Vec<Vec<u8>>, dropped: &mut Dropped) {
        if !self.started {
            return;
        }
        self.started = false;
        let bytes = core::mem::take(&mut self.bytes);
        if self.lost {
            dropped.cc_gap += 1;
            return;
        }
        match self.stated {
            Some(need) if bytes.len() >= need => out.push(bytes[..need].to_vec()),
            Some(_) => dropped.short += 1,
            None => out.push(bytes),
        }
        self.stated = None;
        self.prev_cc = None;
    }
}

/// The whole PES length (6-byte header + `PES_packet_length`) when the
/// payload starts with a PES header that states a bounded length.
fn stmt_len(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 6 || bytes[..3] != [0x00, 0x00, 0x01] {
        return None;
    }
    let len = usize::from(u16::from(bytes[4]) << 8 | u16::from(bytes[5]));
    (len != 0).then_some(len + 6)
}

/// Reassemble the intact subtitle PES packets on `pid` from a TS capture.
pub(crate) fn subtitle_pes(ts: &[u8], pid: u16) -> Vec<Vec<u8>> {
    subtitle_pes_counted(ts, pid).0
}

/// The `private_stream_1` payload of a reassembled PES unit, or `None` for
/// another `stream_id`.
///
/// This capture joins the stream mid-PES, so its units are truncated: the
/// declared `PES_packet_length` runs past the captured bytes, which the parser
/// reports (#2746). The subtitle data field is still the bytes after the
/// header — the 3 fixed header bytes at offset 6, `PES_header_data_length`
/// at offset 8, then the payload (ISO/IEC 13818-1 Table 2-21) — so that
/// payload is read directly here rather than from a packet the parser refuses.
pub(crate) fn subtitle_payload(raw: &[u8]) -> Option<&[u8]> {
    if raw.get(3) != Some(&PRIVATE_STREAM_1.get()) {
        return None;
    }
    let hdl = usize::from(*raw.get(8)?);
    raw.get(9 + hdl..)
}

/// Every DVB subtitle PES data field on `pid`, with the PES PTS if it announces one.
pub(crate) fn subtitle_pes_of(path: &str, pid: u16) -> Vec<(Option<u64>, Vec<u8>)> {
    let Some(ts) = capture_bytes(path) else {
        return Vec::new();
    };
    let (pes, dropped) = subtitle_pes_counted(&ts, pid);
    if dropped.cc_gap + dropped.short + dropped.orphan != 0 {
        eprintln!(
            "fixture_subtitle: {path} pid {pid:#06X}: dropped {} PES ({} cc gap, {} short), {} orphan packets",
            dropped.cc_gap + dropped.short,
            dropped.cc_gap,
            dropped.short,
            dropped.orphan
        );
    }
    let mut out = Vec::new();
    for raw in pes {
        let Some(payload) = subtitle_payload(&raw) else {
            continue;
        };
        let pts = PesPacket::parse_unit(&raw)
            .ok()
            .and_then(|(packet, _)| packet.header)
            .and_then(|h| h.pts)
            .map(Pts::ticks);
        out.push((pts, payload.to_vec()));
    }
    out
}

/// Intact subtitle `PES_data_field`s in each capture, and the PID that
/// carries them: `(path, subtitle data fields, pid)`. Every intact PES must
/// parse and round-trip; losing any is a failure. (A lossy capture also
/// carries PES with lost packets; the helper drops those.)
const SUBTITLE_FIELD_COUNTS: &[(&str, usize, u16)] = &[
    (M6, 1, SUBTITLE_PID),
    (FRANCE_TNT, 19, 0x0096),
    (TF1_HEAD, 1, 0x0096),
];

/// Runs the spec forbids (Table 26: an 8-bit coloured run shorter than 3)
/// across every code-string sub-block of `field`. Real encoders follow T26.
fn reserved_runs(field: &PesDataField<'_>) -> u32 {
    let mut total = 0;
    for seg in &field.segments {
        let AnySegment::ObjectData(ods) = seg else {
            continue;
        };
        let ObjectDataPayload::InterlacedPixels(ip) = &ods.payload else {
            continue;
        };
        for sub in ip.top_sub_blocks.iter().chain(ip.bottom_sub_blocks.iter()) {
            if let Some(runs) = sub.runs() {
                total += runs.reserved_runs();
            }
        }
    }
    total
}

/// `PesDataField::parse` and its round trip over every subtitle PES data field
/// of every capture PID, and each capture's exact subtitle data-field count.
#[test]
fn every_capture_pid_parses_and_round_trips() {
    for &(path, pids) in CAPTURES {
        if capture_bytes(path).is_none() {
            continue;
        }
        let mut fields = 0usize;
        for &pid in pids {
            for (index, (pts, payload)) in subtitle_pes_of(path, pid).into_iter().enumerate() {
                let at = format!("{path} pid {pid:#06X} PES {index} (pts {pts:?})");
                let field = PesDataField::parse(&payload)
                    .unwrap_or_else(|e| panic!("{at}: parse failed: {e:?}"));
                let bytes = field
                    .try_to_bytes()
                    .unwrap_or_else(|e| panic!("{at}: serialize failed: {e:?}"));
                assert_eq!(bytes, payload, "{at}: round-trip differs");
                assert_eq!(
                    reserved_runs(&field),
                    0,
                    "{at}: T26 violated by the encoder"
                );
                fields += 1;
            }
        }
        let &(_, expected, carry_pid) = SUBTITLE_FIELD_COUNTS
            .iter()
            .find(|(p, _, _)| *p == path)
            .expect("every capture has a pinned count");
        assert_eq!(
            fields, expected,
            "{path}: subtitle PES data fields (carried on pid {carry_pid:#06X})"
        );
    }
}

/// Count segment types, object coding methods, sub-block data types and region
/// depths over every loaded capture. Printed with `--nocapture`; PCS, RCS,
/// CDS, ODS and EDS must each appear at least once over the captures actually
/// loaded (m6 alone has no ODS; the private captures that are skipped without
/// a private checkout supply it).
#[test]
fn segment_census() {
    use dvb_subtitle::ObjectDataPayload;

    let mut segment_types: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut coding_methods: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut data_types: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut region_depths: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut loaded = 0usize;

    for &(path, pids) in CAPTURES {
        if capture_bytes(path).is_none() {
            continue;
        }
        loaded += 1;
        for &pid in pids {
            for (_, payload) in subtitle_pes_of(path, pid) {
                let field = PesDataField::parse(&payload).expect("PES_data_field parses");
                for seg in &field.segments {
                    *segment_types.entry(seg.name()).or_default() += 1;
                    match seg {
                        AnySegment::ObjectData(ods) => {
                            *coding_methods
                                .entry(ods.object_coding_method.name())
                                .or_default() += 1;
                            if let ObjectDataPayload::InterlacedPixels(ip) = &ods.payload {
                                for sub in
                                    ip.top_sub_blocks.iter().chain(ip.bottom_sub_blocks.iter())
                                {
                                    *data_types.entry(sub.data_type().name()).or_default() += 1;
                                }
                            }
                        }
                        AnySegment::RegionComposition(rcs) => {
                            *region_depths.entry(rcs.region_depth.name()).or_default() += 1;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    eprintln!("segment types: {segment_types:?}");
    eprintln!("object coding methods: {coding_methods:?}");
    eprintln!("sub-block data types: {data_types:?}");
    eprintln!("region depths: {region_depths:?}");
    if loaded < 2 {
        return;
    }
    for required in [
        "PAGE_COMPOSITION",
        "REGION_COMPOSITION",
        "CLUT_DEFINITION",
        "OBJECT_DATA",
        "END_OF_DISPLAY_SET",
    ] {
        assert!(
            segment_types.get(required).copied().unwrap_or(0) >= 1,
            "expected at least one {required} segment, got {segment_types:?}"
        );
    }
}

#[test]
fn parses_real_subtitle_pes_from_m6() {
    let pes = subtitle_pes(&m6_bytes(), SUBTITLE_PID);
    assert!(!pes.is_empty(), "no intact subtitle PES in m6");

    let mut fields = 0;
    let mut total_segments = 0;
    let mut known_segments = 0;
    let mut malformed_segments = 0;

    for raw in &pes {
        // Only private_stream_1 PES carrying data_identifier 0x20 are DVB
        // subtitle; skip the padding_stream PES multiplexed on the same PID.
        let Some(payload) = subtitle_payload(raw) else {
            continue;
        };
        if payload.first() != Some(&DATA_IDENTIFIER_DVB_SUBTITLE) {
            continue;
        }
        // The PES payload IS the subtitling PES_data_field.
        let field = PesDataField::parse(payload).expect("PES_data_field parses");
        fields += 1;
        total_segments += field.segments.len();
        for seg in &field.segments {
            if !matches!(seg, AnySegment::Unknown { .. }) {
                known_segments += 1;
            }
            if matches!(seg, AnySegment::Malformed { .. }) {
                malformed_segments += 1;
            }
        }
        // Byte-exact round-trip on real captured bytes — this is the gate that
        // bites: serialize must reconstruct the field from the parsed segments.
        assert_eq!(
            field.try_to_bytes().unwrap(),
            payload,
            "subtitle PES_data_field must round-trip byte-identically"
        );
    }

    // m6 is a lossy capture (CC gaps on every PID); the helper keeps only its
    // one intact subtitle PES: a DDS, a PCS and an EDS.
    assert_eq!(fields, 1, "m6 has one intact subtitle PES_data_field");
    assert!(
        total_segments >= 1,
        "expected at least one subtitling segment"
    );
    assert_eq!(known_segments, total_segments, "every segment is typed");
    // DS-W1 (#1108): a typed parse failure on a recognised segment_type used to
    // fall back to the same `Unknown` raw passthrough as a genuinely
    // unimplemented segment_type, so this fixture's round-trip gate could not
    // fail even if every typed parser here was broken. `Malformed` is now
    // distinct, so a real regression in a typed parser shows up here.
    assert_eq!(
        malformed_segments, 0,
        "a recognised segment_type failed its typed parse on real capture bytes"
    );
    eprintln!(
        "fixture_subtitle: {fields} PES data fields, {total_segments} segments ({known_segments} typed)"
    );
}

/// A real segment of `segment_type` from the captures: the first one found in
/// m6, else in any capture that is loaded. Raw segment bytes.
pub(crate) fn fixture_segment(segment_type: u8) -> Option<Vec<u8>> {
    for (path, pids) in CAPTURES.iter().copied().chain([TNT_5W]) {
        if capture_bytes(path).is_none() {
            continue;
        }
        for &pid in pids {
            for (_, payload) in subtitle_pes_of(path, pid) {
                let mut pos = 2;
                while pos + 6 <= payload.len() && payload[pos] == 0x0F {
                    let len = u16::from_be_bytes([payload[pos + 4], payload[pos + 5]]) as usize;
                    let end = pos + 6 + len;
                    if end > payload.len() {
                        break;
                    }
                    if payload[pos + 1] == segment_type {
                        return Some(payload[pos..end].to_vec());
                    }
                    pos = end;
                }
            }
        }
    }
    None
}

#[test]
fn m6_objects_with_bottom_length_zero_are_pinned() {
    use dvb_subtitle::{ObjectDataPayload, PesDataField};
    let mut zero = 0usize;
    let mut nonzero = 0usize;
    let mut total = 0usize;
    for &(path, _) in &[(M6, &[SUBTITLE_PID][..]), (TNT_5W.0, TNT_5W.1)] {
        if capture_bytes(path).is_none() {
            continue;
        }
        for &pid in CAPTURES
            .iter()
            .chain([TNT_5W].iter())
            .find(|(p, _)| *p == path)
            .map(|(_, pids)| *pids)
            .unwrap_or(&[])
        {
            let _ = pid;
        }
    }
    for &(path, pids) in CAPTURES {
        if capture_bytes(path).is_none() {
            continue;
        }
        for &pid in pids {
            for (_, payload) in subtitle_pes_of(path, pid) {
                let Ok(field) = PesDataField::parse(&payload) else {
                    continue;
                };
                for seg in field.segments {
                    let AnySegment::ObjectData(ods) = seg else {
                        continue;
                    };
                    let ObjectDataPayload::InterlacedPixels(ip) = &ods.payload else {
                        continue;
                    };
                    total += 1;
                    if ip.bottom_repeats_top() {
                        zero += 1;
                    } else {
                        nonzero += 1;
                    }
                }
            }
        }
    }
    eprintln!("fixtures: {total} objects, {zero} with bottom length 0, {nonzero} nonzero");
    let loaded_private = CAPTURES
        .iter()
        .filter(|(path, _)| capture_bytes(path).is_some())
        .count()
        > 1;
    if loaded_private {
        assert_eq!(
            total, 13,
            "interlaced-pixels objects across the loaded fixtures"
        );
        assert_eq!(zero, 0, "objects whose bottom_field_data_block_length is 0");
        assert_eq!(nonzero, 13, "objects with a non-zero bottom length");
    }
}
