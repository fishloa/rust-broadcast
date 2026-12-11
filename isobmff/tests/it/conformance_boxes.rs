//! Box defects the MPEG file-format conformance run found (#4315): each test
//! reads the real box out of the suite when it is checked out, and a
//! constructed form of the same layout everywhere.

use broadcast_core::{Parse, Serialize};
use isobmff::HEVCConfigurationBox;
use isobmff::cenc::ProtectionSchemeInfoBox;
use isobmff::hint::{DmaxBox, MaxrBox, NpckBox, NumpBox, PaytBox, TminBox, TotlBox, TrpyBox};
use isobmff::item::{ItemId, ItemLocationBox};
use isobmff::item_reader::{ItemReader, ItemReaderConfig, ItemStep, StillImage};
use isobmff::metadata::{Udta, UdtaChild};
use isobmff::mp4esds::ObjectDescriptorBox;
use isobmff::threegpp::{CollectionNameBox, KeywordsBox, MediaClassificationBox, MediaRatingBox};

const WHO: &str = "isobmff conformance_boxes";
const FOURCC_AT: usize = 4;
const SIZE_FIELD: usize = 4;

fn corpus(relative: &str) -> Option<Vec<u8>> {
    let root = test_fixtures::conformance(WHO)?;
    Some(std::fs::read(root.join("data/file_features").join(relative)).expect("suite file"))
}

fn box_range(bytes: &[u8], fourcc: &[u8; 4], nth: usize) -> std::ops::Range<usize> {
    let at = bytes
        .windows(SIZE_FIELD)
        .enumerate()
        .filter(|(at, window)| {
            *at >= SIZE_FIELD && window == fourcc && {
                let start = at - FOURCC_AT;
                let size = u32::from_be_bytes(bytes[start..start + SIZE_FIELD].try_into().unwrap());
                size as usize >= FOURCC_AT * 2 && start + size as usize <= bytes.len()
            }
        })
        .map(|(at, _)| at - FOURCC_AT)
        .nth(nth)
        .expect("box present");
    let size = u32::from_be_bytes(bytes[at..at + SIZE_FIELD].try_into().unwrap()) as usize;
    at..at + size
}

fn round_trip<T>(wire: &[u8]) -> T
where
    T: for<'a> Parse<'a, Error = isobmff::Error> + Serialize<Error = isobmff::Error>,
{
    let parsed = T::parse(wire).expect("parse");
    let mut out = vec![0u8; parsed.serialized_len()];
    let written = parsed.serialize_into(&mut out).expect("serialize");
    assert_eq!(&out[..written], wire);
    parsed
}

fn plain(fourcc: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut wire = ((body.len() + FOURCC_AT * 2) as u32).to_be_bytes().to_vec();
    wire.extend_from_slice(fourcc);
    wire.extend_from_slice(body);
    wire
}

#[test]
fn hint_statistics_are_plain_boxes() {
    let trpy = round_trip::<TrpyBox>(&plain(b"trpy", &0x4e64_u64.to_be_bytes()));
    assert_eq!(trpy.bytes_sent(), 0x4e64);
    let numb = round_trip::<NumpBox>(&plain(b"nump", &7_u64.to_be_bytes()));
    assert_eq!(numb.packets_sent(), 7);
    let totl = round_trip::<TotlBox>(&plain(b"totl", &0x4e64_u32.to_be_bytes()));
    assert_eq!(totl.bytes_sent(), 0x4e64);
    round_trip::<NpckBox>(&plain(b"npck", &9_u32.to_be_bytes()));
    round_trip::<DmaxBox>(&plain(b"dmax", &9_u32.to_be_bytes()));
    let tmin = round_trip::<TminBox>(&plain(b"tmin", &(-3_i32).to_be_bytes()));
    assert_eq!(tmin.time(), -3);
    let mut maxr = 1000_u32.to_be_bytes().to_vec();
    maxr.extend_from_slice(&250_150_u32.to_be_bytes());
    let maxr = round_trip::<MaxrBox>(&plain(b"maxr", &maxr));
    assert_eq!((maxr.period(), maxr.bytes()), (1000, 250_150));
    let mut payt = 97_u32.to_be_bytes().to_vec();
    payt.push(b"a=rtpmap:97 AMR/8000".len() as u8);
    payt.extend_from_slice(b"a=rtpmap:97 AMR/8000");
    let payt = round_trip::<PaytBox>(&plain(b"payt", &payt));
    assert_eq!(payt.payload_id(), 97);
    assert_eq!(payt.rtpmap_string(), b"a=rtpmap:97 AMR/8000");
}

