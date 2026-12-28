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
    Add(i64, Box<TrackSpec>),
    Update(i64, Box<TrackSpec>),
    Remove(i64, u32),
}

impl Event {
    fn at(&self) -> i64 {
        match self {
            Self::Sample(at, ..) | Self::Add(at, _) | Self::Update(at, _) | Self::Remove(at, _) => {
                *at
            }
        }
    }
}

fn dts(sample: &Sample) -> i64 {
    sample.timing.and_then(|t| t.dts()).expect("a decode time")
}

fn capture(path: &str) -> Collected {
    media_from_ts(&test_fixtures::read(path)).expect("a capture")
}

fn segmenter(specs: Vec<TrackSpec>, policy: SegmentCutPolicy) -> StreamingTsHlsSegmenter {
    StreamingTsHlsSegmenter::new(
        specs,
        Duration::from_secs(2),
        usize::MAX,
        test_harness::pending_limits(),
        test_harness::limits::ts_hls_timings().with_catch_up_hold(Duration::from_secs(1)),
    )
    .expect("segmenter")
    .with_cut_policy(policy)
}

/// Feeds `events` in the order of their times.
fn run(seg: &mut StreamingTsHlsSegmenter, events: Vec<Event>) -> Vec<SegmentOut> {
    let mut out = Vec::new();
    for event in sorted(events) {
        let input = match event {
            Event::Sample(_, track, sample) => {
                feed(seg, track, sample);
                out.extend(drain(seg));
                continue;
            }
            Event::Add(_, spec) | Event::Update(_, spec) => MuxInput::Track(spec),
            Event::Remove(_, id) => MuxInput::TrackRemoved {
                track: TrackId::new(id),
            },
        };
        Stage::feed(seg, input, Instant::ZERO).expect("a track change");
    }
    out
}

