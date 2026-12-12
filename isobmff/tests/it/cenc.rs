//! Real-fixture round-trip tests for CENC encryption boxes (#429).
//!
//! These tests navigate the container hierarchy in a real CENC MP4 file
//! (`fixtures/mp4/cenc.mp4`) and verify byte-exact round-trip for each box.
//!
//! The fixture was authored by ffmpeg with `cenc-aes-ctr` scheme and carries
//! `tenc`/`senc`/`saiz`/`saio`/`schm`/`frma`/`sinf`.

use broadcast_core::{Parse, Serialize};
use isobmff::cenc::{
    OriginalFormatBox, ProtectionSchemeInfoBox, ProtectionSystemSpecificHeaderBox,
    SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION, SampleAuxInfoOffsetsBox, SampleAuxInfoSizesBox,
    SampleEncryptionBox, SchemeInformationBox, SchemeTypeBox, TrackEncryptionBox,
};

fn find_box<'a>(data: &'a [u8], fourcc: &[u8; 4]) -> &'a [u8] {
    let pos = data
        .windows(4)
        .position(|w| w == fourcc)
        .unwrap_or_else(|| {
            panic!(
                "{} four-CC must be present",
                std::str::from_utf8(fourcc).unwrap()
            )
        });
    let start = pos - 4;
    let size = u32::from_be_bytes([
        data[start],
        data[start + 1],
        data[start + 2],
        data[start + 3],
    ]) as usize;
    &data[start..start + size]
}

#[test]
fn tenc_round_trip() {
    let data = std::fs::read(test_fixtures::path("mp4/cenc.mp4")).expect("fixture must exist");
    let tenc_bytes = find_box(&data, b"tenc");

    let tenc = TrackEncryptionBox::parse_box(tenc_bytes).expect("parse tenc");
    assert_eq!(tenc.version, 0);
    assert_eq!(tenc.default_is_protected, 1);
    assert_eq!(tenc.default_per_sample_iv_size, 8);
    let expected_kid = [
        0xa7, 0xe6, 0x1c, 0x37, 0x3e, 0x21, 0x90, 0x33, 0xc2, 0x10, 0x91, 0xfa, 0x60, 0x7b, 0xf3,
        0xb8,
    ];
    assert_eq!(tenc.default_kid, expected_kid);
    assert_eq!(tenc.default_constant_iv, None);

    // Byte-exact round-trip
    let mut out = vec![0u8; tenc.serialized_len()];
    let n = tenc.serialize_into(&mut out).unwrap();
    assert_eq!(&out[..n], tenc_bytes, "tenc round-trip byte-exact");
}

#[test]
fn tenc_mutation_changes_bytes() {
    let data = std::fs::read(test_fixtures::path("mp4/cenc.mp4")).expect("fixture must exist");
    let tenc_bytes = find_box(&data, b"tenc");
    let mut tenc = TrackEncryptionBox::parse_box(tenc_bytes).unwrap();
    let original = {
        let mut buf = vec![0u8; tenc.serialized_len()];
        tenc.serialize_into(&mut buf).unwrap();
        buf
    };
    tenc.default_is_protected = 0;
    let mutated = {
        let mut buf = vec![0u8; tenc.serialized_len()];
        tenc.serialize_into(&mut buf).unwrap();
        buf
    };
    assert_ne!(mutated, original, "mutation must change bytes");
}

#[test]
fn schm_round_trip() {
    let data = std::fs::read(test_fixtures::path("mp4/cenc.mp4")).expect("fixture must exist");
    let schm_bytes = find_box(&data, b"schm");

    // Parse full box manually: version+flags then body
    let version = schm_bytes[8];
    let flags = u32::from_be_bytes([0, schm_bytes[9], schm_bytes[10], schm_bytes[11]]);
    let schm = SchemeTypeBox::parse_body(&schm_bytes[12..], version, flags).expect("parse schm");
    assert_eq!(schm.version, 0);
    assert_eq!(&schm.scheme_type, b"cenc");
    assert_eq!(schm.scheme_version, 0x0001_0000);
    assert_eq!(schm.flags, 0, "this fixture's schm carries no scheme URI");
    assert!(
        schm.scheme_uri.is_none(),
        "flags bit 0 is clear, so a URI must not be read"
    );

    let mut out = vec![0u8; schm.serialized_len()];
    let n = schm.serialize_into(&mut out).unwrap();
    assert_eq!(&out[..n], schm_bytes, "schm round-trip byte-exact");
}

#[test]
fn frma_round_trip() {
    let data = std::fs::read(test_fixtures::path("mp4/cenc.mp4")).expect("fixture must exist");
    let frma_bytes = find_box(&data, b"frma");

    let frma = OriginalFormatBox::parse(frma_bytes).expect("parse frma");
    assert_eq!(&frma.data_format, b"avc1");

    let mut out = vec![0u8; frma.serialized_len()];
    let n = frma.serialize_into(&mut out).unwrap();
    assert_eq!(&out[..n], frma_bytes, "frma round-trip byte-exact");
}