#[test]
fn hint_statistics_keep_trailing_bytes() {
    let cases: [(&[u8; 4], Vec<u8>, i64, fn(&[u8]) -> i64); 13] = [
        (
            b"trpy",
            0x0102_0304_0506_0708_u64.to_be_bytes().to_vec(),
            0x0102_0304_0506_0708,
            |wire| round_trip::<TrpyBox>(wire).bytes_sent() as i64,
        ),
        (
            b"nump",
            0x0102_0304_0506_0708_u64.to_be_bytes().to_vec(),
            0x0102_0304_0506_0708,
            |wire| round_trip::<NumpBox>(wire).packets_sent() as i64,
        ),
        (
            b"tpyl",
            0x0102_0304_0506_0708_u64.to_be_bytes().to_vec(),
            0x0102_0304_0506_0708,
            |wire| round_trip::<isobmff::hint::TpylBox>(wire).bytes_sent() as i64,
        ),
        (
            b"dmed",
            0x0102_0304_0506_0708_u64.to_be_bytes().to_vec(),
            0x0102_0304_0506_0708,
            |wire| round_trip::<isobmff::hint::DmedBox>(wire).bytes_sent() as i64,
        ),
        (
            b"dimm",
            0x0102_0304_0506_0708_u64.to_be_bytes().to_vec(),
            0x0102_0304_0506_0708,
            |wire| round_trip::<isobmff::hint::DimmBox>(wire).bytes_sent() as i64,
        ),
        (
            b"drep",
            0x0102_0304_0506_0708_u64.to_be_bytes().to_vec(),
            0x0102_0304_0506_0708,
            |wire| round_trip::<isobmff::hint::DrepBox>(wire).bytes_sent() as i64,
        ),
        (
            b"totl",
            0x0102_0304_u32.to_be_bytes().to_vec(),
            0x0102_0304,
            |wire| round_trip::<TotlBox>(wire).bytes_sent() as i64,
        ),
        (
            b"npck",
            0x0102_0304_u32.to_be_bytes().to_vec(),
            0x0102_0304,
            |wire| round_trip::<NpckBox>(wire).packets_sent() as i64,
        ),
        (
            b"tpay",
            0x0102_0304_u32.to_be_bytes().to_vec(),
            0x0102_0304,
            |wire| round_trip::<isobmff::hint::TpayBox>(wire).bytes_sent() as i64,
        ),
        (
            b"pmax",
            0x0102_0304_u32.to_be_bytes().to_vec(),
            0x0102_0304,
            |wire| round_trip::<isobmff::hint::PmaxBox>(wire).bytes() as i64,
        ),
        (
            b"dmax",
            0x0102_0304_u32.to_be_bytes().to_vec(),
            0x0102_0304,
            |wire| round_trip::<DmaxBox>(wire).time() as i64,
        ),
        (b"tmin", (-7_i32).to_be_bytes().to_vec(), -7, |wire| {
            round_trip::<TminBox>(wire).time() as i64
        }),
        (b"tmax", (-7_i32).to_be_bytes().to_vec(), -7, |wire| {
            round_trip::<isobmff::hint::TmaxBox>(wire).time() as i64
        }),
    ];
    for (fourcc, body, expected, check) in cases {
        let mut with_trailing = body;
        with_trailing.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
        let wire = plain(fourcc, &with_trailing);
        assert_eq!(
            check(&wire),
            expected,
            "{}",
            core::str::from_utf8(fourcc).unwrap()
        );
    }
}

