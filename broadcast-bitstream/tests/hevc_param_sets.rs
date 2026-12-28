//! The H.265 VPS, SPS and PPS models (ITU-T H.265 §7.3.2.1 to §7.3.2.3,
//! §7.3.7, §7.3.4, Annex E.2.1) against every parameter set of the fixture
//! corpus: parse then write is byte-identical.

use broadcast_bitstream::hevc_params::{
    HevcPictureParameterSet, HevcSequenceParameterSet, HevcVideoParameterSet,
};
use broadcast_core::Parse;
use std::path::{Path, PathBuf};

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
fn every_h265_vps_sps_and_pps_in_the_corpus_writes_back_byte_identical() {
    let mut vps_count = 0usize;
    let mut sps_count = 0usize;
    let mut pps_count = 0usize;
    let mut files = 0usize;
    for path in mp4_files() {
        let Ok(data) = std::fs::read(&path) else {
            continue;
        };
        let Some(body) = find_box_body(&data, b"hvcC") else {
            continue;
        };
        let Ok(record) = isobmff::HEVCDecoderConfigurationRecord::parse(body) else {
            continue;
        };
        files += 1;
        for array in &record.arrays {
            for nal in &array.nalus {
                let nal = nal.get();
                let written = match array.nal_unit_type {
                    32 => {
                        let model = HevcVideoParameterSet::parse(nal)
                            .unwrap_or_else(|e| panic!("{}: VPS: {e}", path.display()));
                        vps_count += 1;
                        model.to_nal(0, 1).expect("VPS write")
                    }
                    33 => {
                        let model = HevcSequenceParameterSet::parse(nal)
                            .unwrap_or_else(|e| panic!("{}: SPS: {e}", path.display()));
                        sps_count += 1;
                        model.to_nal(0, 1).expect("SPS write")
                    }
                    34 => {
                        let model = HevcPictureParameterSet::parse(nal)
                            .unwrap_or_else(|e| panic!("{}: PPS: {e}", path.display()));
                        pps_count += 1;
                        model.to_nal(0, 1).expect("PPS write")
                    }
                    _ => continue,
                };
                assert_eq!(
                    written,
                    nal,
                    "{}: type {}",
                    path.display(),
                    array.nal_unit_type
                );
            }
        }
    }
    assert!(files > 10, "{files} hvcC files");
    assert!(sps_count > 50, "{sps_count} SPS");
    assert!(pps_count > 50, "{pps_count} PPS");
    eprintln!("{files} files, {vps_count} VPS, {sps_count} SPS, {pps_count} PPS round-tripped");
}