#[test]
fn senc_round_trip() {
    let data = std::fs::read(test_fixtures::path("mp4/cenc.mp4")).expect("fixture must exist");
    let senc_bytes = find_box(&data, b"senc");

    let version = senc_bytes[8];
    let flags = u32::from_be_bytes([0, senc_bytes[9], senc_bytes[10], senc_bytes[11]]);
    assert_eq!(
        flags & SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION,
        SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION,
        "UseSubSampleEncryption must be set"
    );

    // Per-sample IV size from tenc: 8
    let senc =
        SampleEncryptionBox::parse_body(&senc_bytes[12..], version, flags, 8).expect("parse senc");
    assert_eq!(senc.version, 0);
    assert_eq!(senc.entries.len(), 15, "15 samples");
    // Each entry has an 8-byte IV
    assert_eq!(senc.entries[0].initialization_vector.len(), 8);
    // Subsamples: 5 ranges per sample (from hex)
    assert!(!senc.entries[0].subsamples.is_empty());

    let mut out = vec![0u8; senc.serialized_len()];
    let n = senc.serialize_into(&mut out).unwrap();
    assert_eq!(&out[..n], senc_bytes, "senc round-trip byte-exact");
}

#[test]
fn senc_mutation_changes_bytes() {
    let data = std::fs::read(test_fixtures::path("mp4/cenc.mp4")).expect("fixture must exist");
    let senc_bytes = find_box(&data, b"senc");
    let version = senc_bytes[8];
    let flags = u32::from_be_bytes([0, senc_bytes[9], senc_bytes[10], senc_bytes[11]]);
    let mut senc = SampleEncryptionBox::parse_body(&senc_bytes[12..], version, flags, 8).unwrap();
    let original = {
        let mut buf = vec![0u8; senc.serialized_len()];
        senc.serialize_into(&mut buf).unwrap();
        buf
    };
    senc.entries[0].initialization_vector[0] ^= 1;
    let mutated = {
        let mut buf = vec![0u8; senc.serialized_len()];
        senc.serialize_into(&mut buf).unwrap();
        buf
    };
    assert_ne!(mutated, original, "IV mutation must change bytes");
}

#[test]
fn saiz_round_trip() {
    let data = std::fs::read(test_fixtures::path("mp4/cenc.mp4")).expect("fixture must exist");
    let saiz_bytes = find_box(&data, b"saiz");

    let saiz = SampleAuxInfoSizesBox::parse_box(saiz_bytes).expect("parse saiz");
    assert_eq!(saiz.version, 0);
    assert_eq!(saiz.default_sample_info_size, 0);
    assert_eq!(saiz.sample_info_sizes.len(), 15);
    assert_eq!(saiz.sample_info_sizes[0], 0x28);

    let mut out = vec![0u8; saiz.serialized_len()];
    let n = saiz.serialize_into(&mut out).unwrap();
    assert_eq!(&out[..n], saiz_bytes, "saiz round-trip byte-exact");
}

#[test]
fn saio_round_trip() {
    let data = std::fs::read(test_fixtures::path("mp4/cenc.mp4")).expect("fixture must exist");
    let saio_bytes = find_box(&data, b"saio");

    let saio = SampleAuxInfoOffsetsBox::parse_box(saio_bytes).expect("parse saio");
    assert_eq!(saio.version, 0);
    assert_eq!(saio.offsets.len(), 1);
    assert_eq!(saio.offsets[0], 0x5DA6);

    let mut out = vec![0u8; saio.serialized_len()];
    let n = saio.serialize_into(&mut out).unwrap();
    assert_eq!(&out[..n], saio_bytes, "saio round-trip byte-exact");
}

#[test]
fn sinf_round_trip() {
    let data = std::fs::read(test_fixtures::path("mp4/cenc.mp4")).expect("fixture must exist");
    let sinf_bytes = find_box(&data, b"sinf");

    let sinf = ProtectionSchemeInfoBox::parse(sinf_bytes).expect("parse sinf");
    assert_eq!(
        &sinf.original_format.as_ref().expect("frma").data_format,
        b"avc1"
    );
    let schm = sinf.scheme_type.as_ref().expect("sinf must have schm");
    assert_eq!(&schm.scheme_type, b"cenc");
    let schi = sinf.scheme_info.as_ref().expect("sinf must have schi");
    let tenc = schi.tenc.as_ref().expect("schi must have tenc");
    assert_eq!(tenc.default_is_protected, 1);
    assert_eq!(tenc.default_per_sample_iv_size, 8);

    let mut out = vec![0u8; sinf.serialized_len()];
    let n = sinf.serialize_into(&mut out).unwrap();
    assert_eq!(&out[..n], sinf_bytes, "sinf round-trip byte-exact");
}

