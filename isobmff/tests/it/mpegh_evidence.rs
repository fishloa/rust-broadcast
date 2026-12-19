//! MPEG-H 3D Audio in ISOBMFF — `mhaC` and the `mha1`/`mha2`/`mhm1`/`mhm2`
//! sample entries — checked against the one real file in the tree
//! (`fixtures/mp4/frag/mpegh-stereo.frag.mp4`) and GPAC 26.07, the only
//! installed tool that reads the record. Bento4's `mp4dump` stops at the
//! `mha1` entry (it does not descend into the audio sample entry).
//!
//! Evidence table: `private/specs-verified/de-facto/isobmff/mpegh-mhac.md`.

use std::process::Command;

use broadcast_core::{Parse, Serialize};
use isobmff::init_segment::{MhaSampleEntry, sample_entry_variant};
use isobmff::mpegh::{
    MHA1_FOURCC, MHAC_CONFIGURATION_VERSION, MHAC_FOURCC, MHAC_RECORD_FIXED_LEN,
    MHADecoderConfigurationRecord, MHM1_FOURCC,
};
use isobmff::SampleEntryVariant;

const FIXTURE: &str = "mp4/frag/mpegh-stereo.frag.mp4";
const TOOL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);

fn bytes_of<T: Serialize<Error = isobmff::error::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

fn child_boxes<'a>(data: &'a [u8]) -> Vec<&'a [u8]> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let size = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
            as usize;
        if size < 8 || pos + size > data.len() {
            break;
        }
        out.push(&data[pos..pos + size]);
        pos += size;
    }
    out
}

