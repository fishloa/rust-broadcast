#![no_main]

use broadcast_core::{Parse, Serialize};
use dvb_subtitle::{
    AlternativeClutSegment, ClutDefinitionSegment, DisparitySignallingSegment,
    DisplayDefinitionSegment, EndOfDisplaySetSegment, ObjectDataSegment, PageCompositionSegment,
    RegionCompositionSegment, SegmentType, StuffingSegment,
};
use libfuzzer_sys::fuzz_target;

/// The generic subtitling segment header: sync_byte, segment_type, page_id
/// (2 bytes) and segment_length (2 bytes), EN 300 743 §7.2.0.1 Table 6.
const SEGMENT_HEADER: usize = 6;
/// The `sync_byte` every segment starts with (Table 6).
const SYNC_BYTE: u8 = 0x0F;

/// `bytes` is one segment cut at its `segment_length`: its own length must
/// equal the total the header declares (Table 6 `segment_length` counts the
/// bytes after the header), so a parse keeps the whole input and the
/// serialized form is the same bytes. Inputs with bytes after the segment (or
/// a segment shorter than its header says) are not one segment.
macro_rules! round_trip {
    ($ty:ty, $bytes:expr) => {{
        let declared = usize::from($bytes[4]) << 8 | usize::from($bytes[5]);
        if $bytes.len() != SEGMENT_HEADER + declared {
            return;
        }
        if let Ok(parsed) = <$ty>::parse($bytes) {
            let serialized = parsed
                .try_to_bytes()
                .expect("a parsed segment serializes");
            assert_eq!(serialized, $bytes, "parse->serialize byte equality");
            let reparsed = <$ty>::parse(&serialized).expect("a serialized segment reparses");
            assert_eq!(parsed, reparsed, "parse->serialize->parse equality");
            let reserialized = reparsed
                .try_to_bytes()
                .expect("a reparsed segment serializes");
            assert_eq!(reserialized, serialized, "serialized bytes are idempotent");
        }
    }};
}

fuzz_target!(|data: &[u8]| {
    if data.len() < SEGMENT_HEADER || data.len() > test_fixtures::fuzz::INPUT_CAP_256K {
        return;
    }
    if data[0] != SYNC_BYTE {
        return;
    }
    match SegmentType::from_u8(data[1]) {
        SegmentType::PageComposition => round_trip!(PageCompositionSegment, data),
        SegmentType::RegionComposition => round_trip!(RegionCompositionSegment, data),
        SegmentType::ClutDefinition => round_trip!(ClutDefinitionSegment, data),
        SegmentType::ObjectData => round_trip!(ObjectDataSegment<'_>, data),
        SegmentType::DisplayDefinition => round_trip!(DisplayDefinitionSegment, data),
        SegmentType::DisparitySignalling => round_trip!(DisparitySignallingSegment, data),
        SegmentType::AlternativeClut => round_trip!(AlternativeClutSegment, data),
        SegmentType::EndOfDisplaySet => round_trip!(EndOfDisplaySetSegment, data),
        SegmentType::Stuffing => round_trip!(StuffingSegment<'_>, data),
        SegmentType::PrivateData(_) | SegmentType::Reserved(_) => {}
        _ => {}
    }
});
