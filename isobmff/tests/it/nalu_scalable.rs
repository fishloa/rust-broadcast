//! The SVC, MVC and MVCD boxes of ISO/IEC 14496-15:2010 and the MPEG
//! FileFormatConformance syntax: `svcC` and `mvcC` on MPEG's own SVC and MVC
//! conformance files, the rest built from the syntax (no file in this suite or
//! the corpus carries them) and written back byte for byte.

use broadcast_core::{Parse, Serialize};
use isobmff::framed::HeaderForm;
use isobmff::nalu_config_ext::NaluEntryBox;
use isobmff::nalu_scalable::{
    CameraParameter, DepthGridExtension, ExtrinsicCameraParametersBox, GridPosition,
    IntrinsicCameraParametersBox, IroiInfoBox, IroiLayout, IroiRegion, MultiviewGroupRelationBox,
    MvcSubTrackMultiviewGroupBox, MvcSubTrackView, MvcSubTrackViewBox, MvdDepthResolutionBox,
    PriorityAssignmentBox, PriorityAssignmentKind, ReferencedView, SampleDependencyBox,
    ScalableConfigKind, ScalableConfigurationBox, ScalableProfile, SeiInformationBox,
    SubTrackTierBox, SvcSubTrackLayer, SvcSubTrackLayerBox, TileSubTrackGroupBox, ViewEntry,
    ViewIdentifierBox, ViewPriority, ViewPriorityBox,
};
use isobmff::nalu_substream::MultiviewRelationAttributeBox;
use test_fixtures as fixtures;

fn bytes_of<T: Serialize<Error = isobmff::error::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

fn round_trip<T>(value: &T) -> T
where
    T: for<'a> Parse<'a, Error = isobmff::error::Error>
        + Serialize<Error = isobmff::error::Error>
        + PartialEq
        + core::fmt::Debug,
{
    let raw = bytes_of(value);
    let parsed = T::parse(&raw).expect("parse");
    assert_eq!(&parsed, value);
    assert_eq!(bytes_of(&parsed), raw);
    parsed
}

fn boxes_in(file: &[u8], code: &[u8; 4]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for at in 4..file.len().saturating_sub(4) {
        if &file[at..at + 4] != code {
            continue;
        }
        let size =
            u32::from_be_bytes([file[at - 4], file[at - 3], file[at - 2], file[at - 1]]) as usize;
        if size >= 8 && at - 4 + size <= file.len() && size < 4096 {
            out.push(file[at - 4..at - 4 + size].to_vec());
        }
    }
    out
}

#[test]
fn svcc_on_the_conformance_svc_file() {
    // MPEG file-format conformance file_features/published/nalu/svc: the second
    // svcC of the file carries two sequence parameter sets.
    let Some(root) = fixtures::conformance("isobmff nalu_scalable") else {
        return;
    };
    let file = std::fs::read(
        root.join("data/file_features/published/nalu/svc/mp4-live-LastTime-depRep.mp4"),
    )
    .expect("svc file");
    let found = boxes_in(&file, b"svcC");
    assert!(!found.is_empty());
    for raw in &found {
        let parsed = ScalableConfigurationBox::parse(raw).expect("svcC");
        assert_eq!(bytes_of(&parsed), *raw);
        assert_eq!(parsed.kind(), ScalableConfigKind::Svc);
        assert_eq!(parsed.configuration_version(), 1);
        assert_eq!(parsed.profile_indication(), 0x56);
        assert_eq!(parsed.profile_compatibility(), 0x02);
        assert_eq!(parsed.level_indication(), 0x1F);
        assert!(parsed.complete_representation());
        assert_eq!(parsed.length_size_minus_one(), 3);
        assert_eq!(parsed.explicit_au_track(), None);
        assert_eq!(
            parsed.picture_parameter_sets().len(),
            parsed.sequence_parameter_sets().len()
        );
        let through_entry = NaluEntryBox::parse_box(raw).expect("entry").expect("typed");
        assert_eq!(bytes_of(&through_entry), *raw);
    }
    let sizes: Vec<usize> = found.iter().map(|b| b.len()).collect();
    assert_eq!(sizes, [37, 59]);
    let second = ScalableConfigurationBox::parse(&found[1]).expect("svcC");
    assert_eq!(second.sequence_parameter_sets().len(), 2);
    assert_eq!(second.sequence_parameter_sets()[0].len(), 13);
}

