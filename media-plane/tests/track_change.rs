//! The segments of a programme whose source replaces a track or jumps in time (issue #5265): what
//! each one holds, and where on the timeline. Every sample's data is its own number, so the
//! produced media tells which part of the source it is.
#![cfg(feature = "std")]

use std::sync::Arc;
use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use media_plane::ingress::ProgramId;
use media_plane::segmenter::audio::{AudioFollower, AudioFollowerLimits};
use media_plane::segmenter::program::{
    IdrWaitBound, ProgramSegmenter, SegmenterConfig, SegmenterEvent, SegmenterLimits,
    SegmenterTargets, SiblingTrunks, TsHlsIdrFallback,
};
use media_plane::segmenter::subtitle::SubtitleFollower;
use media_plane::trunk::{
    RetentionClass, SegmentCursor, SegmentCursorItem, Trunk, TrunkConfig, TrunkLimits,
};
use test_harness::collect::{CollectMode, media_from_mp4, media_from_ts};
use test_harness::values::nz;
use transmux::audio_profile::AudioTrackSelector;
use transmux::{Container, Sample, TrackSpec};

const VIDEO: u32 = 1;
const AUDIO: u32 = 2;
const NEW_VIDEO: u32 = 900;
const NEW_AUDIO: u32 = 901;
const FRAME_MS: i64 = 40;
const KEY_MS: i64 = 1_000;
const AUDIO_FRAME: i64 = 1_024;
const AUDIO_RATE: i64 = 44_100;
const LENGTH_MS: i64 = 20_000;
/// Where the source's clock starts.
const BASE_MS: i64 = 7_200_000;

struct Item {
    /// When the sample is played, on a clock that does not jump.
    played_ms: i64,
    arrives_ms: i64,
    video: bool,
    track: TrackId,
    sample: Sample,
}

/// What happens to a source of 20 s of video and audio at `at_ms`.
#[derive(Clone, Copy, Debug)]
struct Change {
    at_ms: i64,
    new_video: bool,
    new_audio: bool,
    jump_ms: i64,
    /// Whether the video jumps too.
    video_jumps: bool,
    /// For how long before the change there is no audio.
    silent_ms: i64,
    /// How much later than the video the audio arrives.
    audio_late_ms: i64,
}

const NOTHING: Change = Change {
    at_ms: 8_000,
    new_video: false,
    new_audio: false,
    jump_ms: 0,
    video_jumps: true,
    silent_ms: 0,
    audio_late_ms: 0,
};

fn specs(video: u32, audio: u32) -> Vec<TrackSpec> {
    let capture = media_from_ts(&test_fixtures::read("ts/h264-aac.ts")).expect("demux");
    let mut specs: Vec<TrackSpec> = capture.tracks.into_iter().map(|t| t.spec).collect();
    specs.sort_by_key(|t| !t.config.is_video());
    specs[0].track_id = TrackId::new(video);
    specs[1].track_id = TrackId::new(audio);
    specs
}

fn source(change: Change) -> Vec<Item> {
    let specs = specs(VIDEO, AUDIO);
    let mut items = Vec::new();
    for (video, spec) in [(true, &specs[0]), (false, &specs[1])] {
        let scale = i64::from(spec.timescale.get());
        let step = if video {
            FRAME_MS * scale / 1000
        } else {
            AUDIO_FRAME
        };
        for ticks in (0..LENGTH_MS * scale / 1000).step_by(usize::try_from(step).expect("fits")) {
            let played_ms = ticks * 1000 / scale;
            let after = played_ms >= change.at_ms;
            let jumps = after && (change.video_jumps || !video);
            let jump = if jumps { change.jump_ms } else { 0 };
            if !video && (change.at_ms - change.silent_ms..change.at_ms).contains(&played_ms) {
                continue;
            }
            let dts = ticks + (BASE_MS + jump) * scale / 1000;
            let id = match (video, after) {
                (true, true) if change.new_video => NEW_VIDEO,
                (false, true) if change.new_audio => NEW_AUDIO,
                (true, _) => VIDEO,
                (false, _) => AUDIO,
            };
            let number = u32::try_from(items.len()).expect("fits");
            let sample = Sample::new(
                number.to_be_bytes().to_vec(),
                Some(dts),
                Some(dts),
                Some(u32::try_from(step).expect("fits")),
                !video || played_ms % KEY_MS == 0,
            )
            .expect("timing");
            let late = if video { 0 } else { change.audio_late_ms };
            items.push(Item {
                played_ms,
                arrives_ms: (played_ms + late).max(0),
                video,
                track: TrackId::new(id),
                sample,
            });
        }
    }
    items
}

