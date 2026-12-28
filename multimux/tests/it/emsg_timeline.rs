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
//! The source is the committed `ts/h264-aac-40s.ts` capture: the video track's
//! samples, whose source clock starts at its first sample's PTS.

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
use test_harness::values::timescale as ts;
use timed_metadata::MediaTime;
use transmux::pipeline::{Sample, TrackSpec};

/// The served target duration: one second.
const TARGET_DURATION: Duration = Duration::from_secs(1);
/// One second of the video track's 90 kHz timescale.
const ONE_SECOND: i64 = 90_000;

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

/// The `tfdt` of the first fragment of `segment`: the decode time its video
/// samples start at, in the video track's timescale.
fn first_tfdt(segment: &[u8]) -> u64 {
    let child = |body: &[u8], kind: &[u8; 4]| {
        isobmff::BoxIter::new(body)
            .filter_map(Result::ok)
            .find(|b| b.header.box_type.is(kind))
            .map(|b| b.payload().to_vec())
    };
    let moof = isobmff::BoxIter::new(segment)
        .filter_map(Result::ok)
        .find(|b| b.header.box_type.is(&isobmff::segments::MOOF))
        .expect("the segment has a moof")
        .payload()
        .to_vec();
    let traf = child(&moof, &isobmff::movie_fragment::TRAF).expect("a traf");
    let tfdt = child(&traf, &isobmff::movie_fragment::TFDT).expect("a tfdt");
    isobmff::movie_fragment::TrackFragmentBaseMediaDecodeTimeBox::parse_body(&tfdt)
        .expect("tfdt parses")
        .base_media_decode_time()
}

/// What one served Period's `SegmentTemplate` says.
#[derive(Debug, Clone)]
struct PeriodFacts {
    start: Duration,
    start_number: u64,
    presentation_time_offset: u64,
    timescale: Timescale,
}

fn period_facts(mpd: &str) -> Vec<PeriodFacts> {
    let parsed = <broadcast_dash::Mpd as broadcast_core::ParseWith>::parse_with(
        mpd.as_bytes(),
        &test_harness::limits::dash(),
    )
    .expect("the MPD parses");
    parsed
        .periods
        .iter()
        .map(|p| {
            let mut facts = None;
            for set in &p.adaptation_sets {
                for r in &set.representations {
                    if let Some(t) = r.segment.template.as_ref() {
                        facts = Some(PeriodFacts {
                            start: p.start.expect("Period@start"),
                            start_number: t.multi.start_number.unwrap_or(0),
                            presentation_time_offset: t
                                .multi
                                .base
                                .presentation_time_offset
                                .unwrap_or(0),
                            timescale: t.multi.base.timescale.unwrap_or(ts(1)),
                        });
                    }
                }
            }
            facts.expect("a SegmentTemplate")
        })
        .collect()
}

/// The presentation time (seconds from the start of the presentation) a DASH
/// client computes for an `emsg` of `segment` with `presentation_time`
/// (version 1, `emsg.timescale`), per ISO/IEC 23009-1 §5.10.3.3.4: the media
/// presentation time on the movie timeline, relative to the Period's start
/// adjusted by the Representation's `@presentationTimeOffset`:
/// `Period@start + presentation_time / timescale - presentationTimeOffset /
/// timescale`. For the v0 form the earliest presentation time of the segment
/// (`tfdt`) is added to the delta instead.
fn presentation_seconds(period: &PeriodFacts, seconds: f64) -> f64 {
    let start = period.start.as_secs_f64();
    let offset = period.presentation_time_offset as f64 / f64::from(period.timescale.get());
    start + seconds - offset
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
        let trunk = Trunk::new(
            test_harness::plane::trunk_config()
                .with_timed_capacity(nz(1 << 16))
                .with_sparse_capacity(nz(64))
                .with_segment_capacity(nz(64))
                .with_event_capacity(nz(64))
                .with_part_capacity(nz(1 << 16)),
        );
        let writer = trunk.writer().expect("trunk writer");
        writer.set_tracks(vec![spec.clone()]);
        let route = Arc::new(RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(TARGET_DURATION)
                .with_part_target(Duration::from_millis(200))
                .with_window_segments(64),
        ));
        route.publish_program(ProgramId::new(0), Arc::clone(&trunk));
        route.set_track_specs(ProgramId::new(0), vec![spec.clone()]);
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
            spec: spec.clone(),
        }
    }

    fn publish(&mut self, sample: &Sample) {
        self.writer
            .publish(self.spec.track_id, RetentionClass::Timed, sample.clone());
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

    async fn mpd(&self) -> Vec<PeriodFacts> {
        let (status, body) = self.get("manifest.mpd").await;
        assert_eq!(status, 200, "the MPD serves");
        period_facts(&String::from_utf8(body).expect("utf8"))
    }
}