#[test]
fn hinted_files_in_the_suite_hold_their_statistics_as_plain_boxes() {
    for (file, fourcc, count) in [
        ("published/3gp/female_amr67DTX_hinted.3gp", b"trpy", 1),
        ("published/3gp/female_amr67DTX_hinted.3gp", b"totl", 1),
        ("published/isobmff/a2-foreman-QCIF-hinted.mp4", b"maxr", 2),
    ] {
        let Some(bytes) = corpus(file) else { return };
        for nth in 0..count {
            let range = box_range(&bytes, fourcc, nth);
            let wire = &bytes[range];
            match fourcc {
                b"trpy" => drop(round_trip::<TrpyBox>(wire)),
                b"totl" => drop(round_trip::<TotlBox>(wire)),
                _ => drop(round_trip::<MaxrBox>(wire)),
            }
        }
    }
    let Some(bytes) = corpus("published/3gp/female_amr67DTX_hinted.3gp") else {
        return;
    };
    let payt = round_trip::<PaytBox>(&bytes[box_range(&bytes, b"payt", 0)]);
    assert_eq!(payt.payload_id(), 97);
    assert_eq!(payt.rtpmap_string(), b"a=rtpmap:97 AMR/8000");
}

#[test]
fn iods_keeps_its_four_byte_size_field() {
    let wire = plain(
        b"iods",
        &[
            0, 0, 0, 0, 0x10, 0x80, 0x80, 0x80, 0x07, 0x00, 0x4f, 0xff, 0xff, 0xff, 0x7f, 0xff,
        ],
    );
    round_trip::<ObjectDescriptorBox>(&wire);
}

#[test]
fn iods_in_the_suite_round_trips() {
    for (file, offset_of_iods) in [
        ("published/isobmff/a1-foreman-QCIF.mp4", 0),
        ("published/nalu/mvc/DDF_10s_25fps.mp4", 0),
    ] {
        let Some(bytes) = corpus(file) else { return };
        let range = box_range(&bytes, b"iods", offset_of_iods);
        round_trip::<ObjectDescriptorBox>(&bytes[range]);
    }
}

fn hvcc_with_reserved(reserved: [u8; 5]) -> Vec<u8> {
    let mut body = vec![1, 0x02, 0x20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x99];
    body.extend_from_slice(&[reserved[0] << 4, 0]);
    body.push(reserved[1] << 2);
    body.push(reserved[2] << 2 | 1);
    body.push(reserved[3] << 3 | 2);
    body.push(reserved[4] << 3 | 2);
    body.extend_from_slice(&[0, 0, 0x4f, 0]);
    plain(b"hvcC", &body)
}

fn hvcc_round_trip(wire: &[u8]) -> HEVCConfigurationBox {
    let parsed = HEVCConfigurationBox::parse_body(&wire[FOURCC_AT * 2..]).expect("parse");
    let mut out = vec![0u8; parsed.serialized_len()];
    let written = parsed.serialize_into(&mut out).expect("serialize");
    assert_eq!(&out[..written], wire);
    parsed
}

#[test]
fn hvcc_writes_back_the_reserved_bits_it_read() {
    let zeros = hvcc_round_trip(&hvcc_with_reserved([0; 5]));
    assert!(!zeros.reserved().is_conformant());
    let ones = hvcc_round_trip(&hvcc_with_reserved([0xf, 0x3f, 0x3f, 0x1f, 0x1f]));
    assert!(ones.reserved().is_conformant());
    hvcc_round_trip(&hvcc_with_reserved([0x5, 0x2a, 0x15, 0x0a, 0x11]));
}

#[test]
fn hvcc_in_the_suite_keeps_its_zero_reserved_bits() {
    let Some(bytes) = corpus("published/nalu/hevc/hev1_clg1_header.mp4") else {
        return;
    };
    let hvcc = hvcc_round_trip(&bytes[box_range(&bytes, b"hvcC", 0)]);
    assert!(!hvcc.reserved().is_conformant());
}

