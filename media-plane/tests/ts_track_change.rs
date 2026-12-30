//! A classic TS output of a programme whose source replaces its video track, or adds or removes
//! one (issue #5265).
#![cfg(feature = "std")]

use std::sync::Arc;
use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use media_plane::ingress::ProgramId;
use media_plane::segmenter::program::{
    IdrWaitBound, ProgramSegmenter, SegmenterConfig, SegmenterLimits, SegmenterTargets,
    TsHlsIdrFallback,
};
use media_plane::trunk::{RetentionClass, SegmentCursorItem, Trunk, TrunkConfig, TrunkLimits};
use test_harness::collect::media_from_ts;
use test_harness::values::nz;
use transmux::{Container, Sample, TrackSpec};

const VIDEO: u32 = 1;
const NEW_VIDEO: u32 = 900;
const NEW_AUDIO: u32 = 901;

fn trunk() -> Arc<Trunk> {
    let limits = TrunkLimits::for_profile(Profile::Server)
        .with_timed_capacity(nz(1 << 12))
        .with_segment_capacity(nz(64))
        .with_part_capacity(nz(1024));
    Trunk::new(TrunkConfig::new(limits))
}

fn config() -> SegmenterConfig {
    let targets = SegmenterTargets {
        target_duration: Duration::from_secs(2),
        part_target: Duration::from_millis(500),
        window_segments_cap: nz(6),
        ts_idr_fallback: TsHlsIdrFallback::Never(IdrWaitBound {
            targets: 3,
            floor: Duration::from_secs(10),
        }),
        timeline_jump: Some(transmux::TimelineJumpConfig::for_profile(Profile::Server)),
    };
    SegmenterConfig::new(SegmenterLimits::for_profile(Profile::Server), targets)
        .with_container(Container::MpegTs)
}

/// The tracks of `ts/h264-aac-40s.ts`, the video first, each sample with the time it is played.
struct Capture {
    specs: Vec<TrackSpec>,
    samples: Vec<(i64, usize, Sample)>,
    /// A track without samples that joins the set at a time.
    joins: Option<(i64, TrackSpec)>,
}

fn capture() -> Capture {
    let media = media_from_ts(&test_fixtures::read("ts/h264-aac-40s.ts")).expect("demux");
    let mut tracks = media.tracks;
    tracks.sort_by_key(|t| !t.spec.config.is_video());
    let mut samples = Vec::new();
    for (index, track) in tracks.iter().enumerate() {
        let scale = i64::from(track.spec.timescale.get());
        for sample in &track.samples {
            let at = sample.timing.and_then(|t| t.dts()).expect("a time") * 1000 / scale;
            samples.push((at, index, sample.clone()));
        }
    }
    samples.sort_by_key(|(at, ..)| *at);
    let first = samples[0].0;
    for (at, ..) in &mut samples {
        *at -= first;
    }
    Capture {
        specs: tracks.into_iter().map(|t| t.spec).collect(),
        samples,
        joins: None,
    }
}

/// What a TS output has of the audio and of the video, as decode times in milliseconds.
struct TsServed {
    marks: usize,
    after_mark: usize,
    video: Vec<i64>,
    audio: Vec<i64>,
}

