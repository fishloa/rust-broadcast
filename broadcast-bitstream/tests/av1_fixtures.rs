//! Real-libaom-vector tests for the AV1 OBU and header facts.
//!
//! Fixtures: `private/fixtures/video/av1/` (libaom decoder test vectors and two
//! Annex B re-wrappings derived from them; see `PROVENANCE.md`). Every test
//! loads them through `test_fixtures`, so a missing private checkout skips
//! loudly and a missing entry in a present checkout is a hard failure.

use broadcast_bitstream::av1::{
    Av1Limits, DecoderState, FrameHeader, FrameTracker, ObuHeader, ObuType, SequenceHeader,
    TileGroupLayout, classify_temporal_units, read_leb128, tile_data_ranges, walk_annex_b,
    walk_low_overhead, write_leb128,
};

fn limits() -> Av1Limits {
    Av1Limits::for_profile(broadcast_core::Profile::Headend)
}

fn fixture(rel: &str) -> Vec<u8> {
    let path = test_fixtures::private(rel)
        .unwrap_or_else(|| panic!("private/av1 fixture {rel} must be checked out"));
    std::fs::read(&path).unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

fn ivf_frames(bytes: &[u8]) -> Vec<&[u8]> {
    assert_eq!(&bytes[..4], b"DKIF", "IVF signature");
    let header_len = u16::from_le_bytes([bytes[8], bytes[9]]) as usize;
    let mut at = 32usize;
    let mut frames = Vec::new();
    while at + 12 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        assert!(at + 12 + len <= bytes.len(), "truncated IVF frame");
        frames.push(&bytes[at + 12..at + 12 + len]);
        at += 12 + len;
    }
    assert!(header_len >= 32);
    frames
}

fn ivf_payload(bytes: &[u8]) -> Vec<u8> {
    ivf_frames(bytes).concat()
}

