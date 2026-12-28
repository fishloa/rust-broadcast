//! The time an inband SCTE-35 `emsg` box carries, when the served timeline is
//! not the source's clock (issue #5314).
//!
//! An `emsg` box's `presentation_time` is the event's media presentation time
//! on the timeline of the track carrying the box — the timeline of the
//! segment's samples — in that track's timescale (ANSI/SCTE 214-1:2024
//! §7.7.3(3), `private/specs-verified/scte/dash/scte-214-1-2024.md`;
//! ISO/IEC 23009-1 §5.10.3.3.4): the box must say where the event sits on the
//! same timeline the segment's `tfdt` and the MPD's Period start and
//! `@presentationTimeOffset` describe, not where the source's own PTS put it.
//!
//! Every case runs the real production path — samples into a `Trunk`, a
//! `ProgramSegmenter` pumping them through the fMP4 segmenter, the SCTE-35
//! event published to the trunk's event log, the DASH MPD and the segments
//! read over the real origin — and the expected numbers are worked out by
//! hand from the source's media time and the served timeline.
//!
//! A cue on a picture (an IDR or a picture in the middle of a segment, its
//! source PTS) must be carried at that picture's presentation time in the
//! served segment, tick for tick: the source PTS less the source DTS of the
//! first sample (the start of the served decode clock), which is also the
//! presentation time the served segment's `tfdt` and samples state. The
//! sources are committed captures: `ts/h264-aac-40s.ts` (closed GOP, B-frames,
//! and with an audio track) and `ts/gulli-opengop.ts` (open GOP), with the
//! composition offsets also rewritten to 1..4 frames, negative, and shifted
//! into the next 33-bit clock.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::timescale::Timescale;
use media_plane::ProgramId;
use media_plane::segmenter::ProgramSegmenter;
use media_plane::trunk::{EventAnchor, RetentionClass, Trunk};
use multimux::origin::{AppState, router};
use multimux::output::Output;
use multimux::output::dash::DashOutput;
use multimux::route::{RouteConfig, RouteHandle};
use test_harness::values::nz;
use timed_metadata::MediaTime;
use transmux::pipeline::{Sample, TrackSpec};

/// The served target duration: one second.
const TARGET_DURATION: Duration = Duration::from_secs(1);
/// One second of the video track's 90 kHz timescale.
const ONE_SECOND: i64 = 90_000;
/// Nanoseconds in one second.
const NANOS_PER_SEC_INT: i128 = 1_000_000_000;
/// Half a nanosecond-scale second, the rounding term of a nanosecond-to-tick rescale.
const NANOS_HALF: i128 = NANOS_PER_SEC_INT / 2;

fn source() -> (TrackSpec, Vec<Sample>) {
    let media = test_harness::collect::media_from_ts(&test_fixtures::read("ts/h264-aac-40s.ts"))
        .expect("demux the capture");
    let video = media
        .tracks
        .into_iter()
        .find(|t| t.spec.config.is_video())
        .expect("the capture has a video track");
    (video.spec, video.samples)
}

fn splice_insert() -> Vec<u8> {
    test_fixtures::read("scte35/splice-insert-2002.bin")
}

/// The SCTE-35 event of the fixture's `splice_insert`, anchored at `source`
/// (90 kHz ticks on the source's clock).
fn scte35_event(source: u64) -> (timed_metadata::TimedEvent, EventAnchor) {
    let mut timeline = timed_metadata::Timeline::default();
    let event = timeline.push_scte35(&splice_insert()).expect("parse");
    (
        event,
        EventAnchor::Media(MediaTime::from_90khz_ticks(source)),
    )
}

fn parse_emsg_boxes(bytes: &[u8]) -> Vec<isobmff::emsg::EmsgBox<'_>> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 8 <= bytes.len() {
        let size =
            u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]) as usize;
        if size < 8 || i + size > bytes.len() {
            break;
        }
        if &bytes[i + 4..i + 8] == b"emsg"
            && let Ok(e) = isobmff::emsg::EmsgBox::parse(&bytes[i..i + size])
        {
            out.push(e);
        }
        i += size;
    }
    out
}

