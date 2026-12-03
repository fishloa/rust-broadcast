//! The scaled and multiview sub-stream information boxes
//! (`ldep`, `buff`, `svdr`, `svip`, `rrgn`, `tiri`, `tibr`, `mvcg`, `mvra`):
//! each parses and writes back byte for byte, and the bit-field box keeps
//! every reserved bit it was read with. `svpr` is typed too but pinned as
//! held-untyped in the MP4RA table, where its proof is a named instance.
//!
//! Source: `private/specs-verified/mpeg/isobmff/iso-iec-14496-15-2010.md`
//! (F.8, Annex G), cross-checked against the MPEG FileFormatConformance machine-readable
//! syntax in `third_party/mpeg-ff-conformance/data/standard_features/14496-15/`.

use broadcast_core::{Parse, Serialize};
use isobmff::nalu_substream::{
    BufferingBox, BufferingEntry, InitialParameterSetBox, MultiviewGroupBox, MultiviewGroupEntry,
    MultiviewRelationAttributeBox, PriorityRangeBox, RectRegionBox, RectRegionCoordinates,
    SvcDependencyRangeBox, TierBitRateBox, TierDependencyBox, TierInfoBox,
};

fn bytes<T>(value: &T) -> Vec<u8>
where
    T: Serialize<Error = isobmff::Error>,
{
    let mut out = vec![0u8; value.serialized_len()];
    let written = value.serialize_into(&mut out).expect("serializes");
    out.truncate(written);
    out
}

fn round<T>(value: &T) -> T
where
    T: for<'a> Parse<'a, Error = isobmff::Error> + Serialize<Error = isobmff::Error>,
{
    let first = bytes(value);
    let parsed = T::parse(&first).expect("parses");
    let second = bytes(&parsed);
    assert_eq!(second, first, "round trip");
    parsed
}

#[test]
fn every_sub_stream_box_round_trips() {
    let ldep = round(&TierDependencyBox::new(vec![1, 3]));
    assert_eq!(ldep.entries(), [1, 3]);

    let buff = round(&BufferingBox::new(vec![BufferingEntry {
        byte_rate: 1_000_000,
        cpb_size: 4096,
        dpb_size: 8192,
        init_cpb_delay: 10,
        init_dpb_delay: 20,
    }]));
    assert_eq!(buff.entries().len(), 1);
    assert_eq!(buff.entries()[0].byte_rate, 1_000_000);

    let svdr = round(&SvcDependencyRangeBox::new((1, 2, 3), (4, 5, 6)));
    assert_eq!(svdr.minimum(), (1, 2, 3));
    assert_eq!(svdr.maximum(), (4, 5, 6));

    let svip = round(&InitialParameterSetBox::new(vec![1, 2], vec![3]));
    assert_eq!(svip.sps_indices(), [1, 2]);
    assert_eq!(svip.pps_indices(), [3]);

    let svpr = round(&PriorityRangeBox::new(2, 9));
    assert_eq!(svpr.min_priority_id(), 2);
    assert_eq!(svpr.max_priority_id(), 9);

    let static_region = round(&RectRegionBox::static_region(
        3,
        RectRegionCoordinates {
            horizontal_offset: 16,
            vertical_offset: 32,
            width: 640,
            height: 480,
        },
    ));
    assert_eq!(static_region.region().map(|r| r.width), Some(640));
    let dynamic_region = round(&RectRegionBox::dynamic(4));
    assert!(dynamic_region.is_dynamic());
    assert_eq!(dynamic_region.region(), None);

    let tiri = round(&TierInfoBox::new(7, 100, 0, 31, 1280, 720, 1, 2, 50));
    assert_eq!(tiri.tier_id(), 7);
    assert_eq!(tiri.frame_rate(), 50);
    assert_eq!(tiri.discardable(), 1);

    let tibr = round(&TierBitRateBox::new([1, 2, 3, 4, 5, 6]));
    assert_eq!(tibr.tier_avg_bit_rate(), 6);

    let mvra = round(&MultiviewRelationAttributeBox::new(
        vec![(1, 2), (3, 4)],
        vec![5],
    ));
    assert_eq!(mvra.common(), [(1, 2), (3, 4)]);
    assert_eq!(mvra.differentiating(), [5]);
}

#[test]
fn the_multiview_group_entries_round_trip() {
    // Each entry type carries its own fields (F.8.8); the box writes them in
    // wire order after the entry type byte. An entry type the module does not
    // model keeps the rest of the box, so nothing is dropped.
    let empty = MultiviewGroupBox::new(1);
    let parsed = MultiviewGroupBox::parse(&bytes(&empty)).expect("empty group");
    assert_eq!(parsed, empty);

    let body = [
        0, 0, 0, 0, // FullBox
        0, 0, 0, 2, // multiview_group_id
        0, 4,    // num_entries
        0x80, // bit(8) reserved, as written
        0, 0, 0, 0, 7, // entry_type 0: track_id
        1, 0, 0, 0, 8, 0, 9, // entry_type 1: track_id, tier_id
        2, 0x00, 21, // entry_type 2: 6 reserved bits, output_view_id
        3, 0x00, 22, 0, 2, // entry_type 3: start_view_id, view_count
    ];
    let mut boxed = Vec::with_capacity(8 + body.len());
    let size = u32::try_from(8 + body.len()).expect("size");
    boxed.extend_from_slice(&size.to_be_bytes());
    boxed.extend_from_slice(b"mvcg");
    boxed.extend_from_slice(&body);
    let parsed = MultiviewGroupBox::parse(&boxed).expect("mvcg");
    assert_eq!(parsed.reserved(), 0x80);
    assert_eq!(parsed.multiview_group_id(), 2);
    assert_eq!(
        parsed.entries(),
        [
            MultiviewGroupEntry::Track { track_id: 7 },
            MultiviewGroupEntry::TrackTier {
                track_id: 8,
                tier_id: 9,
            },
            MultiviewGroupEntry::OutputView {
                output_view_id: 21,
                reserved: 0,
            },
            MultiviewGroupEntry::ViewRange {
                start_view_id: 22,
                view_count: 2,
                reserved: 0,
            },
        ]
    );
    assert_eq!(bytes(&parsed), boxed);
}

