//! Validate `dvb-subtitle` against real broadcast captures.
//!
//! Extracts the DVB subtitle PES (data_identifier 0x20) from the committed
//! `dvb-si` capture fixtures, reassembles each PES with `mpeg-pes`, and parses
//! the PES data field into typed segments — then proves the serializer is
//! byte-exact on real-world bytes (the round-trip invariant, on data we did
//! not author).

use std::fs;

use broadcast_core::{Parse, Serialize};
use dvb_subtitle::{AnySegment, PesDataField};
use mpeg_pes::{PesAssembler, StreamId};

pub(crate) fn m6_bytes() -> Vec<u8> {
    let path = test_fixtures::path("ts/m6-single.ts");
    fs::read(path).expect("fixture m6-single.ts must be present")
}

const PKT: usize = 188;
pub(crate) const SUBTITLE_PID: u16 = 0x008C; // component in m6-single.ts carrying DVB subtitle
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