/// The presentation time of every video sample in `segment` as served, in the
/// video track's timescale: each fragment's `tfdt` plus the durations of the
/// samples before it plus its composition offset (`pts - dts`), the times a
/// player presents them at.
fn served_presentation_times(segment: &[u8], track: broadcast_core::ids::TrackId) -> Vec<i64> {
    let limits = isobmff::Limits::for_profile(broadcast_core::Profile::Server);
    let mdats = isobmff::frag_offsets::mdat_ranges(segment);
    let mut out = Vec::new();
    for b in isobmff::BoxIter::new(segment).filter_map(Result::ok) {
        if !b.header.box_type.is(&isobmff::segments::MOOF) {
            continue;
        }
        let mut budget = limits.max_zero_width_trun_samples;
        let moof = isobmff::movie_fragment::MovieFragmentBox::parse_body_limited(
            b.payload(),
            &mut budget,
            &limits,
        )
        .expect("the moof parses");
        let Some(traf) = moof.traf.iter().find(|t| t.tfhd.track_id == track) else {
            continue;
        };
        let tfdt = traf.tfdt.as_ref().expect("a tfdt").base_media_decode_time();
        let ranges =
            isobmff::frag_offsets::sample_ranges_in(b.start as u64, &moof, track, &mdats, 1 << 30)
                .expect("sample ranges");
        let mut dts = i64::try_from(tfdt).expect("fits");
        for r in &ranges {
            out.push(dts + r.composition_offset);
            dts += i64::from(r.duration);
        }
    }
    out
}

/// The segment that carries the one `emsg` of `served` (searching segments
/// `1..=last`), its `presentation_time` and `emsg.timescale`, and its
/// `tfdt`.
async fn emsg_segment(served: &Served, last: u32) -> (u32, u64, Timescale) {
    let mut found = Vec::new();
    for seq in 1..=last {
        let Some(body) = served.segment(seq).await else {
            continue;
        };
        let boxes = parse_emsg_boxes(&body);
        for emsg in boxes {
            let isobmff::emsg::PresentationTime::Absolute(presentation_time) =
                emsg.presentation_time
            else {
                panic!("version 1 carries an absolute presentation_time");
            };
            found.push((
                seq,
                presentation_time,
                emsg.timescale.expect("an emsg timescale"),
            ));
        }
    }
    assert_eq!(
        found.len(),
        1,
        "exactly one segment carries an emsg: {found:?}"
    );
    found.pop().expect("one")
}

struct Served {
    app: axum::Router,
    trunk: Arc<Trunk>,
    writer: media_plane::trunk::TrunkWriter,
    route: Arc<RouteHandle>,
    segmenter: ProgramSegmenter,
    spec: TrackSpec,
}

impl Served {
    /// A fresh route's program, its DASH output and a segmenter on a trunk of
    /// `spec`.
    fn new(spec: &TrackSpec) -> Self {
        Self::with_tracks(std::slice::from_ref(spec))
    }