struct AudioTrunk(Arc<Trunk>);

impl SiblingTrunks for AudioTrunk {
    fn build_audio_followers(
        &self,
        _: &Trunk,
        mapped: &[(usize, TrackSpec)],
        target: Duration,
        part: Duration,
        now: Instant,
    ) -> Vec<AudioFollower> {
        let limits = AudioFollowerLimits::for_profile(Profile::Server);
        mapped
            .iter()
            .filter_map(|(_, spec)| {
                AudioFollower::try_new(spec, &self.0, target, part, limits, now)
            })
            .collect()
    }

    fn build_subtitle_followers(
        &self,
        _: &Trunk,
        _: &[TrackSpec],
        _: Instant,
    ) -> Vec<SubtitleFollower> {
        Vec::new()
    }
}

fn trunk() -> Arc<Trunk> {
    let limits = TrunkLimits::for_profile(Profile::Server)
        .with_timed_capacity(nz(1 << 12))
        .with_segment_capacity(nz(64))
        .with_part_capacity(nz(1024));
    Trunk::new(TrunkConfig::new(limits))
}

fn config(container: Container, split: bool) -> SegmenterConfig {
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
    let config = SegmenterConfig::new(SegmenterLimits::for_profile(Profile::Server), targets)
        .with_container(container);
    if split {
        config.with_audio_rendition_sources(vec![AudioTrackSelector::Index(0)])
    } else {
        config
    }
}

/// One segment: whether it is marked, and per sample whether it is video, when the source plays it
/// and where the segment has it.
struct Served {
    marked: bool,
    lasts_ms: i64,
    samples: Vec<(bool, i64, i64)>,
}

impl Served {
    /// How far the segment has its video or audio behind the source.
    fn behind(&self, video: bool) -> Option<i64> {
        let mut of_kind = self.samples.iter().filter(|(v, ..)| *v == video);
        of_kind.next().map(|(_, played, at)| at - played)
    }

    /// The first decode time of its video, or of all it has.
    fn starts(&self, video_only: bool) -> i64 {
        let of_kind = self.samples.iter().filter(|(v, ..)| *v || !video_only);
        of_kind.map(|(.., at)| *at).min().expect("samples")
    }

    fn played(&self, video: bool) -> Vec<i64> {
        let of_kind = self.samples.iter().filter(|(v, ..)| *v == video);
        of_kind.map(|(_, played, _)| *played).collect()
    }
}

