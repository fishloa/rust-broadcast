//! The four CENC protection schemes against files written by Bento4
//! `mp4encrypt` 1.6, GPAC `gpac cecrypt` 26.07 and FFmpeg 8.1, and against
//! MPEG's file-format conformance files.
//!
//! The tool-written files live in `fixtures/mp4/cenc-interop/` (command lines
//! and tool versions in its `PROVENANCE.md`); each decrypts, through
//! `CencDecryptStage`, to exactly the samples of the clear clip it was made
//! from. Evidence table: `private/specs-verified/de-facto/isobmff/cenc.md`.
#![cfg(feature = "std")]

use broadcast_core::cenc::CencScheme;
use std::process::Command;
use test_fixtures::process::{output_bounded, require_tool, require_tool_lenient, tool};
use test_harness::collect::{CollectMode, Collected, media_from_mp4};
use transmux::cenc_decrypt::{CencDecryptStage, KeyMap};
use transmux::cenc_segment::protect_init_segment;
use transmux::{CencEncryptStage, EncryptConfig, IvGen, SubsamplePolicy};

const DIR: &str = "mp4/cenc-interop";
const KID: [u8; 16] = [
    0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0x00,
];
const KEY: [u8; 16] = [
    0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
];

fn demux(name: &str) -> Collected {
    let bytes = test_fixtures::read(&format!("{DIR}/{name}"));
    media_from_mp4(bytes.as_slice(), CollectMode::Seekable)
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn samples(media: &Collected) -> Vec<Vec<u8>> {
    media.tracks[0]
        .samples
        .iter()
        .map(|sample| sample.data.to_vec())
        .collect()
}

fn decrypt(media: &Collected, keys: KeyMap) -> Result<Collected, transmux::Error> {
    let mut stage = CencDecryptStage::new(keys, test_harness::isobmff_limits().max_need_bytes());
    crate::cenc_support::run(&mut stage, media)
}

fn scheme_of(name: &str) -> CencScheme {
    match name {
        "cenc" => CencScheme::Cenc,
        "cens" => CencScheme::Cens,
        "cbc1" => CencScheme::Cbc1,
        "cbcs" => CencScheme::Cbcs,
        other => panic!("unknown scheme {other}"),
    }
}

const CODECS: [&str; 5] = ["avc", "hevc", "av1", "aac", "ac3"];
const SCHEMES: [&str; 4] = ["cenc", "cens", "cbc1", "cbcs"];

fn decrypted_matches(tool: &str, scheme: &str, codec: &str) -> bool {
    let name = format!("{tool}-{scheme}-{codec}.mp4");
    let clear = samples(&demux(&format!("src-{codec}.mp4")));
    let protected = demux(&name);
    let plain = decrypt(&protected, KeyMap::new().with_key(KID, KEY))
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    samples(&plain) == clear
}

fn check(tool: &str, scheme: &str, codec: &str) {
    let name = format!("{tool}-{scheme}-{codec}.mp4");
    let clear = samples(&demux(&format!("src-{codec}.mp4")));
    let protected = demux(&name);
    let track = &protected.tracks[0];
    let protection = track
        .spec
        .protection
        .as_ref()
        .unwrap_or_else(|| panic!("{name}: protection announced"));
    assert_eq!(protection.scheme, scheme_of(scheme), "{name}: scheme");
    assert!(
        track.spec.unrecognised_protection.is_none(),
        "{name}: scheme recognised"
    );
    assert_eq!(protected.tracks[0].samples.len(), clear.len(), "{name}");
    let plain = decrypt(&protected, KeyMap::new().with_key(KID, KEY))
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    let got = samples(&plain);
    for (index, (have, want)) in got.iter().zip(&clear).enumerate() {
        assert!(
            have == want,
            "{name}: sample {index} differs from the clear clip"
        );
    }
    assert_eq!(got.len(), clear.len(), "{name}");
}

#[test]
fn bento4_files_decrypt_to_the_clear_clip() {
    for scheme in SCHEMES {
        for codec in CODECS {
            if scheme == "cens" && matches!(codec, "avc" | "av1") {
                continue;
            }
            check("b4", scheme, codec);
        }
    }
}

#[test]
fn bento4_cens_continues_its_pattern_across_subsamples_unlike_gpac_ffmpeg_and_mpeg() {
    for codec in ["avc", "av1"] {
        assert!(
            !decrypted_matches("b4", "cens", codec),
            "b4-cens-{codec}: Bento4 runs the pattern on across subsamples; the confirmed rule restarts it"
        );
    }
}

#[test]
fn gpac_files_decrypt_to_the_clear_clip() {
    for scheme in SCHEMES {
        for codec in CODECS {
            check("gp", scheme, codec);
        }
    }
}

#[test]
fn ffmpeg_files_decrypt_to_the_clear_clip() {
    for codec in ["avc", "hevc", "av1", "aac"] {
        check("ff", "cenc", codec);
    }
}

const WHO: &str = "transmux cenc_tool_fixtures";
const CONFORMANCE_DIR: &str = "data/file_features/under_consideration/cenc";
const CONFORMANCE_KID: [u8; 16] = [
    0x27, 0x99, 0x26, 0x49, 0x6a, 0x7f, 0x5d, 0x25, 0xda, 0x69, 0xf2, 0xb3, 0xb2, 0x79, 0x9a, 0x7f,
];
const CONFORMANCE_KEY_CTR: [u8; 16] = [
    0x55, 0x44, 0x69, 0x4d, 0x47, 0x47, 0x33, 0x26, 0x62, 0x26, 0x65, 0x66, 0x5a, 0x39, 0x6b, 0x36,
];
const CONFORMANCE_KEY_CBC1: [u8; 16] = [
    0xcc, 0xc0, 0xf2, 0xb3, 0xb2, 0x79, 0x92, 0x64, 0x96, 0xa7, 0xf5, 0xd2, 0x5d, 0xa6, 0x92, 0xf6,
];

fn conformance_samples(name: &str, key: [u8; 16]) -> Option<(CencScheme, Vec<Vec<u8>>)> {
    let root = test_fixtures::conformance(WHO)?;
    let path = root.join(CONFORMANCE_DIR).join(name);
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let media = media_from_mp4(bytes.as_slice(), CollectMode::Seekable).expect("demux");
    let scheme = media.tracks[0]
        .spec
        .protection
        .as_ref()
        .unwrap_or_else(|| panic!("{name}: protected"))
        .scheme;
    let plain = decrypt(&media, KeyMap::new().with_key(CONFORMANCE_KID, key))
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    Some((scheme, samples(&plain)))
}

/// The suite's `cens` (64-bit and 128-bit IV, pattern 10:1) and `cbc1` files
/// carry the clip that `video_cenc_128iv.mp4` carries under `cenc`.
/// Oracle: GPAC 26.07 `MP4Box -decrypt` with the suite's `drm_cfg/*.xml`
/// gives one clear stream for all four files.
#[test]
fn conformance_cens_and_cbc1_files_decrypt_to_the_cenc_clip() {
    let Some((CencScheme::Cenc, reference)) =
        conformance_samples("video_cenc_128iv.mp4", CONFORMANCE_KEY_CTR)
    else {
        return;
    };
    assert_eq!(reference.len(), 50);
    for (name, key, scheme) in [
        ("video_cens_64iv.mp4", CONFORMANCE_KEY_CTR, CencScheme::Cens),
        (
            "video_cens_128iv.mp4",
            CONFORMANCE_KEY_CTR,
            CencScheme::Cens,
        ),
        ("video_cbc1.mp4", CONFORMANCE_KEY_CBC1, CencScheme::Cbc1),
    ] {
        let (found, got) = conformance_samples(name, key).expect("present with the reference");
        assert_eq!(found, scheme, "{name}");
        assert_eq!(got.len(), reference.len(), "{name}");
        for (index, (have, want)) in got.iter().zip(&reference).enumerate() {
            assert!(have == want, "{name}: sample {index} differs");
        }
    }
}

const TOOL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);
const CONSTANT_IV: [u8; 16] = [
    0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xfb, 0xfc, 0xfd, 0xfe, 0xff,
];

