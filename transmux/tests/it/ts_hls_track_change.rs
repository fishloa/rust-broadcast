//! A TS-HLS output whose source replaces or removes a track (issue #5265):
//! segments go on, the change is one discontinuity, and what is played stays
//! where the source has it.

use crate::ts_hls_stage::{drain, feed, finish};
use crate::ts_psi::{first_section, parse_pmt, payload_offset, pid_of};
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use core::time::Duration;
use std::collections::BTreeMap;
use test_harness::collect::{Collected, media_from_ts};
use transmux::mux_stage::{MuxInput, SegmentOut};
use transmux::{Sample, SegmentCutPolicy, StreamingTsHlsSegmenter, TrackSpec};

const VIDEO: u32 = 1;
const AUDIO: u32 = 2;
const NEW_VIDEO: u32 = 900;
const NEW_AUDIO: u32 = 901;
/// Where the source's clock starts, in milliseconds.
const BASE_MS: i64 = 500_000;
const PMT_PID: u16 = 0x1000;

/// A track of a capture, played over and over.
struct Source {
    spec: TrackSpec,
    samples: Vec<Sample>,
}

impl Source {
    fn new(media: &Collected, video: bool, id: u32) -> Self {
        let mut tracks = media.tracks.iter();
        let track = tracks
            .find(|t| t.spec.config.is_video() == video)
            .expect("the track");
        let mut spec = track.spec.clone();
        spec.track_id = TrackId::new(id);
        Self {
            spec,
            samples: track.samples.clone(),
        }
    }

    fn ticks(&self, ms: i64) -> i64 {
        ms * i64::from(self.spec.timescale.get()) / 1000
    }

    fn ms(&self, sample: &Sample) -> i64 {
        dts(sample) * 1000 / i64::from(self.spec.timescale.get())
    }

    /// What the source plays from `from` to `to`, in milliseconds.
    fn play(&self, from: i64, to: i64) -> Vec<Event> {
        let last = self.samples.last().expect("samples");
        let lasts = last.timing.and_then(|t| t.duration()).unwrap_or(0);
        let first = dts(&self.samples[0]);
        let span = dts(last) + i64::from(lasts) - first;
        let mut out = Vec::new();
        for round in 0.. {
            for sample in &self.samples {
                let mut sample = sample.clone();
                let shift = self.ticks(BASE_MS) + round * span - first;
                sample.timing.as_mut().expect("timing").shift(shift);
                let at = self.ms(&sample) - BASE_MS;
                if at >= to {
                    return out;
                }
                if at >= from {
                    out.push(Event::Sample(at, self.spec.track_id, sample));
                }
            }
        }
        out
    }
}

enum Event {
    Sample(i64, TrackId, Sample),
    Add(i64, TrackSpec),
    Remove(i64, u32),
}

impl Event {
    fn at(&self) -> i64 {
        match self {
            Self::Sample(at, ..) | Self::Add(at, _) | Self::Remove(at, _) => *at,
        }
    }
}

fn dts(sample: &Sample) -> i64 {
    sample.timing.and_then(|t| t.dts()).expect("a decode time")
}

fn capture(path: &str) -> Collected {
    media_from_ts(&test_fixtures::read(path)).expect("a capture")
}

/// The segments of `events`, which start with [`VIDEO`] and [`AUDIO`].
fn segment(
    specs: Vec<TrackSpec>,
    policy: SegmentCutPolicy,
    mut events: Vec<Event>,
) -> Vec<SegmentOut> {
    let mut seg = StreamingTsHlsSegmenter::new(
        specs,
        Duration::from_secs(2),
        usize::MAX,
        test_harness::pending_limits(),
        test_harness::limits::ts_hls_timings().with_catch_up_hold(Duration::from_secs(1)),
    )
    .expect("segmenter")
    .with_cut_policy(policy);
    events.sort_by_key(Event::at);
    let mut out = Vec::new();
    for event in events {
        match event {
            Event::Sample(_, track, sample) => feed(&mut seg, track, sample),
            Event::Add(_, spec) => seg.add_track(spec).expect("add"),
            Event::Remove(_, id) => Stage::feed(
                &mut seg,
                MuxInput::TrackRemoved {
                    track: TrackId::new(id),
                },
                Instant::ZERO,
            )
            .expect("remove"),
        }
        out.extend(drain(&mut seg));
    }
    finish(&mut seg);
    out.extend(drain(&mut seg));
    out
}