fn sequence(obus: &[broadcast_bitstream::av1::Obu<'_>]) -> SequenceHeader {
    let obu = obus
        .iter()
        .find(|obu| obu.header().obu_type() == ObuType::SequenceHeader)
        .expect("a sequence header OBU");
    SequenceHeader::parse(obu.payload(), &limits()).expect("sequence header")
}

#[test]
fn annex_b_walk_does_not_panic_on_out_of_unit_size_byte() {
    let mut findings = Default::default();
    let obus = broadcast_bitstream::av1::walk_annex_b(
        &[0x03, 0x02, 0x01, 0x12, 0x00],
        &limits(),
        &mut findings,
    );
    assert!(obus.is_empty() || obus.iter().all(|obu| obu.payload().len() <= 5));
}

#[test]
fn metadata_type_wire_table_is_from_spec_6_7_1() {
    use broadcast_bitstream::av1::MetadataType;
    assert_eq!(MetadataType::from_wire(0), MetadataType::Reserved(0));
    assert_eq!(MetadataType::from_wire(1), MetadataType::HdrCll);
    assert_eq!(MetadataType::from_wire(2), MetadataType::HdrMdcv);
    assert_eq!(MetadataType::from_wire(3), MetadataType::Scalability);
    assert_eq!(MetadataType::from_wire(4), MetadataType::ItutT35);
    assert_eq!(MetadataType::from_wire(5), MetadataType::Timecode);
    assert_eq!(MetadataType::from_wire(6), MetadataType::UserPrivate(6));
    assert_eq!(MetadataType::from_wire(31), MetadataType::UserPrivate(31));
    assert_eq!(MetadataType::from_wire(32), MetadataType::Reserved(32));
}

#[test]
fn ivf_walk_and_sequence_header_facts() {
    let vectors = [
        ("video/av1/av1-1-b8-01-size-16x16.ivf", 16, 16, 8, false),
        ("video/av1/av1-1-b8-01-size-66x66.ivf", 66, 66, 8, false),
        (
            "video/av1/av1-1-b10-00-quantizer-00.ivf",
            640,
            360,
            10,
            false,
        ),
        ("video/av1/av1-1-b8-24-monochrome.ivf", 320, 180, 8, true),
    ];
    for (name, width, height, depth, monochrome) in vectors {
        let bytes = fixture(name);
        let stream = ivf_payload(&bytes);
        let obus = walk_low_overhead(&stream, &limits(), &mut Default::default());
        assert!(!obus.is_empty(), "{name}: no OBUs");
        let seq = sequence(&obus);
        for (index, obu) in obus
            .iter()
            .filter(|obu| obu.header().obu_type() == ObuType::SequenceHeader)
            .enumerate()
        {
            let parsed = SequenceHeader::parse(obu.payload(), &limits()).expect("seq in debug");
            println!(
                "{name} seq#{index}: {}x{} depth={} mono={}",
                parsed.max_frame_width(),
                parsed.max_frame_height(),
                parsed.color_config().bit_depth(),
                parsed.color_config().mono_chrome()
            );
        }
        assert_eq!(
            (seq.max_frame_width(), seq.max_frame_height()),
            (width, height),
            "{name}"
        );
        assert_eq!(seq.color_config().bit_depth(), depth, "{name}");
        assert_eq!(seq.color_config().mono_chrome(), monochrome, "{name}");
        for obu in &obus {
            let header_start = obu.offset();
            let mut encoded = vec![0u8; obu.header().serialized_len()];
            obu.header()
                .serialize_into(&mut encoded)
                .expect("header serialization");
            assert_eq!(
                encoded.as_slice(),
                &stream[header_start..header_start + encoded.len()]
            );
        }
    }
}

#[test]
fn svc_extension_ids_and_annex_b_equality() {
    for name in [
        "video/av1/av1-1-b8-22-svc-L1T2",
        "video/av1/av1-1-b8-23-film_grain-50",
    ] {
        let ivf = fixture(&format!("{name}.ivf"));
        let annexb = fixture(&format!("{name}.annexb"));
        let ivf_payload = ivf_payload(&ivf);
        let from_ivf = walk_low_overhead(&ivf_payload, &limits(), &mut Default::default());
        let from_annexb = walk_annex_b(&annexb, &limits(), &mut Default::default());
        assert_eq!(from_ivf.len(), from_annexb.len(), "{name}: OBU count");
        for (index, (left, right)) in from_ivf.iter().zip(&from_annexb).enumerate() {
            assert_eq!(
                left.header().obu_type(),
                right.header().obu_type(),
                "{name} OBU {index}"
            );
            assert_eq!(
                left.payload(),
                right.payload(),
                "{name} OBU {index} payload"
            );
        }
        if name.ends_with("svc-L1T2") {
            let with_extension: Vec<_> = from_ivf
                .iter()
                .filter_map(|obu| obu.header().extension())
                .collect();
            assert!(
                with_extension
                    .iter()
                    .any(|extension| extension.temporal_id() == 1),
                "temporal_id 1"
            );
            assert!(
                with_extension
                    .iter()
                    .all(|extension| extension.spatial_id() == 0),
                "one spatial layer"
            );
        }
    }
    let ivf = fixture("video/av1/av1-1-b8-22-svc-L2T2.ivf");
    let payload = ivf_payload(&ivf);
    let obus = walk_low_overhead(&payload, &limits(), &mut Default::default());
    let extensions: Vec<_> = obus
        .iter()
        .filter_map(|obu| obu.header().extension())
        .collect();
    assert!(
        extensions
            .iter()
            .any(|extension| extension.spatial_id() == 1),
        "spatial_id 1"
    );
}

#[test]
fn every_ivf_frame_walks_and_headers_reparse() {
    for name in [
        "video/av1/av1-1-b8-16-intra_only-intrabc-extreme-dv.ivf",
        "video/av1/av1-1-b8-22-svc-L1T2.ivf",
        "video/av1/av1-1-b8-22-svc-L2T2.ivf",
        "video/av1/av1-1-b8-23-film_grain-50.ivf",
    ] {
        let bytes = fixture(name);
        for frame in ivf_frames(&bytes) {
            let mut findings = Default::default();
            let obus = walk_low_overhead(frame, &limits(), &mut findings);
            assert!(findings.is_empty(), "{name}: findings in a frame");
            assert!(!obus.is_empty(), "{name}: empty frame");
            for obu in &obus {
                let header_start = obu.offset();
                let serialized = ObuHeader::parse(&frame[header_start..]).expect("header reparses");
                assert_eq!(serialized, obu.header());
            }
        }
    }
}

#[test]
fn frame_headers_thread_state_and_lay_out_tiles() {
    let bytes = fixture("video/av1/av1-1-b8-22-svc-L1T2.ivf");
    let stream = ivf_payload(&bytes);
    let obus = walk_low_overhead(&stream, &limits(), &mut Default::default());
    let seq = sequence(&obus);
    let mut state = DecoderState::new();
    let mut current = None;
    let mut tile_groups = 0;
    for obu in &obus {
        match obu.header().obu_type() {
            ObuType::FrameHeader | ObuType::Frame => {
                let header =
                    FrameHeader::parse(obu, &seq, &limits(), &mut state).expect("frame header");
                assert!(
                    header.header_bits().is_some(),
                    "state suffices for every frame"
                );
                let refresh = header.refresh_frame_flags().expect("refresh flags");
                for slot in 0..8 {
                    if refresh >> slot & 1 == 1 {
                        let saved = state.slot(slot).expect("refreshed slot");
                        assert_eq!(Some(saved.frame_type()), header.frame_type());
                        assert_eq!(Some(saved.order_hint()), header.order_hint());
                        assert_eq!(saved.size(), header.frame_size());
                    }
                }
                current = Some(header);
            }
            ObuType::TileGroup => {
                let header = current.as_ref().expect("frame header first");
                let tile_info = header.tile_info().expect("tile info");
                assert_eq!(
                    tile_info.num_tiles(),
                    3,
                    "the svc vector has three tile columns"
                );
                let layout =
                    TileGroupLayout::parse(obu.payload(), &tile_info, &limits()).expect("layout");
                let mut at = layout.header_end();
                for tile in layout.tiles() {
                    if let Some(field) = tile.size_field_offset() {
                        assert_eq!(field, at);
                        at += tile_info.tile_size_bytes().unwrap() as usize;
                    }
                    assert_eq!(tile.offset(), at);
                    at += tile.len();
                }
                assert_eq!(at, obu.payload().len(), "tiles fill the payload");
                assert_eq!(layout.clear_prefix(), layout.tiles()[0].offset());
                tile_groups += 1;
            }
            _ => {}
        }
    }
    assert_eq!(tile_groups, 24);
}

/// §4.1 of the AV1 ISOBMFF binding: tile data is the only protectable part of
/// a sample. The libaom svc vector carries three tile columns across several
/// frames, so its `TileSpan` ranges exercise multiple tile groups and frames.
#[test]
fn tile_data_ranges_match_the_tile_spans_and_cover_each_sample() {
    let bytes = fixture("video/av1/av1-1-b8-22-svc-L1T2.ivf");
    let frames = ivf_frames(&bytes);
    let seed = walk_low_overhead(frames[0], &limits(), &mut Default::default());
    let seq_obu = seed
        .iter()
        .find(|obu| obu.header().obu_type() == ObuType::SequenceHeader)
        .expect("sequence header");
    let mut multi_tile_samples = 0usize;
    for sample in frames {
        let mut tracker = FrameTracker::new();
        tracker.push(seq_obu, &limits(), &mut Default::default());
        let ranges = tile_data_ranges(sample, &mut tracker, &limits()).expect("tile ranges");
        let obus = walk_low_overhead(sample, &limits(), &mut Default::default());
        let mut expected = Vec::new();
        let mut state = DecoderState::new();
        let mut current = None;
        for obu in &obus {
            match obu.header().obu_type() {
                ObuType::FrameHeader | ObuType::Frame => {
                    let header = FrameHeader::parse(obu, &sequence(&seed), &limits(), &mut state)
                        .expect("frame header");
                    current = Some(header);
                    if obu.header().obu_type() == ObuType::Frame {
                        let layout = TileGroupLayout::parse_frame(
                            obu.payload(),
                            current.as_ref().expect("header"),
                            &limits(),
                        )
                        .expect("layout");
                        for tile in layout.tiles() {
                            let start = obu.payload_offset() + tile.offset();
                            expected.push(start..start + tile.len());
                        }
                    }
                }
                ObuType::TileGroup => {
                    let header = current.as_ref().expect("frame header first");
                    let tile_info = header.tile_info().expect("tile info");
                    let layout = TileGroupLayout::parse(obu.payload(), &tile_info, &limits())
                        .expect("layout");
                    for tile in layout.tiles() {
                        let start = obu.payload_offset() + tile.offset();
                        expected.push(start..start + tile.len());
                    }
                }
                _ => {}
            }
        }
        assert_eq!(ranges, expected);
        assert!(expected.windows(2).all(|pair| pair[0].end <= pair[1].start));
        let mut at = 0usize;
        for range in &expected {
            assert!(range.start >= at && range.end <= sample.len());
            at = range.end;
        }
        assert!(at <= sample.len(), "tile ranges exceed the sample");
        let clear_bytes = sample.len()
            - expected
                .iter()
                .map(|range| range.end - range.start)
                .sum::<usize>();
        assert!(clear_bytes > 0, "headers and tile-size fields stay clear");
        multi_tile_samples += usize::from(expected.len() > 1);
    }
    assert!(multi_tile_samples > 0, "a multi-tile fixture is required");
}

#[test]
fn unknown_reference_state_is_none_not_guessed() {
    let bytes = fixture("video/av1/av1-1-b8-05-mv.ivf");
    let stream = ivf_payload(&bytes);
    let obus = walk_low_overhead(&stream, &limits(), &mut Default::default());
    let seq = sequence(&obus);
    let mut state = DecoderState::new();
    let frames = obus.iter().filter(|obu| {
        matches!(
            obu.header().obu_type(),
            ObuType::Frame | ObuType::FrameHeader
        )
    });
    let mut unknown = 0;
    for obu in frames {
        let mut fresh = DecoderState::new();
        let blind = FrameHeader::parse(obu, &seq, &limits(), &mut fresh).expect("parses");
        let seen = FrameHeader::parse(obu, &seq, &limits(), &mut state).expect("parses");
        assert!(
            seen.header_bits().is_some(),
            "threaded state knows every slot"
        );
        if blind.show_existing_frame() {
            assert_eq!(blind.frame_type(), None, "the shown slot is unknown");
            assert_eq!(blind.header_bits(), seen.header_bits());
            continue;
        }
        assert_eq!(blind.frame_type(), seen.frame_type());
        match blind.header_bits() {
            Some(bits) => assert_eq!(Some(bits), seen.header_bits()),
            None => {
                unknown += 1;
                assert_eq!(blind.skip_mode_present(), None);
                assert_eq!(blind.reduced_tx_set(), None);
            }
        }
    }
    assert!(unknown > 0, "some frame needs reference state");
    let shown = obus
        .iter()
        .rfind(|obu| obu.header().obu_type() == ObuType::FrameHeader)
        .expect("show_existing_frame header");
    let mut empty = DecoderState::new();
    let existing = FrameHeader::parse(shown, &seq, &limits(), &mut empty).expect("parses");
    assert!(existing.show_existing_frame());
    assert_eq!(
        existing.frame_type(),
        None,
        "slot unknown, so frame_type is None"
    );
    assert_eq!(existing.refresh_frame_flags(), None);
}

/// `leb128()` (§4.10.5) vectors worked by hand from the clause: each byte
/// contributes its low seven bits at `7 * i`, reading stops at a clear top bit
/// or after the eighth byte, and the value must not exceed `2^32 - 1`.
#[test]
fn leb128_spec_vectors_including_non_canonical_encodings() {
    let accepted: &[(&[u8], u32, usize)] = &[
        (&[0x00], 0, 1),
        (&[0x7F], 127, 1),
        (&[0x80, 0x01], 128, 2),
        (&[0xE5, 0x8E, 0x26], 624_485, 3),
        (&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F], u32::MAX, 5),
        (&[0x80, 0x00], 0, 2),
        (&[0xFF, 0x80, 0x00], 127, 3),
        (&[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00], 0, 8),
        (
            &[0x81, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x55],
            1,
            8,
        ),
    ];
    for (bytes, value, count) in accepted {
        assert_eq!(
            read_leb128(bytes, 0).expect("accepted encoding"),
            (*value, *count, *count),
            "{bytes:02X?}"
        );
        let padded: Vec<u8> = [&[0xAA][..], bytes].concat();
        assert_eq!(
            read_leb128(&padded, 1).expect("at an offset"),
            (*value, *count, count + 1)
        );
    }
    for (value, canonical) in [
        (0u32, &[0x00][..]),
        (127, &[0x7F]),
        (128, &[0x80, 0x01]),
        (624_485, &[0xE5, 0x8E, 0x26]),
        (u32::MAX, &[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]),
    ] {
        let mut written = Vec::new();
        write_leb128(&mut written, value);
        assert_eq!(written, canonical, "canonical encoding of {value}");
    }
    let refused: &[&[u8]] = &[
        &[0x80, 0x80, 0x80, 0x80, 0x10],
        &[0xFF, 0xFF, 0xFF, 0xFF, 0x1F],
        &[0x80],
        &[],
    ];
    for bytes in refused {
        assert!(read_leb128(bytes, 0).is_err(), "{bytes:02X?}");
    }
}

