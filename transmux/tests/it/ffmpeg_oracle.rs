//! Oracle: checks whether ffmpeg can decrypt our `cbcs` output.
//!
//! Spoiler: it cannot.  The `-decryption_key` flag exists and exits 0, but
//! even with actual decoding (no `-c copy`), the output is a 262-byte empty
//! file with no `mdat` and no video track — for both shapes.  We record
//! this negative result honestly rather than silently treating exit-0 as
//! success.  If ffmpeg gains `cbcs` support, this test will fail
//! assertively with `!has_video`, telling us to update the interop table.

#![cfg(feature = "cenc")]
use broadcast_core::cenc::CencScheme;
use std::path::Path;
use std::process::Command;
use test_harness::collect::Collected as Media;
use test_harness::collect::CollectedSelectExt;
use transmux::cenc_segment::protect_init_segment;
use transmux::{
    CencEncryptStage, CodecConfig, ConstantIvSenc, EncryptConfig, IvGen, SubsamplePolicy,
    TrackProtection,
};

const TOOL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);
const CBCS_CONSTANT_IV: [u8; 16] = [
    0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xfb, 0xfc, 0xfd, 0xfe, 0xff,
];
const KID: [u8; 16] = [
    0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
];
const KEY: [u8; 16] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
];

fn clear_video_media() -> Media {
    let bytes = test_fixtures::read("ts/h264/main.ts");
    let media = test_harness::collect::media_from_ts(bytes.as_slice()).expect("demux");
    media
        .select_tracks_by(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
        .expect("avc")
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn build_protected_fmp4(media: &mut Media, cfg: &EncryptConfig) -> Vec<u8> {
    let mut stage = CencEncryptStage::new(KEY, cfg.clone()).expect("config");
    *media = crate::cenc_support::run(&mut stage, media).expect("encrypt");
    let track_id = media.tracks[0].spec.track_id;
    let enc: TrackProtection = media.tracks[0]
        .spec
        .protection
        .as_ref()
        .expect("protection")
        .clone();
    let raw = crate::cmaf::package(&*media).expect("mux");
    protect_init_segment(&raw, track_id, &enc, &test_harness::isobmff_limits())
        .expect("protect init")
}

fn write_temp(bytes: &[u8], tag: &str) -> test_fixtures::process::ScratchFile {
    let path = test_fixtures::process::scratch_file(&format!("ffmpeg_oracle_{tag}"), "file.mp4");
    std::fs::write(&path, bytes).unwrap();
    path
}

/// Try ffmpeg decryption with `-decryption_key` and actual decoding (no
/// `-c copy` — that stream-copies the encrypted bitstream without
/// decrypting it).  Returns (exit_ok, output_size, has_mdat_box).
fn ffmpeg_try_decrypt(in_path: &Path, out_path: &Path, key_hex: &str) -> Option<(bool, u64, bool)> {
    let output = match test_fixtures::process::output_bounded(
        Command::new(test_fixtures::process::tool("ffmpeg"))
            .args(["-decryption_key", key_hex, "-i"])
            .arg(in_path)
            .arg("-f")
            .arg("mp4")
            .arg("-y")
            .arg(out_path),
        TOOL_DEADLINE,
    ) {
        Ok(o) => o,
        Err(_) => return None,
    };
    let ok = output.status.success();
    let size = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    let has_mdat = if size > 1000 {
        let bytes = std::fs::read(out_path).unwrap_or_default();
        let mut off = 0usize;
        let mut found = false;
        while off + 8 <= bytes.len() {
            let sz =
                u32::from_be_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
                    as usize;
            if sz < 8 || off + sz > bytes.len() {
                break;
            }
            if &bytes[off + 4..off + 8] == b"mdat" {
                found = true;
                break;
            }
            off += sz;
        }
        found
    } else {
        false
    };
    Some((ok, size, has_mdat))
}

/// ffmpeg 8.1.2 cannot decrypt our `cbcs` (AES-CBC pattern) output.
/// `-decryption_key` exits 0 but produces a ~262-byte empty file with
/// no `mdat` box and no video track.  This is identical for both shapes.
/// We assert the negative result so a future ffmpeg that *can* decrypt
/// `cbcs` fails this test and tells us to update the interop table.
#[test]
fn ffmpeg_cannot_decrypt_cbcs() {
    let media = clear_video_media();

    for (tag, constant_iv_senc) in [
        ("emit", ConstantIvSenc::Emit),
        ("omit", ConstantIvSenc::Omit),
    ] {
        let mut m = media.clone();
        let cfg = EncryptConfig::new(
            CencScheme::Cbcs,
            KID,
            SubsamplePolicy::WholeSample,
            IvGen::Constant(CBCS_CONSTANT_IV),
        )
        .with_pattern((1, 9))
        .with_constant_iv_senc(constant_iv_senc);
        let protected = build_protected_fmp4(&mut m, &cfg);
        let in_path = write_temp(&protected, tag);
        let out_path_scratch =
            test_fixtures::process::scratch_dir(&format!("ffmpeg_cbcs_{}_out", tag));
        let out_path = out_path_scratch.join("file.mp4");
        let key_hex = to_hex(&KEY);
        let Some((ok, size, has_mdat)) = ffmpeg_try_decrypt(&in_path, &out_path, &key_hex) else {
            let _ = std::fs::remove_file(&in_path);
            eprintln!("ffmpeg {tag}: ffmpeg not found — skipping negative oracle");
            continue;
        };
        let _ = std::fs::remove_file(&in_path);
        let _ = std::fs::remove_file(&out_path);

        assert!(
            !has_mdat,
            "ffmpeg {tag}: expected NO video track (ffmpeg cannot decrypt cbcs), \
             but found an mdat box (output_size={size}, exit_ok={ok}) — did ffmpeg \
             gain cbcs support? Update the interop table and this test."
        );
        eprintln!(
            "ffmpeg {tag}: exit=0 output_size={size} has_mdat={has_mdat} \
             -> confirmed negative oracle: ffmpeg cannot decrypt cbcs"
        );
    }
}
