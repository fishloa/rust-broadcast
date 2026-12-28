//! The H.264 SPS and PPS models (ITU-T H.264 §7.3.2.1.1, §7.3.2.2) against
//! every parameter set of the fixture corpus: parse then write is
//! byte-identical.

use broadcast_bitstream::avc_params::{AvcPictureParameterSet, AvcSequenceParameterSet};
use broadcast_core::Parse;
use std::path::{Path, PathBuf};

/// Box body of the first `four_cc` box in `data` (linear scan, 32-bit sizes).
fn find_box_body<'a>(data: &'a [u8], four_cc: &[u8; 4]) -> Option<&'a [u8]> {
    let pos = data.windows(4).position(|w| w == four_cc)?;
    let start = pos.checked_sub(4)?;
    let size = u32::from_be_bytes(data[start..start + 4].try_into().ok()?) as usize;
    if size < 8 || start + size > data.len() {
        return None;
    }
    Some(&data[start + 8..start + size])
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, out);
        } else if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("mp4" | "m4s" | "m4v" | "mov")
        ) {
            out.push(path);
        }
    }
}

fn mp4_files() -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(&test_fixtures::root(), &mut out);
    if let Some(private) = test_fixtures::private_root() {
        walk(&private, &mut out);
    }
    out.sort();
    out
}

#[test]
fn every_h264_sps_and_pps_in_the_corpus_writes_back_byte_identical() {
    let mut sps_count = 0usize;
    let mut pps_count = 0usize;
    let mut files = 0usize;
    for path in mp4_files() {
        let Ok(data) = std::fs::read(&path) else {
            continue;
        };
        let Some(body) = find_box_body(&data, b"avcC") else {
            continue;
        };
        let Ok(record) = isobmff::AVCDecoderConfigurationRecord::parse(body) else {
            continue;
        };
        files += 1;
        for sps in &record.sps {
            let nal = sps.get();
            let model = AvcSequenceParameterSet::parse(nal)
                .unwrap_or_else(|e| panic!("{}: SPS: {e}", path.display()));
            let written = model.to_nal();
            assert_eq!(written, nal, "{}: SPS write", path.display());
            sps_count += 1;
        }
        for pps in &record.pps {
            let nal = pps.get();
            let chroma = record.chroma_format.unwrap_or(1);
            let model = AvcPictureParameterSet::parse(nal, chroma)
                .unwrap_or_else(|e| panic!("{}: PPS: {e}", path.display()));
            let written = model
                .to_nal(chroma)
                .unwrap_or_else(|e| panic!("{}: PPS write: {e}", path.display()));
            assert_eq!(written, nal, "{}: PPS write", path.display());
            pps_count += 1;
        }
    }
    assert!(files > 10, "{files} avcC files");
    assert!(sps_count > 50, "{sps_count} SPS");
    assert!(pps_count > 50, "{pps_count} PPS");
    eprintln!("{files} files, {sps_count} SPS, {pps_count} PPS round-tripped");
}
