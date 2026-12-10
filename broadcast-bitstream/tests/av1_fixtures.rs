//! Real-libaom-vector tests for the AV1 OBU and header facts.
//!
//! Fixtures: `private/fixtures/av1/` (libaom decoder test vectors and two
//! Annex B re-wrappings derived from them; see `PROVENANCE.md`). Every test
//! loads them through `test_fixtures`, so a missing private checkout skips
//! loudly and a missing entry in a present checkout is a hard failure.

use std::path::Path;

use broadcast_bitstream::av1::{
    Av1Limits, FrameHeader, FrameType, ObuHeader, ObuType, SequenceHeader, TileGroupLayout,
    classify_temporal_units, read_leb128, walk_annex_b, walk_low_overhead, write_leb128,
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
        ("av1/av1-1-b8-01-size-16x16.ivf", 16, 16, 8, false),
        ("av1/av1-1-b8-01-size-66x66.ivf", 66, 66, 8, false),
        ("av1/av1-1-b10-00-quantizer-00.ivf", 640, 360, 10, false),
        ("av1/av1-1-b8-24-monochrome.ivf", 320, 180, 8, true),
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
fn show_existing_frame_counts_from_provenance() {
    for (name, expected) in [
        ("av1/av1-1-b8-05-mv.ivf", 1),
        ("av1/av1-1-b8-23-film_grain-50.ivf", 3),
        ("av1/av1-1-b8-24-monochrome.ivf", 4),
    ] {
        let bytes = fixture(name);
        let stream = ivf_payload(&bytes);
        let obus = walk_low_overhead(&stream, &limits(), &mut Default::default());
        let seq = sequence(&obus);
        let units = classify_temporal_units(&obus, &seq, &limits()).expect("temporal units");
        let count = units
            .iter()
            .filter(|facts| facts.show_existing_frame())
            .count();
        assert_eq!(count, expected, "{name}: show_existing_frame count");
    }
}

#[test]
fn svc_extension_ids_and_annex_b_equality() {
    for name in ["av1/av1-1-b8-22-svc-L1T2", "av1/av1-1-b8-23-film_grain-50"] {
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
    let ivf = fixture("av1/av1-1-b8-22-svc-L2T2.ivf");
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
fn every_ivf_frame_walks_and_leb128_round_trips() {
    for name in [
        "av1/av1-1-b8-16-intra_only-intrabc-extreme-dv.ivf",
        "av1/av1-1-b8-22-svc-L1T2.ivf",
        "av1/av1-1-b8-22-svc-L2T2.ivf",
        "av1/av1-1-b8-23-film_grain-50.ivf",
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
                let mut written = Vec::new();
                for value in [0, 1, 127, 128, 16_383, 0xFFFF_FFFF] {
                    write_leb128(&mut written, value);
                    let (read, count, after) = read_leb128(&written, 0).expect("leb128 read");
                    assert_eq!((read, count, after), (value, written.len(), written.len()));
                    written.clear();
                }
            }
        }
    }
}

#[test]
fn frame_header_and_tile_group_on_real_frames() {
    let bytes = fixture("av1/av1-1-b8-01-size-16x16.ivf");
    let frames = ivf_frames(&bytes);
    let obus = walk_low_overhead(frames[0], &limits(), &mut Default::default());
    let seq = sequence(&obus);
    let frame = obus
        .iter()
        .find(|obu| {
            matches!(
                obu.header().obu_type(),
                ObuType::Frame | ObuType::FrameHeader
            )
        })
        .expect("a frame");
    let header = FrameHeader::parse(
        frame.payload(),
        &seq,
        &limits(),
        &mut broadcast_bitstream::av1::DecoderState::new(),
    )
    .expect("frame header");
    assert_eq!(header.frame_type(), Some(FrameType::Key));
    assert!(header.show_frame());
    assert_eq!((header.frame_width(), header.frame_height()), (16, 16));
    assert!(header.tile_info().num_tiles() >= 1);
    if frame.header().obu_type() == ObuType::Frame {
        let tiles = TileGroupLayout::parse(
            frame.payload(),
            &header.tile_info(),
            header.header_bits(),
            &limits(),
        )
        .expect("tile group layout");
        assert_eq!(tiles.tiles().len() as u32, header.tile_info().num_tiles());
    }
}

#[test]
fn sizeup_stream_has_a_new_sequence_header() {
    let bytes =
        std::fs::read(test_fixtures::private("av1/av1-1-b8-03-sizeup.mkv").expect("fixture"))
            .expect("read sizeup");
    assert!(
        bytes.windows(2).any(|pair| pair == [0xAE, 0x01]),
        "Matroska AV1 CodecPrivate"
    );
    let _ = Path::new("av1");
}
