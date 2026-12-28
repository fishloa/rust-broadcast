//! The four CENC protection schemes against files written by Bento4
//! `mp4encrypt` 1.6, GPAC `gpac cecrypt` 26.07 and FFmpeg 8.1, and against
//! MPEG's file-format conformance files.
//!
//! The tool-written files live in `fixtures/mp4/cenc-interop/` (command lines
//! and tool versions in its `PROVENANCE.md`); each decrypts, through
//! `CencDecryptStage`, to exactly the samples of the clear clip it was made
//! from. Evidence table: `private/specs-verified/de-facto/isobmff/cenc.md`.
#![cfg(feature = "std")]

use broadcast_bitstream::vp9::{SuperframeIndex, Vp9Limits};
use broadcast_core::cenc::CencScheme;
use broadcast_core::stage::{Instant, Stage};
use std::process::Command;
use test_fixtures::process::{output_bounded, require_tool, require_tool_lenient, tool};
use test_harness::collect::{CollectMode, Collected, media_from_mp4};
use transmux::cenc_decrypt::{CencDecryptStage, KeyMap};
use transmux::cenc_segment::protect_init_segment;
use transmux::mux_stage::MuxInput;
use transmux::{CencEncryptStage, EncryptConfig, IvGen, SubsamplePolicy};

const DIR: &str = "mp4/cenc-interop";
const KID: [u8; 16] = [
    0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0x00,
];
const KEY: [u8; 16] = [
    0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
];

fn private_demux(rel: &str) -> Option<Collected> {
    let Some(path) = test_fixtures::private(rel) else {
        if test_fixtures::private_root().is_some() {
            panic!("private/fixtures/{rel} is missing from the pinned checkout");
        }
        eprintln!("skipping {rel}: private fixtures are not checked out");
        return None;
    };
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    Some(
        media_from_mp4(bytes.as_slice(), CollectMode::Seekable)
            .unwrap_or_else(|e| panic!("{rel}: {e}")),
    )
}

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

fn config_with_iv(
    scheme: CencScheme,
    video: bool,
    av1: bool,
    vp9: bool,
    iv: IvGen,
) -> EncryptConfig {
    let av1_defined = av1 && matches!(scheme, CencScheme::Cenc | CencScheme::Cbcs);
    let vp9_defined = vp9 && matches!(scheme, CencScheme::Cenc | CencScheme::Cbcs);
    let policy = if video && (!av1 || av1_defined) && (!vp9 || vp9_defined) {
        SubsamplePolicy::Video
    } else {
        SubsamplePolicy::WholeSample
    };
    let iv = match (scheme, &iv) {
        (CencScheme::Cbcs, IvGen::Counter { .. }) => IvGen::Constant(CONSTANT_IV),
        _ => iv,
    };
    let cfg = EncryptConfig::new(scheme, KID, policy, iv)
        .with_av1_limits(test_harness::limits::av1())
        .with_vp9_limits(Vp9Limits::for_profile(broadcast_core::Profile::Headend));
    let pattern = if video { (1, 9) } else { (1, 0) };
    match scheme {
        CencScheme::Cbcs => cfg
            .with_pattern(pattern)
            .with_constant_iv_senc(transmux::ConstantIvSenc::Omit),
        CencScheme::Cens => cfg.with_pattern(pattern),
        _ => cfg,
    }
}

fn config(scheme: CencScheme, video: bool, av1: bool, vp9: bool) -> EncryptConfig {
    config_with_iv(scheme, video, av1, vp9, IvGen::Counter { base: 0 })
}

fn encrypt_media_to_file(
    clear: &Collected,
    scheme: CencScheme,
    video: bool,
    av1: bool,
    vp9: bool,
    path: &std::path::Path,
) {
    let mut stage = CencEncryptStage::new(KEY, config(scheme, video, av1, vp9)).expect("config");
    let mut media = crate::cenc_support::run(&mut stage, clear).expect("encrypt");
    let track_id = media.tracks[0].spec.track_id;
    let protection = media.tracks[0].spec.protection.clone().expect("protection");
    let raw = crate::cmaf::package(&media).expect("package");
    let bytes = protect_init_segment(&raw, track_id, &protection, &test_harness::isobmff_limits())
        .expect("protect init");
    std::fs::write(path, bytes).expect("write");
    media.tracks.clear();
}

