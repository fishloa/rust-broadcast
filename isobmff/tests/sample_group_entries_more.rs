//! The sample group description entries of ISO/IEC 14496-12:2026 (§10.7 to
//! §10.10), ISO/IEC 14496-15:2017 (5.4.7.2 to Annex B.5.2), the AV1 ISOBMFF
//! binding (2.5 to 2.8) and ETSI TS 126 244 (9.2.1, 9.2.2): typed parse and
//! byte-exact write, a body outside its clause staying `Unknown`, forged
//! counts allocating nothing, and the real files that carry them.
//!
//! Expected bytes are worked out by hand from the clause
//! (`private/specs/iso_iec_14496-15_nal_file_format_2017.pdf` read from the
//! rendered pages, and the 14496-12:2026 transcription) or taken from a real
//! file.

use broadcast_core::{Parse, Serialize};
use isobmff::error::Error;
use isobmff::sample_groups::*;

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

/// One `sgpd` version 1 box with per-entry lengths.
fn sgpd_box(grouping_type: [u8; 4], entries: &[&[u8]]) -> Vec<u8> {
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
    out
}

fn parse_sgpd(grouping_type: [u8; 4], entries: &[&[u8]]) -> SampleGroupDescriptionBox {
    let out = sgpd_box(grouping_type, entries);
    let box_ = SampleGroupDescriptionBox::parse(&out).expect("sgpd");
    assert_eq!(bytes_of(&box_), out, "sgpd round trip");
    box_
}

#[test]
fn drap_smallest_and_reserved_kept() {
    // 10.8.2: DRAP_type(3) + reserved(29) in a u32. 0x20000001 =
    // DRAP_type 1, reserved 0x04000000... compute by hand: type 1 << 29 =
    // 0x2000_0000, plus reserved 1 = 0x2000_0001.
    let entry = VisualDrapEntry::parse(&[0x20, 0x00, 0x00, 0x01]).expect("drap");
    assert_eq!(entry.drap_type(), 1);
    assert_eq!(entry.reserved(), 1);
    assert_eq!(bytes_of(&entry), [0x20, 0x00, 0x00, 0x01]);
    // DRAP_type 3, all reserved bits set: 0x7FFF_FFFF.
    let all = VisualDrapEntry::parse(&[0x7F, 0xFF, 0xFF, 0xFF]).expect("drap");
    assert_eq!(all.drap_type(), 3);
    assert_eq!(all.reserved(), 0x1FFF_FFFF);
    assert_eq!(bytes_of(&all), [0x7F, 0xFF, 0xFF, 0xFF]);
    assert_ne!(
        bytes_of(&VisualDrapEntry::new(1)),
        bytes_of(&VisualDrapEntry::new(2))
    );
    // Wrong length stays Unknown inside sgpd.
    let sgpd = parse_sgpd(*b"drap", &[&[0x20, 0x00, 0x00, 0x01], &[0x20, 0x00]]);
    assert!(matches!(sgpd.entries[0], SgpdEntry::Drap(_)));
    assert_eq!(sgpd.entries[1], SgpdEntry::Unknown(vec![0x20, 0x00]));
}

#[test]
fn pasr_smallest_and_changes() {
    // 10.9.2: hSpacing(32) + vSpacing(32). 4:3 is hSpacing 4, vSpacing 3.
    let entry = PixelAspectRatioEntry::parse(&[0, 0, 0, 4, 0, 0, 0, 3]).expect("pasr");
    assert_eq!(entry.h_spacing(), 4);
    assert_eq!(entry.v_spacing(), 3);
    assert_eq!(bytes_of(&entry), [0, 0, 0, 4, 0, 0, 0, 3]);
    assert_eq!(
        entry.pixel_aspect_ratio(),
        isobmff::visual_ext::PixelAspectRatioBox {
            h_spacing: 4,
            v_spacing: 3
        }
    );
    assert_ne!(
        bytes_of(&PixelAspectRatioEntry::new(4, 3)),
        bytes_of(&PixelAspectRatioEntry::new(16, 15))
    );
    let sgpd = parse_sgpd(*b"pasr", &[&[0, 0, 0, 4, 0, 0, 0, 3], &[0, 0, 0, 4]]);
    assert!(matches!(sgpd.entries[0], SgpdEntry::Pasr(_)));
    assert_eq!(sgpd.entries[1], SgpdEntry::Unknown(vec![0, 0, 0, 4]));
}