#[test]
fn an_unmodelled_group_entry_keeps_the_rest_of_the_box() {
    let body = [
        0, 0, 0, 0, // FullBox
        0, 0, 0, 1, // multiview_group_id
        0, 1, // num_entries
        0, // reserved
        9, 0xDE, 0xAD, // an entry type the syntax does not define
    ];
    let mut boxed = Vec::with_capacity(8 + body.len());
    let size = u32::try_from(8 + body.len()).expect("size");
    boxed.extend_from_slice(&size.to_be_bytes());
    boxed.extend_from_slice(b"mvcg");
    boxed.extend_from_slice(&body);
    let parsed = MultiviewGroupBox::parse(&boxed).expect("mvcg");
    assert_eq!(
        parsed.entries(),
        [MultiviewGroupEntry::Other {
            entry_type: 9,
            data: vec![0xDE, 0xAD],
        }]
    );
    assert_eq!(bytes(&parsed), boxed);
}

#[test]
fn the_reserved_bits_of_the_range_boxes_are_carried() {
    // `svdr`: reserved(6) after `min_temporal_id`, and again after
    // `max_temporal_id`; `svpr`: reserved(2) before each priority id. A file
    // that sets them must get them back unchanged.
    // `min_dependency_id` is 3 bits then `min_temporal_id` 3; then the 6-bit
    // reserved field, which starts at byte 0 bit 1 and runs into byte 1.
    let body = [0x07u8, 0xFF, 0x07, 0xFF];
    let mut boxed = Vec::new();
    boxed.extend_from_slice(&(8u32 + 4).to_be_bytes());
    boxed.extend_from_slice(b"svdr");
    boxed.extend_from_slice(&body);
    let svdr = SvcDependencyRangeBox::parse(&boxed).expect("svdr");
    assert_eq!(svdr.reserved(), [0x3F, 0x3F]);
    assert_eq!(bytes(&svdr), boxed);

    let svpr = PriorityRangeBox::new(0, 0);
    assert_eq!(svpr.reserved(), [0, 0]);
}

#[test]
fn a_box_keeps_the_bytes_after_its_fields() {
    for (fourcc, body) in [
        (*b"ldep", vec![0u8, 1, 0, 2, 9]),
        (*b"svdr", vec![0x10, 0x82, 0x44, 0x0A, 9]),
        (*b"svpr", vec![0xFF, 0xC0, 9, 8]),
    ] {
        let mut boxed = (8u32 + body.len() as u32).to_be_bytes().to_vec();
        boxed.extend_from_slice(&fourcc);
        boxed.extend_from_slice(&body);
        let (written, trailing) = match &fourcc {
            b"ldep" => {
                let v = TierDependencyBox::parse(&boxed).expect("ldep");
                (bytes(&v), v.trailing().to_vec())
            }
            b"svdr" => {
                let v = SvcDependencyRangeBox::parse(&boxed).expect("svdr");
                (bytes(&v), v.trailing().to_vec())
            }
            _ => {
                let v = PriorityRangeBox::parse(&boxed).expect("svpr");
                (bytes(&v), v.trailing().to_vec())
            }
        };
        assert_eq!(written, boxed, "{}", String::from_utf8_lossy(&fourcc));
        assert!(!trailing.is_empty());
    }
}

#[test]
fn svpr_is_two_bytes_as_the_syntax_states() {
    let boxed = [
        0,
        0,
        0,
        10,
        b's',
        b'v',
        b'p',
        b'r',
        0b0100_0011,
        0b1100_1001,
    ];
    let svpr = PriorityRangeBox::parse(&boxed).expect("two-byte svpr");
    assert_eq!((svpr.min_priority_id(), svpr.max_priority_id()), (3, 9));
    assert_eq!(svpr.reserved(), [1, 3]);
    assert_eq!(bytes(&svpr), boxed);
}

#[test]
fn mvcg_view_entries_keep_their_six_reserved_bits_and_trailing_bytes() {
    let mut boxed = vec![
        0, 0, 0, 0, b'm', b'v', b'c', b'g', 0, 0, 0, 0, 0, 0, 0, 7, 0, 2, 0,
    ];
    boxed.extend_from_slice(&[2, 0xFF, 0xFF]);
    boxed.extend_from_slice(&[3, 0xFC, 0x05, 0, 4]);
    boxed.extend_from_slice(&[0xAA, 0xBB]);
    let len = u32::try_from(boxed.len()).expect("small");
    boxed[..4].copy_from_slice(&len.to_be_bytes());
    let parsed = MultiviewGroupBox::parse(&boxed).expect("parses");
    assert_eq!(
        parsed.entries()[0],
        MultiviewGroupEntry::OutputView {
            output_view_id: 0x3FF,
            reserved: 0x3F
        }
    );
    assert_eq!(parsed.trailing(), [0xAA, 0xBB]);
    assert_eq!(bytes(&parsed), boxed);
}