    /// A fresh route's program with every track of `specs`, its DASH output
    /// and a segmenter. `spec` is the video track (the one the emsg goes on).
    fn with_tracks(specs: &[TrackSpec]) -> Self {
        let video = specs
            .iter()
            .find(|t| t.config.is_video())
            .expect("a video track");
        let trunk = Trunk::new(
            test_harness::plane::trunk_config()
                .with_timed_capacity(nz(1 << 16))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(64))
                .with_event_capacity(nz(64))
                .with_part_capacity(nz(1 << 16)),
        );
        let writer = trunk.writer().expect("trunk writer");
        writer.set_tracks(specs.to_vec());
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(TARGET_DURATION)
                .with_part_target(Duration::from_millis(200))
                .with_window_segments(64),
        ));
        route.publish_program(ProgramId::new(0), Arc::clone(&trunk));
        route.set_track_specs(ProgramId::new(0), specs.to_vec());
        let segmenter = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            route.segmenter_config(),
            route.as_ref(),
            broadcast_core::stage::Instant::ZERO,
        )
        .0
        .expect("segmenter");
        if let Some(init) = segmenter.init_segment() {
            route.set_init(ProgramId::new(0), init);
        }
        let mut streams = HashMap::new();
        streams.insert(
            "live".to_string(),
            (
                Arc::clone(&route),
                vec![Arc::new(DashOutput) as Arc<dyn Output>],
            ),
        );
        Served {
            app: router(Arc::new(AppState::new(streams))),
            trunk,
            writer,
            route,
            segmenter,
            spec: video.clone(),
        }
    }

    fn publish(&mut self, sample: &Sample) {
        self.writer
            .publish(self.spec.track_id, RetentionClass::Timed, sample.clone());
        self.pump();
    }

    fn publish_on(&mut self, track_id: broadcast_core::ids::TrackId, sample: &Sample) {
        self.writer
            .publish(track_id, RetentionClass::Timed, sample.clone());
        self.pump();
    }

    fn publish_event(&self, event: timed_metadata::TimedEvent, anchor: EventAnchor) {
        self.writer.publish_event(event, anchor);
    }

    fn pump(&mut self) {
        multimux::source::segment::pump_segmenter(
            &mut self.segmenter,
            ProgramId::new(0),
            &self.trunk,
            &self.route,
            broadcast_core::stage::Instant::ZERO,
        );
    }

    async fn get(&self, path: &str) -> (u16, Vec<u8>) {
        use tower::ServiceExt;
        let resp = self
            .app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri(format!("/live/{path}"))
                    .body(axum::body::Body::empty())
                    .expect("a request"),
            )
            .await
            .expect("the origin answers");
        let status = resp.status().as_u16();
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .expect("the body");
        (status, body.to_vec())
    }

    async fn segment(&self, seq: u32) -> Option<Vec<u8>> {
        let (status, body) = self.get(&format!("seg-1-{seq}.m4s")).await;
        (status == 200).then_some(body)
    }
}

/// Demuxed video samples of a committed capture, and the track's spec.
fn video_of(fixture: &str) -> (TrackSpec, Vec<Sample>) {
    let media = test_harness::collect::media_from_ts(&test_fixtures::read(fixture))
        .expect("demux the capture");
    let video = media
        .tracks
        .into_iter()
        .find(|t| t.spec.config.is_video())
        .expect("the capture has a video track");
    (video.spec, video.samples)
}

fn pts_of(sample: &Sample) -> i64 {
    sample.timing.and_then(|t| t.pts()).expect("a PTS")
}

fn dts_of(sample: &Sample) -> i64 {
    sample.timing.and_then(|t| t.dts()).expect("a DTS")
}

