use super::*;

fn bytes_of<T: Serialize<Error = Error>>(value: &T) -> Vec<u8> {
    let mut out = alloc::vec![0u8; value.serialized_len()];
    let written = value.serialize_into(&mut out).unwrap();
    out.truncate(written);
    out
}

fn sgpd_box(grouping_type: u32, default_length: u32, entries: &[&[u8]]) -> Vec<u8> {
    let body_len: usize = entries.iter().map(|e| 4 + e.len()).sum();
    let total = 8 + 4 + 4 + 4 + 4 + body_len;
    let mut out = Vec::new();
    out.extend_from_slice(&(total as u32).to_be_bytes());
    out.extend_from_slice(b"sgpd");
    out.extend_from_slice(&[1u8, 0, 0, 0]);
    out.extend_from_slice(&grouping_type.to_be_bytes());
    out.extend_from_slice(&default_length.to_be_bytes());
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for entry in entries {
        out.extend_from_slice(&(entry.len() as u32).to_be_bytes());
        out.extend_from_slice(entry);
    }
    out
}

#[test]
fn rap_entry_reads_and_writes_its_two_fields() {
    // 10.4.2: known(1) + num_leading_samples(7). 0x85 = known=1, count=5.
    let entry = VisualRandomAccessEntry::parse(&[0x85]).unwrap();
    assert!(entry.num_leading_samples_known());
    assert_eq!(entry.num_leading_samples(), 5);
    assert_eq!(bytes_of(&entry), vec![0x85]);
    // 0x7F = known=0, count=127; 0x00 = known=0, count=0.
    let entry = VisualRandomAccessEntry::parse(&[0x7F]).unwrap();
    assert!(!entry.num_leading_samples_known());
    assert_eq!(entry.num_leading_samples(), 127);
    assert_eq!(bytes_of(&entry), vec![0x7F]);
    assert_eq!(bytes_of(&VisualRandomAccessEntry::new(true, 5)), vec![0x85]);
    // Changing a field changes the byte.
    assert_eq!(bytes_of(&VisualRandomAccessEntry::new(true, 6)), vec![0x86]);
    // Wrong width stays Unknown.
    assert!(VisualRandomAccessEntry::parse(&[]).is_err());
    assert!(VisualRandomAccessEntry::parse(&[0x00, 0x00]).is_err());
    assert_eq!(typed_entry(GROUPING_TYPE_RAP, &[0x85, 0x00]), None);
}

#[test]
fn tele_entry_keeps_its_reserved_bits() {
    // 10.5.2: level_independently_decodable(1) + reserved(7).
    let entry = TemporalLevelEntry::parse(&[0x81]).unwrap();
    assert!(entry.level_independently_decodable());
    assert_eq!(entry.reserved(), 1);
    assert_eq!(bytes_of(&entry), vec![0x81]);
    let zero = TemporalLevelEntry::parse(&[0x00]).unwrap();
    assert!(!zero.level_independently_decodable());
    assert_eq!(zero.reserved(), 0);
    assert_eq!(bytes_of(&zero), vec![0x00]);
    // A reserved bit set comes back as read.
    let reserved = TemporalLevelEntry::parse(&[0xFF]).unwrap();
    assert_eq!(reserved.reserved(), 0x7F);
    assert_eq!(bytes_of(&reserved), vec![0xFF]);
    assert_eq!(
        bytes_of(&TemporalLevelEntry::new(true).with_reserved(3)),
        vec![0x83]
    );
    assert!(TemporalLevelEntry::parse(&[]).is_err());
    assert!(TemporalLevelEntry::parse(&[0, 0]).is_err());
}