#[test]
fn casg_smallest_and_changes() {
    // 10.10.2: eight signed int(32). Width 16/1, height 9/1, offsets
    // -1/2 and 1/2.
    let mut body = Vec::new();
    for v in [16i32, 1, 9, 1, -1, 2, 1, 2] {
        body.extend_from_slice(&v.to_be_bytes());
    }
    let entry = CleanApertureEntry::parse(&body).expect("casg");
    assert_eq!(entry.clean_aperture_width_n(), 16);
    assert_eq!(entry.clean_aperture_width_d(), 1);
    assert_eq!(entry.clean_aperture_height_n(), 9);
    assert_eq!(entry.clean_aperture_height_d(), 1);
    assert_eq!(entry.horiz_off_n(), -1);
    assert_eq!(entry.horiz_off_d(), 2);
    assert_eq!(entry.vert_off_n(), 1);
    assert_eq!(entry.vert_off_d(), 2);
    assert_eq!(bytes_of(&entry), body);
    let box_ = entry.clean_aperture();
    assert_eq!(box_.horiz_off_n, -1);
    assert_ne!(
        bytes_of(&CleanApertureEntry::new(16, 1, 9, 1, -1, 2, 1, 2)),
        bytes_of(&CleanApertureEntry::new(16, 1, 9, 1, -1, 3, 1, 2))
    );
    let sgpd = parse_sgpd(*b"casg", &[&body[..], &body[..31]]);
    assert!(matches!(sgpd.entries[0], SgpdEntry::Casg(_)));
    assert_eq!(sgpd.entries[1], SgpdEntry::Unknown(body[..31].to_vec()));
}

#[test]
fn stmi_smallest_and_list() {
    // 10.7.2: meta_box_handler_type(32), num_items(32), item_id[]. Handler
    // type 'mdta', one item 5.
    let one = SampleToMetadataItemEntry::parse(&[0x6d, 0x64, 0x74, 0x61, 0, 0, 0, 1, 0, 0, 0, 5])
        .expect("stmi");
    assert_eq!(one.meta_box_handler_type(), u32::from_be_bytes(*b"mdta"));
    assert_eq!(one.num_items(), 1);
    assert_eq!(one.item_ids(), &[5]);
    assert_eq!(bytes_of(&one).len(), 12);
    let list = SampleToMetadataItemEntry::parse(&[
        0x6d, 0x64, 0x74, 0x61, 0, 0, 0, 3, 0, 0, 0, 2, 0, 0, 0, 7, 0, 0, 0, 9,
    ])
    .expect("stmi");
    assert_eq!(list.num_items(), 3);
    assert_eq!(list.item_ids(), &[2, 7, 9]);
    assert_ne!(
        bytes_of(
            &SampleToMetadataItemEntry::new(u32::from_be_bytes(*b"mdta"), vec![2, 7, 9]).unwrap()
        ),
        bytes_of(
            &SampleToMetadataItemEntry::new(u32::from_be_bytes(*b"mdta"), vec![2, 7, 8]).unwrap()
        )
    );
    let sgpd = parse_sgpd(
        *b"stmi",
        &[
            &[0x6d, 0x64, 0x74, 0x61, 0, 0, 0, 1, 0, 0, 0, 5],
            &[0x6d, 0x64, 0x74, 0x61, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 2],
        ],
    );
    assert!(matches!(sgpd.entries[0], SgpdEntry::Stmi(_)));
    assert!(matches!(sgpd.entries[1], SgpdEntry::Stmi(_)));
    assert!(SampleToMetadataItemEntry::parse(&[0x6d, 0x64, 0x74, 0x61, 0, 0, 0, 1]).is_err());
}

#[test]
fn avss_smallest_and_flags() {
    // 5.4.7.2.2: subSequenceIdentifier(16), layerNumber(8),
    // durationFlag(1) avgRateFlag(1) reserved(6). Smallest: both flags 0,
    // numReferences 0.
    let smallest = AvcSubSequenceEntry::parse(&[0x00, 0x01, 0x00, 0x00, 0x00]).expect("avss");
    assert_eq!(smallest.sub_sequence_identifier, 1);
    assert_eq!(smallest.layer_number, 0);
    assert!(!smallest.duration_flag);
    assert!(!smallest.avg_rate_flag);
    assert_eq!(smallest.reserved, 0);
    assert!(smallest.dependencies.is_empty());
    assert_eq!(bytes_of(&smallest), [0x00, 0x01, 0x00, 0x00, 0x00]);
    // Both flags: duration 90, accurate=1, avgBitRate 0x0100,
    // avgFrameRate 0x0001, two references.
    let full_bytes = [
        0x00, 0x02, 0x01, 0xC0, 0x00, 0x00, 0x00, 0x5a, 0x81, 0x01, 0x00, 0x00, 0x01, 0x02, 0x80,
        0x02, 0x00, 0x01, 0x00, 0x03, 0x00, 0x02,
    ];
    let full = AvcSubSequenceEntry::parse(&full_bytes).expect("avss");
    assert_eq!(full.sub_sequence_identifier, 2);
    assert_eq!(full.layer_number, 1);
    assert!(full.duration_flag && full.avg_rate_flag);
    assert_eq!(full.duration, Some(0x5a));
    assert_eq!(full.rate_reserved, 0x40);
    assert!(full.accurate_statistics_flag);
    assert_eq!(full.avg_bit_rate, Some(0x0100));
    assert_eq!(full.avg_frame_rate, Some(1));
    assert_eq!(full.dependencies.len(), 2);
    assert_eq!(full.dependencies[0].sub_seq_direction_flag, 0x80);
    assert_eq!(full.dependencies[0].layer_number, 2);
    assert_eq!(full.dependencies[0].sub_sequence_identifier, 1);
    assert_eq!(full.dependencies[1].sub_seq_direction_flag, 0x00);
    assert_eq!(full.dependencies[1].layer_number, 3);
    assert_eq!(full.dependencies[1].sub_sequence_identifier, 2);
    assert_eq!(bytes_of(&full), full_bytes);
    let sgpd = parse_sgpd(*b"avss", &[&[0x00, 0x01, 0x00, 0x00, 0x00], &full_bytes]);
    assert!(matches!(sgpd.entries[0], SgpdEntry::Avss(_)));
    assert!(matches!(sgpd.entries[1], SgpdEntry::Avss(_)));
}

