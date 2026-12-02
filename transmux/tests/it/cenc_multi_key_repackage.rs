//! Multi-key protection (`seig` multi-key group, version 1 `senc`) passes
//! through a CMAF repackage without keys (#4559): the output states, for every
//! sample, the same keyed IVs, keyed subsample map and bytes as the input, and
//! decrypting after the repackage gives what decrypting before it gives.
//!
//! Input: the `under_consideration/cenc/video_*mkey*.mp4` files of MPEG's
//! file-format conformance suite (read in place through
//! `test_fixtures::conformance`). Layout: ISO/IEC 23001-7:2016/Amd 1:2019
//! clause 6 and 7.2.2 (`private/specs-verified/mpeg/isobmff/cenc/iso-iec-23001-7-2016-amd1-2019-preview.md`).
#![cfg(feature = "std")]

use std::time::Duration;

use test_harness::collect::{CollectMode, Collected, cmaf_from_media, media_from_mp4};
use transmux::cenc_decrypt::{CencDecryptStage, KeyMap};

const WHO: &str = "transmux cenc_multi_key_repackage";
const FEATURES: &str = "data/file_features";
const FILES: [&str; 4] = [
    "under_consideration/cenc/video_cenc_mkey_base.mp4",
    "under_consideration/cenc/video_cenc_mkey_roll.mp4",
    "under_consideration/cenc/video_cenc_mkey_subs.mp4",
    "under_consideration/cenc/video_cbcs_mkey_const_iv_subs.mp4",
];
const TARGET: Duration = Duration::from_secs(2);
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

fn load(relative: &str) -> Option<Vec<u8>> {
    let root = test_fixtures::conformance(WHO)?;
    let path = root.join(FEATURES).join(relative);
    Some(std::fs::read(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display())))
}

fn demux(bytes: &[u8]) -> Collected {
    media_from_mp4(bytes, CollectMode::Seekable).expect("demux")
}

fn repackaged(media: &Collected) -> Vec<u8> {
    let out = cmaf_from_media(media, TARGET).expect("repackage");
    let mut init = out.init_segment.to_vec();
    for track in &media.tracks {
        if let Some(protection) = &track.spec.protection {
            init = transmux::cenc_segment::protect_init_segment(
                &init,
                track.spec.track_id,
                protection,
                &test_harness::isobmff_limits(),
            )
            .expect("protect init");
        }
    }
    let mut file = init;
    for segment in &out.media_segments {
        file.extend_from_slice(segment);
    }
    file
}

fn both_keys() -> KeyMap {
    KeyMap::new().with_key(KID_A, KEY_A).with_key(KID_B, KEY_B)
}

fn clear_bytes(media: &Collected) -> Vec<Vec<u8>> {
    let mut stage =
        CencDecryptStage::new(both_keys(), test_harness::isobmff_limits().max_need_bytes());
    let clear = crate::cenc_support::run(&mut stage, media).expect("decrypt");
    clear.tracks[0]
        .samples
        .iter()
        .map(|sample| sample.data.to_vec())
        .collect()
}

#[test]
fn a_multi_key_track_keeps_every_samples_keyed_entry_and_bytes_through_a_repackage() {
    for file in FILES {
        let Some(input) = load(file) else {
            return;
        };
        let source = demux(&input);
        assert!(source.damages.is_empty(), "{file}: {:?}", source.damages);
        let samples = &source.tracks[0].samples;
        assert!(
            samples.iter().all(|s| s
                .protection
                .as_ref()
                .is_some_and(|p| p.keyed_entry.is_some())),
            "{file}: every sample is keyed"
        );

        let packaged = repackaged(&source);
        let senc = packaged
            .windows(4)
            .position(|w| w == b"senc")
            .expect("the fragments carry a senc");
        assert_eq!(
            packaged[senc + 4],
            1,
            "{file}: the multi-key senc is version 1"
        );
        let first = demux(&packaged);
        assert!(first.damages.is_empty(), "{file}: {:?}", first.damages);
        let again = &first.tracks[0].samples;
        assert_eq!(samples.len(), again.len(), "{file}: sample count");
        for (index, (a, b)) in samples.iter().zip(again).enumerate() {
            let (pa, pb) = (
                a.protection.as_deref().unwrap(),
                b.protection.as_deref().unwrap(),
            );
            assert_eq!(
                pa.keyed_entry, pb.keyed_entry,
                "{file}: sample {index} keyed entry"
            );
            assert_eq!(pa.key_group, pb.key_group, "{file}: sample {index} group");
            assert!(a.data == b.data, "{file}: sample {index} bytes");
        }

        assert_eq!(
            clear_bytes(&source),
            clear_bytes(&first),
            "{file}: decrypt after the repackage equals decrypt before"
        );
    }
}
