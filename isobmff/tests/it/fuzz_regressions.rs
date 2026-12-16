//! Every input a `fuzz/fuzz_targets/isobmff_*.rs` target has crashed on, fed
//! back through the same entry point verbatim.
//!
//! Each case is the exact artifact bytes libFuzzer wrote, so the test fails on
//! the historical panic before it can reach the typed error the parser now
//! returns.

use broadcast_core::ParseWith;
use broadcast_core::{Parse, Serialize};
use isobmff::Error;
use isobmff::audio_elements::{
    AudioElementBox, AudioElementPosInteractivityPolarBox, AudioElementProminenceInteractivityBox,
    AudioElementSelectionBox,
};

/// The exact 157-byte entry `isobmff_whole_file` failed on: the AV1 fixture's
/// `av01` entry with its four-CC changed to `sowt`.
const SOWT_ENTRY: [u8; 157] = [
    0, 0, 0, 157, 115, 111, 119, 116, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 1, 64, 0, 240, 0, 72, 0, 0, 0, 72, 0, 0, 0, 0, 0, 0, 0, 1, 23, 76, 97, 118, 99, 54,
    50, 46, 50, 56, 46, 49, 48, 48, 32, 108, 105, 98, 115, 118, 116, 97, 118, 49, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 24, 255, 255, 0, 0, 0, 25, 97, 118, 49, 67, 129, 0, 12, 0, 10, 11, 0, 0, 0, 4, 60,
    255, 188, 2, 248, 0, 64, 0, 0, 0, 10, 102, 105, 101, 108, 1, 0, 0, 0, 0, 16, 112, 97, 115, 112,
    0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 20, 98, 116, 114, 116, 0, 0, 0, 0, 0, 4, 96, 96, 0, 4, 96, 96,
];

fn boxed(fourcc: [u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&((8 + body.len()) as u32).to_be_bytes());
    out.extend_from_slice(&fourcc);
    out.extend_from_slice(body);
    out
}

#[test]
fn damage_crash_089c1c5f_reports_the_tail_instead_of_refusing() {
    use isobmff::reader::{Reader, ReaderConfig, Step};
    // `isobmff_damage` crash-089c1c5f07e0bb82818801ae0ec832b2301cbc05: a real
    // AVIF image whose damage left one byte past its last box. The artifact is
    // that image plus the tail; the tail alone is what reaches the failing
    // path, so the shape is built here instead of inlining 5 KiB of image.
    let mut file = boxed(*b"ftyp", b"avifavismsf1mif1miaf");
    file.push(0x00);
    let tail = u64::try_from(file.len() - 1).expect("offset");
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits()).with_total_len(Some(file.len() as u64)),
    );
    let mut reports = Vec::new();
    loop {
        match reader.step().expect("step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end")).expect("end");
                reader
                    .supply(
                        range.offset(),
                        file.get(start..end).expect("supplied range"),
                    )
                    .expect("supply");
            }
            Step::Damage(damage) => reports.push(damage),
            Step::Done => break,
            _ => {}
        }
    }
    let reported: Vec<&broadcast_core::damage::Damage> = reports
        .iter()
        .filter(|damage| damage.what() == "trailing-bytes")
        .collect();
    assert_eq!(reported.len(), 1, "one report for the tail: {reports:?}");
    assert_eq!(
        reported[0]
            .location()
            .byte_range()
            .map(|range| range.offset()),
        Some(tail),
        "the report names the tail"
    );
}

#[test]
fn tier34_boxes_crash_9562f956_is_a_typed_error() {
    // `isobmff_tier34_boxes` crash-9562f956b504ba425d7a3788f9123182222b82f0.
    let artifact = [187u8, 255, 16, 255, 255, 79];
    let (selector, body) = artifact.split_first().expect("artifact has a selector");
    assert_eq!(selector % 27, 25);

    assert!(AudioElementBox::parse(&boxed(*b"aelm", body)).is_err());
    assert!(AudioElementSelectionBox::parse(&boxed(*b"aesb", body)).is_err());
    assert!(AudioElementProminenceInteractivityBox::parse(&boxed(*b"aepr", body)).is_err());

    match AudioElementPosInteractivityPolarBox::parse(&boxed(*b"aepp", body)) {
        Err(Error::BufferTooShort(short)) => {
            assert_eq!(short.what, "aepp azimuth");
            assert_eq!(short.have, body.len());
        }
        other => panic!("expected a typed short-buffer error, got {other:?}"),
    }
}

#[test]
fn quicktime_sound_entry_child_size_is_not_rewritten() {
    // `isobmff_whole_file` crash: `fixtures/mp4/frag/av1.frag.mp4` with the
    // `av01` entry's four-CC changed to `sowt`. The `0x00480000` at the sound
    // fixed part's child offset is the visual entry's horizontal resolution,
    // not a child size; the entry ends 121 bytes later, so the child is
    // truncated. The rewrite re-stated the clamped 121-byte length.
    let entry: [u8; 157] = SOWT_ENTRY;
    let parsed = isobmff::quicktime::SoundEntry::parse(&entry).expect("sowt entry parses");
    assert!(
        parsed.config_boxes.is_empty(),
        "the overrunning child is not a box"
    );
    assert_eq!(parsed.trailing.len(), entry.len() - 36);
    let out = parsed.try_to_bytes().expect("sowt entry serializes");
    assert_eq!(out, entry, "the sound entry rewrite changed a child size");
}

#[test]
fn sample_entry_with_to_end_header_stays_opaque() {
    let mut entry: [u8; 157] = SOWT_ENTRY;
    entry[..4].fill(0);
    let variant = isobmff::init_segment::sample_entry_variant(&entry)
        .expect("a to-end sample entry is representable");
    let out = variant.try_to_bytes().expect("opaque entry serializes");
    assert_eq!(out, entry, "a to-end entry keeps its header form");
}

