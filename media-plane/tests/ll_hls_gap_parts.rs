//! LL-HLS parts and segments of a programme whose video disappears for a
//! while (issue #5267), measured on the served bytes and the durations the
//! trunk holds: no part longer than the part target, the parts of a segment
//! adding up to its stated duration, no segment above the target duration, no
//! frame lost or served twice, and sound and picture as far apart after the
//! gap as before it. The parts come out during the gap, led by the audio
//! while the video is absent.
#![cfg(feature = "std")]

use std::sync::Arc;
use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use media_plane::ids::SegmentSeq;
use media_plane::ingress::ProgramId;
use media_plane::segmenter::audio::{AudioFollower, AudioFollowerLimits};
use media_plane::segmenter::program::{
    ProgramSegmenter, SegmenterConfig, SegmenterLimits, SegmenterTargets, SiblingTrunks,
    TsHlsIdrFallback,
};
use media_plane::segmenter::subtitle::SubtitleFollower;
use media_plane::trunk::{
    RetentionClass, SegmentCursorItem, Trunk, TrunkConfig, TrunkLimits, TrunkWriter,
};
use test_harness::collect::{
    CollectMode, Collected, CollectedTrack, media_from_mp4, media_from_ts,
};
use test_harness::values::nz;
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{Sample, TrackSpec};

const VIDEO: usize = 0;
const RETURNED_TRACK: u32 = 77;
const FPS: i64 = 25;
const AUDIO_SAMPLES_PER_FRAME: i64 = 1024;
const GAP_AT_S: f64 = 20.0;
const LENGTH_S: f64 = 60.0;
const TARGET: Duration = Duration::from_secs(1);
const PART_TARGET: Duration = Duration::from_millis(250);
const ANCHOR_WAIT: Duration = Duration::from_millis(750);
/// The longest a picture of the capture is shown after it is decoded.
const REORDER_S: f64 = 0.4;

fn dts(sample: &Sample) -> i64 {
    sample.timing.and_then(|t| t.dts()).expect("a decode time")
}

fn seconds(sample: &Sample, spec: &TrackSpec) -> f64 {
    dts(sample) as f64 / f64::from(spec.timescale.get())
}

fn shown(sample: &Sample, spec: &TrackSpec) -> f64 {
    let pts = sample.timing.and_then(|t| t.pts()).expect("a time");
    pts as f64 / f64::from(spec.timescale.get())
}

/// The committed capture's pictures and sound on a regular grid, for as long
/// as asked: 25 fps video (a key frame every second) and 1024-sample audio
/// frames.
fn source(length_s: f64) -> Collected {
    let capture = media_from_ts(&test_fixtures::read("ts/h264-aac-40s.ts")).expect("demux");
    let mut tracks: Vec<CollectedTrack> = capture.tracks.clone();
    tracks.sort_by_key(|t| !t.spec.config.is_video());
    tracks.truncate(2);
    for (index, track) in tracks.iter_mut().enumerate() {
        track.spec.track_id = TrackId::new(u32::try_from(index).expect("fits") + 1);
        let scale = i64::from(track.spec.timescale.get());
        let is_video = track.spec.config.is_video();
        let step = if is_video {
            scale / FPS
        } else {
            let rate = i64::from(track.spec.config.audio_sample_rate().expect("rate"));
            AUDIO_SAMPLES_PER_FRAME * scale / rate
        };
        let first = track.samples.iter().position(|s| s.flags.is_sync).unwrap();
        let last = track.samples.iter().rposition(|s| s.flags.is_sync).unwrap();
        let round = track.samples[first..last].to_vec();
        let mut grid = Vec::new();
        for (n, sample) in round.iter().cycle().enumerate() {
            let at = i64::try_from(n).expect("fits") * step;
            if at as f64 / scale as f64 >= length_s {
                break;
            }
            let offset = sample.timing.and_then(|t| t.pts()).unwrap() - dts(sample);
            let mut sample = sample.clone();
            let base = scale + at;
            sample.timing = Sample::new(
                vec![0u8],
                Some(base),
                Some(base + if is_video { offset } else { 0 }),
                Some(u32::try_from(step).expect("fits")),
                true,
            )
            .expect("timing")
            .timing;
            if is_video {
                sample.flags.is_sync = n % usize::try_from(FPS).expect("fits") == 0;
            }
            grid.push(sample);
        }
        track.samples = grid;
    }
    Collected::new(tracks, capture.movie_timescale)
}

/// When each sample arrives if the source's video is lost for `lost_video_s`
/// seconds from [`GAP_AT_S`] on (nothing lost when zero), and whether it is
/// lost.
fn arrivals(media: &Collected, lost_video_s: f64) -> Vec<(f64, usize, Sample)> {
    arrivals_without(media, lost_video_s, false)
}

