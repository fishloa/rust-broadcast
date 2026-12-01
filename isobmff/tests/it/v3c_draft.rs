//! The ISO/IEC 23090-10 draft's identifier-level codes: the `v3ct`, `v3va`,
//! `v3vg` and `v3vo` track references, the `potg` and `vtcg` track groups, the
//! `eply` and `swpc` entity groups and the `v3nt` brand. No file this suite can
//! read carries them, so the `vtcg` body is built from the draft's syntax.

use isobmff::item::EntityGroupType;
use isobmff::registered::{Brand, TrackGroupType, TrackReferenceType};
use isobmff::track_desc::{TrackGroupBox, TrackGroupTypeBox, V3cTileComponent};

#[test]
fn the_identifiers_are_named() {
    for code in [b"v3ct", b"v3va", b"v3vg", b"v3vo"] {
        let t = TrackReferenceType::from_fourcc(*code);
        assert!(!matches!(t, TrackReferenceType::Other(_)), "{t:?}");
        assert_eq!(t.fourcc(), *code);
    }
    for code in [b"potg", b"vtcg"] {
        assert!(!matches!(
            TrackGroupType::from_fourcc(*code),
            TrackGroupType::Other(_)
        ));
    }
    assert_eq!(
        EntityGroupType::from_fourcc(*b"eply"),
        EntityGroupType::Eply
    );
    assert_eq!(
        EntityGroupType::from_fourcc(*b"swpc"),
        EntityGroupType::Swpc
    );
    assert!(!matches!(Brand::from_fourcc(*b"v3nt"), Brand::Other(_)));
}

#[test]
fn a_vtcg_group_carries_its_tiles() {
    let mut second = V3cTileComponent::new(63, 0xFFFF);
    second.reserved = 3;
    let tiles = [V3cTileComponent::new(1, 7), second];
    let group = TrackGroupTypeBox::v3c_tile_video_component(9, &tiles).expect("vtcg");
    let wrapper = TrackGroupBox::default().with_group(group);
    let mut raw = vec![0u8; broadcast_core::Serialize::serialized_len(&wrapper)];
    broadcast_core::Serialize::serialize_into(&wrapper, &mut raw).expect("trgr");
    let parsed = <TrackGroupBox as broadcast_core::Parse>::parse(&raw).expect("parse");
    let back = &parsed.groups()[0];
    assert_eq!(back.group_id(), 9);
    assert_eq!(back.track_group_type(), TrackGroupType::Vtcg);
    assert_eq!(
        back.v3c_tile_components().expect("vtcg").expect("tiles"),
        tiles
    );
    let mut again = vec![0u8; broadcast_core::Serialize::serialized_len(&parsed)];
    broadcast_core::Serialize::serialize_into(&parsed, &mut again).expect("trgr");
    assert_eq!(again, raw);
    assert!(
        TrackGroupTypeBox::multi_source(1)
            .v3c_tile_components()
            .is_none()
    );
}

#[test]
fn a_vtcg_count_beyond_the_body_is_refused() {
    let group = TrackGroupTypeBox::v3c_tile_video_component(1, &[V3cTileComponent::new(0, 0)])
        .expect("vtcg");
    let wrapper = TrackGroupBox::default().with_group(group);
    let mut raw = vec![0u8; broadcast_core::Serialize::serialized_len(&wrapper)];
    broadcast_core::Serialize::serialize_into(&wrapper, &mut raw).expect("trgr");
    let count_at = raw.len() - 4;
    raw[count_at] = 0xFF;
    let parsed = <TrackGroupBox as broadcast_core::Parse>::parse(&raw).expect("parse");
    assert!(
        parsed.groups()[0]
            .v3c_tile_components()
            .expect("vtcg")
            .is_err()
    );
}