fn marks(segments: &[SegmentOut]) -> Vec<usize> {
    let marked = |(_, s): &(usize, &SegmentOut)| s.summary.discontinuous;
    let marked = segments.iter().enumerate().filter(marked);
    marked.map(|(index, _)| index).collect()
}

/// `(stream_type, PID)` of each segment's PMT.
fn pmts(segments: &[SegmentOut]) -> Vec<Vec<(u8, u16)>> {
    let pmt = |s: &SegmentOut| parse_pmt(&first_section(&s.bytes, PMT_PID).expect("a PMT"));
    segments.iter().map(pmt).collect()
}

/// Every payload packet of a PID counts on from the last one, over the whole
/// output.
fn assert_continuity(segments: &[SegmentOut]) {
    let mut counters = BTreeMap::new();
    for packet in segments.iter().flat_map(|s| s.bytes.chunks_exact(188)) {
        if payload_offset(packet) >= 188 {
            continue;
        }
        let counter = packet[3] & 0x0F;
        if let Some(last) = counters.insert(pid_of(packet), counter) {
            assert_eq!(counter, (last + 1) & 0x0F, "PID {:#x}", pid_of(packet));
        }
    }
}

/// Decode times in milliseconds of the video and of the audio, per segment.
fn times(segments: &[SegmentOut]) -> Vec<[Vec<i64>; 2]> {
    let one = |segment: &SegmentOut| {
        let media = media_from_ts(&segment.bytes).expect("a segment");
        [true, false].map(|video| {
            let of_kind =
                |t: &&test_harness::collect::CollectedTrack| t.spec.config.is_video() == video;
            let mut times = Vec::new();
            for track in media.tracks.iter().filter(of_kind) {
                let scale = i64::from(track.spec.timescale.get());
                assert!(!video || track.samples.is_empty() || track.samples[0].flags.is_sync);
                times.extend(track.samples.iter().map(|s| dts(s) * 1000 / scale));
            }
            times
        })
    };
    segments.iter().map(one).collect()
}

/// How far the output is behind the source, for the samples that `events` has
/// of the wanted kind from `from` on: one distance for all of them.
fn assert_in_step(out: &[i64], source: &[Event], tracks: [u32; 2], from: i64) -> i64 {
    let expected: Vec<i64> = source
        .iter()
        .filter_map(|e| match e {
            Event::Sample(at, id, _) if tracks.contains(&id.value()) && *at >= from => Some(*at),
            _ => None,
        })
        .collect();
    let out = &out[out.len() - expected.len()..];
    let apart: Vec<i64> = out.iter().zip(&expected).map(|(o, e)| o - e).collect();
    let (low, high) = (apart.iter().min(), apart.iter().max());
    let (low, high) = (*low.expect("samples"), *high.expect("samples"));
    assert!(high - low <= 2, "the output drifts by {} ms", high - low);
    low
}

fn announced(id: u32, source: &Source) -> TrackSpec {
    let mut spec = source.spec.clone();
    spec.track_id = TrackId::new(id);
    spec
}