/// The same when the video of those seconds is not lost but `late`: it all
/// arrives when the stretch is over.
fn arrivals_without(media: &Collected, lost_video_s: f64, late: bool) -> Vec<(f64, usize, Sample)> {
    let mut all = Vec::new();
    for (index, track) in media.tracks.iter().enumerate() {
        let mut at = 0.0_f64;
        for sample in &track.samples {
            let ready = seconds(sample, &track.spec).max(shown(sample, &track.spec) - REORDER_S);
            at = at.max(ready);
            if index == VIDEO && lost_video_s > 0.0 {
                let from = 1.0 + GAP_AT_S;
                let t = seconds(sample, &track.spec);
                if t >= from && t < from + lost_video_s {
                    if !late {
                        continue;
                    }
                    at = at.max(from + lost_video_s);
                }
            }
            all.push((at, index, sample.clone()));
        }
    }
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    all
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Output {
    Fmp4,
    SplitAudio,
    /// Muxed fMP4 from a source that delivers each track in pieces of its own.
    InPieces,
}

const OUTPUTS: [Output; 2] = [Output::Fmp4, Output::SplitAudio];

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

fn trunk() -> (Arc<Trunk>, TrunkWriter) {
    let limits = TrunkLimits::for_profile(Profile::Server)
        .with_timed_capacity(nz(1 << 14))
        .with_segment_capacity(nz(512))
        .with_part_capacity(nz(1 << 12));
    let trunk = Trunk::new(TrunkConfig::new(limits));
    let writer = trunk.writer().expect("writer");
    (trunk, writer)
}

fn config(output: Output) -> SegmenterConfig {
    let limits = SegmenterLimits::for_profile(Profile::Server).with_anchor_wait(ANCHOR_WAIT);
    let targets = SegmenterTargets {
        target_duration: TARGET,
        part_target: PART_TARGET,
        window_segments_cap: nz(6),
        ts_idr_fallback: TsHlsIdrFallback::Never(media_plane::segmenter::program::IdrWaitBound {
            targets: 3,
            floor: Duration::from_secs(10),
        }),
        timeline_jump: Some(transmux::TimelineJumpConfig::for_profile(Profile::Server)),
    };
    let config = SegmenterConfig::new(limits, targets);
    match output {
        Output::Fmp4 => config.with_live_multiplex(true),
        Output::InPieces => config,
        Output::SplitAudio => config
            .with_live_multiplex(true)
            .with_audio_rendition_sources(vec![
                transmux::audio_profile::AudioTrackSelector::Index(0),
            ]),
    }
}

/// The payload bytes of the video and audio samples in a fragment
/// (`moof`+`mdat`) whose `ftyp`/`moov` is `init`.
fn payloads(bytes: &[u8], init: &[u8]) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let whole = [init, bytes].concat();
    let media = media_from_mp4(&whole, CollectMode::Seekable).expect("fMP4");
    let mut video = Vec::new();
    let mut audio = Vec::new();
    for track in &media.tracks {
        let out = if track.spec.config.is_video() {
            &mut video
        } else {
            &mut audio
        };
        for sample in &track.samples {
            out.push(sample.data.to_vec());
        }
    }
    (video, audio)
}

struct SeenPart {
    duration: Duration,
    video: Vec<Vec<u8>>,
    audio: Vec<Vec<u8>>,
}

struct SeenSegment {
    sequence: u32,
    /// Where it starts on its trunk's timeline.
    starts: Duration,
    duration: Duration,
    discontinuous: bool,
    break_after: Option<Duration>,
    video: Vec<Vec<u8>>,
    audio: Vec<Vec<u8>>,
}

struct Served {
    /// Every part the trunk held, per segment, in the order they were cut.
    parts: Vec<(u32, Vec<SeenPart>)>,
    segments: Vec<SeenSegment>,
    /// The delivery times (seconds) at which the parts that carry the audio
    /// were published.
    audio_parts_at: Vec<f64>,
    /// The delivery time (seconds) of the last video frame served before the
    /// lost stretch (the wall clock when the video stopped coming).
    video_stopped_at: Option<f64>,
    /// The output tracks' presentation times, video then audio.
    /// Split audio: the audio rendition's segments (the separate trunk).
    rendition: Vec<SeenSegment>,
}

fn serve(output: Output, media: &Collected, lost_video_s: f64) -> Served {
    serve_arrivals(output, media, lost_video_s, arrivals(media, lost_video_s))
}