#[test]
fn mvcc_on_the_conformance_mvc_file() {
    let Some(root) = fixtures::conformance("isobmff nalu_scalable") else {
        return;
    };
    let file = std::fs::read(root.join("data/file_features/published/nalu/mvc/DDF_10s_25fps.mp4"))
        .expect("mvc file");
    let found = boxes_in(&file, b"mvcC");
    assert_eq!(found.len(), 1);
    let parsed = ScalableConfigurationBox::parse(&found[0]).expect("mvcC");
    assert_eq!(bytes_of(&parsed), found[0]);
    assert_eq!(parsed.kind(), ScalableConfigKind::Mvc);
    assert_eq!(parsed.profile_indication(), 0x76);
    assert_eq!(parsed.level_indication(), 0x2A);
    assert!(parsed.complete_representation());
    assert_eq!(parsed.explicit_au_track(), Some(true));
    assert_eq!(parsed.length_size_minus_one(), 3);
    assert_eq!(parsed.sequence_parameter_sets().len(), 1);
    assert_eq!(parsed.sequence_parameter_sets()[0].len(), 17);
    assert_eq!(parsed.picture_parameter_sets()[0], [0x68, 0xEA, 0x43, 0x8B]);
}

#[test]
fn a_record_keeps_its_reserved_bits() {
    let mut raw = bytes_of(
        &ScalableConfigurationBox::new(
            ScalableConfigKind::Mvc,
            ScalableProfile::new(0x76, 0, 0x2A),
            false,
            3,
            vec![vec![1, 2, 3]],
            vec![],
        )
        .expect("mvcC"),
    );
    raw[8 + 4] = 0x30;
    raw[8 + 5] = 0x21;
    let parsed = ScalableConfigurationBox::parse(&raw).expect("mvcC");
    assert!(!parsed.complete_representation());
    assert_eq!(parsed.explicit_au_track(), Some(false));
    assert_eq!(parsed.length_size_minus_one(), 0);
    assert_eq!(parsed.flag_reserved(), 0x30);
    assert_eq!(parsed.sps_reserved(), 0x20);
    assert_eq!(bytes_of(&parsed), raw);
}

#[test]
fn a_record_that_overruns_is_refused() {
    let mut raw = bytes_of(
        &ScalableConfigurationBox::new(
            ScalableConfigKind::Svc,
            ScalableProfile::new(0x56, 0, 0x1F),
            true,
            3,
            vec![vec![1, 2, 3]],
            vec![vec![4]],
        )
        .expect("svcC"),
    );
    raw[8 + 7] = 0xFF;
    assert!(ScalableConfigurationBox::parse(&raw).is_err());
    assert!(
        ScalableConfigurationBox::new(
            ScalableConfigKind::Svc,
            ScalableProfile::new(0, 0, 0),
            true,
            3,
            vec![vec![]; 32],
            vec![]
        )
        .is_err()
    );
}

#[test]
fn priority_assignment_uris() {
    for kind in [PriorityAssignmentKind::Svc, PriorityAssignmentKind::Mvc] {
        let value = PriorityAssignmentBox::new(
            kind,
            vec!["http://example.org/a".to_string(), "urn:b".to_string()],
        )
        .expect("priority");
        let parsed = round_trip(&value);
        assert_eq!(parsed.uris(), ["http://example.org/a", "urn:b"]);
        assert_eq!(parsed.kind(), kind);
    }
    let mut raw = bytes_of(
        &PriorityAssignmentBox::new(PriorityAssignmentKind::Svc, vec!["a".into()]).expect("p"),
    );
    raw.pop();
    let shortened = u32::try_from(raw.len()).expect("len").to_be_bytes();
    raw[..4].copy_from_slice(&shortened);
    assert!(PriorityAssignmentBox::parse(&raw).is_err());
}