#[test]
fn pssh_spec_vector_round_trip() {
    // Widevine system ID
    let system_id = [
        0xed, 0xef, 0x8b, 0xa9, 0x79, 0xd6, 0x4a, 0xce, 0xa3, 0xc8, 0x27, 0xdc, 0xd5, 0x1d, 0x21,
        0xed,
    ];
    let data = vec![0x08, 0x01, 0x12, 0x10, 0x00, 0x00, 0x00, 0x00];
    let pssh = ProtectionSystemSpecificHeaderBox {
        version: 0,
        system_id,
        kids: Vec::new(),
        data: data.clone(),
    };

    let mut buf = vec![0u8; pssh.serialized_len()];
    let n = pssh.serialize_into(&mut buf).unwrap();

    // Parse back from full box bytes
    let version = buf[8];
    let _flags = u32::from_be_bytes([0, buf[9], buf[10], buf[11]]);
    let parsed = ProtectionSystemSpecificHeaderBox::parse_body(&buf[12..], version).unwrap();
    assert_eq!(parsed.version, 0);
    assert_eq!(parsed.system_id, system_id);
    assert_eq!(parsed.data, data);
    assert!(parsed.kids.is_empty());

    // Byte-exact round-trip
    let mut out2 = vec![0u8; parsed.serialized_len()];
    let n2 = parsed.serialize_into(&mut out2).unwrap();
    assert_eq!(&out2[..n2], &buf[..n]);
}

#[test]
fn schi_round_trip() {
    let data = std::fs::read(test_fixtures::path("mp4/cenc.mp4")).expect("fixture must exist");
    let schi_bytes = find_box(&data, b"schi");

    let schi = SchemeInformationBox::parse(schi_bytes).expect("parse schi");
    let tenc = schi.tenc.as_ref().expect("schi must have tenc");
    assert_eq!(tenc.default_is_protected, 1);

    let mut out = vec![0u8; schi.serialized_len()];
    let n = schi.serialize_into(&mut out).unwrap();
    assert_eq!(&out[..n], schi_bytes, "schi round-trip byte-exact");
}

/// The progressive (`stbl`-level) `senc` must reach every sample through the
/// streaming reader, not only the fragmented (`traf`-level) one. `cenc.mp4`
/// is ffmpeg's progressive CENC layout: one `senc` inside `stbl` covering all
/// 15 samples (Common Encryption, de facto).
#[test]
fn progressive_senc_is_surfaced_per_sample() {
    use isobmff::ReaderConfig;
    use isobmff::driver::{DriverStep, FileReader};

    let path = test_fixtures::path("mp4/cenc.mp4");
    let file = std::fs::File::open(&path).expect("open fixture");
    let mut reader = FileReader::new(
        file,
        ReaderConfig::new(test_harness::isobmff_limits()).with_total_len(None),
    )
    .expect("wrap file");
    let mut samples = 0usize;
    loop {
        match reader.step().expect("driver step") {
            DriverStep::Sample(sample) => {
                let aux = sample
                    .aux
                    .as_ref()
                    .expect("a progressive protected sample carries its senc entry");
                assert_eq!(aux.initialization_vector.len(), 8, "tenc IV size");
                assert!(!aux.subsamples.is_empty(), "subsample encryption");
                samples += 1;
            }
            DriverStep::Done => break,
            _ => {}
        }
    }
    assert_eq!(samples, 15, "every senc entry reached its sample");
}

/// `cenc.mp4` with a `seig` `sgpd` of two keys and an `sbgp` mapping samples
/// 0-4 to the first, 5-9 to no group and 10-14 to the second, appended to the
/// protected track's `stbl` (the `moov` follows the `mdat`, so no chunk
/// offset moves).
fn cenc_with_key_rotation() -> Vec<u8> {
    use isobmff::sample_groups::{SampleToGroupBox, SbgpEntry};
    let sbgp = SampleToGroupBox {
        version: 0,
        flags: 0,
        grouping_type: isobmff::sample_groups::GROUPING_TYPE_SEIG,
        grouping_type_parameter: None,
        entries: [(5, 1), (5, 0), (5, 2)]
            .into_iter()
            .map(|(sample_count, group_description_index)| SbgpEntry {
                sample_count,
                group_description_index,
            })
            .collect(),
    };
    cenc_with_key_rotation_mapping(sbgp.try_to_bytes().expect("sbgp"))
}

/// The same rotation as [`cenc_with_key_rotation`], mapped through a `csgp`
/// (ISO/IEC 14496-12:2026 §8.9.5.2, four-bit fields, three one-index
/// patterns of five samples).
fn cenc_with_compact_key_rotation() -> Vec<u8> {
    let mut body = vec![0, 0, 0, 0];
    body.extend_from_slice(b"seig");
    body.extend_from_slice(&3u32.to_be_bytes());
    body.extend_from_slice(&[0x15, 0x15, 0x15, 0x10, 0x20]);
    let mut csgp = Vec::new();
    csgp.extend_from_slice(&u32::try_from(body.len() + 8).expect("len").to_be_bytes());
    csgp.extend_from_slice(b"csgp");
    csgp.extend_from_slice(&body);
    cenc_with_key_rotation_mapping(csgp)
}