fn serve_arrivals(
    output: Output,
    media: &Collected,
    lost_video_s: f64,
    arrivals: Vec<(f64, usize, Sample)>,
) -> Served {
    let (main, writer) = trunk();
    let (audio, _audio_writer) = trunk();
    writer.set_tracks(media.tracks.iter().map(|t| t.spec.clone()).collect());
    let siblings = AudioTrunk(Arc::clone(&audio));
    let mut cursor = main.subscribe_segments();
    let mut audio_cursor = audio.subscribe_segments();
    let (segmenter, _) =
        ProgramSegmenter::try_new_with_siblings(&main, config(output), &siblings, Instant::ZERO);
    let mut segmenter = segmenter.expect("a segmenter");
    let init = segmenter.init_segment().expect("init");
    let audio_init = segmenter
        .followers
        .first_mut()
        .and_then(AudioFollower::take_init);
    let mut now = Instant::ZERO;
    let mut audio_parts_at = Vec::new();
    let mut video_stopped_at = None;
    let mut seen_part_keys: Vec<(u32, u32)> = Vec::new();
    let gap_from = 1.0 + GAP_AT_S;
    for (at, index, sample) in arrivals {
        if index == VIDEO && lost_video_s > 0.0 {
            let t = seconds(&sample, &media.tracks[VIDEO].spec);
            if t < gap_from {
                video_stopped_at = Some(at);
            }
        }
        now = Instant::from_micros((at.max(0.0) * 1e6) as u64);
        writer.publish(
            media.tracks[index].spec.track_id,
            RetentionClass::Timed,
            sample,
        );
        let mut events = Vec::new();
        segmenter.pump(ProgramId::new(0), &main, &mut events, &siblings, now);
        let carrier = match output {
            Output::SplitAudio => &audio,
            _ => &main,
        };
        if let Some(open) = carrier.open_segment() {
            for part in carrier.parts_in_segment(open) {
                let key = (part.segment_number.value(), part.part_index.value());
                if seen_part_keys.contains(&key) {
                    continue;
                }
                seen_part_keys.push(key);
                audio_parts_at.push(at);
            }
        }
    }
    segmenter.flush(now);
    let mut segments = Vec::new();
    let mut closed = Vec::new();
    while let Some(item) = cursor.poll() {
        if let SegmentCursorItem::Segment(entry) = item {
            let (video, audio) = payloads(&entry.bytes, &init);
            closed.push(SeenSegment {
                sequence: entry.sequence_number.value(),
                starts: Duration::from_nanos(entry.timeline_position.as_nanos()),
                duration: entry.duration,
                discontinuous: entry.discontinuous,
                break_after: entry.break_after,
                video,
                audio,
            });
        }
    }
    segments.append(&mut closed);
    let mut parts = Vec::new();
    for segment in &segments {
        if audio_led_skip(output, segment) {
            continue;
        }
        let held = main.parts_in_segment(SegmentSeq::new(segment.sequence));
        let seen: Vec<SeenPart> = held
            .into_iter()
            .map(|p| {
                let (video, audio) = payloads(&p.bytes, &init);
                SeenPart {
                    duration: p.duration,
                    video,
                    audio,
                }
            })
            .collect();
        parts.push((segment.sequence, seen));
    }
    let audio_segments: Vec<SeenSegment> = {
        let mut out = Vec::new();
        while let Some(item) = audio_cursor.poll() {
            if let SegmentCursorItem::Segment(entry) = item {
                out.push(entry);
            }
        }
        out.into_iter()
            .map(|entry| SeenSegment {
                sequence: entry.sequence_number.value(),
                starts: Duration::from_nanos(entry.timeline_position.as_nanos()),
                duration: entry.duration,
                discontinuous: entry.discontinuous,
                break_after: entry.break_after,
                video: Vec::new(),
                audio: payloads(&entry.bytes, audio_init.as_deref().unwrap_or(&[])).1,
            })
            .collect()
    };
    let rendition = if output == Output::SplitAudio {
        audio_segments
    } else {
        Vec::new()
    };
    Served {
        parts,
        segments,
        audio_parts_at,
        video_stopped_at,
        rendition,
    }
}

fn audio_led_skip(output: Output, segment: &SeenSegment) -> bool {
    segment.video.is_empty() && (output == Output::SplitAudio || segment.audio.is_empty())
}

/// The payloads of the samples the source fed, video then audio, in order.
fn fed_payloads(media: &Collected, lost_video_s: f64) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let mut video = Vec::new();
    let mut audio = Vec::new();
    for (at, index, sample) in arrivals(media, lost_video_s) {
        let _ = at;
        if index == VIDEO {
            video.push(sample.data.to_vec());
        } else {
            audio.push(sample.data.to_vec());
        }
    }
    (video, audio)
}

/// A duration as `EXT-X-TARGETDURATION` counts it: to the nearest second.
fn rounded_secs(duration: Duration) -> u64 {
    (duration + Duration::from_millis(500)).as_secs()
}

/// No rounded segment duration is above the target duration, no part is
/// longer than the part target, and the parts of a segment add up to it.
fn assert_within_the_targets(served: &Served, output: Output, what: &str) {
    for segment in &served.segments {
        let rounded = rounded_secs(segment.duration);
        assert!(
            rounded <= TARGET.as_secs(),
            "{output:?} {what}: segment {} states {:?} > TARGETDURATION {TARGET:?}",
            segment.sequence,
            segment.duration
        );
    }
    for segment in audio_segments(served, output) {
        assert!(
            rounded_secs(segment.duration) <= TARGET.as_secs(),
            "{output:?} {what}: audio rendition segment {} states {:?} > TARGETDURATION {TARGET:?}",
            segment.sequence,
            segment.duration
        );
    }
    for (seq, parts) in &served.parts {
        let sum: Duration = parts.iter().map(|p| p.duration).sum();
        let segment = served
            .segments
            .iter()
            .find(|s| s.sequence == *seq)
            .expect("a closed segment");
        for part in parts {
            assert!(
                part.duration <= PART_TARGET,
                "{output:?} {what}: segment {seq} part {:?} > {PART_TARGET:?}",
                part.duration
            );
        }
        let slack = Duration::from_nanos(parts.len() as u64 + 2);
        assert!(
            sum.abs_diff(segment.duration) <= slack,
            "{output:?} {what}: segment {seq} states {:?}, parts add up to {sum:?}",
            segment.duration
        );
    }
}

#[test]
fn video_gaps_keep_parts_within_the_part_target_and_the_segments_add_up() {
    let media = source(LENGTH_S);
    for gap in [2.0_f64, 5.0, 10.0] {
        for output in OUTPUTS {
            let served = serve(output, &media, gap);
            assert!(
                !served.segments.is_empty(),
                "{output:?} gap {gap}: no segment"
            );
            assert_within_the_targets(&served, output, &format!("gap {gap}"));
        }
    }
}

/// The segments that carry the output's audio: the audio trunk's for a
/// split-audio route, the leader's own for a muxed one.
fn audio_segments(served: &Served, output: Output) -> &[SeenSegment] {
    match output {
        Output::SplitAudio => &served.rendition,
        _ => &served.segments,
    }
}

