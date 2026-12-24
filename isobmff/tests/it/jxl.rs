//! JPEG XL container boxes read from files `cjxl` 0.12.0 wrote (see
//! `fixtures/jxl/PROVENANCE.md`). The expected values come from `jxlinfo -v`,
//! `exiftool` and the encoder's input files, not from this crate's parser.

use broadcast_core::{Parse, Serialize};
use isobmff::jxl::{
    BrotliBox, CodestreamBox, CodestreamIssue, ExifBox, FrameIndexBox, FrameIndexEntry, JxlBox,
    JxlFile, LevelBox, PartBox, ReconstructionBox, SignatureBox,
};

fn bytes_of<T: Serialize<Error = isobmff::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

fn load(name: &str) -> (Vec<u8>, JxlFile) {
    let bytes = test_fixtures::read(&format!("jxl/{name}"));
    let file = JxlFile::parse(&bytes).expect("parse");
    (bytes, file)
}

fn types(file: &JxlFile) -> Vec<&'static str> {
    file.boxes().iter().map(JxlBox::name).collect()
}

fn other_type(file: &JxlFile, code: &[u8; 4]) -> Vec<u8> {
    file.boxes()
        .iter()
        .find_map(|b| match b {
            JxlBox::Other(o) if &o.box_type == code => Some(o.data.clone()),
            _ => None,
        })
        .expect("box present")
}

const PART_COUNTER_AT: usize = 12 + 20 + 8;

const ALL: [&str; 11] = [
    "plain.jxl",
    "l10.jxl",
    "idx.jxl",
    "exifraw.jxl",
    "exifbox.jxl",
    "xmp.jxl",
    "xmpb.jxl",
    "recon.jxl",
    "exifrecon0.jxl",
    "naked.jxl",
    "anim0.jxl",
];

#[test]
fn every_container_fixture_round_trips_byte_for_byte() {
    for name in ALL
        .iter()
        .filter(|n| !n.starts_with("naked") && !n.starts_with("anim0"))
    {
        let (bytes, file) = load(name);
        assert_eq!(bytes_of(&file), bytes, "{name}");
        assert!(
            file.boxes().iter().all(|b| !matches!(b, JxlBox::Other(o) if o.box_type == *b"jxlc" || o.box_type == *b"jxlp" || o.box_type == *b"jxli" || o.box_type == *b"jbrd" || o.box_type == *b"brob" || o.box_type == *b"Exif")),
            "{name}: a typed box stayed opaque"
        );
    }
}

#[test]
fn a_naked_codestream_is_not_a_container() {
    for name in ["naked.jxl", "anim0.jxl"] {
        assert!(JxlFile::parse(&test_fixtures::read(&format!("jxl/{name}"))).is_err());
    }
}

#[test]
fn box_order_matches_jxlinfo() {
    let expect: [(&str, &[&str]); 8] = [
        ("plain.jxl", &["JXL", "ftyp", "jxlc"]),
        ("l10.jxl", &["JXL", "ftyp", "jxll", "jxlc"]),
        (
            "idx.jxl",
            &[
                "JXL", "ftyp", "jxlp", "jxlp", "jxlp", "jxlp", "jxlp", "jxli",
            ],
        ),
        ("exifraw.jxl", &["JXL", "ftyp", "jxlp", "Exif", "jxlp"]),
        ("exifbox.jxl", &["JXL", "ftyp", "jxlp", "brob", "jxlp"]),
        ("xmpb.jxl", &["JXL", "ftyp", "jxlp", "brob", "jxlp"]),
        ("recon.jxl", &["JXL", "ftyp", "jxlp", "jbrd", "jxlp"]),
        (
            "exifrecon0.jxl",
            &["JXL", "ftyp", "jxlp", "jbrd", "Exif", "jxlp"],
        ),
    ];
    for (name, boxes) in expect {
        assert_eq!(types(&load(name).1), boxes, "{name}");
    }
    assert_eq!(
        types(&load("xmp.jxl").1),
        ["JXL", "ftyp", "jxlp", "other", "jxlp"]
    );
}

#[test]
fn signature_file_type_and_level() {
    let (_, file) = load("l10.jxl");
    assert!(matches!(&file.boxes()[0], JxlBox::Signature(s) if s.is_valid()));
    let ftyp = file.file_type().expect("ftyp");
    assert_eq!(&ftyp.major_brand, b"jxl ");
    assert_eq!(ftyp.minor_version, 0);
    assert_eq!(ftyp.compatible_brands, [*b"jxl "]);
    assert_eq!(file.level(), 10);
    assert_eq!(load("plain.jxl").1.level(), 5);
}