fn cenc_with_key_rotation_mapping(mapping: Vec<u8>) -> Vec<u8> {
    use isobmff::cenc::SampleEncryptionGroupEntry;
    use isobmff::sample_groups::{GROUPING_TYPE_SEIG, SampleGroupDescriptionBox, SgpdEntry};
    let data = test_fixtures::read("mp4/cenc.mp4");
    let entry = |kid: u8| {
        let entry = SampleEncryptionGroupEntry::new(0, 0, 1, 8, [kid; 16], None);
        let mut bytes = vec![0u8; entry.serialized_len()];
        entry.serialize_into(&mut bytes).expect("seig entry");
        SgpdEntry::Unknown(bytes)
    };
    let sgpd = SampleGroupDescriptionBox {
        version: 1,
        flags: 0,
        grouping_type: GROUPING_TYPE_SEIG,
        default_length: 20,
        default_group_description_index: None,
        entries: vec![entry(0xAA), entry(0xBB)],
    };
    let mut extra = sgpd.try_to_bytes().expect("sgpd");
    extra.extend_from_slice(&mapping);
    let mut out = data.clone();
    let mut at = 0usize;
    let mut end = data.len();
    let mut stbl_end = None;
    while at + 8 <= end {
        let size = u32::from_be_bytes(data[at..at + 4].try_into().expect("size")) as usize;
        let fourcc = &data[at + 4..at + 8];
        if matches!(fourcc, b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl") {
            let grown = u32::try_from(size + extra.len()).expect("size fits");
            out[at..at + 4].copy_from_slice(&grown.to_be_bytes());
            if fourcc == b"stbl" {
                stbl_end = Some(at + size);
                break;
            }
            end = at + size;
            at += 8;
            continue;
        }
        at += size;
    }
    let stbl_end = stbl_end.expect("a stbl");
    out.splice(stbl_end..stbl_end, extra);
    out
}

/// Issue #4300: a protected track with `seig` key rotation is read, not
/// dropped. Each sample carries the group entry that names its key (none for
/// a sample in no group), its per-sample IV is still read from `senc`, and the
/// track lists the keys it rotates through. Nothing is decrypted.
#[test]
fn key_rotation_is_carried_per_sample_not_a_dropped_track() {
    assert_rotation_read(cenc_with_key_rotation());
}

/// Issue #4318 item 2: the same rotation through a `csgp` delivers the same
/// per-sample keys.
#[test]
fn key_rotation_through_a_compact_sample_to_group_box_is_read() {
    assert_rotation_read(cenc_with_compact_key_rotation());
}

fn assert_rotation_read(file: Vec<u8>) {
    use isobmff::driver::{DriverStep, FileReader};
    use isobmff::{ReaderConfig, SampleOrder};
    use std::io::Cursor;
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(file.len() as u64))
        .with_order(SampleOrder::File);
    let mut reader = FileReader::new(Cursor::new(file), config).expect("reader");
    let mut kids = Vec::new();
    let mut groups = 0;
    let mut damages = Vec::new();
    loop {
        match reader.step().expect("step") {
            DriverStep::Tracks(tracks) => {
                groups = tracks
                    .iter()
                    .map(|track| track.encryption_groups.len())
                    .sum();
            }
            DriverStep::Sample(sample) => {
                assert!(sample.aux.is_some(), "the per-sample IV is still read");
                kids.push(
                    sample
                        .encryption_group
                        .map(|group| group.single_key().expect("single key").kid()[0]),
                );
            }
            DriverStep::Damage(damage) => damages.push(damage),
            DriverStep::Done => break,
            _ => {}
        }
    }
    assert!(damages.is_empty(), "{damages:?}");
    assert_eq!(groups, 2, "the track lists both keys");
    let mut expected = vec![Some(0xAA); 5];
    expected.extend([None; 5]);
    expected.extend([Some(0xBB); 5]);
    assert_eq!(kids, expected);
}

/// A progressive `senc` whose declared count disagrees with the sample count
/// is refused before any per-sample state is built from the sample table: the
/// reader still delivers the samples, without their IVs.
#[test]
fn a_senc_count_that_disagrees_with_the_samples_is_not_expanded() {
    use isobmff::driver::{DriverStep, FileReader};
    use isobmff::{ReaderConfig, SampleOrder};
    use std::io::Cursor;
    let mut file = cenc_with_key_rotation();
    let senc = file
        .windows(4)
        .position(|window| window == b"senc")
        .expect("a senc box");
    let count_at = senc + 4 + 4;
    let declared = u32::from_be_bytes(file[count_at..count_at + 4].try_into().expect("count"));
    file[count_at..count_at + 4].copy_from_slice(&(declared + 1).to_be_bytes());
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(file.len() as u64))
        .with_order(SampleOrder::File);
    let mut reader = FileReader::new(Cursor::new(file), config).expect("reader");
    let (mut samples, mut with_aux, mut damages) = (0usize, 0usize, 0usize);
    loop {
        match reader.step().expect("step") {
            DriverStep::Sample(sample) => {
                samples += 1;
                with_aux += usize::from(sample.aux.is_some());
            }
            DriverStep::Damage(_) => damages += 1,
            DriverStep::Done => break,
            _ => {}
        }
    }
    assert_eq!((samples, with_aux), (15, 0));
    let _ = damages;
}

