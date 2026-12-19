//! Subtitle carriage in ISOBMFF — `stpp`, `wvtt`, `vttC`, `vttc`, `vtte`,
//! `payl`, `sttg`, `iden`, `vtta` — checked against the MPEG conformance
//! suite's own box descriptions and the files GPAC 26.07 writes.
//!
//! Evidence table: `private/specs-verified/de-facto/isobmff/stpp-wvtt.md`.
//! Without any tool the tests parse the conformance suite's `16_vtt.mp4` and
//! `19_ttml.mp4` and the GPAC-written files under `fixtures/subtitles/`, and
//! rewrite every entry and cue box byte for byte. With GPAC the tests compare
//! our fields with `MP4Box -diso` and hand single-field changes back to it.

use std::path::Path;
use std::process::Command;

use broadcast_core::Serialize;
use isobmff::WvttSampleBox;
use isobmff::init_segment::SampleEntryVariant;
use isobmff::subtitle_entries::{
    CuePayloadBox, VttCueBox, VttEmptyCueBox, WebVttConfigurationBox, WvttSampleEntry,
    XmlSubtitleSampleEntry, parse_wvtt_sample,
};

fn bytes_of<T: Serialize<Error = isobmff::error::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

fn child_boxes(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let size =
            u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        if size < 8 || pos + size > data.len() {
            break;
        }
        out.push(&data[pos..pos + size]);
        pos += size;
    }
    out
}

fn walk<'a>(data: &'a [u8], code: &[u8; 4], out: &mut Vec<&'a [u8]>) {
    for b in child_boxes(data) {
        if &b[4..8] == code {
            out.push(b);
        }
        match &b[4..8] {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => walk(&b[8..], code, out),
            b"stsd" => walk(&b[16..], code, out),
            _ => {}
        }
    }
}

fn find<'a>(data: &'a [u8], code: &[u8; 4]) -> Option<&'a [u8]> {
    let mut out = Vec::new();
    walk(data, code, &mut out);
    out.first().copied()
}

fn conformance_file(rel: &str) -> Option<Vec<u8>> {
    let root = test_fixtures::conformance("isobmff subtitle evidence")?;
    Some(std::fs::read(root.join(rel)).expect("conformance file"))
}

#[test]
fn the_conformance_stpp_entry_agrees_with_its_own_box_description() {
    let Some(data) = conformance_file("data/file_features/published/isobmff/19_ttml.mp4") else {
        return;
    };
    let raw = find(&data, b"stpp").expect("stpp entry");
    let entry = XmlSubtitleSampleEntry::bare_parse(raw).expect("stpp");
    assert_eq!(bytes_of(&entry), raw);
    assert_eq!(entry.namespace, "http://www.w3.org/ns/ttml");
    assert_eq!(entry.schema_location, "");
    assert_eq!(entry.auxiliary_mime_types, "");
    assert!(entry.extra_boxes.is_empty());
    assert_eq!(entry.codec_type, *b"stpp");
}

#[test]
fn the_conformance_wvtt_entry_agrees_with_its_own_box_descriptions() {
    let Some(data) = conformance_file("data/file_features/published/isobmff/16_vtt.mp4") else {
        return;
    };
    let raw = find(&data, b"wvtt").expect("wvtt entry");
    let entry = WvttSampleEntry::bare_parse(raw).expect("wvtt");
    assert_eq!(bytes_of(&entry), raw);
    assert_eq!(
        entry.config.config,
        "WEBVTT\nSome dummy header information\n"
    );
    assert!(entry.extra_boxes.is_empty());

    let count = sample_count(&data);
    assert_eq!(count, 5, "five WebVTT samples");
    let mut kinds = Vec::new();
    for i in 0..count {
        let raw = sample(&data, i);
        let parsed = parse_wvtt_sample(raw).expect("wvtt sample");
        let mut out = Vec::new();
        for b in &parsed {
            kinds.push(match b {
                WvttSampleBox::Cue(_) => "vttc",
                WvttSampleBox::Empty(_) => "vtte",
                WvttSampleBox::AdditionalText(_) => "vtta",
                _ => "other",
            });
            out.extend_from_slice(&bytes_of(b));
        }
        assert_eq!(out, raw, "sample {i}");
    }
    assert_eq!(kinds, ["vtta", "vttc", "vtte", "vttc", "vtta"]);

    let first = sample(&data, 1);
    let WvttSampleBox::Cue(cue) = &parse_wvtt_sample(first).expect("cue")[0] else {
        panic!("vttc");
    };
    assert_eq!(cue.cue_id.as_ref().expect("iden").cue_id, "1\n");
    assert_eq!(
        cue.settings.as_ref().expect("sttg").settings,
        "align:start line:10"
    );
    assert_eq!(
        cue.payload.cue_text,
        "<v Roger Bingham>We are in New York City.\nWe are looking straight down 5th Avenue.\n"
    );

    let third = sample(&data, 2);
    assert!(matches!(
        parse_wvtt_sample(third).expect("gap")[0],
        WvttSampleBox::Empty(_)
    ));
    let fifth = sample(&data, 4);
    let WvttSampleBox::AdditionalText(note) = &parse_wvtt_sample(fifth).expect("note")[0] else {
        panic!("vtta");
    };
    assert_eq!(note.text, "NOTE some comment between cues\n");
}