#[test]
fn avll_sync_lbli_and_empty_entries() {
    // 5.4.7.3.2: layerNumber(8), reserved(7), accurateStatisticsFlag(1),
    // avgBitRate(16), avgFrameRate(16). Layer 1, flag 1, rates 1 and 256.
    let avll = AvcLayerEntry::parse(&[0x01, 0x01, 0x00, 0x01, 0x01, 0x00]).expect("avll");
    assert_eq!(avll.layer_number, 1);
    assert_eq!(avll.reserved, 0);
    assert!(avll.accurate_statistics_flag);
    assert_eq!(avll.avg_bit_rate, 1);
    assert_eq!(avll.avg_frame_rate, 256);
    assert_eq!(bytes_of(&avll), [0x01, 0x01, 0x00, 0x01, 0x01, 0x00]);
    // 8.4.4.2: reserved(2) + NAL_unit_type(6). Type 19 (IDR_W_RADL).
    let sync = SyncSampleEntry::parse(&[19]).expect("sync");
    assert_eq!(sync.nal_unit_type, 19);
    assert_eq!(sync.reserved, 0);
    assert_eq!(bytes_of(&sync), [19]);
    // 9.6.1.2: reserved 1, bl_irap_pic_flag, bl_irap_nal_unit_type(6), then
    // sample_offset. 0xC2 = reserved 1, irap 1, type 2; offset -1.
    let lbli = LhvcExternalBaseLayerInfo::parse(&[0xC2, 0xFF]).expect("lbli");
    assert!(lbli.bl_irap_pic_flag);
    assert_eq!(lbli.bl_irap_nal_unit_type, 2);
    assert_eq!(lbli.sample_offset, -1);
    assert_eq!(bytes_of(&lbli), [0xC2, 0xFF]);
    // 8.4.6.2 and 8.4.7.2: empty bodies.
    assert_eq!(bytes_of(&TemporalSubLayerEntry::new()), Vec::<u8>::new());
    assert_eq!(
        bytes_of(&StepwiseTemporalLayerEntry::new()),
        Vec::<u8>::new()
    );
    // Empty types refuse a body.
    assert!(TemporalSubLayerEntry::parse(&[0]).is_err());
    assert!(StepwiseTemporalLayerEntry::parse(&[0]).is_err());
}