fn hex(bytes: &[u8; 16]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn config(scheme: CencScheme, video: bool, av1: bool) -> EncryptConfig {
    let policy = if video && !av1 {
        SubsamplePolicy::Video
    } else {
        SubsamplePolicy::WholeSample
    };
    let cfg = EncryptConfig::new(scheme, KID, policy);
    let pattern = if video { (1, 9) } else { (1, 0) };
    match scheme {
        CencScheme::Cbcs => cfg
            .with_iv(IvGen::Constant(CONSTANT_IV))
            .with_pattern(pattern)
            .with_constant_iv_senc(transmux::ConstantIvSenc::Omit),
        CencScheme::Cens => cfg.with_pattern(pattern),
        _ => cfg,
    }
}

fn encrypt_to_file(codec: &str, scheme: CencScheme, path: &std::path::Path) {
    let clear = demux(&format!("src-{codec}.mp4"));
    let video = matches!(codec, "avc" | "hevc" | "av1");
    let mut stage =
        CencEncryptStage::new(KEY, config(scheme, video, codec == "av1")).expect("config");
    let mut media = crate::cenc_support::run(&mut stage, &clear).expect("encrypt");
    let track_id = media.tracks[0].spec.track_id;
    let protection = media.tracks[0].spec.protection.clone().expect("protection");
    let raw = crate::cmaf::package(&media).expect("package");
    let bytes = protect_init_segment(&raw, track_id, &protection, &test_harness::isobmff_limits())
        .expect("protect init");
    std::fs::write(path, bytes).expect("write");
    media.tracks.clear();
}

fn gpac_drm(scheme: CencScheme, video: bool) -> String {
    let (kind, iv_size, extra) = match scheme {
        CencScheme::Cenc => ("CENC AES-CTR", 8, ""),
        CencScheme::Cens => ("CENC AES-CTR Pattern", 8, pattern_attrs(video)),
        CencScheme::Cbc1 => ("CENC AES-CBC", 16, ""),
        _ => ("CENC AES-CBC Pattern", 16, pattern_attrs(video)),
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<GPACDRM type=\"{kind}\">\n\
         <CrypTrack trackID=\"1\" IsEncrypted=\"1\" IV_size=\"{iv_size}\" first_IV=\"0x{}\" saiSavedBox=\"senc\"{extra}>\n\
         <key KID=\"0x{}\" value=\"0x{}\"/>\n</CrypTrack>\n</GPACDRM>\n",
        hex(&CONSTANT_IV)[..iv_size * 2].to_owned(),
        hex(&KID),
        hex(&KEY),
    )
}

fn pattern_attrs(video: bool) -> &'static str {
    if video {
        " crypt_byte_block=\"1\" skip_byte_block=\"9\""
    } else {
        " crypt_byte_block=\"1\" skip_byte_block=\"0\""
    }
}

