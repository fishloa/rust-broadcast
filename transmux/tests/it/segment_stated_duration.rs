//! What a segment states as its duration (issues #4686 and #4687).
//!
//! RFC 8216bis, Media Segment formats, general rules
//! (`private/specs-verified/hls/ietf/rfc8216bis-media-segment-formats.md`
//! section 1): a segment's duration is the presentation duration of one media
//! type's samples, preferring video over audio over subtitles; Apple's HLS
//! Authoring Specification item 8.1
//! (`private/specs-verified/hls/apple/hls-authoring-spec.md`) holds the sum to
//! within a video frame of the content. A track of another type that leads,
//! trails or joins late is not part of the stated duration, and a segment in
//! which the video has no samples is stated from the audio that is there, never
//! as zero.

use crate::hub_fixtures::{audio_track, video_track};
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use transmux::ll_hls::{LlHlsSegmenter, LlHlsStageOutput};
use transmux::mux_stage::{MuxInput, MuxOutput, SegmentOut};
use transmux::segmenter::{Segmenter, choose_anchor};
use transmux::{CodecConfig, Sample, StreamingTsHlsSegmenter};

use test_harness::values::timescale;

const VIDEO: TrackId = TrackId::new(1);
const AUDIO: TrackId = TrackId::new(2);
const VIDEO_SCALE: u64 = 90_000;
const AUDIO_SCALE: u64 = 48_000;
const VIDEO_FRAME: u32 = 3_000;
const AUDIO_FRAME: u32 = 1_024;
const GOP: i64 = 30;
const TARGET_SECS: u32 = 1;
const LEAD_SECS: i64 = 1;
const EPSILON_SECS: f64 = 1e-9;

fn video_sample(index: i64) -> Sample {
    let dts = index * i64::from(VIDEO_FRAME);
    Sample::new(
        vec![0u8; 4],
        Some(dts),
        Some(dts),
        Some(VIDEO_FRAME),
        index % GOP == 0,
    )
    .expect("valid timing")
}

fn audio_sample(dts: i64) -> Sample {
    Sample::new(vec![0u8; 4], Some(dts), Some(dts), Some(AUDIO_FRAME), true).expect("valid timing")
}

fn video_secs(frames: i64) -> f64 {
    (frames * i64::from(VIDEO_FRAME)) as f64 / VIDEO_SCALE as f64
}

fn audio_frames_covering(secs: i64) -> i64 {
    secs * AUDIO_SCALE as i64 / i64::from(AUDIO_FRAME)
}

fn audio_secs(frames: i64) -> f64 {
    (frames * i64::from(AUDIO_FRAME)) as f64 / AUDIO_SCALE as f64
}

enum Feed {
    Sample(TrackId, Sample),
    Flush,
}

fn video_feed(first: i64, frames: i64) -> impl Iterator<Item = Feed> {
    (first..first + frames).map(|i| Feed::Sample(VIDEO, video_sample(i)))
}

fn audio_feed(first_dts: i64, frames: i64) -> impl Iterator<Item = Feed> {
    (0..frames)
        .map(move |i| Feed::Sample(AUDIO, audio_sample(first_dts + i * i64::from(AUDIO_FRAME))))
}

fn stated_secs(segment: &SegmentOut) -> f64 {
    segment.summary.duration as f64 / f64::from(segment.summary.timescale)
}

fn drive<S>(stage: &mut S, feed: impl IntoIterator<Item = Feed>) -> Vec<SegmentOut>
where
    S: for<'a> Stage<In<'a> = MuxInput, Out = MuxOutput, Error = transmux::Error>,
{
    let mut out = Vec::new();
    let mut drain = |stage: &mut S| {
        while let Some(item) = stage.poll() {
            if let MuxOutput::Segment(segment) = item {
                out.push(*segment);
            }
        }
    };
    for item in feed {
        let input = match item {
            Feed::Sample(track, sample) => MuxInput::Sample { track, sample },
            Feed::Flush => MuxInput::Flush,
        };
        stage.feed(input, Instant::ZERO).expect("feed");
        drain(stage);
    }
    stage.finish().expect("finish");
    drain(stage);
    out
}

fn ts_hls() -> StreamingTsHlsSegmenter {
    StreamingTsHlsSegmenter::new(
        vec![video_track(), audio_track()],
        core::time::Duration::from_secs(u64::from(TARGET_SECS)),
        usize::MAX,
        test_harness::pending_limits(),
        test_harness::limits::ts_hls_timings(),
    )
    .expect("ts-hls segmenter")
}

fn cmaf() -> Segmenter {
    Segmenter::new(
        vec![video_track(), audio_track()],
        timescale(1000),
        core::time::Duration::from_secs(u64::from(TARGET_SECS)),
        test_harness::pending_limits(),
    )
    .expect("segmenter")
}

