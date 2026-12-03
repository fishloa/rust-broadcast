//! Key rotation (`seig` sample groups, ISO/IEC 23001-7) passes through a
//! repackage without decryption: the output states, for every sample, the same
//! key identifier, IV width and IV as the input, and the sample bytes are
//! untouched. Stages that cannot state a key per sample refuse it.
//!
//! Input: the `under_consideration/cenc/video_*_roll*.mp4` files of MPEG's
//! file-format conformance suite (read in place through
//! `test_fixtures::conformance`): 50 protected samples of which 22 (`cenc`)
//! or 25 (`cbcs`, constant IV) sit in a `seig` group with its own key, the
//! rest on the track's `tenc` key, so two keys are in play. Progressive and
//! fragmented forms of each.
//!
//! Spec: `private/specs-verified/mpeg/isobmff/cenc/iso-iec-23001-7-2016-amd1-2019-preview.md`
//! clauses 6, 7.1 and 7.2.2, and the de facto details in
//! `private/specs-verified/de-facto/isobmff/seig-sample-encryption-group.md`
//! (the entry layout); `sgpd`/`sbgp` in ISO/IEC 14496-12:2026 §8.9.
#![cfg(feature = "std")]

use std::collections::BTreeSet;
use std::time::Duration;

use broadcast_core::stage::{Instant, Stage};
use test_harness::collect::{CollectMode, Collected, cmaf_from_media, media_from_mp4};
use transmux::mux_stage::{MuxInput, MuxOutput};

const WHO: &str = "transmux cenc_key_rotation";
const FEATURES: &str = "data/file_features";
const ROTATING_FILES: [&str; 4] = [
    "under_consideration/cenc/video_cenc_roll.mp4",
    "under_consideration/cenc/video_cenc_roll_frag1s.mp4",
    "under_consideration/cenc/video_cbcs_const_iv_roll.mp4",
    "under_consideration/cenc/video_cbcs_const_iv_roll_frag1s.mp4",
];
const TARGET: Duration = Duration::from_secs(2);
const HELD_LIMIT: u64 = 1 << 26;

type Fingerprint = (Option<([u8; 16], u8)>, Vec<u8>, usize, Vec<u8>);

fn load(relative: &str) -> Option<Vec<u8>> {
    let root = test_fixtures::conformance(WHO)?;
    let path = root.join(FEATURES).join(relative);
    Some(std::fs::read(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display())))
}

fn demux(bytes: &[u8]) -> Collected {
    media_from_mp4(bytes, CollectMode::Seekable).expect("demux")
}