#[test]
fn sap_entry_keeps_its_reserved_bits() {
    // 10.6.2: dependent_flag(1) + reserved(3) + SAP_type(4).
    // 0x21 = dependent=0, reserved=2, sap_type=1.
    let entry = SAPEntry::parse(&[0x21]).unwrap();
    assert!(!entry.dependent_flag());
    assert_eq!(entry.reserved(), 2);
    assert_eq!(entry.sap_type(), 1);
    assert_eq!(bytes_of(&entry), vec![0x21]);
    // 0xB6 = dependent=1, reserved=3, sap_type=6. Reserved is allowed and kept.
    let entry = SAPEntry::parse(&[0xB6]).unwrap();
    assert!(entry.dependent_flag());
    assert_eq!(entry.reserved(), 3);
    assert_eq!(entry.sap_type(), 6);
    assert_eq!(bytes_of(&entry), vec![0xB6]);
    assert_eq!(bytes_of(&SAPEntry::new(true, 4)), vec![0x84]);
    assert_eq!(
        bytes_of(&SAPEntry::new(true, 4).with_reserved(3)),
        vec![0xB4]
    );
    assert!(SAPEntry::parse(&[]).is_err());
    assert!(SAPEntry::parse(&[0, 0]).is_err());
}

#[test]
fn edrp_entry_reads_its_delta_list_and_checks_length() {
    // 10.11.2: edrap_type(3) + num_ref_minus1(3) + reserved(2), then
    // num_ref_minus1 + 1 u16 deltas.
    // 0x49 = type 2, num_ref_minus1 = 2 (three deltas), reserved = 1.
    let entry = VisualEdrapEntry::parse(&[0x49, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03]).unwrap();
    assert_eq!(entry.edrap_type(), 2);
    assert_eq!(entry.num_ref_sap_or_edrap_samples_minus1(), Some(2));
    assert_eq!(entry.reserved(), 1);
    assert_eq!(entry.ref_sap_or_edrap_idx_deltas(), &[1, 2, 3]);
    assert_eq!(entry.body_len(), 7);
    assert_eq!(
        bytes_of(&entry),
        vec![0x49, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03]
    );
    // Smallest: 0x21 = type 1, num_ref_minus1 = 0 (one delta), reserved = 1.
    let entry = VisualEdrapEntry::parse(&[0x21, 0x00, 0x07]).unwrap();
    assert_eq!(entry.edrap_type(), 1);
    assert_eq!(entry.ref_sap_or_edrap_idx_deltas(), &[7]);
    assert_eq!(bytes_of(&entry), vec![0x21, 0x00, 0x07]);
    assert_eq!(
        bytes_of(&VisualEdrapEntry::new(3, alloc::vec![0x0005, 0x0009]).unwrap()),
        vec![0x64, 0x00, 0x05, 0x00, 0x09]
    );
    // A body whose length does not match the count is not this entry.
    assert!(VisualEdrapEntry::parse(&[0x49, 0, 1, 0, 2]).is_err());
    assert!(VisualEdrapEntry::parse(&[0x01, 0, 1, 0, 2]).is_err());
    assert!(VisualEdrapEntry::parse(&[]).is_err());
}