/// Every sample the source had is served once, and none other: the segments'
/// payloads, video then audio, equal the payloads fed.
#[test]
fn no_frame_is_lost_or_served_twice_over_a_video_gap() {
    let media = source(LENGTH_S);
    for gap in [0.0_f64, 2.0, 5.0, 10.0] {
        let (want_video, want_audio) = fed_payloads(&media, gap);
        for output in OUTPUTS {
            let served = serve(output, &media, gap);
            let mut got_video = Vec::new();
            let mut got_audio = Vec::new();
            for segment in &served.segments {
                got_video.extend(segment.video.iter().cloned());
            }
            for segment in audio_segments(&served, output) {
                got_audio.extend(segment.audio.iter().cloned());
            }
            assert_eq!(
                got_video.len(),
                want_video.len(),
                "{output:?} gap {gap}: video samples served"
            );
            assert!(
                got_video == want_video,
                "{output:?} gap {gap}: video samples differ from the source"
            );
            assert_eq!(
                got_audio.len(),
                want_audio.len(),
                "{output:?} gap {gap}: audio samples served"
            );
            assert!(
                got_audio == want_audio,
                "{output:?} gap {gap}: audio samples differ from the source"
            );
        }
    }
}

/// A part in a segment whose parts carry no video carries audio only (the
/// audio led it while the video was absent), and every part's samples are
/// the samples its segment holds.
#[test]
fn the_parts_of_a_segment_hold_its_samples() {
    let media = source(LENGTH_S);
    let served = serve(Output::Fmp4, &media, 5.0);
    let mut audio_led = 0;
    for (seq, parts) in &served.parts {
        let segment = served
            .segments
            .iter()
            .find(|s| s.sequence == *seq)
            .expect("a closed segment");
        let mut video: Vec<&Vec<u8>> = Vec::new();
        let mut audio: Vec<&Vec<u8>> = Vec::new();
        for part in parts {
            if part.video.is_empty() && !part.audio.is_empty() {
                audio_led += 1;
            }
            video.extend(part.video.iter());
            audio.extend(part.audio.iter());
        }
        assert_eq!(
            video,
            segment.video.iter().collect::<Vec<_>>(),
            "segment {seq} video"
        );
        assert_eq!(
            audio,
            segment.audio.iter().collect::<Vec<_>>(),
            "segment {seq} audio"
        );
    }
    assert!(audio_led > 0, "no part was led by the audio");
}

/// Sound that arrives later than the picture: the parts for the time of a
/// gap still hold the sound of that time, none is without samples, and no
/// frame is lost.
#[test]
fn parts_for_a_gap_hold_the_sound_that_arrives_after_the_video_is_back() {
    const SOUND_LATE_S: f64 = 0.4;
    let media = source(LENGTH_S);
    let (want_video, want_audio) = fed_payloads(&media, 5.0);
    for output in [Output::Fmp4, Output::InPieces] {
        let mut late = arrivals(&media, 5.0);
        for (at, index, _) in &mut late {
            if *index != VIDEO {
                *at += SOUND_LATE_S;
            }
        }
        late.sort_by(|a, b| a.0.total_cmp(&b.0));
        let served = serve_arrivals(output, &media, 5.0, late);
        assert_within_the_targets(&served, output, "late sound");
        let parts = served
            .parts
            .iter()
            .flat_map(|(seq, parts)| parts.iter().map(move |part| (seq, part)));
        for (seq, part) in parts {
            let empty = part.video.is_empty() && part.audio.is_empty();
            assert!(
                !empty,
                "{output:?}: a part of segment {seq} holds no sample"
            );
        }
        let video = served.segments.iter().flat_map(|s| s.video.iter().cloned());
        assert!(video.eq(want_video.iter().cloned()), "{output:?}: video");
        let audio = served.segments.iter().flat_map(|s| s.audio.iter().cloned());
        assert!(audio.eq(want_audio.iter().cloned()), "{output:?}: audio");
    }
}

/// The parts come out during the gap: while the video is missing, the parts
/// that carry the audio are never further apart than the anchor wait plus one
/// part target.
#[test]
fn parts_come_out_while_the_video_is_missing() {
    let media = source(LENGTH_S);
    let bound = (ANCHOR_WAIT + PART_TARGET).as_secs_f64() + 0.05;
    for gap in [2.0_f64, 5.0, 10.0] {
        for output in OUTPUTS {
            let served = serve(output, &media, gap);
            let stopped = served
                .video_stopped_at
                .unwrap_or_else(|| panic!("{output:?} gap {gap}: no video before the gap"));
            let during = served
                .audio_parts_at
                .iter()
                .filter(|at| (stopped..stopped + gap).contains(*at));
            let mut last = stopped;
            for at in during.chain([&(stopped + gap)]) {
                assert!(
                    at - last <= bound,
                    "{output:?} gap {gap}: no part from {last:.3} s to {at:.3} s"
                );
                last = *at;
            }
        }
    }
}

