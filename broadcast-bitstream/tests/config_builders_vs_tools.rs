//! The three configuration-record builders against the files real muxers write:
//! the record each builds from a file's own parameter sets is put back into that
//! file (box sizes along the path adjusted; the files keep `moov` after `mdat`) and
//! read by GPAC `MP4Box -diso` and `ffprobe`, beside what they say of the original.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use broadcast_bitstream::codec_config_ext::{
    avc_config_from_sps_pps, hevc_config_from_sps_pps_vps, vvc_config_from_parameter_sets,
};
use broadcast_core::Serialize;
use isobmff::avc_config::AVCConfigurationBox;
use isobmff::hevc_config::HEVCConfigurationBox;
use isobmff::nalu_types::{HEVC_PPS_NUT, HEVC_SPS_NUT, HEVC_VPS_NUT};
use isobmff::vvc_config::{VvcConfigurationBox, VvcDecoderConfigurationRecord, VvcNalUnitType};

const DIR: &str = "mp4/nal-video";
const DEADLINE: Duration = Duration::from_secs(60);
const HEADER_LEN: usize = 8;
const STSD_PREFIX_LEN: usize = 16;
const VISUAL_ENTRY_FIXED_LEN: usize = 78;

fn bytes_of<T: Serialize<Error = isobmff::error::Error>>(value: &T) -> Vec<u8> {
    let mut out = vec![0u8; value.serialized_len()];
    let n = value.serialize_into(&mut out).expect("serialize");
    out.truncate(n);
    out
}

fn size_at(data: &[u8], at: usize) -> usize {
    usize::try_from(u32::from_be_bytes(
        data[at..at + 4].try_into().expect("4 bytes"),
    ))
    .expect("size")
}

fn locate(
    data: &[u8],
    from: usize,
    to: usize,
    code: &[u8; 4],
    in_stsd: bool,
    chain: &mut Vec<usize>,
) -> Option<(usize, usize)> {
    let mut at = from;
    while at + HEADER_LEN <= to {
        let size = size_at(data, at);
        if size < HEADER_LEN || at + size > to {
            return None;
        }
        let ty = &data[at + 4..at + HEADER_LEN];
        if ty == code {
            return Some((at, size));
        }
        let children = if in_stsd {
            Some((at + HEADER_LEN + VISUAL_ENTRY_FIXED_LEN, false))
        } else {
            match ty {
                b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => Some((at + HEADER_LEN, false)),
                b"stsd" => Some((at + STSD_PREFIX_LEN, true)),
                _ => None,
            }
        };
        if let Some((start, entries)) = children {
            chain.push(at);
            if let Some(found) = locate(data, start, at + size, code, entries, chain) {
                return Some(found);
            }
            chain.pop();
        }
        at += size;
    }
    None
}

fn replace_config(data: &[u8], code: &[u8; 4], new: &[u8]) -> Vec<u8> {
    let mut chain = Vec::new();
    let (start, size) = locate(data, 0, data.len(), code, false, &mut chain).expect("config box");
    let mdat = data.windows(4).position(|w| w == b"mdat").expect("mdat");
    assert!(
        mdat < start,
        "moov must follow mdat so no chunk offset moves"
    );
    let mut out = data[..start].to_vec();
    out.extend_from_slice(new);
    out.extend_from_slice(&data[start + size..]);
    for ancestor in chain {
        let grown = size_at(&out, ancestor) + new.len() - size;
        out[ancestor..ancestor + 4]
            .copy_from_slice(&u32::try_from(grown).expect("size").to_be_bytes());
    }
    out
}