/// §6.10.1 conformance: each tile group starts at the frame's next tile
/// (`tg_start == TileNum`) and a frame's tile groups end at `NumTiles - 1`.
/// Real svc-L1T2 frames (one frame header, three tile groups) with one tile
/// group removed break each rule, and each break is a finding.
#[test]
fn tile_group_conformance_breaks_are_findings() {
    use broadcast_bitstream::findings::ParseFinding;
    let bytes = fixture("video/av1/av1-1-b8-22-svc-L1T2.ivf");
    let stream = ivf_payload(&bytes);
    let obus = walk_low_overhead(&stream, &limits(), &mut Default::default());
    let mut clean = Default::default();
    classify_temporal_units(&obus, &limits(), &mut clean).expect("classification");
    assert!(clean.is_empty(), "the vector conforms");
    let tile_groups: Vec<usize> = obus
        .iter()
        .enumerate()
        .filter(|(_, obu)| obu.header().obu_type() == ObuType::TileGroup)
        .map(|(index, _)| index)
        .collect();
    for (removed, rule) in [(tile_groups[1], "tg_start"), (tile_groups[2], "NumTiles")] {
        let kept: Vec<_> = obus
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != removed)
            .map(|(_, obu)| *obu)
            .collect();
        let mut findings = broadcast_bitstream::findings::Findings::new();
        classify_temporal_units(&kept, &limits(), &mut findings).expect("classification");
        assert!(
            findings.items().iter().any(|finding| matches!(
                finding,
                ParseFinding::Av1Conformance { requirement, .. } if requirement.contains(rule)
            )),
            "removing OBU {removed} breaks the {rule} rule: {:?}",
            findings.items()
        );
    }
}

