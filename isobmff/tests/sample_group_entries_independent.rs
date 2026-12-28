//! Independent hand-worked vectors for the sample group description entries
//! of ISO/IEC 14496-15:2017, ISO/IEC 14496-12:2026 clause 10.7 to 10.10, the
//! AV1 ISOBMFF binding and ETSI TS 126 244.
//!
//! Each expected byte vector is laid out field by field from the clause text or
//! the rendered page, not from the crate's serializer. Citations:
//! `private/specs/iso_iec_14496-15_nal_file_format_2017.pdf` (PDF page and
//! clause), `private/specs/iso_iec_14496-12_isobmff_2026.pdf` (clause),
//! `private/specs/aom_av1_isobmff_binding.html` (section) and
//! `private/specs/etsi_ts_126_244_v19.01.00_3gpp_3gp_file_format.pdf` (table).

use broadcast_core::{Parse, Serialize};
use isobmff::error::Error;
use isobmff::sample_groups::*;

const ALLOC_BUDGET: usize = 64 << 20;
#[global_allocator]
static GLOBAL: test_alloc::ThreadCapped<ALLOC_BUDGET> = test_alloc::ThreadCapped::new();

fn bytes_of<T: Serialize<Error = Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let written = value.serialize_into(&mut out).expect("serialize");
    out.truncate(written);
    out
}

fn bytes_pair(high: u8, low: u8) -> u8 {
    ((high & 0x03) << 6) | (low & 0x3F)
}

fn bits(values: &[(u64, u32)]) -> u8 {
    let mut out = 0u8;
    let mut used = 0u32;
    for (v, n) in values {
        assert_eq!(*v >> *n, 0, "value {v} does not fit {n} bits");
        out = (out << n) | (*v as u8);
        used += n;
    }
    assert_eq!(used, 8);
    out
}

