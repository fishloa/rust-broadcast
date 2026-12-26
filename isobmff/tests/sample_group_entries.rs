//! The ISO/IEC 14496-12:2026 §10.2 to §10.13 sample group description entries
//! and the §8.15.4.1 preselection group: typed parse and byte-exact write, a
//! body outside its clause staying `Unknown`, forged counts allocating
//! nothing, and the real files that carry them.

use broadcast_core::{Parse, Serialize};
use isobmff::error::Error;
use isobmff::image_groups::ImageGroupBody;
use isobmff::item::{EntityGroupType, GroupId};
use isobmff::sample_groups::{
    AlstSampleRate, AlternativeStartupEntry, EssentialDescriptionsHierarchyEntry,
    RashOperationPoint, RateShareEntry, SAPEntry, SgpdEntry, T35SampleGroupEntry,
    TemporalLevelEntry, VisualEdrapEntry, VisualRandomAccessEntry,
};

/// A per-thread live-allocation budget: a forged count that allocates in
/// proportion to it aborts the test instead of exhausting the host.
const ALLOC_BUDGET: usize = 64 << 20;
#[global_allocator]
static GLOBAL: test_alloc::ThreadCapped<ALLOC_BUDGET> = test_alloc::ThreadCapped::new();

fn bytes_of<T: Serialize<Error = Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let written = value.serialize_into(&mut out).expect("serialize");
    out.truncate(written);
    out
}

fn parse_sgpd(
    grouping_type: [u8; 4],
    entries: &[&[u8]],
) -> isobmff::sample_groups::SampleGroupDescriptionBox {
    let body_len: usize = entries.iter().map(|e| 4 + e.len()).sum();
    let total = 8 + 4 + 4 + 4 + 4 + body_len;
    let mut out = Vec::new();
    out.extend_from_slice(&(total as u32).to_be_bytes());
    out.extend_from_slice(b"sgpd");
    out.extend_from_slice(&[1u8, 0, 0, 0]);
    out.extend_from_slice(&grouping_type);
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for entry in entries {
        out.extend_from_slice(&(entry.len() as u32).to_be_bytes());
        out.extend_from_slice(entry);
    }
    let box_ = isobmff::sample_groups::SampleGroupDescriptionBox::parse(&out).expect("sgpd");
    assert_eq!(bytes_of(&box_), out, "sgpd round trip");
    box_
}

#[test]
fn rap_typed_from_hand_bytes_and_changed_field_changes_bytes() {
    let entry = VisualRandomAccessEntry::parse(&[0x85]).expect("rap");
    assert!(entry.num_leading_samples_known());
    assert_eq!(entry.num_leading_samples(), 5);
    assert_eq!(bytes_of(&entry), [0x85]);
    let changed = VisualRandomAccessEntry::new(true, 6);
    assert_ne!(bytes_of(&changed), bytes_of(&entry));
    assert_eq!(bytes_of(&changed), [0x86]);
    // Short or long body stays Unknown inside sgpd.
    let sgpd = parse_sgpd(*b"rap ", &[&[0x85], &[0x85, 0x00]]);
    assert!(matches!(sgpd.entries[0], SgpdEntry::Rap(_)));
    assert_eq!(sgpd.entries[1], SgpdEntry::Unknown(vec![0x85, 0x00]));
}

#[test]
fn tele_typed_from_hand_bytes_and_reserved_kept() {
    let entry = TemporalLevelEntry::parse(&[0x81]).expect("tele");
    assert!(entry.level_independently_decodable());
    assert_eq!(entry.reserved(), 1);
    assert_eq!(bytes_of(&entry), [0x81]);
    let res = TemporalLevelEntry::parse(&[0xFF]).expect("tele");
    assert_eq!(res.reserved(), 0x7F);
    assert_eq!(bytes_of(&res), [0xFF]);
    // Real conformance file sg-tl-st.mp4: sgpd v1 default_length 1, one
    // tele entry 0x80 (decodable, reserved 0).
    let real = TemporalLevelEntry::parse(&[0x80]).expect("tele");
    assert!(real.level_independently_decodable());
    assert_eq!(real.reserved(), 0);
    assert_eq!(bytes_of(&real), [0x80]);
}