#[test]
fn tscl_and_nalm_hand_vectors() {
    // 8.4.5.2: temporalLayerId(8), tlprofile_space(2) tltier_flag(1)
    // tlprofile_idc(5), compatibility(32), constraint(48), level(8),
    // max(16), avg(16), constant(8), avgFrameRate(16).
    // temporalLayerId 3, profile byte 0xA1 = space 2, tier 1, idc 1,
    // compatibility 0x11223344, constraint 0x010203040506, level 93,
    // max 0x0100, avg 0x0080, constant 1, avgFrame 0x0190.
    let mut body = vec![
        0x03, 0xA1, 0x11, 0x22, 0x33, 0x44, 1, 2, 3, 4, 5, 6, 93, 1, 0, 0, 0x80, 1, 1, 0x90,
    ];
    let tscl = TemporalLayerEntry::parse(&body).expect("tscl");
    assert_eq!(tscl.temporal_layer_id, 3);
    assert_eq!(tscl.tl_profile_space, 2);
    assert!(tscl.tl_tier_flag);
    assert_eq!(tscl.tl_profile_idc, 1);
    assert_eq!(tscl.tl_profile_compatibility_flags, 0x11223344);
    assert_eq!(tscl.tl_constraint_indicator_flags, 0x010203040506);
    assert_eq!(tscl.tl_level_idc, 93);
    assert_eq!(tscl.tl_max_bit_rate, 0x0100);
    assert_eq!(tscl.tl_avg_bit_rate, 0x0080);
    assert_eq!(tscl.tl_constant_frame_rate, 1);
    assert_eq!(tscl.tl_avg_frame_rate, 0x0190);
    assert_eq!(bytes_of(&tscl), body);
    // Changing a field changes the bytes.
    body[0] = 4;
    assert_ne!(
        bytes_of(&TemporalLayerEntry::parse(&body).unwrap()),
        bytes_of(&tscl)
    );
    // 10.2.2: nalm, rle=0, large_size=0: reserved(6) 00, entry_count 2,
    // entries (groupID 1), (groupID 0x0A0B).
    let map = NaluMapEntry::parse(&[0x00, 0x02, 0x00, 0x01, 0x0A, 0x0B]).expect("nalm");
    assert!(!map.large_size && !map.rle);
    assert_eq!(map.entry_count(), 2);
    assert_eq!(map.entries.len(), 2);
    assert_eq!(map.entries[0].group_id, 1);
    assert_eq!(map.entries[0].nalu_start_number, None);
    assert_eq!(map.entries[1].group_id, 0x0A0B);
    assert_eq!(bytes_of(&map), [0x00, 0x02, 0x00, 0x01, 0x0A, 0x0B]);
    // rle=1, large_size=1: flags 0x03, count 2, entries (start 1, group 7),
    // (start 0x0102, group 8).
    let rle = NaluMapEntry::parse(&[
        0x03, 0x00, 0x02, 0x00, 0x01, 0x00, 0x07, 0x01, 0x02, 0x00, 0x08,
    ])
    .expect("nalm");
    assert!(rle.large_size && rle.rle);
    assert_eq!(rle.entries[0].nalu_start_number, Some(1));
    assert_eq!(rle.entries[0].group_id, 7);
    assert_eq!(rle.entries[1].nalu_start_number, Some(0x0102));
    assert_eq!(rle.entries[1].group_id, 8);
    assert_eq!(bytes_of(&rle).len(), 11);
    // A trailing byte or wrong count stays Unknown inside sgpd.
    let sgpd = parse_sgpd(
        *b"nalm",
        &[
            &[0x00, 0x02, 0x00, 0x01, 0x0A, 0x0B],
            &[0x00, 0x02, 0x00, 0x01],
        ],
    );
    assert!(matches!(sgpd.entries[0], SgpdEntry::Nalm(_)));
    assert_eq!(
        sgpd.entries[1],
        SgpdEntry::Unknown(vec![0x00, 0x02, 0x00, 0x01])
    );
}

#[test]
fn linf_scnm_dtrt_vipr_hand_vectors() {
    // 9.6.3.2: header 0x02 (2 reserved 0, count 2), then two 24-bit records.
    // 00 52 7f = 0000 0000 0101 0010 0111 1111: reserved 0, layer_id 1
    // (000001), min_TemporalId 2 (010), max_TemporalId 2 (010), reserved 0,
    // flags 0x7f. 01 00 00 = 0000 0001 0000 0000 0000 0000: reserved 0,
    // layer_id 4, min 0, max 0, reserved 0, flags 0.
    let linf =
        LayerInfoGroupEntry::parse(&[0x02, 0x00, 0x52, 0x7F, 0x01, 0x00, 0x00]).expect("linf");
    assert_eq!(linf.num_layers_in_track(), Some(2));
    assert_eq!(linf.layers.len(), 2);
    assert_eq!(linf.layers[0].reserved, 0);
    assert_eq!(linf.layers[0].layer_id, 1);
    assert_eq!(linf.layers[0].min_temporal_id, 2);
    assert_eq!(linf.layers[0].max_temporal_id, 2);
    assert!(!linf.layers[0].reserved_flag);
    assert_eq!(linf.layers[0].sub_layer_presence_flags, 0x7F);
    assert_eq!(linf.layers[1].layer_id, 4);
    assert_eq!(bytes_of(&linf), [0x02, 0x00, 0x52, 0x7F, 0x01, 0x00, 0x00]);
    //  B.3.2: scnm reserved(8), NALU_count(8), groupID[].
    let scnm = ScalableNaluMapEntry::parse(&[0x00, 0x02, 0x03, 0x04]).expect("scnm");
    assert_eq!(scnm.nalu_count(), Some(2));
    assert_eq!(scnm.group_ids, &[3, 4]);
    assert_eq!(bytes_of(&scnm), [0x00, 0x02, 0x03, 0x04]);
    // B.4.2: dtrt tierCount(8), then (tierID(16), delta(16)) each.
    let dtrt = DecodeRetimingEntry::parse(&[0x02, 0x00, 0x01, 0x00, 0x05, 0x00, 0x02, 0xFF, 0xFB])
        .expect("dtrt");
    assert_eq!(dtrt.tier_count(), Some(2));
    assert_eq!(dtrt.tiers[0].tier_id, 1);
    assert_eq!(dtrt.tiers[0].delta, 5);
    assert_eq!(dtrt.tiers[1].tier_id, 2);
    assert_eq!(dtrt.tiers[1].delta, -5);
    assert_eq!(
        bytes_of(&dtrt),
        [0x02, 0x00, 0x01, 0x00, 0x05, 0x00, 0x02, 0xFF, 0xFB]
    );
    // B.5.2: the entry is a whole ViewPriorityBox (size 0x14, 'vipr', two
    // triplets: view 1 priority 3, view 2 priority 7).
    let vipr_bytes = [
        0x00, 0x00, 0x00, 0x14, b'v', b'i', b'p', b'r', 0x00, 0x01, 0x00, 0x00, 0x00, 0x03, 0x00,
        0x02, 0x00, 0x00, 0x00, 0x07,
    ];
    let vipr = ViewPriorityEntry::parse(&vipr_bytes).expect("vipr");
    assert_eq!(vipr.view_priority_box().views().len(), 2);
    assert_eq!(vipr.view_priority_box().views()[0].view_id, 1);
    assert_eq!(vipr.view_priority_box().views()[0].content_priority_id, 3);
    assert_eq!(vipr.view_priority_box().views()[1].view_id, 2);
    assert_eq!(vipr.view_priority_box().views()[1].content_priority_id, 7);
    assert_eq!(bytes_of(&vipr), vipr_bytes);
    // A body without the box header (the triplets alone) is refused and stays
    // Unknown.
    let sgpd = parse_sgpd(
        *b"vipr",
        &[
            &vipr_bytes,
            &[
                0x00, 0x01, 0x00, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00, 0x00, 0x00, 0x07,
            ],
            &[0x00, 0x01],
        ],
    );
    assert!(matches!(sgpd.entries[0], SgpdEntry::Vipr(_)));
    assert_eq!(
        sgpd.entries[1],
        SgpdEntry::Unknown(vec![0, 1, 0, 0, 0, 3, 0, 2, 0, 0, 0, 7])
    );
    assert_eq!(sgpd.entries[2], SgpdEntry::Unknown(vec![0x00, 0x01]));
}