/// The segments of a rendition, each read with the init segment that `inits`
/// has for its number.
fn read(mut cursor: SegmentCursor, inits: &[(u32, Vec<u8>)], items: &[Item]) -> Vec<Served> {
    let mut out = Vec::new();
    while let Some(item) = cursor.poll() {
        let SegmentCursorItem::Segment(entry) = item else {
            panic!("the ring is large enough: {item:?}");
        };
        let seq = entry.sequence_number.value();
        assert_eq!(
            usize::try_from(seq),
            Ok(out.len() + 1),
            "no number is left out"
        );
        let mut samples = Vec::new();
        if !entry.bytes.is_empty() {
            let init = inits.iter().rev().find(|(from, _)| *from <= seq);
            let whole = [&init.expect("init").1[..], &entry.bytes].concat();
            let media = media_from_mp4(&whole, CollectMode::Seekable).expect("a segment");
            for track in &media.tracks {
                let scale = i64::from(track.spec.timescale.get());
                for sample in &track.samples {
                    let number = u32::from_be_bytes(sample.data[..].try_into().expect("a number"));
                    let item = &items[usize::try_from(number).expect("fits")];
                    let at = sample.timing.and_then(|t| t.dts()).expect("a time");
                    samples.push((item.video, item.played_ms, at * 1000 / scale));
                }
            }
        }
        out.push(Served {
            marked: entry.discontinuous,
            lasts_ms: i64::try_from(entry.duration.as_millis()).expect("fits"),
            samples,
        });
    }
    out
}

/// The segments of the programme and of its audio rendition, which starts at `start`.
fn serve(change: Change, split: bool, start: Duration) -> (Vec<Served>, Vec<Served>) {
    let items = source(change);
    let id = |new, old, is_new| if is_new { new } else { old };
    let after = specs(
        id(NEW_VIDEO, VIDEO, change.new_video),
        id(NEW_AUDIO, AUDIO, change.new_audio),
    );
    let sets = [specs(VIDEO, AUDIO), after];
    serve_items(&items, items.len(), change, sets, split, start)
}

/// [`serve`] for `items`, of which the first `numbered` are what their samples say.
fn serve_items(
    items: &[Item],
    numbered: usize,
    change: Change,
    sets: [Vec<TrackSpec>; 2],
    split: bool,
    start: Duration,
) -> (Vec<Served>, Vec<Served>) {
    let [before, after] = sets;
    let (main, audio) = (trunk(), trunk());
    let siblings = AudioTrunk(Arc::clone(&audio));
    let writer = main.writer().expect("writer");
    writer.set_tracks(before);
    let (main_cursor, audio_cursor) = (main.subscribe_segments(), audio.subscribe_segments());
    let (segmenter, _) = ProgramSegmenter::try_new_with_siblings(
        &main,
        config(Container::Fmp4, split),
        &siblings,
        Instant::ZERO,
    );
    let mut segmenter = segmenter.expect("a segmenter");
    if !start.is_zero() {
        segmenter.continue_after_reconnect(start);
    }
    let init = segmenter.init_segment().expect("init");
    let mut audio_inits = Vec::new();
    let mut inits = vec![(1, init)];
    let mut order: Vec<&Item> = items.iter().collect();
    order.sort_by_key(|i| (i.arrives_ms, !i.video));
    let mut changed = false;
    let mut events = Vec::new();
    for item in order {
        let now = Instant::from_millis(u64::try_from(item.arrives_ms).expect("fits"));
        let replaces = change.new_video || change.new_audio;
        if replaces && !changed && item.played_ms >= change.at_ms {
            changed = true;
            writer.set_tracks(after.clone());
        }
        writer.publish(item.track, RetentionClass::Timed, item.sample.clone());
        segmenter.pump(ProgramId::new(0), &main, &mut events, &siblings, now);
        let follower = segmenter.followers.first_mut();
        if let Some(init) = follower.and_then(AudioFollower::take_init) {
            let closed = audio.last_closed_segment().map_or(0, |s| s.value());
            audio_inits.push((closed + 1, init));
        }
    }
    segmenter.flush(Instant::from_millis(LENGTH_MS.unsigned_abs()));
    for event in events {
        if let SegmenterEvent::InitFrom {
            init,
            first_segment,
        } = event
        {
            inits.push((first_segment.value(), init));
        }
    }
    let of_main = read(main_cursor, &inits, &items[..numbered]);
    let of_audio = read(audio_cursor, &audio_inits, &items[..numbered]);
    (of_main, of_audio)
}

fn marks(segments: &[Served]) -> Vec<usize> {
    let marked = segments.iter().enumerate().filter(|(_, s)| s.marked);
    marked.map(|(index, _)| index).collect()
}