/// Video that comes 3 s late and then all at once is not lost video: every
/// sample is served once, the parts went on meanwhile, and the segments state
/// no more time than the same media delivered in time.
#[test]
fn video_that_comes_late_in_a_burst_is_served_whole() {
    const LATE_S: f64 = 3.0;
    let media = source(LENGTH_S);
    let (want_video, want_audio) = fed_payloads(&media, 0.0);
    let bound = (ANCHOR_WAIT + PART_TARGET).as_secs_f64() + 0.05;
    for output in OUTPUTS {
        let in_time = serve(output, &media, 0.0);
        let late = arrivals_without(&media, LATE_S, true);
        let served = serve_arrivals(output, &media, LATE_S, late);
        assert_within_the_targets(&served, output, "late video");
        let video = served.segments.iter().flat_map(|s| s.video.iter().cloned());
        assert!(video.eq(want_video.iter().cloned()), "{output:?}: video");
        let audio = audio_segments(&served, output);
        let audio = audio.iter().flat_map(|s| s.audio.iter().cloned());
        assert!(audio.eq(want_audio.iter().cloned()), "{output:?}: audio");
        let stopped = served.video_stopped_at.expect("video before it is late");
        let mut last = stopped;
        let during = served.audio_parts_at.iter();
        let during = during.filter(|at| (stopped..stopped + LATE_S).contains(*at));
        for at in during.chain([&(stopped + LATE_S)]) {
            assert!(
                at - last <= bound,
                "{output:?}: no part from {last:.3} to {at:.3}"
            );
            last = *at;
        }
        let lasts = |served: &Served| served.segments.iter().map(|s| s.duration).sum::<Duration>();
        assert!(
            lasts(&served).abs_diff(lasts(&in_time)) < PART_TARGET,
            "{output:?}: {:?} of segments for {:?} of media",
            lasts(&served),
            lasts(&in_time)
        );
    }
}

/// A source that delivers each track in pieces of its own is cut the same
/// however late its video comes: nothing is taken for lost while it is
/// silent. (How much sound a segment holds follows the delivery, as ever.)
#[test]
fn a_source_in_pieces_is_cut_the_same_however_late_its_video_comes() {
    let media = source(LENGTH_S);
    let cuts = |served: &Served| -> Vec<(u32, Duration, Vec<Vec<u8>>)> {
        let segments = served.segments.iter();
        segments
            .map(|s| (s.sequence, s.duration, s.video.clone()))
            .collect()
    };
    let in_time = cuts(&serve(Output::InPieces, &media, 0.0));
    for late_s in [1.0, 3.0, 6.0] {
        let late = arrivals_without(&media, late_s, true);
        let served = serve_arrivals(Output::InPieces, &media, late_s, late);
        assert!(cuts(&served) == in_time, "video {late_s} s late");
    }
}

/// What the video playlist and the audio rendition's playlist state for each
/// segment number when the video ends for `lost_s` seconds and returns as a
/// track of its own, which builds the segmenter and its rendition anew.
fn stated_when_video_returns(
    media: &Collected,
    lost_s: f64,
) -> (
    std::collections::BTreeMap<u32, Duration>,
    std::collections::BTreeMap<u32, Duration>,
) {
    let (main, writer) = trunk();
    let (audio, _audio_writer) = trunk();
    let mut specs: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    writer.set_tracks(specs.clone());
    let siblings = AudioTrunk(Arc::clone(&audio));
    let mut cursor = main.subscribe_segments();
    let mut audio_cursor = audio.subscribe_segments();
    let (segmenter, _) = ProgramSegmenter::try_new_with_siblings(
        &main,
        config(Output::SplitAudio),
        &siblings,
        Instant::ZERO,
    );
    let mut segmenter = segmenter.expect("a segmenter");
    let returned = TrackId::new(RETURNED_TRACK);
    let mut now = Instant::ZERO;
    for (at, index, sample) in arrivals(media, lost_s) {
        now = Instant::from_micros((at.max(0.0) * 1e6) as u64);
        let after = seconds(&sample, &media.tracks[index].spec) >= 1.0 + GAP_AT_S + lost_s;
        if index == VIDEO && after && specs[VIDEO].track_id != returned {
            segmenter.pump(ProgramId::new(0), &main, &mut Vec::new(), &siblings, now);
            specs[VIDEO].track_id = returned;
            writer.set_tracks(specs.clone());
        }
        writer.publish(specs[index].track_id, RetentionClass::Timed, sample);
        segmenter.pump(ProgramId::new(0), &main, &mut Vec::new(), &siblings, now);
    }
    segmenter.flush(now);
    let stated = |cursor: &mut media_plane::trunk::SegmentCursor| {
        let mut out = std::collections::BTreeMap::new();
        while let Some(item) = cursor.poll() {
            if let SegmentCursorItem::Segment(entry) = item {
                out.insert(entry.sequence_number.value(), entry.duration);
            }
        }
        out
    };
    (stated(&mut cursor), stated(&mut audio_cursor))
}

/// #5368: a segmenter built anew for a video track that returns goes on from
/// the time the one before it stated, and states the rest up to the new
/// track's first picture without it. Both playlists then state the same time
/// up to every segment number, to within the sound the rendition holds past
/// the leader's last cut when it is built anew: less than a part and a frame.
#[test]
fn the_two_playlists_state_the_same_time_when_the_video_returns() {
    let media = source(LENGTH_S);
    let rate = f64::from(media.tracks[1].spec.timescale.get());
    let frame = Duration::from_secs_f64(AUDIO_SAMPLES_PER_FRAME as f64 / rate);
    for lost_s in [2.3, 15.0] {
        let (video, sound) = stated_when_video_returns(&media, lost_s);
        let common: Vec<u32> = sound
            .keys()
            .filter(|n| video.contains_key(n))
            .copied()
            .collect();
        assert!(common.len() > 20, "{lost_s}: segments of both: {common:?}");
        let (mut of_video, mut of_sound) = (Duration::ZERO, Duration::ZERO);
        for number in &common[..common.len() - 1] {
            of_video += video[number];
            of_sound += sound[number];
            assert!(
                of_video.abs_diff(of_sound) <= PART_TARGET + frame,
                "{lost_s} s without video: up to segment {number} the video states {of_video:?}, the sound {of_sound:?}"
            );
        }
    }
}