/// Plays `capture` for 25 s; from each time in `sets` on the video has the id beside it, or is
/// gone.
fn serve_ts(capture: &Capture, sets: &[(i64, Option<u32>)], config: SegmenterConfig) -> TsServed {
    let main = trunk();
    let writer = main.writer().expect("writer");
    let mut cursor = main.subscribe_segments();
    let announce = |video: Option<u32>, joined: bool| {
        let video = video.map(|id| {
            let mut spec = capture.specs[0].clone();
            spec.track_id = TrackId::new(id);
            spec
        });
        let audio = capture.specs[1].clone();
        let joined = capture.joins.iter().filter(|_| joined).map(|j| j.1.clone());
        writer.set_tracks(video.into_iter().chain([audio]).chain(joined).collect());
    };
    announce(sets[0].1, false);
    let (segmenter, _) = ProgramSegmenter::try_new(&main, config, Instant::ZERO);
    let mut segmenter = segmenter.expect("a segmenter");
    let (mut now_playing, mut joined) = (0, false);
    let mut events = Vec::new();
    for (at, index, sample) in capture.samples.iter().take_while(|s| s.0 < 25_000) {
        if sets
            .get(now_playing + 1)
            .is_some_and(|(from, _)| at >= from)
        {
            now_playing += 1;
            announce(sets[now_playing].1, joined);
        }
        if !joined && capture.joins.as_ref().is_some_and(|(from, _)| at >= from) {
            joined = true;
            announce(sets[now_playing].1, joined);
        }
        let track = match (index, sets[now_playing].1) {
            (0, None) => continue,
            (0, Some(id)) => TrackId::new(id),
            _ => capture.specs[1].track_id,
        };
        writer.publish(track, RetentionClass::Timed, sample.clone());
        let now = Instant::from_millis(at.unsigned_abs());
        segmenter.pump(ProgramId::new(0), &main, &mut events, &(), now);
    }
    segmenter.flush(Instant::from_millis(25_000));
    let mut served = TsServed {
        marks: 0,
        after_mark: 0,
        video: Vec::new(),
        audio: Vec::new(),
    };
    while let Some(SegmentCursorItem::Segment(entry)) = cursor.poll() {
        served.marks += usize::from(entry.discontinuous);
        served.after_mark += usize::from(served.marks > 0);
        let media = media_from_ts(&entry.bytes).expect("a segment");
        for track in &media.tracks {
            let scale = i64::from(track.spec.timescale.get());
            let times = track.samples.iter().map(|s| s.timing.and_then(|t| t.dts()));
            let times = times.map(|at| at.expect("a time") * 1000 / scale);
            if track.spec.config.is_video() {
                served.video.extend(times);
            } else {
                served.audio.extend(times);
            }
        }
    }
    served
}

/// All the audio is there, and the last video of the output is as far from it as in the source.
fn assert_audio_plays_on(capture: &Capture, served: &TsServed, from: i64) {
    let played = |index| {
        let of_track = capture.samples.iter().filter(move |s| s.1 == index);
        let in_time = of_track.filter(move |s| (from..25_000).contains(&s.0));
        in_time.map(|s| s.0).collect::<Vec<i64>>()
    };
    let (video, audio) = (played(0), played(1));
    assert_eq!(served.audio.len(), audio.len(), "no audio is lost");
    let last = |times: &[i64]| *times.last().expect("samples");
    let source = last(&video) - last(&audio);
    let output = last(&served.video) - last(&served.audio);
    assert!((source - output).abs() < 80, "{source} {output}");
}

/// The video of a TS output is cut again, and its audio does not wait for it.
#[test]
fn ts_segments_go_on_with_a_new_video_track() {
    let capture = capture();
    let sets = [(0, Some(VIDEO)), (10_300, Some(NEW_VIDEO))];
    let first_key = capture
        .samples
        .iter()
        .find(|s| s.1 == 0 && s.2.flags.is_sync);
    let first_key = first_key.expect("a key frame").0;
    let served = serve_ts(&capture, &sets, config());
    assert_eq!(served.marks, 1);
    assert!(served.after_mark >= 4, "{} segments", served.after_mark);
    assert_audio_plays_on(&capture, &served, first_key);
}

/// Video that joins audio in the middle of a group, at first or after a while without.
#[test]
fn ts_audio_plays_on_while_joining_video_waits_for_its_key_frame() {
    let capture = capture();
    let joins: [&[(i64, Option<u32>)]; 2] = [
        &[(0, None), (10_300, Some(VIDEO))],
        &[(0, Some(VIDEO)), (8_300, None), (12_300, Some(NEW_VIDEO))],
    ];
    for sets in joins {
        let served = serve_ts(&capture, sets, config());
        assert_eq!(served.marks, sets.len() - 1);
        assert_audio_plays_on(&capture, &served, 0);
    }
}