/// The segments of `events`, which start with `specs`.
fn segment(specs: Vec<TrackSpec>, policy: SegmentCutPolicy, events: Vec<Event>) -> Vec<SegmentOut> {
    let mut seg = segmenter(specs, policy);
    let mut out = run(&mut seg, events);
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
                events.extend([Event::Add(at, Box::new(v2.spec.clone()))]);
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
    events.push(Event::Add(11_000, Box::new(v2.spec.clone())));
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
        events.push(Event::Add(5_300, Box::new(a2.spec.clone())));
        events.extend(a2.play(5_300, 14_000));
        let specs = vec![v1.spec.clone(), a1.spec.clone()];
        let out = segment(specs, SegmentCutPolicy::AnyRap, events);
        assert_eq!(marks(&out).len(), 1, "{codec:#x}");
        assert_continuity(&out);
        let pmts = pmts(&out);
        let change = marks(&out)[0];
        assert!(pmts[..change].iter().all(|p| *p == pmts[0]), "{pmts:x?}");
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
    for jump_ms in [0, 3_600_000, 3_000, -3_000, -400_000] {
        let mut events = v1.play(0, 5_300);
        events.extend(a1.play(0, 5_300));
        for (old, new) in [(VIDEO, &v2), (AUDIO, &a2)] {
            events.push(Event::Remove(5_300, old));
            events.push(Event::Add(5_300, Box::new(new.spec.clone())));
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
            Event::Add(..) | Event::Update(..) => 1,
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
        let played = a1.play(0, 5_300).len() + a2.play(5_300, 14_000).len();
        assert_eq!(of(1).len(), played, "{jump_ms}: all the audio");
    }
}

/// The source says that its clock breaks, and it goes back by less than what
/// late audio may be behind: that is not audio played again.
#[test]
fn a_told_break_makes_no_audio_a_repetition() {
    let (v1, a1) = main_sources();
    let (v2, a2) = (renamed(&v1, NEW_VIDEO), renamed(&a1, NEW_AUDIO));
    let mut seg = segmenter(
        vec![v1.spec.clone(), a1.spec.clone()],
        SegmentCutPolicy::AnyRap,
    );
    let before = sorted([v1.play(0, 6_000), a1.play(0, 6_000)].concat_events());
    let mut out = run(&mut seg, before);
    Stage::feed(
        &mut seg,
        MuxInput::Discontinuity { track: None },
        Instant::ZERO,
    )
    .expect("a break");
    let mut after = vec![
        Event::Remove(5_200, VIDEO),
        Event::Remove(5_200, AUDIO),
        Event::Add(5_200, Box::new(v2.spec.clone())),
        Event::Add(5_200, Box::new(a2.spec.clone())),
    ];
    for (new, at) in [(&v2, 6_000), (&a2, 6_000)] {
        for event in new.play(at, 12_000) {
            if let Event::Sample(at, id, mut sample) = event {
                let timing = sample.timing.as_mut().expect("timing");
                timing.shift(new.ticks(-800));
                after.push(Event::Sample(at, id, sample));
            }
        }
    }
    out.extend(run(&mut seg, after));
    finish(&mut seg);
    out.extend(drain(&mut seg));
    let played = a1.play(0, 12_000).len();
    let heard = all(&out, false).len();
    assert!(heard.abs_diff(played) <= 1, "{heard} of {played}");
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
            events.push(Event::Add(from, Box::new(video.spec.clone())));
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
    events.push(Event::Add(7_300, Box::new(a1.spec.clone())));
    events.extend(a1.play(7_300, 14_000));
    let out = segment(vec![v1.spec.clone()], SegmentCutPolicy::AnyRap, events);
    let times = times(&out);
    let of = |kind: usize| -> Vec<i64> { times.iter().flat_map(|t| t[kind].clone()).collect() };
    let video = assert_in_step(&of(0), &source, [VIDEO, VIDEO], 0);
    let audio = assert_in_step(&of(1), &source, [AUDIO, AUDIO], 7_300);
    assert!((audio - video).abs() <= 60, "{audio} {video}");
}

/// Both tracks of `ts/h264-aac.ts` as `VIDEO` and `AUDIO`.
fn main_sources() -> (Source, Source) {
    let media = capture("ts/h264-aac.ts");
    let video = Source::new(&media, true, VIDEO);
    (video, Source::new(&media, false, AUDIO))
}

fn renamed(source: &Source, id: u32) -> Source {
    let mut spec = source.spec.clone();
    spec.track_id = TrackId::new(id);
    Source {
        spec,
        samples: source.samples.clone(),
    }
}

/// `events` delivered `late` milliseconds later than they are played.
fn late(events: Vec<Event>, late: i64) -> Vec<Event> {
    let shift = |event| match event {
        Event::Sample(at, id, sample) => Event::Sample(at + late, id, sample),
        other => other,
    };
    events.into_iter().map(shift).collect()
}

/// The decode times of the wanted kind over the whole output.
fn all(segments: &[SegmentOut], video: bool) -> Vec<i64> {
    let kind = usize::from(!video);
    times(segments)
        .into_iter()
        .flat_map(|t| t[kind].clone())
        .collect()
}

fn sorted(mut events: Vec<Event>) -> Vec<Event> {
    events.sort_by_key(Event::at);
    events
}

/// How late a track is delivered does not matter: its times say that it is on
/// the timeline that was played, also when its own first sample is older than
/// all that the new video has.
#[test]
fn a_new_audio_track_that_comes_late_stays_in_step() {
    let (v1, a1) = main_sources();
    let (v2, a2) = (renamed(&v1, NEW_VIDEO), renamed(&a1, NEW_AUDIO));
    for change in [5_000, 5_300] {
        for behind in [900, 1_300, 2_500] {
            let mut events = v1.play(0, change);
            events.extend(late(a1.play(0, change - behind), behind));
            for (old, new) in [(VIDEO, &v2), (AUDIO, &a2)] {
                events.push(Event::Remove(change, old));
                events.push(Event::Add(change, Box::new(new.spec.clone())));
            }
            events.extend(v2.play(change, 14_000));
            events.extend(late(a2.play(change, 14_000), behind));
            let specs = vec![v1.spec.clone(), a1.spec.clone()];
            let out = segment(specs, SegmentCutPolicy::AnyRap, events);
            let source = sorted([v2.play(change, 14_000), a2.play(change, 14_000)].concat_events());
            let video = assert_in_step(&all(&out, true), &source, [NEW_VIDEO; 2], 6_000);
            let audio = assert_in_step(&all(&out, false), &source, [NEW_AUDIO; 2], change);
            assert!((audio - video).abs() <= 60, "{behind}: {audio} {video}");
        }
    }
}

trait Concat {
    fn concat_events(self) -> Vec<Event>;
}

impl<const N: usize> Concat for [Vec<Event>; N] {
    fn concat_events(self) -> Vec<Event> {
        self.into_iter().flatten().collect()
    }
}

/// The video goes for a while and comes back in the middle of a group, beside
/// audio that is late.
#[test]
fn a_video_track_that_joins_late_audio_is_in_step() {
    let (v1, a1) = main_sources();
    let v2 = renamed(&v1, NEW_VIDEO);
    for behind in [500, 2_500] {
        let mut events = v1.play(0, 5_300);
        events.push(Event::Remove(5_300, VIDEO));
        events.push(Event::Add(9_100, Box::new(v2.spec.clone())));
        events.extend(v2.play(9_100, 16_000));
        events.extend(late(a1.play(0, 16_000), behind));
        let specs = vec![v1.spec.clone(), a1.spec.clone()];
        let out = segment(specs, SegmentCutPolicy::AnyRap, events);
        let source = sorted([v2.play(10_000, 16_000), a1.play(0, 16_000)].concat_events());
        let video = assert_in_step(&all(&out, true), &source, [NEW_VIDEO; 2], 10_000);
        let audio = assert_in_step(&all(&out, false), &source, [AUDIO; 2], 10_000);
        assert!((audio - video).abs() <= 60, "{behind}: {audio} {video}");
    }
}

/// A source with a key frame seldom: the audio of the new set starts long after
/// the new video did and long before its key frame.
#[test]
fn late_audio_is_in_step_with_video_that_waits_long_for_its_key_frame() {
    let (v1, a1) = main_sources();
    let (v2, a2) = (renamed(&v1, NEW_VIDEO), renamed(&a1, NEW_AUDIO));
    for (change, key, waits) in [(4_300, 7_000, true), (4_300, 8_000, false)] {
        for behind in [0, 1_300, 2_500] {
            let mut events = v1.play(0, change);
            events.extend(late(a1.play(0, change - behind), behind));
            for (old, new) in [(VIDEO, &v2), (AUDIO, &a2)] {
                events.push(Event::Remove(change, old));
                events.push(Event::Add(change, Box::new(new.spec.clone())));
            }
            events.extend(
                v2.play(change, 16_000)
                    .into_iter()
                    .map(|event| match event {
                        Event::Sample(at, id, mut sample) => {
                            sample.flags.is_sync &= at >= key;
                            Event::Sample(at, id, sample)
                        }
                        other => other,
                    }),
            );
            events.extend(late(a2.play(change, 16_000), behind));
            let specs = vec![v1.spec.clone(), a1.spec.clone()];
            let out = segment(specs, SegmentCutPolicy::AnyRap, events);
            let source = sorted([v2.play(key, 16_000), a2.play(change, 16_000)].concat_events());
            let video = assert_in_step(&all(&out, true), &source, [NEW_VIDEO; 2], key);
            let audio = assert_in_step(&all(&out, false), &source, [NEW_AUDIO; 2], change);
            let case = format!("{change} {behind}");
            assert!((audio - video).abs() <= 60, "{case}: {audio} {video}");
            if behind > 0 {
                continue;
            }
            // The segment that was open waits for the key frame, but not for
            // ever; then the audio goes ahead of the video in the new one.
            assert_eq!(marks(&out), [3], "{case}");
            let [video, audio] = &times(&out)[3];
            assert_eq!(video[0] - audio[0] < 60, waits, "{case}");
        }
    }
}

/// The audio of the new set is ahead of its video by more than the video waits
/// for its key frame, and what lies between is lost.
#[test]
fn video_is_in_step_with_audio_that_comes_early() {
    let (v1, a1) = main_sources();
    let v2 = renamed(&v1, NEW_VIDEO);
    let a2 = Source::new(&capture("ts/dolby/ac3.ts"), false, NEW_AUDIO);
    let early = 2_000;
    let mut events = v1.play(0, 5_300);
    events.extend(a1.play(0, 5_300));
    for (old, new) in [(VIDEO, &v2), (AUDIO, &a2)] {
        events.push(Event::Remove(5_300, old));
        events.push(Event::Add(5_300, Box::new(new.spec.clone())));
    }
    events.extend(v2.play(5_300, 14_000));
    let ahead = a2.play(5_300 + early, 14_000);
    events.extend(late(ahead, -early));
    let specs = vec![v1.spec.clone(), a1.spec.clone()];
    let out = segment(specs, SegmentCutPolicy::AnyRap, events);
    let source = sorted([v2.play(6_000, 14_000), a2.play(5_300 + early, 14_000)].concat_events());
    let video = assert_in_step(&all(&out, true), &source, [NEW_VIDEO; 2], 6_000);
    let audio = assert_in_step(&all(&out, false), &source, [NEW_AUDIO; 2], 5_300 + early);
    assert!((audio - video).abs() <= 60, "{audio} {video}");
}

/// A new clock and new ids: the output goes on where it was, not at the new
/// time.
#[test]
fn a_new_clock_does_not_move_the_output() {
    let (v1, _) = main_sources();
    let v2 = renamed(&v1, NEW_VIDEO);
    let mut events = v1.play(0, 5_000);
    events.push(Event::Remove(5_000, VIDEO));
    events.push(Event::Add(5_000, Box::new(v2.spec.clone())));
    for event in v2.play(5_000, 9_000) {
        if let Event::Sample(at, id, mut sample) = event {
            let timing = sample.timing.as_mut().expect("timing");
            timing.shift(v2.ticks(3_600_000));
            events.push(Event::Sample(at, id, sample));
        }
    }
    let out = segment(vec![v1.spec.clone()], SegmentCutPolicy::AnyRap, events);
    let video = all(&out, true);
    let steps = video.windows(2).map(|w| w[1] - w[0]);
    assert!(steps.max().expect("frames") < 200, "{video:?}");
}

/// The audio encoder restarts: what it repeats is left out, and what it lost
/// stays a gap, so what follows is in step, and so is what came before.
#[test]
fn replaced_audio_may_overlap_or_leave_a_gap() {
    let (v1, a1) = main_sources();
    let a2 = renamed(&a1, NEW_AUDIO);
    for resumes in [4_900, 5_900] {
        let mut events = v1.play(0, 14_000);
        events.extend(a1.play(0, 5_300));
        events.push(Event::Remove(5_300, AUDIO));
        events.push(Event::Add(5_300, Box::new(a2.spec.clone())));
        let again = a2.play(resumes, 14_000).into_iter().map(|e| match e {
            Event::Sample(at, id, sample) => Event::Sample(at.max(5_300), id, sample),
            other => other,
        });
        events.extend(again);
        let specs = vec![v1.spec.clone(), a1.spec.clone()];
        let out = segment(specs, SegmentCutPolicy::AnyRap, events);
        let from = resumes.max(5_300);
        let source =
            sorted([v1.play(0, 14_000), a1.play(0, 5_300), a2.play(from, 14_000)].concat_events());
        let video = assert_in_step(&all(&out, true), &source, [VIDEO; 2], 0);
        let audio = assert_in_step(&all(&out, false), &source, [AUDIO, NEW_AUDIO], 0);
        assert!((audio - video).abs() <= 60, "{resumes}: {audio} {video}");
    }
}

/// The same id again, after a while without: it starts with a key frame.
#[test]
fn a_video_track_that_comes_back_starts_with_a_key_frame() {
    let (v1, a1) = main_sources();
    // While the segment it left is still open, and after that has closed.
    for (back, key) in [(5_600, 6_000), (7_300, 8_000)] {
        let mut events = v1.play(0, 5_300);
        events.push(Event::Remove(5_300, VIDEO));
        events.push(Event::Add(back, Box::new(v1.spec.clone())));
        events.extend(v1.play(back, 14_000));
        events.extend(a1.play(0, 14_000));
        let specs = vec![v1.spec.clone(), a1.spec.clone()];
        let out = segment(specs, SegmentCutPolicy::AnyRap, events);
        assert_continuity(&out);
        let source = sorted([v1.play(key, 14_000), a1.play(0, 14_000)].concat_events());
        let played = v1.play(0, 5_300).len() + v1.play(key, 14_000).len();
        assert_eq!(
            all(&out, true).len(),
            played,
            "{back}: from the key frame on"
        );
        let video = assert_in_step(&all(&out, true), &source, [VIDEO; 2], key);
        let audio = assert_in_step(&all(&out, false), &source, [AUDIO; 2], 0);
        assert!((audio - video).abs() <= 60, "{back}: {audio} {video}");
    }
}

/// What every segment is stated to last adds up to what its media lasts, also
/// where audio goes ahead of the new video, and where the video goes while a cut
/// waits for its audio.
#[test]
fn stated_durations_add_up_over_a_change() {
    let (v1, a1) = main_sources();
    let (v2, a2) = (
        renamed(&v1, NEW_VIDEO),
        Source::new(&capture("ts/dolby/ac3.ts"), false, NEW_AUDIO),
    );
    let ahead = {
        let mut events = v1.play(0, 5_300);
        events.extend(a1.play(0, 5_300));
        for (old, new) in [(VIDEO, &v2), (AUDIO, &a2)] {
            events.push(Event::Remove(5_300, old));
            events.push(Event::Add(5_300, Box::new(new.spec.clone())));
            events.extend(new.play(5_300, 14_000));
        }
        events
    };
    let waiting = {
        let mut events = v1.play(0, 4_100);
        events.push(Event::Remove(4_100, VIDEO));
        events.extend(late(a1.play(0, 14_000), 500));
        events
    };
    for (name, events) in [("ahead", ahead), ("waiting", waiting)] {
        let specs = vec![v1.spec.clone(), a1.spec.clone()];
        let out = segment(specs, SegmentCutPolicy::AnyRap, events);
        let mut at = 0;
        for (index, (segment, [video, audio])) in out.iter().zip(times(&out)).enumerate() {
            let first = video.iter().chain(&audio).min().expect("media") - 100;
            assert!(
                (first - at).abs() < 120,
                "{name}: segment {index} at {first}, not {at}"
            );
            let lasts = crate::ts_hls_stage::duration(segment);
            at += i64::try_from(lasts.as_millis()).expect("fits");
        }
    }
}

/// An audio track that is gone has no more audio to wait for.
#[test]
fn a_cut_does_not_wait_for_audio_that_is_gone() {
    let (v1, a1) = main_sources();
    let specs = vec![v1.spec.clone(), a1.spec.clone()];
    let mut events = v1.play(0, 8_040);
    events.extend(a1.play(0, 6_500));
    events.push(Event::Remove(6_500, AUDIO));
    let mut seg = segmenter(specs, SegmentCutPolicy::AnyRap);
    let mut out = run(&mut seg, events);
    out.extend(drain(&mut seg));
    let video: usize = times(&out).iter().map(|t| t[0].len()).sum();
    assert_eq!(video, v1.play(0, 8_000).len(), "cut at the key frame");
}

/// Another codec under the same id is another track: the open segment keeps the
/// old one.
#[test]
fn another_codec_under_the_same_id_is_one_discontinuity() {
    let (v1, a1) = main_sources();
    let ac3 = Source::new(&capture("ts/dolby/ac3.ts"), false, AUDIO);
    let mpeg2 = Source::new(&capture("ts/legacy/mpeg2-mp2.ts"), true, VIDEO);
    for (new, kept) in [(&ac3, &v1), (&mpeg2, &a1)] {
        let old = if new.spec.config.is_video() { &v1 } else { &a1 };
        let mut events = kept.play(0, 14_000);
        events.extend(old.play(0, 5_300));
        events.push(Event::Update(5_300, Box::new(new.spec.clone())));
        events.extend(new.play(5_300, 14_000));
        let specs = vec![v1.spec.clone(), a1.spec.clone()];
        let out = segment(specs, SegmentCutPolicy::AnyRap, events);
        assert_eq!(marks(&out).len(), 1);
        assert_continuity(&out);
        let change = marks(&out)[0];
        let pmts = pmts(&out);
        assert!(pmts[..change].iter().all(|p| *p == pmts[0]), "{pmts:x?}");
        assert_ne!(pmts[change], pmts[0]);
        assert!(pmts[change..].iter().all(|p| *p == pmts[change]));
        let source = sorted([kept.play(0, 14_000), new.play(6_500, 14_000)].concat_events());
        let video = assert_in_step(&all(&out, true), &source, [VIDEO; 2], 6_500);
        let audio = assert_in_step(&all(&out, false), &source, [AUDIO; 2], 6_500);
        assert!((audio - video).abs() <= 60, "{audio} {video}");
    }
}

/// The case that the fuzz target `transmux_segmenters` met: a removal is taken once, ends the
/// track, and leaves the other one alone. All that came before it is in the output.
#[test]
fn a_removed_track_is_gone_until_it_is_announced_again() {
    let (video, audio) = main_sources();
    for (gone, stays) in [(&video, &audio), (&audio, &video)] {
        let specs = vec![video.spec.clone(), audio.spec.clone()];
        let mut seg = segmenter(specs, SegmentCutPolicy::AnyRap);
        let mut played = video.play(0, 5_000);
        played.extend(audio.play(0, 5_000));
        let count = |events: &[Event], id: TrackId| {
            let of_track = |e: &&Event| matches!(e, Event::Sample(_, track, _) if *track == id);
            events.iter().filter(of_track).count()
        };
        let fed = [&video, &audio].map(|s| count(&played, s.spec.track_id));
        let mut out = run(&mut seg, played);

        let id = gone.spec.track_id;
        let removal = || MuxInput::TrackRemoved { track: id };
        Stage::feed(&mut seg, removal(), Instant::ZERO).expect("a removal");
        let held: Vec<_> = seg.tracks().map(|t| t.track_id).collect();
        assert_eq!(held, [stays.spec.track_id]);
        let unannounced = |result: transmux::Result<()>| matches!(result, Err(transmux::Error::UnannouncedTrack { track, .. }) if track == id);
        assert!(unannounced(Stage::feed(&mut seg, removal(), Instant::ZERO)));
        let sample = gone.samples[0].clone();
        let late = MuxInput::Sample { track: id, sample };
        assert!(unannounced(Stage::feed(&mut seg, late, Instant::ZERO)));

        finish(&mut seg);
        out.extend(drain(&mut seg));
        let got = [true, false].map(|video| all(&out, video).len());
        assert_eq!(got, fed);

        let mut seg = segmenter(vec![gone.spec.clone()], SegmentCutPolicy::AnyRap);
        Stage::feed(&mut seg, removal(), Instant::ZERO).expect("a removal");
        let back = MuxInput::Track(Box::new(gone.spec.clone()));
        Stage::feed(&mut seg, back, Instant::ZERO).expect("the track again");
        feed(&mut seg, id, gone.samples[0].clone());
    }
}

/// Found by the fuzz target `transmux_segmenters`: video that starts with the first audio held, or
/// before it, closed a segment without a sample.
#[test]
fn video_that_joins_at_the_first_audio_closes_no_empty_segment() {
    let (video, audio) = main_sources();
    for from in [0, 500] {
        let mut events = vec![Event::Remove(-3, VIDEO)];
        events.extend(audio.play(from, 6_000));
        events.push(Event::Add(from + 30, Box::new(video.spec.clone())));
        events.extend(late(video.play(0, 6_000), from + 40));
        let specs = vec![video.spec.clone(), audio.spec.clone()];
        let out = segment(specs, SegmentCutPolicy::AnyRap, events);
        assert!(out.iter().all(|s| !s.tracks.is_empty()), "{from}");
        let fed = |s: &Source, from| s.play(from, 6_000).len();
        assert_eq!(all(&out, true).len(), fed(&video, 0), "{from}");
        assert_eq!(all(&out, false).len(), fed(&audio, from), "{from}");
    }
}

/// Found by the fuzz target `transmux_segmenters`: when only a track that has not joined yet holds
/// samples at the end, there was a segment without a sample before its own.
#[test]
fn a_track_that_has_not_joined_at_the_end_is_in_one_marked_segment() {
    let (video, audio) = main_sources();
    let new = renamed(&audio, NEW_AUDIO);
    let specs = vec![video.spec.clone(), audio.spec.clone()];
    let mut seg = segmenter(specs, SegmentCutPolicy::AnyRap);
    let mut events = video.play(0, 1_000);
    events.extend(audio.play(0, 1_000));
    let mut out = run(&mut seg, events);
    Stage::feed(&mut seg, MuxInput::Flush, Instant::ZERO).expect("a flush");
    let mut events = vec![
        Event::Remove(1_000, VIDEO),
        Event::Add(1_000, Box::new(new.spec.clone())),
    ];
    events.extend(new.play(1_000, 2_000));
    out.extend(run(&mut seg, events));
    finish(&mut seg);
    out.extend(drain(&mut seg));
    let samples = |s: &SegmentOut| s.tracks.iter().map(|t| t.samples).sum::<u32>();
    assert!(out.iter().all(|s| samples(s) > 0));
    assert_eq!(marks(&out), [out.len() - 1]);
    let fed = audio.play(0, 1_000).len() + new.play(1_000, 2_000).len();
    assert_eq!(all(&out, false).len(), fed);
}

/// Found by the fuzz target `transmux_segmenters`: after a break whose first sample is refused, the
/// next break closed a segment without a sample.
#[test]
fn a_break_after_a_refused_sample_closes_no_empty_segment() {
    let (_, audio) = main_sources();
    let second = renamed(&audio, NEW_AUDIO);
    let mut seg = StreamingTsHlsSegmenter::new(
        vec![audio.spec.clone(), second.spec.clone()],
        Duration::from_secs(2),
        usize::MAX,
        test_harness::collect::pending_limits_with_samples(1),
        test_harness::limits::ts_hls_timings().with_catch_up_hold(Duration::from_secs(1)),
    )
    .expect("segmenter");
    let mut give = |input| Stage::feed(&mut seg, input, Instant::ZERO).is_ok();
    let sample = |source: &Source, index: usize| MuxInput::Sample {
        track: source.spec.track_id,
        sample: source.samples[index].clone(),
    };
    assert!(give(sample(&audio, 0)) && give(sample(&second, 0)));
    for (index, taken) in [(1, false), (2, true)] {
        let track = Some(audio.spec.track_id);
        assert!(give(MuxInput::Discontinuity { track }));
        assert_eq!(give(sample(&audio, index)), taken, "{index}");
    }
    finish(&mut seg);
    let out = drain(&mut seg);
    assert!(out.iter().all(|s| !s.tracks.is_empty()));
    assert_eq!(marks(&out), [1]);
}

/// Video that is announced and stays silent does not hold the open segment for longer than players
/// allow, and what the audio may be ahead of it is taken off the wait.
#[test]
fn a_segment_waits_for_silent_video_for_two_targets_less_the_hold() {
    let (video, audio) = main_sources();
    for (hold, lasts) in [(1_000, 3_000), (500, 3_500), (3_000, 2_000)] {
        let mut seg = StreamingTsHlsSegmenter::new(
            vec![video.spec.clone(), audio.spec.clone()],
            Duration::from_secs(2),
            usize::MAX,
            test_harness::pending_limits(),
            test_harness::limits::ts_hls_timings().with_catch_up_hold(Duration::from_millis(hold)),
        )
        .expect("segmenter");
        let mut events = video.play(0, 4_300);
        events.extend(audio.play(0, 16_000));
        events.push(Event::Remove(4_300, VIDEO));
        let new = renamed(&video, NEW_VIDEO);
        events.push(Event::Add(4_300, Box::new(new.spec.clone())));
        let mut out = run(&mut seg, events);
        finish(&mut seg);
        out.extend(drain(&mut seg));
        let stated: Vec<_> = out
            .iter()
            .map(|s| crate::ts_hls_stage::duration(s).as_millis())
            .collect();
        assert_eq!(marks(&out), [3], "{hold}");
        assert!(
            (lasts..lasts + 30).contains(&stated[2]),
            "{hold}: {stated:?}"
        );
        assert!(
            stated.iter().all(|lasts| *lasts < 4_000),
            "{hold}: {stated:?}"
        );
    }
}