#[test]
fn metadata_boxes_carry_the_values_the_tools_read() {
    let (_, exif) = load("exifraw.jxl");
    let JxlBox::Exif(exif_box) = &exif.boxes()[3] else {
        panic!("Exif box");
    };
    assert_eq!(exif_box.tiff_header_offset(), 0);
    assert_eq!(exif_box.data().len(), 134);
    assert_eq!(&exif_box.data()[..4], b"MM\0*");
    assert!(exif_box.data().windows(8).any(|w| w == b"TestMake"));
    assert!(exif_box.data().windows(9).any(|w| w == b"TestModel"));

    let (_, xmp) = load("xmp.jxl");
    assert_eq!(
        other_type(&xmp, b"xml "),
        b"<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"/>"
    );

    for (name, inner, len) in [
        ("exifbox.jxl", b"Exif", 94usize),
        ("xmpb.jxl", b"xml ", 45usize),
    ] {
        let (_, file) = load(name);
        let JxlBox::Brotli(b) = &file.boxes()[3] else {
            panic!("{name}: brob");
        };
        assert_eq!(&b.inner_type(), inner, "{name}");
        assert_eq!(b.compressed().len() + 4, len, "{name}");
    }

    let (_, recon) = load("recon.jxl");
    let JxlBox::Reconstruction(r) = &recon.boxes()[3] else {
        panic!("jbrd");
    };
    assert_eq!(r.data().len(), 175);
    let (_, both) = load("exifrecon0.jxl");
    let JxlBox::Reconstruction(r) = &both.boxes()[3] else {
        panic!("jbrd");
    };
    assert_eq!(r.data().len(), 178);
}

#[test]
fn frame_index_matches_the_five_frame_animation() {
    let (_, file) = load("idx.jxl");
    let index = file.frame_index().expect("jxli");
    assert_eq!((index.tnum(), index.tden()), (1, 1000));
    let seen: Vec<(u64, u64, u64)> = index
        .entries()
        .iter()
        .map(|e| (e.offset(), e.ticks(), e.frames()))
        .collect();
    assert_eq!(
        seen,
        [
            (9, 0, 1),
            (1263, 0, 1),
            (81, 20, 1),
            (102, 40, 1),
            (131, 60, 1)
        ]
    );
    let sizes: Vec<usize> = file
        .boxes()
        .iter()
        .filter_map(|b| match b {
            JxlBox::Part(p) => Some(p.data().len()),
            _ => None,
        })
        .collect();
    assert_eq!(
        sizes.iter().map(|s| s + 12).collect::<Vec<_>>(),
        [1284, 93, 114, 143, 143]
    );
}

#[test]
fn reassembly_equals_the_naked_codestream() {
    let naked = test_fixtures::read("jxl/naked.jxl");
    for name in [
        "plain.jxl",
        "l10.jxl",
        "exifraw.jxl",
        "exifbox.jxl",
        "xmp.jxl",
        "xmpb.jxl",
    ] {
        let assembled = load(name).1.assemble_codestream();
        assert!(
            assembled.issues().is_empty(),
            "{name}: {:?}",
            assembled.issues()
        );
        assert_eq!(assembled.bytes(), &naked[..], "{name}");
    }
    let animation = test_fixtures::read("jxl/anim0.jxl");
    let assembled = load("idx.jxl").1.assemble_codestream();
    assert!(assembled.issues().is_empty());
    assert_eq!(assembled.bytes(), &animation[..]);
}