/// The same with audio that is late: the video that waits is on the audio's timeline from its first
/// frame on, not from its key frame on.
#[test]
fn ts_video_that_waits_beside_late_audio_is_in_step() {
    const LATE_MS: i64 = 2_500;
    let mut capture = capture();
    for (at, index, _) in &mut capture.samples {
        *at += if *index == 1 { LATE_MS } else { 0 };
    }
    capture.samples.sort_by_key(|(at, ..)| *at);
    let keys = capture
        .samples
        .iter()
        .filter(|s| s.1 == 0 && s.2.flags.is_sync);
    let keys: Vec<i64> = keys.map(|s| s.0).collect();
    let key = keys
        .windows(2)
        .find(|k| k[0] > 12_000 && k[1] - k[0] > 2_000);
    let joins = key.expect("a long group")[0] + 100;
    let sets = [(0, Some(VIDEO)), (6_300, None), (joins, Some(NEW_VIDEO))];
    let served = serve_ts(&capture, &sets, config());
    let last = |index: usize| {
        let of_track = capture
            .samples
            .iter()
            .filter(|s| s.1 == index && s.0 < 25_000);
        of_track.map(|s| s.0).max().expect("samples")
    };
    let source = last(0) - (last(1) - LATE_MS);
    let output = served.video.last().expect("video") - served.audio.last().expect("audio");
    assert!((source - output).abs() < 80, "{source} {output}");
}

/// The video lost three seconds that the audio, fetched ahead, has: the first picture after them
/// waits for the next one to be placed, and stays behind the gap when a track joins meanwhile.
#[test]
fn ts_a_picture_that_waits_behind_a_gap_stays_behind_it_when_a_track_joins() {
    const LATE_MS: i64 = 4_000;
    const LOST: std::ops::Range<i64> = 14_000..17_000;
    let mut capture = capture();
    for (at, index, _) in &mut capture.samples {
        *at += if *index == 0 { LATE_MS } else { 0 };
    }
    capture.samples.sort_by_key(|(at, ..)| *at);
    capture
        .samples
        .retain(|(at, index, _)| *index != 0 || !LOST.contains(at));
    let video = |s: &&(i64, usize, Sample)| s.1 == 0 && s.0 < 25_000;
    let before = capture.samples.iter().filter(video);
    let before = before.filter(|s| s.0 < LOST.start).count();
    let back = capture.samples.iter().filter(video);
    let back = back.map(|s| s.0).find(|at| *at >= LOST.end);
    let mut other = capture.specs[1].clone();
    other.track_id = TrackId::new(NEW_AUDIO);
    capture.joins = Some((back.expect("video after the gap") + 1, other));
    let served = serve_ts(&capture, &[(0, Some(VIDEO))], config());
    let holes = served.video.windows(2).map(|w| w[1] - w[0]);
    let (last_before, hole) = holes.enumerate().max_by_key(|h| h.1).expect("video");
    assert!((3_000..3_200).contains(&hole), "{hole}");
    assert_eq!(last_before + 1, before);
}

/// Makes the IDR pictures of `capture` from a time on other random-access points.
fn without_idr(capture: &mut Capture, from: i64) {
    let nal_type = |sample: &Sample| sample.data.get(4).map_or(0, |b| b & 0x1F);
    for (at, index, sample) in &mut capture.samples {
        if *index == 0 && *at >= from && sample.flags.is_sync {
            let mut data = sample.data.to_vec();
            let mut nal = 0;
            while nal + 4 < data.len() {
                let len = u32::from_be_bytes(data[nal..nal + 4].try_into().expect("a length"));
                if data[nal + 4] & 0x1F == 5 {
                    data[nal + 4] = data[nal + 4] & 0xE0 | 1;
                }
                nal += 4 + usize::try_from(len).expect("fits");
            }
            sample.data = data.into();
            assert_ne!(nal_type(sample), 5);
        }
    }
}