#[test]
fn a_replaced_video_track_is_one_discontinuity() {
    let main = capture("ts/h264-aac.ts");
    let size = capture("ts/h264-two-resolutions.ts");
    let codec = capture("ts/legacy/mpeg2-mp2.ts");
    let (v1, a1) = (
        Source::new(&main, true, VIDEO),
        Source::new(&main, false, AUDIO),
    );
    for (name, media) in [("same", &main), ("size", &size), ("codec", &codec)] {
        let v2 = Source::new(media, true, NEW_VIDEO);
        // At a key frame of the old track, and in the middle of a group.
        for at in [5_000, 5_300] {
            for policy in [SegmentCutPolicy::AnyRap, SegmentCutPolicy::IdrOnly] {
                let case = format!("{name} at {at} {policy:?}");
                let mut events = v1.play(0, at);
                events.extend([Event::Remove(at, VIDEO)]);
                events.extend([Event::Add(at, announced(NEW_VIDEO, &v2))]);
                events.extend(v2.play(at, 14_000));
                events.extend(a1.play(0, 14_000));
                let first_key = v2.play(at, 14_000).into_iter().find_map(|e| match e {
                    Event::Sample(at, _, sample) if sample.flags.is_sync => Some(at),
                    _ => None,
                });
                let first_key = first_key.expect("a key frame");
                events.sort_by_key(Event::at);
                let specs = vec![v1.spec.clone(), a1.spec.clone()];
                let copy = v1
                    .play(0, at)
                    .into_iter()
                    .chain(v2.play(at, 14_000))
                    .chain(a1.play(0, 14_000));
                let mut source: Vec<Event> = copy.collect();
                source.sort_by_key(Event::at);

                let out = segment(specs, policy, events);
                assert_eq!(marks(&out).len(), 1, "{case}: {:?}", marks(&out));
                let change = marks(&out)[0];
                assert!(out.len() > change + 2, "{case}: segments go on");
                assert_continuity(&out);
                let pmts = pmts(&out);
                assert!(pmts[..change].iter().all(|p| *p == pmts[0]), "{case}");
                assert!(pmts[change..].iter().all(|p| *p == pmts[change]), "{case}");
                assert_eq!(pmts[change].len(), 2, "{case}: {pmts:x?}");
                assert_eq!(pmts[0][1].1, 0x101, "{case}");
                assert!(pmts[change].contains(&pmts[0][1]), "{case}: the audio PID");

                let times = times(&out);
                let of = |kind: usize| -> Vec<i64> {
                    times.iter().flat_map(|t| t[kind].clone()).collect()
                };
                let audio = assert_in_step(&of(1), &source, [AUDIO, AUDIO], 0);
                let video = assert_in_step(&of(0), &source, [NEW_VIDEO, NEW_VIDEO], first_key);
                assert!((audio - video).abs() <= 60, "{case}: {audio} {video}");
                let old = v1.play(0, at).len();
                assert_eq!(
                    of(0).len(),
                    old + v2.play(first_key, 14_000).len(),
                    "{case}"
                );
                assert_eq!(of(1).len(), a1.play(0, 14_000).len(), "{case}");
            }
        }
    }
}

#[test]
fn audio_goes_on_while_the_video_is_away() {
    let media = capture("ts/h264-aac.ts");
    let (v1, a1) = (
        Source::new(&media, true, VIDEO),
        Source::new(&media, false, AUDIO),
    );
    let v2 = Source::new(&media, true, NEW_VIDEO);
    let specs = || vec![v1.spec.clone(), a1.spec.clone()];

    let mut events = v1.play(0, 5_300);
    events.push(Event::Remove(5_300, VIDEO));
    events.extend(a1.play(0, 14_000));
    let gone = segment(specs(), SegmentCutPolicy::AnyRap, events);
    assert_eq!(marks(&gone).len(), 1);
    let from = marks(&gone)[0];
    assert!(gone.len() >= from + 3, "{} segments", gone.len());
    assert!(pmts(&gone)[from..].iter().all(|p| *p == [(0x0F, 0x101)]));
    assert_continuity(&gone);
    for segment in &gone {
        let lasts = crate::ts_hls_stage::duration(segment);
        assert!(lasts < Duration::from_secs(3), "{lasts:?}");
    }

    let mut events = v1.play(0, 5_300);
    events.push(Event::Remove(5_300, VIDEO));
    events.push(Event::Add(11_000, v2.spec.clone()));
    events.extend(v2.play(11_000, 16_000));
    events.extend(a1.play(0, 16_000));
    let back = segment(specs(), SegmentCutPolicy::IdrOnly, events);
    assert_eq!(marks(&back).len(), 2, "once as it goes, once as it returns");
    assert_continuity(&back);
    let pmts = pmts(&back);
    assert_eq!(pmts[marks(&back)[0]], [(0x0F, 0x101)]);
    let last = pmts.last().expect("segments");
    assert!(last.contains(&(0x1B, 0x100)) && last.contains(&(0x0F, 0x101)));
    let times = times(&back);
    assert_eq!(
        times.iter().map(|t| t[1].len()).sum::<usize>(),
        a1.play(0, 16_000).len(),
        "all the audio"
    );
}