#[test]
fn alst_entry_reads_offsets_and_rate_pieces() {
    // 10.3.2: roll_count(16), first_output_sample(16), roll_count u32
    // sample_offset, then (num_output_samples u16, num_total_samples u16)
    // pairs to the end.
    let entry = AlternativeStartupEntry::parse(&[
        0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x20, 0x00, 0x01, 0x00,
        0x03, 0x00, 0x02, 0x00, 0x05,
    ])
    .unwrap();
    assert_eq!(entry.roll_count(), 2);
    assert_eq!(entry.first_output_sample(), 1);
    assert_eq!(entry.sample_offsets(), &[0x10, 0x20]);
    assert_eq!(entry.sample_rates().len(), 2);
    assert_eq!(entry.sample_rates()[0].num_output_samples(), 1);
    assert_eq!(entry.sample_rates()[0].num_total_samples(), 3);
    assert_eq!(entry.sample_rates()[1].num_output_samples(), 2);
    assert_eq!(entry.sample_rates()[1].num_total_samples(), 5);
    assert_eq!(
        bytes_of(&entry),
        vec![
            0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x20, 0x00, 0x01,
            0x00, 0x03, 0x00, 0x02, 0x00, 0x05
        ]
    );
    // Smallest: roll_count 0, no offsets, no rate pairs (4 bytes).
    let smallest = AlternativeStartupEntry::parse(&[0x00, 0x00, 0x00, 0x00]).unwrap();
    assert_eq!(smallest.roll_count(), 0);
    assert!(smallest.sample_offsets().is_empty());
    assert!(smallest.sample_rates().is_empty());
    assert_eq!(bytes_of(&smallest), vec![0x00, 0x00, 0x00, 0x00]);
    // The real conformance file alst_hvc1.mp4: roll_count 2, offsets
    // 0x1b58 and 0, no rate pairs (12 bytes, default_length 12).
    let real = AlternativeStartupEntry::parse(&[
        0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x1b, 0x58, 0x00, 0x00, 0x00, 0x00,
    ])
    .unwrap();
    assert_eq!(real.roll_count(), 2);
    assert_eq!(real.first_output_sample(), 1);
    assert_eq!(real.sample_offsets(), &[0x1b58, 0]);
    assert!(real.sample_rates().is_empty());
    assert_eq!(
        bytes_of(&real),
        vec![
            0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x1b, 0x58, 0x00, 0x00, 0x00, 0x00
        ]
    );
    // A rate list that is not whole pairs is not this entry.
    assert!(AlternativeStartupEntry::parse(&[0, 0, 0, 0, 0]).is_err());
    // A forged roll_count allocates nothing and is refused.
    let forged = [0xFF, 0xFF, 0x00, 0x01];
    match AlternativeStartupEntry::parse(&forged) {
        Err(Error::BufferTooShort(_)) => {}
        other => panic!("expected BufferTooShort, got {other:?}"),
    }
}

#[test]
fn esgh_entry_reads_its_grouping_list() {
    // 10.12.2: num_groupings(32), then u32 four-CC codes.
    let entry = EssentialDescriptionsHierarchyEntry::parse(&[
        0x00, 0x00, 0x00, 0x02, b'c', b'e', b'n', b'c', b's', b't', b's', b'd',
    ])
    .unwrap();
    assert_eq!(entry.num_groupings(), 2);
    assert_eq!(
        entry.sample_group_description_types(),
        &[*b"cenc", *b"stsd"]
    );
    assert_eq!(
        bytes_of(&entry),
        vec![0, 0, 0, 2, b'c', b'e', b'n', b'c', b's', b't', b's', b'd']
    );
    // One code.
    let one =
        EssentialDescriptionsHierarchyEntry::parse(&[0, 0, 0, 1, b's', b't', b's', b'd']).unwrap();
    assert_eq!(one.num_groupings(), 1);
    assert_eq!(bytes_of(&one), vec![0, 0, 0, 1, b's', b't', b's', b'd']);
    // A forged count is refused by the length check.
    assert!(
        EssentialDescriptionsHierarchyEntry::parse(&[
            0xFF, 0xFF, 0xFF, 0xFF, b'c', b'e', b'n', b'c'
        ])
        .is_err()
    );
    // Trailing bytes after the list are not this entry.
    assert!(
        EssentialDescriptionsHierarchyEntry::parse(&[0, 0, 0, 1, b's', b't', b's', b'd', 0])
            .is_err()
    );
}