fn encrypt_to_file(codec: &str, scheme: CencScheme, path: &std::path::Path) {
    let clear = demux(&format!("src-{codec}.mp4"));
    let video = matches!(codec, "avc" | "hevc" | "av1" | "vp9");
    encrypt_media_to_file(&clear, scheme, video, codec == "av1", codec == "vp9", path);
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
    let b4 = require_tool_lenient("mp4decrypt", "--version", "REQUIRE_MP4BOX");
    let gp = require_tool("MP4Box", "-version", "REQUIRE_MP4BOX");
    let ff = require_tool("ffmpeg", "-version", "REQUIRE_FFMPEG");
    if !(b4 || gp || ff) {
        return;
    }
    let dir = test_fixtures::process::scratch_dir("cenc_tool_live");
    let key_arg = format!("{}:{}", hex(&KID), hex(&KEY));
    for scheme in [
        CencScheme::Cenc,
        CencScheme::Cens,
        CencScheme::Cbc1,
        CencScheme::Cbcs,
    ] {
        for codec in ["avc", "hevc", "av1", "vp9", "aac", "ac3"] {
            if codec == "vp9" && !matches!(scheme, CencScheme::Cenc | CencScheme::Cbcs) {
                continue;
            }
            if codec == "av1"
                && !matches!(
                    scheme,
                    CencScheme::Cenc | CencScheme::Cbc1 | CencScheme::Cbcs
                )
            {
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
                && !(scheme == CencScheme::Cens && matches!(codec, "avc" | "hevc" | "av1" | "vp9"))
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
                    gpac_drm(scheme, matches!(codec, "avc" | "hevc" | "av1" | "vp9")),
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
}

/// GPAC 26.07 is the oracle for AV1 subsample maps: its files carry the
/// binding's per-tile clear/protected ranges, which our encryptor must match
/// for every sample, not only for the first one.
fn subsample_map(sample: &transmux::ir::Sample) -> Vec<(u16, u32)> {
    sample
        .protection
        .as_ref()
        .expect("protected sample")
        .subsamples
        .iter()
        .map(|entry| (entry.bytes_of_clear_data, entry.bytes_of_protected_data))
        .collect()
}

/// The constant IV read from GPAC's `gp-cbcs-av1.mp4` `tenc`; the decrypt
/// coverage below uses the suite's own IV, so only this byte-exact comparison
/// needs to use the oracle's.
const GPAC_CBCS_CONSTANT_IV: [u8; 16] = [
    0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef,
];

#[test]
fn av1_subsample_map_equals_gpac() {
    let clear = demux("src-av1.mp4");
    for scheme in [CencScheme::Cenc, CencScheme::Cbcs] {
        let oracle = demux(&format!("gp-{}-av1.mp4", scheme.name()));
        let cfg = if scheme == CencScheme::Cbcs {
            config_with_iv(
                scheme,
                true,
                true,
                false,
                IvGen::Constant(GPAC_CBCS_CONSTANT_IV),
            )
        } else {
            config(scheme, true, true, false)
        };
        let mut stage = CencEncryptStage::new(KEY, cfg).expect("config");
        let ours = crate::cenc_support::run(&mut stage, &clear).expect("encrypt");
        assert_eq!(ours.tracks[0].samples.len(), oracle.tracks[0].samples.len());
        for (index, (have, want)) in ours.tracks[0]
            .samples
            .iter()
            .zip(&oracle.tracks[0].samples)
            .enumerate()
        {
            assert_eq!(
                subsample_map(have),
                subsample_map(want),
                "{scheme} sample {index}"
            );
        }
        if scheme == CencScheme::Cbcs {
            for (index, (have, want)) in ours.tracks[0]
                .samples
                .iter()
                .zip(&oracle.tracks[0].samples)
                .enumerate()
            {
                assert_eq!(
                    ours.tracks[0]
                        .spec
                        .protection
                        .as_ref()
                        .unwrap()
                        .tenc
                        .default_constant_iv,
                    oracle.tracks[0]
                        .spec
                        .protection
                        .as_ref()
                        .unwrap()
                        .tenc
                        .default_constant_iv,
                    "the constant IV must match before comparing ciphertext"
                );
                assert_eq!(
                    have.data, want.data,
                    "{scheme} sample {index} ciphertext (same key and constant IV)"
                );
            }
        }
    }
}

/// The AV1 ISOBMFF binding (v1.3.0, private/specs/aom_av1_isobmff_binding.html,
/// section 4.1) defines only `cenc` and `cbcs` subsample maps. `cens` and
/// `cbc1` refuse `SubsamplePolicy::Video` rather than write a whole-sample map
/// under that name.
#[test]
fn av1_under_undefined_schemes_is_refused() {
    let clear = demux("src-av1.mp4");
    for scheme in [CencScheme::Cens, CencScheme::Cbc1] {
        let mut stage = CencEncryptStage::new(
            KEY,
            EncryptConfig::new(
                scheme,
                KID,
                SubsamplePolicy::Video,
                IvGen::Counter { base: 0 },
            ),
        )
        .expect("config");
        let err = crate::cenc_support::run(&mut stage, &clear).expect_err("refused");
        assert!(
            matches!(err, transmux::Error::InvalidInput(_)),
            "{scheme}: {err:?}"
        );
    }
}

/// The four-tile fixture carries several frames in one temporal unit; the
/// frame tracker must be threaded across all samples and reset between them.
#[test]
fn av1_tiles_subsample_map_equals_gpac() {
    let clear = demux("src-av1-tiles.mp4");
    for scheme in [CencScheme::Cenc, CencScheme::Cbcs] {
        let oracle = demux(&format!("gp-{}-av1-tiles.mp4", scheme.name()));
        let cfg = if scheme == CencScheme::Cbcs {
            config_with_iv(
                scheme,
                true,
                true,
                false,
                IvGen::Constant(GPAC_CBCS_CONSTANT_IV),
            )
        } else {
            config(scheme, true, true, false)
        };
        let mut stage = CencEncryptStage::new(KEY, cfg).expect("config");
        let ours = crate::cenc_support::run(&mut stage, &clear).expect("encrypt");
        assert_eq!(ours.tracks[0].samples.len(), oracle.tracks[0].samples.len());
        for (index, (have, want)) in ours.tracks[0]
            .samples
            .iter()
            .zip(&oracle.tracks[0].samples)
            .enumerate()
        {
            assert_eq!(
                subsample_map(have),
                subsample_map(want),
                "{scheme} tiles sample {index}"
            );
        }
    }
}

/// Truncating the last tile group of a frame leaves that frame open. The
/// next sample must not inherit it, and must still match GPAC's map.
#[test]
fn av1_svc_recovers_after_a_damaged_tile_group() {
    const CORRUPTED_SAMPLE: usize = 1;
    let Some(mut clear) = private_demux("video/av1/cenc/src-av1-svc-L1T2.mp4") else {
        return;
    };
    let Some(oracle) = private_demux("video/av1/cenc/gp-cenc-av1-svc-L1T2.mp4") else {
        return;
    };
    let limits = broadcast_bitstream::av1::Av1Limits::for_profile(broadcast_core::Profile::Headend);
    let cut = {
        let data = &clear.tracks[0].samples[CORRUPTED_SAMPLE].data;
        let obus =
            broadcast_bitstream::av1::walk_low_overhead(data, &limits, &mut Default::default());
        obus.iter()
            .rev()
            .find(|obu| obu.header().obu_type() == broadcast_bitstream::av1::ObuType::TileGroup)
            .expect("a tile group to damage")
            .offset()
            + 1
    };
    let sample = &mut clear.tracks[0].samples[CORRUPTED_SAMPLE];
    sample.data = sample.data.slice(..cut);

    let mut stage =
        CencEncryptStage::new(KEY, config(CencScheme::Cenc, true, true, false)).expect("config");
    let ours = crate::cenc_support::run(&mut stage, &clear).expect("encrypt");
    assert_eq!(ours.tracks[0].samples.len(), oracle.tracks[0].samples.len());
    assert!(
        ours.tracks[0].samples[CORRUPTED_SAMPLE]
            .protection
            .as_ref()
            .is_some_and(|p| p.subsamples.is_empty()),
        "the damaged sample stays whole-sample protected"
    );
    let damage = stage.take_damage().expect("AV1 damage");
    assert_eq!(
        damage.severity(),
        broadcast_core::damage::Severity::Degraded
    );
    assert!(
        damage.what().contains("AV1 tile data not located"),
        "{}",
        damage.what()
    );
    assert_eq!(stage.av1_unlocated_tiles(), 1);
    assert!(stage.take_damage().is_none());
    for (index, (have, want)) in ours.tracks[0]
        .samples
        .iter()
        .zip(&oracle.tracks[0].samples)
        .enumerate()
        .skip(CORRUPTED_SAMPLE + 1)
    {
        assert_eq!(
            subsample_map(have),
            subsample_map(want),
            "sample {index} after the damaged one"
        );
    }
}

/// An error inside the walk clears the open frame before returning, so a
/// caller can reuse the tracker without seeing the partial frame.
#[test]
fn av1_tile_map_error_clears_the_open_frame_immediately() {
    let Some(clear) = private_demux("video/av1/cenc/src-av1-svc-L1T2.mp4") else {
        return;
    };
    let limits = broadcast_bitstream::av1::Av1Limits::for_profile(broadcast_core::Profile::Headend);
    let config = match &clear.tracks[0].spec.config {
        transmux::CodecConfig::Av1 { config, .. } => config,
        other => panic!("av1C expected: {other:?}"),
    };
    let mut tracker = broadcast_bitstream::av1::FrameTracker::new();
    let seed = broadcast_bitstream::av1::walk_low_overhead(
        &config.config_obus,
        &limits,
        &mut Default::default(),
    );
    for obu in &seed {
        tracker.push(obu, &limits, &mut Default::default());
    }
    let data = &clear.tracks[0].samples[1].data;
    let obus = broadcast_bitstream::av1::walk_low_overhead(data, &limits, &mut Default::default());
    let cut = obus
        .iter()
        .rev()
        .find(|obu| obu.header().obu_type() == broadcast_bitstream::av1::ObuType::TileGroup)
        .expect("a tile group to damage")
        .offset()
        + 1;
    let damaged = data.slice(..cut);
    assert!(broadcast_bitstream::av1::tile_data_ranges(&damaged, &mut tracker, &limits).is_err());
    assert!(
        tracker.current().is_none(),
        "the partial frame was discarded"
    );
}

/// A sample can end with a frame still waiting for its last tile group
/// without any parse error; the next sample must still start clean.
#[test]
fn av1_svc_recovers_after_an_open_frame_in_the_previous_sample() {
    const CORRUPTED_SAMPLE: usize = 1;
    let Some(mut clear) = private_demux("video/av1/cenc/src-av1-svc-L1T2.mp4") else {
        return;
    };
    let Some(oracle) = private_demux("video/av1/cenc/gp-cenc-av1-svc-L1T2.mp4") else {
        return;
    };
    let limits = broadcast_bitstream::av1::Av1Limits::for_profile(broadcast_core::Profile::Headend);
    let cut = {
        let data = &clear.tracks[0].samples[CORRUPTED_SAMPLE].data;
        let obus =
            broadcast_bitstream::av1::walk_low_overhead(data, &limits, &mut Default::default());
        obus.iter()
            .rev()
            .find(|obu| obu.header().obu_type() == broadcast_bitstream::av1::ObuType::TileGroup)
            .expect("a tile group to drop")
            .offset()
    };
    clear.tracks[0].samples[CORRUPTED_SAMPLE].data =
        clear.tracks[0].samples[CORRUPTED_SAMPLE].data.slice(..cut);

    let mut stage =
        CencEncryptStage::new(KEY, config(CencScheme::Cenc, true, true, false)).expect("config");
    let ours = crate::cenc_support::run(&mut stage, &clear).expect("encrypt");
    assert_eq!(ours.tracks[0].samples.len(), oracle.tracks[0].samples.len());
    for (index, (have, want)) in ours.tracks[0]
        .samples
        .iter()
        .zip(&oracle.tracks[0].samples)
        .enumerate()
        .skip(CORRUPTED_SAMPLE + 1)
    {
        assert_eq!(
            subsample_map(have),
            subsample_map(want),
            "sample {index} after the open frame"
        );
    }
}

/// A track announcement replaces earlier state for the same id, so an
/// AV1 -> AVC change without TrackRemoved takes the NAL path.
#[test]
fn av1_reannouncement_without_removal_uses_the_nal_path() {
    let av1 = demux("src-av1.mp4");
    let avc = demux("src-avc.mp4");
    let track_id = av1.tracks[0].spec.track_id;
    let mut stage =
        CencEncryptStage::new(KEY, config(CencScheme::Cenc, true, true, false)).expect("config");
    stage
        .feed(
            MuxInput::Track(Box::new(av1.tracks[0].spec.clone())),
            Instant::ZERO,
        )
        .expect("av1 announcement");
    stage
        .feed(
            MuxInput::Sample {
                track: track_id,
                sample: av1.tracks[0].samples[0].clone(),
            },
            Instant::ZERO,
        )
        .expect("av1 sample");

    let mut avc_spec = avc.tracks[0].spec.clone();
    avc_spec.track_id = track_id;
    stage
        .feed(MuxInput::Track(Box::new(avc_spec)), Instant::ZERO)
        .expect("avc re-announcement");
    stage
        .feed(
            MuxInput::Sample {
                track: track_id,
                sample: avc.tracks[0].samples[0].clone(),
            },
            Instant::ZERO,
        )
        .expect("avc sample");
    while stage.poll().is_some() {}
    assert_eq!(stage.av1_unlocated_tiles(), 0);
    assert!(stage.take_damage().is_none());
}

/// Removing a track drops its AV1 frame tracker; re-announcing the same id
/// with AVC must take the NAL path, not the stale AV1 map.
#[test]
fn track_removal_drops_the_av1_tracker() {
    let av1 = demux("src-av1.mp4");
    let avc = demux("src-avc.mp4");
    let track_id = av1.tracks[0].spec.track_id;
    let mut stage =
        CencEncryptStage::new(KEY, config(CencScheme::Cenc, true, true, false)).expect("config");
    let av1_spec = av1.tracks[0].spec.clone();
    stage
        .feed(MuxInput::Track(Box::new(av1_spec.clone())), Instant::ZERO)
        .expect("av1 announcement");
    stage
        .feed(
            MuxInput::Sample {
                track: track_id,
                sample: av1.tracks[0].samples[0].clone(),
            },
            Instant::ZERO,
        )
        .expect("av1 sample");
    stage
        .feed(MuxInput::TrackRemoved { track: track_id }, Instant::ZERO)
        .expect("removal");

    let mut avc_spec = avc.tracks[0].spec.clone();
    avc_spec.track_id = track_id;
    stage
        .feed(MuxInput::Track(Box::new(avc_spec)), Instant::ZERO)
        .expect("avc re-announcement");
    stage
        .feed(
            MuxInput::Sample {
                track: track_id,
                sample: avc.tracks[0].samples[0].clone(),
            },
            Instant::ZERO,
        )
        .expect("avc sample");
    while stage.poll().is_some() {}
    assert_eq!(stage.av1_unlocated_tiles(), 0);
    assert!(stage.take_damage().is_none());
}

/// Binding §4 makes the cbcs block pattern a SHALL requirement for AV1.
#[test]
fn av1_cbcs_rejects_patterns_outside_the_binding() {
    let clear = demux("src-av1.mp4");
    let mut stage = CencEncryptStage::new(
        KEY,
        config(CencScheme::Cbcs, true, true, false).with_pattern((2, 8)),
    )
    .expect("config");
    let err = crate::cenc_support::run(&mut stage, &clear).expect_err("refused");
    let transmux::Error::InvalidInput(message) = &err else {
        panic!("{err:?}");
    };
    assert!(message.contains("1:9"), "{message}");
    for pattern in [(5, 5), (10, 0)] {
        let stage = CencEncryptStage::new(
            KEY,
            config(CencScheme::Cbcs, true, true, false).with_pattern(pattern),
        );
        assert!(stage.is_ok(), "{pattern:?}: {stage:?}");
    }
}

/// GPAC's maps of the frame-header plus separate-tile-group clip cover the
/// path an `OBU_FRAME` alone does not take.
#[test]
fn av1_svc_tile_groups_map_equals_gpac() {
    let Some(clear) = private_demux("video/av1/cenc/src-av1-svc-L1T2.mp4") else {
        return;
    };
    for scheme in [CencScheme::Cenc, CencScheme::Cbcs] {
        let Some(oracle) = private_demux(&format!(
            "video/av1/cenc/gp-{}-av1-svc-L1T2.mp4",
            scheme.name()
        )) else {
            return;
        };
        let mut stage =
            CencEncryptStage::new(KEY, config(scheme, true, true, false)).expect("config");
        let ours = crate::cenc_support::run(&mut stage, &clear).expect("encrypt");
        assert_eq!(ours.tracks[0].samples.len(), oracle.tracks[0].samples.len());
        for (index, (have, want)) in ours.tracks[0]
            .samples
            .iter()
            .zip(&oracle.tracks[0].samples)
            .enumerate()
        {
            assert_eq!(
                subsample_map(have),
                subsample_map(want),
                "{scheme} svc sample {index}"
            );
        }
    }
}

/// Shaka Packager is an independent encryptor; its published AV1 cenc maps
/// must agree with ours sample for sample.
#[test]
fn av1_shaka_packager_map_equals_ours() {
    for pair in [
        (
            "video/av1/cenc/bear-av1.mp4",
            "video/av1/cenc/bear-av1-cenc.mp4",
        ),
        (
            "video/av1/cenc/bear-av1-320x180-10bit.mp4",
            "video/av1/cenc/bear-av1-320x180-10bit-cenc.mp4",
        ),
    ] {
        let (Some(clear), Some(oracle)) = (private_demux(pair.0), private_demux(pair.1)) else {
            return;
        };
        let mut stage = CencEncryptStage::new(KEY, config(CencScheme::Cenc, true, true, false))
            .expect("config");
        let ours = crate::cenc_support::run(&mut stage, &clear).expect("encrypt");
        assert_eq!(ours.tracks[0].samples.len(), oracle.tracks[0].samples.len());
        for (index, (have, want)) in ours.tracks[0]
            .samples
            .iter()
            .zip(&oracle.tracks[0].samples)
            .enumerate()
        {
            assert_eq!(
                subsample_map(have),
                subsample_map(want),
                "{} sample {index}",
                pair.1
            );
        }
    }
}

/// The library chooses no bound for the AV1 tile-data walk: an AV1 `Video`
/// configuration without `with_av1_limits` is refused at track announcement.
#[test]
fn av1_video_without_caller_limits_is_refused() {
    let clear = demux("src-av1.mp4");
    for scheme in [CencScheme::Cenc, CencScheme::Cbcs] {
        let mut stage = CencEncryptStage::new(
            KEY,
            EncryptConfig::new(
                scheme,
                KID,
                SubsamplePolicy::Video,
                IvGen::Counter { base: 0 },
            ),
        )
        .expect("config");
        let err = crate::cenc_support::run(&mut stage, &clear).expect_err("refused");
        let transmux::Error::InvalidInput(message) = &err else {
            panic!("{scheme}: {err:?}");
        };
        assert!(message.contains("with_av1_limits"), "{scheme}: {message}");
    }
}

/// Whole-sample protection has no tile walk, so it needs no AV1 limits.
#[test]
fn av1_whole_sample_needs_no_limits_and_decrypts() {
    let clear = demux("src-av1.mp4");
    let mut stage = CencEncryptStage::new(
        KEY,
        EncryptConfig::new(
            CencScheme::Cenc,
            KID,
            SubsamplePolicy::WholeSample,
            IvGen::Counter { base: 0 },
        ),
    )
    .expect("config");
    let protected = crate::cenc_support::run(&mut stage, &clear).expect("encrypt");
    assert!(protected.tracks[0].samples.iter().all(|sample| {
        sample
            .protection
            .as_ref()
            .is_some_and(|p| p.subsamples.is_empty())
    }));
    let plain = decrypt(&protected, KeyMap::new().with_key(KID, KEY)).expect("decrypt");
    assert_eq!(samples(&plain), samples(&clear));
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
    let mut stage = CencEncryptStage::new(KEY, config(scheme, true, false, false)).expect("config");
    let protected = crate::cenc_support::run(&mut stage, &clear).expect("encrypt");
    (clear, protected)
}

/// Under `cenc`, `cens` and `cbcs` the slice header is clear (as Bento4 and
/// GPAC write it, #4688), so a reader of the protected file sees every slice
/// header without decrypting; under `cbc1`, where the tools differ, only the
/// NAL header is clear and the slice header is ciphertext. In every case a
/// readable byte is a clear byte and the payload is not.
#[test]
fn slice_headers_are_readable_before_decryption_except_under_cbc1() {
    let lengths = avc_slice_header_lengths(&demux("src-avc.mp4"));
    for scheme in [
        CencScheme::Cenc,
        CencScheme::Cens,
        CencScheme::Cbc1,
        CencScheme::Cbcs,
    ] {
        let (clear, protected) = encrypted_avc(scheme);
        let mut hidden = 0usize;
        let mut headers = 0usize;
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
            for (n, nal) in readable.nals.iter().enumerate() {
                let length =
                    u32::from_be_bytes(want.data[at..at + 4].try_into().expect("prefix")) as usize;
                assert_eq!(
                    *nal,
                    &want.data[at + 4..at + 4 + nal.len()],
                    "{scheme} sample {index}: a readable byte is a clear byte"
                );
                if let Some(slice) = lengths[index][n] {
                    if scheme == CencScheme::Cbc1 {
                        assert!(
                            nal.len() <= AVC_NAL_HEADER_LEN + BLOCK_REMAINDER_MAX,
                            "{scheme}: the NAL header and an alignment remainder only"
                        );
                    } else {
                        assert!(nal.len() >= slice, "{scheme}: slice header is readable");
                        headers += 1;
                    }
                }
                hidden += length - nal.len();
                at += 4 + length;
            }
            assert!(
                have.data != want.data,
                "{scheme} sample {index} is encrypted"
            );
        }
        assert!(hidden > 0, "{scheme}: some slice bytes are hidden");
        assert_eq!(headers > 0, scheme != CencScheme::Cbc1, "{scheme}");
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

struct NalShape {
    vcl: bool,
    length_clear: bool,
    header_clear: bool,
    whole_clear: bool,
    clear_prefix: usize,
    protected: usize,
}

fn nal_shapes(media: &Collected, hevc: bool) -> Vec<Vec<NalShape>> {
    let header_len = if hevc { 2 } else { 1 };
    media.tracks[0]
        .samples
        .iter()
        .map(|sample| {
            let mut mask = vec![false; sample.data.len()];
            let subsamples = sample
                .protection
                .as_deref()
                .map_or(&[][..], |p| p.subsamples.as_slice());
            if subsamples.is_empty() {
                mask.iter_mut().for_each(|m| *m = true);
            } else {
                let mut at = 0;
                for sub in subsamples {
                    at += usize::from(sub.bytes_of_clear_data);
                    let end = at + sub.bytes_of_protected_data as usize;
                    mask[at..end].iter_mut().for_each(|m| *m = true);
                    at = end;
                }
            }
            let mut shapes = Vec::new();
            let mut at = 0;
            while at + 4 <= sample.data.len() {
                let len = u32::from_be_bytes(sample.data[at..at + 4].try_into().expect("length"))
                    as usize;
                let (start, end) = (at + 4, at + 4 + len);
                let first = sample.data[start];
                let (ty, vcl) = if hevc {
                    let ty = (first >> 1) & 0x3f;
                    (ty, ty < 32)
                } else {
                    let ty = first & 0x1f;
                    (ty, (1..=5).contains(&ty))
                };
                let _ = ty;
                let nal = &mask[start..end];
                shapes.push(NalShape {
                    vcl,
                    length_clear: mask[at..start].iter().all(|m| !m),
                    header_clear: nal[..header_len].iter().all(|m| !m),
                    whole_clear: nal.iter().all(|m| !m),
                    clear_prefix: nal.iter().take_while(|m| !**m).count(),
                    protected: nal.iter().filter(|m| **m).count(),
                });
                at = end;
            }
            shapes
        })
        .collect()
}

fn our_shapes(codec: &str, scheme: CencScheme) -> Vec<Vec<NalShape>> {
    let clear = demux(&format!("src-{codec}.mp4"));
    let mut stage = CencEncryptStage::new(KEY, config(scheme, true, false, false)).expect("config");
    let media = crate::cenc_support::run(&mut stage, &clear).expect("encrypt");
    nal_shapes(&media, codec == "hevc")
}

const NON_VCL_CLEAR_SCHEMES: [CencScheme; 3] =
    [CencScheme::Cenc, CencScheme::Cens, CencScheme::Cbcs];

/// What every compared tool agrees on, whatever the scheme: the NAL length
/// field is clear, and the encryptor leaves clear nothing the tool protects
/// (Bento4's `cbc1` on HEVC counts its block-aligned range back from the NAL
/// end into the second header byte; such a NAL is not compared byte for byte). `tool_clears_non_vcl` and `ours_clears_non_vcl` are the
/// recorded behaviours of each side for this scheme.
fn assert_agrees(
    label: &str,
    ours: &[Vec<NalShape>],
    theirs: &[Vec<NalShape>],
    tool_clears_non_vcl: bool,
    ours_clears_non_vcl: bool,
) -> usize {
    assert_eq!(ours.len(), theirs.len(), "{label}: sample count");
    let mut non_vcl = 0usize;
    for (index, (mine, tool)) in ours.iter().zip(theirs).enumerate() {
        assert_eq!(mine.len(), tool.len(), "{label}: sample {index} NAL count");
        for (nal, (m, t)) in mine.iter().zip(tool).enumerate() {
            let who = format!("{label}: sample {index} NAL {nal}");
            assert_eq!(m.vcl, t.vcl, "{who}");
            assert!(
                m.length_clear && t.length_clear,
                "{who}: length field clear"
            );
            assert!(m.header_clear, "{who}: our NAL header is clear");
            if m.vcl {
                let counted_back_from_the_nal_end = !t.header_clear;
                assert!(
                    counted_back_from_the_nal_end || t.clear_prefix >= m.clear_prefix,
                    "{who}: we clear {} bytes, the tool {}",
                    m.clear_prefix,
                    t.clear_prefix
                );
                assert!(
                    t.protected > 0 && m.protected > 0,
                    "{who}: slice data protected"
                );
            } else {
                non_vcl += 1;
                assert_eq!(t.whole_clear, tool_clears_non_vcl, "{who}: tool non-VCL");
                assert_eq!(m.whole_clear, ours_clears_non_vcl, "{who}: our non-VCL");
            }
        }
    }
    non_vcl
}

/// Committed tool output against our map for the same clip: GPAC leaves
/// non-VCL NAL units clear under every scheme, Bento4 under all but `cbc1`;
/// we do under `cenc`, `cens` and `cbcs`, where both tools agree (the
/// `cbc1` disagreement is recorded in the evidence note and not followed).
#[test]
fn our_subsample_map_agrees_with_the_committed_tool_files() {
    for codec in ["avc", "hevc"] {
        for scheme in [
            CencScheme::Cenc,
            CencScheme::Cens,
            CencScheme::Cbc1,
            CencScheme::Cbcs,
        ] {
            let ours = our_shapes(codec, scheme);
            let ours_clears = NON_VCL_CLEAR_SCHEMES.contains(&scheme);
            for (prefix, tool_clears) in [("b4", ours_clears), ("gp", true)] {
                let name = format!("{prefix}-{}-{codec}.mp4", scheme.name());
                let theirs = nal_shapes(&demux(&name), codec == "hevc");
                let non_vcl = assert_agrees(&name, &ours, &theirs, tool_clears, ours_clears);
                assert!(
                    non_vcl > 0 || codec == "hevc",
                    "{name}: the AVC clip carries an SEI NAL unit"
                );
            }
        }
    }
}

/// FFmpeg leaves one byte of the NAL header clear and protects non-VCL NAL
/// units; recorded as a disagreement, not followed.
#[test]
fn ffmpeg_protects_non_vcl_nal_units_and_clears_one_header_byte() {
    for codec in ["avc", "hevc"] {
        let theirs = nal_shapes(&demux(&format!("ff-cenc-{codec}.mp4")), codec == "hevc");
        let mut non_vcl = 0usize;
        for sample in &theirs {
            for nal in sample {
                assert!(nal.length_clear && nal.clear_prefix == 1, "{codec}");
                if !nal.vcl {
                    non_vcl += 1;
                    assert!(!nal.whole_clear, "{codec}: FFmpeg protects non-VCL");
                }
            }
        }
        assert!(non_vcl > 0 || codec == "hevc");
    }
}

/// Where Bento4 and GPAC both clear the slice header (`cbcs`), their maps
/// are the same bytes: the clear run after the length field is the NAL header
/// and the slice header, nothing more.
#[test]
fn bento4_and_gpac_write_the_same_cbcs_map() {
    for codec in ["avc", "hevc"] {
        let b4 = nal_shapes(&demux(&format!("b4-cbcs-{codec}.mp4")), codec == "hevc");
        let gp = nal_shapes(&demux(&format!("gp-cbcs-{codec}.mp4")), codec == "hevc");
        for (sample, (a, b)) in b4.iter().zip(&gp).enumerate() {
            for (nal, (x, y)) in a.iter().zip(b).enumerate() {
                assert_eq!(
                    (x.clear_prefix, x.protected, x.whole_clear),
                    (y.clear_prefix, y.protected, y.whole_clear),
                    "{codec} sample {sample} NAL {nal}"
                );
            }
        }
    }
}

const CONFORMANCE_HEVC: [(&str, CencScheme); 4] = [
    ("video_cenc_64iv.mp4", CencScheme::Cenc),
    ("video_cens_64iv.mp4", CencScheme::Cens),
    ("video_cbc1.mp4", CencScheme::Cbc1),
    ("video_cbcs.mp4", CencScheme::Cbcs),
];

/// MPEG's conformance files (GPAC-authored HEVC): non-VCL NAL units wholly
/// clear, the length field and NAL header clear, slice data protected.
#[test]
fn the_conformance_files_leave_non_vcl_nal_units_clear() {
    let Some(root) = test_fixtures::conformance("transmux cenc_tool_fixtures clear map") else {
        return;
    };
    for (file, scheme) in CONFORMANCE_HEVC {
        let path = root
            .join("data/file_features/under_consideration/cenc")
            .join(file);
        let bytes = std::fs::read(&path).expect("conformance file");
        let media = media_from_mp4(bytes.as_slice(), CollectMode::Seekable).expect("demux");
        assert_eq!(media.tracks[0].spec.config.name(), "HEVC", "{file}");
        let mut non_vcl = 0usize;
        for sample in nal_shapes(&media, true) {
            for nal in sample {
                assert!(nal.length_clear && nal.header_clear, "{file} ({scheme:?})");
                if nal.vcl {
                    assert!(nal.protected > 0, "{file}: slice data protected");
                } else {
                    non_vcl += 1;
                    assert!(nal.whole_clear, "{file}: non-VCL wholly clear");
                }
            }
        }
        assert!(non_vcl > 0, "{file}");
    }
}

/// The slice segment header sits in the clear in MPEG's conformance files, so
/// its length is read from the protected sample itself: it is the clear run
/// under `cbcs`, and the clear run less an alignment remainder of at most 15
/// bytes under `cenc`, `cens` and `cbc1`.
#[test]
fn the_conformance_files_clear_run_is_the_slice_segment_header() {
    let Some(root) = test_fixtures::conformance("transmux cenc_tool_fixtures slice header") else {
        return;
    };
    let mut compared = 0usize;
    for (file, scheme) in CONFORMANCE_HEVC {
        let path = root
            .join("data/file_features/under_consideration/cenc")
            .join(file);
        let bytes = std::fs::read(&path).expect("conformance file");
        let media = media_from_mp4(bytes.as_slice(), CollectMode::Seekable).expect("demux");
        let lengths = hevc_slice_header_lengths(&media);
        let shapes = nal_shapes(&media, true);
        for (s, (mine, tool)) in lengths.iter().zip(&shapes).enumerate() {
            for (n, (len, shape)) in mine.iter().zip(tool).enumerate() {
                let Some(len) = len else { continue };
                let who = format!("{file} ({scheme:?}) sample {s} NAL {n}");
                if scheme == CencScheme::Cbcs {
                    assert_eq!(*len, shape.clear_prefix, "{who}");
                } else {
                    let remainder = shape.clear_prefix.checked_sub(*len);
                    assert!(
                        remainder.is_some_and(|r| r < BLOCK_REMAINDER_MAX + 1),
                        "{who}: clear {} slice header {len}",
                        shape.clear_prefix
                    );
                }
                compared += 1;
            }
        }
    }
    assert!(compared > 0);
}

/// The comparison again, against the tools run now over the clear clip: the
/// committed files are what the tools write today.
#[test]
fn our_subsample_map_agrees_with_bento4_and_gpac_run_now() {
    let b4 = require_tool_lenient("mp4encrypt", "--version", "REQUIRE_MP4ENCRYPT");
    let gp = require_tool("gpac", "-h", "REQUIRE_GPAC");
    if !(b4 || gp) {
        return;
    }
    let dir = test_fixtures::process::scratch_dir("cenc_clear_map_live");
    for codec in ["avc", "hevc"] {
        let source = test_fixtures::root()
            .join(DIR)
            .join(format!("src-{codec}.mp4"));
        for scheme in [CencScheme::Cenc, CencScheme::Cens, CencScheme::Cbcs] {
            let ours = our_shapes(codec, scheme);
            if b4 {
                let output = dir.join(format!("b4-{}-{codec}.mp4", scheme.name()));
                let method = format!("MPEG-{}", scheme.name().to_uppercase());
                run_tool(
                    Command::new(tool("mp4encrypt"))
                        .args(["--method", &method, "--key"])
                        .arg(format!("1:{}:0123456789abcdef", hex(&KEY)))
                        .arg("--property")
                        .arg(format!("1:KID:{}", hex(&KID)))
                        .arg(&source)
                        .arg(&output),
                    "mp4encrypt",
                );
                let bytes = std::fs::read(&output).expect("read");
                let media = media_from_mp4(bytes.as_slice(), CollectMode::Seekable).expect("demux");
                let theirs = nal_shapes(&media, codec == "hevc");
                let non_vcl = assert_agrees(
                    &format!("live b4 {}-{codec}", scheme.name()),
                    &ours,
                    &theirs,
                    true,
                    true,
                );
                assert!(non_vcl > 0 || codec == "hevc");
            }
            if gp {
                let drm = dir.join("drm.xml");
                std::fs::write(&drm, gpac_drm(scheme, true)).expect("drm");
                let output = dir.join(format!("gp-{}-{codec}.mp4", scheme.name()));
                run_tool(
                    Command::new(tool("gpac"))
                        .arg("-i")
                        .arg(&source)
                        .arg(format!("cecrypt:cfile={}", drm.display()))
                        .arg("-o")
                        .arg(format!("{}:frag:cdur=0.5", output.display())),
                    "gpac cecrypt",
                );
                let bytes = std::fs::read(&output).expect("read");
                let media = media_from_mp4(bytes.as_slice(), CollectMode::Seekable).expect("demux");
                let theirs = nal_shapes(&media, codec == "hevc");
                let non_vcl = assert_agrees(
                    &format!("live gp {}-{codec}", scheme.name()),
                    &ours,
                    &theirs,
                    true,
                    true,
                );
                assert!(non_vcl > 0 || codec == "hevc");
            }
        }
    }
}

const MANY_SLICES: usize = 60;
const SLICE_PAYLOAD: usize = 30;
const SAIZ_VERSION_OFFSET: usize = 4;
const SAIZ_VERSION_16_BIT: u8 = 1;

/// A sample of many slices carries more than 255 bytes of auxiliary
/// information, which `saiz` states in its 16-bit form (ISO/IEC 14496-12:2026
/// §8.7.8.2); the packaged file decrypts to the clear sample.
#[test]
fn a_sample_of_many_slices_is_packaged_with_a_16_bit_saiz_and_decrypts() {
    let mut clear = demux("src-avc.mp4");
    clear.tracks[0].samples.truncate(1);
    let mut data = Vec::new();
    for slice in 0..MANY_SLICES {
        let mut nal = vec![0x21u8, slice as u8];
        nal.resize(SLICE_PAYLOAD, slice as u8);
        data.extend_from_slice(&u32::try_from(nal.len()).expect("length").to_be_bytes());
        data.extend_from_slice(&nal);
    }
    clear.tracks[0].samples[0].data = bytes::Bytes::from(data.clone());
    let mut stage =
        CencEncryptStage::new(KEY, config(CencScheme::Cenc, true, false, false)).expect("config");
    let media = crate::cenc_support::run(&mut stage, &clear).expect("encrypt");
    let subsamples = &media.tracks[0].samples[0]
        .protection
        .as_deref()
        .expect("protected")
        .subsamples;
    assert_eq!(subsamples.len(), MANY_SLICES);
    let track_id = media.tracks[0].spec.track_id;
    let protection = media.tracks[0].spec.protection.clone().expect("protection");
    let raw = crate::cmaf::package(&media).expect("package");
    let file = protect_init_segment(&raw, track_id, &protection, &test_harness::isobmff_limits())
        .expect("protect init");
    let saiz = file.windows(4).position(|w| w == b"saiz").expect("saiz");
    assert_eq!(file[saiz + SAIZ_VERSION_OFFSET], SAIZ_VERSION_16_BIT);
    let packaged = demux_bytes(&file);
    let keys = KeyMap::new().with_key(KID, KEY);
    let clear_again = decrypt(&packaged, keys).expect("decrypt");
    assert!(clear_again.tracks[0].samples[0].data.as_ref() == data.as_slice());
}

fn demux_bytes(bytes: &[u8]) -> Collected {
    media_from_mp4(bytes, CollectMode::Seekable).expect("demux")
}

const CARRY_IV: &str = "0123456789abcdeffffffffffffffff0";

/// GPAC `cecrypt` with a 16-byte `cenc` IV whose low half is `...f0`, so the
/// first sample's counter crosses the low 64 bits: our decryption, which
/// carries into the upper 64 bits, gives the clear clip back for every
/// sample. One tool only (Bento4 ignores the low half of a 128-bit IV,
/// FFmpeg takes none): recorded as SINGLE in the evidence note.
#[test]
fn a_16_byte_cenc_iv_carries_into_its_upper_half_as_gpac_writes_it() {
    if !require_tool("gpac", "-h", "REQUIRE_GPAC") {
        return;
    }
    let dir = test_fixtures::process::scratch_dir("cenc_iv_carry");
    let source = test_fixtures::root().join(DIR).join("src-avc.mp4");
    let drm = dir.join("drm.xml");
    std::fs::write(
        &drm,
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<GPACDRM type=\"CENC AES-CTR\">\n\
             <CrypTrack trackID=\"1\" IsEncrypted=\"1\" IV_size=\"16\" first_IV=\"0x{CARRY_IV}\" saiSavedBox=\"senc\">\n\
             <key KID=\"0x{}\" value=\"0x{}\"/>\n</CrypTrack>\n</GPACDRM>\n",
            hex(&KID),
            hex(&KEY),
        ),
    )
    .expect("drm");
    let output = dir.join("carry.mp4");
    run_tool(
        Command::new(tool("gpac"))
            .arg("-i")
            .arg(&source)
            .arg(format!("cecrypt:cfile={}", drm.display()))
            .arg("-o")
            .arg(format!("{}:frag:cdur=0.5", output.display())),
        "gpac cecrypt",
    );
    let bytes = std::fs::read(&output).expect("read");
    let protected = media_from_mp4(bytes.as_slice(), CollectMode::Seekable).expect("demux");
    let first = protected.tracks[0].samples[0]
        .protection
        .as_deref()
        .expect("protected");
    assert_eq!(first.iv.len(), 16);
    assert_eq!(hex_of(&first.iv), CARRY_IV);
    let clear = samples(&demux("src-avc.mp4"));
    let out = decrypt(&protected, KeyMap::new().with_key(KID, KEY)).expect("decrypt");
    assert!(samples(&out) == clear);
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

const SLICE_HEADER_DIR: &str = "mp4/avc-slice-headers";
const SLICE_HEADER_CLIPS: [&str; 7] = [
    "cavlc-p",
    "cabac-b-weightp",
    "cabac-slices",
    "cabac-mbaff",
    "cabac-gray",
    "cabac-444",
    "cavlc-b-weightp",
];

fn demux_slice_clip(name: &str) -> Collected {
    let bytes = test_fixtures::read(&format!("{SLICE_HEADER_DIR}/{name}.mp4"));
    media_from_mp4(bytes.as_slice(), CollectMode::Seekable)
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn avc_param_sets(media: &Collected) -> broadcast_bitstream::slice_header::AvcParamSets {
    let mut sets = broadcast_bitstream::slice_header::AvcParamSets::new();
    let transmux::CodecConfig::Avc { config, .. } = &media.tracks[0].spec.config else {
        panic!("not an AVC track");
    };
    for nal in config
        .config
        .sps
        .iter()
        .map(|n| n.get())
        .chain(config.config.pps.iter().map(|n| n.get()))
    {
        sets.observe_nal(nal);
    }
    sets
}

const AVC_NAL_HEADER_LEN: usize = 1;
const BLOCK_REMAINDER_MAX: usize = 15;
const SLICE_HEADER_WINDOW: usize = 1 << 16;

fn avc_slice_header_lengths(media: &Collected) -> Vec<Vec<Option<usize>>> {
    let sets = avc_param_sets(media);
    media.tracks[0]
        .samples
        .iter()
        .map(|sample| {
            broadcast_bitstream::annexb::iter_length_prefixed_nals(&sample.data)
                .expect("length-prefixed")
                .into_iter()
                .map(|nal| {
                    let ty = nal[0] & 0x1f;
                    (1..=5).contains(&ty).then(|| {
                        sets.slice_header_len(nal, SLICE_HEADER_WINDOW, &mut Vec::new())
                            .expect("slice header")
                            .nal_bytes()
                    })
                })
                .collect()
        })
        .collect()
}

fn assert_header_lengths_are_the_clear_runs(
    label: &str,
    clip: &str,
    theirs: &[Vec<NalShape>],
) -> usize {
    let lengths = avc_slice_header_lengths(&demux_slice_clip(clip));
    assert_eq!(lengths.len(), theirs.len(), "{label}: sample count");
    let mut compared = 0usize;
    for (s, (mine, tool)) in lengths.iter().zip(theirs).enumerate() {
        for (n, (len, shape)) in mine.iter().zip(tool).enumerate() {
            if let Some(len) = len {
                assert_eq!(*len, shape.clear_prefix, "{label}: sample {s} NAL {n}");
                compared += 1;
            }
        }
    }
    compared
}

/// The slice-header length of every VCL NAL unit of the committed AVC clips
/// (CAVLC and CABAC; P, B and I slices; weighted prediction; reference list
/// modification; adaptive reference picture marking; MBAFF; several slices per
/// picture; monochrome and 4:4:4) is the clear run, after the NAL length
/// field, that Bento4 and GPAC both write under `cbcs`.
#[test]
fn avc_slice_header_length_is_the_clear_run_both_tools_write_under_cbcs() {
    let mut compared = 0usize;
    for clip in SLICE_HEADER_CLIPS {
        for prefix in ["b4", "gp"] {
            let theirs = nal_shapes(&demux_slice_clip(&format!("{prefix}-cbcs-{clip}")), false);
            compared += assert_header_lengths_are_the_clear_runs(
                &format!("{prefix} {clip}"),
                clip,
                &theirs,
            );
        }
    }
    assert!(compared > 400, "{compared} slice headers compared");
}
fn subsample_lists(media: &Collected) -> Vec<Vec<(u16, u32)>> {
    media.tracks[0]
        .samples
        .iter()
        .map(|sample| {
            sample.protection.as_deref().map_or(Vec::new(), |p| {
                p.subsamples
                    .iter()
                    .map(|s| (s.bytes_of_clear_data, s.bytes_of_protected_data))
                    .collect()
            })
        })
        .collect()
}

fn encrypted_with_ours(clear: &Collected, scheme: CencScheme) -> Collected {
    let mut stage = CencEncryptStage::new(KEY, config(scheme, true, false, false)).expect("config");
    crate::cenc_support::run(&mut stage, clear).expect("encrypt")
}

/// The map this encryptor writes is, entry for entry, the one Bento4 and GPAC
/// write under `cbcs`, and the one GPAC writes under `cenc` and `cens`
/// (Bento4 clears a larger run there; recorded in the evidence note).
#[test]
fn our_avc_subsample_map_is_the_tools_map_byte_for_byte() {
    let mut compared = 0usize;
    let mut clips: Vec<(String, Collected, String)> = vec![(
        "cenc-interop".to_owned(),
        demux("src-avc.mp4"),
        format!("{DIR}/"),
    )];
    for clip in SLICE_HEADER_CLIPS {
        clips.push((
            clip.to_owned(),
            demux_slice_clip(clip),
            format!("{SLICE_HEADER_DIR}/"),
        ));
    }
    for (name, clear, _) in &clips {
        let load = |tool: &str, scheme: &str| {
            if name == "cenc-interop" {
                demux(&format!("{tool}-{scheme}-avc.mp4"))
            } else {
                demux_slice_clip(&format!("{tool}-{scheme}-{name}"))
            }
        };
        for (scheme, tools) in [
            (CencScheme::Cbcs, &["b4", "gp"][..]),
            (CencScheme::Cenc, &["gp"][..]),
            (CencScheme::Cens, &["gp"][..]),
        ] {
            if name != "cenc-interop" && scheme != CencScheme::Cbcs {
                continue;
            }
            let ours = subsample_lists(&encrypted_with_ours(clear, scheme));
            for tool in tools {
                let theirs = subsample_lists(&load(tool, scheme.name()));
                assert_eq!(ours.len(), theirs.len(), "{tool} {scheme} {name}: samples");
                for (index, (mine, tool_map)) in ours.iter().zip(&theirs).enumerate() {
                    assert_eq!(mine, tool_map, "{tool} {scheme} {name}: sample {index}");
                    compared += 1;
                }
            }
        }
    }
    assert!(compared > 100, "{compared} sample maps compared");
}

fn without_pps(media: &Collected) -> Collected {
    let mut stripped = media.clone();
    let transmux::CodecConfig::Avc { config, .. } = &mut stripped.tracks[0].spec.config else {
        panic!("not an AVC track");
    };
    config.config.pps.clear();
    stripped
}

/// A slice whose parameter sets the stage never saw keeps the map of the NAL
/// header only, is reported once through `take_damage`, and the sample is
/// still encrypted and decrypts to the clear clip.
#[test]
fn a_slice_whose_header_cannot_be_located_is_reported_and_still_encrypted() {
    let clear = demux("src-avc.mp4");
    for scheme in [CencScheme::Cenc, CencScheme::Cens, CencScheme::Cbcs] {
        let mut located =
            CencEncryptStage::new(KEY, config(scheme, true, false, false)).expect("config");
        crate::cenc_support::run(&mut located, &clear).expect("encrypt");
        assert!(located.take_damage().is_none(), "{scheme}");
        assert_eq!(located.unlocated_slice_headers(), 0, "{scheme}");

        let stripped = without_pps(&clear);
        let mut stage =
            CencEncryptStage::new(KEY, config(scheme, true, false, false)).expect("config");
        let protected = crate::cenc_support::run(&mut stage, &stripped).expect("encrypt");
        let damage = stage.take_damage().expect("a report");
        assert_eq!(
            damage.kind(),
            broadcast_core::damage::DamageKind::MetadataUninterpreted
        );
        assert!(stage.take_damage().is_none(), "{scheme}: reports coalesce");
        let vcl = nal_shapes(&clear, false)
            .iter()
            .flatten()
            .filter(|n| n.vcl)
            .count() as u64;
        assert_eq!(stage.unlocated_slice_headers(), vcl, "{scheme}");
        assert_eq!(damage.location().ordinal(), Some(vcl), "{scheme}");
        for sample in nal_shapes(&protected, false) {
            for nal in sample.iter().filter(|n| n.vcl) {
                assert!(nal.clear_prefix < AVC_NAL_HEADER_LEN + BLOCK_REMAINDER_MAX + 1);
            }
        }
        let plain = decrypt(&protected, KeyMap::new().with_key(KID, KEY)).expect("decrypt");
        assert_eq!(samples(&plain), samples(&clear), "{scheme}");
    }
}

const AVC_PPS_NAL_HEADER: u8 = 0x68;
const TRUNCATED_PPS_RBSP: u8 = 0xC0;

/// `media` with a re-sent PPS that does not decode (its ids are readable, the
/// rest is missing) ahead of the first sample's NAL units: the slices that
/// follow refer to content the stage could not read.
fn with_a_resent_pps_that_fails_to_decode(media: &Collected) -> Collected {
    let mut damaged = media.clone();
    let first = &mut damaged.tracks[0].samples[0];
    let mut data = vec![0, 0, 0, 2, AVC_PPS_NAL_HEADER, TRUNCATED_PPS_RBSP];
    data.extend_from_slice(&first.data);
    first.data = data.into();
    damaged
}

/// A re-sent PPS that fails to decode makes the slices that follow it
/// unlocated (reported, header-only map), not measured against the PPS it
/// replaced.
#[test]
fn a_slice_after_a_pps_that_fails_to_decode_is_reported_not_measured_against_the_old_one() {
    let clear = demux("src-avc.mp4");
    for scheme in [CencScheme::Cenc, CencScheme::Cens, CencScheme::Cbcs] {
        let damaged = with_a_resent_pps_that_fails_to_decode(&clear);
        let mut stage =
            CencEncryptStage::new(KEY, config(scheme, true, false, false)).expect("config");
        crate::cenc_support::run(&mut stage, &damaged).expect("encrypt");
        let vcl = nal_shapes(&clear, false)
            .iter()
            .flatten()
            .filter(|n| n.vcl)
            .count() as u64;
        assert_eq!(stage.unlocated_slice_headers(), vcl, "{scheme}");
        let damage = stage.take_damage().expect("a report");
        assert_eq!(
            damage.kind(),
            broadcast_core::damage::DamageKind::MetadataUninterpreted
        );
    }
}

const SLICE_HEADER_NOTE: &str = "de-facto/isobmff/cenc.md";
const SLICE_HEADER_NOTE_TAG: &str = "AVC slice header lengths";

fn slice_header_histogram(media: &Collected) -> String {
    let mut counts = std::collections::BTreeMap::new();
    for len in avc_slice_header_lengths(media)
        .into_iter()
        .flatten()
        .flatten()
    {
        *counts.entry(len).or_insert(0usize) += 1;
    }
    counts
        .iter()
        .map(|(len, count)| format!("{len}x{count}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The slice-header length of every VCL NAL unit of each committed AVC clip
/// equals the value recorded in the private evidence note, which both tools'
/// `cbcs` maps were measured against (no tool is run here).
#[test]
fn avc_slice_header_lengths_equal_the_values_recorded_in_the_evidence_note() {
    let Some(note) = test_fixtures::spec_string(SLICE_HEADER_NOTE, WHO) else {
        return;
    };
    let mut clips = vec![("cenc-interop-src".to_owned(), demux("src-avc.mp4"))];
    for clip in SLICE_HEADER_CLIPS {
        clips.push((clip.to_owned(), demux_slice_clip(clip)));
    }
    for (name, media) in clips {
        let want = note
            .lines()
            .find_map(|l| {
                l.strip_prefix(SLICE_HEADER_NOTE_TAG)
                    .and_then(|rest| rest.trim_start().strip_prefix(name.as_str()))
                    .and_then(|rest| rest.strip_prefix(':'))
            })
            .unwrap_or_else(|| panic!("{name}: no `{SLICE_HEADER_NOTE_TAG}` line in the note"));
        assert_eq!(slice_header_histogram(&media), want.trim(), "{name}");
    }
}

/// The same comparison as `avc_slice_header_length_is_the_clear_run_both_tools_write_under_cbcs`
/// with the tools run now over the committed clear clips.
#[test]
fn avc_slice_header_length_is_the_clear_run_of_the_tools_run_now() {
    let b4 = require_tool_lenient("mp4encrypt", "--version", "REQUIRE_MP4ENCRYPT");
    let gp = require_tool("gpac", "-h", "REQUIRE_GPAC");
    if !(b4 || gp) {
        return;
    }
    let dir = test_fixtures::process::scratch_dir("avc_slice_header_live");
    let drm = dir.join("drm.xml");
    std::fs::write(&drm, gpac_drm(CencScheme::Cbcs, true)).expect("drm");
    let mut compared = 0usize;
    for clip in SLICE_HEADER_CLIPS {
        let source = test_fixtures::root()
            .join(SLICE_HEADER_DIR)
            .join(format!("{clip}.mp4"));
        if b4 {
            let fragmented = dir.join(format!("frag-{clip}.mp4"));
            run_tool(
                Command::new(tool("mp4fragment"))
                    .args(["--fragment-duration", "500"])
                    .arg(&source)
                    .arg(&fragmented),
                "mp4fragment",
            );
            let output = dir.join(format!("b4-{clip}.mp4"));
            run_tool(
                Command::new(tool("mp4encrypt"))
                    .args(["--method", "MPEG-CBCS", "--key"])
                    .arg(format!("1:{}:0123456789abcdef", hex(&KEY)))
                    .arg("--property")
                    .arg(format!("1:KID:{}", hex(&KID)))
                    .arg(&fragmented)
                    .arg(&output),
                "mp4encrypt",
            );
            let bytes = std::fs::read(&output).expect("read");
            let media = media_from_mp4(bytes.as_slice(), CollectMode::Seekable).expect("demux");
            compared += assert_header_lengths_are_the_clear_runs(
                &format!("live b4 {clip}"),
                clip,
                &nal_shapes(&media, false),
            );
        }
        if gp {
            let output = dir.join(format!("gp-{clip}.mp4"));
            run_tool(
                Command::new(tool("gpac"))
                    .arg("-i")
                    .arg(&source)
                    .arg(format!("cecrypt:cfile={}", drm.display()))
                    .arg("-o")
                    .arg(format!("{}:frag:cdur=0.5", output.display())),
                "gpac cecrypt",
            );
            let bytes = std::fs::read(&output).expect("read");
            let media = media_from_mp4(bytes.as_slice(), CollectMode::Seekable).expect("demux");
            compared += assert_header_lengths_are_the_clear_runs(
                &format!("live gp {clip}"),
                clip,
                &nal_shapes(&media, false),
            );
        }
    }
    assert!(compared > 0);
}

const HEVC_VCL_LIMIT: u8 = 32;

fn hevc_slice_header_lengths(media: &Collected) -> Vec<Vec<Option<usize>>> {
    let mut sets = broadcast_bitstream::hevc_slice_header::HevcParamSets::new();
    let transmux::CodecConfig::Hevc { config, .. } = &media.tracks[0].spec.config else {
        panic!("not an HEVC track");
    };
    for nal in config.config.arrays.iter().flat_map(|a| a.nalus.iter()) {
        sets.observe_nal(nal.get());
    }
    media.tracks[0]
        .samples
        .iter()
        .map(|sample| {
            broadcast_bitstream::annexb::iter_length_prefixed_nals(&sample.data)
                .expect("length-prefixed")
                .into_iter()
                .map(|nal| {
                    let ty = (nal[0] >> 1) & 0x3f;
                    (ty < HEVC_VCL_LIMIT).then(|| {
                        sets.slice_header_len(nal, SLICE_HEADER_WINDOW, &mut Vec::new())
                            .expect("slice header")
                            .nal_bytes()
                    })
                })
                .collect()
        })
        .collect()
}

const HEVC_SLICE_HEADER_DIR: &str = "mp4/hevc-slice-headers";
const HEVC_SLICE_HEADER_CLIPS: [&str; 6] = [
    "bframes-weighted",
    "slices",
    "no-wpp",
    "gray",
    "yuv444",
    "main10-scaling",
];

fn demux_hevc_slice_clip(name: &str) -> Collected {
    let bytes = test_fixtures::read(&format!("{HEVC_SLICE_HEADER_DIR}/{name}.mp4"));
    media_from_mp4(bytes.as_slice(), CollectMode::Seekable)
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn assert_hevc_header_lengths_are_the_clear_runs(
    label: &str,
    clear: &Collected,
    theirs: &[Vec<NalShape>],
) -> usize {
    let lengths = hevc_slice_header_lengths(clear);
    assert_eq!(lengths.len(), theirs.len(), "{label}: sample count");
    let mut compared = 0usize;
    for (s, (mine, tool)) in lengths.iter().zip(theirs).enumerate() {
        for (n, (len, shape)) in mine.iter().zip(tool).enumerate() {
            if let Some(len) = len {
                assert_eq!(*len, shape.clear_prefix, "{label}: sample {s} NAL {n}");
                compared += 1;
            }
        }
    }
    compared
}

/// The slice-segment-header length of every VCL NAL unit of the HEVC clips
/// (I, P and B slices; weighted prediction; wavefront entry points; three
/// slices per picture; monochrome, 4:4:4 and 10-bit) is the clear run Bento4
/// and GPAC both write under `cbcs`.
#[test]
fn hevc_slice_header_length_is_the_clear_run_both_tools_write_under_cbcs() {
    let mut compared = 0usize;
    let mut clips = vec![(
        "cenc-interop".to_owned(),
        demux("src-hevc.mp4"),
        None::<&str>,
    )];
    for clip in HEVC_SLICE_HEADER_CLIPS {
        clips.push((clip.to_owned(), demux_hevc_slice_clip(clip), Some(clip)));
    }
    for (name, clear, clip) in &clips {
        for prefix in ["b4", "gp"] {
            let theirs = match clip {
                None => demux(&format!("{prefix}-cbcs-hevc.mp4")),
                Some(clip) => demux_hevc_slice_clip(&format!("{prefix}-cbcs-{clip}")),
            };
            compared += assert_hevc_header_lengths_are_the_clear_runs(
                &format!("{prefix} {name}"),
                clear,
                &nal_shapes(&theirs, true),
            );
        }
    }
    assert!(compared > 300, "{compared} slice headers compared");
}

/// The HEVC map this encryptor writes is the tools' map entry for entry under
/// `cbcs` (Bento4 and GPAC) and under `cenc` and `cens` (GPAC).
#[test]
fn our_hevc_subsample_map_is_the_tools_map_byte_for_byte() {
    let mut compared = 0usize;
    let mut clips = vec![("cenc-interop".to_owned(), demux("src-hevc.mp4"))];
    for clip in HEVC_SLICE_HEADER_CLIPS {
        clips.push((clip.to_owned(), demux_hevc_slice_clip(clip)));
    }
    for (name, clear) in &clips {
        let load = |tool: &str, scheme: &str| {
            if name == "cenc-interop" {
                demux(&format!("{tool}-{scheme}-hevc.mp4"))
            } else {
                demux_hevc_slice_clip(&format!("{tool}-{scheme}-{name}"))
            }
        };
        for (scheme, tools) in [
            (CencScheme::Cbcs, &["b4", "gp"][..]),
            (CencScheme::Cenc, &["gp"][..]),
            (CencScheme::Cens, &["gp"][..]),
        ] {
            if name != "cenc-interop" && scheme != CencScheme::Cbcs {
                continue;
            }
            let ours = subsample_lists(&encrypted_with_ours(clear, scheme));
            for tool in tools {
                let theirs = subsample_lists(&load(tool, scheme.name()));
                assert_eq!(ours.len(), theirs.len(), "{tool} {scheme} {name}: samples");
                for (index, (mine, tool_map)) in ours.iter().zip(&theirs).enumerate() {
                    assert_eq!(mine, tool_map, "{tool} {scheme} {name}: sample {index}");
                    compared += 1;
                }
            }
        }
    }
    assert!(compared > 100, "{compared} sample maps compared");
}

const HEVC_NOTE_TAG: &str = "HEVC slice header lengths";

fn hevc_histogram(media: &Collected) -> String {
    let mut counts = std::collections::BTreeMap::new();
    for len in hevc_slice_header_lengths(media)
        .into_iter()
        .flatten()
        .flatten()
    {
        *counts.entry(len).or_insert(0usize) += 1;
    }
    counts
        .iter()
        .map(|(len, count)| format!("{len}x{count}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn hevc_slice_header_lengths_equal_the_values_recorded_in_the_evidence_note() {
    let Some(note) = test_fixtures::spec_string(SLICE_HEADER_NOTE, WHO) else {
        return;
    };
    let mut clips = vec![("cenc-interop-src".to_owned(), demux("src-hevc.mp4"))];
    for clip in HEVC_SLICE_HEADER_CLIPS {
        clips.push((clip.to_owned(), demux_hevc_slice_clip(clip)));
    }
    for (name, media) in clips {
        let want = note
            .lines()
            .find_map(|l| {
                l.strip_prefix(HEVC_NOTE_TAG)
                    .and_then(|rest| rest.trim_start().strip_prefix(name.as_str()))
                    .and_then(|rest| rest.strip_prefix(':'))
            })
            .unwrap_or_else(|| panic!("{name}: no `{HEVC_NOTE_TAG}` line in the note"));
        assert_eq!(hevc_histogram(&media), want.trim(), "{name}");
    }
}

/// The same comparison as `hevc_slice_header_length_is_the_clear_run_both_tools_write_under_cbcs`
/// with the tools run now over the committed clear clips.
#[test]
fn hevc_slice_header_length_is_the_clear_run_of_the_tools_run_now() {
    let b4 = require_tool_lenient("mp4encrypt", "--version", "REQUIRE_MP4ENCRYPT");
    let gp = require_tool("gpac", "-h", "REQUIRE_GPAC");
    if !(b4 || gp) {
        return;
    }
    let dir = test_fixtures::process::scratch_dir("hevc_slice_header_live");
    let drm = dir.join("drm.xml");
    std::fs::write(&drm, gpac_drm(CencScheme::Cbcs, true)).expect("drm");
    let mut compared = 0usize;
    for clip in HEVC_SLICE_HEADER_CLIPS {
        let source = test_fixtures::root()
            .join(HEVC_SLICE_HEADER_DIR)
            .join(format!("{clip}.mp4"));
        if b4 {
            let fragmented = dir.join(format!("frag-{clip}.mp4"));
            run_tool(
                Command::new(tool("mp4fragment"))
                    .args(["--fragment-duration", "500"])
                    .arg(&source)
                    .arg(&fragmented),
                "mp4fragment",
            );
            let output = dir.join(format!("b4-{clip}.mp4"));
            run_tool(
                Command::new(tool("mp4encrypt"))
                    .args(["--method", "MPEG-CBCS", "--key"])
                    .arg(format!("1:{}:0123456789abcdef", hex(&KEY)))
                    .arg("--property")
                    .arg(format!("1:KID:{}", hex(&KID)))
                    .arg(&fragmented)
                    .arg(&output),
                "mp4encrypt",
            );
            let bytes = std::fs::read(&output).expect("read");
            let media = media_from_mp4(bytes.as_slice(), CollectMode::Seekable).expect("demux");
            compared += assert_hevc_header_lengths_are_the_clear_runs(
                &format!("live b4 {clip}"),
                &demux_hevc_slice_clip(clip),
                &nal_shapes(&media, true),
            );
        }
        if gp {
            let output = dir.join(format!("gp-{clip}.mp4"));
            run_tool(
                Command::new(tool("gpac"))
                    .arg("-i")
                    .arg(&source)
                    .arg(format!("cecrypt:cfile={}", drm.display()))
                    .arg("-o")
                    .arg(format!("{}:frag:cdur=0.5", output.display())),
                "gpac cecrypt",
            );
            let bytes = std::fs::read(&output).expect("read");
            let media = media_from_mp4(bytes.as_slice(), CollectMode::Seekable).expect("demux");
            compared += assert_hevc_header_lengths_are_the_clear_runs(
                &format!("live gp {clip}"),
                &demux_hevc_slice_clip(clip),
                &nal_shapes(&media, true),
            );
        }
    }
    assert!(compared > 0);
}

const SLICES_PAST_THE_8_BIT_SAIZ: usize = 50;

fn with_every_sample_repeated(media: &Collected, copies: usize) -> Collected {
    let mut wide = media.clone();
    for sample in &mut wide.tracks[0].samples {
        let one = sample.data.clone();
        let mut data = Vec::new();
        for _ in 0..copies {
            data.extend_from_slice(&one);
        }
        sample.data = data.into();
    }
    wide
}

/// A sample whose subsample map needs more than 255 bytes of auxiliary
/// information is stated in `saiz`'s 16-bit form (ISO/IEC 14496-12:2026 8.7.8.2),
/// which Bento4 1.6 and GPAC 26.07 do not read (`de-facto/isobmff/cenc.md`
/// section 3): the encryptor still writes it, and says so through
/// `take_damage` as a degraded report so a caller knows the output has a
/// reader the common tools lack.
#[test]
fn a_sample_needing_the_wide_saiz_form_is_reported_degraded() {
    use broadcast_core::damage::{DamageKind, Severity};
    let clear = demux("src-avc.mp4");
    for scheme in [CencScheme::Cenc, CencScheme::Cbcs] {
        let mut narrow =
            CencEncryptStage::new(KEY, config(scheme, true, false, false)).expect("config");
        crate::cenc_support::run(&mut narrow, &clear).expect("encrypt");
        assert!(
            narrow.take_damage().is_none(),
            "{scheme}: 8-bit saiz, no report"
        );

        let wide = with_every_sample_repeated(&clear, SLICES_PAST_THE_8_BIT_SAIZ);
        let mut stage =
            CencEncryptStage::new(KEY, config(scheme, true, false, false)).expect("config");
        let protected = crate::cenc_support::run(&mut stage, &wide).expect("encrypt");
        let damage = stage.take_damage().expect("a report");
        assert_eq!(damage.kind(), DamageKind::LimitReached, "{scheme}");
        assert_eq!(damage.severity(), Severity::Degraded, "{scheme}");
        assert_eq!(
            damage.location().ordinal(),
            Some(wide.tracks[0].samples.len() as u64),
            "{scheme}: the running count of samples"
        );
        assert!(stage.take_damage().is_none(), "{scheme}: reports coalesce");
        let plain = decrypt(&protected, KeyMap::new().with_key(KID, KEY)).expect("decrypt");
        assert_eq!(samples(&plain), samples(&wide), "{scheme}: still decrypts");
    }
}

fn vp9_map_test(sources: &[(&str, &str)], scheme: CencScheme) {
    for (clear_rel, gpac_rel) in sources {
        let Some(clear) = private_or_public_demux(clear_rel) else {
            continue;
        };
        let Some(gpac) = private_or_public_demux(gpac_rel) else {
            continue;
        };
        let limits = Vp9Limits::for_profile(broadcast_core::Profile::Headend);
        let mut superframes = 0usize;
        let mut our_frames = 0usize;
        for sample in &clear.tracks[0].samples {
            let ranges = SuperframeIndex::split_sample(&sample.data, &limits)
                .expect("{clear_rel}: superframe split");
            if ranges.len() > 1 {
                superframes += 1;
            }
            our_frames += ranges.len();
        }
        if clear_rel.starts_with("private/") {
            assert!(superframes > 0, "{clear_rel}: no superframe samples");
        }
        if let Some(split_count) = superframes_through_ffmpeg(clear_rel) {
            assert_eq!(
                split_count, our_frames,
                "{clear_rel}: ffmpeg frame count must match exactly"
            );
        }
        let mut stage =
            CencEncryptStage::new(KEY, config(scheme, true, false, true)).expect("config");
        let output = crate::cenc_support::run(&mut stage, &clear).expect("encrypt");
        let encrypted = &output.tracks[0].samples;
        assert_eq!(encrypted.len(), gpac.tracks[0].samples.len());
        for (index, (ours, theirs)) in encrypted
            .iter()
            .zip(gpac.tracks[0].samples.iter())
            .enumerate()
        {
            assert!(
                theirs.protection.is_some(),
                "{gpac_rel}: no protection {index}"
            );
            assert_eq!(
                subsample_map(ours),
                subsample_map(theirs),
                "{clear_rel} sample {index}"
            );
        }
    }
}

fn private_or_public_demux(rel: &str) -> Option<Collected> {
    if let Some(rest) = rel.strip_prefix("private/") {
        return private_demux(&format!("video/vp9/cenc/{rest}"));
    }
    Some(demux(rel.strip_prefix("public/").unwrap_or(rel)))
}

fn superframes_through_ffmpeg(rel: &str) -> Option<usize> {
    let path = if let Some(rest) = rel.strip_prefix("private/") {
        test_fixtures::private(&format!("video/vp9/cenc/{rest}"))?
    } else {
        test_fixtures::path(&format!(
            "mp4/cenc-interop/{}",
            rel.strip_prefix("public/").unwrap_or(rel)
        ))
    };
    if !test_fixtures::process::require_tool("ffmpeg", "-version", "REQUIRE_FFMPEG") {
        eprintln!("SKIPPED: ffmpeg not on PATH");
        return None;
    }
    let mut command = Command::new(tool("ffmpeg"));
    command
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(&path)
        .args([
            "-c",
            "copy",
            "-bsf:v",
            "vp9_superframe_split",
            "-f",
            "framehash",
        ]);
    let split = test_fixtures::process::scratch_file("vp9_split", "frames.hash");
    command.arg(&*split);
    run_tool(&mut command, "ffmpeg vp9_superframe_split");
    let text = std::fs::read_to_string(&*split).expect("read split frames");
    Some(text.lines().filter(|line| line.starts_with("0,")).count())
}

#[test]
fn vp9_subsample_map_equals_gpac() {
    vp9_map_test(
        &[
            ("private/src-vp9-svc.mp4", "private/gp-cenc-vp9-svc.mp4"),
            (
                "private/src-vp9-show-existing.mp4",
                "private/gp-cenc-vp9-show-existing.mp4",
            ),
        ],
        CencScheme::Cenc,
    );
    vp9_map_test(
        &[("public/src-vp9.mp4", "public/gp-cenc-vp9.mp4")],
        CencScheme::Cenc,
    );
}

#[test]
fn vp9_clear_only_frames_carry_into_the_next_map() {
    let Some(clear) = private_demux("video/vp9/cenc/src-vp9-show-existing.mp4") else {
        return;
    };
    let mut stage =
        CencEncryptStage::new(KEY, config(CencScheme::Cenc, true, false, true)).expect("config");
    let output = crate::cenc_support::run(&mut stage, &clear).expect("encrypt");
    let samples = &output.tracks[0].samples;
    assert_eq!(samples[1].data.len(), clear.tracks[0].samples[1].data.len());
    assert_eq!(
        subsample_map(&samples[1]),
        vec![(20, 10672), (23, 11904), (9, 0)],
        "inter + inter + show-existing + index",
    );
    assert_eq!(clear.tracks[0].samples[2].data.len(), 1);
    assert_eq!(
        subsample_map(&samples[2]),
        vec![(1, 0)],
        "one-byte frame is all clear"
    );
}

#[test]
fn vp9_under_undefined_schemes_is_refused() {
    for scheme in [CencScheme::Cens, CencScheme::Cbc1] {
        let cfg = config(scheme, true, false, true).with_subsample(SubsamplePolicy::Video);
        let mut stage = CencEncryptStage::new(KEY, cfg).expect("config");
        let spec = demux("src-vp9.mp4").tracks[0].spec.clone();
        assert!(
            stage
                .feed(MuxInput::Track(Box::new(spec)), Instant::from_nanos(0))
                .is_err()
        );
    }
}

#[test]
fn vp9_recovers_after_a_damaged_header() {
    let clear = demux("src-vp9.mp4");
    let mut broken = clear.clone();
    broken.tracks[0].samples[1].data = {
        let mut bytes = broken.tracks[0].samples[1].data.to_vec();
        if !bytes.is_empty() {
            bytes[0] ^= 0xff;
        }
        bytes.into()
    };
    let mut stage =
        CencEncryptStage::new(KEY, config(CencScheme::Cenc, true, false, true)).expect("config");
    let output = crate::cenc_support::run(&mut stage, &broken).expect("encrypt");
    let damaged = &output.tracks[0].samples[1];
    assert!(
        subsample_map(damaged).is_empty(),
        "a damaged header protects the whole sample",
    );
    assert!(
        !subsample_map(&output.tracks[0].samples[2]).is_empty(),
        "the next sample's map is normal",
    );
    assert_eq!(stage.vp9_unlocated_headers(), 1);
    let damage = stage.take_damage().expect("damage");
    assert!(format!("{damage:?}").contains("VP9"));
    assert!(stage.take_damage().is_none());
}

#[test]
fn vp9_mid_gop_start_recovers_at_the_first_keyframe() {
    let clear = demux("src-vp9.mp4");
    let mut mid = clear.clone();
    let keyframe = clear.tracks[0].samples[0].clone();
    mid.tracks[0].samples.drain(..1);
    mid.tracks[0].samples.push(keyframe);
    let mut stage =
        CencEncryptStage::new(KEY, config(CencScheme::Cenc, true, false, true)).expect("config");
    let output = crate::cenc_support::run(&mut stage, &mid).expect("encrypt");
    assert!(stage.vp9_unlocated_headers() > 0);
    assert!(subsample_map(&output.tracks[0].samples[0]).is_empty());
    assert!(stage.take_damage().is_some());
    let last = output.tracks[0].samples.last().expect("keyframe sample");
    assert!(
        !subsample_map(last).is_empty(),
        "the keyframe has a normal map"
    );
}

#[test]
fn private_vp9_superframes_decrypt_with_all_three_tools() {
    let (b4, gp, ff) = (
        require_tool_lenient("mp4decrypt", "--version", "REQUIRE_MP4DECRYPT"),
        require_tool("MP4Box", "-version", "REQUIRE_MP4BOX"),
        require_tool("ffmpeg", "-version", "REQUIRE_FFMPEG"),
    );
    if !(b4 || gp || ff) {
        return;
    }
    let dir = test_fixtures::process::scratch_dir("vp9_superframe_tools");
    let key_arg = format!("{}:{}", hex(&KID), hex(&KEY));
    for rel in ["src-vp9-svc.mp4", "src-vp9-show-existing.mp4"] {
        let Some(clear) = private_demux(&format!("video/vp9/cenc/{rel}")) else {
            continue;
        };
        let expected = samples(&clear);
        for scheme in [CencScheme::Cenc, CencScheme::Cbcs] {
            let label = format!("{}-{rel}", scheme.name());
            let input = dir.join(format!("{label}.mp4"));
            encrypt_media_to_file(&clear, scheme, true, false, true, &input);
            let output = dir.join("out.mp4");
            if b4 {
                let _ = std::fs::remove_file(&output);
                run_tool(
                    Command::new(tool("mp4decrypt"))
                        .arg("--key")
                        .arg(&key_arg)
                        .arg(&input)
                        .arg(&output),
                    &format!("mp4decrypt {label}"),
                );
                assert_eq!(plain_samples(&output), expected, "Bento4 {label}");
            }
            if gp {
                let drm = dir.join("drm.xml");
                std::fs::write(&drm, gpac_drm(scheme, true)).expect("write drm");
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
                assert_eq!(plain_samples(&output), expected, "GPAC {label}");
            }
            if ff {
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
                assert_eq!(plain_samples(&output), expected, "FFmpeg {label}");
            }
        }
    }
}

/// The VVC subsample map this encryptor writes under `cbcs` (the slice header
/// and the non-VCL NAL units clear, no alignment) is GPAC 26.07's map for the
/// same clip, sample for sample: GPAC run now over `mp4/frag/vvc.frag.mp4`
/// (its remux moves the SPS and PPS of sample 0 out of the sample, 4 + 68 +
/// 4 + 11 bytes fewer in that sample's clear run).
#[test]
fn our_vvc_subsample_map_is_gpacs_map_byte_for_byte() {
    let gp = require_tool("gpac", "-h", "REQUIRE_GPAC");
    if !gp {
        return;
    }
    let clear_bytes = test_fixtures::read("mp4/frag/vvc.frag.mp4");
    let clear = media_from_mp4(clear_bytes.as_slice(), CollectMode::Seekable).expect("demux");
    let ours = subsample_lists(&encrypted_with_ours(&clear, CencScheme::Cbcs));
    let dir = test_fixtures::process::scratch_dir("vvc_subsample_live");
    let drm = dir.join("drm.xml");
    std::fs::write(&drm, gpac_drm(CencScheme::Cbcs, true)).expect("drm");
    let output = dir.join("gp-vvc.mp4");
    run_tool(
        Command::new(tool("gpac"))
            .arg("-i")
            .arg(test_fixtures::path("mp4/frag/vvc.frag.mp4"))
            .arg(format!("cecrypt:cfile={}", drm.display()))
            .arg("-o")
            .arg(format!("{}:frag:cdur=0.5", output.display())),
        "gpac cecrypt",
    );
    let bytes = std::fs::read(&output).expect("read");
    let theirs_media = media_from_mp4(bytes.as_slice(), CollectMode::Seekable).expect("demux");
    let theirs = subsample_lists(&theirs_media);
    assert_eq!(ours.len(), theirs.len(), "sample count");
    const SPS_PPS_CLEAR: usize = 4 + 68 + 4 + 11;
    for (index, (mine, tool_map)) in ours.iter().zip(&theirs).enumerate() {
        if index == 0 {
            assert_eq!(mine.len(), tool_map.len(), "sample 0 entries");
            assert_eq!(mine[0].1, tool_map[0].1, "sample 0 protected");
            assert_eq!(
                usize::from(mine[0].0),
                usize::from(tool_map[0].0) + SPS_PPS_CLEAR,
                "sample 0 clear"
            );
        } else {
            assert_eq!(mine, tool_map, "sample {index}");
        }
    }
}