fn extinf_total(playlist: &str) -> f64 {
    playlist
        .lines()
        .filter_map(|line| line.strip_prefix("#EXTINF:"))
        .map(|rest| {
            rest.trim_end_matches(',')
                .parse::<f64>()
                .expect("a decimal duration")
        })
        .sum()
}

const VIDEO_FRAMES: i64 = 90;

/// Audio from one second before the video to one second after it.
fn lead_and_tail_feed() -> Vec<Feed> {
    let lead = audio_frames_covering(LEAD_SECS);
    let body = audio_frames_covering(3);
    let mut feed: Vec<Feed> = audio_feed(0, lead).collect();
    let video = video_feed(0, VIDEO_FRAMES);
    let mut audio = audio_feed(lead * i64::from(AUDIO_FRAME), body + lead);
    let mut audio_next = audio.next();
    for item in video {
        let Feed::Sample(_, sample) = &item else {
            continue;
        };
        let now = sample.timing.and_then(|t| t.dts()).unwrap_or(0) as f64 / VIDEO_SCALE as f64;
        feed.push(item);
        while let Some(Feed::Sample(_, a)) = &audio_next {
            let at = a.timing.and_then(|t| t.dts()).unwrap_or(0) as f64 / AUDIO_SCALE as f64;
            if at > now + LEAD_SECS as f64 {
                break;
            }
            feed.extend(audio_next.take());
            audio_next = audio.next();
        }
    }
    feed.extend(audio_next);
    feed.extend(audio);
    feed
}

#[test]
fn ts_hls_states_the_video_span_when_audio_leads_and_trails() {
    let mut stage = ts_hls();
    let segments = drive(&mut stage, lead_and_tail_feed());
    let stated: f64 = segments.iter().map(stated_secs).sum();
    assert!(
        (stated - video_secs(VIDEO_FRAMES)).abs() < EPSILON_SECS,
        "the segments state {stated} s for {} s of video",
        video_secs(VIDEO_FRAMES)
    );
    assert!(segments.iter().all(|s| s.summary.track == VIDEO));
    let playlist = extinf_total(&stage.playlist().expect("playlist"));
    assert!((playlist - video_secs(VIDEO_FRAMES)).abs() < 0.001 * segments.len() as f64);
}

#[test]
fn cmaf_states_the_video_span_when_audio_leads_and_trails() {
    let mut stage = cmaf();
    let segments = drive(&mut stage, lead_and_tail_feed());
    let stated: f64 = segments.iter().map(stated_secs).sum();
    assert!((stated - video_secs(VIDEO_FRAMES)).abs() < EPSILON_SECS);
    assert!(segments.iter().all(|s| s.summary.track == VIDEO));
}

fn video_then_audio_only() -> Vec<Feed> {
    let mut feed: Vec<Feed> = video_feed(0, GOP).collect();
    feed.push(Feed::Flush);
    feed.extend(audio_feed(0, audio_frames_covering(1) / 4));
    feed.push(Feed::Flush);
    feed
}

fn audio_only_secs() -> f64 {
    audio_secs(audio_frames_covering(1) / 4)
}

#[test]
fn ts_hls_states_an_audio_only_segment_from_its_audio() {
    let mut stage = ts_hls();
    let segments = drive(&mut stage, video_then_audio_only());
    let last = segments.last().expect("segments");
    assert_eq!(last.summary.track, AUDIO);
    assert!((stated_secs(last) - audio_only_secs()).abs() < EPSILON_SECS);
    let playlist = extinf_total(&stage.playlist().expect("playlist"));
    let want = segments.iter().map(stated_secs).sum::<f64>();
    assert!((playlist - want).abs() < 0.001 * segments.len() as f64);
}

#[test]
fn cmaf_states_an_audio_only_segment_from_its_audio() {
    let mut stage = cmaf();
    let segments = drive(&mut stage, video_then_audio_only());
    let last = segments.last().expect("segments");
    assert_eq!(last.summary.track, AUDIO);
    assert!((stated_secs(last) - audio_only_secs()).abs() < EPSILON_SECS);
}