/// `media` without the pictures and the sound of `lost_s` seconds from
/// [`GAP_AT_S`] on, as an MPEG-TS demuxer hands it on: a picture lasts until
/// the next one comes. The key frames are where [`source`] has them.
fn through_ts_without(media: &Collected, lost_s: f64) -> Collected {
    let from = 1.0 + GAP_AT_S;
    let mut stage = transmux::TsMuxStage::new(
        Some(transmux::DEFAULT_PSI_INTERVAL),
        u64::MAX,
        Duration::from_secs(10),
    );
    for track in &media.tracks {
        let spec = Box::new(track.spec.clone());
        stage
            .feed(MuxInput::Track(spec), Instant::ZERO)
            .expect("track");
    }
    for (_, index, sample) in arrivals(media, 0.0) {
        let spec = &media.tracks[index].spec;
        let t = seconds(&sample, spec);
        if t >= from && t < from + lost_s {
            continue;
        }
        let track = spec.track_id;
        stage
            .feed(MuxInput::Sample { track, sample }, Instant::ZERO)
            .expect("sample");
    }
    stage.finish().expect("finish");
    let mut bytes = Vec::new();
    while let Some(output) = stage.poll() {
        if let MuxOutput::Bytes(piece) = output {
            bytes.extend_from_slice(&piece);
        }
    }
    let mut received = media_from_ts(&bytes).expect("ts");
    received.tracks.sort_by_key(|t| !t.spec.config.is_video());
    let video = &mut received.tracks[VIDEO];
    let picture = i64::from(video.spec.timescale.get()) / FPS;
    let first = dts(&video.samples[0]);
    for sample in &mut video.samples {
        sample.flags.is_sync = (dts(sample) - first) / picture % FPS == 0;
    }
    received
}

/// `media` without the samples of `lost_s` seconds from `from_s` on, in every
/// track.
fn without(media: &Collected, from_s: f64, lost_s: f64) -> Collected {
    let mut out = media.clone();
    for track in &mut out.tracks {
        let spec = track.spec.clone();
        let lost = |s: &Sample| (from_s..from_s + lost_s).contains(&seconds(s, &spec));
        track.samples.retain(|s| !lost(s));
    }
    out
}

type Arrivals = Vec<(f64, usize, Sample)>;

/// Each picture arrives when the next one does, as from an MPEG-TS
/// demultiplexer.
fn one_behind(mut all: Arrivals) -> Arrivals {
    let times: Vec<f64> = all.iter().filter(|a| a.1 == VIDEO).map(|a| a.0).collect();
    let pictures = all.iter_mut().filter(|a| a.1 == VIDEO);
    for (picture, next) in pictures.zip(&times[1..]) {
        picture.0 = *next;
    }
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    all
}

fn sound_late(mut all: Arrivals, by_s: f64) -> Arrivals {
    for sound in all.iter_mut().filter(|a| a.1 != VIDEO) {
        sound.0 += by_s;
    }
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    all
}

/// Every sample arrives when the stretch of `batch_s` seconds that it is in
/// ends, as from a source that is fetched in pieces.
fn in_batches(mut all: Arrivals, batch_s: f64) -> Arrivals {
    for arrival in &mut all {
        arrival.0 = ((arrival.0 / batch_s).floor() + 1.0) * batch_s;
    }
    all
}

/// The segments that follow a break, each with the one before it.
fn breaks(segments: &[SeenSegment]) -> Vec<(&SeenSegment, &SeenSegment)> {
    let pairs = segments.windows(2).map(|pair| (&pair[0], &pair[1]));
    pairs.filter(|(_, after)| after.discontinuous).collect()
}

/// The time between two segments that neither states, in seconds.
fn hole_between(before: &SeenSegment, after: &SeenSegment) -> f64 {
    after.starts.as_secs_f64() - (before.starts + before.duration).as_secs_f64()
}

const HOLES_S: [f64; 3] = [2.0, 5.0, 6.0];
/// A hole in the source that starts in the middle of a group of pictures.
const HOLE_FROM_S: f64 = 1.36 + GAP_AT_S;

/// The sources with a hole of `lost_s` in both tracks, and what delivers
/// them: as the source has it and through MPEG-TS, each on time and with
/// every picture one behind.
fn with_a_hole(media: &Collected, lost_s: f64) -> Vec<(String, Collected, Arrivals)> {
    let plain = without(media, HOLE_FROM_S, lost_s);
    let through_ts = through_ts_without(media, lost_s);
    let mut out = Vec::new();
    for (name, source) in [("plain", plain), ("through MPEG-TS", through_ts)] {
        let on_time = arrivals(&source, 0.0);
        let behind = one_behind(on_time.clone());
        out.push((format!("{name}, {lost_s} s lost"), source.clone(), on_time));
        out.push((
            format!("{name}, {lost_s} s lost, one behind"),
            source,
            behind,
        ));
    }
    out
}