fn scratch_dir() -> PathBuf {
    let mut dir = std::env::current_exe().expect("test binary");
    dir.pop();
    dir.push("bitstream-builders-vs-tools");
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn gpac_xml(file: &Path) -> String {
    let mut c = Command::new(test_fixtures::process::tool("MP4Box"));
    c.arg("-diso").arg(file);
    let out = test_fixtures::process::output_bounded(&mut c, DEADLINE).expect("MP4Box");
    assert!(out.status.success(), "MP4Box failed");
    let xml = file.with_file_name(format!(
        "{}_info.xml",
        file.file_stem().expect("stem").to_string_lossy()
    ));
    let text = std::fs::read_to_string(&xml).expect("dump");
    let _ = std::fs::remove_file(xml);
    text
}

fn ffprobe(file: &Path) -> String {
    let mut c = Command::new(test_fixtures::process::tool("ffprobe"));
    c.args([
        "-v",
        "error",
        "-show_entries",
        "stream=codec_name,profile,level,width,height,pix_fmt",
        "-of",
        "csv=p=0",
    ])
    .arg(file);
    let out = test_fixtures::process::output_bounded(&mut c, DEADLINE).expect("ffprobe");
    assert!(
        out.status.success(),
        "ffprobe: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn record_line<'a>(xml: &'a str, name: &str) -> &'a str {
    let start = xml.find(&format!("<{name} ")).expect("record in dump");
    &xml[start..start + xml[start..].find('>').expect("end")]
}

fn compare(label: &str, original: &Path, rebuilt: &Path, record: &str, keys: &[&str]) {
    let (a, b) = (gpac_xml(original), gpac_xml(rebuilt));
    let (a, b) = (
        record_line(&a, record).to_owned(),
        record_line(&b, record).to_owned(),
    );
    let attr = |line: &str, key: &str| {
        let needle = format!(" {key}=\"");
        let from = line.find(&needle).map(|i| i + needle.len());
        from.map(|f| line[f..f + line[f..].find('"').expect("quote")].to_owned())
    };
    for key in keys {
        assert_eq!(
            attr(&b, key),
            attr(&a, key),
            "{label}: GPAC reads {key} of the rebuilt record differently"
        );
    }
    assert_eq!(ffprobe(rebuilt), ffprobe(original), "{label}: ffprobe");
}

fn file_and_original(name: &str) -> (Vec<u8>, PathBuf) {
    let dir = scratch_dir();
    let original = dir.join(name);
    let data = test_fixtures::read(&format!("{DIR}/{name}"));
    std::fs::write(&original, &data).expect("copy");
    (data, original)
}

fn find_box<'a>(data: &'a [u8], code: &[u8; 4]) -> &'a [u8] {
    let mut chain = Vec::new();
    let (at, size) = locate(data, 0, data.len(), code, false, &mut chain).expect("box");
    &data[at..at + size]
}

fn tools_present() -> bool {
    test_fixtures::process::require_tool("MP4Box", "-version", "REQUIRE_MP4BOX")
        && test_fixtures::process::require_tool("ffprobe", "-version", "REQUIRE_FFPROBE")
}

#[test]
fn the_avcc_builder_matches_what_gpac_and_ffprobe_read_of_a_muxer_s_record() {
    if !tools_present() {
        return;
    }
    let name = "ffmpeg-avc-high10.mp4";
    let (data, original) = file_and_original(name);
    let source =
        AVCConfigurationBox::parse_body(&find_box(&data, b"avcC")[HEADER_LEN..]).expect("avcC");
    let built = avc_config_from_sps_pps(source.config.sps.clone(), source.config.pps.clone())
        .expect("build");
    let rebuilt = original.with_file_name("avc-rebuilt.mp4");
    std::fs::write(&rebuilt, replace_config(&data, b"avcC", &bytes_of(&built))).expect("write");
    compare(
        name,
        &original,
        &rebuilt,
        "AVCDecoderConfigurationRecord",
        &[
            "AVCProfileIndication",
            "profile_compatibility",
            "AVCLevelIndication",
            "nal_unit_size",
            "chroma_format",
            "luma_bit_depth",
            "chroma_bit_depth",
        ],
    );
    assert_eq!(built.config, source.config);
}