#[test]
fn ts_hls_states_the_video_span_when_audio_joins_late() {
    let mut stage = StreamingTsHlsSegmenter::new(
        vec![video_track()],
        core::time::Duration::from_secs(u64::from(TARGET_SECS)),
        usize::MAX,
        test_harness::pending_limits(),
        test_harness::limits::ts_hls_timings(),
    )
    .expect("segmenter");
    let mut segments = drive_without_finish(&mut stage, video_feed(0, 2 * GOP + 1));
    stage.add_track(audio_track()).expect("late track");
    let rest = (2 * GOP + 1..VIDEO_FRAMES).map(|i| Feed::Sample(VIDEO, video_sample(i)));
    let audio = audio_feed(
        2 * AUDIO_SCALE as i64,
        audio_frames_covering(1) + audio_frames_covering(2),
    );
    segments.extend(drive(&mut stage, rest.chain(audio)));
    let stated: f64 = segments.iter().map(stated_secs).sum();
    assert!((stated - video_secs(VIDEO_FRAMES)).abs() < EPSILON_SECS);
    assert!(segments.iter().all(|s| s.summary.track == VIDEO));
}

fn drive_without_finish(
    stage: &mut StreamingTsHlsSegmenter,
    feed: impl IntoIterator<Item = Feed>,
) -> Vec<SegmentOut> {
    let mut out = Vec::new();
    for item in feed {
        if let Feed::Sample(track, sample) = item {
            stage
                .feed(MuxInput::Sample { track, sample }, Instant::ZERO)
                .expect("feed");
        }
        while let Some(MuxOutput::Segment(segment)) = stage.poll() {
            out.push(*segment);
        }
    }
    out
}

#[test]
fn the_anchor_prefers_audio_to_other_tracks() {
    let other = CodecConfig::Data {
        identity: transmux::ir::DataIdentity::Ts {
            stream_type: 0x06,
            carriage: transmux::pipeline::DataCarriage::Pes,
            descriptors: Vec::new(),
        },
    };
    let audio = audio_track().config;
    let video = video_track().config;
    assert_eq!(choose_anchor([&other, &audio].into_iter()).unwrap(), 1);
    assert_eq!(choose_anchor([&audio, &other].into_iter()).unwrap(), 0);
    assert_eq!(
        choose_anchor([&other, &audio, &video].into_iter()).unwrap(),
        2
    );
}

fn ll_hls() -> LlHlsSegmenter {
    LlHlsSegmenter::with_part_target(
        vec![video_track(), audio_track()],
        timescale(1000),
        core::time::Duration::from_secs(u64::from(TARGET_SECS)),
        core::time::Duration::from_millis(200),
        test_harness::pending_limits(),
    )
    .expect("ll-hls segmenter")
}

fn ll_hls_outputs(
    stage: &mut LlHlsSegmenter,
    feed: impl IntoIterator<Item = Feed>,
) -> (
    Vec<transmux::ll_hls::SegmentInfo>,
    Vec<transmux::ll_hls::PartInfo>,
) {
    let mut segments = Vec::new();
    let mut parts = Vec::new();
    let mut drain = |stage: &mut LlHlsSegmenter| {
        while let Some(item) = stage.poll() {
            match item {
                LlHlsStageOutput::Segment(segment) => segments.push(segment),
                LlHlsStageOutput::Part(part) => parts.push(part),
                _ => {}
            }
        }
    };
    for item in feed {
        let input = match item {
            Feed::Sample(track, sample) => MuxInput::Sample { track, sample },
            Feed::Flush => MuxInput::Flush,
        };
        stage.feed(input, Instant::ZERO).expect("feed");
        drain(stage);
    }
    stage.finish().expect("finish");
    drain(stage);
    (segments, parts)
}

#[test]
fn ll_hls_states_the_video_span_when_audio_leads_and_trails() {
    let mut stage = ll_hls();
    let (segments, parts) = ll_hls_outputs(&mut stage, lead_and_tail_feed());
    let stated: f64 = segments.iter().map(|s| s.duration.as_secs_f64()).sum();
    assert!((stated - video_secs(VIDEO_FRAMES)).abs() < 1e-6);
    let parted: f64 = parts.iter().map(|p| p.duration.as_secs_f64()).sum();
    assert!(
        (parted - stated).abs() < 1e-6,
        "the parts tile the segments"
    );
}

#[test]
fn ll_hls_lists_a_part_for_a_segment_without_video() {
    let mut stage = ll_hls();
    let (segments, parts) = ll_hls_outputs(&mut stage, video_then_audio_only());
    let last = segments.last().expect("segments");
    assert!(
        (last.duration.as_secs_f64() - audio_only_secs()).abs() < 1e-6,
        "{:?}",
        last.duration
    );
    let own: Vec<_> = parts
        .iter()
        .filter(|part| part.segment_seq == last.segment_seq)
        .cloned()
        .collect();
    assert!(
        last.part_count > 1,
        "the quarter second of audio is cut into parts within the 200 ms target (#4983)"
    );
    test_harness::ll_hls::assert_parts_fit(
        "audio-only segment",
        &own,
        std::slice::from_ref(last),
        stage.part_target(),
    );
}
