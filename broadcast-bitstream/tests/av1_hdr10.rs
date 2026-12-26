//! HDR10 static metadata and HDR10+ presence read from AV1 OBUs, against a
//! stream made by the installed SVT-AV1 encoder (ffmpeg's `libsvtav1`).
//!
//! `fixtures/video/av1-hdr10/svtav1-hdr10-64x64.ivf` was made with
//! `ffmpeg -y -f lavfi -i testsrc=size=64x64:rate=25:duration=0.2 -pix_fmt
//! yuv420p10le -c:v libsvtav1 -preset 12 -svtav1-params
//! "mastering-display=G(0.265,0.690)B(0.150,0.060)R(0.680,0.320)WP(0.3127,0.3290)L(1000,0.0001):content-light=1000,400"`
//! and `ffprobe -show_frames` reads its AV1 cell as red_x 44564/65536, red_y
//! 20972/65536, green_x 17367/65536, green_y 45220/65536, blue_x 9830/65536,
//! blue_y 3932/65536, white_point_x 20493/65536, white_point_y 21561/65536,
//! min_luminance 2/16384, max_luminance 256000/256, max_content 1000 and
//! max_average 400. Converted to the `mdcv`/`clli` units by the equations of
//! H.265 D.3.28 (0.00002 chromaticity steps, 0.0001 cd/m2 luminance steps) they
//! are the values asserted here.
//!
//! No public AV1 stream with HDR10+ exists in the repository, so the HDR10+
//! presence is tested on a synthetic `OBU_METADATA` holding the real T.35
//! payload of the Tears of Steel stream (`private/fixtures/video/hdr10plus/`,
//! see its PROVENANCE.md).

#![cfg(all(feature = "av1", feature = "hevc", feature = "isobmff"))]

use broadcast_bitstream::av1::Av1Limits;
use broadcast_bitstream::{Findings, Hdr10PlusMetadata, HdrStaticMetadata};
use isobmff::hdr_boxes::ChromaticityXy;

const IVF: &str = "video/av1-hdr10/svtav1-hdr10-64x64.ivf";

/// One IVF frame's payload: the frames are OBUs in low-overhead format.
fn first_frame(ivf: &[u8]) -> &[u8] {
    let header_len = usize::from(u16::from_le_bytes([ivf[8], ivf[9]]));
    assert!(header_len >= 32);
    let len = u32::from_le_bytes(ivf[32..36].try_into().unwrap()) as usize;
    &ivf[44..44 + len]
}

#[test]
fn the_first_frame_states_the_ffprobe_hdr10_metadata() {
    let Some(ivf) = test_fixtures::require_bytes(IVF, "av1_hdr10") else {
        return;
    };
    assert!(!ivf.is_empty(), "the fixture loads");
    let frame = first_frame(&ivf);
    let mut findings = Findings::new();
    let mut hdr = HdrStaticMetadata::default();
    hdr.absorb_av1_obus(frame, &mut findings);
    let m = hdr.mastering_display().expect("a mastering display");
    let xy = |x, y| ChromaticityXy { x, y };
    assert_eq!(
        m.display_primaries,
        [xy(13250, 34500), xy(7500, 3000), xy(34000, 16000)],
        "green, blue, red of the D.3.28 order"
    );
    assert_eq!(m.white_point, xy(15635, 16450));
    assert_eq!(m.max_display_mastering_luminance, 10_000_000);
    assert_eq!(m.min_display_mastering_luminance, 1);
    let c = hdr.content_light_level().expect("a content light level");
    assert_eq!(c.max_content_light_level, 1000);
    assert_eq!(c.max_pic_average_light_level, 400);
    assert!(findings.is_empty(), "a clean stream records no finding");
}

#[test]
fn the_metadata_obus_are_found_beside_the_sequence_header() {
    let Some(ivf) = test_fixtures::require_bytes(IVF, "av1_hdr10") else {
        return;
    };
    let frame = first_frame(&ivf);
    let mut findings = Findings::new();
    let metadata = broadcast_bitstream::av1::metadata_obus(frame, &mut findings);
    assert_eq!(metadata.len(), 2, "one HDR_CLL and one HDR_MDCV OBU");
    assert!(findings.is_empty());
    let limits = Av1Limits::for_profile(broadcast_core::Profile::Headend);
    let obus = broadcast_bitstream::av1::walk_low_overhead(frame, &limits, &mut findings);
    let expected: Vec<&[u8]> = obus
        .iter()
        .filter(|o| o.header().obu_type() == broadcast_bitstream::av1::ObuType::Metadata)
        .map(|o| o.payload())
        .collect();
    assert_eq!(metadata, expected);
}

#[test]
fn a_sample_with_no_metadata_obu_states_none() {
    let mut hdr = HdrStaticMetadata::default();
    hdr.absorb_av1_obus(&[0x12, 0x01, 0x00], &mut Findings::new());
    assert!(hdr.is_empty(), "no metadata OBU, no metadata");
}

/// `av1_sample_carries_hdr10plus` reads a synthetic metadata OBU holding the
/// real Tears of Steel HDR10+ T.35 payload (private fixture).
#[test]
fn an_av1_metadata_obu_carries_hdr10plus_presence() {
    let Some(hevc) = test_fixtures::require_bytes(
        "video/hdr10plus/tos-256x144-hdr10plus.hevc",
        "av1_hdr10plus",
    ) else {
        return;
    };
    let nal = broadcast_bitstream::iter_annexb_nals(&hevc)
        .find(|n| Hdr10PlusMetadata::hevc_sei_nal_carries_hdr10plus(n))
        .expect("an HDR10+ SEI");
    let t35 = &Hdr10PlusMetadata::hevc_sei_nal_payloads(nal, &mut Findings::new())[0];
    // An AV1 OBU_METADATA (type 5, has_size_field 1): header 0x2A, size, type 4, T.35.
    let mut payload = vec![4u8];
    payload.extend_from_slice(t35);
    payload.push(0x80);
    let mut obu = vec![0x2Au8];
    let mut size = payload.len();
    loop {
        let mut byte = (size & 0x7F) as u8;
        size >>= 7;
        if size > 0 {
            byte |= 0x80;
        }
        obu.push(byte);
        if size == 0 {
            break;
        }
    }
    obu.extend_from_slice(&payload);
    let mut findings = Findings::new();
    assert!(Hdr10PlusMetadata::av1_sample_carries_hdr10plus(
        &obu,
        &mut findings
    ));
    assert!(findings.is_empty());
    let plain = [0x2A, 5, 1, 2, 3, 4, 5];
    assert!(!Hdr10PlusMetadata::av1_sample_carries_hdr10plus(
        &plain,
        &mut Findings::new()
    ));
}