#[test]
fn truncated_sample_entry_is_a_typed_error() {
    let mut entry = SOWT_ENTRY;
    entry[..4].copy_from_slice(&0x0001_006Au32.to_be_bytes());
    assert!(
        isobmff::init_segment::sample_entry_variant(&entry).is_err(),
        "an entry shorter than its declared size must not be re-emitted"
    );
}

#[test]
fn udta_to_end_child_keeps_its_header_form() {
    // `isobmff_metadata` crash-2f504d53: a `udta` child declared with
    // `size == 0` (extends to the end of `udta`, ISO/IEC 14496-12:2026 §4.2).
    let wire = [0, 0, 0, 16, 117, 100, 116, 97, 0, 0, 0, 0, 16, 100, 116, 97];
    let udta = isobmff::metadata::Udta::parse_with(&wire, &test_harness::isobmff_limits())
        .expect("udta parses");
    let out = udta.try_to_bytes().expect("udta serializes");
    assert_eq!(out, wire, "the to-end child keeps its header form");
}

#[test]
fn udta_to_end_meta_child_keeps_its_header_form() {
    // `isobmff_metadata` crash-af6003: a typed `meta` child declared with
    // `size == 0`. A typed child serialises the compact header, so the to-end
    // child is kept opaque.
    let wire = [
        0, 0, 0, 46, 117, 100, 116, 97, 0, 0, 0, 8, 16, 0, 0, 0, 0, 0, 0, 0, 109, 101, 116, 97,
        254, 255, 0, 0, 0, 0, 0, 10, 109, 97, 8, 16, 20, 0, 0, 0, 0, 0, 0, 0, 0, 200,
    ];
    let udta = isobmff::metadata::Udta::parse_with(&wire, &test_harness::isobmff_limits())
        .expect("udta parses");
    let out = udta.try_to_bytes().expect("udta serializes");
    assert_eq!(out, wire, "the to-end meta child keeps its header form");
}

#[test]
fn udta_plain_text_atom_keeps_its_terminator_state() {
    // `isobmff_metadata` crash-580599: a `name` atom with an empty body. A
    // plain text atom is a NUL-terminated string, but this one has no NUL and
    // must not gain one.
    let wire = [
        0, 0, 0, 16, 117, 100, 116, 97, 0, 0, 0, 8, 110, 97, 109, 101,
    ];
    let udta = isobmff::metadata::Udta::parse_with(&wire, &test_harness::isobmff_limits())
        .expect("udta parses");
    let out = udta.try_to_bytes().expect("udta serializes");
    assert_eq!(out, wire, "a plain text atom keeps its terminator state");
}

#[test]
fn item_boxes_crash_4ef54280_is_a_typed_error() {
    // `isobmff_item_boxes` crash-4ef54280608affdbcae0f17c8c870e0d88614ba5: an
    // `md5i` body that ends right after `input_4cc` (`sgpd`) left no bytes for
    // the grouping type, and the parser indexed past the body.
    let artifact = [
        0u8, 0, 0, 15, 0, 0, 0, 0, 0, 0, 0, 194, 40, 1, 0, 0, 0, 0, 32, 109, 100, 53, 105, 100, 0,
        2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 50, 177, 0, 0, 0, 0, 0, 115, 103, 112, 100, 184, 40, 25,
        25, 99, 109, 105, 110, 25, 25, 25, 128, 0, 114, 1, 0, 0, 0, 0, 32, 109, 100, 53, 105, 100,
        0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 50, 177, 0, 0, 0, 0, 0, 184, 40, 1, 0, 0, 0, 0, 32,
        109, 100, 53, 105, 100, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 184, 100, 0, 0, 0, 0, 0, 0,
        0, 1, 0, 0, 0, 0, 0, 0, 184, 100,
    ];
    assert!(isobmff::integrity::IntegrityItem::parse(&artifact).is_err());
}

/// The exact 29-byte input `isobmff_item_reader` failed on after the degrade
/// policy landed: a `meta` box of size 0 whose only child states `size == 1`
/// with a `largesize` of 0. A 64-bit length below its own header cannot
/// describe a box (§4.2), and reading it as "to the end of the container"
/// rewrote the header the input carried.
const META_LARGESIZE_ZERO: [u8; 29] = [
    0, 0, 0, 0, 109, 101, 116, 97, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 65,
];

#[test]
fn item_reader_zero_sized_meta_box_stays_bounded() {
    use isobmff::item_reader::{ItemReader, ItemReaderConfig, ItemStep};

    // A `meta` box whose size field is zero claims the whole input: the walk
    // must stay bounded and either model nothing or say why.
    let data = &META_LARGESIZE_ZERO;
    let config = ItemReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(data.len() as u64));
    let mut reader = ItemReader::new(config);
    let mut reports = 0usize;
    loop {
        match reader.step() {
            Ok(ItemStep::Need(range)) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let len = usize::try_from(range.len()).expect("length");
                if let Err(err) = reader.supply(range.offset(), &data[start..start + len]) {
                    assert!(
                        matches!(err, Error::BoxSizeUnderflow { .. }),
                        "expected BoxSizeUnderflow, got {err:?}"
                    );
                    return;
                }
            }
            Ok(ItemStep::Damage(_)) => reports += 1,
            Ok(ItemStep::Loaded(image)) => {
                assert_eq!(image.items().len(), 0, "no item is described by zero bytes");
                assert!(reports > 0, "an empty model says why: {reports}");
                return;
            }
            Ok(ItemStep::Done) => panic!("done without a model"),
            Ok(_) => {}
            Err(err) => {
                assert!(
                    matches!(err, Error::BoxSizeUnderflow { .. }),
                    "expected BoxSizeUnderflow, got {err:?}"
                );
                return;
            }
        }
    }
}