#[test]
fn it35_entry_reads_flag_reserved_and_data() {
    // 10.13.2: complete_message_flag(1) + reserved(7), then data to the end.
    let entry = T35SampleGroupEntry::parse(&[0x81, 0xB5, 0x00, 0x31, 0x47, 0x01]).unwrap();
    assert!(entry.complete_message_flag());
    assert_eq!(entry.reserved(), 1);
    assert_eq!(entry.itu_t_t35_data(), &[0xB5, 0x00, 0x31, 0x47, 0x01]);
    assert_eq!(bytes_of(&entry), vec![0x81, 0xB5, 0x00, 0x31, 0x47, 0x01]);
    // Smallest: one header byte, empty data.
    let empty = T35SampleGroupEntry::parse(&[0x00]).unwrap();
    assert!(!empty.complete_message_flag());
    assert_eq!(empty.reserved(), 0);
    assert!(empty.itu_t_t35_data().is_empty());
    assert_eq!(bytes_of(&empty), vec![0x00]);
    // Two different reserved runs and two data lengths.
    let other = T35SampleGroupEntry::parse(&[0x7E, 0xAA, 0xBB]).unwrap();
    assert!(!other.complete_message_flag());
    assert_eq!(other.reserved(), 0x7E);
    assert_eq!(bytes_of(&other), vec![0x7E, 0xAA, 0xBB]);
    assert!(T35SampleGroupEntry::parse(&[]).is_err());
}

#[test]
fn rash_entry_reads_single_and_multi_point() {
    // 10.2.2.2: operation_point_count(16); if 1, target_rate_share(16);
    // else that many (available_bitrate u32, target_rate_share u16);
    // maximum_bitrate(32), minimum_bitrate(32), discard_priority(8).
    // Real rs_example_r1.3gp: two points 0x64/0x50 and 0xa0/0x8c,
    // maximum 0xe1, minimum 0x50, discard 0x01 (23 bytes).
    let entry = RateShareEntry::parse(&[
        0x00, 0x02, 0x00, 0x00, 0x00, 0x64, 0x00, 0x50, 0x00, 0x00, 0x00, 0xa0, 0x00, 0x8c, 0x00,
        0x00, 0x00, 0xe1, 0x00, 0x00, 0x00, 0x50, 0x01,
    ])
    .unwrap();
    assert_eq!(entry.operation_point_count, 2);
    assert_eq!(entry.target_rate_share, None);
    assert_eq!(entry.points.len(), 2);
    assert_eq!(entry.points[0].available_bitrate, 0x64);
    assert_eq!(entry.points[0].target_rate_share, 0x50);
    assert_eq!(entry.points[1].available_bitrate, 0xa0);
    assert_eq!(entry.points[1].target_rate_share, 0x8c);
    assert_eq!(entry.maximum_bitrate, 0xe1);
    assert_eq!(entry.minimum_bitrate, 0x50);
    assert_eq!(entry.discard_priority, 1);
    assert_eq!(entry.body_len(), 23);
    assert_eq!(
        bytes_of(&entry),
        vec![
            0x00, 0x02, 0x00, 0x00, 0x00, 0x64, 0x00, 0x50, 0x00, 0x00, 0x00, 0xa0, 0x00, 0x8c,
            0x00, 0x00, 0x00, 0xe1, 0x00, 0x00, 0x00, 0x50, 0x01
        ]
    );
    // Smallest: one point (8-byte fixed part: 2+2+4+4+1 = 13 bytes).
    let single = RateShareEntry::parse(&[
        0x00, 0x01, 0x00, 0x32, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x10, 0x80,
    ])
    .unwrap();
    assert_eq!(single.operation_point_count, 1);
    assert_eq!(single.target_rate_share, Some(0x32));
    assert!(single.points.is_empty());
    assert_eq!(single.maximum_bitrate, 0x80);
    assert_eq!(single.minimum_bitrate, 0x10);
    assert_eq!(single.discard_priority, 0x80);
    assert_eq!(single.body_len(), 13);
    assert_eq!(
        bytes_of(&RateShareEntry::single(0x32, 0x80, 0x10, 0x80)),
        vec![
            0x00, 0x01, 0x00, 0x32, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x10, 0x80
        ]
    );
    // A zero point count is not valid.
    assert!(RateShareEntry::parse(&[0; 13]).is_err());
    // A forged multi-point count is refused before any loop.
    assert!(RateShareEntry::parse(&[0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]).is_err());
    // Trailing bytes are refused.
    let mut extra = vec![0x00, 0x01, 0x00, 0x32, 0, 0, 0, 0x80, 0, 0, 0, 0x10, 0x80];
    extra.push(0);
    assert!(RateShareEntry::parse(&extra).is_err());
}

