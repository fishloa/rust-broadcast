//! `isobmff::track_select` over real multiplexed CMAF: each track taken out of
//! the segments demuxes to exactly the samples it had in them (#5276).

#![cfg(feature = "cenc")]

use broadcast_core::cenc::CencScheme;
use broadcast_core::ids::TrackId;
use isobmff::track_select::{init_for_track, segment_for_track, segment_track_sizes};
use std::time::Duration;
use test_harness::collect::{
    CollectMode, Collected, CollectedTrack, cmaf_from_media, media_from_mp4, media_from_ts,
};
use transmux::{CencEncryptStage, EncryptConfig, IvGen, KeyMap, SubsamplePolicy};

const KID: [u8; 16] = [0x11; 16];
const KEY: [u8; 16] = [0x22; 16];

fn muxed() -> Collected {
    let ts = std::fs::read(test_fixtures::path("ts/h264-aac.ts")).expect("fixture");
    let media = media_from_ts(&ts).expect("demux");
    assert_eq!(media.tracks.len(), 2);
    media
}

fn essence(track: &CollectedTrack) -> Vec<(Vec<u8>, Option<i64>, Option<i64>)> {
    track
        .samples
        .iter()
        .map(|s| {
            (
                s.data.to_vec(),
                s.timing.and_then(|t| t.dts()),
                s.timing.and_then(|t| t.pts()),
            )
        })
        .collect()
}

fn decrypted(media: Collected) -> Collected {
    let mut keys = KeyMap::new();
    keys.insert(KID, KEY);
    let mut stage = transmux::cenc_decrypt::CencDecryptStage::new(
        keys,
        test_harness::isobmff_limits().max_need_bytes(),
    );
    crate::cenc_support::run(&mut stage, &media).expect("decrypt")
}

fn check(source: &Collected, after: impl Fn(Collected) -> Collected) {
    let limits = test_harness::isobmff_limits();
    let cmaf = cmaf_from_media(source, Duration::from_secs(1)).expect("mux");
    assert!(cmaf.media_segments.len() > 1);
    let whole = after(
        media_from_mp4(
            &[cmaf.init_segment.clone(), cmaf.media_segments.concat()].concat(),
            CollectMode::Seekable,
        )
        .expect("multiplexed"),
    );
    for track in &whole.tracks {
        let id = track.spec.track_id;
        let mut single = init_for_track(&cmaf.init_segment, id, &limits).expect("init");
        for segment in &cmaf.media_segments {
            let one = segment_for_track(segment, id, &limits, None).expect("segment");
            let sizes = segment_track_sizes(segment, &limits).expect("sizes");
            assert!(sizes.contains(&(id, one.len() as u64)), "{sizes:?}");
            assert_eq!(sizes.len(), 2);
            single.extend(one);
        }
        let single = after(media_from_mp4(&single, CollectMode::Seekable).expect("one track"));
        assert_eq!(single.tracks.len(), 1);
        assert_eq!(single.tracks[0].spec.track_id, id);
        assert_eq!(essence(&single.tracks[0]), essence(track));
        assert!(!track.samples.is_empty());
    }
}

#[test]
fn each_track_keeps_its_samples_and_times() {
    check(&muxed(), |media| media);
}

#[test]
fn each_track_keeps_its_protection() {
    let config = EncryptConfig::new(
        CencScheme::Cenc,
        KID,
        SubsamplePolicy::Video,
        IvGen::Counter { base: 0 },
    );
    let mut stage = CencEncryptStage::new(KEY, config).expect("config");
    let protected = crate::cenc_support::run(&mut stage, &muxed()).expect("encrypt");
    check(&protected, decrypted);
}

#[test]
fn a_track_the_init_does_not_hold_is_an_error() {
    let cmaf = cmaf_from_media(&muxed(), Duration::from_secs(1)).expect("mux");
    let absent = TrackId::new(9999);
    let limits = test_harness::isobmff_limits();
    assert!(init_for_track(&cmaf.init_segment, absent, &limits).is_err());
    let left =
        segment_for_track(&cmaf.media_segments[0], absent, &limits, None).expect("no sample");
    assert!(isobmff::BoxIter::new(&left).all(|b| {
        let kind = b.expect("box").header.box_type;
        !kind.is(b"moof") && !kind.is(b"mdat")
    }));
}

/// A segment without a sample of the track is one fragment that states the track empty, after the
/// boxes that stay, and one with samples of it takes nothing from the empty time given.
#[test]
fn a_segment_without_the_track_states_it_empty() {
    use isobmff::writer::EmptyTrack;
    let media = muxed();
    let cmaf = cmaf_from_media(&media, Duration::from_secs(1)).expect("mux");
    let limits = test_harness::isobmff_limits();
    let two = &cmaf.media_segments[..2].concat();
    let held = media.tracks[0].spec.track_id;
    let absent = TrackId::new(9999);
    assert_eq!(
        segment_for_track(two, held, &limits, Some(EmptyTrack::new(held, 0, 1))),
        segment_for_track(two, held, &limits, None)
    );
    let empty = EmptyTrack::new(absent, 90_000, 48_000);
    let one = segment_for_track(two, absent, &limits, Some(empty)).expect("a segment");
    let boxes: Vec<_> = isobmff::BoxIter::new(&one)
        .map(|item| item.expect("a box"))
        .collect();
    let moofs: Vec<_> = boxes
        .iter()
        .filter(|b| b.header.box_type.is(b"moof"))
        .collect();
    let [moof] = moofs[..] else {
        panic!("one fragment for the whole segment, not {}", moofs.len());
    };
    let moof = isobmff::movie_fragment::MovieFragmentBox::parse_body_limited(
        moof.payload(),
        &mut limits.max_zero_width_trun_samples.clone(),
        &limits,
    );
    let moof = moof.expect("a moof");
    let traf = &moof.traf[0];
    assert_eq!(traf.tfhd.track_id, absent);
    assert_eq!(traf.tfhd.default_sample_duration, Some(48_000));
    assert!(traf.trun.is_empty());
    let starts = traf.tfdt.map(|tfdt| tfdt.base_media_decode_time());
    assert_eq!(starts, Some(90_000));
}
