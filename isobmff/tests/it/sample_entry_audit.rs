//! Every typed sample entry kind, parsed from a real fixture and re-serialized
//! after each fixed field is flipped to a non-default value.
//!
//! The crate's rule is that a parse -> serialize trip is byte-identical for
//! anything it parses; an entry it cannot represent must be a typed error. A
//! field that is normalised or re-derived on write instead of carried fails
//! here.

use broadcast_core::Serialize;
use isobmff::box_types::{BOX_HEADER_MIN_SIZE, BoxIter};
use isobmff::init_segment::{SampleEntryVariant, sample_entry_variant};
use isobmff::meta_track::{
    TextMetaDataSampleEntry, UriMetaDataSampleEntry, XmlMetaDataSampleEntry,
};
use test_fixtures as fixtures;

/// SampleEntry fixed fields: `reserved[6]` + `data_reference_index`.
const SAMPLE_ENTRY_FIXED_LEN: usize = 8;
/// VisualSampleEntry fixed fields after the box header (§12.1.3).
const VISUAL_FIXED_LEN: usize = 78;
/// AudioSampleEntry version 0 fixed fields after the box header (§12.2.3).
const AUDIO_FIXED_LEN: usize = 28;
/// QuickTime timecode sample entry fixed fields through `number_of_frames`.
const TIMECODE_FIXED_LEN: usize = 25;
/// RTP/SRTP/RTCP/FD hint entry fixed fields after the box header:
/// `hinttrackversion`, `highestcompatibleversion` and either `maxpacketsize`
/// or the FD partition/overhead words (§9.1.2, §9.2.3, §9.4.1).
const HINT_RTP_FIXED_LEN: usize = 16;
/// MPEG-2 TS hint entry fixed fields after the box header (§9.3.3).
const HINT_TS_FIXED_LEN: usize = 15;
/// A byte value unlikely to equal a field's default.
const NON_DEFAULT: u8 = 0xA5;

/// One fixture entry with the fixed-field length its kind carries.
struct Entry {
    label: &'static str,
    bytes: Vec<u8>,
    fixed_len: usize,
}

fn walk(data: &[u8], out: &mut Vec<Vec<u8>>, depth: u32) {
    if depth > SAMPLE_ENTRY_FIXED_LEN as u32 {
        return;
    }
    for item in BoxIter::new(data) {
        let Ok(item) = item else {
            return;
        };
        match &item.header.box_type.get() {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => walk(item.body, out, depth + 1),
            b"stsd" => {
                let Some(count) = item
                    .body
                    .get(4..8)
                    .and_then(|b| <[u8; 4]>::try_from(b).ok())
                    .map(u32::from_be_bytes)
                else {
                    continue;
                };
                for entry in BoxIter::clamped(item.body.get(8..).unwrap_or_default())
                    .take(usize::try_from(count).unwrap_or(usize::MAX))
                {
                    let Ok(entry) = entry else {
                        break;
                    };
                    out.push(entry.bytes.to_vec());
                }
            }
            _ => {}
        }
    }
}

fn sample_entries(data: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    walk(data, &mut out, 0);
    out
}