#[test]
fn a_replaced_audio_track_leaves_the_video_alone() {
    let media = capture("ts/h264-aac.ts");
    let ac3 = capture("ts/dolby/ac3.ts");
    let (v1, a1) = (
        Source::new(&media, true, VIDEO),
        Source::new(&media, false, AUDIO),
    );
    for (audio, codec) in [(&media, 0x0F), (&ac3, 0x81)] {
        let a2 = Source::new(audio, false, NEW_AUDIO);
        let mut events = v1.play(0, 14_000);
        events.extend(a1.play(0, 5_300));
        events.push(Event::Remove(5_300, AUDIO));
        events.push(Event::Add(5_300, a2.spec.clone()));
        events.extend(a2.play(5_300, 14_000));
        let specs = vec![v1.spec.clone(), a1.spec.clone()];
        let out = segment(specs, SegmentCutPolicy::AnyRap, events);
        assert_eq!(marks(&out).len(), 1, "{codec:#x}");
        assert_continuity(&out);
        let pmts = pmts(&out);
        let last = pmts.last().expect("segments");
        assert_eq!(last.len(), 2, "{last:x?}");
        assert_eq!(last[0], (0x1B, 0x100));
        assert_eq!(last[1].0, codec);

        let mut source = v1.play(0, 14_000);
        source.extend(a1.play(0, 5_300));
        source.extend(a2.play(5_300, 14_000));
        source.sort_by_key(Event::at);
        let times = times(&out);
        let mut video: Vec<i64> = times.iter().flat_map(|t| t[0].clone()).collect();
        video.sort_unstable();
        assert_eq!(video.len(), v1.play(0, 14_000).len(), "all the video");
        let audio: Vec<i64> = times.iter().flat_map(|t| t[1].clone()).collect();
        let all = a1.play(0, 5_300).len() + a2.play(5_300, 14_000).len();
        assert_eq!(audio.len(), all, "all the audio");
        let video = assert_in_step(&video, &source, [VIDEO, VIDEO], 0);
        let audio = assert_in_step(&audio, &source, [NEW_AUDIO, NEW_AUDIO], 5_300);
        assert!((audio - video).abs() <= 60, "{audio} {video}");
    }
}