/// Asserts that the one `emsg` of `served` (in the segment carrying it) says
/// its event sits exactly on the picture presented at `expected` ticks of the
/// video track: its `presentation_time` is `expected` and is the presentation
/// time of a sample of the served segment that carries the box.
///
/// A player computes the event's presentation time as `Period@start +
/// presentation_time / timescale - presentationTimeOffset / timescale`
/// (ISO/IEC 23009-1 §5.10.3.3.4) — the same time the segment's samples are
/// presented at.
async fn assert_emsg_at(served: &Served, last: u32, expected: i64) {
    let (seq, presentation_time, timescale) = emsg_segment(served, last).await;
    let body = served.segment(seq).await.expect("the segment serves");
    let served_times = served_presentation_times(&body, served.spec.track_id);
    assert_eq!(
        timescale, served.spec.timescale,
        "the emsg's timescale is the carrying track's"
    );
    assert_eq!(
        presentation_time as i64, expected,
        "the emsg must say the served presentation time {expected} (segment {seq}); served \
         samples' presentation times are {served_times:?}"
    );
    assert!(
        served_times.contains(&expected),
        "the emsg's time must be the presentation time of a sample of segment {seq}: \
         {expected} not in {served_times:?}"
    );
    // What a player computes from the MPD and the box: Period@start +
    // presentation_time / timescale - presentationTimeOffset / timescale
    // (ISO/IEC 23009-1 §5.10.3.3.4), the same figure as for the samples.
    let (status, mpd) = served.get("manifest.mpd").await;
    assert_eq!(status, 200, "the MPD serves");
    let mpd = String::from_utf8(mpd).expect("utf8");
    let parsed = <broadcast_dash::Mpd as broadcast_core::ParseWith>::parse_with(
        mpd.as_bytes(),
        &test_harness::limits::dash(),
    )
    .expect("the MPD parses");
    let mut start_numbers: Vec<u64> = Vec::new();
    let mut starts: Vec<i128> = Vec::new();
    let mut offsets: Vec<i128> = Vec::new();
    for period in &parsed.periods {
        let start = period.start.expect("Period@start");
        for set in &period.adaptation_sets {
            for rep in &set.representations {
                let template = rep.segment.template.as_ref().expect("SegmentTemplate");
                start_numbers.push(template.multi.start_number.unwrap_or(0));
                starts.push(i128::try_from(start.as_nanos()).expect("fits"));
                offsets.push(i128::from(
                    template.multi.base.presentation_time_offset.unwrap_or(0),
                ));
            }
        }
    }
    let index = (0..start_numbers.len())
        .filter(|&i| start_numbers[i] <= u64::from(seq))
        .max_by_key(|&i| start_numbers[i])
        .expect("the segment's Period");
    let ticks = |nanos: i128| {
        (nanos * i128::from(timescale.get()) + NANOS_HALF) / i128::from(NANOS_PER_SEC_INT)
    };
    let period_start = ticks(starts[index]);
    let player_event = period_start + i128::from(presentation_time) - offsets[index];
    let player_sample = period_start + i128::from(expected) - offsets[index];
    assert_eq!(
        player_event, player_sample,
        "a player fires the event at the picture's presentation time"
    );
}

/// A cue anchored exactly on the PTS of the picture at `index` of the capture
/// `fixture` is carried at that picture's presentation time on the served
/// timeline — the source PTS less the source DTS of the first sample, the
/// start of the served decode clock — and is the presentation time of that
/// sample in the served segment, tick for tick, with B-frames.
async fn cue_on_picture(fixture: &str, index: usize) {
    let (spec, samples) = video_of(fixture);
    let origin = dts_of(&samples[0]);
    let pts = pts_of(&samples[index]);
    let until = dts_of(&samples[index]) + ONE_SECOND;
    let mut served = Served::new(&spec);
    for sample in &samples {
        served.publish(sample);
        if dts_of(sample) >= until {
            break;
        }
    }
    let (event, anchor) = scte35_event(pts as u64);
    served.publish_event(event, anchor);
    served.segmenter.flush(broadcast_core::stage::Instant::ZERO);
    served.pump();
    let last = served
        .trunk
        .last_closed_segment()
        .expect("a segment closed")
        .value();
    assert_emsg_at(&served, last, pts - origin).await;
}

#[tokio::test]
async fn a_cue_on_the_pts_of_an_idr_picture_lands_on_its_presentation_time() {
    cue_on_picture("ts/h264-aac-40s.ts", 0).await;
}

#[tokio::test]
async fn a_cue_on_the_pts_of_a_mid_segment_picture_lands_on_its_presentation_time() {
    cue_on_picture("ts/h264-aac-40s.ts", 5).await;
}

#[tokio::test]
async fn a_cue_on_the_pts_of_a_mid_segment_picture_lands_on_its_presentation_time_open_gop() {
    cue_on_picture("ts/gulli-opengop.ts", 5).await;
}

#[tokio::test]
async fn a_cue_on_the_pts_of_an_idr_picture_lands_on_its_presentation_time_open_gop() {
    let (_, samples) = video_of("ts/gulli-opengop.ts");
    let idr = samples
        .iter()
        .position(|s| s.flags.is_sync)
        .expect("a sync picture");
    cue_on_picture("ts/gulli-opengop.ts", idr).await;
}