#[test]
fn sgpd_box_holds_two_variable_length_rap_entries() {
    // Two rap entries with different values and lengths: `0x85` and
    // `0x0A 0x7F` (the second is 2 bytes, so variable length, per-entry
    // description_length, default_length 0).
    let bytes = sgpd_box(GROUPING_TYPE_RAP, 0, &[&[0x85], &[0x0A, 0x7F]]);
    let parsed = SampleGroupDescriptionBox::parse(&bytes).unwrap();
    assert_eq!(parsed.grouping_type, GROUPING_TYPE_RAP);
    assert_eq!(parsed.entries.len(), 2);
    assert_eq!(
        parsed.entries[0],
        SgpdEntry::Rap(VisualRandomAccessEntry::new(true, 5))
    );
    assert_eq!(
        parsed.entries[1],
        SgpdEntry::Unknown(alloc::vec![0x0A, 0x7F])
    );
    let again = bytes_of(&parsed);
    assert_eq!(again, bytes);
}

#[test]
fn sgpd_box_holds_two_variable_length_alst_entries() {
    // Two alst entries of different lengths: one with roll_count 0 (4 bytes),
    // one with roll_count 2 (12 bytes).
    let first = [0x00, 0x00, 0x00, 0x00];
    let second = [
        0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x1b, 0x58, 0x00, 0x00, 0x00, 0x00,
    ];
    let bytes = sgpd_box(GROUPING_TYPE_ALST, 0, &[&first, &second]);
    let parsed = SampleGroupDescriptionBox::parse(&bytes).unwrap();
    assert_eq!(parsed.entries.len(), 2);
    let SgpdEntry::Alst(one) = &parsed.entries[0] else {
        panic!("expected Alst, got {:?}", parsed.entries[0]);
    };
    assert_eq!(one.roll_count(), 0);
    let SgpdEntry::Alst(two) = &parsed.entries[1] else {
        panic!("expected Alst, got {:?}", parsed.entries[1]);
    };
    assert_eq!(two.roll_count(), 2);
    assert_eq!(two.sample_offsets(), &[0x1b58, 0]);
    assert_eq!(bytes_of(&parsed), bytes);
}

#[test]
fn sgpd_box_holds_two_esgh_entries_of_different_length() {
    let one = [0x00, 0x00, 0x00, 0x01, b's', b't', b's', b'd'];
    let two = [
        0x00, 0x00, 0x00, 0x02, b'c', b'e', b'n', b'c', b's', b't', b's', b'd',
    ];
    let bytes = sgpd_box(GROUPING_TYPE_ESGH, 0, &[&one, &two]);
    let parsed = SampleGroupDescriptionBox::parse(&bytes).unwrap();
    assert_eq!(parsed.entries.len(), 2);
    let SgpdEntry::Esgh(a) = &parsed.entries[0] else {
        panic!("expected Esgh");
    };
    assert_eq!(a.sample_group_description_types(), &[*b"stsd"]);
    let SgpdEntry::Esgh(b) = &parsed.entries[1] else {
        panic!("expected Esgh");
    };
    assert_eq!(b.sample_group_description_types(), &[*b"cenc", *b"stsd"]);
    assert_eq!(bytes_of(&parsed), bytes);
}