#[test]
fn view_identifier_round_trips_with_reserved_and_flags() {
    let mut view = ViewEntry::new(
        5,
        1,
        vec![{
            let mut r = ReferencedView::new(2, 0x3FF);
            r.reserved = 0x9;
            r
        }],
    );
    view.reserved1 = 0x2A;
    view.reserved2 = 0x15;
    view.texture_in_stream = true;
    view.depth_in_track = true;
    view.base_view_type = 2;
    let value = ViewIdentifierBox::new(1, 6, vec![view, ViewEntry::new(7, 0, vec![])]);
    let parsed = round_trip(&value);
    assert_eq!(parsed.views().len(), 2);
    assert!(parsed.views()[0].texture_in_stream && !parsed.views()[0].texture_in_track);
    assert_eq!(parsed.views()[0].reference_views[0].ref_view_id, 0x3FF);
}

#[test]
fn camera_parameters() {
    let p = |e, m| CameraParameter::new(e, m);
    let icam = IntrinsicCameraParametersBox::new(
        9,
        [10, 11, 12],
        [p(40, -5), p(41, 6)],
        [p(42, i64::MIN), p(43, i64::MAX)],
        p(63, 0),
    );
    let parsed = round_trip(&icam);
    assert_eq!(parsed.principal_point()[0].mantissa, i64::MIN);
    let rotation = [
        [p(1, 1), p(2, 2), p(3, 3)],
        [p(4, 4), p(5, 5), p(6, 6)],
        [p(7, 7), p(8, 8), p(9, 9)],
    ];
    let ecam = ExtrinsicCameraParametersBox::new(
        3,
        20,
        21,
        rotation,
        [p(10, -10), p(11, -11), p(12, -12)],
    );
    let parsed = round_trip(&ecam);
    assert_eq!(parsed.rotation()[1][2], p(6, 6));
    assert_eq!(parsed.translation()[1], p(11, -11));
    let raw = bytes_of(&ecam);
    assert_eq!(raw[8 + 4 + 2 + 2 + 9], 2);
    assert!(ExtrinsicCameraParametersBox::parse(&raw[..raw.len() - 1]).is_err());
}

#[test]
fn id_list_boxes() {
    round_trip(&SeiInformationBox::new(vec![1, 2], vec![3]));
    round_trip(&SubTrackTierBox::new(vec![1, 65535]));
    round_trip(&TileSubTrackGroupBox::new(vec![9]));
    round_trip(&MvcSubTrackMultiviewGroupBox::new(vec![u32::MAX, 0]));
    let mut view = MvcSubTrackView::new(0x3FF, 0xF);
    view.reserved = 3;
    let parsed = round_trip(&MvcSubTrackViewBox::new(vec![
        view,
        MvcSubTrackView::new(1, 2),
    ]));
    assert_eq!(parsed.items()[0].view_id, 0x3FF);
    let layer = SvcSubTrackLayer::new([7, 15, 5, 63], [3, 1, 2, 0]);
    let parsed = round_trip(&SvcSubTrackLayerBox::new(vec![layer]));
    assert_eq!(parsed.items()[0], layer);
    let raw = bytes_of(&parsed);
    assert_eq!(&raw[raw.len() - 3..], [0xFF, 0x7F, 0xD8]);
}

#[test]
fn a_hostile_item_count_is_refused() {
    let mut raw = bytes_of(&SubTrackTierBox::new(vec![1]));
    raw[12] = 0xFF;
    raw[13] = 0xFF;
    assert!(SubTrackTierBox::parse(&raw).is_err());
}

#[test]
fn iroi_forms() {
    let grid = round_trip(&IroiInfoBox::grid(4, 3));
    assert_eq!(
        grid.layout(),
        &IroiLayout::Grid {
            mb_width: 4,
            mb_height: 3
        }
    );
    let list = round_trip(&IroiInfoBox::regions(vec![
        IroiRegion::new(99, 2, 3),
        IroiRegion::new(5, 1, 1),
    ]));
    assert_eq!(list.iroi_type(), 1);
    let other = [0u8, 0, 0, 9, b'i', b'r', b'o', b'i', 0x80, 7];
    let mut raw = other.to_vec();
    raw[3] = u8::try_from(raw.len()).expect("len");
    let parsed = IroiInfoBox::parse(&raw).expect("iroi");
    assert_eq!(parsed.iroi_type(), 2);
    assert_eq!(bytes_of(&parsed), raw);
}