#[test]
fn a_decoder_accepts_the_reassembled_jpeg_reconstruction_codestream() {
    if !test_fixtures::process::tool_available("djxl", "--version") {
        eprintln!("skip: djxl is not installed");
        return;
    }
    for name in ["recon.jxl", "exifrecon0.jxl"] {
        let assembled = load(name).1.assemble_codestream();
        assert!(assembled.issues().is_empty(), "{name}");
        let input = test_fixtures::process::scratch_file("jxl-djxl", "in.jxl");
        std::fs::write(&*input, assembled.bytes()).expect("write codestream");
        let output = test_fixtures::process::scratch_file("jxl-djxl-out", "out.png");
        let result = test_fixtures::process::output_bounded(
            std::process::Command::new("djxl")
                .arg(&*input)
                .arg(&*output),
            std::time::Duration::from_secs(30),
        )
        .expect("run djxl");
        assert!(
            result.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(std::fs::metadata(&*output).expect("png").len() > 0);
    }
}

fn parts(spec: &[(u32, bool, &[u8])]) -> JxlFile {
    let mut boxes = vec![JxlBox::Signature(SignatureBox::new())];
    for (index, last, data) in spec {
        boxes.push(JxlBox::Part(
            PartBox::new(*index, *last, data.to_vec()).expect("part"),
        ));
    }
    JxlFile::new(boxes)
}

#[test]
fn a_missing_part_is_reported_and_the_rest_is_joined() {
    let file = parts(&[(0, false, b"aa"), (3, true, b"dd")]);
    let out = file.assemble_codestream();
    assert_eq!(out.bytes(), b"aadd");
    assert_eq!(
        out.issues(),
        [CodestreamIssue::MissingParts { first: 1, count: 2 }]
    );
}

#[test]
fn a_duplicate_part_is_reported_and_the_first_kept() {
    let file = parts(&[(0, false, b"aa"), (1, true, b"bb"), (0, false, b"XX")]);
    let out = file.assemble_codestream();
    assert_eq!(out.bytes(), b"aabb");
    assert!(
        out.issues()
            .contains(&CodestreamIssue::DuplicatePart { index: 0 })
    );
    assert!(
        out.issues()
            .contains(&CodestreamIssue::OutOfOrderPart { index: 0 })
    );
}

#[test]
fn out_of_order_parts_are_joined_by_index() {
    let file = parts(&[(1, true, b"bb"), (0, false, b"aa")]);
    let out = file.assemble_codestream();
    assert_eq!(out.bytes(), b"aabb");
    assert_eq!(out.issues(), [CodestreamIssue::OutOfOrderPart { index: 0 }]);
}

#[test]
fn no_last_part_multiple_last_parts_and_parts_after_the_last() {
    let out = parts(&[(0, false, b"aa"), (1, false, b"bb")]).assemble_codestream();
    assert_eq!(out.bytes(), b"aabb");
    assert_eq!(out.issues(), [CodestreamIssue::NoLastPart]);

    let out = parts(&[(0, true, b"aa"), (1, true, b"bb")]).assemble_codestream();
    assert_eq!(out.bytes(), b"aabb".get(..2).expect("two bytes"));
    assert!(
        out.issues()
            .contains(&CodestreamIssue::MultipleLastParts { index: 1 })
    );
    assert!(
        out.issues()
            .contains(&CodestreamIssue::PartAfterLast { index: 1 })
    );

    let out = parts(&[(0, true, b"aa"), (1, false, b"bb")]).assemble_codestream();
    assert_eq!(out.bytes(), b"aa");
    assert_eq!(out.issues(), [CodestreamIssue::PartAfterLast { index: 1 }]);
}

#[test]
fn codestream_boxes_and_parts_together_and_none_at_all() {
    let mut file = parts(&[(0, true, b"pp")]);
    let mut boxes = file.boxes().to_vec();
    boxes.push(JxlBox::Codestream(CodestreamBox::new(b"whole".to_vec())));
    boxes.push(JxlBox::Codestream(CodestreamBox::new(b"second".to_vec())));
    file = JxlFile::new(boxes);
    let out = file.assemble_codestream();
    assert_eq!(out.bytes(), b"whole");
    assert_eq!(
        out.issues(),
        [
            CodestreamIssue::MultipleCodestreams,
            CodestreamIssue::CodestreamAndParts
        ]
    );
    let none = JxlFile::new(vec![JxlBox::Signature(SignatureBox::new())]).assemble_codestream();
    assert!(none.bytes().is_empty());
    assert_eq!(none.issues(), [CodestreamIssue::NoCodestream]);
}

#[test]
fn an_unreadable_part_is_reported() {
    let mut bytes = bytes_of(&SignatureBox::new());
    bytes.extend_from_slice(&[0, 0, 0, 10, b'j', b'x', b'l', b'p', 1, 2]);
    let file = JxlFile::parse(&bytes).expect("parse");
    assert!(matches!(&file.boxes()[1], JxlBox::Other(_)));
    assert_eq!(bytes_of(&file), bytes);
    assert_eq!(
        file.assemble_codestream().issues(),
        [CodestreamIssue::UnreadablePart]
    );
    let damage = CodestreamIssue::UnreadablePart.to_damage();
    assert_eq!(damage.fourcc(), Some(*b"jxlp"));
}

#[test]
fn a_changed_field_changes_the_bytes() {
    let (bytes, file) = load("l10.jxl");
    let level_at = bytes.windows(4).position(|w| w == b"jxll").expect("jxll") + 4;
    assert_eq!(bytes[level_at], 10);
    let mut boxes = file.boxes().to_vec();
    boxes[2] = JxlBox::Level(LevelBox::new(5));
    let changed = bytes_of(&JxlFile::new(boxes));
    assert_eq!(changed[level_at], 5);
    assert_eq!(
        changed.iter().zip(&bytes).filter(|(a, b)| a != b).count(),
        1
    );

    let (bytes, file) = load("exifraw.jxl");
    let mut boxes = file.boxes().to_vec();
    let JxlBox::Exif(e) = &boxes[3] else { panic!() };
    boxes[3] = JxlBox::Exif(ExifBox::new(7, e.data().to_vec()));
    let changed = bytes_of(&JxlFile::new(boxes));
    assert_ne!(changed, bytes);
    assert_eq!(changed.len(), bytes.len());

    let (bytes, file) = load("idx.jxl");
    let mut boxes = file.boxes().to_vec();
    boxes[2] = JxlBox::Part(
        PartBox::new(
            0,
            true,
            match &boxes[2] {
                JxlBox::Part(p) => p.data().to_vec(),
                _ => panic!(),
            },
        )
        .expect("part"),
    );
    let changed = bytes_of(&JxlFile::new(boxes));
    assert_eq!(changed[PART_COUNTER_AT], bytes[PART_COUNTER_AT] | 0x80);
}

#[test]
fn unknown_children_trailing_bytes_and_odd_forms_are_carried_as_read() {
    let (bytes, _) = load("l10.jxl");
    let mut tail = bytes.clone();
    tail.extend_from_slice(&[0, 0, 0, 9, b'j', b'x', b'p', b'l', 7]);
    tail.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
    let file = JxlFile::parse(&tail).expect("parse");
    assert!(matches!(file.boxes().last(), Some(JxlBox::Other(o)) if o.box_type == *b"jxpl"));
    assert_eq!(file.trailing(), &[0xAA, 0xBB, 0xCC]);
    assert_eq!(bytes_of(&file), tail);

    let mut level = bytes_of(&LevelBox::new(10));
    level.push(0xEE);
    level[3] += 1;
    let parsed = LevelBox::parse(&level).expect("jxll");
    assert_eq!(parsed.trailing(), &[0xEE]);
    assert_eq!(bytes_of(&parsed), level);

    let mut signature = bytes_of(&SignatureBox::new());
    signature[8] = 0;
    let parsed = SignatureBox::parse(&signature).expect("signature");
    assert!(!parsed.is_valid());
    assert_eq!(bytes_of(&parsed), signature);
}

#[test]
fn a_non_canonical_varint_keeps_its_box_opaque() {
    let index = FrameIndexBox::new(1, 1000, vec![FrameIndexEntry::new(1, 2, 3).expect("entry")]);
    let mut bytes = bytes_of(&index);
    assert_eq!(FrameIndexBox::parse(&bytes).expect("canonical"), index);
    let body_at = 8;
    bytes[body_at + 9] = 0x81;
    bytes.insert(body_at + 10, 0x00);
    bytes[3] += 1;
    let mut file_bytes = bytes_of(&SignatureBox::new());
    file_bytes.extend_from_slice(&bytes);
    let file = JxlFile::parse(&file_bytes).expect("parse");
    assert!(matches!(&file.boxes()[1], JxlBox::Other(_)));
    assert_eq!(bytes_of(&file), file_bytes);
}

#[test]
fn a_frame_index_with_a_trailing_byte_and_zero_tden_is_carried() {
    let mut bytes = bytes_of(&FrameIndexBox::new(
        0,
        0,
        vec![FrameIndexEntry::new(u64::MAX >> 1, 0, 0).expect("entry")],
    ));
    bytes.push(9);
    bytes[3] += 1;
    let parsed = FrameIndexBox::parse(&bytes).expect("jxli");
    assert_eq!(parsed.tden(), 0);
    assert_eq!(parsed.entries()[0].offset(), u64::MAX >> 1);
    assert_eq!(parsed.trailing(), &[9]);
    assert_eq!(bytes_of(&parsed), bytes);
    assert!(FrameIndexEntry::new(u64::MAX, 0, 0).is_err());
}

#[test]
fn a_hostile_entry_count_is_refused_before_allocating() {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&[0, 0, 0, 0, b'j', b'x', b'l', b'i']);
    bytes.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]);
    bytes.extend_from_slice(&[0; 8]);
    let len = u32::try_from(bytes.len()).expect("len");
    bytes[..4].copy_from_slice(&len.to_be_bytes());
    assert!(FrameIndexBox::parse(&bytes).is_err());
}