#[test]
fn the_gpac_stpp_and_wvtt_entries_rewrite_byte_for_byte() {
    for path in [
        "subtitles/mp4box/stpp_progressive.mp4",
        "subtitles/gpac/stpp_progressive.mp4",
        "subtitles/mp4box/stpp_fragmented.mp4",
    ] {
        let data = test_fixtures::read(path);
        let raw = find(&data, b"stpp").expect("stpp entry");
        let entry = XmlSubtitleSampleEntry::bare_parse(raw).expect("stpp");
        assert_eq!(bytes_of(&entry), raw, "{path}");
        assert_eq!(entry.namespace, "http://www.w3.org/ns/ttml");
        assert_eq!(entry.extra_boxes.len(), 1, "btrt follows the three strings");
        assert_eq!(entry.extra_boxes[0].box_type, *b"btrt");
    }
    for path in [
        "subtitles/mp4box/wvtt_progressive.mp4",
        "subtitles/gpac/wvtt_progressive.mp4",
        "subtitles/mp4box/wvtt_fragmented.mp4",
        "subtitles/gpac/wvtt_fragmented.mp4",
    ] {
        let data = test_fixtures::read(path);
        let raw = find(&data, b"wvtt").expect("wvtt entry");
        let entry = WvttSampleEntry::bare_parse(raw).expect("wvtt");
        assert_eq!(bytes_of(&entry), raw, "{path}");
        assert!(entry.config.config.starts_with("WEBVTT"));
        assert!(matches!(
            isobmff::init_segment::sample_entry_variant(raw),
            Ok(SampleEntryVariant::Wvtt(_))
        ));
    }
}

fn sample(data: &[u8], index: usize) -> &[u8] {
    let stsz = find(data, b"stsz").expect("stsz");
    let fixed = u32::from_be_bytes([stsz[12], stsz[13], stsz[14], stsz[15]]) as usize;
    let size_at = |i: usize| -> usize {
        if fixed != 0 {
            fixed
        } else {
            let at = 20 + i * 4;
            u32::from_be_bytes([stsz[at], stsz[at + 1], stsz[at + 2], stsz[at + 3]]) as usize
        }
    };
    let mdat = find(data, b"mdat").expect("mdat");
    let mdat_start = data.as_ptr() as usize;
    let mdat_pos = (mdat.as_ptr() as usize - mdat_start) + 8;
    let mut pos = mdat_pos;
    for i in 0..=index {
        let size = size_at(i);
        if i == index {
            return &data[pos..pos + size];
        }
        pos += size;
    }
    unreachable!()
}

fn sample_count(data: &[u8]) -> usize {
    let stsz = find(data, b"stsz").expect("stsz");
    u32::from_be_bytes([stsz[16], stsz[17], stsz[18], stsz[19]]) as usize
}