const META_LARGESIZE_CHILD: [u8; 134] = [
    0, 0, 0, 0, 109, 101, 116, 97, 128, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 122,
    0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
    255, 255, 255, 255, 255, 255, 255, 255, 57, 57, 57, 57, 57, 57, 57, 9, 0, 0, 0, 0, 0, 0, 0, 57,
    57, 57, 57, 57, 57, 57, 57, 57, 57, 57, 57, 57, 57, 57, 122, 57, 57, 57, 57, 57, 57, 57, 57,
    57, 57, 57, 57, 57, 57, 57, 57, 57, 57, 57, 57, 57, 254, 255, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0,
    255, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 65,
];

#[test]
fn item_reader_keeps_a_largesize_meta_child_form() {
    use isobmff::item_reader::{ItemReader, ItemReaderConfig, ItemStep};

    let data = &META_LARGESIZE_CHILD;
    let config = ItemReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(data.len() as u64));
    let mut reader = ItemReader::new(config);
    loop {
        match reader.step().expect("step") {
            ItemStep::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let len = usize::try_from(range.len()).expect("length");
                reader
                    .supply(range.offset(), &data[start..start + len])
                    .expect("supply");
            }
            ItemStep::Loaded(image) => {
                assert_eq!(
                    test_harness::still_image::reemit_into(image, data).expect("re-emit"),
                    data,
                    "the largesize form is written back"
                );
                assert!(matches!(reader.step().expect("step"), ItemStep::Done));
                return;
            }
            ItemStep::Done => panic!("done without a model"),
            _ => {}
        }
    }
}

const META_NON_REPRODUCIBLE_CHILD: [u8; 180] = [
    0, 0, 0, 0, 109, 101, 116, 97, 0, 0, 0, 0, 0, 0, 0, 38, 105, 112, 114, 111, 0, 0, 109, 38, 0,
    0, 0, 0, 109, 101, 116, 97, 0, 0, 0, 0, 0, 0, 0, 38, 105, 112, 117, 207, 44, 0, 0, 0, 0, 97, 0,
    0, 0, 105, 128, 38, 0, 0, 0, 112, 117, 207, 0, 0, 0, 0, 0, 0, 41, 1, 0, 0, 186, 0, 0, 0, 0, 38,
    105, 112, 117, 207, 0, 0, 109, 101, 116, 97, 0, 0, 0, 105, 0, 38, 0, 0, 0, 112, 0, 0, 0, 207,
    0, 117, 0, 0, 41, 1, 0, 0, 186, 0, 105, 0, 41, 1, 0, 0, 186, 0, 0, 0, 38, 105, 112, 117, 207,
    0, 0, 0, 0, 0, 0, 0, 0, 124, 124, 124, 126, 116, 0, 0, 38, 37, 0, 248, 254, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 101, 116, 97, 0, 0, 0, 0, 183, 124, 0, 109, 101, 0, 38, 124, 109, 101, 43, 0,
    43, 0,
];

#[test]
fn item_reader_keeps_a_meta_child_it_cannot_reproduce() {
    use isobmff::image_brands::ImageFinding;
    use isobmff::item_reader::{ItemReader, ItemReaderConfig, ItemStep};

    let data = &META_NON_REPRODUCIBLE_CHILD;
    let config = ItemReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(data.len() as u64));
    let mut reader = ItemReader::new(config);
    loop {
        match reader.step().expect("step") {
            ItemStep::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let len = usize::try_from(range.len()).expect("length");
                reader
                    .supply(range.offset(), &data[start..start + len])
                    .expect("supply");
            }
            ItemStep::Loaded(image) => {
                assert_eq!(
                    test_harness::still_image::reemit_into(image, data).expect("re-emit"),
                    data,
                    "a child the typed form would rewrite is carried verbatim"
                );
                assert!(
                    image
                        .structure_findings()
                        .iter()
                        .any(|finding| matches!(finding, ImageFinding::UnrepresentableBox { .. })),
                    "the carried child is reported"
                );
                assert!(matches!(reader.step().expect("step"), ItemStep::Done));
                return;
            }
            ItemStep::Done => panic!("done without a model"),
            _ => {}
        }
    }
}

const UDTA_TSEL_TAIL: [u8; 131] = [
    0, 0, 0, 131, 117, 100, 116, 97, 0, 0, 0, 29, 52, 101, 116, 97, 97, 0, 0, 0, 29, 52, 101, 116,
    97, 0, 0, 0, 28, 0, 0, 0, 0, 0, 0, 0, 8, 0, 0, 0, 10, 107, 101, 121, 0, 72, 0, 0, 0, 0, 38,
    116, 115, 101, 108, 0, 105, 116, 0, 0, 0, 0, 1, 255, 255, 109, 101, 116, 0, 8, 105, 108, 117,
    100, 116, 97, 0, 0, 0, 29, 52, 101, 116, 97, 97, 0, 0, 0, 29, 52, 101, 116, 97, 0, 0, 0, 28, 0,
    0, 0, 0, 0, 0, 0, 8, 0, 0, 0, 10, 107, 101, 121, 0, 72, 0, 0, 0, 0, 38, 116, 115, 101, 108, 0,
    105, 116, 0, 0, 0, 0, 1,
];

#[test]
fn udta_keeps_a_child_the_typed_form_would_rewrite() {
    use broadcast_core::Serialize;

    let data = &UDTA_TSEL_TAIL;
    let udta = isobmff::metadata::Udta::parse_with(data, &test_harness::isobmff_limits())
        .expect("udta parses");
    assert_eq!(
        udta.try_to_bytes().expect("re-emit"),
        data,
        "a child the typed form would shorten is carried verbatim"
    );
}