#[test]
fn sample_dependency_and_view_priority_run_to_the_end() {
    let sdep = round_trip(&SampleDependencyBox::new(vec![
        vec![-1, 0],
        vec![],
        vec![2],
    ]));
    assert_eq!(sdep.samples().len(), 3);
    let mut raw = bytes_of(&sdep);
    raw.push(0xAB);
    let grown = u32::try_from(raw.len()).expect("len").to_be_bytes();
    raw[..4].copy_from_slice(&grown);
    let parsed = SampleDependencyBox::parse(&raw).expect("sdep");
    assert_eq!(parsed.trailing(), [0xAB]);
    assert_eq!(bytes_of(&parsed), raw);

    let mut first = ViewPriority::new(0x3FF, 7);
    first.reserved = 0x3F;
    let vipr = round_trip(&ViewPriorityBox::new(vec![
        first,
        ViewPriority::new(2, u32::MAX),
    ]));
    assert_eq!(vipr.views()[0].reserved, 0x3F);
}

#[test]
fn group_relation_holds_its_attribute_box() {
    let mvra = MultiviewRelationAttributeBox::parse(&{
        let mut b = vec![0, 0, 0, 24, b'm', b'v', b'r', b'a', 0, 0, 0, 0, 0, 1];
        b.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2, 0, 0]);
        b
    })
    .expect("mvra");
    let value = MultiviewGroupRelationBox::new(vec![4, 5], mvra);
    let parsed = round_trip(&value);
    assert_eq!(parsed.multiview_group_ids(), [4, 5]);
}

#[test]
fn depth_resolution_with_and_without_the_grid_fields() {
    round_trip(&MvdDepthResolutionBox::new(640, 360, None));
    let value = MvdDepthResolutionBox::new(
        640,
        360,
        Some(DepthGridExtension::new(
            [1, 2],
            [3, 4],
            vec![
                {
                    let mut g = GridPosition::new(5, -3, 4);
                    g.reserved = 0x2A;
                    g
                },
                GridPosition::new(6, 0, 0),
            ],
        )),
    );
    let parsed = round_trip(&value);
    assert_eq!(parsed.extension().expect("grid").grid_positions.len(), 2);
}

#[test]
fn a_size_zero_attribute_box_keeps_its_header_form() {
    let mut bytes = vec![0, 0, 0, 0, b's', b'w', b't', b'c', 0, 0, 0, 0, 0, 0, 0, 0];
    bytes.extend_from_slice(&[0, 0, 0, 0, b'm', b'v', b'r', b'a', 0, 0, 0, 0, 0, 0, 0, 0]);
    let len = u32::try_from(bytes.len()).expect("small");
    bytes[..4].copy_from_slice(&len.to_be_bytes());
    let parsed = MultiviewGroupRelationBox::parse(&bytes).expect("parses");
    assert_eq!(parsed.relation_attributes_form(), HeaderForm::ToEnd);
    assert_eq!(bytes_of(&parsed), bytes);
}

/// Found by the `isobmff_registered_families` fuzz target: the `mvra` child
/// had `size == 0` and ran on into bytes its fields do not describe, which a
/// rewrite dropped and re-framed; they are carried now.
#[test]
fn a_swtc_whose_attribute_box_runs_into_stray_bytes_round_trips() {
    let bytes = [
        0x00, 0x00, 0x00, 0x6E, 0x73, 0x77, 0x74, 0x63, 0x47, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x6D, 0x76, 0x72, 0x61, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
        0x01, 0x00, 0x00, 0x06, 0x89, 0xFD, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x2B,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01, 0x00, 0x00, 0x06, 0x89, 0xFD, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x2B, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x89, 0xFD, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x0B, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x89, 0xFD, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x06, 0x89, 0xFD,
    ];
    let parsed = MultiviewGroupRelationBox::parse(&bytes).expect("parses");
    assert_eq!(bytes_of(&parsed), bytes);
}