fn fixed_len(fourcc: &[u8]) -> usize {
    match fourcc {
        b"avc1" | b"avc2" | b"avc3" | b"avc4" | b"avcp" | b"hvc1" | b"hev1" | b"dvh1" | b"dvhe"
        | b"vvc1" | b"vvi1" | b"mp4v" | b"av01" | b"vp09" | b"PNTG" | b"SVQ1" | b"SVQ3"
        | b"WRLE" | b"ap4h" | b"ap4x" | b"apch" | b"apcn" | b"apco" | b"apcs" | b"aprh"
        | b"aprn" | b"civd" | b"dvh5" | b"dvh6" | b"dvhp" | b"dvi " | b"flic" | b"gif "
        | b"h261" | b"h263" | b"jpeg" | b"mjpa" | b"mjpb" | b"png " | b"rle " | b"rpza"
        | b"tga " | b"tiff" | b"s263" => VISUAL_FIXED_LEN,
        b"mp4a" | b"enca" | b"ac-3" | b"ec-3" | b"ac-4" | b"Opus" | b"fLaC" | b"mha1" | b"mha2"
        | b"mhm1" | b"mhm2" | b"dtsc" | b"dtsh" | b"dtsl" | b"dtse" | b"lpcm" | b"in24"
        | b"in32" | b"sowt" | b"twos" | b"raw " | b"fl32" | b"fl64" | b"ima4" | b"MAC3 "
        | b"MAC6 " | b"ulaw" | b"alaw" | b"NONE" | b"QDM2" | b"QDMC" | b"Qclp" | b"agsm"
        | b"vdva" | b"samr" | b"sawb" | b"sawp" | b"sevs" => AUDIO_FIXED_LEN,
        b"tmcd" => TIMECODE_FIXED_LEN,
        b"rtp " | b"srtp" | b"rrtp" | b"rsrp" | b"rtcp" | b"stcp" | b"prtp" | b"fdp " => {
            HINT_RTP_FIXED_LEN
        }
        b"rm2t" | b"sm2t" | b"pm2t" => HINT_TS_FIXED_LEN,
        _ => SAMPLE_ENTRY_FIXED_LEN,
    }
}

fn entries(data: &[u8], label: &'static str) -> Vec<Entry> {
    sample_entries(data)
        .into_iter()
        .filter(|bytes| bytes.len() > BOX_HEADER_MIN_SIZE + fixed_len(&bytes[4..8]))
        .map(|bytes| Entry {
            label,
            fixed_len: fixed_len(&bytes[4..8]),
            bytes,
        })
        .collect()
}

fn audit(entry: &Entry) -> usize {
    let mut checked = 0usize;
    for offset in BOX_HEADER_MIN_SIZE..BOX_HEADER_MIN_SIZE + entry.fixed_len {
        let Some(original) = entry.bytes.get(offset).copied() else {
            break;
        };
        let mut bytes = entry.bytes.clone();
        bytes[offset] = original ^ NON_DEFAULT;
        if let Ok(variant) = sample_entry_variant(&bytes) {
            let out = variant.try_to_bytes().unwrap_or_else(|err| {
                panic!(
                    "{} entry offset {offset}: serialize failed after parse: {err}",
                    entry.label
                )
            });
            assert_eq!(
                out, bytes,
                "{} entry offset {offset}: fixed field not carried",
                entry.label
            );
        }
        checked += 1;
    }
    checked
}

/// The committed fixtures whose sample entries this audit reads.
const FIXTURES: [&str; 20] = [
    "mp4/frag/av1.frag.mp4",
    "mp4/frag/hevc-main.frag.mp4",
    "mp4/frag/vvc.frag.mp4",
    "mp4/cmaf/av-frag.mp4",
    "mp4/flac.mp4",
    "mp4/opus.mp4",
    "mp4/stpp.mp4",
    "mp4/cmaf-av-subtitle/av-subtitle-frag.mp4",
    "mp4/quicktime/qt-prores-apco.mov",
    "mp4/quicktime/qt-prores-apcs.mov",
    "mp4/quicktime/qt-prores-apcn.mov",
    "mp4/quicktime/qt-prores-apch.mov",
    "mp4/quicktime/qt-prores-ap4h.mov",
    "mp4/quicktime/qt-prores-ap4x.mov",
    "mp4/quicktime/qt-mjpeg.mov",
    "mp4/quicktime/qt-svq1.mov",
    "mp4/quicktime/qt-h263.mov",
    "mp4/quicktime/qt-pcm-s16le.mov",
    "mp4/quicktime/qt-pcm-s24le.mov",
    "mp4/3gpp/h263.3gp",
];

/// Bytes appended to an entry's child region.
const TRAILER: [u8; 4] = [0xD1, 0x2C, 0x9B, 0x5E];
/// Where an entry's four-CC sits in its header.
const FOURCC_RANGE: core::ops::Range<usize> =
    BOX_HEADER_MIN_SIZE - core::mem::size_of::<u32>()..BOX_HEADER_MIN_SIZE;