#[test]
fn payload_offset_locates_the_payload_in_the_walked_bytes() {
    for (name, annex_b) in [
        ("video/av1/av1-1-b8-22-svc-L1T2.ivf", false),
        ("video/av1/av1-1-b8-22-svc-L1T2.annexb", true),
    ] {
        let bytes = fixture(name);
        let stream = if annex_b { bytes } else { ivf_payload(&bytes) };
        let obus = if annex_b {
            walk_annex_b(&stream, &limits(), &mut Default::default())
        } else {
            walk_low_overhead(&stream, &limits(), &mut Default::default())
        };
        assert!(!obus.is_empty());
        for obu in &obus {
            let start = obu.payload_offset();
            assert!(start > obu.offset(), "{name}: payload after the header");
            assert_eq!(
                &stream[start..start + obu.payload().len()],
                obu.payload(),
                "{name}"
            );
        }
    }
}

fn header_facts(header: &FrameHeader) -> Vec<(&'static str, Option<i64>)> {
    let flag = |value: Option<bool>| value.map(i64::from);
    let size = header.frame_size();
    let tiles = header.tile_info();
    let mut out = vec![
        (
            "frame_type",
            header.frame_type().map(|t| i64::from(t.code())),
        ),
        ("show_frame", Some(i64::from(header.show_frame()))),
        ("showable_frame", flag(header.showable_frame())),
        (
            "refresh_frame_flags",
            header.refresh_frame_flags().map(i64::from),
        ),
        ("order_hint", header.order_hint().map(i64::from)),
        (
            "primary_ref_frame",
            header.primary_ref_frame().map(i64::from),
        ),
        ("frame_width", size.map(|s| i64::from(s.frame_width()))),
        ("frame_height", size.map(|s| i64::from(s.frame_height()))),
        (
            "upscaled_width",
            size.map(|s| i64::from(s.upscaled_width())),
        ),
        ("render_width", size.map(|s| i64::from(s.render_width()))),
        ("tile_columns", tiles.map(|t| i64::from(t.columns()))),
        ("tile_rows", tiles.map(|t| i64::from(t.rows()))),
        ("base_q_idx", header.base_q_idx().map(i64::from)),
        ("coded_lossless", flag(header.coded_lossless())),
        ("reference_select", flag(header.reference_select())),
        ("skip_mode_present", flag(header.skip_mode_present())),
        ("reduced_tx_set", flag(header.reduced_tx_set())),
        ("apply_grain", flag(header.apply_grain())),
        ("header_bits", header.header_bits().map(|b| b as i64)),
    ];
    for params in header.gm_params() {
        for value in params.map_or([None; 6], |p| p.map(Some)) {
            out.push(("gm_params", value.map(i64::from)));
        }
    }
    out
}