fn sinf_round_trip(wire: &[u8]) -> ProtectionSchemeInfoBox {
    round_trip::<ProtectionSchemeInfoBox>(wire)
}

#[test]
fn sinf_without_frma_keeps_its_schm() {
    let mut schm = vec![0, 0, 0, 0];
    schm.extend_from_slice(b"cbc1");
    schm.extend_from_slice(&0x0001_0000_u32.to_be_bytes());
    let wire = plain(b"sinf", &plain(b"schm", &schm));
    let sinf = sinf_round_trip(&wire);
    assert!(sinf.original_format.is_none());
    assert_eq!(sinf.scheme_type.expect("schm").scheme_type, *b"cbc1");
}

#[test]
fn sinf_with_frma_after_schm_still_reads_the_frma() {
    let mut schm = vec![0, 0, 0, 0];
    schm.extend_from_slice(b"cenc");
    schm.extend_from_slice(&0x0001_0000_u32.to_be_bytes());
    let mut body = plain(b"frma", b"avc1");
    body.extend(plain(b"schm", &schm));
    let sinf = sinf_round_trip(&plain(b"sinf", &body));
    assert_eq!(sinf.original_format.expect("frma").data_format, *b"avc1");
}

#[test]
fn ipro_sinf_in_the_suite_round_trips_without_a_frma() {
    let Some(bytes) = corpus("under_consideration/cenc/image_cbc1.heic") else {
        return;
    };
    let sinf = sinf_round_trip(&bytes[box_range(&bytes, b"sinf", 0)]);
    assert!(sinf.original_format.is_none());
    assert_eq!(sinf.scheme_type.expect("schm").scheme_type, *b"cbc1");
}

fn load_still(bytes: &[u8]) -> StillImage {
    let config = ItemReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64));
    let mut reader = ItemReader::new(config);
    loop {
        match reader.step().expect("step") {
            ItemStep::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let len = usize::try_from(range.len()).expect("length");
                reader
                    .supply(range.offset(), &bytes[start..start + len])
                    .expect("supply");
            }
            ItemStep::Loaded(image) => return image.clone(),
            ItemStep::Damage(_) => {}
            other => panic!("unexpected step {other:?}"),
        }
    }
}

fn iloc_with_derived_item() -> Vec<u8> {
    let mut body = vec![1, 0, 0, 0, 0x04, 0x44];
    body.extend_from_slice(&3_u16.to_be_bytes());
    let mut entry = |id: u16, method: u16, base: u32, extents: &[(u32, u32)]| {
        body.extend_from_slice(&id.to_be_bytes());
        body.extend_from_slice(&method.to_be_bytes());
        body.extend_from_slice(&0_u16.to_be_bytes());
        body.extend_from_slice(&base.to_be_bytes());
        body.extend_from_slice(&(extents.len() as u16).to_be_bytes());
        for (index, length) in extents {
            body.extend_from_slice(&index.to_be_bytes());
            body.extend_from_slice(&length.to_be_bytes());
        }
    };
    entry(1, 2, 0, &[(1, 0), (2, 0)]);
    entry(2, 0, 0x28, &[(0, 100)]);
    entry(3, 0, 0x90, &[(0, 50)]);
    plain(b"iloc", &body)
}

#[test]
fn iloc_item_with_several_extents_and_no_offset_field_round_trips() {
    let wire = iloc_with_derived_item();
    let iloc = round_trip::<ItemLocationBox>(&wire);
    let first = iloc.item(ItemId::new(1)).expect("item 1");
    assert_eq!(first.extents().len(), 2);
    assert_eq!(first.extents()[1].item_reference_index(), Some(2));
    assert_eq!(
        (first.extents()[1].offset(), first.extents()[1].length()),
        (0, 0)
    );
}