/// A cue on a picture of a second run: the served timeline continues where the
/// first run's decode clock ended (tests 2 has 2 s of first run), so the
/// picture at `index` of the second run is served at 2 s plus its own
/// presentation time within its run (its source PTS less the first sample's
/// source DTS).
#[tokio::test]
async fn a_cue_on_a_picture_after_a_jump_of_a_hundred_seconds_lands_on_its_served_time() {
    let (spec, samples) = source();
    let origin = dts_of(&samples[0]);
    let mut served = Served::new(&spec);
    let first_pts = pts_of(&samples[0]);
    for sample in &samples {
        if pts_of(sample) - first_pts >= 2 * ONE_SECOND {
            break;
        }
        served.publish(sample);
    }
    const JUMP: i64 = 100 * ONE_SECOND;
    let target = 5usize;
    for (i, sample) in samples.iter().enumerate() {
        if pts_of(sample) - first_pts >= 2 * ONE_SECOND {
            break;
        }
        if i == target {
            let cue_pts = pts_of(sample) + JUMP;
            let (event, anchor) = scte35_event(cue_pts as u64);
            served.publish_event(event, anchor);
        }
        let mut shifted = sample.clone();
        if let Some(t) = shifted.timing.as_mut() {
            t.shift(JUMP);
        }
        served.publish(&shifted);
    }
    served.segmenter.flush(broadcast_core::stage::Instant::ZERO);
    served.pump();
    let last = served
        .trunk
        .last_closed_segment()
        .expect("a segment closed")
        .value();
    let expected = 2 * ONE_SECOND + (pts_of(&samples[target]) - origin);
    assert_emsg_at(&served, last, expected).await;
}

#[tokio::test]
async fn a_cue_on_a_picture_after_a_jump_back_lands_on_its_served_time() {
    let (spec, samples) = source();
    let origin = dts_of(&samples[0]);
    let first_pts = pts_of(&samples[0]);
    let mut served = Served::new(&spec);
    const START: i64 = 600 * ONE_SECOND;
    let run = |served: &mut Served, shift: i64, cue: bool| {
        for (i, sample) in samples.iter().enumerate() {
            if pts_of(sample) - first_pts >= 2 * ONE_SECOND {
                break;
            }
            if cue && i == 5 {
                let (event, anchor) = scte35_event((pts_of(sample) + shift) as u64);
                served.publish_event(event, anchor);
            }
            let mut moved = sample.clone();
            if let Some(t) = moved.timing.as_mut() {
                t.shift(shift);
            }
            served.publish(&moved);
        }
    };
    run(&mut served, START - first_pts, false);
    run(&mut served, -first_pts, true);
    served.segmenter.flush(broadcast_core::stage::Instant::ZERO);
    served.pump();
    let last = served
        .trunk
        .last_closed_segment()
        .expect("a segment closed")
        .value();
    let expected = 2 * ONE_SECOND + (pts_of(&samples[5]) - origin);
    assert_emsg_at(&served, last, expected).await;
}

#[tokio::test]
async fn a_cue_on_a_picture_after_a_reconnect_lands_on_its_served_time() {
    let (spec, samples) = source();
    let origin = dts_of(&samples[0]);
    let first_pts = pts_of(&samples[0]);
    let mut served = Served::new(&spec);
    served
        .segmenter
        .continue_after_reconnect(Duration::from_secs(3));
    const ORIGIN: i64 = 10 * ONE_SECOND;
    for (i, sample) in samples.iter().enumerate() {
        if pts_of(sample) - first_pts >= 2 * ONE_SECOND {
            break;
        }
        if i == 5 {
            let (event, anchor) = scte35_event((pts_of(sample) - first_pts + ORIGIN) as u64);
            served.publish_event(event, anchor);
        }
        let mut moved = sample.clone();
        if let Some(t) = moved.timing.as_mut() {
            t.shift(ORIGIN - first_pts);
        }
        served.publish(&moved);
    }
    served.segmenter.flush(broadcast_core::stage::Instant::ZERO);
    served.pump();
    let last = served
        .trunk
        .last_closed_segment()
        .expect("a segment closed")
        .value();
    let expected = 3 * ONE_SECOND + (pts_of(&samples[5]) - origin);
    assert_emsg_at(&served, last, expected).await;
}