/// The exact 345-byte input `isobmff_item_reader` failed on: a file carrying
/// two top-level `meta` boxes. The reader kept only one body, so a re-emit
/// wrote the second body under both headers — the whole-file round trip now
/// asserted by that target caught it, and a second `meta` is a typed error
/// because only one describes the item model (ISO/IEC 14496-12:2026 §8.11.1).
const TWO_META_FILES: [u8; 345] = [
    0, 0, 0, 17, 4, 42, 0, 4, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 8, 255, 255, 255, 255, 0, 0, 0,
    15, 255, 1, 207, 38, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 17, 4, 42, 0, 4, 0, 0, 0, 0, 0, 66, 239, 1,
    0, 0, 0, 0, 17, 4, 42, 0, 4, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 8, 255, 255, 255, 129, 0, 0,
    0, 15, 255, 1, 207, 38, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 17, 4, 42, 0, 4, 0, 0, 0, 0, 1, 66, 239,
    0, 0, 0, 0, 0, 64, 109, 101, 116, 97, 0, 0, 0, 0, 0, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 15, 255, 1, 207, 38, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 17, 4, 42, 0, 4, 0,
    0, 0, 0, 0, 66, 239, 1, 0, 0, 0, 0, 17, 4, 42, 0, 4, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 8,
    255, 255, 255, 129, 0, 0, 0, 15, 255, 1, 207, 38, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 17, 4, 42, 0,
    4, 0, 0, 0, 0, 1, 66, 239, 0, 0, 0, 0, 0, 64, 109, 101, 116, 97, 0, 0, 0, 0, 0, 0, 0, 0, 15, 0,
    0, 0, 0, 0, 0, 0, 0, 15, 255, 1, 207, 38, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 17, 4, 42, 0, 4, 0, 0,
    0, 0, 1, 66, 239, 0, 0, 0, 0, 0, 64, 109, 101, 116, 97, 0, 0, 0, 0, 0, 0, 0, 0, 8, 0, 0, 0, 1,
    0, 0, 0,
];

#[test]
fn item_reader_keeps_a_second_meta_box_opaque_and_re_emits_it() {
    use isobmff::image_brands::ImageFinding;
    use isobmff::item_reader::{ItemReader, ItemReaderConfig, ItemStep};

    let data = &TWO_META_FILES;
    let config = ItemReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(data.len() as u64));
    let mut reader = ItemReader::new(config);
    let mut image = None;
    loop {
        match reader.step().expect("step") {
            ItemStep::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let len = usize::try_from(range.len()).expect("length");
                reader
                    .supply(range.offset(), &data[start..start + len])
                    .expect("supply");
            }
            ItemStep::Loaded(model) => image = Some(model.clone()),
            ItemStep::Done => break,
            _ => {}
        }
    }
    let image = image.expect("the first meta box describes the model");
    assert!(
        image
            .structure_findings()
            .iter()
            .any(|finding| matches!(finding, ImageFinding::ExtraMetaBox { .. })),
        "the second meta box is reported"
    );
    assert_eq!(
        test_harness::still_image::reemit_into(&image, data).expect("re-emit"),
        data,
        "the second meta box is carried byte-exact"
    );
}

/// The exact 100-byte input `isobmff_item_reader` failed on next: a top-level
/// box written with `size == 1` and a `largesize` of 0. It described no bytes,
/// so the re-emit dropped the 55 the input still held. Best effort reports the
/// header and carries the rest of the input from it verbatim; strict refuses it
/// (§4.2).
const ZERO_LARGESIZE_TAIL: [u8; 100] = [
    0, 0, 0, 29, 109, 101, 116, 97, 0, 0, 0, 0, 0, 0, 0, 17, 4, 42, 0, 4, 0, 0, 0, 0, 0, 210, 255,
    1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 49, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    36, 0, 0, 0, 36, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 198, 207, 207, 210, 0, 0,
];

#[test]
fn item_reader_zero_largesize_is_a_typed_error() {
    use isobmff::item_reader::{ItemReader, ItemReaderConfig, ItemStep};

    let data = &ZERO_LARGESIZE_TAIL;
    let config = ItemReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(data.len() as u64))
        .with_mode(isobmff::reader::Mode::Strict);
    let mut reader = ItemReader::new(config);
    loop {
        match reader.step() {
            Ok(ItemStep::Need(range)) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let len = usize::try_from(range.len()).expect("length");
                if let Err(err) = reader.supply(range.offset(), &data[start..start + len]) {
                    assert!(
                        matches!(err, Error::BoxSizeUnderflow { .. }),
                        "expected BoxSizeUnderflow, got {err:?}"
                    );
                    return;
                }
            }
            Ok(ItemStep::Loaded(_)) => panic!("a zero-largesize tail must not load"),
            Ok(ItemStep::Done) => panic!("done without an error"),
            Ok(_) => {}
            Err(err) => {
                assert!(
                    matches!(err, Error::BoxSizeUnderflow { .. }),
                    "expected BoxSizeUnderflow, got {err:?}"
                );
                return;
            }
        }
    }
}

/// The same input in the default (permissive) mode: the header describes no
/// byte, so it is reported and the rest of the input carried from it verbatim.
#[test]
fn item_reader_zero_largesize_is_reported_and_carried() {
    let data = &ZERO_LARGESIZE_TAIL;
    let (reports, reemitted) = item_reader_over(data);
    let out = reemitted.expect("the model loads");
    assert_eq!(out, data, "the unframeable tail is carried verbatim");
    assert!(
        reports.iter().any(|what| what == "trailing-bytes"),
        "the unframeable header is reported: {reports:?}"
    );
}