/// An encoder that restarts gives every track another id, and perhaps another
/// clock.
#[test]
fn a_restarted_source_is_one_discontinuity() {
    let media = capture("ts/h264-aac.ts");
    let (v1, a1) = (
        Source::new(&media, true, VIDEO),
        Source::new(&media, false, AUDIO),
    );
    let (v2, a2) = (
        Source::new(&media, true, NEW_VIDEO),
        Source::new(&media, false, NEW_AUDIO),
    );
    for jump_ms in [0, 3_600_000, -400_000] {
        let mut events = v1.play(0, 5_300);
        events.extend(a1.play(0, 5_300));
        for (old, new) in [(VIDEO, &v2), (AUDIO, &a2)] {
            events.push(Event::Remove(5_300, old));
            events.push(Event::Add(5_300, new.spec.clone()));
            for event in new.play(5_300, 14_000) {
                let Event::Sample(at, id, mut sample) = event else {
                    unreachable!("play gives samples");
                };
                let timing = sample.timing.as_mut().expect("timing");
                timing.shift(new.ticks(jump_ms));
                events.push(Event::Sample(at, id, sample));
            }
        }
        // The removals come first, as a new set is told as a whole.
        let rank = |e: &Event| match e {
            Event::Remove(..) => 0,
            Event::Add(..) => 1,
            Event::Sample(..) => 2,
        };
        events.sort_by_key(|e| (e.at(), rank(e)));
        let specs = vec![v1.spec.clone(), a1.spec.clone()];
        let out = segment(specs, SegmentCutPolicy::AnyRap, events);
        assert_eq!(marks(&out).len(), 1, "{jump_ms}");
        assert_continuity(&out);
        assert!(out.len() > marks(&out)[0] + 2, "{jump_ms}");
        let mut source = v2.play(5_300, 14_000);
        source.extend(a2.play(5_300, 14_000));
        source.sort_by_key(Event::at);
        let times = times(&out);
        let of = |kind: usize| -> Vec<i64> { times.iter().flat_map(|t| t[kind].clone()).collect() };
        let video = assert_in_step(&of(0), &source, [NEW_VIDEO, NEW_VIDEO], 6_000);
        let audio = assert_in_step(&of(1), &source, [NEW_AUDIO, NEW_AUDIO], 6_000);
        assert!((audio - video).abs() <= 60, "{jump_ms}: {audio} {video}");
    }
}

/// A source that keeps changing its tracks does not use up the PIDs.
#[test]
fn the_new_track_takes_the_pid_of_the_one_before() {
    let media = capture("ts/h264-aac.ts");
    let (v1, a1) = (
        Source::new(&media, true, VIDEO),
        Source::new(&media, false, AUDIO),
    );
    let mut events = a1.play(0, 24_000);
    for (turn, from) in (0..24_000).step_by(6_000).enumerate() {
        let id = VIDEO + 10 * u32::try_from(turn).expect("a small number");
        let video = Source::new(&media, true, id);
        if turn > 0 {
            events.push(Event::Remove(from, id - 10));
            events.push(Event::Add(from, video.spec.clone()));
        }
        events.extend(video.play(from, from + 6_000));
    }
    let specs = vec![v1.spec.clone(), a1.spec.clone()];
    let out = segment(specs, SegmentCutPolicy::AnyRap, events);
    assert_eq!(marks(&out).len(), 3);
    for pmt in pmts(&out) {
        assert_eq!(pmt.len(), 2);
        assert!(pmt.contains(&(0x1B, 0x100)) && pmt.contains(&(0x0F, 0x101)));
    }
}

/// A track that is added while the others play starts beside them, and not at
/// the start of the timeline.
#[test]
fn an_added_audio_track_starts_beside_the_video() {
    let media = capture("ts/h264-aac.ts");
    let (v1, a1) = (
        Source::new(&media, true, VIDEO),
        Source::new(&media, false, AUDIO),
    );
    let mut source = v1.play(0, 14_000);
    source.extend(a1.play(7_300, 14_000));
    let mut events = v1.play(0, 14_000);
    events.push(Event::Add(7_300, a1.spec.clone()));
    events.extend(a1.play(7_300, 14_000));
    let out = segment(vec![v1.spec.clone()], SegmentCutPolicy::AnyRap, events);
    let times = times(&out);
    let of = |kind: usize| -> Vec<i64> { times.iter().flat_map(|t| t[kind].clone()).collect() };
    let video = assert_in_step(&of(0), &source, [VIDEO, VIDEO], 0);
    let audio = assert_in_step(&of(1), &source, [AUDIO, AUDIO], 7_300);
    assert!((audio - video).abs() <= 60, "{audio} {video}");
}