/// Source samples of the capture with an audio track, its audio shifted by
/// `audio_shift` ticks of the audio track's clock (negative: audio starts
/// earlier than the video).
fn with_audio(
    audio_shift: i64,
) -> (
    Vec<TrackSpec>,
    Vec<Sample>,
    Vec<Sample>,
    broadcast_core::ids::TrackId,
) {
    let media = test_harness::collect::media_from_ts(&test_fixtures::read("ts/h264-aac-40s.ts"))
        .expect("demux the capture");
    let video = media
        .tracks
        .iter()
        .find(|t| t.spec.config.is_video())
        .expect("video");
    let audio = media
        .tracks
        .iter()
        .find(|t| t.spec.config.is_audio())
        .expect("audio");
    let audio_samples: Vec<Sample> = audio
        .samples
        .iter()
        .map(|s| {
            let mut moved = s.clone();
            if let Some(t) = moved.timing.as_mut() {
                t.shift(audio_shift);
            }
            moved
        })
        .collect();
    (
        vec![video.spec.clone(), audio.spec.clone()],
        video.samples.clone(),
        audio_samples,
        audio.spec.track_id,
    )
}

fn feed_both(
    served: &mut Served,
    video: &[Sample],
    audio: &[Sample],
    audio_id: broadcast_core::ids::TrackId,
    until: i64,
) {
    let mut a = audio.iter().peekable();
    for sample in video {
        served.publish(sample);
        while let Some(next) = a.peek() {
            if dts_of(next) <= dts_of(sample) {
                served.publish_on(audio_id, next);
                a.next();
            } else {
                break;
            }
        }
        if dts_of(sample) >= until {
            break;
        }
    }
    for rest in a {
        served.publish_on(audio_id, rest);
    }
}

#[tokio::test]
async fn audio_starting_before_the_video_does_not_move_the_saved_emsg_time() {
    let (specs, video, audio, audio_id) = with_audio(-44_100 / 2);
    let origin = dts_of(&video[0]);
    let mut served = Served::with_tracks(&specs);
    let cue = pts_of(&video[5]);
    let (event, anchor) = scte35_event(cue as u64);
    served.publish_event(event, anchor);
    feed_both(
        &mut served,
        &video,
        &audio,
        audio_id,
        dts_of(&video[5]) + ONE_SECOND,
    );
    served.segmenter.flush(broadcast_core::stage::Instant::ZERO);
    served.pump();
    let last = served
        .trunk
        .last_closed_segment()
        .expect("a segment closed")
        .value();
    assert_emsg_at(&served, last, pts_of(&video[5]) - origin).await;
}

#[tokio::test]
async fn audio_starting_after_the_video_does_not_move_the_saved_emsg_time() {
    let (specs, video, audio, audio_id) = with_audio(44_100 / 2);
    let origin = dts_of(&video[0]);
    let mut served = Served::with_tracks(&specs);
    let cue = pts_of(&video[5]);
    let (event, anchor) = scte35_event(cue as u64);
    served.publish_event(event, anchor);
    feed_both(
        &mut served,
        &video,
        &audio,
        audio_id,
        dts_of(&video[5]) + ONE_SECOND,
    );
    served.segmenter.flush(broadcast_core::stage::Instant::ZERO);
    served.pump();
    let last = served
        .trunk
        .last_closed_segment()
        .expect("a segment closed")
        .value();
    assert_emsg_at(&served, last, pts_of(&video[5]) - origin).await;
}

/// The capture's video samples with every composition offset rewritten to
/// `offset` ticks (its own PTS set `offset` after its DTS): a picture order
/// with a known offset on every picture, positive or negative.
fn with_composition_offsets(samples: &[Sample], offset: impl Fn(usize) -> i64) -> Vec<Sample> {
    samples
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let mut moved = s.clone();
            if let Some(t) = moved.timing {
                moved.timing = Some(t.with_composition(dts_of(s), dts_of(s) + offset(i)));
            }
            moved
        })
        .collect()
}

