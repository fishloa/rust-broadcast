//! Segment type codes (EN 300 743 Table 7), page state (Table 10) and
//! data type (Table 21) codecs.

use broadcast_core::Parse;
use dvb_subtitle::{AnySegment, DataType, PageState, PesDataField, SegmentType};

#[test]
fn segment_type_codes_match_t7() {
    let named = [
        (0x10, SegmentType::PageComposition),
        (0x11, SegmentType::RegionComposition),
        (0x12, SegmentType::ClutDefinition),
        (0x13, SegmentType::ObjectData),
        (0x14, SegmentType::DisplayDefinition),
        (0x15, SegmentType::DisparitySignalling),
        (0x16, SegmentType::AlternativeClut),
        (0x80, SegmentType::EndOfDisplaySet),
        (0xFF, SegmentType::Stuffing),
    ];
    for (code, variant) in named {
        assert_eq!(SegmentType::from_u8(code), variant, "code {code:#04X}");
        assert_eq!(variant.to_u8(), code, "{variant:?}");
    }
    // Table 7's ranges: 0x17-0x7F and 0xFE reserved, 0x81-0xEF private data.
    for code in 0x17..=0x7F {
        assert_eq!(SegmentType::from_u8(code), SegmentType::Reserved(code));
    }
    for code in 0x81..=0xEF {
        assert_eq!(SegmentType::from_u8(code), SegmentType::PrivateData(code));
    }
    assert_eq!(SegmentType::from_u8(0xFE), SegmentType::Reserved(0xFE));
    for raw in 0..=u8::MAX {
        assert_eq!(SegmentType::from_u8(raw).to_u8(), raw, "code {raw:#04X}");
    }
    assert_eq!(SegmentType::PageComposition.name(), "page_composition");
    assert_eq!(SegmentType::AlternativeClut.name(), "alternative_clut");
    assert_eq!(SegmentType::from_u8(0x20).name(), "reserved");
    assert_eq!(SegmentType::from_u8(0x85).name(), "private_data");
    assert_eq!(SegmentType::from_u8(0x20).to_string(), "reserved(0x20)");
    assert_eq!(SegmentType::from_u8(0x85).to_string(), "private_data(0x85)");
    assert_eq!(
        SegmentType::EndOfDisplaySet.to_string(),
        "end_of_display_set"
    );
}

#[test]
fn page_state_from_bits() {
    assert_eq!(PageState::from_bits(0), PageState::Normal);
    assert_eq!(PageState::from_bits(1), PageState::AcquisitionPoint);
    assert_eq!(PageState::from_bits(2), PageState::ModeChange);
    assert_eq!(PageState::from_bits(3), PageState::Reserved(3));
    for bits in 0..4u8 {
        assert_eq!(PageState::from_bits(bits).to_bits(), bits);
    }
    assert_eq!(PageState::Normal.name(), "normal case");
    assert_eq!(PageState::AcquisitionPoint.name(), "acquisition point");
    assert_eq!(PageState::ModeChange.name(), "mode change");
    assert_eq!(PageState::Reserved(3).name(), "reserved");
}

#[test]
fn data_type_round_trips_every_byte() {
    for raw in 0..=u8::MAX {
        assert_eq!(DataType::from_u8(raw).to_u8(), raw, "data_type {raw:#04X}");
    }
    assert_eq!(DataType::from_u8(0x10), DataType::CodeString2Bit);
    assert_eq!(DataType::from_u8(0x11), DataType::CodeString4Bit);
    assert_eq!(DataType::from_u8(0x12), DataType::CodeString8Bit);
    assert_eq!(DataType::from_u8(0x20), DataType::MapTable2To4);
    assert_eq!(DataType::from_u8(0x21), DataType::MapTable2To8);
    assert_eq!(DataType::from_u8(0x22), DataType::MapTable4To8);
    assert_eq!(DataType::from_u8(0xF0), DataType::EndOfLine);
    assert_eq!(DataType::from_u8(0x30), DataType::Reserved(0x30));
}

fn field(segment_type: u8) -> Vec<u8> {
    vec![0x20, 0x00, 0x0F, segment_type, 0x00, 0x01, 0x00, 0x00]
}

fn segment_type_of(segment_type: u8) -> SegmentType {
    let field = field(segment_type);
    let parsed = PesDataField::parse(&field).unwrap();
    parsed.segments[0].segment_type()
}

#[test]
fn any_segment_exposes_its_segment_type() {
    let eod = field(0x80);
    let seg = PesDataField::parse(&eod).unwrap();
    assert!(matches!(seg.segments[0], AnySegment::EndOfDisplaySet(_)));
    assert_eq!(seg.segments[0].segment_type(), SegmentType::EndOfDisplaySet);
    let unknown_field = field(0x85);
    let unknown = PesDataField::parse(&unknown_field).unwrap();
    assert!(matches!(unknown.segments[0], AnySegment::Unknown { .. }));
    assert_eq!(
        unknown.segments[0].segment_type(),
        SegmentType::PrivateData(0x85)
    );
    assert_eq!(segment_type_of(0x30), SegmentType::Reserved(0x30));
    assert_eq!(segment_type_of(0xFF), SegmentType::Stuffing);
    // Every dispatching literal is a named T7 variant that round-trips.
    for &code in AnySegment::DISPATCHED_SEGMENT_TYPES {
        let t = SegmentType::from_u8(code);
        assert_eq!(t.to_u8(), code);
        assert!(matches!(
            t,
            SegmentType::PageComposition
                | SegmentType::RegionComposition
                | SegmentType::ClutDefinition
                | SegmentType::ObjectData
                | SegmentType::DisplayDefinition
                | SegmentType::DisparitySignalling
                | SegmentType::AlternativeClut
                | SegmentType::EndOfDisplaySet
                | SegmentType::Stuffing
        ));
        assert_eq!(segment_type_of(code), t, "code {code:#04X}");
    }
    // A recognised type whose body fails its typed parse is Malformed.
    let bad = [0x20, 0x00, 0x0F, 0x80, 0x00, 0x01, 0x00, 0x01, 0xAA, 0xFF];
    let malformed = PesDataField::parse(&bad).unwrap();
    assert!(matches!(
        malformed.segments[0],
        AnySegment::Malformed { .. }
    ));
    assert_eq!(
        malformed.segments[0].segment_type(),
        SegmentType::EndOfDisplaySet
    );
}
