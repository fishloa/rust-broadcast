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
use mpeg_pes::{PesAssembler, PesPacket, Pts, StreamId};

pub(crate) fn m6_bytes() -> Vec<u8> {
    let path = test_fixtures::path(M6);
    fs::read(path).expect("fixture m6-single.ts must be present")
}

fn capture_bytes(path: &str) -> Option<Vec<u8>> {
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

/// (pid, payload_unit_start, payload) for a TS packet carrying payload.
fn ts_payload(p: &[u8]) -> Option<(u16, bool, &[u8])> {
    if p.len() != PKT || p[0] != 0x47 {
        return None;
    }
    let pid = (u16::from(p[1] & 0x1F) << 8) | u16::from(p[2]);
    let pusi = p[1] & 0x40 != 0;
    let start = match (p[3] >> 4) & 0x03 {
        1 => 4,
        3 => 5 + usize::from(p[4]),
        _ => return None,
    };
    (start < PKT).then(|| (pid, pusi, &p[start..]))
}

/// Reassemble the subtitle PES packets on `pid` from a TS capture.
pub(crate) fn subtitle_pes(ts: &[u8], pid: u16) -> Vec<Vec<u8>> {
    let mut asm = PesAssembler::new(1 << 24);
    let mut out = Vec::new();
    for pkt in ts.chunks(PKT) {
        if let Some((p, pusi, payload)) = ts_payload(pkt)
            && p == pid
            && let Some(v) = asm.feed(pusi, payload)
        {
            out.push(v);
        }
    }
    if let Some(v) = asm.flush() {
        out.push(v);
    }
    out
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
    let mut out = Vec::new();
    for raw in subtitle_pes(&ts, pid) {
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

/// Subtitle `PES_data_field`s in each capture, and the PID that carries them:
/// `(path, subtitle data fields, pid)`. Every one must parse and round-trip;
/// losing any is a failure.
const SUBTITLE_FIELD_COUNTS: &[(&str, usize, u16)] = &[
    (M6, 3, SUBTITLE_PID),
    (FRANCE_TNT, 21, 0x0096),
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
    assert!(!pes.is_empty(), "no subtitle PES reassembled");

    let mut fields = 0;
    let mut total_segments = 0;
    let mut known_segments = 0;
    let mut clut_segments = 0;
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
            if matches!(seg, AnySegment::ClutDefinition(_)) {
                clut_segments += 1;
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

    assert!(fields >= 1, "expected at least one PES_data_field");
    assert!(
        total_segments >= 1,
        "expected at least one subtitling segment, got {total_segments}"
    );
    assert!(
        known_segments >= 1,
        "expected at least one recognised segment type, got {known_segments}"
    );
    // A complete CLUT_definition_segment is present in this capture; it must be
    // decoded as a typed segment, not silently degraded to Unknown.
    assert!(
        clut_segments >= 1,
        "expected a typed CLUT_definition segment, got {clut_segments} (degraded to Unknown?)"
    );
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
        "fixture_subtitle: {fields} PES data fields, {total_segments} segments ({known_segments} typed, {clut_segments} CLUT)"
    );
}

/// A real segment of `segment_type` from the captures: the first one found in
/// m6, else in any capture that is loaded. Raw segment bytes.
pub(crate) fn fixture_segment(segment_type: u8) -> Option<Vec<u8>> {
    for &(path, pids) in CAPTURES {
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
