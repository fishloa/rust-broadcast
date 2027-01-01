//! Audio against video in the segments a programme is served in, when one track of the source has a
//! gap (issue #5260). Times are read from the produced media, never from a playlist.
#![cfg(feature = "std")]

use std::sync::Arc;
use std::time::Duration;

use broadcast_core::Profile;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use media_plane::ingress::ProgramId;
use media_plane::segmenter::audio::{AudioFollower, AudioFollowerLimits};
use media_plane::segmenter::program::{
    ProgramSegmenter, SegmenterConfig, SegmenterEvent, SegmenterLimits, SegmenterTargets,
    SiblingTrunks, TsHlsIdrFallback,
};
use media_plane::segmenter::subtitle::SubtitleFollower;
use media_plane::trunk::{
    EventAnchor, RetentionClass, SegmentCursorItem, Trunk, TrunkConfig, TrunkLimits, TrunkWriter,
};
use test_harness::collect::{
    CollectMode, Collected, CollectedTrack, RtpTestInput, RtpTestStream, media_from_flv,
    media_from_mp4, media_from_rtp, media_from_ts,
};
use test_harness::values::nz;
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{Container, Sample, SegmentCutPolicy, TrackSpec};

const VIDEO: usize = 0;
const AUDIO: usize = 1;
const FPS: i64 = 25;
const GAP_AT_S: f64 = 20.0;
const LENGTH_S: f64 = 80.0;
/// By when a gap has been told from anything else and left out, at the next key frame.
const SETTLED_S: f64 = 8.0;
/// The longest a picture of the capture is shown after it is decoded.
const REORDER_S: f64 = 0.4;
/// A track that lost no whole sample may be this far from the other: less than one video frame.
const IN_SYNC_S: f64 = 0.045;

fn dts(sample: &Sample) -> i64 {
    sample.timing.and_then(|t| t.dts()).expect("a decode time")
}

fn seconds(sample: &Sample, spec: &TrackSpec) -> f64 {
    dts(sample) as f64 / f64::from(spec.timescale.get())
}

/// When the sample is played.
fn shown(sample: &Sample, spec: &TrackSpec) -> f64 {
    let pts = sample.timing.and_then(|t| t.pts()).expect("a time");
    pts as f64 / f64::from(spec.timescale.get())
}

/// The committed capture's pictures and sound on a regular grid, for as long as asked.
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
            1024 * scale / rate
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
            grid.push(sample);
        }
        track.samples = grid;
    }
    Collected::new(tracks, capture.movie_timescale)
}

/// What the ingest hands on: the durations each demuxer gives the sample before a gap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ingest {
    /// Smooth, DASH, HLS in fMP4 and DASH-IF: every sample lasts what its `trun` says.
    Boxes,
    /// TS over HTTP, UDP, SRT or RTP, and HLS in TS.
    Ts,
    /// RTMP.
    Flv,
    /// RTSP, RTP and WHIP.
    Rtp,
}

const INGESTS: [Ingest; 4] = [Ingest::Boxes, Ingest::Ts, Ingest::Flv, Ingest::Rtp];

fn mux<S>(stage: &mut S, media: &Collected) -> Vec<Vec<u8>>
where
    S: for<'a> Stage<In<'a> = MuxInput, Out = MuxOutput>,
    S::Error: std::fmt::Debug,
{
    for track in &media.tracks {
        let spec = Box::new(track.spec.clone());
        stage
            .feed(MuxInput::Track(spec), Instant::ZERO)
            .expect("track");
    }
    for (_, index, sample) in in_order(media, 0.0) {
        let track = media.tracks[index].spec.track_id;
        stage
            .feed(MuxInput::Sample { track, sample }, Instant::ZERO)
            .expect("sample");
    }
    stage.finish().expect("finish");
    let mut out = Vec::new();
    while let Some(output) = stage.poll() {
        if let MuxOutput::Bytes(bytes) = output {
            out.push(bytes.to_vec());
        }
    }
    out
}

fn in_order(media: &Collected, audio_late_s: f64) -> Vec<(f64, usize, Sample)> {
    let mut all = Vec::new();
    for (index, track) in media.tracks.iter().enumerate() {
        let late = if index == AUDIO { audio_late_s } else { 0.0 };
        let mut at = 0.0_f64;
        for sample in &track.samples {
            let ready = seconds(sample, &track.spec).max(shown(sample, &track.spec) - REORDER_S);
            at = at.max(ready);
            all.push((at + late, index, sample.clone()));
        }
    }
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    all
}

fn video_first(mut media: Collected) -> Collected {
    media.tracks.sort_by_key(|t| !t.spec.config.is_video());
    media
}