#[test]
fn committed_visual_audio_and_subtitle_entries_are_byte_exact() {
    let mut all = Vec::new();
    for fixture in FIXTURES {
        let data = fixtures::read(fixture);
        all.extend(entries(&data, fixture));
    }
    let mut checked = 0usize;
    for entry in &all {
        checked += audit(entry);
    }
    assert!(checked > 0, "at least one fixed byte was exercised");
}

/// An entry a reader must locate samples through keeps a child region its own
/// syntax does not describe: four bytes appended past its last child grow its
/// size and come back out.
#[test]
fn a_committed_entry_keeps_a_trailing_region_it_does_not_describe() {
    let mut checked = 0usize;
    let mut dropped = Vec::new();
    for fixture in FIXTURES {
        let data = fixtures::read(fixture);
        for entry in entries(&data, fixture) {
            let mut grown = entry.bytes.clone();
            grown.extend_from_slice(&TRAILER);
            let total = u32::try_from(grown.len()).expect("entry length");
            grown[..FOURCC_RANGE.start].copy_from_slice(&total.to_be_bytes());
            let Ok(variant) = sample_entry_variant(&grown) else {
                continue;
            };
            let out = variant.try_to_bytes().unwrap_or_else(|err| {
                panic!("{fixture} entry: serialize failed after parse: {err}")
            });
            if out != grown {
                let fourcc = String::from_utf8_lossy(&grown[FOURCC_RANGE]).into_owned();
                dropped.push(format!(
                    "{fixture} {fourcc}: {} in, {} out",
                    grown.len(),
                    out.len()
                ));
            }
            checked += 1;
        }
    }
    assert!(checked > 0, "at least one entry was exercised");
    assert!(
        dropped.is_empty(),
        "{} entries dropped bytes past their last child: {dropped:?}",
        dropped.len()
    );
}

#[test]
fn private_quicktime_and_metadata_entries_are_byte_exact() {
    let who = "sample entry audit";
    let mut all = Vec::new();
    for fixture in [
        "mp4/quicktime/lavf-pcm24.mov",
        "mp4/quicktime/iphone-x-live-photo.mov",
        "mp4/quicktime/lavf-aac-tmcd.mov",
    ] {
        let Some(data) = fixtures::require_bytes(fixture, who) else {
            return;
        };
        all.extend(entries(&data, fixture));
    }
    for entry in &all {
        audit(entry);
    }
}

#[test]
fn metadata_entries_without_a_fixture_carry_reserved() {
    let built = [
        XmlMetaDataSampleEntry::new("", "urn:example")
            .try_to_bytes()
            .expect("metx serializes"),
        TextMetaDataSampleEntry::new("", "text/plain")
            .try_to_bytes()
            .expect("mett serializes"),
        UriMetaDataSampleEntry::new("urn:example")
            .try_to_bytes()
            .expect("urim serializes"),
    ];
    for bytes in built {
        for offset in BOX_HEADER_MIN_SIZE..BOX_HEADER_MIN_SIZE + SAMPLE_ENTRY_FIXED_LEN {
            let mut mutated = bytes.clone();
            mutated[offset] ^= NON_DEFAULT;
            if let Ok(variant) = sample_entry_variant(&mutated) {
                let out = variant.try_to_bytes().expect("metadata entry serializes");
                assert_eq!(out, mutated, "metadata entry offset {offset} not carried");
            }
        }
    }
}
#[test]
fn rgan_entry_keeps_its_reserved_block_and_unwalkable_tail() {
    let mut bytes = Vec::new();
    let reserved = [9u8, 8, 7, 6, 5, 4];
    let mut body = Vec::new();
    body.extend_from_slice(&reserved);
    body.extend_from_slice(&1u16.to_be_bytes());
    body.extend_from_slice(&[
        0, 0, 0, 16, b'r', b'g', b'a', b'C', 0, 0, 0, 0, 1, 64, 0, 240,
    ]);
    body.extend_from_slice(&[0, 0, 0, 16, b'p', b'a', b's', b'p', 0, 0, 0, 1, 0, 0, 0, 1]);
    body.extend_from_slice(&[0, 0, 0, 64, b'f', b'r', b'e', b'e', 0xAA]);
    let total = u32::try_from(body.len() + BOX_HEADER_MIN_SIZE).expect("entry length");
    bytes.extend_from_slice(&total.to_be_bytes());
    bytes.extend_from_slice(b"rgan");
    bytes.extend_from_slice(&body);

    let SampleEntryVariant::Rgan(entry) = sample_entry_variant(&bytes).expect("rgan parses") else {
        panic!("expected the rgan entry kind");
    };
    assert_eq!(entry.data_reference_index(), 1);
    assert_eq!(entry.config().reference_width(), 320);
    assert_eq!(entry.config().reference_height(), 240);
    assert_eq!(entry.other_boxes().len(), 1);
    assert_eq!(
        entry.trailing(),
        &[0, 0, 0, 64, b'f', b'r', b'e', b'e', 0xAA]
    );
    assert_eq!(entry.try_to_bytes().expect("rgan serializes"), bytes);

    assert_eq!(
        audit(&Entry {
            label: "rgan assembled",
            bytes,
            fixed_len: SAMPLE_ENTRY_FIXED_LEN,
        }),
        SAMPLE_ENTRY_FIXED_LEN,
        "every rgan fixed byte is exercised"
    );
}