/// A source that loses its pictures and its sound together: the segment
/// ends at its last media and the next one follows a break, however long the
/// hole is and however the samples are delivered. No segment is without
/// media, no part is longer than the part target and none but a segment's
/// last shorter than 85% of it, no segment longer than the target (issue
/// #5267; RFC 8216bis section 4.4.4.9,
/// `private/specs-verified/hls/ietf/rfc8216bis-low-latency.md`).
#[test]
fn a_hole_in_every_track_is_a_break() {
    let media = source(LENGTH_S);
    for lost_s in HOLES_S {
        for (what, source, arrivals) in with_a_hole(&media, lost_s) {
            for output in OUTPUTS {
                let served = serve_arrivals(output, &source, 0.0, arrivals.clone());
                assert_within_the_targets(&served, output, &what);
                for (seq, parts) in &served.parts {
                    let before_the_last = parts.split_last().map_or(&[][..], |(_, rest)| rest);
                    for part in before_the_last {
                        assert!(
                            part.duration * 100 >= PART_TARGET * 85,
                            "{output:?} {what}: segment {seq} has a part of {:?} before its last",
                            part.duration
                        );
                    }
                }
                let broken: Vec<u32> = breaks(&served.segments)
                    .iter()
                    .map(|(_, after)| after.sequence)
                    .collect();
                assert_eq!(
                    broken.len(),
                    1,
                    "{output:?} {what}: breaks before {broken:?}"
                );
                let empty = |s: &&SeenSegment| s.video.is_empty() && s.audio.is_empty();
                let without_media: Vec<u32> = served
                    .segments
                    .iter()
                    .filter(empty)
                    .map(|s| s.sequence)
                    .collect();
                assert!(
                    without_media.is_empty(),
                    "{output:?} {what}: segments {without_media:?} are without media"
                );
            }
        }
    }
}

/// After a hole in every track the timeline goes on as much later as the
/// hole lasted, in the audio rendition as in the main trunk: a segment's
/// place stays the time of its media (issue #5267).
#[test]
fn the_timeline_goes_on_after_a_hole_as_much_later_as_it_lasted() {
    let media = source(LENGTH_S);
    for lost_s in HOLES_S {
        for (what, source, arrivals) in with_a_hole(&media, lost_s) {
            for output in OUTPUTS {
                let served = serve_arrivals(output, &source, 0.0, arrivals.clone());
                let before = breaks(&served.segments).first().map(|(before, _)| *before);
                let stated = before.and_then(|before| before.break_after);
                let stated = stated.map(|hole| hole.as_secs_f64());
                assert!(
                    stated.is_some_and(|stated| (stated - lost_s).abs() < 0.1),
                    "{output:?} {what}: the segment before the break states a break after {stated:?} s"
                );
                for segments in [&served.segments, &served.rendition] {
                    let Some((before, after)) = breaks(segments).first().copied() else {
                        assert!(segments.is_empty(), "{output:?} {what}: no break");
                        continue;
                    };
                    let hole_s = hole_between(before, after);
                    assert!(
                        (hole_s - lost_s).abs() < 0.1,
                        "{output:?} {what}: segment {} starts {hole_s} s after the one before it ends",
                        after.sequence
                    );
                }
            }
        }
    }
}

/// `sample` with its times moved by `ticks`.
fn moved(mut sample: Sample, ticks: i64) -> Sample {
    let timing = sample.timing.expect("timed");
    let at = |time: Option<i64>| time.map(|time| time + ticks);
    let placed = Sample::new(
        vec![0u8],
        at(timing.dts()),
        at(timing.pts()),
        timing.duration(),
        true,
    );
    sample.timing = placed.expect("timing").timing;
    sample
}

/// A source whose clock jumps while its samples keep coming (a jump ahead, a
/// file that starts again): the break is stated and no time is left out,
/// however the samples are delivered.
#[test]
fn a_break_without_an_outage_leaves_no_hole() {
    let media = source(LENGTH_S);
    for jump_s in [100.0, -15.0] {
        let jump = |(at, index, sample): (f64, usize, Sample)| {
            let spec = &media.tracks[index].spec;
            if seconds(&sample, spec) < 1.0 + GAP_AT_S {
                return (at, index, sample);
            }
            let ticks = (jump_s * f64::from(spec.timescale.get())) as i64;
            (at, index, moved(sample, ticks))
        };
        let jumped: Arrivals = arrivals(&media, 0.0).into_iter().map(jump).collect();
        let deliveries = [
            ("on time", jumped.clone()),
            ("one behind", one_behind(jumped.clone())),
            ("sound late", sound_late(jumped, 0.3)),
        ];
        for (how, delivered) in deliveries {
            for output in OUTPUTS {
                let served = serve_arrivals(output, &media, 0.0, delivered.clone());
                let what = format!("{output:?}, a jump of {jump_s} s, {how}");
                for segments in [&served.segments, &served.rendition] {
                    let found = breaks(segments);
                    assert_eq!(
                        found.len().min(1),
                        segments.len().min(1),
                        "{what}: no break"
                    );
                    for (before, after) in found {
                        let hole_s = hole_between(before, after);
                        assert_eq!(hole_s, 0.0, "{what}: before segment {}", after.sequence);
                    }
                }
            }
        }
    }
}

/// A source that is fetched in pieces delivers a piece at once, so arrival
/// tells when a hole ends only to within one piece. Each outage is stated
/// that closely, and the error of one does not add to the next: after ten
/// outages a segment is still within one piece of its media's time.
#[test]
fn a_source_fetched_in_pieces_states_each_outage_to_within_one_piece() {
    const OUTAGES: u32 = 10;
    const OUTAGE_S: f64 = 5.0;
    const EVERY_S: f64 = 13.0;
    let from_s = |n: u32| HOLE_FROM_S - 11.0 + EVERY_S * f64::from(n);
    let mut media = source(from_s(OUTAGES));
    for n in 0..OUTAGES {
        media = without(&media, from_s(n), OUTAGE_S);
    }
    for piece_s in [2.0, 6.0] {
        let delivered = in_batches(arrivals(&media, 0.0), piece_s);
        let served = serve_arrivals(Output::Fmp4, &media, 0.0, delivered);
        let found = breaks(&served.segments);
        let errors: Vec<f64> = (0..OUTAGES)
            .zip(&found)
            .map(|(n, (_, after))| after.starts.as_secs_f64() - (from_s(n) + OUTAGE_S - 1.0))
            .collect();
        assert_eq!(
            errors.len(),
            OUTAGES as usize,
            "pieces of {piece_s} s: {} breaks",
            found.len()
        );
        assert!(
            errors.iter().all(|error| error.abs() < piece_s),
            "pieces of {piece_s} s: segments start {errors:.2?} s from their media's time"
        );
    }
}