#[test]
fn iloc_of_a_tiled_image_in_the_suite_resolves_the_derived_item() {
    let Some(bytes) = corpus("published/heif/iff_hevc_tile_multiple_items_tbas.heic") else {
        return;
    };
    let iloc = round_trip::<ItemLocationBox>(&bytes[box_range(&bytes, b"iloc", 0)]);
    assert_eq!(
        iloc.item(ItemId::new(1)).expect("item 1").extents().len(),
        4
    );
    let image = load_still(&bytes);
    let whole = image.item(ItemId::new(1)).expect("item 1").data_ranges();
    let tiles: Vec<_> = (2..=5)
        .flat_map(|id| {
            image
                .item(ItemId::new(id))
                .expect("tile")
                .data_ranges()
                .to_vec()
        })
        .collect();
    assert_eq!(whole, tiles.as_slice());
}

fn rtng_wire(text: &[u8]) -> Vec<u8> {
    let mut body = vec![0, 0, 0, 0];
    body.extend_from_slice(b"MPAA");
    body.extend_from_slice(&[0, 0, 0, 0]);
    body.extend_from_slice(&0x15c7_u16.to_be_bytes());
    body.extend_from_slice(text);
    plain(b"rtng", &body)
}

fn rtng_round_trip(wire: &[u8]) -> MediaRatingBox {
    let parsed = MediaRatingBox::parse_body(&wire[FOURCC_AT * 2..]).expect("parse");
    let mut out = vec![0u8; parsed.serialized_len()];
    let written = parsed.serialize_into(&mut out).expect("serialize");
    assert_eq!(&out[..written], wire);
    parsed
}

#[test]
fn rtng_keeps_the_padding_after_its_terminator() {
    let padded = rtng_round_trip(&rtng_wire(b"G\0\0\0\0\0\0"));
    assert_eq!(padded.rating_info(), b"G");
    assert_eq!(padded.terminator_and_padding(), [0; 6]);
    let unterminated = rtng_round_trip(&rtng_wire(b"PG"));
    assert_eq!(unterminated.rating_info(), b"PG");
    assert!(unterminated.terminator_and_padding().is_empty());
}

#[test]
fn rtng_reads_utf16_text_up_to_its_16_bit_terminator() {
    let utf16 = rtng_round_trip(&rtng_wire(&[0xFE, 0xFF, 0, b'G', 0, b'1', 0, 0, 0, 0]));
    assert_eq!(utf16.rating_info(), [0xFE, 0xFF, 0, b'G', 0, b'1']);
    assert_eq!(utf16.terminator_and_padding(), [0; 4]);
}

#[test]
fn rtng_in_the_suite_round_trips() {
    for file in [
        "published/3gp/pdin_example.3gp",
        "published/3gp/rs_example_r1.3gp",
    ] {
        let Some(bytes) = corpus(file) else { return };
        let rtng = rtng_round_trip(&bytes[box_range(&bytes, b"rtng", 0)]);
        assert_eq!(rtng.rating_info(), b"G");
        assert_eq!(rtng.rating_entity(), *b"MPAA");
        assert_eq!(rtng.rating_criteria(), [0; 4]);
        assert_eq!(rtng.language(), ENG);
    }
}

const ENG: u16 = 0x15c7;

#[test]
fn rtng_fields_follow_table_8_7_of_ts_26_244() {
    let mut body = vec![0, 0, 0, 0];
    body.extend_from_slice(b"BBFC");
    body.extend_from_slice(b"PG13");
    body.extend_from_slice(&ENG.to_be_bytes());
    body.extend_from_slice(b"G\0");
    let rtng = rtng_round_trip(&plain(b"rtng", &body));
    assert_eq!(rtng.rating_entity(), *b"BBFC");
    assert_eq!(rtng.rating_criteria(), *b"PG13");
    assert_eq!(rtng.language(), ENG);
    assert_eq!(rtng.rating_info(), b"G");
}

#[test]
fn clsf_fields_follow_table_8_8_of_ts_26_244() {
    let mut body = vec![0, 0, 0, 0];
    body.extend_from_slice(b"ENTY");
    body.extend_from_slice(&7_u16.to_be_bytes());
    body.extend_from_slice(&ENG.to_be_bytes());
    body.extend_from_slice(b"drama\0");
    let clsf = body_round_trip(&plain(b"clsf", &body), MediaClassificationBox::parse_body);
    assert_eq!(clsf.classification_entity(), *b"ENTY");
    assert_eq!(clsf.classification_table(), 7);
    assert_eq!(clsf.language(), ENG);
    assert_eq!(clsf.classification_info(), b"drama");
}