/// An assembled `stpp` entry whose child region ends in bytes no header
/// accounts for: three of them are too few to frame a box, and the fourth
/// declares a `btrt` longer than the entry holds.
#[test]
fn stpp_entry_keeps_an_unframeable_child_region() {
    let mut body = Vec::new();
    body.extend_from_slice(&[0u8; SAMPLE_ENTRY_FIXED_LEN]);
    body.extend_from_slice(b"http://www.w3.org/ns/ttml\0");
    body.extend_from_slice(&[0, 0]);
    body.extend_from_slice(&[0, 0, 0, 20, b'b', b't', b'r', b't', 0, 0, 0, 0]);
    body.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
    let total = u32::try_from(body.len() + BOX_HEADER_MIN_SIZE).expect("entry length");
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&total.to_be_bytes());
    bytes.extend_from_slice(b"stpp");
    bytes.extend_from_slice(&body);

    let SampleEntryVariant::Stpp(entry) = sample_entry_variant(&bytes).expect("stpp parses") else {
        panic!("expected the stpp entry kind");
    };
    assert_eq!(
        entry.trailing,
        [
            0, 0, 0, 20, b'b', b't', b'r', b't', 0, 0, 0, 0, 0xAA, 0xBB, 0xCC
        ]
    );
    assert_eq!(
        entry.try_to_bytes().expect("stpp serializes"),
        bytes,
        "the unframeable region is carried"
    );
}

#[test]
fn image_sequence_fixture_entries_are_byte_exact() {
    let mut checked = 0usize;
    let mut entries_seen = 0usize;
    for fixture in ["avif/sequence.avif", "heif/sequence.heic"] {
        let data = fixtures::read(fixture);
        for entry in entries(&data, fixture) {
            entries_seen += 1;
            checked += audit(&entry);
            let variant = sample_entry_variant(&entry.bytes)
                .unwrap_or_else(|err| panic!("{fixture} entry: parse failed: {err}"));
            assert_eq!(
                variant.try_to_bytes().expect("entry serializes"),
                entry.bytes,
                "{fixture} entry does not round-trip"
            );
        }
    }
    assert_eq!(entries_seen, 2, "one image-sequence entry per fixture");
    assert_eq!(
        checked,
        2 * VISUAL_FIXED_LEN,
        "every visual fixed byte of both sequence entries is exercised"
    );
}