#[test]
fn sap_typed_from_hand_bytes_and_reserved_kept() {
    let entry = SAPEntry::parse(&[0x21]).expect("sap");
    assert!(!entry.dependent_flag());
    assert_eq!(entry.reserved(), 2);
    assert_eq!(entry.sap_type(), 1);
    assert_eq!(bytes_of(&entry), [0x21]);
    let entry = SAPEntry::parse(&[0xB6]).expect("sap");
    assert!(entry.dependent_flag());
    assert_eq!(entry.reserved(), 3);
    assert_eq!(entry.sap_type(), 6);
    assert_eq!(bytes_of(&entry), [0xB6]);
    assert_ne!(
        bytes_of(&SAPEntry::new(true, 6)),
        bytes_of(&SAPEntry::new(true, 5))
    );
}

#[test]
fn edrp_typed_smallest_and_list() {
    let smallest = VisualEdrapEntry::parse(&[0x21, 0x00, 0x07]).expect("edrp");
    assert_eq!(smallest.edrap_type(), 1);
    assert_eq!(smallest.num_ref_sap_or_edrap_samples_minus1(), Some(0));
    assert_eq!(smallest.reserved(), 1);
    assert_eq!(smallest.ref_sap_or_edrap_idx_deltas(), &[7]);
    assert_eq!(bytes_of(&smallest), [0x21, 0x00, 0x07]);
    let list = VisualEdrapEntry::parse(&[0x49, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03]).expect("edrp");
    assert_eq!(list.edrap_type(), 2);
    assert_eq!(list.ref_sap_or_edrap_idx_deltas(), &[1, 2, 3]);
    assert_eq!(bytes_of(&list), [0x49, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03]);
    assert_ne!(
        bytes_of(&VisualEdrapEntry::new(2, vec![1, 2, 3]).unwrap()),
        bytes_of(&VisualEdrapEntry::new(2, vec![1, 2, 4]).unwrap())
    );
    assert_ne!(
        bytes_of(&VisualEdrapEntry::new(2, vec![1, 2, 3]).unwrap()),
        bytes_of(&VisualEdrapEntry::new(3, vec![1, 2, 3]).unwrap())
    );
}

#[test]
fn alst_typed_smallest_and_list() {
    let smallest = AlternativeStartupEntry::parse(&[0, 0, 0, 0]).expect("alst");
    assert_eq!(smallest.roll_count(), 0);
    assert_eq!(smallest.first_output_sample(), 0);
    assert!(smallest.sample_offsets().is_empty());
    assert_eq!(bytes_of(&smallest), [0, 0, 0, 0]);
    let list = AlternativeStartupEntry::parse(&[
        0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x20, 0x00, 0x01, 0x00,
        0x03, 0x00, 0x02, 0x00, 0x05,
    ])
    .expect("alst");
    assert_eq!(list.roll_count(), 2);
    assert_eq!(list.first_output_sample(), 1);
    assert_eq!(list.sample_offsets(), &[0x10, 0x20]);
    assert_eq!(
        list.sample_rates(),
        &[AlstSampleRate::new(1, 3), AlstSampleRate::new(2, 5)]
    );
    assert_eq!(list.body_len(), 20);
    assert_eq!(
        bytes_of(&list),
        [
            0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x20, 0x00, 0x01,
            0x00, 0x03, 0x00, 0x02, 0x00, 0x05
        ]
    );
    let changed = AlternativeStartupEntry::new(1, vec![0x10, 0x21], vec![]).unwrap();
    assert_ne!(bytes_of(&changed), bytes_of(&list));
    // A body whose rate list is not whole pairs stays Unknown inside sgpd.
    let sgpd = parse_sgpd(*b"alst", &[&[0, 0, 0, 0], &[0, 0, 0, 0, 0]]);
    assert!(matches!(sgpd.entries[0], SgpdEntry::Alst(_)));
    assert_eq!(sgpd.entries[1], SgpdEntry::Unknown(vec![0, 0, 0, 0, 0]));
}