#[test]
fn the_wvtt_cue_samples_parse_and_rewrite() {
    for path in [
        "subtitles/mp4box/wvtt_progressive.mp4",
        "subtitles/gpac/wvtt_progressive.mp4",
    ] {
        let data = test_fixtures::read(path);
        let count = sample_count(&data);
        let mut cues = 0usize;
        let mut gaps = 0usize;
        let mut notes = 0usize;
        for i in 0..count {
            let raw = sample(&data, i);
            let parsed = parse_wvtt_sample(raw).expect("wvtt sample");
            let mut out = Vec::new();
            for b in &parsed {
                match b {
                    WvttSampleBox::Cue(_) => cues += 1,
                    WvttSampleBox::Empty(_) => gaps += 1,
                    WvttSampleBox::AdditionalText(_) => notes += 1,
                    _ => {}
                }
                out.extend_from_slice(&bytes_of(b));
            }
            assert_eq!(out, raw, "{path} sample {i}");
        }
        assert!(cues >= 4 && gaps >= 2 && notes >= 1, "{path}");
    }
}

#[test]
fn gpac_writes_iden_then_sttg_then_payl_inside_vttc() {
    let data = test_fixtures::read("subtitles/mp4box/wvtt_progressive.mp4");
    let mut saw = false;
    for i in 0..sample_count(&data) {
        for boxed in child_boxes(sample(&data, i)) {
            if &boxed[4..8] != b"vttc" {
                continue;
            }
            let order: Vec<&[u8]> = child_boxes(&boxed[8..]).iter().map(|c| &c[4..8]).collect();
            if order == [b"iden".as_slice(), b"sttg", b"payl"] {
                saw = true;
            }
            assert!(order.contains(&b"payl".as_slice()));
            let cue = VttCueBox::bare_parse(boxed).expect("vttc");
            assert_eq!(bytes_of(&cue), boxed);
        }
    }
    assert!(saw, "a cue with identifier, settings and payload");
    let built = VttCueBox::new("text");
    assert_eq!(built.payload, CuePayloadBox::new("text"));
    let empty = VttEmptyCueBox;
    assert_eq!(bytes_of(&empty), [0, 0, 0, 8, b'v', b't', b't', b'e']);
    assert_eq!(
        bytes_of(&WebVttConfigurationBox::new("WEBVTT")),
        b"\0\0\0\x0evttCWEBVTT"
    );
}

// --- tool legs -------------------------------------------------------------