fn run_tool(command: &mut Command, what: &str) {
    let out = output_bounded(command, TOOL_DEADLINE).unwrap_or_else(|e| panic!("{what}: {e}"));
    assert!(
        out.status.success(),
        "{what}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn plain_samples(path: &std::path::Path) -> Vec<Vec<u8>> {
    let bytes = std::fs::read(path).expect("read tool output");
    let media = media_from_mp4(bytes.as_slice(), CollectMode::Seekable).expect("demux tool output");
    samples(&media)
}

/// Our encryptor's output, decrypted by an outside tool, equals the clear
/// clip. Every (scheme, codec) pair the tool is known to read is asserted; the
/// pairs a tool cannot read (recorded in the evidence note) are not.
#[test]
fn our_encrypted_files_are_decrypted_by_bento4_gpac_and_ffmpeg() {
    let b4 = require_tool_lenient("mp4decrypt", "--version", "REQUIRE_MP4DECRYPT");
    let gp = require_tool("MP4Box", "-version", "REQUIRE_MP4BOX");
    let ff = require_tool("ffmpeg", "-version", "REQUIRE_FFMPEG");
    if !(b4 || gp || ff) {
        return;
    }
    let dir = std::env::temp_dir().join(format!("cenc_tool_live_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let key_arg = format!("{}:{}", hex(&KID), hex(&KEY));
    for scheme in [
        CencScheme::Cenc,
        CencScheme::Cens,
        CencScheme::Cbc1,
        CencScheme::Cbcs,
    ] {
        for codec in ["avc", "hevc", "av1", "aac", "ac3"] {
            if codec == "av1" && !matches!(scheme, CencScheme::Cenc | CencScheme::Cbc1) {
                continue;
            }
            let clear = samples(&demux(&format!("src-{codec}.mp4")));
            let input = dir.join(format!("{}-{codec}.mp4", scheme.name()));
            encrypt_to_file(codec, scheme, &input);
            let output = dir.join("out.mp4");
            let label = format!("{}-{codec}", scheme.name());
            if let Some(keep) = std::env::var_os("CENC_KEEP") {
                std::fs::copy(
                    &input,
                    std::path::Path::new(&keep).join(format!("{label}.mp4")),
                )
                .expect("keep");
            }
            if b4
                && !(scheme == CencScheme::Cens && matches!(codec, "avc" | "hevc" | "av1"))
                && !(scheme == CencScheme::Cbcs && matches!(codec, "aac" | "ac3"))
            {
                let _ = std::fs::remove_file(&output);
                run_tool(
                    Command::new(tool("mp4decrypt"))
                        .arg("--key")
                        .arg(&key_arg)
                        .arg(&input)
                        .arg(&output),
                    &format!("mp4decrypt {label}"),
                );
                assert!(plain_samples(&output) == clear, "Bento4 {label}");
            }
            if gp {
                let drm = dir.join("drm.xml");
                std::fs::write(
                    &drm,
                    gpac_drm(scheme, matches!(codec, "avc" | "hevc" | "av1")),
                )
                .expect("write drm");
                let _ = std::fs::remove_file(&output);
                run_tool(
                    Command::new(tool("MP4Box"))
                        .arg("-decrypt")
                        .arg(&drm)
                        .arg(&input)
                        .arg("-out")
                        .arg(&output),
                    &format!("MP4Box -decrypt {label}"),
                );
                assert!(plain_samples(&output) == clear, "GPAC {label}");
            }
            if ff
                && matches!(
                    scheme,
                    CencScheme::Cenc | CencScheme::Cbc1 | CencScheme::Cbcs
                )
                && !(scheme == CencScheme::Cbcs && matches!(codec, "aac" | "ac3"))
            {
                let _ = std::fs::remove_file(&output);
                run_tool(
                    Command::new(tool("ffmpeg"))
                        .args([
                            "-hide_banner",
                            "-loglevel",
                            "error",
                            "-y",
                            "-decryption_key",
                        ])
                        .arg(hex(&KEY))
                        .arg("-i")
                        .arg(&input)
                        .args(["-c", "copy"])
                        .arg(&output),
                    &format!("ffmpeg {label}"),
                );
                assert!(plain_samples(&output) == clear, "FFmpeg {label}");
            }
        }
    }
    if std::env::var_os("CENC_KEEP").is_none() {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The AV1 ISOBMFF binding (v1.3.0, private/specs/aom_av1_isobmff_binding.html,
/// section 4.1) requires OBU headers, frame headers and tile-size fields to stay
/// clear; this crate builds no such map, so `SubsamplePolicy::Video` on an AV1
/// track is refused instead of writing a whole-sample map under that name.
#[test]
fn av1_under_the_video_subsample_policy_is_refused() {
    let clear = demux("src-av1.mp4");
    let mut stage = CencEncryptStage::new(
        KEY,
        EncryptConfig::new(CencScheme::Cenc, KID, SubsamplePolicy::Video),
    )
    .expect("config");
    let err = crate::cenc_support::run(&mut stage, &clear).expect_err("refused");
    assert!(matches!(err, transmux::Error::InvalidInput(_)), "{err:?}");
}

const MULTI_KID_A: [u8; 16] = [
    0x27, 0x99, 0x26, 0x49, 0x6a, 0x7f, 0x5d, 0x25, 0xda, 0x69, 0xf2, 0xb3, 0xb2, 0x79, 0x9a, 0x7e,
];
const MULTI_KEY_A: [u8; 16] = [
    0x55, 0x44, 0x69, 0x4d, 0x47, 0x47, 0x33, 0x26, 0x62, 0x26, 0x65, 0x66, 0x5a, 0x39, 0x6b, 0x35,
];

/// GPAC 26.07 `MP4Box -crypt` with `multiKey="on"` writes the multi-key
/// entries with a 16-bit key index before each IV (its `saiz` default size of
/// 58 is 2 + 2 x (2 + 16) + 4 + 2 x 8, which no 8-bit form reaches): the same
/// form as MPEG's conformance files. The file decrypts to the clear clip.
#[test]
fn gpac_multi_key_file_uses_the_16_bit_index_and_decrypts_to_the_clear_clip() {
    let protected = demux("gp-cenc-mkey-avc.mp4");
    assert!(protected.damages.is_empty(), "{:?}", protected.damages);
    assert!(
        protected.tracks[0].samples.iter().all(|sample| sample
            .protection
            .as_ref()
            .is_some_and(|p| p.keyed_entry.is_some())),
        "every sample is keyed"
    );
    let keys = KeyMap::new()
        .with_key(MULTI_KID_A, MULTI_KEY_A)
        .with_key(CONFORMANCE_KID, CONFORMANCE_KEY_CTR);
    let plain = decrypt(&protected, keys).expect("decrypt");
    let clear = samples(&demux("src-avc.mp4"));
    let got = samples(&plain);
    assert_eq!(got.len(), clear.len());
    for (index, (have, want)) in got.iter().zip(&clear).enumerate() {
        assert!(have == want, "sample {index} differs from the clear clip");
    }
}

fn encrypted_avc(scheme: CencScheme) -> (Collected, Collected) {
    let clear = demux("src-avc.mp4");
    let mut stage = CencEncryptStage::new(KEY, config(scheme, true, false)).expect("config");
    let protected = crate::cenc_support::run(&mut stage, &clear).expect("encrypt");
    (clear, protected)
}

/// Content protected under the earliest edition of ISO/IEC 23001-7 may leave
/// only the NAL header clear and encrypt the slice header behind it (#4599);
/// this crate's own encryptor writes that shape, and Bento4, GPAC and FFmpeg
/// decrypt it (`our_encrypted_files_are_decrypted_by_bento4_gpac_and_ffmpeg`).
/// Before decryption a reader sees the clear NAL headers and no byte of
/// ciphertext, under every scheme.
#[test]
fn encrypted_slice_headers_are_not_readable_before_decryption() {
    for scheme in [
        CencScheme::Cenc,
        CencScheme::Cens,
        CencScheme::Cbc1,
        CencScheme::Cbcs,
    ] {
        let (clear, protected) = encrypted_avc(scheme);
        let mut hidden = 0usize;
        for (index, (have, want)) in protected.tracks[0]
            .samples
            .iter()
            .zip(&clear.tracks[0].samples)
            .enumerate()
        {
            let readable = have
                .readable_nals(4)
                .unwrap_or_else(|| panic!("{scheme} sample {index}: prefixes readable"));
            assert!(readable.headers_known, "{scheme} sample {index}");
            assert!(
                !readable.complete,
                "{scheme} sample {index}: a NAL is partly ciphertext"
            );
            let mut at = 0usize;
            for nal in &readable.nals {
                let length =
                    u32::from_be_bytes(want.data[at..at + 4].try_into().expect("prefix")) as usize;
                assert_eq!(
                    *nal,
                    &want.data[at + 4..at + 4 + nal.len()],
                    "{scheme} sample {index}: a readable byte is a clear byte"
                );
                hidden += length - nal.len();
                at += 4 + length;
            }
            assert!(
                have.data != want.data,
                "{scheme} sample {index} is encrypted"
            );
        }
        assert!(hidden > 0, "{scheme}: some slice bytes are hidden");
    }
}

const ROLL_KID: [u8; 16] = [
    0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0x01,
];
const ROLL_KEY: [u8; 16] = [
    0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0x02,
];

/// Shapes beyond the plain one: an 8-byte IV and two `pssh` boxes from Bento4,
/// and from GPAC a constant IV, and key rotation through `seig` groups (every
/// seventh sample takes the next of two keys) in a progressive file (`gpprog-`,
/// `seig` in the `stbl`) and a fragmented one (`gp-`, in each `traf`).
#[test]
fn constant_iv_rotation_8_byte_iv_and_pssh_files_decrypt_to_the_clear_clip() {
    let clear = samples(&demux("src-avc.mp4"));
    let keys = || {
        KeyMap::new()
            .with_key(KID, KEY)
            .with_key(ROLL_KID, ROLL_KEY)
    };
    for name in [
        "b4-cenc-iv8-avc.mp4",
        "b4-cenc-pssh-avc.mp4",
        "gp-cbcs-constiv-avc.mp4",
        "gpprog-cbcs-constiv-avc.mp4",
        "gp-cenc-roll-avc.mp4",
        "gpprog-cenc-roll-avc.mp4",
        "gp-cbcs-constiv-roll-avc.mp4",
        "gpprog-cbcs-constiv-roll-avc.mp4",
    ] {
        let protected = demux(name);
        assert!(
            protected.damages.is_empty(),
            "{name}: {:?}",
            protected.damages
        );
        let plain = decrypt(&protected, keys()).unwrap_or_else(|e| panic!("{name}: {e}"));
        let got = samples(&plain);
        assert_eq!(got.len(), clear.len(), "{name}");
        for (index, (have, want)) in got.iter().zip(&clear).enumerate() {
            assert!(
                have == want,
                "{name}: sample {index} differs from the clear clip"
            );
        }
    }
}