impl Ingest {
    fn receive(self, media: &Collected) -> Collected {
        match self {
            Self::Boxes => media.clone(),
            Self::Ts => {
                let mut stage = transmux::TsMuxStage::new(
                    Some(transmux::DEFAULT_PSI_INTERVAL),
                    u64::MAX,
                    Duration::from_secs(10),
                );
                let bytes = mux(&mut stage, media).concat();
                video_first(media_from_ts(&bytes).expect("ts"))
            }
            Self::Flv => {
                let bytes = mux(&mut transmux::FlvMuxStage::new(), media).concat();
                video_first(media_from_flv(&bytes).expect("flv"))
            }
            Self::Rtp => {
                let streams = media
                    .tracks
                    .iter()
                    .map(|track| {
                        let mut stage = transmux::RtpPacketiserStage::new(1400);
                        let one = Collected::new(vec![track.clone()], media.movie_timescale);
                        let kind = if track.spec.config.is_video() {
                            transmux::RtpMediaKind::H264
                        } else {
                            transmux::RtpMediaKind::Aac
                        };
                        RtpTestStream::new(kind, mux(&mut stage, &one))
                            .with_config(track.spec.config.clone())
                    })
                    .collect();
                media_from_rtp(RtpTestInput { streams }).expect("rtp")
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Output {
    /// The segments LL-HLS, DASH, LL-DASH, Smooth, catch-up and a CMAF push take.
    Fmp4,
    /// fMP4 with the audio in a rendition of its own.
    SplitAudio,
    Ts,
    TsIdrOnly,
}

const OUTPUTS: [Output; 4] = [
    Output::Fmp4,
    Output::SplitAudio,
    Output::Ts,
    Output::TsIdrOnly,
];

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
        .with_part_capacity(nz(4096));
    let trunk = Trunk::new(TrunkConfig::new(limits));
    let writer = trunk.writer().expect("writer");
    (trunk, writer)
}

fn config(output: Output) -> SegmenterConfig {
    let limits = SegmenterLimits::for_profile(Profile::Server);
    let targets = SegmenterTargets {
        target_duration: Duration::from_secs(2),
        part_target: Duration::from_millis(500),
        window_segments_cap: nz(6),
        ts_idr_fallback: TsHlsIdrFallback::Never(media_plane::segmenter::program::IdrWaitBound {
            targets: 3,
            floor: Duration::from_secs(10),
        }),
        timeline_jump: Some(transmux::TimelineJumpConfig::for_profile(Profile::Server)),
    };
    let config = SegmenterConfig::new(limits, targets);
    match output {
        Output::Fmp4 => config,
        Output::SplitAudio => config.with_audio_rendition_sources(vec![
            transmux::audio_profile::AudioTrackSelector::Index(0),
        ]),
        Output::Ts => config
            .with_container(Container::MpegTs)
            .with_ts_cut_policy(SegmentCutPolicy::AnyRap),
        Output::TsIdrOnly => config
            .with_container(Container::MpegTs)
            .with_ts_cut_policy(SegmentCutPolicy::IdrOnly)
            // TS carries the audio beside the video all the same.
            .with_audio_rendition_sources(vec![
                transmux::audio_profile::AudioTrackSelector::Index(0),
            ]),
    }
}

/// When samples arrive: beside the time they are played, or all at once.
#[derive(Clone, Copy, Debug)]
struct Delivery {
    audio_late_s: f64,
    live: bool,
}

const LIVE: Delivery = Delivery {
    audio_late_s: 0.0,
    live: true,
};

struct Served {
    /// Per track, in the order of the source: the media time of every sample.
    out: [Vec<f64>; 2],
    segments: Vec<(Duration, bool)>,
    /// The longest any sample waited in the segmenter, in seconds of delivery time.
    damage: usize,
}

fn segments_of(
    trunk: &Arc<Trunk>,
    cursor: &mut media_plane::trunk::SegmentCursor,
) -> Vec<(bytes::Bytes, Duration, bool)> {
    let _ = trunk;
    let mut out = Vec::new();
    while let Some(item) = cursor.poll() {
        match item {
            SegmentCursorItem::Segment(entry) => {
                out.push((entry.bytes.clone(), entry.duration, entry.discontinuous));
            }
            other => panic!("the ring is large enough: {other:?}"),
        }
    }
    out
}

fn times(media: &Collected, video: bool) -> Vec<f64> {
    let track = media
        .tracks
        .iter()
        .find(|t| t.spec.config.is_video() == video)
        .expect("the track");
    track
        .samples
        .iter()
        .map(|s| shown(s, &track.spec))
        .collect()
}

fn serve(output: Output, media: &Collected, delivery: Delivery) -> Served {
    let arrivals = in_order(media, delivery.audio_late_s);
    serve_arrivals(output, media, arrivals, delivery.live)
}

fn serve_arrivals(
    output: Output,
    media: &Collected,
    arrivals: Vec<(f64, usize, Sample)>,
    live: bool,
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
    let init = segmenter.init_segment();
    let audio_init = segmenter
        .followers
        .first_mut()
        .and_then(AudioFollower::take_init);
    let mut events = Vec::new();
    let mut now = Instant::ZERO;
    for (at, index, sample) in arrivals {
        if live {
            now = Instant::from_micros((at.max(0.0) * 1e6) as u64);
        }
        writer.publish(
            media.tracks[index].spec.track_id,
            RetentionClass::Timed,
            sample,
        );
        segmenter.pump(ProgramId::new(0), &main, &mut events, &siblings, now);
    }
    segmenter.flush(now);
    let damage = events
        .iter()
        .filter(|e| matches!(e, SegmenterEvent::Damage(_)))
        .count();
    let served = segments_of(&main, &mut cursor);
    let bytes: Vec<u8> = served.iter().flat_map(|(b, ..)| b.to_vec()).collect();
    if let Ok(dir) = std::env::var("GAP_DUMP") {
        let dir = std::path::Path::new(&dir);
        std::fs::create_dir_all(dir).expect("dir");
        for (n, (b, ..)) in served.iter().enumerate() {
            std::fs::write(dir.join(format!("{n}.seg")), b).expect("write");
        }
    }
    let out = match output {
        Output::Ts | Output::TsIdrOnly => {
            let media = media_from_ts(&bytes).expect("the TS segments demux");
            [times(&media, true), times(&media, false)]
        }
        Output::Fmp4 => {
            let whole = [init.expect("init"), bytes].concat();
            let media = media_from_mp4(&whole, CollectMode::Seekable).expect("demux");
            [times(&media, true), times(&media, false)]
        }
        Output::SplitAudio => {
            let whole = [init.expect("init"), bytes].concat();
            let video = media_from_mp4(&whole, CollectMode::Seekable).expect("demux");
            let bytes: Vec<u8> = segments_of(&audio, &mut audio_cursor)
                .iter()
                .flat_map(|(b, ..)| b.to_vec())
                .collect();
            let whole = [audio_init.expect("init"), bytes].concat();
            let sound = media_from_mp4(&whole, CollectMode::Seekable).expect("demux");
            [times(&video, true), times(&sound, false)]
        }
    };
    Served {
        out,
        segments: served.iter().map(|(_, d, m)| (*d, *m)).collect(),
        damage,
    }
}

/// How far a track has moved from the source's time at each of its samples, from where it was at its
/// first.
fn moved(track: &CollectedTrack, out: &[f64]) -> Vec<(f64, f64)> {
    let skipped = track
        .samples
        .len()
        .checked_sub(out.len())
        .unwrap_or_else(|| {
            panic!("{} samples from {}", out.len(), track.samples.len());
        });
    let first = out[0] - shown(&track.samples[skipped], &track.spec);
    track.samples[skipped..]
        .iter()
        .zip(out)
        .map(|(s, at)| {
            let source = shown(s, &track.spec);
            (source, at - source - first)
        })
        .collect()
}

/// Audio against video in the output, less what it is in the source: before the gaps, and after both.
fn drift(media: &Collected, served: &Served, resumed_s: f64) -> (f64, f64) {
    let video = moved(&media.tracks[VIDEO], &served.out[VIDEO]);
    let audio = moved(&media.tracks[AUDIO], &served.out[AUDIO]);
    let worst = |from: f64, to: f64| {
        let at = |track: &[(f64, f64)]| -> Vec<f64> {
            let inside = track.iter().filter(|(s, _)| (from..to).contains(s));
            inside.map(|(_, m)| *m).collect()
        };
        let (v, a) = (at(&video), at(&audio));
        let span = |x: &[f64]| {
            (
                x.iter().copied().fold(f64::INFINITY, f64::min),
                x.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            )
        };
        let ((v0, v1), (a0, a1)) = (span(&v), span(&a));
        if (a1 - v0).abs() > (a0 - v1).abs() {
            a1 - v0
        } else {
            a0 - v1
        }
    };
    let origin = 1.0;
    (
        worst(0.0, origin + GAP_AT_S),
        worst(origin + resumed_s + SETTLED_S, f64::INFINITY),
    )
}

/// The source without what each track lost from [`GAP_AT_S`] on; the video goes on at a key frame.
fn with_gaps(media: &Collected, lost_s: [f64; 2]) -> (Collected, f64) {
    let mut media = media.clone();
    let mut resumed = GAP_AT_S;
    for (track, lost) in media.tracks.iter_mut().zip(lost_s) {
        if lost == 0.0 {
            continue;
        }
        let from = 1.0 + GAP_AT_S;
        let spec = track.spec.clone();
        let first = track
            .samples
            .iter()
            .position(|s| seconds(s, &spec) >= from + lost && s.flags.is_sync)
            .expect("the track goes on");
        resumed = resumed.max(seconds(&track.samples[first], &spec) - 1.0);
        let mut at = 0;
        track.samples.retain(|s| {
            at += 1;
            seconds(s, &spec) < from || at > first
        });
    }
    (media, resumed)
}

/// Prints the table of the issue: `cargo test -p media-plane --test one_track_gap survey -- --ignored --nocapture`.
#[test]
#[ignore = "a survey, not a check"]
fn survey() {
    let media = source(LENGTH_S);
    println!(
        "ingest output delivery | lost video, audio s | before, after s | longest segment s, marks"
    );
    for ingest in INGESTS {
        for output in OUTPUTS {
            for (name, delivery) in DELIVERIES {
                for lost in GAPS {
                    let (gapped, resumed) = with_gaps(&media, lost);
                    let received = ingest.receive(&gapped);
                    let served = serve(output, &received, delivery);
                    let received = zeroed(&received, &gapped);
                    let (before, after) = drift(&received, &served, resumed);
                    let longest = served.segments.iter().map(|s| s.0).max().unwrap();
                    println!(
                        "{ingest:?} {output:?} {name} | {:4} {:4} | {before:+.3} {after:+.3} | {:.1} {} d{}",
                        lost[0],
                        lost[1],
                        longest.as_secs_f64(),
                        served.segments.iter().filter(|s| s.1).count(),
                        served.damage
                    );
                }
            }
        }
    }
}

/// The received samples with the source's own times, which a container may state from another zero.
fn zeroed(received: &Collected, source: &Collected) -> Collected {
    let mut out = received.clone();
    for (track, own) in out.tracks.iter_mut().zip(&source.tracks) {
        let from = track.samples.len();
        assert!(
            own.samples.len() - from <= 1,
            "{} of {from}",
            own.samples.len()
        );
        track.spec = own.spec.clone();
        track.samples = own.samples[..from].to_vec();
    }
    out
}

const DELIVERIES: [(&str, Delivery); 4] = [
    ("live", LIVE),
    (
        "audio-2s-late",
        Delivery {
            audio_late_s: 2.0,
            live: true,
        },
    ),
    (
        "audio-2s-early",
        Delivery {
            audio_late_s: -2.0,
            live: true,
        },
    ),
    (
        "burst",
        Delivery {
            audio_late_s: 0.0,
            live: false,
        },
    ),
];

const GAPS: [[f64; 2]; 11] = [
    [0.0, 0.0],
    [0.5, 0.0],
    [3.0, 0.0],
    [10.0, 0.0],
    [30.0, 0.0],
    [0.0, 0.5],
    [0.0, 3.0],
    [0.0, 10.0],
    [0.0, 30.0],
    [10.0, 3.0],
    [3.0, 30.0],
];

/// How far the audio is from the video at the start of the output, against the source. What audio
/// comes before the first key frame is dropped.
fn apart_at_start(media: &Collected, served: &Served) -> f64 {
    let first = [VIDEO, AUDIO].map(|index| {
        let (track, out) = (&media.tracks[index], &served.out[index]);
        let skipped = track.samples.len() - out.len();
        out[0] - shown(&track.samples[skipped], &track.spec)
    });
    first[AUDIO] - first[VIDEO]
}

/// Every delivery where a container leaves a gap to the segmenter, and one of the others.
fn assert_in_sync(output: Output) {
    let media = source(55.0);
    let mut wrong = Vec::new();
    let mut check = |ingest: Ingest, lost: [f64; 2], name: &str, delivery: Delivery| {
        let (gapped, resumed) = with_gaps(&media, lost);
        let received = ingest.receive(&gapped);
        let served = serve(output, &received, delivery);
        let source = zeroed(&received, &gapped);
        let (before, after) = drift(&source, &served, resumed);
        let start = apart_at_start(&source, &served);
        // The RTP streams of this rig each count from a zero of their own.
        if ingest != Ingest::Rtp && start.abs() > IN_SYNC_S {
            wrong.push(format!(
                "{ingest:?} {name}, lost {lost:?} s: starts {start:+.3}"
            ));
        }
        if before.abs() > IN_SYNC_S || after.abs() > IN_SYNC_S {
            wrong.push(format!(
                "{ingest:?} {name}, lost {lost:?} s: before {before:+.3} after {after:+.3}"
            ));
        }
    };
    for lost in [
        [0.5, 0.0],
        [3.0, 0.0],
        [10.0, 0.0],
        [0.0, 0.5],
        [0.0, 3.0],
        [0.0, 10.0],
        [10.0, 3.0],
    ] {
        for (name, delivery) in DELIVERIES {
            check(Ingest::Boxes, lost, name, delivery);
        }
    }
    for ingest in [Ingest::Ts, Ingest::Flv, Ingest::Rtp] {
        for lost in [[3.0, 0.0], [0.0, 10.0]] {
            check(ingest, lost, "live", LIVE);
        }
    }
    assert!(wrong.is_empty(), "{output:?}:\n{}", wrong.join("\n"));
}

#[test]
fn audio_stays_with_the_video_in_fmp4() {
    assert_in_sync(Output::Fmp4);
}

#[test]
fn audio_stays_with_the_video_in_ts() {
    assert_in_sync(Output::Ts);
}

#[test]
fn audio_stays_with_the_video_in_ts_cut_at_idr_only() {
    assert_in_sync(Output::TsIdrOnly);
}

/// A programme with its audio in a rendition of its own stays in step over a gap as one with all
/// tracks in one segment does (issue #5298).
#[test]
fn a_gap_beside_a_rendition_of_its_own_is_left_out() {
    let media = source(55.0);
    for lost in [
        [0.5, 0.0],
        [3.0, 0.0],
        [10.0, 0.0],
        [0.0, 0.5],
        [0.0, 3.0],
        [0.0, 10.0],
        [10.0, 3.0],
    ] {
        let (gapped, resumed) = with_gaps(&media, lost);
        for output in [Output::SplitAudio, Output::Fmp4] {
            let served = serve(output, &gapped, LIVE);
            let after = drift(&gapped, &served, resumed).1;
            assert!(after.abs() < IN_SYNC_S, "{output:?} {lost:?}: {after:+.4}");
        }
    }
}

/// The timeline of both tracks moves by `jump_s` at [`GAP_AT_S`]; the samples arrive as if it had not.
fn jumped(
    media: &Collected,
    base_s: f64,
    jump_s: f64,
    audio_late_s: f64,
) -> (Collected, Vec<(f64, usize, Sample)>) {
    let mut media = media.clone();
    let mut arrivals = in_order(&media, audio_late_s);
    let specs: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let shift = |index: usize, sample: &mut Sample| {
        if seconds(sample, &specs[index]) >= base_s + 1.0 + GAP_AT_S {
            let ticks = jump_s * f64::from(specs[index].timescale.get());
            sample.timing.as_mut().expect("a time").shift(ticks as i64);
        }
    };
    for (_, index, sample) in &mut arrivals {
        shift(*index, sample);
    }
    for (index, track) in media.tracks.iter_mut().enumerate() {
        for sample in &mut track.samples {
            shift(index, sample);
        }
    }
    (media, arrivals)
}

/// An outage of both, however the source and the segments state it: every sample that arrived is
/// served, and the sound stays with the pictures.
#[test]
fn an_outage_of_both_tracks_keeps_them_together_in_every_output() {
    let media = source(30.0);
    let mut wrong = Vec::new();
    for (from_s, to_s, sound_back_s) in [
        (9.5, 10.4, 10.4),
        (9.5, 15.6, 14.6),
        (9.5, 12.6, 13.6),
        (1.6, 4.7, 4.7),
    ] {
        let mut lossy = media.clone();
        for (index, back_s) in [(VIDEO, to_s), (AUDIO, sound_back_s)] {
            let CollectedTrack { samples, spec, .. } = &mut lossy.tracks[index];
            samples.retain(|s| !(from_s..back_s).contains(&(seconds(s, spec) - 1.0)));
        }
        for ingest in INGESTS {
            let received = ingest.receive(&lossy);
            for output in OUTPUTS {
                for audio_late_s in [0.0, 0.7] {
                    let arrivals = in_order(&received, audio_late_s);
                    let served = serve_arrivals(output, &received, arrivals, true);
                    let missing = [VIDEO, AUDIO].map(|index| {
                        received.tracks[index].samples.len() - served.out[index].len()
                    });
                    let left = after_jump(&received, &served, 0.0);
                    let apart = (left[0] - left[1]).abs();
                    if missing != [0, 0] || apart > IN_SYNC_S {
                        wrong.push(format!(
                            "{ingest:?} {output:?} {from_s} to {to_s} s, sound {sound_back_s} s, \
                             late {audio_late_s}: {missing:?} missing, {apart:.3} s apart"
                        ));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// How much longer each track is than in a source without the jump, from its first sample to its
/// last: less where a cut that needs an IDR picture leaves out what is before that.
fn after_jump(media: &Collected, served: &Served, jump_s: f64) -> [f64; 2] {
    [VIDEO, AUDIO].map(|index| {
        let CollectedTrack { samples, spec, .. } = &media.tracks[index];
        let ends = [0, samples.len() - 1].map(|n| shown(&samples[n], spec));
        let out = &served.out[index];
        out[out.len() - 1] - out[0] - (ends[1] - ends[0] - jump_s)
    })
}

/// The jump took no time, in which both tracks are as one: a cut that needs an IDR picture leaves
/// out up to a key interval.
fn takes_no_time(output: Output, left: [f64; 2]) -> bool {
    let before_an_idr = if output == Output::TsIdrOnly {
        2.1
    } else {
        0.1
    };
    let short = left.iter().all(|l| (-before_an_idr..0.1).contains(l));
    short && (left[0] - left[1]).abs() <= 0.1
}

/// A jump of the whole programme takes no time, whichever track crosses it first.
#[test]
fn a_jump_of_both_tracks_leaves_no_gap() {
    let media = source(45.0);
    let mut wrong = Vec::new();
    for output in OUTPUTS {
        for jump_s in [30.0, 3600.0, -30.0] {
            for audio_late_s in [0.0, 2.0, -2.0] {
                let base = 4000.0;
                let mut media = media.clone();
                for track in &mut media.tracks {
                    let ticks = (base * f64::from(track.spec.timescale.get())) as i64;
                    for sample in &mut track.samples {
                        sample.timing.as_mut().expect("a time").shift(ticks);
                    }
                }
                let (jumped, arrivals) = jumped(&media, base, jump_s, audio_late_s);
                let served = serve_arrivals(output, &jumped, arrivals, true);
                let left = after_jump(&jumped, &served, jump_s);
                let marks = served.segments.iter().filter(|s| s.1).count();
                if !takes_no_time(output, left) || marks != 1 {
                    wrong.push(format!(
                        "{output:?} jump {jump_s} audio late {audio_late_s}: {left:?}, {marks} marks"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Audio beside video that is gone for longer than a segmenter may hold it: some of the audio is
/// lost, and what comes after is in its place.
#[test]
fn a_video_that_is_gone_for_minutes_does_not_move_the_audio() {
    let media = source(260.0);
    let (gapped, _) = with_gaps(&media, [200.0, 0.0]);
    for output in [Output::Fmp4, Output::Ts] {
        let served = serve(output, &gapped, LIVE);
        let moved = [VIDEO, AUDIO].map(|index| {
            let track = &gapped.tracks[index];
            let at = |n: usize| shown(&track.samples[n], &track.spec);
            let out = &served.out[index];
            let last = out.last().expect("media") - at(track.samples.len() - 1);
            last - (out[0] - at(0))
        });
        let apart = moved[1] - moved[0];
        assert!(apart.abs() < IN_SYNC_S, "{output:?}: {apart:+.3} s");
        let held = gapped.tracks[AUDIO].samples.len();
        assert!(
            served.out[AUDIO].len() < held,
            "{output:?}: the hold is bounded"
        );
    }
}

/// An event belongs to the segment with the media of its time: with the arrival times of a live
/// source, and all at once, when the video's step is taken for a jump and the clock set anew. A
/// video that is lost is lost again later on, for too short a time to be taken for a jump.
#[test]
fn events_stay_with_their_media_over_a_gap() {
    let splice = test_fixtures::read("scte35/splice-insert-2002.bin");
    let media = source(75.0);
    let again = 45.0..47.0;
    let cases = [
        ([10.0, 0.0], false, Output::Fmp4),
        ([10.0, 0.0], false, Output::Ts),
        ([10.0, 0.0], true, Output::Fmp4),
        ([0.0, 10.0], true, Output::Fmp4),
    ];
    for (lost, live, output) in cases {
        let (mut gapped, resumed) = with_gaps(&media, lost);
        if lost[VIDEO] > 0.0 {
            let video = &mut gapped.tracks[VIDEO];
            let spec = video.spec.clone();
            let mut away = false;
            video.samples.retain(|s| {
                let at = seconds(s, &spec);
                away = again.contains(&at) || (away && !s.flags.is_sync);
                !away
            });
        }
        let (main, writer) = trunk();
        writer.set_tracks(gapped.tracks.iter().map(|t| t.spec.clone()).collect());
        for second in 1..76 {
            let mut timeline = timed_metadata::Timeline::default();
            let event = timeline.push_scte35(&splice).expect("a splice");
            let at = timed_metadata::MediaTime::from_90khz_ticks(second * 90_000);
            writer.publish_event(event, EventAnchor::Media(at));
        }
        let mut cursor = main.subscribe_segments();
        let (segmenter, _) = ProgramSegmenter::try_new(&main, config(output), Instant::ZERO);
        let mut segmenter = segmenter.expect("a segmenter");
        let init = segmenter.init_segment().unwrap_or_default();
        let mut now = Instant::ZERO;
        for (at, index, sample) in in_order(&gapped, 0.0) {
            if live {
                now = Instant::from_micros((at.max(0.0) * 1e6) as u64);
            }
            let id = gapped.tracks[index].spec.track_id;
            writer.publish(id, RetentionClass::Timed, sample);
            segmenter.pump(ProgramId::new(0), &main, &mut Vec::new(), &(), now);
        }
        segmenter.flush(now);
        let video = &gapped.tracks[VIDEO];
        let mut samples = video.samples.iter().map(|s| shown(s, &video.spec));
        let mut seen = 0;
        while let Some(SegmentCursorItem::Segment(entry)) = cursor.poll() {
            let served = if output == Output::Ts {
                media_from_ts(&entry.bytes).expect("demux")
            } else {
                let bytes = [init.to_vec(), entry.bytes.to_vec()].concat();
                media_from_mp4(&bytes, CollectMode::Seekable).expect("demux")
            };
            let held: Vec<f64> = samples.by_ref().take(times(&served, true).len()).collect();
            let (Some(&first), Some(&last)) = (held.first(), held.last()) else {
                continue;
            };
            let told = again.start - 3.0..again.end + 6.0;
            if first < resumed + 1.0 || last > 74.0 || told.contains(&first) {
                continue;
            }
            for event in main.events_in_segment(entry.sequence_number) {
                let EventAnchor::Media(at) = event.anchor else {
                    panic!("a media time");
                };
                let at = at.ticks_90khz() as f64 / 90_000.0;
                let near = first - REORDER_S..last + REORDER_S;
                assert!(
                    near.contains(&at),
                    "{output:?} {lost:?} {live}: {at} is not in {near:?}"
                );
                seen += 1;
            }
        }
        assert!(seen > 10, "{lost:?} {live}: {seen}");
    }
}

/// A jump of the whole programme with media that the audio alone lost at it (issue #5298): the
/// audio leaves out what it lost, in a rendition of its own too, whichever track is delivered late.
#[test]
fn a_jump_with_a_gap_in_the_audio_alone_leaves_the_gap_out() {
    let media = source(55.0);
    let mut wrong = Vec::new();
    for output in OUTPUTS {
        for (jump_s, lost_s) in [(30.0, 6.0), (-3.0, 8.0), (8.0, 3.0), (-3600.0, 12.0)] {
            for audio_late_s in [0.0, 1.5, -1.5] {
                let (gapped, _) = with_gaps(&media, [0.0, lost_s]);
                let (jumped, arrivals) = jumped(&gapped, 0.0, jump_s, audio_late_s);
                let served = serve_arrivals(output, &jumped, arrivals, true);
                let left = after_jump(&jumped, &served, jump_s);
                if !takes_no_time(output, left) {
                    wrong.push(format!(
                        "{output:?} jump {jump_s} lost {lost_s} audio late {audio_late_s}: {left:?}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What is fed to a programme whose tracks change: the tracks from here on, or a sample of one.
enum Fed {
    Tracks(Vec<TrackSpec>),
    Sample(f64, TrackId, Sample),
}

/// How much later than the picture the sound ends in what was served since the last change of the
/// tracks, less what it does in the source. Both tracks end with their last samples, which no
/// segmenter drops.
fn apart_at_the_end(output: Output, tracks: &[TrackSpec], fed: Vec<Fed>, ends: [f64; 2]) -> f64 {
    let (main, writer) = trunk();
    let (audio, _audio_writer) = trunk();
    writer.set_tracks(tracks.to_vec());
    let siblings = AudioTrunk(Arc::clone(&audio));
    let mut cursor = main.subscribe_segments();
    let mut audio_cursor = audio.subscribe_segments();
    let (segmenter, _) =
        ProgramSegmenter::try_new_with_siblings(&main, config(output), &siblings, Instant::ZERO);
    let mut segmenter = segmenter.expect("a segmenter");
    let mut init = (segmenter.init_segment().unwrap_or_default(), 0);
    let mut audio_init = (Vec::new(), 0);
    let mut audio_segments = Vec::new();
    for fed in fed {
        let mut events = Vec::new();
        let mut now = Instant::ZERO;
        match fed {
            Fed::Tracks(tracks) => writer.set_tracks(tracks),
            Fed::Sample(at, id, sample) => {
                now = Instant::from_micros((at.max(0.0) * 1e6) as u64);
                writer.publish(id, RetentionClass::Timed, sample);
            }
        }
        segmenter.pump(ProgramId::new(0), &main, &mut events, &siblings, now);
        audio_segments.extend(segments_of(&audio, &mut audio_cursor));
        if let Some(taken) = segmenter
            .followers
            .first_mut()
            .and_then(AudioFollower::take_init)
        {
            audio_init = (taken, audio_segments.len());
        }
        for event in events {
            if let SegmenterEvent::InitFrom {
                init: taken,
                first_segment,
            } = event
            {
                init = (taken, first_segment.value());
            }
        }
    }
    segmenter.flush(Instant::ZERO);
    audio_segments.extend(segments_of(&audio, &mut audio_cursor));
    let mut bytes = Vec::new();
    while let Some(SegmentCursorItem::Segment(entry)) = cursor.poll() {
        if output == Output::Ts || entry.sequence_number.value() >= init.1 {
            bytes.extend_from_slice(&entry.bytes);
        }
    }
    let last = |media: &Collected, video: bool| {
        let of_kind = media
            .tracks
            .iter()
            .filter(|t| t.spec.config.is_video() == video);
        let ends = of_kind.filter_map(|t| t.samples.last().map(|s| shown(s, &t.spec)));
        ends.fold(f64::NEG_INFINITY, f64::max)
    };
    let served = match output {
        Output::Ts | Output::TsIdrOnly => {
            let media = media_from_ts(&bytes).expect("the TS segments demux");
            [last(&media, true), last(&media, false)]
        }
        Output::Fmp4 => {
            let whole = [init.0, bytes].concat();
            let media = media_from_mp4(&whole, CollectMode::Seekable).expect("demux");
            [last(&media, true), last(&media, false)]
        }
        Output::SplitAudio => {
            let whole = [init.0, bytes].concat();
            let video = media_from_mp4(&whole, CollectMode::Seekable).expect("demux");
            let sound = audio_segments[audio_init.1..].iter();
            let sound: Vec<u8> = sound.flat_map(|(b, ..)| b.to_vec()).collect();
            let whole = [audio_init.0, sound].concat();
            let sound = media_from_mp4(&whole, CollectMode::Seekable).expect("demux");
            [last(&video, true), last(&sound, false)]
        }
    };
    (served[AUDIO] - served[VIDEO]) - (ends[AUDIO] - ends[VIDEO])
}

/// The arrivals as they are fed, with one track taking a new id from the source's time `from_s`
/// on, announced before its first sample.
fn with_new_id(
    media: &Collected,
    arrivals: Vec<(f64, usize, Sample)>,
    changed: usize,
    from_s: f64,
    id: u32,
) -> (Vec<Fed>, [f64; 2]) {
    let mut specs: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let ends = [VIDEO, AUDIO].map(|index| {
        let track = &media.tracks[index];
        shown(track.samples.last().expect("a sample"), &track.spec)
    });
    let mut fed = Vec::new();
    let mut announced = false;
    for (at, index, sample) in arrivals {
        let renamed = index == changed && seconds(&sample, &media.tracks[index].spec) >= from_s;
        if renamed && !announced {
            announced = true;
            specs[changed].track_id = TrackId::new(id);
            fed.push(Fed::Tracks(specs.clone()));
        }
        let old = media.tracks[index].spec.track_id;
        let id = if renamed {
            specs[changed].track_id
        } else {
            old
        };
        fed.push(Fed::Sample(at, id, sample));
    }
    (fed, ends)
}

/// A track that takes a new id while the source jumps or the other track is away (issue #5310):
/// what is served after it has sound and picture as far apart as a programme without any of it.
#[test]
fn tracks_stay_in_step_when_one_takes_a_new_id_at_a_jump_or_in_a_gap() {
    let media = source(55.0);
    let specs: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let mut wrong = Vec::new();
    for output in [Output::Fmp4, Output::SplitAudio, Output::Ts] {
        let (plain, ends) = with_new_id(&media, in_order(&media, 0.0), AUDIO, f64::INFINITY, 0);
        let plain = apart_at_the_end(output, &specs, plain, ends);
        for audio_late_s in [0.0, 1.5, 2.5] {
            let (gapped, _) = with_gaps(&media, [8.0, 0.0]);
            let arrivals = in_order(&gapped, audio_late_s);
            let (fed, ends) = with_new_id(&gapped, arrivals, AUDIO, 1.0 + GAP_AT_S + 4.0, 8);
            let apart = apart_at_the_end(output, &specs, fed, ends) - plain;
            if apart.abs() > IN_SYNC_S {
                wrong.push(format!(
                    "{output:?} video away, new audio id, audio late {audio_late_s}: {apart:+.3}"
                ));
            }
            for changed in [VIDEO, AUDIO] {
                let (jumped, arrivals) = jumped(&media, 0.0, 12.0, audio_late_s);
                let from_s = 1.0 + GAP_AT_S + 12.0;
                let (fed, ends) = with_new_id(&jumped, arrivals, changed, from_s, 9);
                let apart = apart_at_the_end(output, &specs, fed, ends) - plain;
                if apart.abs() > IN_SYNC_S {
                    wrong.push(format!(
                        "{output:?} jump, new id of track {changed}, audio late {audio_late_s}: {apart:+.3}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The picture and the first sound of a capture, as the tests here take them.
fn picture_and_sound(name: &str) -> Collected {
    let capture = media_from_ts(&test_fixtures::read(name)).expect("demux");
    let mut tracks: Vec<CollectedTrack> = capture.tracks.clone();
    tracks.sort_by_key(|t| !t.spec.config.is_video());
    tracks.truncate(2);
    for (index, track) in tracks.iter_mut().enumerate() {
        track.spec.track_id = TrackId::new(u32::try_from(index).expect("fits") + 1);
    }
    Collected::new(tracks, capture.movie_timescale)
}

/// A programme that is joined while it runs (issue #5339): the sound arrives later or earlier than
/// the picture of its time, as a multiplex sends it, and the first key frame comes in the middle of
/// it. Every track is served as far from the other as the source has it, and so is sound that
/// starts seconds after the picture.
#[test]
fn tracks_start_as_far_apart_as_the_source_has_them() {
    const GENERATED: [(f64, f64); 7] = [
        (0.3, 0.0),
        (0.88, 0.0),
        (2.5, 0.0),
        (-0.3, 0.0),
        (-2.5, 0.0),
        (0.0, 3.0),
        (0.88, 3.0),
    ];
    // The capture's sound is 0.88 s behind its picture in the multiplex.
    let sources = [
        ("generated", source(20.0), 3.3, &GENERATED[..]),
        (
            "france2",
            picture_and_sound("ts/france2.ts"),
            0.0,
            &GENERATED[1..2],
        ),
    ];
    let mut wrong = Vec::new();
    for (name, media, joined_after_s, cases) in &sources {
        for output in OUTPUTS {
            for &(audio_late_s, audio_from_s) in *cases {
                for live in [true, false] {
                    let all = in_order(media, audio_late_s);
                    let first = all.first().expect("samples").0;
                    let audio_from = |index: usize, sample: &Sample| {
                        let spec = &media.tracks[index].spec;
                        index == VIDEO || seconds(sample, spec) >= first + audio_from_s
                    };
                    let arrivals: Vec<(f64, usize, Sample)> = all
                        .into_iter()
                        .filter(|(at, index, s)| {
                            *at >= first + joined_after_s && audio_from(*index, s)
                        })
                        .collect();
                    let mut fed = media.clone();
                    for (index, track) in fed.tracks.iter_mut().enumerate() {
                        let of_track = arrivals.iter().filter(|a| a.1 == index);
                        track.samples = of_track.map(|a| a.2.clone()).collect();
                    }
                    let served = serve_arrivals(output, &fed, arrivals, live);
                    if served.out.iter().any(Vec::is_empty) {
                        wrong.push(format!(
                            "{name} {output:?} audio {audio_late_s} s late, from {audio_from_s} s, live {live}: a track is not served"
                        ));
                        continue;
                    }
                    let first = [VIDEO, AUDIO].map(|index| {
                        let track = &fed.tracks[index];
                        let skipped = track.samples.len() - served.out[index].len();
                        seconds(&track.samples[skipped], &track.spec)
                    });
                    let sound = &fed.tracks[AUDIO];
                    let left_out = sound.samples.iter().filter(|s| {
                        let at = seconds(s, &sound.spec);
                        at >= first[VIDEO] && at < first[AUDIO] - IN_SYNC_S
                    });
                    let left_out = left_out.count();
                    if left_out > 0 {
                        wrong.push(format!(
                            "{name} {output:?} audio {audio_late_s} s late, from {audio_from_s} s, live {live}: {left_out} samples after the first picture are not served"
                        ));
                    }
                    // A transport stream carries the sound that the multiplex has behind the
                    // first picture before it, and its first segment is as long in both.
                    let came_first = first[VIDEO] - audio_late_s + 0.1;
                    let carried = !matches!(output, Output::Fmp4 | Output::SplitAudio)
                        && audio_late_s > 0.0
                        && (sound.samples.first())
                            .is_some_and(|s| seconds(s, &sound.spec) < came_first);
                    if carried && first[AUDIO] > came_first {
                        wrong.push(format!(
                            "{name} {output:?} audio {audio_late_s} s late, live {live}: the sound starts {:+.3} s from the picture",
                            first[AUDIO] - first[VIDEO]
                        ));
                    }
                    let start = apart_at_start(&fed, &served);
                    if start.abs() > IN_SYNC_S {
                        wrong.push(format!(
                            "{name} {output:?} audio {audio_late_s} s late, from {audio_from_s} s, live {live}: {start:+.3}"
                        ));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