#[test]
fn av1_entries_hand_vectors() {
    // AV1 ISOBMFF binding 2.5.3: fwd_distance(8). Distance 3.
    let av1f = Av1ForwardKeyFrameSampleGroupEntry::parse(&[3]).expect("av1f");
    assert_eq!(av1f.fwd_distance(), 3);
    assert_eq!(bytes_of(&av1f), [3]);
    assert_ne!(
        bytes_of(&Av1ForwardKeyFrameSampleGroupEntry::new(3)),
        bytes_of(&Av1ForwardKeyFrameSampleGroupEntry::new(4))
    );
    // 2.6.3, 2.7.3 and 2.8.3: empty bodies.
    assert!(Av1MultiFrameSampleGroupEntry::parse(&[]).is_ok());
    assert!(Av1SwitchFrameSampleGroupEntry::parse(&[]).is_ok());
    assert!(Av1MetadataSampleGroupEntry::parse(&[]).is_ok());
    assert_eq!(bytes_of(&Av1MultiFrameSampleGroupEntry::new()).len(), 0);
    assert!(Av1MultiFrameSampleGroupEntry::parse(&[1]).is_err());
    let sgpd = parse_sgpd(*b"av1f", &[&[3], &[3, 0]]);
    assert!(matches!(sgpd.entries[0], SgpdEntry::Av1f(_)));
    assert_eq!(sgpd.entries[1], SgpdEntry::Unknown(vec![3, 0]));
    let empty = parse_sgpd(*b"av1m", &[&[]]);
    assert!(matches!(empty.entries[0], SgpdEntry::Av1m(_)));
    let meta = parse_sgpd(*b"av1M", &[&[]]);
    assert!(matches!(meta.entries[0], SgpdEntry::Av1Meta(_)));
    let sw = parse_sgpd(*b"av1s", &[&[]]);
    assert!(matches!(sw.entries[0], SgpdEntry::Av1s(_)));
}

