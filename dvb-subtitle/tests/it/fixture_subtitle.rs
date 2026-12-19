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

/// The largest PES unit a capture may assemble: far above any subtitle PES
/// the DVB limit of 64 kbytes (ISO/IEC 13818-1 `PES_packet_length` is 16 bits)
/// can describe, and the caller's bound for `PesAssembler`.
const PES_UNIT_CAP: usize = 6 + u16::MAX as usize;
/// The DVB subtitle `data_identifier` (EN 300 743 §6.2, Table 3).
const DATA_IDENTIFIER_DVB_SUBTITLE: u8 = 0x20;

/// What the PES reassembly of one capture PID dropped, for the printed count.
#[derive(Default)]
pub(crate) struct Dropped {
    /// PES units dropped: a continuity gap caught the unit in progress.
    pub cc_gap: usize,
    /// PES units dropped: the capture ended short of the stated length.
    pub short: usize,
    /// Bytes skipped after a completed bounded PES.
    pub trailing: usize,
}

/// Reassemble the complete PES units on `pid` from a TS capture through the
/// workspace's one PES reassembler, `mpeg_pes::PesAssembler`, fed each TS
/// packet's payload, `payload_unit_start_indicator`, continuity counter and
/// adaptation-field `discontinuity_indicator`: a unit with a continuity gap is
/// discarded (never spliced), a bounded unit is handed out at its stated
/// length and the unbounded one at the next start or at end of stream.
pub(crate) fn subtitle_pes_counted(ts: &[u8], pid: u16) -> (Vec<Vec<u8>>, Dropped) {
    use mpeg_ts::unit::Continuity;
    use mpeg_ts::{TS_PACKET_SIZE, TsPacket};

    let mut out = Vec::new();
    let mut dropped = Dropped::default();
    let mut assembler = mpeg_pes::PesAssembler::new(PES_UNIT_CAP);
    let take_damage = |assembler: &mut mpeg_pes::PesAssembler, dropped: &mut Dropped| {
        for damage in assembler.take_damage() {
            match damage.what() {
                "PES packet: continuity gap" => dropped.cc_gap += 1,
                "PES packet: short unit" => dropped.short += 1,
                "PES packet: trailing bytes" => dropped.trailing += 1,
                _ => {}
            }
        }
    };
    for chunk in ts.chunks_exact(TS_PACKET_SIZE) {
        let Ok(packet) = TsPacket::parse(chunk) else {
            continue;
        };
        if packet.header.pid.value() != pid {
            continue;
        }
        let Some(payload) = packet.payload else {
            continue;
        };
        let discontinuity = packet
            .adaptation_field()
            .and_then(Result::ok)
            .is_some_and(|af| af.discontinuity_indicator);
        let continuity = Some(Continuity::new(
            packet.header.continuity_counter,
            discontinuity,
        ));
        assembler.feed(packet.header.pusi, payload, continuity);
        while let Some(unit) = assembler.pop() {
            out.push(unit);
        }
        take_damage(&mut assembler, &mut dropped);
    }
    if let Some(unit) = assembler.flush() {
        out.push(unit);
    }
    take_damage(&mut assembler, &mut dropped);
    (out, dropped)
}

/// Every DVB subtitle PES data field on `pid`, with the PES PTS if it
/// announces one: the `private_stream_1` PES whose payload opens with
/// `data_identifier` 0x20 (Table 3); the `padding_stream` PES the same PID
/// multiplexes are not subtitle data.
pub(crate) fn subtitle_pes_of(path: &str, pid: u16) -> Vec<(Option<u64>, Vec<u8>)> {
    let Some(ts) = capture_bytes(path) else {
        return Vec::new();
    };
    let (pes, dropped) = subtitle_pes_counted(&ts, pid);
    if dropped.cc_gap + dropped.short + dropped.trailing != 0 {
        eprintln!(
            "fixture_subtitle: {path} pid {pid:#06X}: dropped {} PES ({} continuity gap, {} short), {} trailing bytes after a PES",
            dropped.cc_gap + dropped.short,
            dropped.cc_gap,
            dropped.short,
            dropped.trailing
        );
    }
    let mut out = Vec::new();
    for raw in pes {
        let (packet, _) = match PesPacket::parse_unit(&raw) {
            Ok(parsed) => parsed,
            Err(_) => continue,
        };
        if packet.stream_id == StreamId::PADDING_STREAM
            || packet.payload.first() != Some(&DATA_IDENTIFIER_DVB_SUBTITLE)
        {
            continue;
        }
        let pts = packet.header.and_then(|h| h.pts).map(Pts::ticks);
        out.push((pts, packet.payload.to_vec()));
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
    // `PesAssembler` over m6's subtitle PID yields six complete PES units
    // (the capture joins mid-stream and has continuity gaps): one
    // `private_stream_1` subtitle PES and five `padding_stream` ones.
    let bytes = m6_bytes();
    let (pes, dropped) = subtitle_pes_counted(&bytes, SUBTITLE_PID);
    assert_eq!(
        pes.len(),
        6,
        "m6 subtitle PID: complete PES units from PesAssembler"
    );
    let subtitle = pes
        .iter()
        .filter(|raw| {
            PesPacket::parse_unit(raw).is_ok_and(|(p, _)| {
                p.stream_id == StreamId::PRIVATE_STREAM_1
                    && p.payload.first() == Some(&DATA_IDENTIFIER_DVB_SUBTITLE)
            })
        })
        .count();
    assert_eq!(
        subtitle, 1,
        "m6 subtitle PID: the one DVB subtitle PES in the capture"
    );
    let _ = dropped;

    let mut fields = 0;
    let mut total_segments = 0;
    let mut known_segments = 0;
    let mut malformed_segments = 0;

    for raw in &pes {
        // Only private_stream_1 PES carrying data_identifier 0x20 are DVB
        // subtitle; skip the padding_stream PES multiplexed on the same PID.
        let Ok((packet, _)) = PesPacket::parse_unit(raw) else {
            continue;
        };
        if packet.stream_id != StreamId::PRIVATE_STREAM_1
            || packet.payload.first() != Some(&DATA_IDENTIFIER_DVB_SUBTITLE)
        {
            continue;
        }
        let payload = packet.payload;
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