#[test]
fn the_hvcc_builder_matches_what_gpac_and_ffprobe_read_of_a_muxer_s_record() {
    if !tools_present() {
        return;
    }
    let name = "ffmpeg-hevc-main10.mp4";
    let (data, original) = file_and_original(name);
    let source =
        HEVCConfigurationBox::parse_body(&find_box(&data, b"hvcC")[HEADER_LEN..]).expect("hvcC");
    let nal = |kind: u8| {
        source
            .config
            .arrays
            .iter()
            .find(|a| a.nal_unit_type == kind)
            .and_then(|a| a.nalus.first())
            .map(|n| n.get().to_vec())
    };
    let built = hevc_config_from_sps_pps_vps(
        nal(HEVC_VPS_NUT),
        nal(HEVC_SPS_NUT).expect("sps"),
        nal(HEVC_PPS_NUT),
        Vec::new(),
    )
    .expect("build");
    let rebuilt = original.with_file_name("hevc-rebuilt.mp4");
    std::fs::write(&rebuilt, replace_config(&data, b"hvcC", &bytes_of(&built))).expect("write");
    compare(
        name,
        &original,
        &rebuilt,
        "HEVCDecoderConfigurationRecord",
        &[
            "profile_space",
            "tier_flag",
            "profile_idc",
            "general_profile_compatibility_flags",
            "constraint_indicator_flags",
            "level_idc",
            "chroma_format",
            "luma_bit_depth",
            "chroma_bit_depth",
            "nal_unit_size",
        ],
    );
}

fn vvc_source_and_built(name: &str) -> (Vec<u8>, VvcConfigurationBox, VvcConfigurationBox) {
    let data = test_fixtures::read(&format!("{DIR}/{name}"));
    let source =
        VvcConfigurationBox::parse_body(&find_box(&data, b"vvcC")[HEADER_LEN..]).expect("vvcC");
    let nal = |kind: u8| {
        source
            .config
            .arrays
            .iter()
            .find(|a| a.nal_unit_type == kind)
            .and_then(|a| a.nalus.first().cloned())
    };
    let built = vvc_config_from_parameter_sets(
        nal(VvcNalUnitType::VPS),
        nal(VvcNalUnitType::SPS).expect("sps"),
        nal(VvcNalUnitType::PPS),
    )
    .expect("build");
    (data, source, built)
}

#[test]
fn the_vvcc_builder_writes_the_constraint_info_length_the_muxer_wrote() {
    let (_, source, built) = vvc_source_and_built("ffmpeg-vvc-main10.mp4");
    let (source_ptl, built_ptl) = (
        source.config.ptl.as_ref().expect("source ptl"),
        built.config.ptl.as_ref().expect("built ptl"),
    );
    assert_eq!(
        built_ptl.num_bytes_constraint_info,
        source_ptl.num_bytes_constraint_info
    );
    assert_eq!(
        built_ptl.general_constraint_info,
        source_ptl.general_constraint_info
    );
    let bytes = bytes_of(&built);
    let again = VvcConfigurationBox::parse_body(&bytes[HEADER_LEN..]).expect("parse back");
    assert_eq!(again, built);
}

#[test]
fn the_vvcc_builder_matches_what_gpac_and_ffprobe_read_of_a_muxer_s_record() {
    if !tools_present() {
        return;
    }
    let name = "ffmpeg-vvc-main10.mp4";
    let (data, original) = file_and_original(name);
    let (_, _, built) = vvc_source_and_built(name);
    let rebuilt = original.with_file_name("vvc-rebuilt.mp4");
    std::fs::write(&rebuilt, replace_config(&data, b"vvcC", &bytes_of(&built))).expect("write");
    compare(
        name,
        &original,
        &rebuilt,
        "VVCDecoderConfigurationRecord",
        &[
            "nal_unit_size",
            "chroma_format",
            "chroma_bit_depth",
            "maxWidth",
            "maxHeight",
            "general_profile_idc",
            "general_level_idc",
            "general_constraint_info",
            "numTemporalLayers",
        ],
    );
}

fn vvcc_body(name: &str) -> Vec<u8> {
    let data = test_fixtures::read(&format!("{DIR}/{name}"));
    let box_ = find_box(&data, b"vvcC");
    box_[HEADER_LEN..].to_vec()
}

