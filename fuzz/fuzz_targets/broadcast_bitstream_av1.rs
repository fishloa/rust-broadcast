#![no_main]

use broadcast_bitstream::av1::{
    Av1Limits, DecoderState, FrameHeader, FrameTracker, ObuHeader, ObuType, SequenceHeader,
    TileGroupLayout, classify_temporal_units, tile_data_ranges, walk_annex_b, walk_low_overhead,
};
use broadcast_bitstream::findings::Findings;
use broadcast_core::Profile;
use libfuzzer_sys::fuzz_target;

// Arbitrary bytes through both OBU walkers, then every reader over the walked
// OBUs in stream order: sequence headers, frame headers with one threaded
// reference state, tile-group layouts of OBU_FRAME and OBU_TILE_GROUP, the
// frame tracker and the temporal-unit classifier. No read may panic or loop
// without bound.
fuzz_target!(|data: &[u8]| {
    let limits = Av1Limits::for_profile(Profile::Embedded)
        .with_max_obu_bytes(1 << 16)
        .with_max_tiles(64);
    let mut findings = Findings::new();
    let low_overhead = walk_low_overhead(data, &limits, &mut findings);
    let annex_b = walk_annex_b(data, &limits, &mut findings);
    for obus in [&low_overhead, &annex_b] {
        let mut sequence = None;
        let mut state = DecoderState::new();
        let mut frame = None;
        let mut tracker = FrameTracker::new();
        for obu in obus.iter() {
            let _ = ObuHeader::parse(&data[obu.offset()..]);
            let _ = tracker.push(obu, &limits, &mut findings);
            match obu.header().obu_type() {
                ObuType::SequenceHeader => {
                    if let Ok(seq) = SequenceHeader::parse(obu.payload(), &limits) {
                        sequence = Some(seq);
                    }
                }
                ObuType::FrameHeader | ObuType::Frame => {
                    let Some(seq) = sequence.as_ref() else { continue };
                    let Ok(header) = FrameHeader::parse(obu, seq, &limits, &mut state) else {
                        continue;
                    };
                    if obu.header().obu_type() == ObuType::Frame {
                        let _ = TileGroupLayout::parse_frame(obu.payload(), &header, &limits);
                    }
                    frame = header.tile_info();
                }
                ObuType::TileGroup => {
                    if let Some(tile_info) = frame.as_ref() {
                        let _ = TileGroupLayout::parse(obu.payload(), tile_info, &limits);
                    }
                }
                _ => {}
            }
        }
        let _ = classify_temporal_units(obus, &limits, &mut findings);
    }
    if !data.is_empty() {
        let mut tracker = FrameTracker::new();
        let chunk = (data.len() / 4).max(1);
        for sample in data.chunks(chunk) {
            let _ = tile_data_ranges(sample, &mut tracker, &limits);
        }
    }
});