fn u16b(v: u16) -> [u8; 2] {
    v.to_be_bytes()
}
fn u32b(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

fn boxed(fourcc: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((8 + body.len()) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(fourcc);
    out.extend_from_slice(body);
    out
}

/// `sgpd` version 1 with a per-entry `description_length`.
fn sgpd_box(code: &[u8; 4], entries: &[&[u8]]) -> Vec<u8> {
    let body_len: usize = entries.iter().map(|e| 4 + e.len()).sum();
    let total = 8 + 4 + 4 + 4 + 4 + body_len;
    let mut out = Vec::new();
    out.extend_from_slice(&(total as u32).to_be_bytes());
    out.extend_from_slice(b"sgpd");
    out.extend_from_slice(&[1, 0, 0, 0]);
    out.extend_from_slice(code);
    out.extend_from_slice(&u32b(0));
    out.extend_from_slice(&u32b(entries.len() as u32));
    for e in entries {
        out.extend_from_slice(&u32b(e.len() as u32));
        out.extend_from_slice(e);
    }
    out
}

/// Parse `entry` bytes as an `sgpd` entry of type `code`, assert the body
/// writes back byte-identical, then feed one byte too few and one byte too
/// many and assert each becomes `Unknown` carrying those bytes verbatim.
fn check_entry(code: &[u8; 4], entry: &[u8], typed: impl Fn(&SgpdEntry) -> bool) {
    let one = sgpd_box(code, &[entry]);
    let box_ = SampleGroupDescriptionBox::parse(&one).expect("sgpd");
    assert!(
        typed(&box_.entries[0]),
        "typed for {code:?}: {:?}",
        box_.entries[0]
    );
    let back = bytes_of(&box_);
    assert_eq!(back, one, "sgpd round trip {code:?}");
    let mut too_many = entry.to_vec();
    too_many.push(0xA5);
    let mut cases: Vec<(&str, Vec<u8>)> = vec![("one more", too_many)];
    if !entry.is_empty() {
        cases.push(("one fewer", entry[..entry.len() - 1].to_vec()));
    }
    for (label, bad) in cases.iter().map(|(l, v)| (*l, v.as_slice())) {
        let n = sgpd_box(code, &[bad]);
        let b = SampleGroupDescriptionBox::parse(&n).expect("sgpd unknown");
        if !bad.is_empty() {
            assert_eq!(
                b.entries,
                vec![SgpdEntry::Unknown(bad.to_vec())],
                "{code:?} {label}"
            );
        }
        assert_eq!(bytes_of(&b), n, "{code:?} {label} write back");
    }
}

#[test]
fn avss_layout_p33_5_4_7_2_2() {
    // subSequenceIdentifier(16), layerNumber(8), durationFlag(1), avgRateFlag(1),
    // reserved(6); if durationFlag: duration(32); if avgRateFlag: reserved(7),
    // accurateStatisticsFlag(1), avgBitRate(16), avgFrameRate(16);
    // numReferences(8), then DependencyInfo { u8 direction, u8 layerNumber, u16 id }.
    let mut v = vec![0x12, 0x34, 0x07]; // id 0x1234, layer 7
    v.push(bits(&[(1, 1), (1, 1), (0x3F, 6)])); // both flags, reserved all 1
    v.extend_from_slice(&[0x89, 0xAB, 0xCD, 0xEF]); // duration 0x89ABCDEF
    v.push(bits(&[(0x7F, 7), (1, 1)]));
    v.extend_from_slice(&u16b(0xFEDC)); // avgBitRate
    v.extend_from_slice(&u16b(0xBA98)); // avgFrameRate
    v.push(3); // numReferences
    v.extend_from_slice(&[0, 2, 0x00, 0x01, 1, 0xFE, 0x00, 0x02, 1, 0xFF, 0xFF, 0x03]);
    let e = AvcSubSequenceEntry::parse(&v).expect("avss");
    assert_eq!(e.sub_sequence_identifier, 0x1234);
    assert_eq!(e.layer_number, 7);
    assert!(e.duration_flag && e.avg_rate_flag);
    assert_eq!(e.reserved, 0x3F);
    assert_eq!(e.duration, Some(0x89AB_CDEF));
    assert_eq!(e.rate_reserved, 0x7F);
    assert!(e.accurate_statistics_flag);
    assert_eq!(e.avg_bit_rate, Some(0xFEDC));
    assert_eq!(e.avg_frame_rate, Some(0xBA98));
    assert_eq!(e.dependencies.len(), 3);
    assert_eq!(
        (
            e.dependencies[1].sub_seq_direction_flag,
            e.dependencies[1].layer_number,
            e.dependencies[1].sub_sequence_identifier,
        ),
        (1, 0xFE, 2)
    );
    assert_eq!(bytes_of(&e), v);
    // Both flags 0: no duration, no rate fields.
    let small = AvcSubSequenceEntry::parse(&[0x00, 0x01, 0x00, 0x00, 0x00]).expect("avss");
    assert!(small.duration.is_none() && small.avg_bit_rate.is_none());
    assert_eq!(bytes_of(&small), [0x00, 0x01, 0x00, 0x00, 0x00]);
    // One dependency, both flags off.
    let one = [0x00, 0x02, 0x00, 0x00, 0x01, 0x01, 0x80, 0x00, 0x01];
    let e = AvcSubSequenceEntry::parse(&one).expect("avss one dep");
    assert_eq!(e.dependencies.len(), 1);
    assert_eq!(e.dependencies[0].layer_number, 0x80);
    assert_eq!(bytes_of(&e), one);
    check_entry(b"avss", &v, |e| matches!(e, SgpdEntry::Avss(_)));
    check_entry(b"avss", &[0x00, 0x01, 0x00, 0x00, 0x00], |e| {
        matches!(e, SgpdEntry::Avss(_))
    });
    check_entry(b"avss", &one, |e| matches!(e, SgpdEntry::Avss(_)));
    // Flags and optional fields must agree: a flag without its field or a
    // field without its flag is refused instead of written short.
    let mut e = AvcSubSequenceEntry::new(1, 0);
    e.avg_rate_flag = true;
    let mut out = vec![0u8; e.encoded_len()];
    assert!(e.serialize_into(&mut out).is_err());
    let mut e = AvcSubSequenceEntry::new(1, 0);
    e.duration = Some(5);
    let mut out = vec![0u8; e.encoded_len()];
    assert!(e.serialize_into(&mut out).is_err());
}

#[test]
fn avll_layout_p34_5_4_7_3_2() {
    // layerNumber(8), reserved(7), accurateStatisticsFlag(1), avgBitRate(16),
    // avgFrameRate(16).
    let v = [0x05, bits(&[(0x7F, 7), (1, 1)]), 0x11, 0x22, 0x33, 0x44];
    let e = AvcLayerEntry::parse(&v).expect("avll");
    assert_eq!(e.layer_number, 5);
    assert_eq!(e.reserved, 0x7F);
    assert!(e.accurate_statistics_flag);
    assert_eq!(e.avg_bit_rate, 0x1122);
    assert_eq!(e.avg_frame_rate, 0x3344);
    assert_eq!(bytes_of(&e), v);
    check_entry(b"avll", &v, |x| matches!(x, SgpdEntry::Avll(_)));
}

#[test]
fn sync_layout_p83_8_4_4_2_2() {
    // reserved(2), NAL_unit_type(6).
    let v = [bits(&[(3, 2), (0x25, 6)])];
    assert_eq!(v, [0xE5]);
    let e = SyncSampleEntry::parse(&v).expect("sync");
    assert_eq!(e.reserved, 3);
    assert_eq!(e.nal_unit_type, 0x25);
    assert_eq!(bytes_of(&e), v);
    check_entry(b"sync", &v, |x| matches!(x, SgpdEntry::Sync(_)));
}

#[test]
fn tscl_layout_p84_8_4_5_2_2() {
    // temporalLayerId(8); tlprofile_space(2), tltier_flag(1), tlprofile_idc(5);
    // compatibility(32); constraint(48); tllevel_idc(8); tlMaxBitRate(16);
    // tlAvgBitRate(16); tlConstantFrameRate(8); tlAvgFrameRate(16) = 20 bytes.
    let v = vec![
        9,
        bits(&[(3, 2), (1, 1), (0x1F, 5)]),
        0x01,
        0x23,
        0x45,
        0x67,
        0x89,
        0xAB,
        0xCD,
        0xEF,
        0x01,
        0x23,
        0x5A,
        0x12,
        0x34,
        0x56,
        0x78,
        1,
        0x9A,
        0xBC,
    ];
    let e = TemporalLayerEntry::parse(&v).expect("tscl");
    assert_eq!(e.temporal_layer_id, 9);
    assert_eq!(e.tl_profile_space, 3);
    assert!(e.tl_tier_flag);
    assert_eq!(e.tl_profile_idc, 0x1F);
    assert_eq!(e.tl_profile_compatibility_flags, 0x0123_4567);
    assert_eq!(e.tl_constraint_indicator_flags, 0x89AB_CDEF_0123);
    assert_eq!(e.tl_level_idc, 0x5A);
    assert_eq!(e.tl_max_bit_rate, 0x1234);
    assert_eq!(e.tl_avg_bit_rate, 0x5678);
    assert_eq!(e.tl_constant_frame_rate, 1);
    assert_eq!(e.tl_avg_frame_rate, 0x9ABC);
    assert_eq!(bytes_of(&e), v);
    check_entry(b"tscl", &v, |x| matches!(x, SgpdEntry::Tscl(_)));
}

#[test]
fn empty_entries_and_av1_binding() {
    // p85 8.4.6.2.2 and p86 8.4.7.2.2: empty classes; AV1 binding 2.5 to 2.8.
    check_entry(b"tsas", &[], |x| matches!(x, SgpdEntry::Tsas(_)));
    check_entry(b"stsa", &[], |x| matches!(x, SgpdEntry::Stsa(_)));
    check_entry(b"av1m", &[], |x| matches!(x, SgpdEntry::Av1m(_)));
    check_entry(b"av1s", &[], |x| matches!(x, SgpdEntry::Av1s(_)));
    check_entry(b"av1M", &[], |x| matches!(x, SgpdEntry::Av1Meta(_)));
    let f = [0xFE];
    // AV1 binding 2.5.3: fwd_distance(8).
    let e = Av1ForwardKeyFrameSampleGroupEntry::parse(&f).expect("av1f");
    assert_eq!(e.fwd_distance(), 0xFE);
    assert_eq!(bytes_of(&e), f);
    check_entry(b"av1f", &f, |x| matches!(x, SgpdEntry::Av1f(_)));
}

#[test]
fn lbli_layout_p98_9_6_1_2() {
    // reserved(1) = '1'b, bl_irap_pic_flag(1), bl_irap_nal_unit_type(6),
    // sample_offset signed(8).
    let v = [bits(&[(1, 1), (1, 1), (0x3F, 6)]), 0x80];
    assert_eq!(v[0], 0xFF);
    let e = LhvcExternalBaseLayerInfo::parse(&v).expect("lbli");
    assert!(e.bl_irap_pic_flag);
    assert_eq!(e.bl_irap_nal_unit_type, 0x3F);
    assert_eq!(e.sample_offset, -128);
    assert_eq!(bytes_of(&e), v);
    let other = [bits(&[(1, 1), (0, 1), (0x15, 6)]), 0x7F];
    assert_eq!(other[0], 0x95);
    let e2 = LhvcExternalBaseLayerInfo::parse(&other).expect("lbli");
    assert!(!e2.bl_irap_pic_flag);
    assert_eq!(e2.bl_irap_nal_unit_type, 0x15);
    assert_eq!(e2.sample_offset, 127);
    assert!(e2.reserved);
    assert_eq!(bytes_of(&e2), other);
    check_entry(b"lbli", &v, |x| matches!(x, SgpdEntry::Lbli(_)));
    // Syntax says reserved = '1'b; a body with the bit 0 still round-trips.
    let zero = [0x15, 0x7F];
    let e = LhvcExternalBaseLayerInfo::parse(&zero).expect("lbli bit 0");
    assert!(!e.reserved);
    assert!(!e.bl_irap_pic_flag);
    assert_eq!(e.bl_irap_nal_unit_type, 0x15);
    assert_eq!(bytes_of(&e), zero);
    check_entry(b"lbli", &zero, |x| matches!(x, SgpdEntry::Lbli(_)));
    assert!(LhvcExternalBaseLayerInfo::new(true, 1, 0).reserved);
}

#[test]
fn linf_layout_p102_9_6_3_2() {
    // reserved(2), num_layers_in_track(6); per layer: reserved(4) layer_id(6)
    // min_TemporalId(3) max_TemporalId(3) reserved(1) sub_layer_presence_flags(7).
    // Three bytes: two header bits for the layer, then 22 bits of fields,
    // written as one 24-bit big-endian word.
    let layer = |r: u32, id: u32, mn: u32, mx: u32, rf: u32, f: u32| -> [u8; 3] {
        assert!(r < 16 && id < 64 && mn < 8 && mx < 8 && rf < 2 && f < 128);
        let word = (r << 20) | (id << 14) | (mn << 11) | (mx << 8) | (rf << 7) | f;
        [(word >> 16) as u8, (word >> 8) as u8, word as u8]
    };
    let a = layer(0xF, 0x3F, 7, 7, 1, 0x7F);
    assert_eq!(a, [0xFF, 0xFF, 0xFF]);
    let b = layer(0, 0, 0, 0, 0, 0);
    assert_eq!(b, [0, 0, 0]);
    let c = layer(0x5, 0x2A, 0, 5, 1, 0x55);
    assert_eq!(c, [0x5A, 0x85, 0xD5]);
    let mut v = vec![bytes_pair(2, 3)];
    v.extend_from_slice(&a);
    v.extend_from_slice(&b);
    v.extend_from_slice(&c);
    let e = LayerInfoGroupEntry::parse(&v).expect("linf");
    assert_eq!(e.reserved, 2);
    assert_eq!(e.num_layers_in_track(), Some(3));
    assert_eq!(e.layers.len(), 3);
    assert_eq!(
        (
            e.layers[0].reserved,
            e.layers[0].layer_id,
            e.layers[0].min_temporal_id,
            e.layers[0].max_temporal_id,
            e.layers[0].reserved_flag,
            e.layers[0].sub_layer_presence_flags
        ),
        (0xF, 0x3F, 7, 7, true, 0x7F)
    );
    assert_eq!(
        (
            e.layers[1].reserved,
            e.layers[1].layer_id,
            e.layers[1].min_temporal_id,
            e.layers[1].max_temporal_id,
            e.layers[1].reserved_flag,
            e.layers[1].sub_layer_presence_flags
        ),
        (0, 0, 0, 0, false, 0)
    );
    assert_eq!(e.layers[2].layer_id, 0x2A);
    assert_eq!(bytes_of(&e), v);
    check_entry(b"linf", &v, |x| matches!(x, SgpdEntry::Linf(_)));
    // Zero layers: 1-byte header only.
    let zero = [bytes_pair(0, 0)];
    let e0 = LayerInfoGroupEntry::parse(&zero).expect("linf 0");
    assert!(e0.layers.is_empty());
    assert_eq!(bytes_of(&e0), zero);
    // One layer.
    let mut one = vec![bytes_pair(1, 1)];
    one.extend_from_slice(&layer(0, 1, 0, 0, 0, 1));
    let e1 = LayerInfoGroupEntry::parse(&one).expect("linf 1");
    assert_eq!(e1.layers.len(), 1);
    assert_eq!(bytes_of(&e1), one);
}

#[test]
fn linf_reserved_header_bits_are_written() {
    // 0xC1 = the two reserved header bits (value 3) and count 1; one 3-byte layer
    // record (reserved 0, layer_id 0x10, min 0, max 1, reserved-bit 0, flags 5).
    let one = [0xC1u8, 0x40, 0x00, 0x05];
    let e = LayerInfoGroupEntry::parse(&one).expect("linf");
    assert_eq!(e.reserved, 3);
    let need = e.encoded_len();
    let mut out = vec![0xAAu8; need + 1];
    let n = e.serialize_into(&mut out).expect("linf write");
    assert_eq!(n, need, "written length");
    assert_eq!(out[need], 0xAA, "no byte past the entry written");
    assert_eq!(out[0] & 0xC0, 0xC0, "reserved header bits kept");
    let mut exact = vec![0xAAu8; need];
    assert_eq!(e.serialize_into(&mut exact).expect("exact"), need);
    assert_eq!(exact, one);
    let full = [0xC1u8, 0xFF, 0xFF, 0xFF];
    let e = LayerInfoGroupEntry::parse(&full).expect("linf full");
    let mut out = vec![0xAAu8; full.len() + 1];
    let n = e.serialize_into(&mut out).expect("full write");
    assert_eq!((n, &out[..n]), (full.len(), &full[..]), "full layer record");
    assert_eq!(out[n], 0xAA);
}

#[test]
fn nalm_layout_p104_10_2_2() {
    // reserved(6), large_size(1), rle(1); entry_count (16 or 8); per entry:
    // if rle: NALU_start_number (16 or 8); groupID(16).
    let mut v = vec![bits(&[(0, 6), (1, 1), (1, 1)]), 0x00, 0x03];
    for (start, gid) in [(1u16, 0x0102u16), (0x0304, 0xABCD), (0xFFFF, 0xFFFF)] {
        v.extend_from_slice(&u16b(start));
        v.extend_from_slice(&u16b(gid));
    }
    let e = NaluMapEntry::parse(&v).expect("nalm");
    assert!(e.large_size && e.rle);
    assert_eq!(e.entry_count(), 3);
    assert_eq!(e.entries.len(), 3);
    assert_eq!(e.entries[0].nalu_start_number, Some(1));
    assert_eq!(e.entries[2].group_id, 0xFFFF);
    assert_eq!(bytes_of(&e), v);
    // rle=0, large_size=0: entry_count is the total number of NAL units in the
    // sample, one groupID each.
    let mut w = vec![bits(&[(0, 6), (0, 1), (0, 1)]), 2];
    w.extend_from_slice(&u16b(7));
    w.extend_from_slice(&u16b(8));
    let e = NaluMapEntry::parse(&w).expect("nalm flat");
    assert!(!e.large_size && !e.rle);
    assert_eq!(e.entry_count(), 2);
    assert_eq!(e.entries.len(), 2);
    assert_eq!(e.entries[0].nalu_start_number, None);
    assert_eq!(e.entries[1].group_id, 8);
    assert_eq!(bytes_of(&e), w);
    // rle=1, large_size=0: 8-bit starts. Count 1 and 0.
    let one = [bits(&[(0, 6), (0, 1), (1, 1)]), 1, 0xFF, 0xFF, 0xFF];
    let e = NaluMapEntry::parse(&one).expect("nalm rle 1");
    assert_eq!(e.entries[0].nalu_start_number, Some(0xFF));
    assert_eq!(bytes_of(&e), one);
    let zero = [bits(&[(0, 6), (1, 1), (1, 1)]), 0, 0];
    let e = NaluMapEntry::parse(&zero).expect("nalm rle 0");
    assert!(e.entries.is_empty());
    assert_eq!(bytes_of(&e), zero);
    // rle=0: 0, 1 and 3 NAL units.
    let flat0 = [bits(&[(0, 6), (0, 1), (0, 1)]), 0];
    assert_eq!(
        bytes_of(&NaluMapEntry::parse(&flat0).expect("nalm flat 0")),
        flat0
    );
    let flat1 = [bits(&[(0, 6), (0, 1), (0, 1)]), 1, 0x00, 0x0A];
    assert_eq!(
        bytes_of(&NaluMapEntry::parse(&flat1).expect("nalm flat 1")),
        flat1
    );
    let mut flat3 = vec![bits(&[(0, 6), (0, 1), (0, 1)]), 3];
    for g in [1u16, 2, 3] {
        flat3.extend_from_slice(&u16b(g));
    }
    assert_eq!(
        bytes_of(&NaluMapEntry::parse(&flat3).expect("nalm flat 3")),
        flat3
    );
    check_entry(b"nalm", &v, |x| matches!(x, SgpdEntry::Nalm(_)));
    check_entry(b"nalm", &w, |x| matches!(x, SgpdEntry::Nalm(_)));
}

#[test]
fn trif_from_nalu_config_ext_p105_10_3_2() {
    // groupID(16); tile_region_flag(1); if 0 reserved(7);
    // else independent_idc(2) full_picture(1) filtering_disabled(1)
    // has_dependency_list(1) reserved(2); if !full_picture: horiz(16) vert(16);
    // region_width(16) region_height(16); if has_dependency_list:
    // dependency_tile_count(16), dependencyTileGroupID(16) each.
    let mut v = vec![0x00, 0x09];
    // tile_region_flag 1, independent_idc 2, full_picture 0, filtering_disabled 1,
    // has_dependency_list 1, reserved 3.
    v.push(bits(&[(1, 1), (2, 2), (0, 1), (1, 1), (1, 1), (3, 2)]));
    v.extend_from_slice(&u16b(0xFFFF));
    v.extend_from_slice(&u16b(0x8000));
    v.extend_from_slice(&u16b(0xF000));
    v.extend_from_slice(&u16b(0x0F00));
    v.extend_from_slice(&u16b(3));
    for id in [0x1111u16, 0x2222, 0xFFFF] {
        v.extend_from_slice(&u16b(id));
    }
    let e = isobmff::nalu_config_ext::TileRegionGroupEntry::parse(&v).expect("trif");
    assert_eq!(e.body_len(), v.len());
    let mut back = vec![0u8; e.body_len()];
    e.serialize_into(&mut back).expect("trif write");
    assert_eq!(back, v);
    // full_picture: no offsets, independent_idc 1, as B.10.3.3 requires.
    let mut fp = vec![0x00, 0x0A];
    fp.push(bits(&[(1, 1), (1, 2), (1, 1), (0, 1), (0, 1), (0, 2)]));
    fp.extend_from_slice(&u16b(0x0010));
    fp.extend_from_slice(&u16b(0x0011));
    let e = isobmff::nalu_config_ext::TileRegionGroupEntry::parse(&fp).expect("trif full");
    assert!(e.region().unwrap().full_picture());
    assert_eq!(e.region().unwrap().offset(), None);
    assert_eq!(e.region().unwrap().independent_idc(), 1);
    assert_eq!((e.region_width(), e.region_height()), (0x10, 0x11));
    // tile_region_flag 0: reserved(7), then region_width and region_height.
    let t = [0x00, 0x01, bits(&[(0, 1), (0, 7)]), 0x00, 0x02, 0x00, 0x03];
    let e = isobmff::nalu_config_ext::TileRegionGroupEntry::parse(&t).expect("trif none");
    assert!(e.region().is_none());
    assert_eq!((e.region_width(), e.region_height()), (2, 3));
    // sgpd carries it typed, byte-exact, and wrong lengths stay Unknown.
    check_entry(b"trif", &v, |x| matches!(x, SgpdEntry::Trif(_)));
    check_entry(b"trif", &t, |x| matches!(x, SgpdEntry::Trif(_)));
}

#[test]
fn scif_and_mvif_layouts_p133_to_135() {
    // B.2.11.2.2 (p133): groupID(8), primary_groupID(8), five flags, reserved(3),
    // tl_switching_distance(8); children only when groupID == primary_groupID.
    let mut v = vec![
        0x11,
        0x11,
        bits(&[(1, 1), (0, 1), (1, 1), (0, 1), (1, 1), (0x07, 3)]),
        0x22,
    ];
    let tiri = boxed(b"tiri", &[0; 13]);
    let svdr = boxed(b"svdr", &[0, 0, 0, 0]);
    let svpr = boxed(b"svpr", &[0, 0]);
    let tibr = boxed(b"tibr", &[0; 24]);
    let unknown = boxed(b"zz99", &[1, 2, 3]);
    v.extend_from_slice(&tiri);
    v.extend_from_slice(&svdr);
    v.extend_from_slice(&svpr);
    v.extend_from_slice(&tibr);
    v.extend_from_slice(&unknown);
    let e = ScalableGroupEntry::parse(&v).expect("scif");
    assert_eq!((e.group_id, e.primary_group_id), (0x11, 0x11));
    assert!(e.is_tier_idr && !e.no_inter_layer_pred_flag && e.use_ref_base_pic_flag);
    assert!(!e.store_base_rep_flag && e.is_tl_switching_point);
    assert_eq!(e.reserved, 7);
    assert_eq!(e.tl_switching_distance, 0x22);
    assert_eq!(e.children.len(), 5);
    assert!(matches!(e.children[0], NaluGroupChild::TierInfo(_)));
    assert!(matches!(
        e.children[1],
        NaluGroupChild::SvcDependencyRange(_)
    ));
    assert!(matches!(e.children[2], NaluGroupChild::PriorityRange(_)));
    assert!(matches!(e.children[3], NaluGroupChild::TierBitRate(_)));
    assert!(matches!(e.children[4], NaluGroupChild::Unknown { .. }));
    assert_eq!(bytes_of(&e), v);
    // Non-primary: 4 bytes, no children allowed.
    let np = [0x12, 0x11, 0x00, 0x22];
    let e = ScalableGroupEntry::parse(&np).expect("scif secondary");
    assert!(e.children.is_empty());
    assert_eq!(bytes_of(&e), np);
    assert!(ScalableGroupEntry::parse(&[0x12, 0x11, 0x00, 0x22, 0x00]).is_err());
    check_entry(b"scif", &np, |x| matches!(x, SgpdEntry::Scif(_)));
    check_entry(b"scif", &v, |x| matches!(x, SgpdEntry::Scif(_)));
    // B.2.11.3.2 (p135): reserved(4), is_tl_switching_point(1), reserved(3).
    let mut m = vec![0x21, 0x21, bits(&[(0xF, 4), (1, 1), (0x07, 3)]), 0x33];
    let vipr = boxed(b"vipr", &[0x00, 0x01, 0x00, 0x00, 0x00, 0x05]);
    let m2 = {
        let mut x = m.clone();
        x.extend_from_slice(&vipr);
        x
    };
    m = m2;
    let e = MultiviewGroupEntry::parse(&m).expect("mvif");
    assert_eq!((e.group_id, e.primary_group_id), (0x21, 0x21));
    assert_eq!(e.reserved_high, 0xF);
    assert!(e.is_tl_switching_point);
    assert_eq!(e.reserved_low, 7);
    assert_eq!(e.tl_switching_distance, 0x33);
    assert_eq!(e.children.len(), 1);
    assert!(matches!(e.children[0], NaluGroupChild::ViewPriority(_)));
    assert_eq!(bytes_of(&e), m);
    let np = [0x22, 0x21, 0x00, 0x33];
    let e = MultiviewGroupEntry::parse(&np).expect("mvif secondary");
    assert!(e.children.is_empty());
    assert_eq!(bytes_of(&e), np);
    check_entry(b"mvif", &np, |x| matches!(x, SgpdEntry::Mvif(_)));
    check_entry(b"mvif", &m, |x| matches!(x, SgpdEntry::Mvif(_)));
}

#[test]
fn scnm_dtrt_vipr_layouts_p136_to_138() {
    // B.3.2 (p136): reserved(8), NALU_count(8), NALU_count x groupID(8).
    for groups in [vec![], vec![0x07u8], vec![0x01, 0xFE, 0xFF]] {
        let mut v = vec![0x00, groups.len() as u8];
        v.extend_from_slice(&groups);
        let e = ScalableNaluMapEntry::parse(&v).expect("scnm");
        assert_eq!(e.nalu_count(), Some(groups.len() as u8));
        assert_eq!(e.reserved, 0);
        assert_eq!(bytes_of(&e), v);
        check_entry(b"scnm", &v, |x| matches!(x, SgpdEntry::Scnm(_)));
    }
    // B.4.2 (p137): tierCount(8), tierCount x { tierID(16), delta signed(16) }.
    for tiers in [
        vec![],
        vec![(1u16, -1i16)],
        vec![(1, -32768), (2, 32767), (0xFFFF, 0)],
    ] {
        let mut v = vec![tiers.len() as u8];
        for (id, d) in &tiers {
            v.extend_from_slice(&id.to_be_bytes());
            v.extend_from_slice(&d.to_be_bytes());
        }
        let e = DecodeRetimingEntry::parse(&v).expect("dtrt");
        assert_eq!(e.tier_count(), Some(tiers.len() as u8));
        assert_eq!(e.tiers.len(), tiers.len());
        if tiers.len() == 3 {
            assert_eq!(e.tiers[0].delta, -32768);
            assert_eq!(e.tiers[2].tier_id, 0xFFFF);
        }
        assert_eq!(bytes_of(&e), v);
        check_entry(b"dtrt", &v, |x| matches!(x, SgpdEntry::Dtrt(_)));
    }
    // B.5.2 (p137-138): ViewPriorityEntry holds a whole ViewPriorityBox: size(32),
    // 'vipr', then entries to the end of the box of reserved(6), view_id(10),
    // content_priority_id(32) (6 bytes each).
    let mut box_body = Vec::new();
    for (view, prio) in [(0x3FFu16, 0xDEAD_BEEFu32), (0x001, 1), (0, 0)] {
        box_body.extend_from_slice(&bits_pair(0, view));
        box_body.extend_from_slice(&u32b(prio));
    }
    let mut v = ((8 + box_body.len()) as u32).to_be_bytes().to_vec();
    v.extend_from_slice(b"vipr");
    v.extend_from_slice(&box_body);
    // Empty box (8 bytes) and one view.
    let empty = [0, 0, 0, 8, b'v', b'i', b'p', b'r'];
    let e0 = ViewPriorityEntry::parse(&empty).expect("vipr empty");
    assert!(e0.view_priority_box().views().is_empty());
    assert_eq!(bytes_of(&e0), empty);
    check_entry(b"vipr", &empty, |x| matches!(x, SgpdEntry::Vipr(_)));
    let one = [
        0, 0, 0, 14, b'v', b'i', b'p', b'r', 0x00, 0x05, 0x00, 0x00, 0x00, 0x09,
    ];
    let e1 = ViewPriorityEntry::parse(&one).expect("vipr one");
    assert_eq!(e1.view_priority_box().views()[0].view_id, 5);
    assert_eq!(bytes_of(&e1), one);
    let e = ViewPriorityEntry::parse(&v).expect("vipr");
    assert_eq!(e.encoded_len(), v.len());
    assert_eq!(e.view_priority_box().views().len(), 3);
    assert_eq!(e.view_priority_box().views()[0].view_id, 0x3FF);
    assert_eq!(
        e.view_priority_box().views()[0].content_priority_id,
        0xDEAD_BEEF
    );
    assert_eq!(bytes_of(&e), v);
    // With reserved bits set and the largest view_id.
    // reserved 0x28, view_id 0x3FF, content_priority_id all ones.
    let mut body2 = Vec::new();
    body2.extend_from_slice(&bits_pair(0x28, 0x3FF));
    body2.extend_from_slice(&u32b(0xFFFF_FFFF));
    let mut v2 = ((8 + body2.len()) as u32).to_be_bytes().to_vec();
    v2.extend_from_slice(b"vipr");
    v2.extend_from_slice(&body2);
    let e2 = ViewPriorityEntry::parse(&v2).expect("vipr reserved");
    assert_eq!(e2.view_priority_box().views()[0].reserved, 0x28);
    assert_eq!(e2.view_priority_box().views()[0].view_id, 0x3FF);
    assert_eq!(bytes_of(&e2), v2);
    check_entry(b"vipr", &v, |x| matches!(x, SgpdEntry::Vipr(_)));
    check_entry(b"vipr", &v2, |x| matches!(x, SgpdEntry::Vipr(_)));
    // A body that is not a whole box stays Unknown.
    let bad = sgpd_box(b"vipr", &[&box_body]);
    let b = SampleGroupDescriptionBox::parse(&bad).expect("sgpd");
    assert_eq!(b.entries, vec![SgpdEntry::Unknown(box_body)]);
}

/// reserved(6) then view_id(10), big-endian 16 bits.
fn bits_pair(reserved: u8, view_id: u16) -> [u8; 2] {
    let w = ((reserved as u16) << 10) | (view_id & 0x3FF);
    w.to_be_bytes()
}

#[test]
fn clause_10_7_to_10_10_layouts() {
    // 10.7.2 stmi: handler(32), num_items(32), item_id(32) each. 0, 1, 3 items.
    for ids in [vec![], vec![0xFFFF_FFFFu32], vec![1, 2, 0x8000_0000]] {
        let mut v = vec![0x6D, 0x64, 0x74, 0x61];
        v.extend_from_slice(&u32b(ids.len() as u32));
        for id in &ids {
            v.extend_from_slice(&u32b(*id));
        }
        let e = SampleToMetadataItemEntry::parse(&v).expect("stmi");
        assert_eq!(e.meta_box_handler_type(), u32::from_be_bytes(*b"mdta"));
        assert_eq!(e.num_items(), ids.len() as u32);
        assert_eq!(e.item_ids(), ids.as_slice());
        assert_eq!(bytes_of(&e), v);
        check_entry(b"stmi", &v, |x| matches!(x, SgpdEntry::Stmi(_)));
    }
    // 10.8.2 drap: DRAP_type(3), reserved(29).
    for (ty, res, word) in [
        (0u8, 0u32, 0u32),
        (3, 0, 0x6000_0000),
        (7, 0x1FFF_FFFF, 0xFFFF_FFFF),
    ] {
        let v = u32b(word);
        let e = VisualDrapEntry::parse(&v).expect("drap");
        assert_eq!(e.drap_type(), ty);
        assert_eq!(e.reserved(), res);
        assert_eq!(bytes_of(&e), v);
        check_entry(b"drap", &v, |x| matches!(x, SgpdEntry::Drap(_)));
    }
    // 10.9.2 pasr: hSpacing(32), vSpacing(32).
    let mut v = Vec::new();
    v.extend_from_slice(&u32b(1));
    v.extend_from_slice(&u32b(0xFFFF_FFFF));
    let e = PixelAspectRatioEntry::parse(&v).expect("pasr");
    assert_eq!((e.h_spacing(), e.v_spacing()), (1, 0xFFFF_FFFF));
    assert_eq!(bytes_of(&e), v);
    check_entry(b"pasr", &v, |x| matches!(x, SgpdEntry::Pasr(_)));
    // 10.10.2 casg: eight signed(32).
    let mut v = Vec::new();
    for x in [i32::MIN, -1, 0, 1, i32::MAX, -2, 3, -4] {
        v.extend_from_slice(&x.to_be_bytes());
    }
    let e = CleanApertureEntry::parse(&v).expect("casg");
    assert_eq!(e.clean_aperture_width_n(), i32::MIN);
    assert_eq!(e.clean_aperture_width_d(), -1);
    assert_eq!(e.clean_aperture_height_n(), 0);
    assert_eq!(e.clean_aperture_height_d(), 1);
    assert_eq!(e.horiz_off_n(), i32::MAX);
    assert_eq!(e.horiz_off_d(), -2);
    assert_eq!(e.vert_off_n(), 3);
    assert_eq!(e.vert_off_d(), -4);
    assert_eq!(bytes_of(&e), v);
    check_entry(b"casg", &v, |x| matches!(x, SgpdEntry::Casg(_)));
}

#[test]
fn gpp_layouts_tables_9_1_and_9_2() {
    // 9.2.1 Table 9.1 AnnexGstruc: count(16), per point tx(32), dec(32),
    // pre_dec_buf_size(32), init_pre(32), init_post(32).
    let mut v = vec![0, 3];
    for x in [
        1u32,
        2,
        3,
        4,
        5,
        0xFFFF_FFFF,
        6,
        7,
        8,
        9,
        10,
        11,
        12,
        13,
        14,
    ] {
        v.extend_from_slice(&u32b(x));
    }
    let e = PssAnnexGSampleGroupEntry::parse(&v).expect("3gag");
    assert_eq!(e.operation_point_count(), 3);
    assert_eq!(e.points.len(), 3);
    assert_eq!(
        (
            e.points[1].tx_byte_rate,
            e.points[1].dec_byte_rate,
            e.points[1].pre_dec_buf_size,
            e.points[1].init_pre_dec_buf_period,
            e.points[1].init_post_dec_buf_period,
        ),
        (0xFFFF_FFFF, 6, 7, 8, 9)
    );
    assert_eq!(bytes_of(&e), v);
    check_entry(b"3gag", &v, |x| matches!(x, SgpdEntry::Gag3g(_)));
    // 9.2.2 Table 9.2 AVCHRDstruc: count(16), per point tx(32),
    // pre_dec_buf_size(32), post_dec_buf_size(32), init_pre(32), init_post(32).
    let mut w = vec![0, 1];
    for x in [0x8000_0000u32, 2, 3, 4, 0xFFFF_FFFF] {
        w.extend_from_slice(&u32b(x));
    }
    let e = VideoHrdSampleGroupEntry::parse(&w).expect("avcb");
    assert_eq!(e.operation_point_count(), 1);
    assert_eq!(
        (
            e.points[0].tx_byte_rate,
            e.points[0].pre_dec_buf_size,
            e.points[0].post_dec_buf_size,
            e.points[0].init_pre_dec_buf_period,
            e.points[0].init_post_dec_buf_period,
        ),
        (0x8000_0000, 2, 3, 4, 0xFFFF_FFFF)
    );
    assert_eq!(bytes_of(&e), w);
    check_entry(b"avcb", &w, |x| matches!(x, SgpdEntry::Avcb(_)));
    // Three points, each field distinct.
    let mut three = vec![0, 3];
    for p in 0..3u32 {
        for f in 0..5u32 {
            three.extend_from_slice(&u32b(0x0100 * (p + 1) + f + 1));
        }
    }
    let e = VideoHrdSampleGroupEntry::parse(&three).expect("avcb 3");
    assert_eq!(e.operation_point_count(), 3);
    assert_eq!(e.points[2].init_post_dec_buf_period, 0x0305);
    assert_eq!(bytes_of(&e), three);
    // operation_point_count shall be > 0.
    assert!(PssAnnexGSampleGroupEntry::parse(&[0, 0]).is_err());
    assert!(VideoHrdSampleGroupEntry::parse(&[0, 0]).is_err());
}

#[test]
fn forged_count_sgpd_allocates_nothing() {
    // entry_count 0xFFFF_FFFF in a v1 default_length 0 box: 16-byte prefix only.
    let mut body = vec![1, 0, 0, 0];
    body.extend_from_slice(b"stmi");
    body.extend_from_slice(&u32b(0));
    body.extend_from_slice(&u32b(0xFFFF_FFFF));
    let before = test_alloc::ThreadCapped::<ALLOC_BUDGET>::live();
    test_alloc::ThreadCapped::<ALLOC_BUDGET>::reset_peak();
    let r = SampleGroupDescriptionBox::parse_body(&body);
    assert!(r.is_err(), "{r:?}");
    let peak = test_alloc::ThreadCapped::<ALLOC_BUDGET>::peak();
    assert!(
        peak - before < 4096,
        "forged entry_count allocated {}",
        peak - before
    );
    // Forged inner counts refuse the entry and allocate nothing proportional.
    let cases: [(&[u8; 4], Vec<u8>); 7] = [
        (
            b"stmi",
            [b"mdta".as_slice(), &u32b(0xFFFF_FFFF), &u32b(1)].concat(),
        ),
        (b"3gag", vec![0xFF, 0xFF, 0, 0, 0, 0]),
        (b"avcb", vec![0xFF, 0xFF, 0, 0, 0, 0]),
        (b"nalm", vec![0x03, 0xFF, 0xFF, 0, 0, 0, 0]),
        (b"linf", vec![0x3F, 0, 0, 0]),
        (b"dtrt", vec![0xFF, 0, 1, 0, 2]),
        (b"avss", vec![0, 1, 0, 0, 0xFF]),
    ];
    test_alloc::ThreadCapped::<ALLOC_BUDGET>::reset_peak();
    let before2 = test_alloc::ThreadCapped::<ALLOC_BUDGET>::live();
    for (code, entry) in &cases {
        let n = sgpd_box(code, &[entry]);
        let b = SampleGroupDescriptionBox::parse(&n).expect("sgpd");
        assert_eq!(
            b.entries,
            vec![SgpdEntry::Unknown(entry.clone())],
            "{code:?}"
        );
        assert_eq!(bytes_of(&b), n);
    }
    let peak2 = test_alloc::ThreadCapped::<ALLOC_BUDGET>::peak();
    assert!(
        peak2 - before2 < 1 << 16,
        "forged inner counts allocated {}",
        peak2 - before2
    );
}