/// Drive the item reader over `data` the way the fuzz target does, collecting
/// every report and the re-emitted file.
fn item_reader_over(data: &[u8]) -> (Vec<String>, Option<Vec<u8>>) {
    use isobmff::item_reader::{ItemReader, ItemReaderConfig, ItemStep};

    let mut reader = ItemReader::new(
        ItemReaderConfig::new(test_harness::isobmff_limits())
            .with_total_len(Some(data.len() as u64)),
    );
    let mut reports = Vec::new();
    let mut reemitted = None;
    for _ in 0..256 {
        let Ok(step) = reader.step() else {
            break;
        };
        match step {
            ItemStep::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end")).expect("end");
                reader
                    .supply(range.offset(), data.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            ItemStep::Damage(damage) => reports.push(damage.what().to_owned()),
            ItemStep::Loaded(image) => {
                reemitted =
                    Some(test_harness::still_image::reemit_into(image, data).expect("re-emit"));
            }
            ItemStep::Done => break,
            _ => {}
        }
    }
    (reports, reemitted)
}

/// `isobmff_item_reader` crash-d0cd3a9a: the input ends inside a top-level
/// header that declares a `largesize` (8 bytes of `size == 1`, no more).
#[test]
fn item_reader_carries_a_cut_largesize_header() {
    let data = test_fixtures::read(
        "mp4/fuzz-regressions/isobmff_item_reader/crash-d0cd3a9a689932169b7ccc0ff146369bdc9b00d5",
    );
    assert_eq!(
        &data[data.len() - 8..],
        &[0, 0, 0, 1, 0xff, 0x0a, 0xff, 0xff]
    );
    let (reports, reemitted) = item_reader_over(&data);
    assert_eq!(
        reemitted.expect("the model loads"),
        data,
        "the bytes the walk could not frame are carried verbatim"
    );
    assert_eq!(reports, ["trailing-bytes"], "the cut header is reported");
}

/// `isobmff_damage` crash-a7c557cf: a file whose `moov` is cut short and whose
/// trailing `sidx` cannot be parsed. The index is refused with a report and the
/// walk continues instead of failing.
#[test]
fn damage_crash_a7c557cf_reports_a_truncated_sidx_instead_of_failing() {
    use isobmff::reader::{Reader, ReaderConfig, Step};

    let file = test_fixtures::read(
        "mp4/fuzz-regressions/isobmff_damage/crash-a7c557cfddb2d67ebd8d89da620431e6a0e456da",
    );
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits()).with_total_len(Some(file.len() as u64)),
    );
    let mut reports = Vec::new();
    loop {
        match reader
            .step()
            .expect("an unparseable index is not a refusal")
        {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end")).expect("end");
                reader
                    .supply(
                        range.offset(),
                        file.get(start..end).expect("supplied range"),
                    )
                    .expect("supply");
            }
            Step::Damage(damage) => reports.push(damage),
            Step::Done => break,
            _ => {}
        }
    }
    assert!(
        reports
            .iter()
            .any(|damage| damage.what() == "buffer-too-short"),
        "the cut structures are reported: {reports:?}"
    );
}

/// `isobmff_damage` crash-cb356b74: the target's damage step added `0xBEF7` to
/// the 32-bit word at byte 1932 of the artifact. The walk then met a top-level
/// header whose `largesize` puts its end past `u64::MAX`; that is an overrun of
/// the input like any other, not a refusal of a file with tracks.
#[test]
fn damage_crash_cb356b74_treats_an_end_past_u64_as_an_overrun() {
    use isobmff::reader::{Reader, ReaderConfig, Step};

    const DAMAGED_WORD: usize = 1932;
    const ADDED: u32 = 0xBEF7;
    let mut file = test_fixtures::read(
        "mp4/fuzz-regressions/isobmff_damage/crash-cb356b7433a37a05e027afa7e45f363af3c6dfdf",
    );
    let word = u32::from_be_bytes(
        file[DAMAGED_WORD..DAMAGED_WORD + 4]
            .try_into()
            .expect("word"),
    );
    file[DAMAGED_WORD..DAMAGED_WORD + 4].copy_from_slice(&word.wrapping_add(ADDED).to_be_bytes());
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits()).with_total_len(Some(file.len() as u64)),
    );
    let mut reports = Vec::new();
    loop {
        match reader.step().expect("an overrunning box is not a refusal") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end")).expect("end");
                reader
                    .supply(
                        range.offset(),
                        file.get(start..end).expect("supplied range"),
                    )
                    .expect("an overrunning box is not a refusal");
            }
            Step::Damage(damage) => reports.push(damage),
            Step::Done => break,
            _ => {}
        }
    }
    assert!(!reports.is_empty(), "the overrun is reported");
}

/// `isobmff_item_reader` crash-e4167dc1: one byte follows the last complete
/// box, fewer than a box header. The reader asks only for the bytes the input
/// holds, so that byte is carried and reported rather than never requested.
#[test]
fn item_reader_carries_a_one_byte_tail() {
    let data = test_fixtures::read(
        "mp4/fuzz-regressions/isobmff_item_reader/crash-e4167dc153aaf28b8db03c7308f94f4d24581a23",
    );
    let (reports, reemitted) = item_reader_over(&data);
    assert_eq!(
        reemitted.expect("the model loads"),
        data,
        "the one-byte tail is carried verbatim"
    );
    assert!(
        reports.iter().any(|what| what == "trailing-bytes"),
        "the tail is reported: {reports:?}"
    );
}

/// `isobmff_damage` crash-f489a461: the target's damage step zeroed bytes
/// 6001..6020 of the artifact, whose `moov` holds no child it can frame (its
/// first child declares a `largesize` far past the box). Nothing can be
/// played, so the read is refused as a movie with no track, the refusal the
/// lane allows, not as a missing `mvhd`.
#[test]
fn damage_crash_f489a461_refuses_an_unframeable_moov_as_no_track() {
    use isobmff::reader::{Reader, ReaderConfig, Step};

    const ZEROED: core::ops::Range<usize> = 6001..6020;
    let mut file = test_fixtures::read(
        "mp4/fuzz-regressions/isobmff_damage/crash-f489a461585ef08a9915189f3a934f147220c660",
    );
    file[ZEROED].fill(0);
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits()).with_total_len(Some(file.len() as u64)),
    );
    let refusal = loop {
        let step = match reader.step() {
            Ok(step) => step,
            Err(err) => break err,
        };
        match step {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end")).expect("end");
                if let Err(err) = reader.supply(
                    range.offset(),
                    file.get(start..end).expect("supplied range"),
                ) {
                    break err;
                }
            }
            Step::Done => panic!("a moov with no framed child has nothing to play"),
            _ => {}
        }
    };
    assert!(
        matches!(&refusal, Error::InvalidInput(text) if text.contains("no track")),
        "refused as nothing to play: {refusal:?}"
    );
}