#[test]
fn it35_typed_smallest_and_data() {
    let smallest = T35SampleGroupEntry::parse(&[0x00]).expect("it35");
    assert_eq!(
        (smallest.complete_message_flag(), smallest.reserved()),
        (false, 0)
    );
    assert!(smallest.itu_t_t35_data().is_empty());
    assert_eq!(bytes_of(&smallest), [0x00]);
    let data = T35SampleGroupEntry::parse(&[0x83, 0xB5, 0x00, 0x31, 0x47, 0x01]).expect("it35");
    assert!(data.complete_message_flag());
    assert_eq!(data.reserved(), 3);
    assert_eq!(data.itu_t_t35_data(), &[0xB5, 0x00, 0x31, 0x47, 0x01]);
    assert_eq!(bytes_of(&data), [0x83, 0xB5, 0x00, 0x31, 0x47, 0x01]);
    let changed = T35SampleGroupEntry::new(true, vec![0xB5, 0x00, 0x31, 0x47, 0x02]);
    assert_ne!(bytes_of(&changed), bytes_of(&data));
    assert!(T35SampleGroupEntry::parse(&[]).is_err());
}

#[test]
fn esgh_typed_smallest_and_list() {
    // One code (smallest: num_groupings at least 1; a list of 2 is the list).
    let one = EssentialDescriptionsHierarchyEntry::parse(&[0, 0, 0, 1, b's', b't', b's', b'd'])
        .expect("esgh");
    assert_eq!(one.num_groupings(), 1);
    assert_eq!(one.sample_group_description_types(), &[*b"stsd"]);
    assert_eq!(bytes_of(&one), [0, 0, 0, 1, b's', b't', b's', b'd']);
    let list = EssentialDescriptionsHierarchyEntry::parse(&[
        0, 0, 0, 2, b'c', b'e', b'n', b'c', b's', b't', b's', b'd',
    ])
    .expect("esgh");
    assert_eq!(list.num_groupings(), 2);
    assert_eq!(list.sample_group_description_types(), &[*b"cenc", *b"stsd"]);
    assert_eq!(
        bytes_of(&list),
        [0, 0, 0, 2, b'c', b'e', b'n', b'c', b's', b't', b's', b'd']
    );
    assert_ne!(
        bytes_of(&EssentialDescriptionsHierarchyEntry::new(vec![*b"cenc"])),
        bytes_of(&EssentialDescriptionsHierarchyEntry::new(vec![*b"stsd"]))
    );
}

#[test]
fn rash_typed_smallest_and_list() {
    let single = RateShareEntry::parse(&[
        0x00, 0x01, 0x00, 0x32, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x10, 0x80,
    ])
    .expect("rash");
    assert_eq!(single.operation_point_count, 1);
    assert_eq!(single.target_rate_share, Some(0x32));
    assert!(single.points.is_empty());
    assert_eq!(single.body_len(), 13);
    assert_eq!(
        bytes_of(&single),
        [
            0x00, 0x01, 0x00, 0x32, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x10, 0x80
        ]
    );
    let list = RateShareEntry::parse(&[
        0x00, 0x02, 0x00, 0x00, 0x00, 0x64, 0x00, 0x50, 0x00, 0x00, 0x00, 0xa0, 0x00, 0x8c, 0x00,
        0x00, 0x00, 0xe1, 0x00, 0x00, 0x00, 0x50, 0x01,
    ])
    .expect("rash");
    assert_eq!(list.operation_point_count, 2);
    assert_eq!(list.points.len(), 2);
    assert_eq!(list.points[0].available_bitrate, 0x64);
    assert_eq!(list.points[0].target_rate_share, 0x50);
    assert_eq!(list.points[1].available_bitrate, 0xa0);
    assert_eq!(list.points[1].target_rate_share, 0x8c);
    assert_eq!(list.maximum_bitrate, 0xe1);
    assert_eq!(list.minimum_bitrate, 0x50);
    assert_eq!(list.discard_priority, 1);
    assert_eq!(list.body_len(), 23);
    assert_ne!(
        bytes_of(&RateShareEntry::single(0x32, 0x80, 0x10, 0x80)),
        bytes_of(&RateShareEntry::single(0x33, 0x80, 0x10, 0x80))
    );
    let same = RateShareEntry::points(
        vec![
            RashOperationPoint::new(0x64, 0x50),
            RashOperationPoint::new(0xa0, 0x8c),
        ],
        0xe1,
        0x50,
        1,
    );
    assert_eq!(bytes_of(&same), bytes_of(&list));
    let changed = RateShareEntry::points(
        vec![
            RashOperationPoint::new(0x64, 0x50),
            RashOperationPoint::new(0xa0, 0x8d),
        ],
        0xe1,
        0x50,
        1,
    );
    assert_ne!(bytes_of(&changed), bytes_of(&list));
    // A body with the wrong length for its count or with trailing bytes stays
    // Unknown inside sgpd and never fails the box.
    let sgpd = parse_sgpd(
        *b"rash",
        &[
            &[
                0x00, 0x01, 0x00, 0x32, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x10, 0x80,
            ],
            &[0x00, 0x01, 0x00, 0x32],
        ],
    );
    assert!(matches!(sgpd.entries[0], SgpdEntry::Rash(_)));
    assert_eq!(
        sgpd.entries[1],
        SgpdEntry::Unknown(vec![0x00, 0x01, 0x00, 0x32])
    );
}