/// A programme of one track has no other track to tell a jump of the clock
/// from lost media by: the jump rule does. A jump is a break and takes no
/// time; lost media is none, nor is a picture that lasts for seconds.
#[test]
fn one_track_alone_breaks_at_a_jump_only() {
    const STEP_S: f64 = 6.0;
    let mut media = source(LENGTH_S);
    media.tracks.truncate(1);
    let spec = media.tracks[VIDEO].spec.clone();
    let ticks = |s: f64| (s * f64::from(spec.timescale.get())) as i64;
    let after_an_outage = arrivals(&without(&media, HOLE_FROM_S, STEP_S), 0.0);
    let step = |(at, index, sample): (f64, usize, Sample)| {
        if seconds(&sample, &spec) < HOLE_FROM_S {
            return (at, index, sample);
        }
        (at, index, moved(sample, ticks(STEP_S)))
    };
    let at_once: Arrivals = arrivals(&media, 0.0).into_iter().map(step).collect();

    let served = serve_arrivals(Output::Fmp4, &media, 0.0, at_once);
    let found = breaks(&served.segments);
    assert_eq!(found.len(), 1, "a jump: {} breaks", found.len());
    assert_eq!(hole_between(found[0].0, found[0].1), 0.0, "a jump");

    let served = serve_arrivals(Output::Fmp4, &media, 0.0, after_an_outage);
    assert_eq!(breaks(&served.segments).len(), 0, "an outage");

    for every_s in [1.0, 5.0] {
        let mut stills = slow(&media, every_s);
        let samples = &mut stills.tracks[VIDEO].samples;
        let starts: Vec<i64> = samples.iter().map(dts).collect();
        for (still, until) in samples.iter_mut().zip(&starts[1..]) {
            let lasts = u32::try_from(until - dts(still)).ok();
            let timing = Sample::new(vec![0u8], Some(dts(still)), Some(dts(still)), lasts, true);
            still.timing = timing.expect("timing").timing;
        }
        samples.pop();
        let served = serve_arrivals(
            Output::Fmp4,
            &stills,
            0.0,
            one_behind(arrivals(&stills, 0.0)),
        );
        assert!(
            served.segments.len() > 3,
            "a still every {every_s} s is served"
        );
        let found = breaks(&served.segments).len();
        assert_eq!(found, 0, "a still every {every_s} s: {found} breaks");
    }
}

/// `media` with only those key pictures that are `every_s` seconds apart or
/// more, each as long as the source says.
fn slow(media: &Collected, every_s: f64) -> Collected {
    let mut out = media.clone();
    let spec = out.tracks[VIDEO].spec.clone();
    let mut next = f64::MIN;
    out.tracks[VIDEO].samples.retain(|s| {
        let kept = s.flags.is_sync && seconds(s, &spec) >= next;
        if kept {
            next = seconds(s, &spec) + every_s;
        }
        kept
    });
    out
}

/// A camera that sends a picture a second, each stated to last a twenty-fifth
/// (RTSP, RTMP): the time between two pictures is no outage, with sound
/// beside them or without.
#[test]
fn pictures_a_second_apart_with_short_durations_are_no_breaks() {
    let both = slow(&source(LENGTH_S), 1.0);
    let mut pictures = both.clone();
    pictures.tracks.truncate(1);
    for (what, media) in [("pictures alone", pictures), ("with sound", both)] {
        for output in OUTPUTS {
            let served = serve_arrivals(output, &media, 0.0, arrivals(&media, 0.0));
            assert!(!served.segments.is_empty(), "{output:?} {what}: served");
            let found = breaks(&served.segments).len();
            assert_eq!(found, 0, "{output:?} {what}: {found} breaks");
        }
    }
}

/// Losses shorter than a part target are no breaks: the playlist states the
/// source's time, for a track alone and for both together.
#[test]
fn losses_shorter_than_a_part_are_no_breaks() {
    const LOST_S: f64 = 0.12;
    let both = source(LENGTH_S);
    let mut sound = both.clone();
    sound.tracks.remove(VIDEO);
    for (what, mut media) in [("sound alone", sound), ("both", both)] {
        let spec = media.tracks[0].spec.clone();
        let first = seconds(&media.tracks[0].samples[0], &spec);
        let last = media.tracks[0].samples.last().expect("a sample");
        let span = seconds(last, &spec) - first;
        for from_s in [10.0, 20.0, 30.0, 40.0, 50.0] {
            media = without(&media, from_s, LOST_S);
        }
        let served = serve_arrivals(Output::Fmp4, &media, 0.0, arrivals(&media, 0.0));
        let stated: f64 = served
            .segments
            .iter()
            .map(|s| s.duration.as_secs_f64())
            .sum();
        let found = breaks(&served.segments).len();
        assert_eq!(found, 0, "{what}: {found} breaks");
        assert!(
            (stated - span).abs() < 0.05,
            "{what}: {stated} s for {span} s"
        );
    }
}