fn plain_full(fourcc: &[u8; 4], after_header: &[u8]) -> Vec<u8> {
    let mut body = vec![0, 0, 0, 0];
    body.extend_from_slice(after_header);
    plain(fourcc, &body)
}

fn language_prefixed(fourcc: &[u8; 4], after_prefix: &[u8]) -> Vec<u8> {
    let mut body = vec![0, 0, 0, 0];
    body.extend_from_slice(&0x15c7_u16.to_be_bytes());
    body.extend_from_slice(after_prefix);
    plain(fourcc, &body)
}

fn body_round_trip<T>(wire: &[u8], parse: fn(&[u8]) -> isobmff::Result<T>) -> T
where
    T: Serialize<Error = isobmff::Error>,
{
    let parsed = parse(&wire[FOURCC_AT * 2..]).expect("parse");
    let mut out = vec![0u8; parsed.serialized_len()];
    let written = parsed.serialize_into(&mut out).expect("serialize");
    assert_eq!(&out[..written], wire);
    parsed
}

#[test]
fn clsf_and_coll_keep_padding_and_read_utf16() {
    let mut clsf = b"ENTY".to_vec();
    clsf.extend_from_slice(&7_u16.to_be_bytes());
    clsf.extend_from_slice(&ENG.to_be_bytes());
    let mut padded = clsf.clone();
    padded.extend_from_slice(b"drama\0\0\0");
    let parsed = body_round_trip(
        &plain_full(b"clsf", &padded),
        MediaClassificationBox::parse_body,
    );
    assert_eq!(parsed.classification_info(), b"drama");
    assert_eq!(parsed.terminator_and_padding(), [0; 3]);
    clsf.extend_from_slice(&[0xFE, 0xFF, 0, b'a', 0, 0, 0, 0]);
    let utf16 = body_round_trip(
        &plain_full(b"clsf", &clsf),
        MediaClassificationBox::parse_body,
    );
    assert_eq!(utf16.classification_info(), [0xFE, 0xFF, 0, b'a']);

    let coll = body_round_trip(
        &language_prefixed(b"coll", b"Set\0\0\0\0"),
        CollectionNameBox::parse_body,
    );
    assert_eq!(coll.collection_name(), b"Set");
    assert_eq!(coll.terminator_and_padding(), [0; 4]);
    let utf16 = body_round_trip(
        &language_prefixed(b"coll", &[0xFF, 0xFE, b'S', 0, 0, 0, 0, 0]),
        CollectionNameBox::parse_body,
    );
    assert_eq!(utf16.collection_name(), [0xFF, 0xFE, b'S', 0]);
}

#[test]
fn kywd_keeps_each_keywords_padding() {
    let after = [2, 4, b'a', b'b', 0, 0, 3, b'c', 0, 0];
    let parsed = body_round_trip(&language_prefixed(b"kywd", &after), KeywordsBox::parse_body);
    assert_eq!(parsed.keywords(), [b"ab".to_vec(), b"c".to_vec()]);
    assert_eq!(parsed.terminators_and_padding(), [vec![0, 0], vec![0, 0]]);
}

#[test]
fn plain_udta_text_keeps_padding_after_its_terminator() {
    let wire = plain(b"udta", &plain(b"titl", b"Name\0\0\0"));
    let udta =
        Udta::parse_body(&wire[FOURCC_AT * 2..], &test_harness::isobmff_limits()).expect("parse");
    let mut out = vec![0u8; udta.serialized_len()];
    let written = udta.serialize_into(&mut out).expect("serialize");
    assert_eq!(&out[..written], wire);
    assert!(matches!(&udta.children[0], UdtaChild::Text(t) if t.plain_tail == [0, 0, 0]));
}