#[test]
fn gpp_entries_hand_vectors() {
    // ETSI TS 126 244 9.2.1: operation_point_count(16) then per point
    // tx_byte_rate(32), dec_byte_rate(32), pre_dec_buf_size(32),
    // init_pre_dec_buf_period(32), init_post_dec_buf_period(32).
    let mut body = vec![0x00, 0x01];
    for v in [100u32, 200, 3000, 4, 5] {
        body.extend_from_slice(&v.to_be_bytes());
    }
    let gag = PssAnnexGSampleGroupEntry::parse(&body).expect("3gag");
    assert_eq!(gag.operation_point_count(), 1);
    assert_eq!(gag.points[0].tx_byte_rate, 100);
    assert_eq!(gag.points[0].dec_byte_rate, 200);
    assert_eq!(gag.points[0].pre_dec_buf_size, 3000);
    assert_eq!(gag.points[0].init_pre_dec_buf_period, 4);
    assert_eq!(gag.points[0].init_post_dec_buf_period, 5);
    assert_eq!(bytes_of(&gag), body);
    // A second point, and the count must equal the list.
    let mut two = vec![0x00, 0x02];
    for v in [100u32, 200, 3000, 4, 5, 6, 7, 8, 9, 10] {
        two.extend_from_slice(&v.to_be_bytes());
    }
    let gag2 = PssAnnexGSampleGroupEntry::parse(&two).expect("3gag");
    assert_eq!(gag2.points.len(), 2);
    assert_eq!(gag2.points[1].tx_byte_rate, 6);
    assert_eq!(bytes_of(&gag2), two);
    assert_ne!(bytes_of(&gag2), bytes_of(&gag));
    // 9.2.2: avcb: operation_point_count(16), then tx_byte_rate(32),
    // pre_dec_buf_size(32), post_dec_buf_size(32), init_pre_dec_buf(32),
    // init_post_dec_buf(32).
    let mut avcb = vec![0x00, 0x01];
    for v in [11u32, 22, 33, 44, 55] {
        avcb.extend_from_slice(&v.to_be_bytes());
    }
    let hrd = VideoHrdSampleGroupEntry::parse(&avcb).expect("avcb");
    assert_eq!(hrd.operation_point_count(), 1);
    assert_eq!(hrd.points[0].tx_byte_rate, 11);
    assert_eq!(hrd.points[0].post_dec_buf_size, 33);
    assert_eq!(hrd.points[0].init_post_dec_buf_period, 55);
    assert_eq!(bytes_of(&hrd), avcb);
    let sgpd = parse_sgpd(*b"3gag", &[&body, &two]);
    assert!(matches!(sgpd.entries[0], SgpdEntry::Gag3g(_)));
    assert!(matches!(sgpd.entries[1], SgpdEntry::Gag3g(_)));
    let sgpd = parse_sgpd(*b"avcb", &[&avcb, &avcb[..12]]);
    assert!(matches!(sgpd.entries[0], SgpdEntry::Avcb(_)));
    assert_eq!(sgpd.entries[1], SgpdEntry::Unknown(avcb[..12].to_vec()));
    // A zero count is refused.
    assert!(PssAnnexGSampleGroupEntry::parse(&[0, 0]).is_err());
    assert!(VideoHrdSampleGroupEntry::parse(&[0, 0]).is_err());
}

fn boxed(fourcc: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((8 + body.len()) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(fourcc);
    out.extend_from_slice(body);
    out
}

#[test]
fn scif_and_mvif_hand_vectors() {
    // B.2.11.2: groupID 1, primary_groupID 1, flags byte 0x93 = is_tier_IDR
    // 1, noInterLayerPred 0, useRefBasePic 0, storeBaseRep 1, is_tl_switching
    // 0, reserved 3; tl_switching_distance 2; then one `tiri` child.
    let tiri = boxed(
        b"tiri",
        &[
            0, 7, 100, 0, 31, 0x05, 0x00, 0x02, 0xD0, 0x01, 0x02, 0x00, 50,
        ],
    );
    let mut scif = vec![0x01, 0x01, 0x93, 0x02];
    scif.extend_from_slice(&tiri);
    let entry = ScalableGroupEntry::parse(&scif).expect("scif");
    assert_eq!(entry.group_id, 1);
    assert_eq!(entry.primary_group_id, 1);
    assert!(entry.is_tier_idr);
    assert!(!entry.no_inter_layer_pred_flag);
    assert!(!entry.use_ref_base_pic_flag);
    assert!(entry.store_base_rep_flag);
    assert!(!entry.is_tl_switching_point);
    assert_eq!(entry.reserved, 3);
    assert_eq!(entry.tl_switching_distance, 2);
    assert_eq!(entry.children.len(), 1);
    let NaluGroupChild::TierInfo(info) = &entry.children[0] else {
        panic!("expected tiri, got {:?}", entry.children[0]);
    };
    assert_eq!(info.tier_id(), 7);
    assert_eq!(info.frame_rate(), 50);
    assert_eq!(bytes_of(&entry), scif);
    // A non-primary entry has no children.
    let non_primary = ScalableGroupEntry::parse(&[0x02, 0x01, 0x00, 0x00]).expect("scif");
    assert!(non_primary.children.is_empty());
    assert!(ScalableGroupEntry::parse(&[0x02, 0x01, 0x00, 0x00, 0x00, 0x00]).is_err());
    // An unknown child box keeps its bytes.
    let odd = boxed(b"zzz9", &[1, 2, 3]);
    let mut with_odd = vec![0x01, 0x01, 0x00, 0x00];
    with_odd.extend_from_slice(&odd);
    let e = ScalableGroupEntry::parse(&with_odd).expect("scif");
    assert!(
        matches!(&e.children[0], NaluGroupChild::Unknown { box_type, .. } if box_type == b"zzz9")
    );
    assert_eq!(bytes_of(&e), with_odd);
    // B.2.11.3: mvif primary with a ViewPriorityBox child (`vipr`).
    let vipr = boxed(b"vipr", &[0x00, 0x01, 0x00, 0x00, 0x00, 0x03]);
    let mut mvif = vec![0x01, 0x01, 0x10, 0x04];
    mvif.extend_from_slice(&vipr);
    let m = MultiviewGroupEntry::parse(&mvif).expect("mvif");
    assert_eq!(m.group_id, 1);
    assert_eq!(m.primary_group_id, 1);
    assert_eq!(m.reserved_high, 1);
    assert!(!m.is_tl_switching_point);
    assert_eq!(m.reserved_low, 0);
    assert_eq!(m.tl_switching_distance, 4);
    assert!(matches!(m.children[0], NaluGroupChild::ViewPriority(_)));
    assert_eq!(bytes_of(&m), mvif);
    // sgpd with two scif entries of different lengths.
    let sgpd = parse_sgpd(*b"scif", &[&[0x02, 0x01, 0x00, 0x00], &scif]);
    assert!(matches!(sgpd.entries[0], SgpdEntry::Scif(_)));
    assert!(matches!(sgpd.entries[1], SgpdEntry::Scif(_)));
    assert_eq!(sgpd.entries[0].wire_len(), 4);
    assert_eq!(sgpd.entries[1].wire_len(), scif.len());
}

#[test]
fn forged_counts_allocate_nothing_and_stay_unknown() {
    // Each body carries a forged count where the bytes that follow cannot
    // hold it. The parser refuses the entry, so the sgpd box keeps its raw
    // bytes and allocates nothing proportional to the count.
    let bodies: [([u8; 4], Vec<Vec<u8>>); 7] = [
        (
            *b"nalm",
            vec![
                vec![0x01, 0xFF, 0x00, 0x01],
                vec![0x00, 0xFF, 0x00, 0x01],
                vec![0x03, 0xFF, 0xFF, 0x00, 0x01],
            ],
        ),
        (
            *b"avss",
            vec![
                vec![0, 1, 0, 0, 0xFF],
                vec![0, 1, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0x02, 0, 0],
            ],
        ),
        (
            *b"3gag",
            vec![
                vec![0xFF, 0xFF, 0, 0, 0, 1],
                vec![0x7F, 0xFF, 0, 0, 0, 0, 0],
            ],
        ),
        (
            *b"avcb",
            vec![vec![0xFF, 0xFF, 0, 0, 0, 1], vec![0x7F, 0xFF, 0, 0]],
        ),
        (
            *b"stmi",
            vec![vec![
                0x6d, 0x64, 0x74, 0x61, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 1,
            ]],
        ),
        (*b"linf", vec![vec![0x3F, 0, 0, 0]]),
        (*b"dtrt", vec![vec![0xFF, 0, 1, 0, 2]]),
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
            assert_eq!(
                sgpd.entries,
                vec![SgpdEntry::Unknown(body.clone())],
                "{code:?}"
            );
        }
    }
    let peak = test_alloc::ThreadCapped::<ALLOC_BUDGET>::peak();
    assert!(
        peak - before < 16 * bodies_len,
        "forged counts allocated {} bytes for {bodies_len} input bytes",
        peak - before
    );
}