#[test]
fn sgpd_holding_two_variable_length_entries_per_type() {
    // Two entries of different lengths in one sgpd box for each type that is
    // variable-length.
    let alst = parse_sgpd(
        *b"alst",
        &[
            &[0, 0, 0, 0],
            &[
                0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x1b, 0x58, 0x00, 0x00, 0x00, 0x00,
            ],
        ],
    );
    assert!(matches!(alst.entries[0], SgpdEntry::Alst(_)));
    assert!(matches!(alst.entries[1], SgpdEntry::Alst(_)));
    let rash = parse_sgpd(
        *b"rash",
        &[
            &[
                0x00, 0x01, 0x00, 0x32, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x10, 0x80,
            ],
            &[
                0x00, 0x02, 0x00, 0x00, 0x00, 0x64, 0x00, 0x50, 0x00, 0x00, 0x00, 0xa0, 0x00, 0x8c,
                0x00, 0x00, 0x00, 0xe1, 0x00, 0x00, 0x00, 0x50, 0x01,
            ],
        ],
    );
    assert!(matches!(rash.entries[0], SgpdEntry::Rash(_)));
    assert!(matches!(rash.entries[1], SgpdEntry::Rash(_)));
    let esgh = parse_sgpd(
        *b"esgh",
        &[
            &[0, 0, 0, 1, b's', b't', b's', b'd'],
            &[0, 0, 0, 2, b'c', b'e', b'n', b'c', b's', b't', b's', b'd'],
        ],
    );
    assert!(matches!(esgh.entries[0], SgpdEntry::Esgh(_)));
    assert!(matches!(esgh.entries[1], SgpdEntry::Esgh(_)));
    let it35 = parse_sgpd(*b"it35", &[&[0x81, 0xB5], &[0x00, 0xB5, 0x00, 0x31, 0x47]]);
    assert!(matches!(it35.entries[0], SgpdEntry::It35(_)));
    assert!(matches!(it35.entries[1], SgpdEntry::It35(_)));
    let edrp = parse_sgpd(
        *b"edrp",
        &[
            &[0x21, 0x00, 0x07],
            &[0x49, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03],
        ],
    );
    assert!(matches!(edrp.entries[0], SgpdEntry::Edrp(_)));
    assert!(matches!(edrp.entries[1], SgpdEntry::Edrp(_)));
}

#[test]
fn forged_counts_allocate_nothing_and_stay_unknown() {
    // Each body has a forged count of 0xFFFFFFFF in a place where the bytes
    // that follow cannot hold it. The parser refuses the entry, so the sgpd
    // box keeps the raw bytes and allocates nothing proportional to the count.
    let bodies: [([u8; 4], Vec<Vec<u8>>); 5] = [
        (*b"alst", alloc_alst_forged()),
        (*b"rash", alloc_rash_forged()),
        (*b"esgh", alloc_esgh_forged()),
        (*b"edrp", alloc_edrp_forged()),
        (*b"rap ", alloc_rap_forged()),
    ];
    let bodies_len: usize = bodies
        .iter()
        .flat_map(|(_, b)| b.iter())
        .map(Vec::len)
        .sum();
    let before = test_alloc::ThreadCapped::<ALLOC_BUDGET>::live();
    test_alloc::ThreadCapped::<ALLOC_BUDGET>::reset_peak();
    for (code, forged) in &bodies {
        for body in forged {
            let sgpd = parse_sgpd(*code, &[body.as_slice()]);
            assert_eq!(sgpd.entries, vec![SgpdEntry::Unknown(body.clone())]);
        }
    }
    let peak = test_alloc::ThreadCapped::<ALLOC_BUDGET>::peak();
    // A count-driven allocation of 0xFFFFFFFF u32s would be 16 GiB; the whole
    // run stays far below a small multiple of the bytes parsed.
    assert!(
        peak - before < 16 * bodies_len,
        "forged counts allocated {} bytes for {bodies_len} input bytes",
        peak - before
    );
}