fn find<'a>(data: &'a [u8], code: &[u8; 4]) -> Option<&'a [u8]> {
    for b in child_boxes(data) {
        if &b[4..8] == code {
            return Some(b);
        }
        let found = match &b[4..8] {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => find(&b[8..], code),
            b"stsd" => find(&b[16..], code),
            b"mha1" | b"mha2" | b"mhm1" | b"mhm2" => find(&b[36..], code),
            _ => None,
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

fn mha_entry(data: &[u8]) -> MhaSampleEntry {
    let raw = find(data, b"mha1").expect("mha1 entry");
    let SampleEntryVariant::Mha(entry) = sample_entry_variant(raw).expect("mha entry") else {
        panic!("expected Mha");
    };
    let parsed = MhaSampleEntry::parse(raw).expect("parse");
    assert_eq!(parsed.serialized_len(), raw.len());
    assert_eq!(
        {
            let mut out = vec![0u8; parsed.serialized_len()];
            let n = parsed.serialize_into(&mut out).expect("serialize");
            out.truncate(n);
            out
        },
        raw,
        "the mha1 entry rewrites byte for byte"
    );
    *entry
}

fn mhac_of(data: &[u8]) -> MHADecoderConfigurationRecord {
    let raw = find(data, &MHAC_FOURCC).expect("mhaC box");
    let record = MHADecoderConfigurationRecord::parse(&raw[8..]).expect("mhaC record");
    let body = &raw[8..];
    assert_eq!(record.serialized_len(), body.len());
    let mut out = vec![0u8; record.serialized_len()];
    let n = record.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    assert_eq!(out, body, "the mhaC record rewrites byte for byte");
    record
}

#[test]
fn the_real_file_mha1_entry_and_mha_c_record_rewrite_byte_for_byte() {
    let data = test_fixtures::read(FIXTURE);
    let entry = mha_entry(&data);
    assert_eq!(entry.codec_type, MHA1_FOURCC);
    assert_eq!(entry.channelcount, 0);
    assert_eq!(entry.samplesize, 16);
    assert_eq!(entry.samplerate, 0xbb80_0000);
    assert_eq!(entry.config_boxes.len(), 2, "mhaC then btrt");
    assert_eq!(entry.config_boxes[0].box_type, MHAC_FOURCC);
    assert_eq!(entry.config_boxes[1].box_type, *b"btrt");

    let record = mhac_of(&data);
    assert_eq!(record.configuration_version, MHAC_CONFIGURATION_VERSION);
    assert_eq!(record.mpegh3da_profile_level_indication, 0x0B);
    assert_eq!(record.reference_channel_layout, 2);
    assert_eq!(record.mpegh3da_config.len(), 51);
    assert_eq!(
        record.mpegh3da_config.first().copied(),
        Some(0x0B),
        "first byte of the config blob"
    );
    assert_eq!(MHAC_RECORD_FIXED_LEN, 5);
    assert_eq!(record.rfc6381(), "mhm1.0x0B");
    let _ = (MHA1_FOURCC, MHM1_FOURCC);
}

#[test]
fn mha_c_round_trips_a_changed_record() {
    let data = test_fixtures::read(FIXTURE);
    let original = mhac_of(&data);
    let mut changed = original.clone();
    changed.mpegh3da_profile_level_indication = 0x0C;
    changed.reference_channel_layout = 1;
    let bytes = bytes_of(&changed);
    let back = MHADecoderConfigurationRecord::parse(&bytes).expect("parse");
    assert_eq!(back, changed);
    assert_ne!(bytes, bytes_of(&original));
}

fn gpac_dump(file: &std::path::Path) -> String {
    let xml = file.with_extension("xml");
    let mut cmd = Command::new(test_fixtures::process::tool("MP4Box"));
    cmd.arg("-diso").arg("-out").arg(&xml).arg(file);
    let out = test_fixtures::process::output_bounded(&mut cmd, TOOL_DEADLINE).expect("MP4Box");
    assert!(
        out.status.success(),
        "MP4Box -diso: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = std::fs::read_to_string(&xml).expect("diso output");
    let _ = std::fs::remove_file(&xml);
    text
}

fn attr(line: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=\"");
    let from = line.find(&needle)? + needle.len();
    let len = line[from..].find('"')?;
    Some(line[from..from + len].to_owned())
}

#[test]
fn mp4box_dumps_the_mha_c_fields_and_the_mha1_entry_as_we_parse_them() {
    if !test_fixtures::process::require_tool("MP4Box", "-version", "REQUIRE_MP4BOX") {
        return;
    }
    let data = test_fixtures::read(FIXTURE);
    let scratch = test_fixtures::scratch::scratch_dir("isobmff-mpegh");
    let file = scratch.path().join("mpegh.frag.mp4");
    std::fs::write(&file, &data).expect("write");
    let xml = gpac_dump(&file);
    let record = mhac_of(&data);
    let entry = mha_entry(&data);

    let line = xml
        .lines()
        .find(|l| l.contains("<MHAConfigurationBox "))
        .unwrap_or_else(|| panic!("no mhaC in dump: {xml}"));
    assert_eq!(attr(line, "Type").as_deref(), Some("mhaC"));
    assert_eq!(
        attr(line, "configurationVersion").unwrap(),
        record.configuration_version.to_string()
    );
    assert_eq!(
        attr(line, "mpegh3daProfileLevelIndication").unwrap(),
        format!("0x{:02X}", record.mpegh3da_profile_level_indication)
    );
    assert_eq!(
        attr(line, "referenceChannelLayout").unwrap(),
        record.reference_channel_layout.to_string()
    );
    let dump = attr(line, "data").expect("data attr");
    let hex: String = record
        .mpegh3da_config
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect();
    assert!(dump.ends_with(&hex), "GPAC config blob equals ours: {dump}");

    let entry_line = xml
        .lines()
        .find(|l| l.contains("<MHASampleEntry "))
        .unwrap_or_else(|| panic!("no mha1 in dump: {xml}"));
    assert_eq!(attr(entry_line, "Type").as_deref(), Some("mha1"));
    assert_eq!(
        attr(entry_line, "DataReferenceIndex").unwrap(),
        entry.data_reference_index.to_string()
    );
    assert_eq!(
        attr(entry_line, "SampleRate").unwrap(),
        (entry.samplerate >> 16).to_string()
    );
    assert_eq!(
        attr(entry_line, "Channels").unwrap(),
        entry.channelcount.to_string()
    );
    assert_eq!(
        attr(entry_line, "BitsPerSample").unwrap(),
        entry.samplesize.to_string()
    );
}

#[test]
fn mp4box_reads_back_each_mha_c_field_we_change() {
    if !test_fixtures::process::require_tool("MP4Box", "-version", "REQUIRE_MP4BOX") {
        return;
    }
    let data = test_fixtures::read(FIXTURE);
    let raw = find(&data, &MHAC_FOURCC).expect("mhaC box").to_vec();
    let record = mhac_of(&data);
    let scratch = test_fixtures::scratch::scratch_dir("isobmff-mpegh-reverse");
    for (label, profile, layout) in [
        ("profile-level", Some(0x0Cu8), None),
        ("channel-layout", None, Some(1u8)),
    ] {
        let mut changed = record.clone();
        if let Some(p) = profile {
            changed.mpegh3da_profile_level_indication = p;
        }
        if let Some(l) = layout {
            changed.reference_channel_layout = l;
        }
        let mut new_raw = raw[..8].to_vec();
        new_raw.extend_from_slice(&bytes_of(&changed));
        assert_eq!(new_raw.len(), raw.len());
        let mut whole = data.clone();
        let at = whole
            .windows(raw.len())
            .position(|w| w == raw.as_slice())
            .expect("box bytes");
        whole[at..at + raw.len()].copy_from_slice(&new_raw);
        let file = scratch.path().join(format!("{label}.mp4"));
        std::fs::write(&file, &whole).expect("write");
        let xml = gpac_dump(&file);
        let line = xml
            .lines()
            .find(|l| l.contains("<MHAConfigurationBox "))
            .expect("mhaC line");
        if label == "profile-level" {
            assert_eq!(
                attr(line, "mpegh3daProfileLevelIndication").as_deref(),
                Some("0x0C"),
                "{xml}"
            );
        } else {
            assert_eq!(attr(line, "referenceChannelLayout").as_deref(), Some("1"));
        }
    }
}