fn assert_equal_or_unknown(context: &str, full: &FrameHeader, mid: &FrameHeader) {
    for ((name, full), (_, mid)) in header_facts(full).into_iter().zip(header_facts(mid)) {
        assert!(
            mid.is_none() || mid == full,
            "{context}: {name} is {mid:?} from a mid-stream start but {full:?} from the start"
        );
    }
}

fn assert_state_equal_or_unknown(context: &str, full: &DecoderState, mid: &DecoderState) {
    for index in 0..8 {
        let Some(mid_slot) = mid.slot(index) else {
            continue;
        };
        let full_slot = full
            .slot(index)
            .unwrap_or_else(|| panic!("{context}: slot {index} known mid-stream only"));
        assert_eq!(
            mid_slot.frame_type(),
            full_slot.frame_type(),
            "{context}: slot {index}"
        );
        assert_eq!(
            mid_slot.order_hint(),
            full_slot.order_hint(),
            "{context}: slot {index}"
        );
        assert!(
            mid_slot.size().is_none() || mid_slot.size() == full_slot.size(),
            "{context}: slot {index} size"
        );
        for (m, f) in mid_slot
            .saved_order_hints()
            .iter()
            .zip(full_slot.saved_order_hints())
        {
            assert!(
                m.is_none() || *m == f,
                "{context}: slot {index} saved order hints"
            );
        }
        for (m, f) in mid_slot.gm_params().iter().zip(full_slot.gm_params()) {
            assert!(m.is_none() || *m == f, "{context}: slot {index} gm params");
        }
    }
}