#[test]
fn part_index_is_thirty_one_bits() {
    assert!(PartBox::new(isobmff::jxl::PART_INDEX_MAX, true, vec![]).is_ok());
    assert!(PartBox::new(isobmff::jxl::PART_INDEX_MAX + 1, true, vec![]).is_err());
}

#[test]
fn brotli_and_reconstruction_boxes_are_opaque_payloads() {
    let brob = BrotliBox::new(*b"Exif", vec![1, 2, 3]);
    assert_eq!(BrotliBox::parse(&bytes_of(&brob)).expect("brob"), brob);
    let jbrd = ReconstructionBox::new(vec![4, 5]);
    assert_eq!(
        ReconstructionBox::parse(&bytes_of(&jbrd)).expect("jbrd"),
        jbrd
    );
}

#[test]
fn truncating_and_flipping_every_fixture_never_panics_and_keeps_the_round_trip() {
    for name in ALL
        .iter()
        .filter(|n| !n.starts_with("naked") && !n.starts_with("anim0"))
    {
        let bytes = test_fixtures::read(&format!("jxl/{name}"));
        let mut variants = Vec::new();
        for cut in 0..bytes.len() {
            variants.push(bytes[..cut].to_vec());
        }
        for at in (0..bytes.len()).step_by(7) {
            let mut flipped = bytes.clone();
            flipped[at] ^= 0xFF;
            variants.push(flipped);
        }
        for variant in variants {
            if let Ok(file) = JxlFile::parse(&variant) {
                assert_eq!(bytes_of(&file), variant, "{name}");
                let _ = file.assemble_codestream();
            }
        }
    }
}

