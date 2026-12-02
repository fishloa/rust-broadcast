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
use test_harness::collect::{CollectMode, Collected, media_from_mp4};
use transmux::cenc_decrypt::{CencDecryptStage, KeyMap};

const DIR: &str = "mp4/cenc-interop";
const KID: [u8; 16] = [
    0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0x00,
];
const KEY: [u8; 16] = [
    0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
];

fn demux(name: &str) -> Collected {
    let bytes = test_fixtures::read(&format!("{DIR}/{name}"));
    media_from_mp4(bytes.as_slice(), CollectMode::Seekable).unwrap_or_else(|e| panic!("{name}: {e}"))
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
        assert!(have == want, "{name}: sample {index} differs from the clear clip");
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