/// Starting a walk at a later temporal unit (the sequence header kept in
/// front) must give, for every frame header and every reference slot, either
/// the value the from-the-start walk gives or `None`. The from-the-start
/// values are the ones `av1_trace_oracle` checks against FFmpeg. Every frame
/// header the full walk reads must also be read mid-stream.
#[test]
fn mid_stream_start_reports_none_never_a_guess() {
    use broadcast_bitstream::av1::FrameTracker;
    for name in [
        "video/av1/av1-1-b8-05-mv.ivf",
        "video/av1/av1-1-b8-22-svc-L1T2.ivf",
        "video/av1/av1-1-b8-22-svc-L2T2.ivf",
        "video/av1/av1-1-b8-23-film_grain-50.ivf",
        "video/av1/av1-1-b8-24-monochrome.ivf",
    ] {
        let bytes = fixture(name);
        let stream = ivf_payload(&bytes);
        let obus = walk_low_overhead(&stream, &limits(), &mut Default::default());
        let seq_obu = obus
            .iter()
            .find(|obu| obu.header().obu_type() == ObuType::SequenceHeader)
            .expect("sequence header");
        let seq_bytes =
            &stream[seq_obu.offset()..seq_obu.payload_offset() + seq_obu.payload().len()];
        let mut findings = broadcast_bitstream::findings::Findings::new();
        let mut full = FrameTracker::new();
        let mut full_headers = Vec::new();
        let mut full_states = Vec::new();
        for obu in &obus {
            full_headers.push(full.push(obu, &limits(), &mut findings).cloned());
            full_states.push(full.state().clone());
        }
        let unit_starts: Vec<usize> = obus
            .iter()
            .enumerate()
            .filter(|(_, obu)| obu.header().obu_type() == ObuType::TemporalDelimiter)
            .map(|(index, _)| index)
            .collect();
        for &start in unit_starts.iter().skip(1) {
            let mut cut = seq_bytes.to_vec();
            cut.extend_from_slice(&stream[obus[start].offset()..]);
            let mid_obus = walk_low_overhead(&cut, &limits(), &mut Default::default());
            assert_eq!(mid_obus.len(), obus.len() - start + 1, "{name}");
            let mut mid = FrameTracker::new();
            mid.push(&mid_obus[0], &limits(), &mut findings);
            for (offset, obu) in mid_obus.iter().enumerate().skip(1) {
                let index = start + offset - 1;
                let context = format!("{name} from OBU {start}, OBU {index}");
                let header = mid.push(obu, &limits(), &mut findings).cloned();
                match (&full_headers[index], &header) {
                    (Some(full), Some(mid)) => assert_equal_or_unknown(&context, full, mid),
                    (Some(_), None) => panic!("{context}: frame header skipped mid-stream"),
                    (None, Some(_)) => panic!("{context}: frame header read twice"),
                    (None, None) => {}
                }
                assert_state_equal_or_unknown(&context, &full_states[index], mid.state());
            }
        }
        assert!(findings.is_empty(), "{name}: findings");
    }
}