fn raw_box(code: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(code);
    out.extend_from_slice(body);
    out
}

fn raw_size0(code: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = 0u32.to_be_bytes().to_vec();
    out.extend_from_slice(code);
    out.extend_from_slice(body);
    out
}

fn raw_wide(code: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = 1u32.to_be_bytes().to_vec();
    out.extend_from_slice(code);
    out.extend_from_slice(&((body.len() + 16) as u64).to_be_bytes());
    out.extend_from_slice(body);
    out
}

fn head(version: u32) -> Vec<u8> {
    let mut body = b"jxl ".to_vec();
    body.extend_from_slice(&version.to_be_bytes());
    body.extend_from_slice(b"jxl ");
    let mut out = raw_box(b"JXL ", &[0x0D, 0x0A, 0x87, 0x0A]);
    out.extend(raw_box(b"ftyp", &body));
    out
}

fn part(index: u32, last: bool, data: &[u8]) -> Vec<u8> {
    let counter = index | if last { 0x8000_0000 } else { 0 };
    let mut body = counter.to_be_bytes().to_vec();
    body.extend_from_slice(data);
    body
}

#[test]
fn size_zero_and_wide_boxes_are_typed_and_write_back_exactly() {
    let stream = [0xFF, 0x0A, 1, 2, 3];
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("jxlc size 0", raw_size0(b"jxlc", &stream)),
        ("jxlc wide", raw_wide(b"jxlc", &stream)),
        ("jxll wide", {
            let mut v = raw_wide(b"jxll", &[10]);
            v.extend(raw_box(b"jxlc", &stream));
            v
        }),
    ];
    for (name, tail) in cases {
        let mut bytes = head(0);
        bytes.extend(&tail);
        let file = JxlFile::parse(&bytes).expect(name);
        assert!(
            file.boxes()
                .iter()
                .skip(2)
                .all(|b| !matches!(b, JxlBox::Other(_))),
            "{name}: stayed opaque"
        );
        assert_eq!(file.assemble_codestream().bytes(), &stream, "{name}");
        assert_eq!(bytes_of(&file), bytes, "{name}");
    }
    let mut parts = head(0);
    parts.extend(raw_wide(b"jxlp", &part(0, false, &[0xFF, 0x0A])));
    parts.extend(raw_size0(b"jxlp", &part(1, true, &[7, 8])));
    let file = JxlFile::parse(&parts).expect("parts");
    assert!(
        file.boxes()
            .iter()
            .skip(2)
            .all(|b| matches!(b, JxlBox::Part(_)))
    );
    assert_eq!(file.assemble_codestream().bytes(), &[0xFF, 0x0A, 7, 8]);
    assert!(file.assemble_codestream().issues().is_empty());
    assert_eq!(bytes_of(&file), parts);
}