/// Build a vvcC from a file's own parameter sets in FFmpeg's field form and
/// compare it with the vvcC the file carries.
fn assert_vvcc_built_matches(
    name: &str,
    options: broadcast_bitstream::codec_config_ext::VvcConfigOptions,
) {
    let data = test_fixtures::read(&format!("{DIR}/{name}"));
    let source =
        VvcConfigurationBox::parse_body(&find_box(&data, b"vvcC")[HEADER_LEN..]).expect("vvcC");
    let nal = |kind: u8| {
        source
            .config
            .arrays
            .iter()
            .find(|a| a.nal_unit_type == kind)
            .and_then(|a| a.nalus.first().cloned())
    };
    let built = broadcast_bitstream::codec_config_ext::vvc_config_from_parameter_sets_with(
        nal(VvcNalUnitType::VPS),
        nal(VvcNalUnitType::SPS).expect("sps"),
        nal(VvcNalUnitType::PPS),
        options,
    )
    .expect("build");
    let built_body = bytes_of(&built)[HEADER_LEN..].to_vec();
    let source_body = vvcc_body(name);
    if built_body != source_body {
        let first_diff = built_body
            .iter()
            .zip(&source_body)
            .position(|(a, b)| a != b);
        panic!(
            "{name}: built vvcC ({} bytes) != tool-written ({} bytes), first diff at {:?}\n  built:  {}\n  source: {}",
            built_body.len(),
            source_body.len(),
            first_diff,
            built_body
                .iter()
                .take(48)
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join(""),
            source_body
                .iter()
                .take(48)
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join(""),
        );
    }
}

#[test]
fn the_vvcc_builder_reproduces_the_ffmpeg_record_byte_for_byte() {
    let name = "ffmpeg-vvc-main10.mp4";
    let data = test_fixtures::read(&format!("{DIR}/{name}"));
    let source =
        VvcConfigurationBox::parse_body(&find_box(&data, b"vvcC")[HEADER_LEN..]).expect("vvcC");
    let nal = |kind: u8| {
        source
            .config
            .arrays
            .iter()
            .find(|a| a.nal_unit_type == kind)
            .and_then(|a| a.nalus.first().cloned())
    };
    let built = vvc_config_from_parameter_sets(
        nal(VvcNalUnitType::VPS),
        nal(VvcNalUnitType::SPS).expect("sps"),
        nal(VvcNalUnitType::PPS),
    )
    .expect("build");
    assert_eq!(
        bytes_of(&built)[HEADER_LEN..].to_vec(),
        vvcc_body(name),
        "{name}: vvcC bytes"
    );
}

/// The `vvi1` (in-band parameter sets) file carries the same record as
/// `ffmpeg-vvc-main10.mp4` except that `array_completeness` is 0 on its SPS
/// and PPS arrays (a `vvi1` constraint FFmpeg writes; the builder produces the
/// `vvc1` form with completeness 1). Everything before the arrays is identical.
#[test]
fn the_ffmpeg_inband_record_is_the_same_record_with_incomplete_arrays() {
    use broadcast_core::Parse;
    let base = vvcc_body("ffmpeg-vvc-main10.mp4");
    let inband = vvcc_body("ffmpeg-vvc-main10-inband.mp4");
    let base_record = VvcDecoderConfigurationRecord::parse(&base).expect("base");
    let inband_record = VvcDecoderConfigurationRecord::parse(&inband).expect("inband");
    assert_eq!(base_record.arrays.len(), inband_record.arrays.len());
    for (a, b) in base_record.arrays.iter().zip(&inband_record.arrays) {
        assert_eq!((a.nal_unit_type, &a.nalus), (b.nal_unit_type, &b.nalus));
        assert!(a.array_completeness);
        assert!(!b.array_completeness);
    }
    // Same prefix bytes (everything up to num_of_arrays) and same array NALs;
    // the only difference is the array_completeness bit of each array header.
    let mut a = base_record.clone();
    let mut b = inband_record.clone();
    for (x, y) in a.arrays.iter_mut().zip(b.arrays.iter_mut()) {
        x.array_completeness = false;
        y.array_completeness = false;
    }
    assert_eq!(a, b, "records equal once array_completeness is ignored");
}

#[test]
fn the_vvcc_builder_reproduces_the_gpac_record_byte_for_byte() {
    use broadcast_bitstream::codec_config_ext::VvcConfigOptions;
    for (name, length_size_minus_one) in [
        ("gpac-vvc-main10.mp4", 3u8),
        ("gpac-vvc-main10-len2.mp4", 1u8),
    ] {
        assert_vvcc_built_matches(name, VvcConfigOptions::gpac(length_size_minus_one));
    }
}