/// A malformed sequence or frame header becomes a finding; the reference
/// state is forgotten and the remaining temporal units are still classified.
#[test]
fn malformed_headers_are_findings_not_a_failed_walk() {
    let bytes = fixture("video/av1/av1-1-b8-01-size-16x16.ivf");
    let stream = ivf_payload(&bytes);
    let obus = walk_low_overhead(&stream, &limits(), &mut Default::default());
    let second_unit = obus
        .iter()
        .filter(|obu| obu.header().obu_type() == ObuType::TemporalDelimiter)
        .nth(1)
        .expect("two temporal units")
        .offset();
    let first_unit = &stream[..second_unit];
    let seq = obus
        .iter()
        .find(|obu| obu.header().obu_type() == ObuType::SequenceHeader)
        .expect("sequence header");
    let seq_bytes = &stream[seq.offset()..seq.payload_offset() + seq.payload().len()];
    let delimiter = [0x12, 0x00];
    let truncated_frame = [0x32, 0x01, 0x00];
    let mut reserved_profile = seq_bytes.to_vec();
    reserved_profile[seq.payload_offset() - seq.offset()] |= 0xE0;
    let mut damaged = first_unit.to_vec();
    damaged.extend_from_slice(&delimiter);
    damaged.extend_from_slice(seq_bytes);
    damaged.extend_from_slice(&truncated_frame);
    damaged.extend_from_slice(&delimiter);
    damaged.extend_from_slice(&reserved_profile);
    damaged.extend_from_slice(first_unit);
    let mut findings = Default::default();
    let walked = walk_low_overhead(&damaged, &limits(), &mut findings);
    assert!(findings.is_empty(), "the framing itself is intact");
    let units = classify_temporal_units(&walked, &limits(), &mut findings).expect("classification");
    assert_eq!(units.len(), 4);
    assert_eq!(findings.len(), 2, "one finding per malformed header");
    assert!(units[0].is_random_access_point());
    assert!(
        !units[1].is_random_access_point(),
        "the frame header did not parse"
    );
    assert!(!units[2].is_random_access_point());
    assert!(
        units[3].is_random_access_point(),
        "classification continues"
    );
}