/// The one `emsg` box of segment `seq`, its `presentation_time` and its
/// `emsg.timescale`, (or panics).
async fn segment_emsg(served: &Served, seq: u32) -> (u64, Timescale, u64) {
    let body = served.segment(seq).await.expect("the segment serves");
    let boxes = parse_emsg_boxes(&body);
    assert_eq!(boxes.len(), 1, "segment {seq} carries exactly one emsg");
    let emsg = &boxes[0];
    assert_eq!(
        emsg.version(),
        isobmff::emsg::EmsgVersion::RepresentationRelative,
        "SCTE-35 emsg is version 1 (ANSI/SCTE 214-1:2024 §7.7.1(2))"
    );
    let isobmff::emsg::PresentationTime::Absolute(presentation_time) = emsg.presentation_time
    else {
        panic!("version 1 carries an absolute presentation_time");
    };
    let timescale = emsg.timescale.expect("an emsg timescale");
    (presentation_time, timescale, first_tfdt(&body))
}

#[tokio::test]
async fn a_cue_carries_its_time_on_the_served_timeline_not_the_sources_pts() {
    let (spec, samples) = source();
    let first_pts = samples
        .first()
        .and_then(|s| s.timing.and_then(|t| t.pts()))
        .expect("a first PTS");
    let mut served = Served::new(&spec);
    // Two seconds of source: two one-second segments.
    for sample in &samples {
        if sample
            .timing
            .and_then(|t| t.pts())
            .is_some_and(|p| p >= first_pts + 2 * ONE_SECOND)
        {
            break;
        }
        served.publish(sample);
    }

    // A cue 1.5 s after the source's first sample: half a second into the
    // second segment (the first segment is the first second of source).
    let event_at = first_pts + ONE_SECOND + ONE_SECOND / 2;
    let (event, anchor) = scte35_event(event_at as u64);
    served.publish_event(event, anchor);
    served.segmenter.flush(broadcast_core::stage::Instant::ZERO);
    served.pump();

    let periods = served.mpd().await;
    let first = &periods[0];
    assert_eq!(first.start, Duration::ZERO);
    assert_eq!(first.presentation_time_offset, 0);

    // Segment 2's samples start 1 s into the served timeline; the cue is
    // 0.5 s after that = 1.5 s, in the video track's 90 kHz timescale.
    let (presentation_time, timescale, tfdt) = segment_emsg(&served, 2).await;
    assert_eq!(tfdt, 90_000, "segment 2 is one second in");
    assert_eq!(timescale, ts(90_000));
    assert_eq!(
        presentation_time, 135_000,
        "the box must say 1.5 s on the served timeline, not the source's PTS"
    );
    let seconds =
        presentation_seconds(first, presentation_time as f64 / f64::from(timescale.get()));
    assert!(
        (seconds - 1.5).abs() < 1e-9,
        "a player fires it at {seconds} s"
    );
}

#[tokio::test]
async fn a_cue_after_a_jump_of_a_hundred_seconds_carries_its_served_time() {
    let (spec, samples) = source();
    let first_pts = samples
        .first()
        .and_then(|s| s.timing.and_then(|t| t.pts()))
        .expect("a first PTS");
    let mut served = Served::new(&spec);
    let seconds = |served: &mut Served, first: usize, last: usize| {
        // Two seconds of the capture round `first..last` seconds after its first sample.
        for sample in &samples {
            let at = sample.timing.and_then(|t| t.pts()).unwrap_or(first_pts) - first_pts;
            if at >= (last as i64) * ONE_SECOND {
                break;
            }
            if at >= (first as i64) * ONE_SECOND {
                served.publish(sample);
            }
        }
    };
    seconds(&mut served, 0, 2);
    // A jump of 100 s: the same pictures carry a source PTS 100 s later.
    const JUMP: i64 = 100 * ONE_SECOND;
    for sample in &samples {
        let at = sample.timing.and_then(|t| t.pts()).unwrap_or(first_pts) - first_pts;
        if at >= 2 * ONE_SECOND {
            break;
        }
        let mut shifted = sample.clone();
        if let Some(t) = shifted.timing.as_mut() {
            t.shift(JUMP);
        }
        served.publish(&shifted);
    }

    // A cue 0.5 s after the jump's start: in the second segment of the new
    // Period (its first segment is the first second after the jump).
    let event_at = first_pts + JUMP + ONE_SECOND + ONE_SECOND / 2;
    let (event, anchor) = scte35_event(event_at as u64);
    served.publish_event(event, anchor);
    served.segmenter.flush(broadcast_core::stage::Instant::ZERO);
    served.pump();

    let periods = served.mpd().await;
    assert_eq!(periods.len(), 2, "the jump opens a second Period");
    let after = &periods[1];
    assert_eq!(after.start, Duration::from_secs(2));
    assert_eq!(after.start_number, 3, "the new Period starts at seq 3");
    assert_eq!(after.presentation_time_offset, 2 * 90_000);

    // The new Period's first segment (seq 3) is at 2 s; the cue is in seq 4.
    let (presentation_time, timescale, tfdt) = segment_emsg(&served, 4).await;
    assert_eq!(
        tfdt,
        3 * 90_000,
        "segment 4 is the second second after the jump"
    );
    assert_eq!(presentation_time, 3 * 90_000 + 45_000);
    let seconds =
        presentation_seconds(after, presentation_time as f64 / f64::from(timescale.get()));
    assert!(
        (seconds - 3.5).abs() < 1e-9,
        "a player fires the cue 3.5 s into the presentation, got {seconds}"
    );
}