/// Less than one frame of the video.
fn is_in_step(audio: i64, video: i64) -> bool {
    (audio - video).abs() < FRAME_MS
}

/// The video that waits for a key frame starts as much later than the audio as
/// in the source, and the timeline goes on (it started again at zero, with the
/// audio and the video at the same time).
#[test]
fn a_replaced_track_stays_in_step_in_fmp4() {
    for (new_video, new_audio) in [(true, false), (false, true), (true, true)] {
        for (at_ms, audio_late_ms) in [
            (8_000, 0),
            (8_000, 1_300),
            (8_300, 0),
            (8_300, 600),
            (8_300, 1_300),
            (8_300, 2_500),
            (8_300, -600),
        ] {
            let change = Change {
                at_ms,
                new_video,
                new_audio,
                audio_late_ms,
                ..NOTHING
            };
            let (served, _) = serve(change, false, Duration::ZERO);
            assert_eq!(marks(&served).len(), 1, "{change:?}");
            let from = marks(&served)[0];
            assert!(served.len() > from + 2, "{change:?}");
            for segment in &served[from..] {
                let (audio, video) = (segment.behind(false), segment.behind(true));
                let (audio, video) = (audio.expect("audio"), video.expect("video"));
                assert!(is_in_step(audio, video), "{change:?}: {audio} {video}");
            }
            let punctual = if audio_late_ms == 0 {
                from
            } else {
                served.len()
            };
            for (index, pair) in served[punctual..].windows(2).enumerate() {
                let spans = pair[1].starts(true) - pair[0].starts(index > 0);
                let states = pair[0].lasts_ms;
                assert!(is_in_step(spans, states), "{change:?}: {spans} {states}");
            }
            let last = served[from - 1].samples.iter().map(|s| s.2).max();
            let next = served[from].samples.iter().map(|s| s.2).max();
            assert!(next > last, "{change:?}: the timeline goes on");
        }
    }
}

/// The first part of the segment that opens after a track change is marked before that segment
/// closes, in the programme and in its rendition.
#[test]
fn the_first_part_after_a_replaced_track_is_marked() {
    let items = source(Change {
        new_video: true,
        ..NOTHING
    });
    let (main, audio) = (trunk(), trunk());
    let siblings = AudioTrunk(Arc::clone(&audio));
    let writer = main.writer().expect("writer");
    writer.set_tracks(specs(VIDEO, AUDIO));
    let config = config(Container::Fmp4, true);
    let (segmenter, _) =
        ProgramSegmenter::try_new_with_siblings(&main, config, &siblings, Instant::ZERO);
    let mut segmenter = segmenter.expect("a segmenter");
    let mut order: Vec<&Item> = items.iter().filter(|i| i.played_ms < 9_500).collect();
    order.sort_by_key(|i| (i.arrives_ms, !i.video));
    let mut changed = false;
    for item in order {
        if item.played_ms >= NOTHING.at_ms && !std::mem::replace(&mut changed, true) {
            writer.set_tracks(specs(NEW_VIDEO, AUDIO));
        }
        writer.publish(item.track, RetentionClass::Timed, item.sample.clone());
        let now = Instant::from_millis(item.arrives_ms.unsigned_abs());
        segmenter.pump(ProgramId::new(0), &main, &mut Vec::new(), &siblings, now);
    }
    for trunk in [&main, &audio] {
        let closed = trunk.last_closed_segment().expect("segments");
        let parts = trunk.parts_in_segment(closed.saturating_next());
        let marks: Vec<bool> = parts.iter().map(|p| p.discontinuous).collect();
        assert!(marks.len() > 1 && marks[0], "{marks:?}");
        assert!(!marks[1..].contains(&true), "{marks:?}");
    }
}