#[test]
fn obu_byte_limit_is_compared_without_truncation() {
    let annexb = fixture("video/av1/av1-1-b8-22-svc-L1T2.annexb");
    let reference = walk_annex_b(&annexb, &limits(), &mut Default::default());
    if let Ok(wide) = usize::try_from(1u64 << 32) {
        let mut findings = Default::default();
        let obus = walk_annex_b(&annexb, &limits().with_max_obu_bytes(wide), &mut findings);
        assert_eq!(obus.len(), reference.len());
        assert!(findings.is_empty());
    }
}

#[test]
fn temporal_unit_limit_keeps_whole_units_numbered_from_zero() {
    let bytes = fixture("video/av1/av1-1-b8-01-size-16x16.ivf");
    let stream = ivf_payload(&bytes);
    let all = walk_low_overhead(&stream, &limits(), &mut Default::default());
    let first_unit = all
        .iter()
        .filter(|obu| obu.temporal_unit() == all[0].temporal_unit())
        .count();
    assert!(first_unit >= 3, "TD, sequence header and frame");
    assert_eq!(all[0].temporal_unit(), 0, "ordinals start at zero");
    let mut findings = Default::default();
    let one = walk_low_overhead(&stream, &limits().with_max_temporal_units(1), &mut findings);
    assert_eq!(one.len(), first_unit, "the one permitted unit is whole");
    assert!(!findings.is_empty(), "the cut is reported");
}

#[test]
fn annex_b_obu_size_disagreeing_with_obu_length_is_a_finding() {
    let mut findings = Default::default();
    let obus = walk_annex_b(
        &[0x05, 0x04, 0x03, 0x12, 0x00, 0xFF],
        &limits(),
        &mut findings,
    );
    assert!(
        !findings.is_empty(),
        "B.3: inconsistent obu_size and obu_length"
    );
    assert!(obus.iter().all(|obu| obu.payload().is_empty()));
}

#[test]
fn obu_byte_preset_admits_a_conforming_frame_of_the_profile_level() {
    use broadcast_core::Profile;
    // Annex A: CompressedRatio >= 0.8 with UnCompressedSize =
    // MaxPicSize * PicSizeProfileFactor(36) / 8, i.e. MaxPicSize * 45 / 8 bytes.
    for (profile, max_pic_size) in [
        (Profile::Embedded, 2_359_296u64),
        (Profile::Device, 8_912_896),
        (Profile::Server, 35_651_584),
        (Profile::Headend, 35_651_584),
    ] {
        let limit = Av1Limits::for_profile(profile).max_obu_bytes() as u64;
        assert!(limit >= max_pic_size * 45 / 8, "{profile:?}: {limit}");
    }
}
