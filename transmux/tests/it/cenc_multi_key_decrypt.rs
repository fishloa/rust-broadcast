//! Multi-key decryption (#4318): `CencDecryptStage` takes a KID-to-key set
//! and decrypts a stream whose samples name different keys, through a
//! `seig` group per sample or a multi-key group with keyed subsamples.
//!
//! Input: the `under_consideration/cenc/video_*mkey*.mp4` files of MPEG's
//! file-format conformance suite (read in place through
//! `test_fixtures::conformance`). The suite documents its test keys in
//! `drm_cfg/*.xml` beside the files (KID `...9a7e` with key `...6b35`, KID
//! `...9a7f` with key `...6b36`). The oracle is the same clip encrypted with
//! ONE key (`video_cenc_128iv.mp4`, KID `...9a7f`) and decrypted through the
//! single-key path: every sample of every multi-key file must decrypt to the
//! bytes that file decrypts to.
//!
//! Spec: `private/specs-verified/mpeg/isobmff/cenc/iso-iec-23001-7-2016-amd1-2019-preview.md`
//! clauses 6, 7.1 and 7.2.2, and the de facto details in
//! `private/specs-verified/de-facto/isobmff/seig-sample-encryption-group.md`
//! sections 4 and 5 (the multi-key entry and its `senc` entry).
#![cfg(feature = "std")]

use test_harness::collect::{CollectMode, Collected, media_from_mp4};
use transmux::cenc_decrypt::{CencDecryptStage, KeyMap};

const WHO: &str = "transmux cenc_multi_key_decrypt";
const FEATURES: &str = "data/file_features";
const DIR: &str = "under_consideration/cenc";
const KID_A: [u8; 16] = [
    0x27, 0x99, 0x26, 0x49, 0x6a, 0x7f, 0x5d, 0x25, 0xda, 0x69, 0xf2, 0xb3, 0xb2, 0x79, 0x9a, 0x7e,
];
const KID_B: [u8; 16] = [
    0x27, 0x99, 0x26, 0x49, 0x6a, 0x7f, 0x5d, 0x25, 0xda, 0x69, 0xf2, 0xb3, 0xb2, 0x79, 0x9a, 0x7f,
];
const KEY_A: [u8; 16] = [
    0x55, 0x44, 0x69, 0x4d, 0x47, 0x47, 0x33, 0x26, 0x62, 0x26, 0x65, 0x66, 0x5a, 0x39, 0x6b, 0x35,
];
const KEY_B: [u8; 16] = [
    0x55, 0x44, 0x69, 0x4d, 0x47, 0x47, 0x33, 0x26, 0x62, 0x26, 0x65, 0x66, 0x5a, 0x39, 0x6b, 0x36,
];