/// A new video without an IDR picture, on a route that cuts on those: after the wait that the
/// route allows it starts with another random-access point, and the audio has played on.
#[test]
fn ts_video_without_idr_joins_after_the_wait() {
    let mut capture = capture();
    without_idr(&mut capture, 8_300);
    let config = config()
        .with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly)
        .with_ts_idr_fallback(TsHlsIdrFallback::After(IdrWaitBound {
            targets: 1,
            floor: Duration::from_secs(3),
        }));
    let sets = [(0, Some(VIDEO)), (8_300, Some(NEW_VIDEO))];
    let served = serve_ts(&capture, &sets, config);
    assert!(served.after_mark >= 3, "{} segments", served.after_mark);
    assert_audio_plays_on(&capture, &served, 0);
}

/// A track joins while the output waits for its first IDR picture, which never comes: the wait goes
/// on from where it was, and what was held for its end is served.
#[test]
fn ts_a_track_that_joins_while_the_first_idr_is_awaited_leaves_the_wait_alone() {
    let mut capture = capture();
    without_idr(&mut capture, 0);
    let config = config()
        .with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly)
        .with_ts_idr_fallback(TsHlsIdrFallback::After(IdrWaitBound {
            targets: 1,
            floor: Duration::from_secs(5),
        }));
    let sets = [(0, Some(VIDEO))];
    let alone = serve_ts(&capture, &sets, config.clone());
    let mut other = capture.specs[1].clone();
    other.track_id = TrackId::new(NEW_AUDIO);
    capture.joins = Some((4_000, other));
    let joined = serve_ts(&capture, &sets, config);
    assert!(alone.video.len() > 400, "{} pictures", alone.video.len());
    assert_eq!(joined.video.len(), alone.video.len());
    assert_eq!(joined.audio.len(), alone.audio.len());
}

/// A set that is announced again without a change starts the TS segmenter anew:
/// what it held is published, the next segment goes on with the number and the
/// time, and is marked. The first new segment had the number of the last old
/// one, and was lost.
#[test]
fn ts_segments_go_on_when_the_same_tracks_are_announced_again() {
    let capture = media_from_ts(&test_fixtures::read("ts/h264-aac-40s.ts")).expect("demux");
    let track = capture.tracks.iter().find(|t| t.spec.config.is_video());
    let track = track.expect("video");
    let scale = i64::from(track.spec.timescale.get());
    let ms = |s: &Sample| s.timing.and_then(|t| t.dts()).expect("a time") * 1000 / scale;
    let first = ms(&track.samples[0]);
    let main = trunk();
    let writer = main.writer().expect("writer");
    let mut cursor = main.subscribe_segments();
    writer.set_tracks(vec![track.spec.clone()]);
    let ts = config();
    let (segmenter, _) = ProgramSegmenter::try_new(&main, ts, Instant::ZERO);
    let mut segmenter = segmenter.expect("a segmenter");
    let mut again = false;
    for sample in track.samples.iter().filter(|s| ms(s) - first < 20_000) {
        if ms(sample) - first >= 10_300 && !std::mem::replace(&mut again, true) {
            writer.set_tracks(vec![track.spec.clone()]);
        }
        writer.publish(track.spec.track_id, RetentionClass::Timed, sample.clone());
        segmenter.pump(
            ProgramId::new(0),
            &main,
            &mut Vec::new(),
            &(),
            Instant::ZERO,
        );
    }
    let (mut marks, mut last_end, mut number, mut frames) = (0, 0, 0, 0);
    while let Some(SegmentCursorItem::Segment(entry)) = cursor.poll() {
        number += 1;
        assert_eq!(entry.sequence_number.value(), number);
        marks += usize::from(entry.discontinuous);
        let media = media_from_ts(&entry.bytes).expect("a segment");
        let samples = &media.tracks[0].samples;
        assert!(
            ms(&samples[0]) + 1 >= last_end,
            "segment {number}: time goes back"
        );
        last_end = ms(samples.last().expect("frames"));
        frames += samples.len();
    }
    assert_eq!(marks, 1);
    // 15 s and more of the 20 s: one group waits for its key frame, one is open.
    assert!(frames > 15 * 24, "{frames} frames");
}