const AMD1_PREVIEW: &str =
    "private/specs-verified/mpeg/isobmff/cenc/iso-iec-23001-7-2016-amd1-2019-preview.md";

fn ienc_bytes(version: u8, body: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&u32::try_from(12 + body.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(b"ienc");
    bytes.extend_from_slice(&[version, 0, 0, 0]);
    bytes.extend_from_slice(body);
    bytes
}

/// Amd 1 8.3.2 version 0 (cited in `AMD1_PREVIEW`): reserved, reserved, then
/// `num_keys` keys, the second with a constant IV (size 0).
#[test]
fn ienc_version_zero_is_read_and_written_from_the_published_syntax() {
    let mut body = vec![0, 0, 2, 8];
    body.extend_from_slice(&[0xA1; 16]);
    body.push(0);
    body.extend_from_slice(&[0xB2; 16]);
    body.extend_from_slice(&[4, 1, 2, 3, 4]);
    let bytes = ienc_bytes(0, &body);
    let ienc = isobmff::cenc::ItemEncryptionBox::parse(&bytes).expect(AMD1_PREVIEW);
    assert_eq!(ienc.version(), 0);
    assert_eq!((ienc.crypt_byte_block(), ienc.skip_byte_block()), (0, 0));
    assert_eq!(ienc.keys().len(), 2);
    assert_eq!(ienc.keys()[0].per_sample_iv_size(), 8);
    assert_eq!(ienc.keys()[0].kid(), &[0xA1; 16]);
    assert_eq!(ienc.keys()[0].constant_iv(), None);
    assert_eq!(ienc.keys()[1].per_sample_iv_size(), 0);
    assert_eq!(ienc.keys()[1].constant_iv(), Some(&[1, 2, 3, 4][..]));
    assert_eq!(ienc.try_to_bytes().unwrap(), bytes);
}

/// Version 1 replaces the second reserved byte by the crypt/skip pattern.
#[test]
fn ienc_version_one_carries_the_pattern() {
    let mut body = vec![0, 0x19, 1, 16];
    body.extend_from_slice(&[7; 16]);
    let bytes = ienc_bytes(1, &body);
    let ienc = isobmff::cenc::ItemEncryptionBox::parse(&bytes).expect("ienc");
    assert_eq!((ienc.crypt_byte_block(), ienc.skip_byte_block()), (1, 9));
    assert_eq!(ienc.try_to_bytes().unwrap(), bytes);
    let built = isobmff::cenc::ItemEncryptionBox::with_pattern(
        1,
        9,
        vec![isobmff::cenc::SeigKey::new(16, [7; 16], None)],
    );
    assert_eq!(built.try_to_bytes().unwrap(), bytes);
}

#[test]
fn ienc_keeps_its_fullbox_flags_on_rewrite() {
    let mut body = vec![0, 0, 1, 16];
    body.extend_from_slice(&[7; 16]);
    let mut bytes = ienc_bytes(0, &body);
    bytes[9..12].copy_from_slice(&[0x12, 0x34, 0x56]);
    let ienc = isobmff::cenc::ItemEncryptionBox::parse(&bytes).expect("ienc");
    assert_eq!(ienc.flags(), 0x0012_3456);
    assert_eq!(ienc.try_to_bytes().unwrap(), bytes);
}

#[test]
fn ienc_refuses_a_key_count_the_box_cannot_hold() {
    let bytes = ienc_bytes(0, &[0, 0, 255]);
    assert!(isobmff::cenc::ItemEncryptionBox::parse(&bytes).is_err());
}

#[test]
fn ienc_is_an_item_property() {
    let bytes = ienc_bytes(0, &{
        let mut body = vec![0, 0, 1, 16];
        body.extend_from_slice(&[9; 16]);
        body
    });
    let boxed = isobmff::box_types::parse_box(&bytes).expect("box").0;
    let property = isobmff::image::ItemProperty::parse_box(boxed.bytes).expect("property");
    assert!(matches!(property, isobmff::image::ItemProperty::Ienc(_)));
    assert_eq!(property.try_to_bytes().unwrap(), bytes);
}

fn tenc_with(version: u8, iv_size: u8, constant_iv: Option<Vec<u8>>) -> TrackEncryptionBox {
    TrackEncryptionBox {
        wire: Default::default(),
        version,
        default_crypt_byte_block: 0,
        default_skip_byte_block: 0,
        default_is_protected: 1,
        default_per_sample_iv_size: iv_size,
        default_kid: [0x11; 16],
        default_constant_iv: constant_iv,
    }
}

/// A constant IV is on the wire exactly when the track is protected and its
/// per-sample IV size is 0: the condition Bento4 `mp4encrypt` and GPAC
/// `cecrypt` both write and GPAC and Bento4 `mp4dump` both read (GPAC reports
/// a longer box as having extra bytes). A box that holds a constant IV beside
/// a non-zero IV size cannot be written back as it was parsed, so it is
/// refused rather than written as a box the tools read differently.
#[test]
fn tenc_constant_iv_beside_a_per_sample_iv_size_is_refused_on_write() {
    let tenc = tenc_with(1, 16, Some(vec![0xaa; 16]));
    let mut out = vec![0u8; 64];
    assert!(tenc.serialize_into(&mut out).is_err());
}

#[test]
fn tenc_constant_iv_round_trips_when_the_per_sample_size_is_zero() {
    let tenc = tenc_with(1, 0, Some(vec![0xaa; 16]));
    let mut out = vec![0u8; tenc.serialized_len()];
    tenc.serialize_into(&mut out).expect("serialize");
    assert_eq!(TrackEncryptionBox::parse_box(&out).expect("parse"), tenc);
}

fn interop_files() -> Vec<std::path::PathBuf> {
    let mut files: Vec<_> = std::fs::read_dir(test_fixtures::path("mp4/cenc-interop"))
        .expect("fixture directory")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "mp4"))
        .collect();
    files.sort();
    files
}