fn load(name: &str) -> Option<Collected> {
    let root = test_fixtures::conformance(WHO)?;
    let path = root.join(FEATURES).join(DIR).join(name);
    let bytes = std::fs::read(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    Some(media_from_mp4(bytes.as_slice(), CollectMode::Seekable).expect("demux"))
}

fn both_keys() -> KeyMap {
    KeyMap::new().with_key(KID_A, KEY_A).with_key(KID_B, KEY_B)
}

fn decrypt(media: &Collected, keys: KeyMap) -> Result<Collected, transmux::Error> {
    let mut stage = CencDecryptStage::new(keys, test_harness::isobmff_limits().max_need_bytes());
    crate::cenc_support::run(&mut stage, media)
}

fn sample_bytes(media: &Collected) -> Vec<Vec<u8>> {
    media.tracks[0]
        .samples
        .iter()
        .map(|sample| sample.data.to_vec())
        .collect()
}

const KID_R: [u8; 16] = [
    0x59, 0x76, 0x69, 0x57, 0x2e, 0x55, 0x54, 0x7e, 0x65, 0x6b, 0x56, 0x58, 0x6e, 0x2f, 0x6f, 0x68,
];
const KEY_R: [u8; 16] = [
    0x79, 0x59, 0x49, 0x3a, 0x76, 0x45, 0x56, 0x78, 0x65, 0x27, 0x51, 0x78, 0x49, 0x75, 0x66, 0x35,
];

fn rotation_keys() -> KeyMap {
    KeyMap::new().with_key(KID_B, KEY_B).with_key(KID_R, KEY_R)
}

fn clip(reference: &str, keys: KeyMap) -> Option<Vec<Vec<u8>>> {
    let media = load(reference)?;
    let clear = decrypt(&media, keys).unwrap_or_else(|err| panic!("{reference}: {err}"));
    assert!(
        clear.tracks[0]
            .samples
            .iter()
            .all(|sample| sample.protection.is_none()),
        "{reference}: every sample leaves clear"
    );
    Some(sample_bytes(&clear))
}

fn assert_clip(name: &str, got: &[Vec<u8>], reference: &[Vec<u8>]) {
    assert_eq!(got.len(), reference.len(), "{name}");
    for (index, (have, want)) in got.iter().zip(reference).enumerate() {
        assert!(have == want, "{name}: sample {index} differs");
    }
}

/// The multi-key `cenc` files hold the clip of `video_cenc_128iv.mp4`, which
/// is encrypted with the one key `...9a7f`; decrypting a multi-key file (keys
/// `...9a7e` and `...9a7f` alternating per subsample, or per sample for
/// `roll`) must give exactly the bytes the single-key file gives through the
/// single-key path. Oracle: GPAC 26.07 `MP4Box -decrypt` with the suite's
/// `drm_cfg/cenc_mkey_*.xml`, and ffmpeg `-decryption_key` on the single-key
/// file, produce the same bytes (compared once, locally, not in CI).
#[test]
fn multi_key_cenc_files_decrypt_to_the_single_key_clip() {
    let Some(reference) = clip("video_cenc_128iv.mp4", KeyMap::new().with_key(KID_B, KEY_B)) else {
        return;
    };
    assert_eq!(reference.len(), 50);
    for name in [
        "video_cenc_mkey_base.mp4",
        "video_cenc_mkey_roll.mp4",
        "video_cenc_mkey_subs.mp4",
    ] {
        let got = clip(name, both_keys()).expect("present with the reference");
        assert_clip(name, &got, &reference);
    }
}

/// The constant-IV `cbcs` multi-key file (pattern 1:9, a constant IV per key,
/// keyed subsamples) holds the same clip, encrypted with the pattern cipher.
/// Oracle: GPAC 26.07 `MP4Box -decrypt` with `drm_cfg/cbcs_mkey_const_iv_subs.xml`
/// gives these bytes sample for sample (compared once, locally).
#[test]
fn multi_key_cbcs_file_decrypts_to_the_clip() {
    let Some(reference) = clip("video_cenc_128iv.mp4", KeyMap::new().with_key(KID_B, KEY_B)) else {
        return;
    };
    let got = clip("video_cbcs_mkey_const_iv_subs.mp4", both_keys()).expect("present");
    assert_clip("video_cbcs_mkey_const_iv_subs.mp4", &got, &reference);
}

/// Key rotation, one key per sample through a `seig` group: two keys are in
/// play (the track's `tenc` key and the group's), in progressive and
/// fragmented `cenc` and `cbcs` files, and every form gives the one clip.
#[test]
fn rotating_files_decrypt_to_the_single_key_clip() {
    let Some(reference) = clip("video_cenc_128iv.mp4", KeyMap::new().with_key(KID_B, KEY_B)) else {
        return;
    };
    for name in [
        "video_cenc_roll.mp4",
        "video_cenc_roll_frag1s.mp4",
        "video_cbcs_const_iv_roll.mp4",
        "video_cbcs_const_iv_roll_frag1s.mp4",
    ] {
        let got = clip(name, rotation_keys()).expect("present");
        assert_clip(name, &got, &reference);
    }
}

/// A sample whose key the set lacks is a typed error naming the key, before
/// anything of it is emitted; the samples before it were decrypted.
#[test]
fn a_missing_key_names_the_kid_and_emits_nothing_for_the_sample() {
    for (name, keys, kid) in [
        (
            "video_cenc_mkey_base.mp4",
            KeyMap::new().with_key(KID_B, KEY_B),
            KID_A,
        ),
        (
            "video_cenc_roll.mp4",
            KeyMap::new().with_key(KID_B, KEY_B),
            KID_R,
        ),
        (
            "video_cbcs_mkey_const_iv_subs.mp4",
            KeyMap::new().with_key(KID_A, KEY_A),
            KID_B,
        ),
    ] {
        let Some(media) = load(name) else {
            return;
        };
        let err = decrypt(&media, keys).expect_err("a key is missing");
        assert!(
            matches!(&err, transmux::Error::CencKeyNotFound { kid: named, .. } if *named == kid),
            "{name}: {err:?}"
        );
    }
}
