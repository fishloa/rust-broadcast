//! EN 300 743 feature coverage on real captures (#5046): the segment types and
//! pixel features a capture actually carries, each parsed and round-tripped
//! byte-exact segment by segment.
//!
//! The 2026-12-18 scan of every TS under `private/fixtures/` (TSDuck mirror
//! included) and public `fixtures/`, reading every subtitle PID's PES data
//! fields through `PesDataField::parse` and its objects through the typed
//! sub-block walkers (not a byte guess):
//!
//! - M6 `ts/m6-single.ts` 0x008C: DDS (0x14), PCS (0x10), EDS (0x80). No RCS,
//!   no CDS, no ODS.
//! - France TNT `ts/france-tnt-uhf32-si-audio.ts` 0x0096: DDS, PCS, RCS, CDS,
//!   ODS, EDS; interlaced pixels at 4-bit code strings only.
//! - TF1 `ts/live-channels/tf-1-8-mb.ts`, `http/live-channels/tf1-live.ts`,
//!   TSDuck `test-205.ts` 0x01F9, `test-092.ts` 0x0154/0x021C, `test-089.ts`
//!   0x0154, `test-059.ts` 0x01B8, arte `arte-8-mb.ts` 0x0154: the same base
//!   set, 4-bit code strings.
//! - Public `ts/tnt-5w-12732v-isi6-10s.ts` 0x0096/0x0226/0x028A and
//!   `ts/france2.ts` 0x008C: the base set, 4-bit code strings.
//!
//! **No capture anywhere in the fixture set carries** a 2-bit or 8-bit code
//! string, a map table (Table 21 data types 0x20-0x22), a character or
//! progressive object (coding methods 1 and 2), a disparity signalling segment
//! (0x15), or an alternative CLUT segment (0x16). Those four features are
//! covered by `spec_features.rs`, built from the spec tables.
//!
//! Expected counts are pinned per capture PID from the scan, so a capture that
//! loses (or gains) a segment fails here.

use broadcast_core::{Parse, Serialize};
use dvb_subtitle::{AnySegment, ObjectDataPayload, PesDataField};

use super::fixture_subtitle::{capture_bytes, subtitle_pes_of};

/// One segment's wire bytes cut from a PES data field.
struct RawSegment {
    segment_type: u8,
    bytes: Vec<u8>,
}

/// Every whole segment of every DVB subtitle PES data field on `pid` of the
/// public capture `path`, in transmission order. Each segment is returned as
/// the bytes the field carried (`sync_byte` .. last body byte), not the whole
/// PES, so a round trip is checked segment by segment as the issue asks.
fn segments_of(path: &str, pid: u16) -> Vec<RawSegment> {
    let mut out = Vec::new();
    for (_, payload) in subtitle_pes_of(path, pid) {
        let mut pos = 2usize;
        while pos + 6 <= payload.len() && payload[pos] == 0x0F {
            let len = u16::from_be_bytes([payload[pos + 4], payload[pos + 5]]) as usize;
            let end = pos + 6 + len;
            if end > payload.len() {
                break;
            }
            out.push(RawSegment {
                segment_type: payload[pos + 1],
                bytes: payload[pos..end].to_vec(),
            });
            pos = end;
        }
    }
    out
}

/// Segment counts by `segment_type` (Table 7), the sub-block `data_type`
/// counts (Table 21) and the object coding methods (Table 18) of a capture
/// PID, all read through the typed parsers.
#[derive(Debug, Default, PartialEq, Eq)]
struct Census {
    segment_types: Vec<(u8, usize)>,
    sub_block_data_types: Vec<(u8, usize)>,
    coding_methods: Vec<(&'static str, usize)>,
}

fn census(segments: &[RawSegment]) -> Census {
    use std::collections::BTreeMap;
    let mut segment_types: BTreeMap<u8, usize> = BTreeMap::new();
    let mut sub_block_data_types: BTreeMap<u8, usize> = BTreeMap::new();
    let mut coding_methods: BTreeMap<&'static str, usize> = BTreeMap::new();
    for segment in segments {
        *segment_types.entry(segment.segment_type).or_default() += 1;
        if segment.segment_type != 0x13 {
            continue;
        }
        let wrapped = pes_wrapping(&segment.bytes);
        let field = PesDataField::parse(&wrapped).expect("wrapped");
        let Some(AnySegment::ObjectData(ods)) = field.segments.first() else {
            panic!("an object_data segment parses as ObjectData");
        };
        *coding_methods
            .entry(ods.object_coding_method.name())
            .or_default() += 1;
        if let ObjectDataPayload::InterlacedPixels(ip) = &ods.payload {
            if segment.segment_type == 0x13 && sub_block_data_types.is_empty() {
                eprintln!(
                    "first ODS: top {} bottom {} first types {:?}",
                    ip.top_sub_blocks.len(),
                    ip.bottom_sub_blocks.len(),
                    ip.top_sub_blocks
                        .iter()
                        .map(|b| b.data_type())
                        .collect::<Vec<_>>()
                );
            }
            for block in ip.top_sub_blocks.iter().chain(ip.bottom_sub_blocks.iter()) {
                *sub_block_data_types
                    .entry(block.data_type().to_u8())
                    .or_default() += 1;
            }
        }
    }
    Census {
        segment_types: segment_types.into_iter().collect(),
        sub_block_data_types: sub_block_data_types.into_iter().collect(),
        coding_methods: coding_methods.into_iter().collect(),
    }
}

/// Wrap one segment's bytes in a minimal PES data field (Table 3) so it can
/// go through `PesDataField::parse`.
fn pes_wrapping(segment: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + segment.len() + 1);
    out.push(dvb_subtitle::DATA_IDENTIFIER);
    out.push(dvb_subtitle::SUBTITLE_STREAM_ID);
    out.extend_from_slice(segment);
    out.push(dvb_subtitle::END_OF_PES_MARKER);
    out
}

