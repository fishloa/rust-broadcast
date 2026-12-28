//! The parameter-set writers against ffprobe: a field changed in the model
//! changes the written NAL, and ffprobe reads the new value from a stream
//! carrying the written set beside the fixture's own slice.

use broadcast_bitstream::annexb::{iter_annexb_nals, iter_length_prefixed_nals};
use broadcast_bitstream::avc_params::{AvcPictureParameterSet, AvcSequenceParameterSet};
use broadcast_bitstream::hevc_params::{HevcSequenceParameterSet, HevcVideoParameterSet};
use broadcast_bitstream::vvc::{VvcPps, VvcSequenceParameterSet};
use broadcast_core::Parse;
use std::path::Path;
use std::process::Command;

/// Set (or `REQUIRE_EXTERNAL_TOOLS`) to fail instead of skipping without ffprobe.
const REQUIRE_ENV: &str = "REQUIRE_FFPROBE";

fn find_box_body<'a>(data: &'a [u8], four_cc: &[u8; 4]) -> Option<&'a [u8]> {
    let pos = data.windows(4).position(|w| w == four_cc)?;
    let start = pos.checked_sub(4)?;
    let size = u32::from_be_bytes(data[start..start + 4].try_into().ok()?) as usize;
    if size < 8 || start + size > data.len() {
        return None;
    }
    Some(&data[start + 8..start + size])
}

fn ffprobe(file: &Path) -> String {
    let mut c = Command::new(test_fixtures::process::tool("ffprobe"));
    c.args([
        "-v",
        "error",
        "-show_entries",
        "stream=codec_name,profile,level,width,height",
        "-of",
        "default=nw=1",
    ])
    .arg(file);
    let out = test_fixtures::process::output_bounded(&mut c, std::time::Duration::from_secs(30))
        .expect("ffprobe runs");
    assert!(
        out.status.success(),
        "ffprobe: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn annexb(nals: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in nals {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
    }
    out
}

#[test]
fn avc_sps_written_with_changed_width_and_level_is_read_back_by_ffprobe() {
    if !test_fixtures::process::require_tool("ffprobe", "-version", REQUIRE_ENV) {
        return;
    }
    let bytes = test_fixtures::read("mp4/nal-video/gpac-avc-high.mp4");
    let body = find_box_body(&bytes, b"avcC").expect("avcC");
    let record = isobmff::AVCDecoderConfigurationRecord::parse(body).expect("avcC record");
    let sps_nal = record.sps[0].get();
    let pps_nal = record.pps[0].get();
    let media =
        test_harness::collect::media_from_mp4(&bytes, test_harness::collect::CollectMode::Seekable)
            .expect("demux");
    let sample = &media.tracks[0].samples[0].data;
    let sample_nals = iter_length_prefixed_nals(sample).expect("length-prefixed");

    let sps = AvcSequenceParameterSet::parse(sps_nal).expect("parse SPS");
    assert_eq!(sps.pic_width_in_mbs_minus1(), 19, "320 px = 20 macroblocks");
    let changed = sps.with_level_idc(40).with_pic_width_in_mbs_minus1(39);
    let new_sps = changed.to_nal();

    let pps = AvcPictureParameterSet::parse(pps_nal, changed.chroma_format_idc() as u8)
        .expect("parse PPS");
    assert_eq!(
        AvcPictureParameterSet::parse(pps_nal, 1)
            .expect("4:2:0 parse")
            .pic_parameter_set_id(),
        pps.pic_parameter_set_id()
    );
    let unchanged_pps = pps
        .to_nal(changed.chroma_format_idc() as u8)
        .expect("PPS write");
    assert_eq!(unchanged_pps, pps_nal, "unmodified PPS round trip");

    let mut nals: Vec<&[u8]> = vec![&new_sps, pps_nal];
    nals.extend(sample_nals.iter().copied());
    let dir = test_fixtures::process::scratch_dir("avc_sps_ffprobe");
    let path = dir.join("changed.h264");
    std::fs::write(&path, annexb(&nals)).expect("write");
    let text = ffprobe(&path);
    assert!(text.contains("width=640"), "{text}");
    assert!(text.contains("level=40"), "{text}");
    // The word is long enough that the original fixture bytes cannot be
    // mistaken for it: the original SPS said 320 and 12.
    let orig_dir = test_fixtures::process::scratch_dir("avc_sps_ffprobe_orig");
    let orig_path = orig_dir.join("orig.h264");
    let mut orig_nals: Vec<&[u8]> = vec![sps_nal, pps_nal];
    orig_nals.extend(sample_nals.iter().copied());
    std::fs::write(&orig_path, annexb(&orig_nals)).expect("write");
    let orig_text = ffprobe(&orig_path);
    assert!(orig_text.contains("width=320"), "{orig_text}");
    assert!(orig_text.contains("level=12"), "{orig_text}");
    let _ = iter_annexb_nals(&annexb(&nals)).count();
}