fn boxes_named<'a>(data: &'a [u8], fourcc: &[u8; 4]) -> Vec<&'a [u8]> {
    let mut found = Vec::new();
    let mut from = 0usize;
    while let Some(at) = data[from..].windows(4).position(|w| w == fourcc) {
        let type_at = from + at;
        from = type_at + 1;
        let Some(start) = type_at.checked_sub(4) else {
            continue;
        };
        let size = u32::from_be_bytes(data[start..start + 4].try_into().expect("size")) as usize;
        if size >= 12 && start + size <= data.len() {
            found.push(&data[start..start + size]);
        }
    }
    found
}

/// Every `tenc`, `pssh`, `schm`, `saiz` and `saio` that Bento4 `mp4encrypt`,
/// GPAC `cecrypt` and FFmpeg wrote parses and writes back byte for byte.
#[test]
fn the_protection_boxes_of_every_tool_file_rewrite_byte_identically() {
    let mut seen = [0usize; 5];
    for path in interop_files() {
        let data = std::fs::read(&path).expect("read");
        let name = path.display().to_string();
        for bytes in boxes_named(&data, b"tenc") {
            let parsed = TrackEncryptionBox::parse_box(bytes).expect("tenc");
            assert_eq!(parsed.try_to_bytes().expect("write"), bytes, "{name}: tenc");
            seen[0] += 1;
        }
        for bytes in boxes_named(&data, b"pssh") {
            let parsed = ProtectionSystemSpecificHeaderBox::parse_box(bytes).expect("pssh");
            assert_eq!(parsed.to_vec().expect("write"), bytes, "{name}: pssh");
            seen[1] += 1;
        }
        for bytes in boxes_named(&data, b"schm") {
            let flags = u32::from_be_bytes([0, bytes[9], bytes[10], bytes[11]]);
            let parsed = SchemeTypeBox::parse_body(&bytes[12..], bytes[8], flags).expect("schm");
            assert_eq!(parsed.try_to_bytes().expect("write"), bytes, "{name}: schm");
            seen[2] += 1;
        }
        for bytes in boxes_named(&data, b"saiz") {
            let parsed = SampleAuxInfoSizesBox::parse_box(bytes).expect("saiz");
            assert_eq!(parsed.try_to_bytes().expect("write"), bytes, "{name}: saiz");
            seen[3] += 1;
        }
        for bytes in boxes_named(&data, b"saio") {
            let parsed = SampleAuxInfoOffsetsBox::parse_box(bytes).expect("saio");
            assert_eq!(parsed.try_to_bytes().expect("write"), bytes, "{name}: saio");
            seen[4] += 1;
        }
    }
    assert!(seen.iter().all(|count| *count > 15), "{seen:?}");
}