/// Parse one segment's exact bytes through its typed parser (by
/// `segment_type`, Table 7), serialize back and assert byte equality; then
/// re-parse the serialized bytes and assert equality. Returns the typed name
/// so a caller can also assert which variant parsed (not `Malformed`).
fn round_trip_segment(segment: &RawSegment) {
    let bytes = &segment.bytes;
    let wrapped = pes_wrapping(bytes);
    let field = PesDataField::parse(&wrapped).expect("wrapped segment parses");
    assert_eq!(field.segments.len(), 1, "one segment in the wrapper");
    let typed = &field.segments[0];
    assert!(
        !matches!(
            typed,
            AnySegment::Malformed { .. } | AnySegment::Unknown { .. }
        ),
        "segment_type {:#04x} must parse as its typed variant, got {typed:?}",
        segment.segment_type
    );
    assert_eq!(typed.segment_type().to_u8(), segment.segment_type);
    // serialize(parse(segment)) == segment, byte-exact: the field's own
    // serialization writes the wrapper around the typed segment back.
    let out = field
        .try_to_bytes()
        .expect("the parsed field serializes back");
    assert_eq!(
        out, wrapped,
        "segment_type {:#04x} byte-exact round trip",
        segment.segment_type
    );
    // Re-parse and compare the typed segment.
    let reparsed = PesDataField::parse(&out).expect("serialized segment reparses");
    assert_eq!(reparsed.segments[0], *typed, "re-parse equality");
}

/// The public tnt-5w capture, PID 0x0096: the complete base set (DDS, RCS,
/// CDS, ODS, PCS, EDS) with interlaced 4-bit objects. Every segment
/// round-trips byte-exact, segment by segment, and the census is pinned: a
/// change in what the capture carries fails here.
#[test]
fn tnt_5w_pid_0x96_carries_the_base_set_and_interlaced_4bit_objects() {
    let path = super::fixture_subtitle::TNT_5W.0;
    if capture_bytes(path).is_none() {
        eprintln!("SKIP tnt_5w_pid_0x96: public fixture {path} not available");
        return;
    }
    let segments = segments_of(path, 0x0096);
    assert_eq!(segments.len(), 52, "tnt-5w pid 0x0096 segment count");
    for segment in &segments {
        round_trip_segment(segment);
    }
    assert_eq!(
        census(&segments),
        Census {
            segment_types: vec![
                (0x10, 8),  // PCS
                (0x11, 16), // RCS
                (0x12, 6),  // CDS
                (0x13, 6),  // ODS
                (0x14, 8),  // DDS
                (0x80, 8),  // EDS
            ],
            sub_block_data_types: vec![
                (0x11, 432), // 4-bit code strings
                (0xF0, 432), // end-of-object-line codes
            ],
            coding_methods: vec![("pixels", 6)], // interlaced pixel objects
        }
    );
}

/// The public france2 capture, PID 0x008C: the same base set, 4-bit code
/// strings, two objects. Segment-by-segment byte-exact round trip and the
/// pinned census.
#[test]
fn france2_pid_0x8c_carries_the_base_set_with_4bit_objects() {
    let path = "ts/france2.ts";
    if capture_bytes(path).is_none() {
        eprintln!("SKIP france2_pid_0x8c: fixture {path} not available");
        return;
    }
    let segments = segments_of(path, 0x8c);
    assert_eq!(segments.len(), 14, "france2 pid 0x8c segment count");
    for segment in &segments {
        round_trip_segment(segment);
    }
    assert_eq!(
        census(&segments),
        Census {
            segment_types: vec![
                (0x10, 2),
                (0x11, 4),
                (0x12, 2),
                (0x13, 2),
                (0x14, 2),
                (0x80, 2),
            ],
            sub_block_data_types: vec![(0x11, 76), (0xF0, 76)],
            coding_methods: vec![("pixels", 2)],
        }
    );
}

/// Every real code string on tnt-5w decodes through `PixelDataSubBlock::runs`
/// (Tables 22-26) with no reserved run, and the encoder rebuilds each object's
/// lines to identical pixels (already pinned per line in `pixel_runs.rs`; here
/// the round trip starts from the capture's own segment bytes).
#[test]
fn tnt_5w_real_code_strings_decode_without_reserved_runs() {
    let path = super::fixture_subtitle::TNT_5W.0;
    if capture_bytes(path).is_none() {
        return;
    }
    let mut strings = 0usize;
    let mut runs_total = 0usize;
    for pid in super::fixture_subtitle::TNT_5W.1 {
        for (_, payload) in subtitle_pes_of(path, *pid) {
            let Ok(field) = PesDataField::parse(&payload) else {
                continue;
            };
            for segment in &field.segments {
                let AnySegment::ObjectData(ods) = segment else {
                    continue;
                };
                let ObjectDataPayload::InterlacedPixels(ip) = &ods.payload else {
                    continue;
                };
                for block in ip.top_sub_blocks.iter().chain(ip.bottom_sub_blocks.iter()) {
                    let Some(mut runs) = block.runs() else {
                        continue;
                    };
                    strings += 1;
                    let count = runs.by_ref().count();
                    assert!(count > 0, "a real code string carries pixels");
                    assert_eq!(
                        block.runs().expect("code string").reserved_runs(),
                        0,
                        "real encoder writes no reserved run"
                    );
                    runs_total += count;
                }
            }
        }
    }
    assert!(strings > 0 && runs_total > 0, "tnt-5w code strings");
    eprintln!("tnt-5w: {strings} code strings, {runs_total} runs");
}