#[test]
fn hevc_sps_written_with_changed_width_and_level_is_read_back_by_ffprobe() {
    if !test_fixtures::process::require_tool("ffprobe", "-version", REQUIRE_ENV) {
        return;
    }
    let bytes = test_fixtures::read("mp4/nal-video/gpac-hevc-main.mp4");
    let body = find_box_body(&bytes, b"hvcC").expect("hvcC");
    let record = isobmff::HEVCDecoderConfigurationRecord::parse(body).expect("hvcC record");
    let mut sps_nal = None;
    let mut pps_nal = None;
    let mut vps_nal = None;
    for array in &record.arrays {
        for nal in &array.nalus {
            match array.nal_unit_type {
                32 => vps_nal = Some(nal.get().to_vec()),
                33 => sps_nal = Some(nal.get().to_vec()),
                34 => pps_nal = Some(nal.get().to_vec()),
                _ => {}
            }
        }
    }
    let vps_nal = vps_nal.expect("VPS");
    let sps_nal = sps_nal.expect("SPS");
    let pps_nal = pps_nal.expect("PPS");
    let media =
        test_harness::collect::media_from_mp4(&bytes, test_harness::collect::CollectMode::Seekable)
            .expect("demux");
    let sample = &media.tracks[0].samples[0].data;
    let sample_nals = iter_length_prefixed_nals(sample).expect("length-prefixed");

    let vps = HevcVideoParameterSet::parse(&vps_nal).expect("parse VPS");
    assert_eq!(vps.to_nal(0, 1).expect("VPS write"), vps_nal);
    let sps = HevcSequenceParameterSet::parse(&sps_nal).expect("parse SPS");
    let width0 = sps.pic_width_in_luma_samples();
    let height0 = sps.pic_height_in_luma_samples();
    let mut changed = sps.with_pic_width_in_luma_samples(width0 * 2);
    let ptl = changed.profile_tier_level().clone();
    let new_level = if ptl.general_level_idc() == 93 {
        120
    } else {
        93
    };
    *changed.profile_tier_level_mut() = ptl.with_general_level_idc(new_level);
    let new_sps = changed.to_nal(0, 1).expect("SPS write");

    let mut nals: Vec<&[u8]> = vec![&vps_nal, &new_sps, &pps_nal];
    nals.extend(sample_nals.iter().copied());
    let dir = test_fixtures::process::scratch_dir("hevc_sps_ffprobe");
    let path = dir.join("changed.h265");
    std::fs::write(&path, annexb(&nals)).expect("write");
    let text = ffprobe(&path);
    assert!(text.contains(&format!("width={}", width0 * 2)), "{text}");
    let _ = height0;
    assert!(text.contains(&format!("level={new_level}")), "{text}");
}

#[test]
fn vvc_sps_written_with_changed_width_is_read_back_by_ffprobe() {
    if !test_fixtures::process::require_tool("ffprobe", "-version", REQUIRE_ENV) {
        return;
    }
    let bytes = test_fixtures::read("mp4/nal-video/ffmpeg-vvc-main10.mp4");
    let media =
        test_harness::collect::media_from_mp4(&bytes, test_harness::collect::CollectMode::Seekable)
            .expect("demux");
    let sample = &media.tracks[0].samples[0].data;
    let sample_nals = iter_length_prefixed_nals(sample).expect("length-prefixed");
    let kind = |nal: &[u8]| (nal[1] >> 3) & 0x1f;
    let sps_nal = sample_nals
        .iter()
        .copied()
        .find(|n| kind(n) == 15)
        .expect("SPS in the first sample");
    let pps_nal = sample_nals
        .iter()
        .copied()
        .find(|n| kind(n) == 16)
        .expect("PPS in the first sample");
    let sps = VvcSequenceParameterSet::parse(sps_nal).expect("parse SPS");
    assert_eq!(sps.sps_pic_width_max_in_luma_samples(), 320);
    assert_eq!(sps.to_nal(0, 1), sps_nal, "unchanged VVC SPS write");
    let changed = sps.clone().with_pic_width_max_in_luma_samples(640);
    let new_sps = changed.to_nal(0, 1);
    let back = VvcSequenceParameterSet::parse(&new_sps).expect("reparse");
    assert_eq!(back.sps_pic_width_max_in_luma_samples(), 640);
    let pps = VvcPps::parse(pps_nal, &sps).expect("parse PPS");
    assert_eq!(pps.to_nal(&sps, 0, 1).expect("PPS write"), pps_nal);
    let changed_pps = pps.with_pps_pic_width_in_luma_samples(640);
    let new_pps = changed_pps.to_nal(&changed, 0, 1).expect("PPS write");

    let mut nals: Vec<&[u8]> = Vec::new();
    nals.push(&new_sps);
    nals.push(&new_pps);
    for nal in &sample_nals {
        if !matches!(kind(nal), 15 | 16) {
            nals.push(nal);
        }
    }
    let dir = test_fixtures::process::scratch_dir("vvc_sps_ffprobe");
    let path = dir.join("changed.266");
    std::fs::write(&path, annexb(&nals)).expect("write");

    let text = ffprobe(&path);
    assert!(text.contains("width=640"), "{text}");
    assert!(text.contains("height=180"), "{text}");
}