/// A source that starts its clock again every four seconds, with new ids each time and video that is
/// late: some new video is placed before the end of the one it replaces. The segment that closes
/// there stated 0 s, with all its pictures in it.
#[test]
fn ts_segments_of_a_loop_with_new_ids_state_what_they_hold() {
    const TURN_MS: i64 = 4_000;
    const LATE_MS: i64 = 1_500;
    let capture = capture();
    let keys = capture
        .samples
        .iter()
        .filter(|s| s.1 == 0 && s.2.flags.is_sync);
    let mut turns = vec![0];
    for (at, ..) in keys {
        if at - turns[turns.len() - 1] >= TURN_MS {
            turns.push(*at);
        }
    }
    let specs = |turn: usize| {
        let mut specs = capture.specs.clone();
        for (spec, id) in specs.iter_mut().zip([1, 2]) {
            spec.track_id = TrackId::new(u32::try_from(turn).expect("fits") * 10 + id);
        }
        specs
    };
    let turn_at = |at: i64| turns.iter().filter(|t| **t <= at).count() - 1;
    let mut fed = Vec::new();
    for (at, index, sample) in capture.samples.iter().filter(|s| s.0 < 25_000) {
        let turn = turn_at(*at);
        let spec = &specs(turn)[*index];
        let mut sample = sample.clone();
        let back = turns[turn] * i64::from(spec.timescale.get()) / 1_000;
        sample.timing.as_mut().expect("timing").shift(-back);
        let late = if *index == 0 { LATE_MS } else { 0 };
        fed.push((at + late, spec.track_id, sample));
    }
    fed.sort_by_key(|(at, ..)| *at);

    let main = trunk();
    let writer = main.writer().expect("writer");
    let mut cursor = main.subscribe_segments();
    writer.set_tracks(specs(0));
    let config = config().with_ts_cut_policy(transmux::SegmentCutPolicy::IdrOnly);
    let (segmenter, _) = ProgramSegmenter::try_new(&main, config, Instant::ZERO);
    let mut segmenter = segmenter.expect("a segmenter");
    let mut turn = 0;
    for (at, track, sample) in fed {
        if turn_at(at) != turn {
            turn = turn_at(at);
            writer.set_tracks(specs(turn));
        }
        writer.publish(track, RetentionClass::Timed, sample);
        let now = Instant::from_millis(at.unsigned_abs());
        segmenter.pump(ProgramId::new(0), &main, &mut Vec::new(), &(), now);
    }
    segmenter.flush(Instant::from_millis(27_000));
    let mut count = 0;
    while let Some(SegmentCursorItem::Segment(entry)) = cursor.poll() {
        count += 1;
        let media = media_from_ts(&entry.bytes).expect("a segment");
        let held = media.tracks.iter().filter_map(|track| {
            let scale = i64::from(track.spec.timescale.get());
            let at = |s: &Sample| s.timing.and_then(|t| t.dts()).expect("a time") * 1000 / scale;
            Some(at(track.samples.last()?) - at(&track.samples[0]))
        });
        let held = held.min().expect("a track with samples");
        let stated = i64::try_from(entry.duration.as_millis()).expect("fits");
        assert!(stated >= held, "segment {count}: {stated} ms, not {held}");
    }
    assert!(count > 8, "{count} segments");
}