/// A child of a visual sample entry written with the `size == 0` form ("extends
/// to the end of the enclosing container", ISO/IEC 14496-12:2026 §4.2) or the
/// `size == 1` + 64-bit `largesize` form keeps that form on a rewrite; a
/// compact-only carrier normalises both. The bytes are
/// `fixtures/mp4/h264-aac-prog.mp4`'s `avc1` entry (at file offset 457) with
/// its last child, `btrt` (entry offset 156, file offset 613), rewritten in
/// each form.
#[test]
fn visual_entry_child_header_forms_are_carried() {
    let data = fixtures::read("mp4/h264-aac-prog.mp4");
    let entry = sample_entries(&data)
        .into_iter()
        .find(|bytes| &bytes[4..8] == b"avc1")
        .expect("an avc1 entry");
    let child = last_child_offset(&entry, b"btrt");
    let child_size =
        u32::from_be_bytes(entry[child..child + 4].try_into().expect("four size bytes")) as usize;

    let mut to_end = entry.clone();
    to_end[child..child + 4].copy_from_slice(&0u32.to_be_bytes());
    let parsed = sample_entry_variant(&to_end).expect("parse a size-0 child");
    assert_eq!(
        parsed.try_to_bytes().expect("serialize a size-0 child"),
        to_end,
        "the size == 0 child form"
    );

    let mut wide = entry[..child].to_vec();
    wide.extend_from_slice(&1u32.to_be_bytes());
    wide.extend_from_slice(b"btrt");
    let wide_child = u64::try_from(child_size + BOX_HEADER_MIN_SIZE).expect("child length");
    wide.extend_from_slice(&wide_child.to_be_bytes());
    wide.extend_from_slice(&entry[child + BOX_HEADER_MIN_SIZE..child + child_size]);
    let entry_len = u32::try_from(wide.len()).expect("entry length");
    wide[..4].copy_from_slice(&entry_len.to_be_bytes());
    let parsed = sample_entry_variant(&wide).expect("parse a largesize child");
    assert_eq!(
        parsed.try_to_bytes().expect("serialize a largesize child"),
        wide,
        "the size == 1 + largesize child form"
    );
}

/// Byte offset of the last child with `fourcc` in a visual sample entry.
fn last_child_offset(entry: &[u8], fourcc: &[u8; 4]) -> usize {
    let mut at = BOX_HEADER_MIN_SIZE + VISUAL_FIXED_LEN;
    let mut found = None;
    while at + BOX_HEADER_MIN_SIZE <= entry.len() {
        let size =
            u32::from_be_bytes(entry[at..at + 4].try_into().expect("four size bytes")) as usize;
        if size < BOX_HEADER_MIN_SIZE || at + size > entry.len() {
            break;
        }
        if &entry[at + 4..at + BOX_HEADER_MIN_SIZE] == fourcc {
            found = Some(at);
        }
        at += size;
    }
    found.expect("the child is present")
}

#[test]
fn hint_entries_from_the_committed_hint_fixtures_are_byte_exact() {
    let mut entries_seen = 0usize;
    let mut checked = 0usize;
    for fixture in [
        "mp4/boxes/hint-hmhd.mp4",
        "mp4/boxes/hint-offsets.mp4",
        "mp4/boxes/hint-mtu-copy.mp4",
        "mp4/boxes/hint-latm.mp4",
    ] {
        for entry in entries(&fixtures::read(fixture), fixture) {
            if !matches!(
                &entry.bytes[4..8],
                b"rtp "
                    | b"srtp"
                    | b"rrtp"
                    | b"rsrp"
                    | b"rtcp"
                    | b"stcp"
                    | b"prtp"
                    | b"rm2t"
                    | b"sm2t"
                    | b"pm2t"
                    | b"fdp "
            ) {
                continue;
            }
            entries_seen += 1;
            checked += audit(&entry);
            let variant = sample_entry_variant(&entry.bytes)
                .unwrap_or_else(|err| panic!("{fixture} hint entry: parse failed: {err}"));
            assert_eq!(
                variant.try_to_bytes().expect("entry serializes"),
                entry.bytes,
                "{fixture} hint entry does not round-trip"
            );
        }
    }
    assert_eq!(entries_seen, 7, "the committed hint fixtures' rtp entries");
    assert!(checked > 0, "at least one hint fixed byte was exercised");
}