fn alloc_alst_forged() -> Vec<Vec<u8>> {
    vec![
        vec![0xFF, 0xFF, 0x00, 0x01],
        vec![0xFF, 0xFF, 0x00, 0x01, 0x00, 0x00],
    ]
}

fn alloc_rash_forged() -> Vec<Vec<u8>> {
    vec![
        vec![0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        vec![0x7F, 0xFF, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0],
    ]
}

fn alloc_esgh_forged() -> Vec<Vec<u8>> {
    vec![
        vec![0xFF, 0xFF, 0xFF, 0xFF, b'c', b'e', b'n', b'c'],
        vec![0x80, 0, 0, 0, b's', b't', b's', b'd'],
    ]
}

fn alloc_edrp_forged() -> Vec<Vec<u8>> {
    vec![vec![0x45, 0x00, 0x01], vec![0x49, 0x00, 0x01]]
}

fn alloc_rap_forged() -> Vec<Vec<u8>> {
    vec![vec![], vec![0x00, 0x00]]
}

#[test]
fn preselection_group_carries_options_and_child_boxes() {
    // §8.15.4.1.2: after the entity list, preselection_tag (utf8string),
    // selection_priority (u8) and interleaving_tag (utf8string) per flags,
    // then boxes. Hand-worked bytes:
    //   group_id 1, num_entities 2, entities 3 and 4,
    //   flags 0x002000 (selection_priority only), priority 5,
    //   one `kind` box (12 bytes) with body `x\0y\0`.
    let mut body_bytes = Vec::new();
    body_bytes.extend_from_slice(&[0, 0, 0, 1]);
    body_bytes.extend_from_slice(&[0, 0, 0, 2]);
    body_bytes.extend_from_slice(&[0, 0, 0, 3, 0, 0, 0, 4]);
    body_bytes.push(5);
    body_bytes.extend_from_slice(&[0, 0, 0, 12, b'k', b'i', b'n', b'd', b'x', 0, b'y', 0]);
    let total = 8 + 4 + body_bytes.len();
    let mut box_bytes = Vec::new();
    box_bytes.extend_from_slice(&(total as u32).to_be_bytes());
    box_bytes.extend_from_slice(b"prsl");
    box_bytes.extend_from_slice(&[0, 0x00, 0x20, 0x00]);
    box_bytes.extend_from_slice(&body_bytes);
    let parsed = isobmff::item::EntityToGroupBox::parse(&box_bytes).expect("prsl");
    assert_eq!(parsed.grouping_type(), EntityGroupType::Prsl);
    assert_eq!(parsed.group_id(), GroupId::new(1));
    assert_eq!(parsed.entity_ids(), &[3, 4]);
    let body = parsed.image_body().expect("typed body");
    let ImageGroupBody::Preselection(preselection) = &body else {
        panic!("expected Preselection, got {body:?}");
    };
    assert_eq!(preselection.selection_priority(), Some(5));
    assert_eq!(preselection.preselection_tag(), None);
    assert_eq!(preselection.interleaving_tag(), None);
    assert_eq!(preselection.boxes().len(), 1);
    assert_eq!(preselection.boxes()[0].box_type, *b"kind");
    assert_eq!(preselection.boxes()[0].data, b"x\0y\0".to_vec());
    assert_eq!(bytes_of(&parsed), box_bytes);

    // All three optional fields present, tags with NUL terminators.
    let all = isobmff::image_groups::PreselectionGroup::new()
        .with_preselection_tag(b"a".to_vec())
        .with_selection_priority(9)
        .with_interleaving_tag(Vec::new());
    let flags = all.flags();
    assert_eq!(flags, 0x007000);
    let mut trailing = vec![0u8; all.serialized_len()];
    let written = all.serialize_into(flags, &mut trailing).expect("write");
    trailing.truncate(written);
    // "a\0", priority 9, empty interleaving string "\0".
    assert_eq!(trailing, vec![b'a', 0, 9, 0]);
    let back = isobmff::image_groups::PreselectionGroup::parse(flags, &trailing).expect("parse");
    assert_eq!(back, all);
}

#[test]
fn preselection_group_flags_must_match_its_fields() {
    let group = isobmff::image_groups::PreselectionGroup::new().with_selection_priority(1);
    let mut buf = vec![0u8; 8];
    assert!(group.serialize_into(0, &mut buf).is_err());
    // An undefined flag bit is refused and does not make a typed body.
    assert!(isobmff::image_groups::PreselectionGroup::parse(0x000001, &[]).is_err());
    assert!(isobmff::image_groups::PreselectionGroup::parse(0x008000, &[]).is_err());
    // A string without its NUL terminator is refused.
    assert!(isobmff::image_groups::PreselectionGroup::parse(0x001000, b"abc").is_err());
    assert!(isobmff::image_groups::PreselectionGroup::parse(0x001000, b"abc\0").is_ok());
}

#[test]
fn real_files_carry_typed_entries_written_back_identical() {
    let mut found = 0usize;
    // The conformance suite files that carry these grouping types.
    if let Some(root) = test_fixtures::conformance("isobmff sample_group_entries") {
        for (rel, code, variant) in CONFORMANCE_FILES {
            let path = root.join(rel);
            let data = std::fs::read(&path).expect("read conformance file");
            let boxes = sgpd_boxes(&data, code);
            assert!(
                !boxes.is_empty(),
                "{rel} has no {code:?} sgpd (expected {variant})"
            );
            for bytes in boxes {
                let parsed =
                    isobmff::sample_groups::SampleGroupDescriptionBox::parse(&bytes).expect("sgpd");
                assert_eq!(bytes_of(&parsed), bytes, "{rel}");
                assert!(
                    parsed.entries.iter().all(|e| entry_is(e, code)),
                    "{rel}: entry not typed: {:?}",
                    parsed.entries
                );
                found += 1;
            }
        }
    }
    // Public fixtures with a `rap ` group.
    for rel in PUBLIC_RAP_FILES {
        let data = test_fixtures::read(rel);
        let boxes = sgpd_boxes(&data, b"rap ");
        assert!(!boxes.is_empty(), "{rel} has no rap sgpd");
        for bytes in boxes {
            let parsed =
                isobmff::sample_groups::SampleGroupDescriptionBox::parse(&bytes).expect("sgpd");
            assert_eq!(bytes_of(&parsed), bytes, "{rel}");
            assert!(
                parsed.entries.iter().all(|e| entry_is(e, b"rap ")),
                "{rel}: entry not typed: {:?}",
                parsed.entries
            );
            found += 1;
        }
    }
    // Private fixtures with a `rap ` group (skipped when private is absent).
    for rel in PRIVATE_RAP_FILES {
        let Some(path) = test_fixtures::private(rel) else {
            eprintln!("SKIP private fixture {rel}: private checkout absent");
            continue;
        };
        let data = std::fs::read(&path).expect("read private fixture");
        let boxes = sgpd_boxes(&data, b"rap ");
        assert!(!boxes.is_empty(), "{rel} has no rap sgpd");
        for bytes in boxes {
            let parsed =
                isobmff::sample_groups::SampleGroupDescriptionBox::parse(&bytes).expect("sgpd");
            assert_eq!(bytes_of(&parsed), bytes, "{rel}");
            assert!(
                parsed.entries.iter().all(|e| entry_is(e, b"rap ")),
                "{rel}: entry not typed: {:?}",
                parsed.entries
            );
            found += 1;
        }
    }
    assert!(found > 0, "no real file carried these grouping types");
}

const CONFORMANCE_FILES: [(&str, &[u8; 4], &str); 4] = [
    (
        "data/file_features/published/3gp/rs_example_r1.3gp",
        b"rash",
        "RateShareEntry",
    ),
    (
        "data/file_features/published/isobmff/17_negative_ctso.mp4",
        b"rap ",
        "VisualRandomAccessEntry",
    ),
    (
        "data/file_features/published/isobmff/sg-tl-st.mp4",
        b"tele",
        "TemporalLevelEntry",
    ),
    (
        "data/file_features/published/nalu/hevc/alst_hvc1.mp4",
        b"alst",
        "AlternativeStartupEntry",
    ),
];

const PRIVATE_RAP_FILES: [&str; 3] = [
    "video/hlg/sollevante-hlg-derived-1080p24-10s.mp4",
    "video/hdr10/meridian-hdr10-60f-hvc1-mdcv-clli.mp4",
    "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.mp4",
];

const PUBLIC_RAP_FILES: [&str; 2] = [
    "mp4/hevc-slice-headers/gp-cbcs-yuv444.mp4",
    "mp4/cenc-interop/gp-cbcs-hevc.mp4",
];

fn entry_is(entry: &SgpdEntry, code: &[u8; 4]) -> bool {
    match code {
        b"rap " => matches!(entry, SgpdEntry::Rap(_)),
        b"tele" => matches!(entry, SgpdEntry::Tele(_)),
        b"sap " => matches!(entry, SgpdEntry::Sap(_)),
        b"edrp" => matches!(entry, SgpdEntry::Edrp(_)),
        b"alst" => matches!(entry, SgpdEntry::Alst(_)),
        b"it35" => matches!(entry, SgpdEntry::It35(_)),
        b"esgh" => matches!(entry, SgpdEntry::Esgh(_)),
        b"rash" => matches!(entry, SgpdEntry::Rash(_)),
        _ => false,
    }
}

/// Every `sgpd` box of a file whose grouping_type is `code`, as raw bytes.
fn sgpd_boxes(data: &[u8], code: &[u8; 4]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    find_sgpd(data, code, &mut out);
    out
}

fn find_sgpd(data: &[u8], code: &[u8; 4], out: &mut Vec<Vec<u8>>) {
    for item in isobmff::BoxIter::new(data) {
        let Ok(item) = item else { break };
        match &item.four_cc() {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"mvex" | b"moof" | b"traf" => {
                find_sgpd(item.body, code, out);
            }
            b"stsd" => find_sgpd(&item.body[8..], code, out),
            b"sgpd" => {
                let b = item.bytes;
                if b.len() >= 16 && &b[12..16] == code {
                    out.push(b.to_vec());
                }
            }
            _ => {}
        }
    }
}

#[test]
fn preselection_group_built_from_fields_writes_its_flags_and_bytes() {
    let group = isobmff::image_groups::PreselectionGroup::new()
        .with_preselection_tag(b"p1".to_vec())
        .with_selection_priority(7);
    let box_ =
        isobmff::item::EntityToGroupBox::new(EntityGroupType::Prsl, GroupId::new(2), vec![5])
            .with_body(&ImageGroupBody::Preselection(group.clone()))
            .expect("body");
    let bytes = bytes_of(&box_);
    // 8 header + 4 FullBox + 4 group_id + 4 count + 4 entity + "p1\0" (3) + 7 (1)
    assert_eq!(bytes.len(), 28);
    // flags: preselection_tag_present 0x001000 | selection_priority_present 0x002000.
    assert_eq!(&bytes[9..12], &[0x00, 0x30, 0x00]);
    assert_eq!(&bytes[24..], b"p1\0\x07");
    let parsed = isobmff::item::EntityToGroupBox::parse(&bytes).expect("prsl");
    assert_eq!(bytes_of(&parsed), bytes);
    // Changing a field changes the bytes.
    let changed = isobmff::image_groups::PreselectionGroup::new()
        .with_preselection_tag(b"p1".to_vec())
        .with_selection_priority(8);
    let box2 =
        isobmff::item::EntityToGroupBox::new(EntityGroupType::Prsl, GroupId::new(2), vec![5])
            .with_body(&ImageGroupBody::Preselection(changed))
            .expect("body");
    assert_ne!(bytes_of(&box2), bytes);
}