async fn cue_on_shifted(spec: &TrackSpec, samples: &[Sample], index: usize) {
    let origin = dts_of(&samples[0]);
    let cue = pts_of(&samples[index]);
    let mut served = Served::new(spec);
    for sample in samples {
        served.publish(sample);
        if dts_of(sample) >= dts_of(&samples[index]) + ONE_SECOND {
            break;
        }
    }
    let (event, anchor) = scte35_event(cue as u64);
    served.publish_event(event, anchor);
    served.segmenter.flush(broadcast_core::stage::Instant::ZERO);
    served.pump();
    let last = served
        .trunk
        .last_closed_segment()
        .expect("a segment closed")
        .value();
    assert_emsg_at(&served, last, cue - origin).await;
}

#[tokio::test]
async fn a_cue_with_composition_offsets_of_one_to_four_frames_lands_on_its_picture() {
    let (spec, samples) = source();
    const FRAME: i64 = 3_600;
    let offsets = with_composition_offsets(&samples, |i| FRAME * (i as i64 % 4 + 1));
    cue_on_shifted(&spec, &offsets, 0).await;
    cue_on_shifted(&spec, &offsets, 5).await;
}

#[tokio::test]
async fn a_cue_with_negative_composition_offsets_lands_on_its_picture() {
    let (spec, samples) = source();
    const FRAME: i64 = 3_600;
    let offsets = with_composition_offsets(&samples, |i| {
        if i == 0 {
            FRAME
        } else {
            -FRAME * (i as i64 % 4)
        }
    });
    let negative = offsets
        .iter()
        .position(|s| pts_of(s) < dts_of(s))
        .expect("a picture before its decode time");
    cue_on_shifted(&spec, &offsets, negative).await;
    cue_on_shifted(&spec, &offsets, 5).await;
}

#[tokio::test]
async fn a_cue_on_the_last_tick_before_a_segment_ends_belongs_to_that_segment() {
    let (spec, samples) = video_of("ts/h264-aac-40s.ts");
    let origin = dts_of(&samples[0]);
    // The capture cuts a segment every 25 pictures; the 26th picture's PTS is
    // the next segment's earliest presentation time.
    let next_first = pts_of(&samples[25]);
    let last_tick = next_first - 1;
    let mut served = Served::new(&spec);
    for sample in &samples {
        served.publish(sample);
        if dts_of(sample) >= dts_of(&samples[25]) + ONE_SECOND {
            break;
        }
    }
    let (event, anchor) = scte35_event(last_tick as u64);
    served.publish_event(event, anchor);
    served.segmenter.flush(broadcast_core::stage::Instant::ZERO);
    served.pump();
    let (seq, presentation_time, timescale) = emsg_segment(&served, 8).await;
    assert_eq!(
        seq, 1,
        "the last tick before the next segment's picture is in segment 1"
    );
    assert_eq!(timescale, spec.timescale);
    assert_eq!(
        presentation_time as i64,
        last_tick - origin,
        "the cue sits one tick before the next segment's first picture on the served timeline"
    );
}

#[tokio::test]
async fn a_cue_beyond_the_33_bit_clock_lands_on_its_picture() {
    let (spec, samples) = source();
    let origin = dts_of(&samples[0]);
    const WRAP: i64 = 1 << 33;
    let mut moved: Vec<Sample> = samples
        .iter()
        .map(|s| {
            let mut m = s.clone();
            if let Some(t) = m.timing.as_mut() {
                t.shift(WRAP);
            }
            m
        })
        .collect();
    let cue = pts_of(&samples[5]) + WRAP;
    let mut served = Served::new(&spec);
    for sample in &moved {
        served.publish(sample);
        if dts_of(sample) >= dts_of(&moved[5]) + ONE_SECOND {
            break;
        }
    }
    moved.clear();
    let (event, anchor) = scte35_event(cue as u64);
    served.publish_event(event, anchor);
    served.segmenter.flush(broadcast_core::stage::Instant::ZERO);
    served.pump();
    let last = served
        .trunk
        .last_closed_segment()
        .expect("a segment closed")
        .value();
    assert_emsg_at(&served, last, pts_of(&samples[5]) - origin).await;
}