#[tokio::test]
async fn a_cue_after_a_jump_back_carries_its_served_time() {
    let (spec, samples) = source();
    let first_pts = samples
        .first()
        .and_then(|s| s.timing.and_then(|t| t.pts()))
        .expect("a first PTS");
    let mut served = Served::new(&spec);
    // A first run far into the source clock (the capture's first 2 s).
    const START: i64 = 600 * ONE_SECOND;
    let run = |served: &mut Served, origin: i64| {
        for sample in &samples {
            let at = sample.timing.and_then(|t| t.pts()).unwrap_or(first_pts) - first_pts;
            if at >= 2 * ONE_SECOND {
                break;
            }
            let mut moved = sample.clone();
            if let Some(t) = moved.timing.as_mut() {
                t.shift(origin - first_pts);
            }
            served.publish(&moved);
        }
    };
    run(&mut served, START);
    // A jump back to the capture's own clock.
    run(&mut served, 0);

    let event_at = ONE_SECOND + ONE_SECOND / 2;
    let (event, anchor) = scte35_event(event_at as u64);
    served.publish_event(event, anchor);
    served.segmenter.flush(broadcast_core::stage::Instant::ZERO);
    served.pump();

    let periods = served.mpd().await;
    assert_eq!(periods.len(), 2, "the jump back opens a second Period");
    let after = &periods[1];
    assert_eq!(after.start, Duration::from_secs(2));
    assert_eq!(after.presentation_time_offset, 2 * 90_000);
    let (presentation_time, timescale, tfdt) = segment_emsg(&served, 4).await;
    assert_eq!(tfdt, 3 * 90_000);
    assert_eq!(presentation_time, 3 * 90_000 + 45_000);
    let seconds =
        presentation_seconds(after, presentation_time as f64 / f64::from(timescale.get()));
    assert!(
        (seconds - 3.5).abs() < 1e-9,
        "a player fires it at {seconds} s"
    );
}

#[tokio::test]
async fn a_cue_after_a_reconnect_carries_its_served_time() {
    let (spec, samples) = source();
    let first_pts = samples
        .first()
        .and_then(|s| s.timing.and_then(|t| t.pts()))
        .expect("a first PTS");
    // A route continuing a presentation 3 s in (a reconnect: the new program
    // starts its media timeline at the old one's end).
    let mut served = Served::new(&spec);
    served
        .segmenter
        .continue_after_reconnect(Duration::from_secs(3));
    // The source's clock starts at 10 s after the reconnect.
    const ORIGIN: i64 = 10 * ONE_SECOND;
    for sample in &samples {
        let at = sample.timing.and_then(|t| t.pts()).unwrap_or(first_pts) - first_pts;
        if at >= 2 * ONE_SECOND {
            break;
        }
        let mut moved = sample.clone();
        if let Some(t) = moved.timing.as_mut() {
            t.shift(ORIGIN - first_pts);
        }
        served.publish(&moved);
    }
    let event_at = ORIGIN + ONE_SECOND + ONE_SECOND / 2;
    let (event, anchor) = scte35_event(event_at as u64);
    served.publish_event(event, anchor);
    served.segmenter.flush(broadcast_core::stage::Instant::ZERO);
    served.pump();

    let periods = served.mpd().await;
    let first = &periods[0];
    // The segment 2's samples start at 4 s on the served timeline (3 s
    // continuation + 1 s); the cue is 0.5 s in = 4.5 s.
    let (presentation_time, timescale, tfdt) = segment_emsg(&served, 2).await;
    assert_eq!(tfdt, 4 * 90_000);
    assert_eq!(presentation_time, 4 * 90_000 + 45_000);
    let seconds =
        presentation_seconds(first, presentation_time as f64 / f64::from(timescale.get()));
    assert!(
        (seconds - 4.5).abs() < 1e-9,
        "a player fires it at {seconds} s"
    );
}