/// `isobmff_damage` crash-f0a67b0f: the target's damage step added `0x41DD` to
/// the 32-bit word at byte 12, the size of the `ftyp` an `otyp` wraps, so the
/// `otyp` cannot be parsed. It only describes the file: best effort reports it
/// at its own range and carries it, strict refuses it.
#[test]
fn damage_crash_f0a67b0f_reports_an_unparseable_otyp() {
    use isobmff::reader::{Mode, Reader, ReaderConfig, Step};

    const DAMAGED_WORD: usize = 12;
    const ADDED: u32 = 0x41DD;
    let mut file = test_fixtures::read(
        "mp4/fuzz-regressions/isobmff_damage/crash-f0a67b0f523a800fdd04efbaa38d9908c636591e",
    );
    let word = u32::from_be_bytes(
        file[DAMAGED_WORD..DAMAGED_WORD + 4]
            .try_into()
            .expect("word"),
    );
    file[DAMAGED_WORD..DAMAGED_WORD + 4].copy_from_slice(&word.wrapping_add(ADDED).to_be_bytes());
    let drive = |mode: Mode| -> (Vec<broadcast_core::damage::Damage>, Option<Error>) {
        let config = ReaderConfig::new(test_harness::isobmff_limits())
            .with_total_len(Some(file.len() as u64))
            .with_mode(mode);
        let mut reader = Reader::new(config);
        let mut reports = Vec::new();
        loop {
            match reader.step() {
                Ok(Step::Need(range)) => {
                    let start = usize::try_from(range.offset()).expect("offset");
                    let end = usize::try_from(range.end().expect("range end")).expect("end");
                    if let Err(err) =
                        reader.supply(range.offset(), file.get(start..end).unwrap_or(&[]))
                    {
                        return (reports, Some(err));
                    }
                }
                Ok(Step::Damage(damage)) => reports.push(damage),
                Ok(Step::Done) => return (reports, None),
                Ok(_) => {}
                Err(err) => return (reports, Some(err)),
            }
        }
    };
    assert!(drive(Mode::Strict).1.is_some(), "strict refuses the otyp");
    let (reports, refusal) = drive(Mode::Permissive);
    assert!(
        refusal.as_ref().is_none_or(|err| matches!(
            err,
            Error::InvalidInput(text) if text.contains("no moov") || text.contains("no track")
        )),
        "the otyp is not a structural refusal: {refusal:?}"
    );
    assert!(
        reports
            .iter()
            .any(|damage| damage.fourcc() == Some(*b"otyp")
                && damage.location().byte_range().map(|r| r.offset()) == Some(0)),
        "the otyp is reported at its range: {reports:?}"
    );
}

/// `isobmff_damage` crash-39a7dc98: the target's damage step added `0xCF82` to
/// the 32-bit word at byte 1580 of the artifact, which holds a top-level `uuid`
/// box whose 16-byte size cannot carry its 16-byte extended type. That box
/// frames nothing; best effort skips it and keeps the movie's tracks.
#[test]
fn damage_crash_39a7dc98_skips_a_uuid_too_short_for_its_type() {
    use isobmff::reader::{Reader, ReaderConfig, Step};

    const DAMAGED_WORD: usize = 1580;
    const ADDED: u32 = 0xCF82;
    const UUID_AT: u64 = 1277;
    let mut file = test_fixtures::read(
        "mp4/fuzz-regressions/isobmff_damage/crash-39a7dc9860e8ac493fb3ce5f099bb54a4990e7fe",
    );
    let word = u32::from_be_bytes(
        file[DAMAGED_WORD..DAMAGED_WORD + 4]
            .try_into()
            .expect("word"),
    );
    file[DAMAGED_WORD..DAMAGED_WORD + 4].copy_from_slice(&word.wrapping_add(ADDED).to_be_bytes());
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits()).with_total_len(Some(file.len() as u64)),
    );
    let mut reports = Vec::new();
    loop {
        match reader.step().expect("a short uuid box is not a refusal") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end")).expect("end");
                reader
                    .supply(
                        range.offset(),
                        file.get(start..end).expect("supplied range"),
                    )
                    .expect("a short uuid box is not a refusal");
            }
            Step::Damage(damage) => reports.push(damage),
            Step::Done => break,
            _ => {}
        }
    }
    assert!(
        reports
            .iter()
            .any(|damage| damage.what() == "resynchronised"
                && damage.location().byte_range().map(|r| r.offset()) == Some(UUID_AT)),
        "the walk skips the uuid box at its offset: {reports:?}"
    );
}

/// `isobmff_damage` crash-f63f1bbf: a `moov` declaring far more bytes than the
/// input holds is clamped by the top-level walk, and the clamped bytes cannot
/// describe a movie (the artifact reproduces undamaged): it is skipped like any other unreadable clamped
/// box, and the read ends as a file with no movie, not on a body-length error.
#[test]
fn damage_crash_f63f1bbf_skips_an_unreadable_clamped_moov() {
    use isobmff::reader::{Reader, ReaderConfig, Step};

    let file = test_fixtures::read(
        "mp4/fuzz-regressions/isobmff_damage/crash-f63f1bbf7cd18a3887cc2691f3b938b2c3b1b0bd",
    );
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits()).with_total_len(Some(file.len() as u64)),
    );
    let refusal = loop {
        let step = match reader.step() {
            Ok(step) => step,
            Err(err) => break Some(err),
        };
        match step {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end")).expect("end");
                if let Err(err) = reader.supply(range.offset(), file.get(start..end).unwrap_or(&[]))
                {
                    break Some(err);
                }
            }
            Step::Done => break None,
            _ => {}
        }
    };
    assert!(
        refusal.as_ref().is_none_or(|err| matches!(
            err,
            Error::InvalidInput(text) if text.contains("no moov") || text.contains("no track")
        )),
        "an unreadable clamped moov is skipped: {refusal:?}"
    );
}