#[test]
fn sgpd_box_holds_two_rash_entries_of_different_length() {
    let single = [
        0x00, 0x01, 0x00, 0x32, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, 0x10, 0x80,
    ];
    let multi = [
        0x00, 0x02, 0x00, 0x00, 0x00, 0x64, 0x00, 0x50, 0x00, 0x00, 0x00, 0xa0, 0x00, 0x8c, 0x00,
        0x00, 0x00, 0xe1, 0x00, 0x00, 0x00, 0x50, 0x01,
    ];
    let bytes = sgpd_box(GROUPING_TYPE_RASH, 0, &[&single, &multi]);
    let parsed = SampleGroupDescriptionBox::parse(&bytes).unwrap();
    assert_eq!(parsed.entries.len(), 2);
    let SgpdEntry::Rash(a) = &parsed.entries[0] else {
        panic!("expected Rash");
    };
    assert_eq!(a.operation_point_count, 1);
    let SgpdEntry::Rash(b) = &parsed.entries[1] else {
        panic!("expected Rash");
    };
    assert_eq!(b.operation_point_count, 2);
    assert_eq!(bytes_of(&parsed), bytes);
}

#[test]
fn sgpd_box_holds_two_it35_entries_of_different_length() {
    let one = [0x81, 0xB5, 0x00, 0x31];
    let two = [0x00, 0xB5, 0x00, 0x31, 0x47, 0x01];
    let bytes = sgpd_box(GROUPING_TYPE_IT35, 0, &[&one, &two]);
    let parsed = SampleGroupDescriptionBox::parse(&bytes).unwrap();
    assert_eq!(parsed.entries.len(), 2);
    let SgpdEntry::It35(a) = &parsed.entries[0] else {
        panic!("expected It35");
    };
    assert!(a.complete_message_flag());
    assert_eq!(a.itu_t_t35_data(), &[0xB5, 0x00, 0x31]);
    let SgpdEntry::It35(b) = &parsed.entries[1] else {
        panic!("expected It35");
    };
    assert_eq!(b.reserved(), 0);
    assert_eq!(b.itu_t_t35_data(), &[0xB5, 0x00, 0x31, 0x47, 0x01]);
    assert_eq!(bytes_of(&parsed), bytes);
}

#[test]
fn sgpd_box_holds_two_edrp_entries_of_different_length() {
    let one = [0x21, 0x00, 0x07];
    let two = [0x49, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03];
    let bytes = sgpd_box(GROUPING_TYPE_EDRP, 0, &[&one, &two]);
    let parsed = SampleGroupDescriptionBox::parse(&bytes).unwrap();
    assert_eq!(parsed.entries.len(), 2);
    let SgpdEntry::Edrp(a) = &parsed.entries[0] else {
        panic!("expected Edrp");
    };
    assert_eq!(a.ref_sap_or_edrap_idx_deltas(), &[7]);
    let SgpdEntry::Edrp(b) = &parsed.entries[1] else {
        panic!("expected Edrp");
    };
    assert_eq!(b.ref_sap_or_edrap_idx_deltas(), &[1, 2, 3]);
    assert_eq!(bytes_of(&parsed), bytes);
}

#[test]
fn sgpd_box_holds_two_tele_and_sap_entries_of_different_length() {
    let bytes = sgpd_box(GROUPING_TYPE_TELE, 0, &[&[0x80], &[0x00]]);
    let parsed = SampleGroupDescriptionBox::parse(&bytes).unwrap();
    assert_eq!(
        parsed.entries,
        alloc::vec![
            SgpdEntry::Tele(TemporalLevelEntry::parse(&[0x80]).unwrap()),
            SgpdEntry::Tele(TemporalLevelEntry::parse(&[0x00]).unwrap())
        ]
    );
    assert_eq!(bytes_of(&parsed), bytes);

    // Two sap entries, the second with reserved bits set.
    let bytes = sgpd_box(GROUPING_TYPE_SAP, 0, &[&[0x21], &[0xB6]]);
    let parsed = SampleGroupDescriptionBox::parse(&bytes).unwrap();
    assert_eq!(parsed.entries.len(), 2);
    assert_eq!(
        parsed.entries[0],
        SgpdEntry::Sap(SAPEntry::new(false, 1).with_reserved(2))
    );
    assert_eq!(
        parsed.entries[1],
        SgpdEntry::Sap(SAPEntry::new(true, 6).with_reserved(3))
    );
    assert_eq!(bytes_of(&parsed), bytes);
}