/// The 68-byte version 1 `pssh` of the W3C `cenc` initialization data format
/// Note (2026-06-04, section 4.2, `private/specs/eme-initdata-cenc.html`): the
/// Common SystemID, two key identifiers and no data.
#[test]
fn the_w3c_common_system_id_pssh_example_round_trips() {
    const EXAMPLE: [u8; 68] = [
        0x00, 0x00, 0x00, 0x44, 0x70, 0x73, 0x73, 0x68, 0x01, 0x00, 0x00, 0x00, 0x10, 0x77, 0xef,
        0xec, 0xc0, 0xb2, 0x4d, 0x02, 0xac, 0xe3, 0x3c, 0x1e, 0x52, 0xe2, 0xfb, 0x4b, 0x00, 0x00,
        0x00, 0x02, b'0', b'1', b'2', b'3', b'4', b'5', b'6', b'7', b'8', b'9', b'0', b'1', b'2',
        b'3', b'4', b'5', b'A', b'B', b'C', b'D', b'E', b'F', b'G', b'H', b'I', b'J', b'K', b'L',
        b'M', b'N', b'O', b'P', 0x00, 0x00, 0x00, 0x00,
    ];
    let parsed = ProtectionSystemSpecificHeaderBox::parse_box(&EXAMPLE).expect("pssh");
    assert_eq!(parsed.version, 1);
    assert_eq!(parsed.system_id, EXAMPLE[12..28]);
    assert_eq!(parsed.kids, [*b"0123456789012345", *b"ABCDEFGHIJKLMNOP"]);
    assert!(parsed.data.is_empty());
    assert_eq!(parsed.to_vec().expect("write"), EXAMPLE);
}

fn attribute<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let key = format!(" {name}=\"");
    let start = line.find(&key)? + key.len();
    let end = line[start..].find('"')?;
    Some(&line[start..start + end])
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

/// Our parse of the `schm`, `tenc` and the first `senc` entry of every tool
/// file agrees field by field with two other readers' dumps: Bento4 `mp4dump`
/// (JSON) and GPAC `MP4Box -diso` (XML). A tool that is not installed skips
/// its half loudly; `REQUIRE_EXTERNAL_TOOLS` makes that a failure.
#[test]
fn schm_tenc_and_senc_fields_agree_with_the_mp4dump_and_mp4box_dumps() {
    let dump =
        test_fixtures::process::require_tool_lenient("mp4dump", "--version", "REQUIRE_MP4DUMP");
    let diso = test_fixtures::process::require_tool("MP4Box", "-version", "REQUIRE_MP4BOX");
    if !(dump || diso) {
        return;
    }
    let dir = test_fixtures::process::scratch_dir("cenc_dump");
    for path in interop_files() {
        let data = std::fs::read(&path).expect("read");
        let name = path.display().to_string();
        let Some(schm_bytes) = boxes_named(&data, b"schm").first().copied() else {
            continue;
        };
        let flags = u32::from_be_bytes([0, schm_bytes[9], schm_bytes[10], schm_bytes[11]]);
        let schm =
            SchemeTypeBox::parse_body(&schm_bytes[12..], schm_bytes[8], flags).expect("schm");
        let Some(tenc_bytes) = boxes_named(&data, b"tenc").first().copied() else {
            continue;
        };
        let tenc = TrackEncryptionBox::parse_box(tenc_bytes).expect("tenc");
        let scheme = String::from_utf8(schm.scheme_type.to_vec()).expect("scheme");
        let kid = hex_of(&tenc.default_kid);

        if dump {
            let out = test_fixtures::process::output_bounded(
                std::process::Command::new(test_fixtures::process::tool("mp4dump"))
                    .args(["--format", "json", "--verbosity", "3"])
                    .arg(&path),
                std::time::Duration::from_secs(60),
            )
            .expect("mp4dump");
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(
                text.contains(&format!("\"scheme_type\": \"{scheme}\"")),
                "{name}: scheme"
            );
            assert!(
                text.contains(&format!(
                    "\"default_Per_Sample_IV_Size\": {}",
                    tenc.default_per_sample_iv_size
                )),
                "{name}: IV size"
            );
            let kid_spaced: Vec<String> = kid
                .as_bytes()
                .chunks(2)
                .map(|c| String::from_utf8_lossy(c).to_lowercase())
                .collect();
            assert!(
                text.contains(&format!("\"default_KID\": \"[{}]\"", kid_spaced.join(" "))),
                "{name}: KID"
            );
            if tenc.version == 1 {
                assert!(
                    text.contains(&format!(
                        "\"default_crypt_byte_block\": {}",
                        tenc.default_crypt_byte_block
                    )),
                    "{name}: crypt"
                );
                assert!(
                    text.contains(&format!(
                        "\"default_skip_byte_block\": {}",
                        tenc.default_skip_byte_block
                    )),
                    "{name}: skip"
                );
            }
        }
        if diso {
            let xml = dir.join("dump.xml");
            let out = test_fixtures::process::output_bounded(
                std::process::Command::new(test_fixtures::process::tool("MP4Box"))
                    .arg("-diso")
                    .arg(&path)
                    .arg("-out")
                    .arg(&xml),
                std::time::Duration::from_secs(60),
            )
            .expect("MP4Box");
            assert!(out.status.success(), "{name}");
            let text = std::fs::read_to_string(&xml).expect("xml");
            let tenc_line = text
                .lines()
                .find(|line| line.contains("<TrackEncryptionBox"))
                .unwrap_or_else(|| panic!("{name}: a tenc in the dump"));
            assert_eq!(
                attribute(tenc_line, "KID"),
                Some(format!("0x{kid}").as_str()),
                "{name}: KID"
            );
            assert_eq!(
                attribute(tenc_line, "isEncrypted").and_then(|v| v.parse::<u8>().ok()),
                Some(tenc.default_is_protected),
                "{name}: isEncrypted"
            );
            if tenc.default_per_sample_iv_size != 0 {
                assert_eq!(
                    attribute(tenc_line, "IV_size").and_then(|v| v.parse::<u8>().ok()),
                    Some(tenc.default_per_sample_iv_size),
                    "{name}: IV_size"
                );
            }
            if tenc.version == 1 {
                assert_eq!(
                    attribute(tenc_line, "crypt_byte_block").and_then(|v| v.parse::<u8>().ok()),
                    Some(tenc.default_crypt_byte_block),
                    "{name}: crypt"
                );
                assert_eq!(
                    attribute(tenc_line, "skip_byte_block").and_then(|v| v.parse::<u8>().ok()),
                    Some(tenc.default_skip_byte_block),
                    "{name}: skip"
                );
            }
            let schm_line = text
                .lines()
                .find(|line| line.contains("<SchemeTypeBox"))
                .unwrap_or_else(|| panic!("{name}: a schm in the dump"));
            assert_eq!(
                attribute(schm_line, "scheme_type"),
                Some(scheme.as_str()),
                "{name}: scheme"
            );
            let senc = boxes_named(&data, b"senc");
            if !senc.is_empty() && tenc.default_per_sample_iv_size != 0 && !name.contains("mkey") {
                let entry =
                    SampleEncryptionBox::parse_box(senc[0], tenc.default_per_sample_iv_size)
                        .expect("senc");
                let first = &entry.entries[0];
                let entry_line = text
                    .lines()
                    .find(|line| line.contains("<SampleEncryptionEntry sampleNumber=\"1\""))
                    .unwrap_or_else(|| panic!("{name}: a senc entry in the dump"));
                assert_eq!(
                    attribute(entry_line, "IV"),
                    Some(format!("0x{}", hex_of(&first.initialization_vector)).as_str()),
                    "{name}: first IV"
                );
            }
        }
    }
}