#[test]
fn a_size_zero_box_that_is_not_last_in_a_built_file_is_written_compact() {
    let mut bytes = head(0);
    bytes.extend(raw_size0(b"jxlc", &[0xFF, 0x0A]));
    let file = JxlFile::parse(&bytes).expect("parse");
    let built = JxlFile::new(vec![
        file.boxes()[0].clone(),
        file.boxes()[2].clone(),
        file.boxes()[1].clone(),
    ])
    .with_form(1, isobmff::jxl::BoxForm::to_end());
    let out = bytes_of(&built);
    let again = JxlFile::parse(&out).expect("reparse");
    assert_eq!(again.boxes().len(), 3);
    assert!(matches!(again.boxes()[2], JxlBox::FileType(_)));
}

#[test]
fn an_over_long_or_over_wide_varint_is_refused_by_the_typed_box_and_kept_opaque_in_a_file() {
    let over_long = [0x01, 0, 0, 0, 1, 0, 0, 0, 1, 0x81, 0x00, 2, 3];
    let boxed = raw_box(b"jxli", &over_long);
    assert!(FrameIndexBox::parse(&boxed).is_err());
    let wide: Vec<u8> = [0x01u8, 0, 0, 0, 1, 0, 0, 0, 1]
        .into_iter()
        .chain(std::iter::repeat_n(0xFF, 9))
        .chain([0x01, 2, 3])
        .collect();
    assert!(FrameIndexBox::parse(&raw_box(b"jxli", &wide)).is_err());
    let mut file = head(0);
    file.extend(boxed);
    let parsed = JxlFile::parse(&file).expect("file");
    assert!(matches!(parsed.boxes()[2], JxlBox::Other(_)));
    assert_eq!(bytes_of(&parsed), file);
}

#[test]
fn the_last_varint_is_exactly_sixty_three_bits() {
    let top = FrameIndexEntry::new(u64::MAX >> 1, 0, 0).expect("63 bits");
    let index = FrameIndexBox::new(1, 1, vec![top]);
    assert_eq!(
        FrameIndexBox::parse(&bytes_of(&index)).expect("parse"),
        index
    );
    assert!(FrameIndexEntry::new(u64::MAX >> 1 | 1 << 63, 0, 0).is_err());
    let ten_groups: Vec<u8> = [0x01u8, 0, 0, 0, 1, 0, 0, 0, 1]
        .into_iter()
        .chain(std::iter::repeat_n(0x80, 9))
        .chain([0x01, 0, 0])
        .collect();
    assert!(FrameIndexBox::parse(&raw_box(b"jxli", &ten_groups)).is_err());
}

#[test]
fn a_version_one_file_may_carry_parts_out_of_order_and_a_version_zero_may_not() {
    let (bytes, _) = load("stream.jxl");
    let file = JxlFile::parse(&bytes).expect("parse");
    assert_eq!(file.file_type().expect("ftyp").minor_version, 1);
    assert_eq!(bytes_of(&file), bytes);
    let in_order = file.assemble_codestream();
    assert!(in_order.issues().is_empty());

    let swap = |bytes: &[u8], version: u32| {
        let mut boxes = Vec::new();
        let mut at = 0usize;
        while at < bytes.len() {
            let size = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("size")) as usize;
            boxes.push(bytes[at..at + size].to_vec());
            at += size;
        }
        boxes.swap(3, 4);
        let mut out = boxes.concat();
        out[PART_VERSION_AT..PART_VERSION_AT + 4].copy_from_slice(&version.to_be_bytes());
        out
    };
    let v1 = JxlFile::parse(&swap(&bytes, 1)).expect("v1");
    let v1_out = v1.assemble_codestream();
    assert!(
        !v1_out
            .issues()
            .iter()
            .any(|i| matches!(i, CodestreamIssue::OutOfOrderPart { .. })),
        "{:?}",
        v1_out.issues()
    );
    assert_eq!(v1_out.bytes(), in_order.bytes());
    let v0 = JxlFile::parse(&swap(&bytes, 0)).expect("v0");
    let v0_out = v0.assemble_codestream();
    assert_eq!(v0_out.bytes(), in_order.bytes());
    assert!(
        v0_out
            .issues()
            .iter()
            .any(|i| matches!(i, CodestreamIssue::OutOfOrderPart { .. }))
    );
}