/// Each segment of the rendition has the audio of the programme's segment with
/// the same number, and the same mark.
fn assert_rendition(video: &[Served], audio: &[Served], case: &str) {
    assert_eq!(marks(audio), marks(video), "{case}");
    assert_eq!(audio.len(), video.len(), "{case}");
    for (index, (video, audio)) in video.iter().zip(audio).enumerate() {
        let (of_video, of_audio) = (video.played(true), audio.played(false));
        let (first, last) = (of_video[0], of_video[of_video.len() - 1] + FRAME_MS);
        let expected = (last - first) * AUDIO_RATE / 1_000 / AUDIO_FRAME;
        let count = i64::try_from(of_audio.len()).expect("fits");
        assert!(
            (count - expected).abs() <= 4,
            "{case}: {count} frames in {index}"
        );
        let within = |at: &i64| (first - FRAME_MS..last + FRAME_MS).contains(at);
        assert!(of_audio.iter().all(within), "{case}: segment {index}");
        let behind = (audio.behind(false), video.behind(true));
        let (Some(a), Some(v)) = behind else {
            panic!("{case}: segment {index} is empty");
        };
        assert!(is_in_step(a, v), "{case}: segment {index}: {a} {v}");
    }
}

#[test]
fn an_audio_rendition_follows_the_video_over_a_jump() {
    for jump_ms in [-7_000_000, -3_600_000, -8_000, -1_500, 0, 8_000, 3_600_000] {
        for audio_late_ms in [-900, 0, 900] {
            for at_ms in [8_000, 8_300] {
                let change = Change {
                    at_ms,
                    jump_ms,
                    audio_late_ms,
                    ..NOTHING
                };
                let (video, audio) = serve(change, true, Duration::ZERO);
                assert_eq!(marks(&video).len(), usize::from(jump_ms != 0), "{change:?}");
                assert_rendition(&video, &audio, &format!("{change:?}"));
            }
        }
    }
}

/// The audio ends a while before the jump: what follows the jump is where the
/// source has it beside the video, and not where the audio ended.
#[test]
fn an_audio_rendition_is_in_step_after_a_jump_that_follows_silence() {
    for jump_ms in [-8_000, 8_000] {
        let change = Change {
            jump_ms,
            silent_ms: 700,
            ..NOTHING
        };
        let (video, audio) = serve(change, true, Duration::ZERO);
        let from = marks(&video)[0];
        for (video, audio) in video[from..].iter().zip(&audio[from..]) {
            let (a, v) = (audio.behind(false), video.behind(true));
            let (a, v) = (a.expect("audio"), v.expect("video"));
            assert!(is_in_step(a, v), "{jump_ms}: {a} {v}");
        }
    }
}

/// The clock of the audio alone starts again: the audio goes on where it was.
#[test]
fn an_audio_rendition_goes_on_when_only_its_clock_goes_back() {
    let change = Change {
        jump_ms: -3_600_000,
        video_jumps: false,
        ..NOTHING
    };
    let (video, audio) = serve(change, true, Duration::ZERO);
    assert!(marks(&video).is_empty() && marks(&audio).is_empty());
    let played: usize = audio.iter().map(|s| s.samples.len()).sum();
    assert_eq!(played, source(change).iter().filter(|i| !i.video).count());
    for (video, audio) in video.iter().zip(&audio) {
        let (a, v) = (audio.behind(false), video.behind(true));
        let (a, v) = (a.expect("audio"), v.expect("video"));
        assert!(is_in_step(a, v), "{a} {v}");
    }
}

#[test]
fn an_audio_rendition_starts_anew_with_a_replaced_track() {
    for (new_video, new_audio) in [(true, false), (false, true), (true, true)] {
        let change = Change {
            new_video,
            new_audio,
            ..NOTHING
        };
        let (video, audio) = serve(change, true, Duration::ZERO);
        assert_eq!(marks(&video).len(), 1, "{change:?}");
        assert_rendition(&video, &audio, &format!("{change:?}"));
    }
}