fn gpac_diso(file: &Path) -> String {
    let xml = file.with_extension("xml");
    let mut cmd = Command::new(test_fixtures::process::tool("MP4Box"));
    cmd.arg("-diso").arg("-out").arg(&xml).arg(file);
    let out = test_fixtures::process::output_bounded(&mut cmd, std::time::Duration::from_secs(60))
        .expect("MP4Box");
    if !out.status.success() {
        panic!(
            "MP4Box -diso failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let text = std::fs::read_to_string(&xml).expect("diso output");
    let _ = std::fs::remove_file(&xml);
    text
}

fn gpac_available() -> bool {
    test_fixtures::process::require_tool("MP4Box", "-version", "REQUIRE_MP4BOX")
}

#[test]
fn mp4box_reads_the_conformance_stpp_and_wvtt_entries_as_we_do() {
    if !gpac_available() {
        return;
    }
    let scratch = test_fixtures::scratch::scratch_dir("isobmff-subtitle-conformance");
    let Some(stpp) = conformance_file("data/file_features/published/isobmff/19_ttml.mp4") else {
        return;
    };
    let Some(vtt) = conformance_file("data/file_features/published/isobmff/16_vtt.mp4") else {
        return;
    };
    let stpp_file = scratch.path().join("19.mp4");
    std::fs::write(&stpp_file, &stpp).expect("write");
    let xml = gpac_diso(&stpp_file);
    assert!(xml.contains("Type=\"stpp\""), "{xml}");
    assert!(
        xml.contains("namespace=\"http://www.w3.org/ns/ttml\""),
        "{xml}"
    );
    let vtt_file = scratch.path().join("16.mp4");
    std::fs::write(&vtt_file, &vtt).expect("write");
    let xml = gpac_diso(&vtt_file);
    assert!(xml.contains("Type=\"wvtt\""), "{xml}");
    assert!(xml.contains("Type=\"vttC\""), "{xml}");
    assert!(xml.contains("WEBVTT"), "{xml}");
}

#[test]
fn mp4box_prints_the_stpp_and_wvtt_fields_we_parse() {
    if !gpac_available() {
        return;
    }
    let scratch = test_fixtures::scratch::scratch_dir("isobmff-subtitle-fields");
    let stpp = scratch.path().join("stpp.mp4");
    std::fs::copy(
        test_fixtures::path("subtitles/mp4box/stpp_progressive.mp4"),
        &stpp,
    )
    .expect("copy");
    let xml = gpac_diso(&stpp);
    assert!(xml.contains("<XMLSubtitleSampleEntryBox "), "{xml}");
    assert!(
        xml.contains("namespace=\"http://www.w3.org/ns/ttml\""),
        "{xml}"
    );
    let wvtt = scratch.path().join("wvtt.mp4");
    std::fs::copy(
        test_fixtures::path("subtitles/mp4box/wvtt_progressive.mp4"),
        &wvtt,
    )
    .expect("copy");
    let xml = gpac_diso(&wvtt);
    assert!(xml.contains("<WebVTTSampleEntryBox "), "{xml}");
    assert!(xml.contains("<WebVTTConfigurationBox "), "{xml}");
    assert!(
        xml.contains("WEBVTT - rust-broadcast original test captions"),
        "{xml}"
    );
}

fn replace_entry(whole: &mut Vec<u8>, old: &[u8], new: &[u8]) {
    let pos = whole
        .windows(old.len())
        .position(|w| w == old)
        .expect("entry bytes");
    let delta = new.len() as isize - old.len() as isize;
    whole.splice(pos..pos + old.len(), new.iter().copied());
    for name in [b"stsd", b"stbl", b"minf", b"mdia", b"trak", b"moov"] {
        let mut search = 0usize;
        let mut best: Option<(usize, usize)> = None;
        while let Some(found) = whole[search..].windows(4).position(|w| w == name) {
            let at = search + found;
            if at >= 4 {
                let q = at - 4;
                let size = u32::from_be_bytes([whole[q], whole[q + 1], whole[q + 2], whole[q + 3]])
                    as usize;
                if size >= 8
                    && q <= pos
                    && q + size >= pos + old.len()
                    && best.is_none_or(|(bq, _)| q > bq)
                {
                    best = Some((q, size));
                }
            }
            search = at + 1;
        }
        if let Some((q, size)) = best {
            let updated = (size as isize + delta) as u32;
            whole[q..q + 4].copy_from_slice(&updated.to_be_bytes());
        }
    }
}

#[test]
fn mp4box_reads_back_the_stpp_and_wvtt_fields_we_change() {
    if !gpac_available() {
        return;
    }
    let scratch = test_fixtures::scratch::scratch_dir("isobmff-subtitle-reverse");
    let data = test_fixtures::read("subtitles/mp4box/stpp_progressive.mp4");
    let raw = find(&data, b"stpp").expect("stpp").to_vec();
    let entry = XmlSubtitleSampleEntry::bare_parse(&raw).expect("stpp");
    let mut whole = data.clone();
    let mut changed = entry.clone();
    changed.auxiliary_mime_types = "image/png".to_string();
    replace_entry(&mut whole, &raw, &bytes_of(&changed));
    let file = scratch.path().join("stpp.mp4");
    std::fs::write(&file, &whole).expect("write");
    let xml = gpac_diso(&file);
    assert!(xml.contains("auxiliary_mime_types=\"image/png\""), "{xml}");

    let data = test_fixtures::read("subtitles/mp4box/wvtt_progressive.mp4");
    let raw = find(&data, b"wvtt").expect("wvtt").to_vec();
    let entry = WvttSampleEntry::bare_parse(&raw).expect("wvtt");
    let mut whole = data.clone();
    let mut changed = entry.clone();
    changed.config.config = "WEBVTT-X".to_string();
    replace_entry(&mut whole, &raw, &bytes_of(&changed));
    let file = scratch.path().join("wvtt.mp4");
    std::fs::write(&file, &whole).expect("write");
    let xml = gpac_diso(&file);
    assert!(xml.contains("WEBVTT-X"), "{xml}");
}