const CONFORMANCE_FILES: [(&str, &[u8; 4]); 4] = [
    (
        "data/file_features/published/nalu/hevc/hevc_hev1_hev2_extractors.mp4",
        b"linf",
    ),
    (
        "data/file_features/published/nalu/hevc/hevc_tiles_single_track_nalm.mp4",
        b"nalm",
    ),
    (
        "data/file_features/published/nalu/hevc/hevc_tiles_single_track_nalm_rle.mp4",
        b"nalm",
    ),
    (
        "data/file_features/published/isobmff/FX-VY-9436R.3_qhd.mp4",
        b"sync",
    ),
];

const PRIVATE_FILES: [(&str, &[u8; 4]); 2] = [
    (
        "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.mp4",
        b"tscl",
    ),
    (
        "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.mp4",
        b"sync",
    ),
];

fn entry_is_new_typed(entry: &SgpdEntry, code: &[u8; 4]) -> bool {
    match code {
        b"linf" => matches!(entry, SgpdEntry::Linf(_)),
        b"nalm" => matches!(entry, SgpdEntry::Nalm(_)),
        b"sync" => matches!(entry, SgpdEntry::Sync(_)),
        b"tscl" => matches!(entry, SgpdEntry::Tscl(_)),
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

fn check_file(rel: &str, code: &[u8; 4], data: &[u8]) -> usize {
    let boxes = sgpd_boxes(data, code);
    assert!(!boxes.is_empty(), "{rel} has no {code:?} sgpd");
    for bytes in &boxes {
        let parsed = SampleGroupDescriptionBox::parse(bytes).expect("sgpd");
        assert_eq!(bytes_of(&parsed), *bytes, "{rel}");
        assert!(
            parsed.entries.iter().all(|e| entry_is_new_typed(e, code)),
            "{rel}: entry not typed: {:?}",
            parsed.entries
        );
    }
    boxes.len()
}

#[test]
fn real_files_carry_typed_new_entries_written_back_identical() {
    let mut found = 0usize;
    if let Some(root) = test_fixtures::conformance("isobmff sample_group_entries_more") {
        for (rel, code) in CONFORMANCE_FILES {
            let data = std::fs::read(root.join(rel)).expect("read conformance file");
            found += check_file(rel, code, &data);
        }
    } else {
        eprintln!("SKIP conformance files: suite absent");
    }
    for (rel, code) in PRIVATE_FILES {
        let Some(path) = test_fixtures::private(rel) else {
            eprintln!("SKIP private fixture {rel}: private checkout absent");
            continue;
        };
        let data = std::fs::read(&path).expect("read private fixture");
        found += check_file(rel, code, &data);
    }
    assert!(found > 0);
}

#[test]
fn sgpd_holding_two_variable_length_entries_per_type() {
    let stmi_a = [0x6d, 0x64, 0x74, 0x61, 0, 0, 0, 1, 0, 0, 0, 5];
    let stmi_b = [0x6d, 0x64, 0x74, 0x61, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 2];
    let s = parse_sgpd(*b"stmi", &[&stmi_a, &stmi_b]);
    assert!(
        matches!(s.entries[0], SgpdEntry::Stmi(_)) && matches!(s.entries[1], SgpdEntry::Stmi(_))
    );
    let avss_a = [0x00, 0x01, 0x00, 0x00, 0x00];
    let avss_b = [
        0x00, 0x02, 0x01, 0xC0, 0x00, 0x00, 0x00, 0x5a, 0x81, 0x01, 0x00, 0x00, 0x01, 0x00,
    ];
    let s = parse_sgpd(*b"avss", &[&avss_a, &avss_b]);
    assert!(
        matches!(s.entries[0], SgpdEntry::Avss(_)) && matches!(s.entries[1], SgpdEntry::Avss(_))
    );
    let nalm_a = [0x00, 0x01, 0x00, 0x05];
    let nalm_b = [0x00, 0x02, 0x00, 0x01, 0x0A, 0x0B];
    let s = parse_sgpd(*b"nalm", &[&nalm_a, &nalm_b]);
    assert!(
        matches!(s.entries[0], SgpdEntry::Nalm(_)) && matches!(s.entries[1], SgpdEntry::Nalm(_))
    );
    let linf_a = [0x01, 0x00, 0x09, 0x7F];
    let linf_b = [0x02, 0x00, 0x09, 0x00, 0x00, 0x52, 0x7F];
    let s = parse_sgpd(*b"linf", &[&linf_a, &linf_b]);
    assert!(
        matches!(s.entries[0], SgpdEntry::Linf(_)) && matches!(s.entries[1], SgpdEntry::Linf(_))
    );
    let scnm_a = [0x00, 0x01, 0x03];
    let scnm_b = [0x00, 0x02, 0x03, 0x04];
    let s = parse_sgpd(*b"scnm", &[&scnm_a, &scnm_b]);
    assert!(
        matches!(s.entries[0], SgpdEntry::Scnm(_)) && matches!(s.entries[1], SgpdEntry::Scnm(_))
    );
    let dtrt_a = [0x01, 0x00, 0x01, 0x00, 0x05];
    let dtrt_b = [0x02, 0x00, 0x01, 0x00, 0x05, 0x00, 0x02, 0xFF, 0xFB];
    let s = parse_sgpd(*b"dtrt", &[&dtrt_a, &dtrt_b]);
    assert!(
        matches!(s.entries[0], SgpdEntry::Dtrt(_)) && matches!(s.entries[1], SgpdEntry::Dtrt(_))
    );
    let vipr_a = [
        0x00, 0x00, 0x00, 0x0E, b'v', b'i', b'p', b'r', 0, 1, 0, 0, 0, 3,
    ];
    let vipr_b = [
        0x00, 0x00, 0x00, 0x14, b'v', b'i', b'p', b'r', 0, 1, 0, 0, 0, 3, 0, 2, 0, 0, 0, 7,
    ];
    let s = parse_sgpd(*b"vipr", &[&vipr_a, &vipr_b]);
    assert!(
        matches!(s.entries[0], SgpdEntry::Vipr(_)) && matches!(s.entries[1], SgpdEntry::Vipr(_))
    );
    let mut gpp_a = vec![0x00, 0x01];
    gpp_a.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0, 5]);
    let mut gpp_b = vec![0x00, 0x02];
    gpp_b.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0, 5]);
    gpp_b.extend_from_slice(&[0, 0, 0, 6, 0, 0, 0, 7, 0, 0, 0, 8, 0, 0, 0, 9, 0, 0, 0, 10]);
    let s = parse_sgpd(*b"3gag", &[&gpp_a, &gpp_b]);
    assert!(
        matches!(s.entries[0], SgpdEntry::Gag3g(_)) && matches!(s.entries[1], SgpdEntry::Gag3g(_))
    );
    let mut hrd_a = vec![0x00, 0x01];
    hrd_a.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0, 5]);
    let mut hrd_b = vec![0x00, 0x02];
    hrd_b.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0, 5]);
    hrd_b.extend_from_slice(&[0, 0, 0, 6, 0, 0, 0, 7, 0, 0, 0, 8, 0, 0, 0, 9, 0, 0, 0, 10]);
    let s = parse_sgpd(*b"avcb", &[&hrd_a, &hrd_b]);
    assert!(
        matches!(s.entries[0], SgpdEntry::Avcb(_)) && matches!(s.entries[1], SgpdEntry::Avcb(_))
    );
}