/// The programme keeps a second audio track, which plays on while the new video waits for its key
/// frame: the rendition starts with the video, not with that audio.
#[test]
fn an_audio_rendition_starts_with_the_video_beside_other_audio() {
    const OTHER_AUDIO: u32 = 3;
    let change = Change {
        at_ms: 8_300,
        new_video: true,
        ..NOTHING
    };
    let mut items = source(change);
    let other: Vec<Item> = items
        .iter()
        .filter(|i| !i.video)
        .map(|i| Item {
            track: TrackId::new(OTHER_AUDIO),
            sample: i.sample.clone(),
            ..*i
        })
        .collect();
    let with_other = |mut specs: Vec<TrackSpec>| {
        let mut other = specs[1].clone();
        other.track_id = TrackId::new(OTHER_AUDIO);
        specs.push(other);
        specs
    };
    let numbered = items.len();
    items.extend(other);
    let sets = [
        with_other(specs(VIDEO, AUDIO)),
        with_other(specs(NEW_VIDEO, AUDIO)),
    ];
    let (video, audio) = serve_items(&items, numbered, change, sets, true, Duration::ZERO);
    let from = marks(&video)[0];
    assert_eq!(marks(&audio), [from]);
    for (video, audio) in video[from..].iter().zip(&audio[from..]) {
        let (a, v) = (audio.behind(false), video.behind(true));
        let (a, v) = (a.expect("audio"), v.expect("video"));
        assert!(is_in_step(a, v), "{a} {v}");
        assert!(
            is_in_step(audio.lasts_ms, video.lasts_ms),
            "the playlists go on together"
        );
    }
}

/// A run that continues an earlier one starts later than zero: the rendition
/// cut on its own then, and not where the video was cut.
#[test]
fn an_audio_rendition_follows_the_video_after_a_reconnect() {
    let (video, audio) = serve(NOTHING, true, Duration::from_secs(30));
    assert_eq!(marks(&video), [0]);
    assert_rendition(&video, &audio, "a reconnect");
}

/// The tracks of `ts/h264-aac-40s.ts`, the video first, each sample with the time it is played.
struct Capture {
    specs: Vec<TrackSpec>,
    samples: Vec<(i64, usize, Sample)>,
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
    let announce = |video: Option<u32>| {
        let video = video.map(|id| {
            let mut spec = capture.specs[0].clone();
            spec.track_id = TrackId::new(id);
            spec
        });
        let audio = capture.specs[1].clone();
        writer.set_tracks(video.into_iter().chain([audio]).collect());
    };
    announce(sets[0].1);
    let (segmenter, _) = ProgramSegmenter::try_new(&main, config, Instant::ZERO);
    let mut segmenter = segmenter.expect("a segmenter");
    let mut now_playing = 0;
    let mut events = Vec::new();
    for (at, index, sample) in capture.samples.iter().take_while(|s| s.0 < 25_000) {
        if sets
            .get(now_playing + 1)
            .is_some_and(|(from, _)| at >= from)
        {
            now_playing += 1;
            announce(sets[now_playing].1);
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
    let served = serve_ts(&capture, &sets, config(Container::MpegTs, false));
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
        let served = serve_ts(&capture, sets, config(Container::MpegTs, false));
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
    let served = serve_ts(&capture, &sets, config(Container::MpegTs, false));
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

/// A new video without an IDR picture, on a route that cuts on those: after the wait that the
/// route allows it starts with another random-access point, and the audio has played on.
#[test]
fn ts_video_without_idr_joins_after_the_wait() {
    let mut capture = capture();
    let nal_type = |sample: &Sample| sample.data.get(4).map_or(0, |b| b & 0x1F);
    for (at, index, sample) in &mut capture.samples {
        if *index == 0 && *at >= 8_300 && sample.flags.is_sync {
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
    let config = config(Container::MpegTs, false)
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
    let ts = config(Container::MpegTs, false);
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