const PART_VERSION_AT: usize = 12 + 8 + 4;

#[test]
fn out_of_order_is_a_reported_informational_timeline_repair() {
    let damage = CodestreamIssue::OutOfOrderPart { index: 3 }.to_damage();
    assert_eq!(
        damage.kind(),
        broadcast_core::damage::DamageKind::TimelineRepaired
    );
    assert_eq!(
        damage.severity(),
        broadcast_core::damage::Severity::Informational
    );
}

#[test]
fn parts_then_a_codestream_box_are_one_stream() {
    let mut bytes = head(0);
    bytes.extend(raw_box(b"jxlp", &part(0, false, &[0xFF, 0x0A])));
    bytes.extend(raw_box(b"jxlc", &[5, 6]));
    let assembled = JxlFile::parse(&bytes).expect("parse").assemble_codestream();
    assert_eq!(assembled.bytes(), &[0xFF, 0x0A, 5, 6]);
    assert!(assembled.issues().is_empty(), "{:?}", assembled.issues());
}

#[test]
fn a_missing_ftyp_a_future_version_and_a_bad_signature_are_reported_not_refused() {
    use isobmff::jxl::ContainerIssue;
    let mut no_ftyp = raw_box(b"JXL ", &[0x0D, 0x0A, 0x87, 0x0A]);
    no_ftyp.extend(raw_box(b"jxlc", &[1]));
    let file = JxlFile::parse(&no_ftyp).expect("parse");
    assert_eq!(file.container_issues(), [ContainerIssue::MissingFileType]);

    let mut v2 = head(2);
    v2.extend(raw_box(b"jxlc", &[1]));
    let file = JxlFile::parse(&v2).expect("parse");
    assert_eq!(
        file.container_issues(),
        [ContainerIssue::UnsupportedVersion { version: 2 }]
    );

    let mut bad = raw_box(b"JXL ", &[0, 0, 0, 0]);
    bad.extend(head(0).split_off(12));
    bad.extend(raw_box(b"jxlc", &[1]));
    let file = JxlFile::parse(&bad).expect("parse");
    assert_eq!(file.container_issues(), [ContainerIssue::BadSignature]);

    let mut long = raw_box(b"JXL ", &[0x0D, 0x0A, 0x87, 0x0A, 0]);
    long.extend(head(0).split_off(12));
    let file = JxlFile::parse(&long).expect("parse");
    assert_eq!(file.container_issues(), [ContainerIssue::BadSignature]);

    assert!(
        JxlFile::parse(&head(0))
            .expect("ok")
            .container_issues()
            .is_empty()
    );
    assert!(
        JxlFile::parse(&head(1))
            .expect("ok")
            .container_issues()
            .is_empty()
    );
}

#[test]
fn the_signature_box_is_exactly_four_bytes() {
    assert!(SignatureBox::parse(&raw_box(b"JXL ", &[0x0D, 0x0A, 0x87, 0x0A])).is_ok());
    assert!(SignatureBox::parse(&raw_box(b"JXL ", &[0x0D, 0x0A, 0x87, 0x0A, 0])).is_err());
    assert!(SignatureBox::parse(&raw_box(b"JXL ", &[0x0D, 0x0A, 0x87])).is_err());
    assert!(
        !SignatureBox::parse(&raw_box(b"JXL ", &[0, 0, 0, 0]))
            .expect("parse")
            .is_valid()
    );
}

#[test]
fn a_naturally_out_of_order_file_joins_to_the_in_order_codestream() {
    let (bytes, file) = load("oooflat.jxl");
    assert_eq!(bytes_of(&file), bytes);
    assert_eq!(file.file_type().expect("ftyp").minor_version, 1);
    let indices: Vec<u32> = file
        .boxes()
        .iter()
        .filter_map(|b| match b {
            JxlBox::Part(p) => Some(p.index()),
            _ => None,
        })
        .collect();
    assert!(indices.windows(2).any(|w| w[0] > w[1]), "{indices:?}");
    let assembled = file.assemble_codestream();
    assert!(assembled.issues().is_empty(), "{:?}", assembled.issues());
    assert_eq!(
        assembled.bytes(),
        test_fixtures::read("jxl/oooflat-naked.jxl")
    );
}