/// `isobmff_damage` crash-d7936507: the input opens with an `imda` whose size
/// (9) cuts its 32-bit identifier. The box locates media only; it is reported
/// and skipped, and the walk goes on.
#[test]
fn damage_crash_d7936507_reports_a_cut_imda_instead_of_failing() {
    use isobmff::reader::{Reader, ReaderConfig, Step};

    let file = test_fixtures::read(
        "mp4/fuzz-regressions/isobmff_damage/crash-d793650756bbd31d5a2b3b2459084eac3a0750a7",
    );
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits()).with_total_len(Some(file.len() as u64)),
    );
    let mut reports = Vec::new();
    loop {
        match reader.step() {
            Ok(Step::Need(range)) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("range end"))
                    .expect("end")
                    .min(file.len());
                reader
                    .supply(range.offset(), file.get(start..end).unwrap_or(&[]))
                    .expect("a cut imda is not a refusal");
            }
            Ok(Step::Damage(damage)) => reports.push(damage),
            Ok(Step::Done) | Err(_) => break,
            Ok(_) => {}
        }
    }
    assert!(
        reports
            .iter()
            .any(|damage| damage.fourcc() == Some(*b"imda")),
        "the cut imda is reported: {reports:?}"
    );
}

/// `isobmff_reader_fragmented` crash-f995d362dc68d92a8eecafe0589c9f2eeb5f1104
/// (permissive mode, no total length): a top-level box whose `largesize` is
/// all ones. The reader must refuse the box rather than ask for a byte range
/// that ends past the largest 64-bit offset.
#[test]
fn reader_fragmented_crash_f995d362_never_requests_past_the_offset_space() {
    use isobmff::reader::{Mode, Reader, ReaderConfig, SampleOrder, Source, Step};
    const ARTIFACT: [u8; 24] = [
        0x3f, 0x00, 0x00, 0x00, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00,
    ];
    let data = &ARTIFACT[1..];
    let mut reader = Reader::new(
        ReaderConfig::new(test_harness::isobmff_limits())
            .with_total_len(None)
            .with_order(SampleOrder::DecodeTime)
            .with_source(Source::Seekable)
            .with_mode(Mode::Permissive),
    );
    for _ in 0..64 {
        match reader.step() {
            Ok(Step::Need(range)) => {
                let end = range
                    .end()
                    .expect("a requested range ends inside the offset space");
                let start = usize::try_from(range.offset()).unwrap_or(usize::MAX);
                let end = usize::try_from(end).unwrap_or(usize::MAX);
                if reader
                    .supply(range.offset(), data.get(start..end).unwrap_or(&[]))
                    .is_err()
                {
                    break;
                }
            }
            Ok(Step::Done) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

#[test]
fn ipma_entry_ending_at_its_item_id_is_a_typed_error_not_an_index_panic() {
    let body = [0, 0, 0, 0, 0, 0, 0, 2, 0, 1, 1, 1, 0, 2];
    let bytes = boxed(*b"ipma", &body);
    assert!(isobmff::item::ItemPropertyAssociationBox::parse(&bytes).is_err());
}

#[test]
fn vp08_with_an_extends_to_end_vpcc_is_carried_not_retyped() {
    use isobmff::vp_codec::Vp8SampleEntry;
    let hex = "00000000000000010600f1600218000000000000000000000040003000480000004800000000000000010a56504320436f64696e672800000000000000000000000000000000000700f1600218fe000000007670634301000000010a800000010000000000000000000000000014627472740000040100000000ffffff0100008e300076756964008e30";
    let body: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
        .collect();
    let bytes = boxed(*b"vp08", &body);
    if let Ok(entry) = Vp8SampleEntry::parse(&bytes) {
        assert_eq!(entry.try_to_bytes().expect("serializes"), bytes);
    }
}

#[test]
fn two_tracks_with_one_track_id_never_reach_the_plan_twice() {
    use isobmff::reader::{Mode, Reader, ReaderConfig, SampleOrder, Step};
    let data: &[u8] =
        include_bytes!("../../../fuzz/corpus/isobmff_whole_file/regress-4715-duplicate-track-id");
    for mode in [Mode::Strict, Mode::Permissive] {
        let mut reader = Reader::new(
            ReaderConfig::new(test_harness::isobmff_limits())
                .with_total_len(Some(data.len() as u64))
                .with_order(SampleOrder::File)
                .with_mode(mode),
        );
        for _ in 0..100_000 {
            match reader.step() {
                Ok(Step::Need(range)) => {
                    let start = usize::try_from(range.offset()).expect("offset");
                    let end = usize::try_from(range.end().expect("end"))
                        .expect("end")
                        .min(data.len());
                    if reader.supply(range.offset(), &data[start..end]).is_err() {
                        break;
                    }
                }
                Ok(Step::Tracks(tracks)) => {
                    let mut ids: Vec<u32> = tracks.iter().map(|t| t.track_id.value()).collect();
                    ids.sort_unstable();
                    ids.dedup();
                    assert_eq!(
                        ids.len(),
                        tracks.len(),
                        "{mode:?} {:?}",
                        tracks
                            .iter()
                            .map(|t| t.track_id.value())
                            .collect::<Vec<_>>()
                    );
                }
                Ok(Step::Done) | Err(_) => break,
                Ok(_) => {}
            }
        }
    }
}

/// `isobmff_protection_boxes` crash-55bd2731794a818aa43af948ad0bc309ca6136cc:
/// a nested `afrt` box uses size 0 (to the end of `abst`). The form is part of
/// the input framing and must be written back unchanged.
#[test]
fn abst_crash_55bd2731_preserves_a_size_zero_afrt_child() {
    use isobmff::adobe::BootstrapInfoBox;

    const ARTIFACT: [u8; 79] = [
        37, 61, 119, 119, 122, 119, 116, 119, 7, 255, 138, 0, 255, 0, 0, 0, 0, 0, 0, 220, 255, 247,
        0, 0, 0, 2, 255, 77, 33, 1, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 97, 102, 114, 116, 0, 0, 125,
        0, 0, 0, 16, 255, 1, 220, 255, 247, 0, 0, 0, 0, 0, 0, 0, 16, 0, 232, 0, 236, 255, 0, 0, 0,
        0, 0, 0, 0, 97, 102,
    ];
    let bytes = boxed(*b"abst", &ARTIFACT[1..]);
    let parsed = BootstrapInfoBox::parse(&bytes).expect("the artifact parses");
    assert_eq!(parsed.fragment_run_tables().len(), 1);
    let mut out = vec![0; parsed.serialized_len()];
    let written = parsed.serialize_into(&mut out).expect("serialize");
    assert_eq!(
        &out[..written],
        bytes,
        "size-0 child form survives the round trip"
    );
}

const ABST_ARTIFACT: [u8; 79] = [
    37, 61, 119, 119, 122, 119, 116, 119, 7, 255, 138, 0, 255, 0, 0, 0, 0, 0, 0, 220, 255, 247, 0,
    0, 0, 2, 255, 77, 33, 1, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 97, 102, 114, 116, 0, 0, 125, 0, 0,
    0, 16, 255, 1, 220, 255, 247, 0, 0, 0, 0, 0, 0, 0, 16, 0, 232, 0, 236, 255, 0, 0, 0, 0, 0, 0,
    0, 97, 102,
];

fn boxed_form(fourcc: [u8; 4], body: &[u8], largesize: bool, to_end: bool) -> Vec<u8> {
    let header_len = if largesize { 16 } else { 8 };
    let total = header_len + body.len();
    let mut out = Vec::with_capacity(total);
    if to_end {
        out.extend_from_slice(&0u32.to_be_bytes());
    } else if largesize {
        out.extend_from_slice(&1u32.to_be_bytes());
    } else {
        out.extend_from_slice(&(total as u32).to_be_bytes());
    }
    out.extend_from_slice(&fourcc);
    if largesize {
        out.extend_from_slice(&(total as u64).to_be_bytes());
    }
    out.extend_from_slice(body);
    out
}

fn round_trip_abst(bytes: &[u8]) {
    use isobmff::adobe::BootstrapInfoBox;
    let parsed = BootstrapInfoBox::parse(bytes).expect("abst parses");
    let mut out = vec![0; parsed.serialized_len()];
    let written = parsed.serialize_into(&mut out).expect("abst serializes");
    assert_eq!(
        &out[..written],
        bytes,
        "header form survives the round trip"
    );
}

#[test]
fn abst_compact_outer_and_child_round_trip() {
    round_trip_abst(&boxed(*b"abst", &ABST_ARTIFACT[1..]));
}

#[test]
fn abst_largesize_child_round_trip() {
    let child = boxed_form(*b"afrt", &ABST_ARTIFACT[45..], true, false);
    let mut body = ABST_ARTIFACT[1..37].to_vec();
    body.extend_from_slice(&child);
    round_trip_abst(&boxed(*b"abst", &body));
}

#[test]
fn abst_size_zero_last_child_round_trip() {
    let child = boxed_form(*b"afrt", &ABST_ARTIFACT[45..], false, true);
    let mut body = ABST_ARTIFACT[1..37].to_vec();
    body.extend_from_slice(&child);
    round_trip_abst(&boxed(*b"abst", &body));
}

#[test]
fn abst_size_zero_outer_round_trip() {
    round_trip_abst(&boxed_form(*b"abst", &ABST_ARTIFACT[1..], false, true));
}

#[test]
fn abst_asrt_header_forms_round_trip() {
    use isobmff::adobe::SegmentRunTableBox;
    let asrt_body = [0u8; 9];
    for (largesize, to_end) in [(false, false), (true, false), (false, true)] {
        let bytes = boxed_form(*b"asrt", &asrt_body, largesize, to_end);
        let parsed = SegmentRunTableBox::parse(&bytes).expect("asrt parses");
        let mut out = vec![0; parsed.serialized_len()];
        let written = parsed.serialize_into(&mut out).expect("asrt serializes");
        assert_eq!(&out[..written], bytes, "asrt header form survives");
    }
}

#[test]
fn isma_boxes_preserve_largesize_and_size_zero_headers() {
    use broadcast_core::Serialize;
    use isobmff::isma::{KmsBox, SaltBox, SampleFormatBox};

    fn rewrap<T: Serialize<Error = isobmff::Error>>(
        fourcc: [u8; 4],
        value: &T,
        largesize: bool,
        to_end: bool,
    ) -> Vec<u8> {
        let mut out = vec![0; value.serialized_len()];
        let written = value.serialize_into(&mut out).expect("compact body");
        boxed_form(fourcc, &out[8..written], largesize, to_end)
    }

    fn same<T: for<'a> Parse<'a, Error = isobmff::Error> + Serialize<Error = isobmff::Error>>(
        bytes: &[u8],
    ) {
        let parsed = T::parse(bytes).expect("ISMA box parses");
        let mut out = vec![0; parsed.serialized_len()];
        let written = parsed
            .serialize_into(&mut out)
            .expect("ISMA box serializes");
        assert_eq!(&out[..written], bytes, "ISMA header form survives");
    }

    for (largesize, to_end) in [(true, false), (false, true)] {
        same::<KmsBox>(&rewrap(*b"iKMS", &KmsBox::new(b"uri"), largesize, to_end));
        same::<SampleFormatBox>(&rewrap(
            *b"iSFM",
            &SampleFormatBox::new(true, 4, 8),
            largesize,
            to_end,
        ));
        same::<SaltBox>(&rewrap(*b"iSLT", &SaltBox::new(0x1234), largesize, to_end));
    }
}