fn tenc_box(version: u8, flags: [u8; 3], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&u32::try_from(12 + body.len()).unwrap().to_be_bytes());
    out.extend_from_slice(b"tenc");
    out.push(version);
    out.extend_from_slice(&flags);
    out.extend_from_slice(body);
    out
}

/// Reserved bytes, flags and bytes after the layout are carried as read, so a
/// `tenc` with non-zero ones is rewritten byte for byte (version 0 and 1).
#[test]
fn tenc_with_nonzero_reserved_bytes_flags_and_tail_rewrites_exactly() {
    let mut v0 = vec![0xA5, 0x5A, 1, 8];
    v0.extend_from_slice(&[0x22; 16]);
    v0.extend_from_slice(&[0xC3, 0x3C]);
    let mut v1 = vec![0x81, 0x19, 1, 0];
    v1.extend_from_slice(&[0x33; 16]);
    v1.extend_from_slice(&[4, 9, 9, 9, 9]);
    v1.extend_from_slice(&[0xEE]);
    for (version, flags, body) in [(0u8, [0x12, 0x34, 0x56], v0), (1u8, [0, 0, 0x80], v1)] {
        let bytes = tenc_box(version, flags, &body);
        let parsed = TrackEncryptionBox::parse_box(&bytes).expect("a tenc");
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes, "version {version}");
    }
}

#[test]
fn fragmented_senc_subsamples_reach_the_reader() {
    use isobmff::ReaderConfig;
    use isobmff::driver::{DriverStep, FileReader};

    let path = test_fixtures::conformance("isobmff/tests/it/cenc.rs")
        .expect("the conformance corpus is checked out");
    let file = std::fs::File::open(
        path.join("data/file_features")
            .join("under_consideration/cenc/video_cenc_roll_frag1s.mp4"),
    )
    .expect("open the fragmented CENC file");
    let mut reader = FileReader::new(
        file,
        ReaderConfig::new(test_harness::isobmff_limits()).with_total_len(None),
    )
    .expect("wrap file");
    let mut with_subsamples = 0usize;
    loop {
        match reader.step().expect("driver step") {
            DriverStep::Sample(sample) => {
                if sample
                    .aux
                    .as_ref()
                    .is_some_and(|aux| !aux.subsamples.is_empty())
                {
                    with_subsamples += 1;
                }
            }
            DriverStep::Done => break,
            _ => {}
        }
    }
    assert!(
        with_subsamples > 0,
        "the senc subsample flag must reach the reader"
    );
}