fn mixed(items: &[(&str, u32, bool, &[u8])], version: u32) -> JxlFile {
    let mut bytes = head(version);
    for (kind, index, last, data) in items {
        match *kind {
            "p" => bytes.extend(raw_box(b"jxlp", &part(*index, *last, data))),
            _ => bytes.extend(raw_box(b"jxlc", data)),
        }
    }
    JxlFile::parse(&bytes).expect("parse")
}

#[test]
fn a_codestream_box_ends_the_stream_and_what_follows_is_reported() {
    let a = mixed(
        &[
            ("p", 0, false, b"AA"),
            ("c", 0, false, b"CC"),
            ("p", 1, true, b"BB"),
        ],
        0,
    )
    .assemble_codestream();
    assert_eq!(a.bytes(), b"AACC");
    assert_eq!(a.issues(), [CodestreamIssue::CodestreamAndParts]);

    let b = mixed(
        &[
            ("p", 0, false, b"AA"),
            ("c", 0, false, b"CC"),
            ("c", 0, false, b"DD"),
        ],
        0,
    )
    .assemble_codestream();
    assert_eq!(b.bytes(), b"AACC");
    assert_eq!(b.issues(), [CodestreamIssue::MultipleCodestreams]);

    let c = mixed(
        &[
            ("p", 0, false, b"AA"),
            ("c", 0, false, b"CC"),
            ("p", 1, false, b"BB"),
        ],
        0,
    )
    .assemble_codestream();
    assert_eq!(c.bytes(), b"AACC");
    assert_eq!(c.issues(), [CodestreamIssue::CodestreamAndParts]);
}

#[test]
fn every_ordering_keeps_each_payload_or_names_what_it_left_out() {
    let choices: [(&str, u32, bool, &[u8]); 6] = [
        ("c", 0, false, b"c0"),
        ("p", 0, false, b"p0"),
        ("p", 1, false, b"p1"),
        ("p", 2, true, b"p2"),
        ("p", 1, true, b"q1"),
        ("c", 0, false, b"c1"),
    ];
    let mut checked = 0u32;
    for len in 1..=4usize {
        let total = choices.len().pow(len as u32);
        for n in 0..total {
            let mut items = Vec::new();
            let mut rest = n;
            for _ in 0..len {
                let (kind, index, last, data) = choices[rest % choices.len()];
                rest /= choices.len();
                items.push((kind, index, last, data));
            }
            for version in [0, 1] {
                let out = mixed(&items, version).assemble_codestream();
                let all_in = items
                    .iter()
                    .all(|(_, _, _, d)| out.bytes().windows(d.len()).any(|w| w == *d));
                assert!(
                    all_in || !out.issues().is_empty(),
                    "{items:?} v{version}: {:?} with no issue",
                    out.bytes()
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 2000);
}

#[test]
fn a_repeated_misplaced_or_wrong_brand_ftyp_is_reported() {
    use isobmff::jxl::ContainerIssue as C;
    let ftyp = |brand: &[u8; 4]| {
        let mut body = brand.to_vec();
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(b"jxl ");
        raw_box(b"ftyp", &body)
    };
    let sig = raw_box(b"JXL ", &[0x0D, 0x0A, 0x87, 0x0A]);
    let third = [sig.clone(), raw_box(b"jxll", &[5]), ftyp(b"jxl ")].concat();
    assert_eq!(
        JxlFile::parse(&third).expect("parse").container_issues(),
        [C::FileTypeNotSecond]
    );
    let twice = [sig.clone(), ftyp(b"jxl "), ftyp(b"jxl ")].concat();
    assert_eq!(
        JxlFile::parse(&twice).expect("parse").container_issues(),
        [C::RepeatedFileType]
    );
    let brand = [sig, ftyp(b"mif1")].concat();
    assert_eq!(
        JxlFile::parse(&brand).expect("parse").container_issues(),
        [C::WrongMajorBrand { brand: *b"mif1" }]
    );
}

#[test]
fn the_form_of_an_opaque_box_is_its_own_and_can_be_set() {
    use isobmff::jxl::BoxForm;
    let mut bytes = head(0);
    bytes.extend(raw_size0(b"zzzz", &[1, 2]));
    let file = JxlFile::parse(&bytes).expect("parse");
    assert_eq!(file.form(2), Some(BoxForm::to_end()));
    let wide = file.clone().with_form(2, BoxForm::largesize());
    assert_eq!(wide.form(2), Some(BoxForm::largesize()));
    assert_eq!(bytes_of(&wide).len(), bytes.len() + 8);
    assert_eq!(file.form(9), None);
}