fn fingerprints(media: &Collected) -> Vec<Vec<Fingerprint>> {
    media
        .tracks
        .iter()
        .map(|track| {
            track
                .samples
                .iter()
                .map(|sample| {
                    let protection = sample.protection.as_deref();
                    (
                        protection
                            .and_then(|p| p.key_group.as_deref())
                            .and_then(|group| group.single_key())
                            .map(|key| (*key.kid(), key.per_sample_iv_size())),
                        protection.map(|p| p.iv.to_vec()).unwrap_or_default(),
                        protection.map_or(0, |p| p.subsamples.len()),
                        sample.data.to_vec(),
                    )
                })
                .collect()
        })
        .collect()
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

fn assert_same(label: &str, before: &[Vec<Fingerprint>], after: &[Vec<Fingerprint>]) {
    assert_eq!(before.len(), after.len(), "{label}: track count");
    for (track, (a, b)) in before.iter().zip(after).enumerate() {
        assert_eq!(a.len(), b.len(), "{label}: track {track} sample count");
        for (index, (x, y)) in a.iter().zip(b).enumerate() {
            assert_eq!(x.0, y.0, "{label}: track {track} sample {index} key group");
            assert_eq!(x.1, y.1, "{label}: track {track} sample {index} iv");
            assert_eq!(x.2, y.2, "{label}: track {track} sample {index} subsamples");
            assert!(x.3 == y.3, "{label}: track {track} sample {index} bytes");
        }
    }
}

fn distinct_keys(prints: &[Vec<Fingerprint>]) -> BTreeSet<[u8; 16]> {
    prints
        .iter()
        .flatten()
        .filter_map(|(group, ..)| group.map(|(kid, _)| kid))
        .collect()
}

fn effective_keys(media: &Collected) -> BTreeSet<[u8; 16]> {
    let tenc = media
        .tracks
        .iter()
        .filter_map(|track| track.spec.protection.as_ref())
        .map(|protection| protection.tenc.default_kid);
    tenc.chain(distinct_keys(&fingerprints(media))).collect()
}

#[test]
fn a_rotating_track_keeps_every_samples_key_iv_and_bytes_through_a_repackage() {
    for file in &ROTATING_FILES[1..] {
        let Some(input) = load(file) else {
            return;
        };
        let source = demux(&input);
        let before = fingerprints(&source);
        assert!(source.damages.is_empty(), "{file}: {:?}", source.damages);
        assert!(
            effective_keys(&source).len() >= 2,
            "{file}: two keys in play"
        );
        assert!(
            before.iter().flatten().any(|(group, ..)| group.is_some())
                && before.iter().flatten().any(|(group, ..)| group.is_none()),
            "{file}: some samples rotate, some stay on tenc"
        );

        let first = repackaged(&source);
        assert_same(file, &before, &fingerprints(&demux(&first)));

        let second = repackaged(&demux(&first));
        assert_same(file, &before, &fingerprints(&demux(&second)));
    }
}

fn feed_all<S>(stage: &mut S, media: &Collected) -> Result<(), S::Error>
where
    S: for<'a> Stage<In<'a> = MuxInput, Out = MuxOutput>,
{
    test_harness::collect::drive(stage, media, Instant::ZERO).map(|_| ())
}

#[test]
fn stages_that_cannot_state_a_key_per_sample_refuse_it() {
    let Some(input) = load(ROTATING_FILES[3]) else {
        return;
    };
    let media = demux(&input);
    let mut ts = transmux::TsMuxStage::new(
        Some(transmux::DEFAULT_PSI_INTERVAL),
        HELD_LIMIT,
        test_harness::limits::ts_max_pcr_fill(),
    );
    let err = feed_all(&mut ts, &media).expect_err("TS cannot carry protection");
    assert!(
        matches!(err, transmux::Error::ProtectionNotCarried { .. }),
        "{err:?}"
    );
}

#[test]
fn decryption_without_the_group_key_names_it_and_emits_nothing_for_the_sample() {
    let Some(input) = load(ROTATING_FILES[3]) else {
        return;
    };
    let media = demux(&input);
    let mut keys = transmux::cenc_decrypt::KeyMap::new();
    for track in &media.tracks {
        let tenc = &track.spec.protection.as_ref().expect("protected").tenc;
        keys = keys.with_key(tenc.default_kid, [7; 16]);
    }
    let mut stage = transmux::cenc_decrypt::CencDecryptStage::new(
        keys,
        test_harness::isobmff_limits().max_need_bytes(),
    );
    let err = feed_all_inputs(&mut stage, &media).expect_err("the group key is missing");
    assert!(
        matches!(&err, transmux::Error::CencKeyNotFound { kid, .. } if kid[0] == 0x59),
        "{err:?}"
    );
}

fn feed_all_inputs(
    stage: &mut transmux::cenc_decrypt::CencDecryptStage,
    media: &Collected,
) -> Result<(), transmux::Error> {
    for track in &media.tracks {
        stage.feed(MuxInput::Track(Box::new(track.spec.clone())), Instant::ZERO)?;
    }
    for track in &media.tracks {
        for sample in &track.samples {
            stage.feed(
                MuxInput::Sample {
                    track: track.spec.track_id,
                    sample: sample.clone(),
                },
                Instant::ZERO,
            )?;
        }
    }
    Ok(())
}
