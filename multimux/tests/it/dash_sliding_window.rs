//! DASH / LL-DASH MPDs stay valid while the live window slides (issue #1058,
//! audit r07-C9).
//!
//! Before the fix `SegmentTemplate@startNumber` followed the window's OLDEST
//! segment while `MPD@availabilityStartTime` stayed fixed. ISO/IEC 23009-1
//! §5.3.9.5.3 defines the live edge of a `$Number$` + `@duration` template from
//! exactly those two attributes (segment N is available at
//! `AST + (N - startNumber + 1) * duration`), so once the window slid a player
//! computed segment numbers that were never published and got 404s.
//!
//! Here real H.264 access units (the committed `h264-aac-40s.ts` fixture) are
//! cut by the real `LlHlsSegmenter` into far more segments than the window
//! holds. After each new segment the MPD is fetched through the real router,
//! the segment numbers a DASH client derives from it AT THAT MOMENT (live edge
//! down to the time-shift-buffer start) are requested from the origin, and
//! every one must be served; the MPD must also pass `media-doctor`'s DASH
//! validator and keep `startNumber`/`@duration` constant as it refreshes.

use broadcast_core::ids::TrackId;
use multimux::route::RouteConfig;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use crate::support::origin::{body_string, get};
use axum::http::StatusCode;
use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use multimux::origin::{AppState, router};
use multimux::output::Output;
use multimux::output::dash::DashOutput;
use multimux::output::ll_dash::LlDashOutput;
use multimux::route::RouteHandle;
use tower::ServiceExt;
use transmux::ll_hls::LlHlsSegmenter;

const TARGET_DURATION: Duration = Duration::from_secs(2);
const PART_MS: u32 = 500;
/// Segments the route's rolling window holds.
const WINDOW: usize = 3;
/// How many segments to publish: well past several slides.
const PUBLISHED: u32 = 12;

/// What a DASH client reads from one MPD fetch.
struct Edge {
    start_number: u64,
    /// `@duration` in seconds.
    seg_secs: f64,
    /// `@timeShiftBufferDepth` in seconds.
    tsbd_secs: f64,
    media: String,
}

fn read_mpd(xml: &str) -> Edge {
    let mpd = Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash())
        .unwrap_or_else(|e| panic!("MPD parse: {e:?}\n{xml}"));
    let period = &mpd.periods[0];
    let set = &period.adaptation_sets[0];
    let t = set
        .segment
        .template
        .as_ref()
        .or(set.representations[0].segment.template.as_ref())
        .expect("SegmentTemplate");
    let info =
        match broadcast_dash::inherit::resolve_segment_info(period, set, &set.representations[0])
            .expect("resolve")
        {
            broadcast_dash::inherit::SegmentInfo::Template(info) => info,
            _ => panic!("expected a SegmentTemplate chain"),
        };
    Edge {
        start_number: info.multi.start_number,
        seg_secs: t.multi.duration.expect("@duration") as f64 / info.multi.timescale.get() as f64,
        tsbd_secs: mpd
            .time_shift_buffer_depth
            .expect("timeShiftBufferDepth")
            .as_secs_f64(),
        media: info.media.expect("media template"),
    }
}

/// The segment numbers a client derives at `elapsed` seconds after
/// `availabilityStartTime` (ISO/IEC 23009-1 §5.3.9.5.3): from the start of the
/// time-shift buffer up to the newest fully available segment.
fn derivable(e: &Edge, elapsed: f64) -> std::ops::RangeInclusive<u64> {
    let newest = e.start_number + (elapsed / e.seg_secs).floor() as u64 - 1;
    let oldest_rel = ((elapsed - e.tsbd_secs) / e.seg_secs).ceil().max(0.0) as u64;
    (e.start_number + oldest_rel)..=newest
}

/// Run one output (`manifest_path`) through the sliding-window scenario.
async fn slide(output: Arc<dyn Output>, manifest_path: &str) {
    let media = test_harness::collect::media_from_ts(
        &std::fs::read(test_fixtures::path("ts/h264-aac-40s.ts")).expect("fixture"),
    )
    .expect("demux fixture");
    let mut track = media
        .tracks
        .into_iter()
        .find(|t| matches!(t.spec.config, transmux::CodecConfig::Avc { .. }))
        .expect("video track");
    // The single-rendition outputs name the track DEFAULT_TRACK_ID (1).
    track.spec.track_id = TrackId::new(1);
    let specs = vec![track.spec.clone()];

    let store = Arc::new(RouteHandle::new(
        RouteConfig::default()
            .with_target_duration(TARGET_DURATION)
            .with_part_target(std::time::Duration::from_millis(u64::from(PART_MS)))
            .with_window_segments(WINDOW),
    ));
    let program = media_plane::ProgramId::new(0);
    store.publish_new_program(program);
    let mut seg = LlHlsSegmenter::with_part_target(
        specs.clone(),
        transmux::VIDEO_CLOCK_TIMESCALE,
        TARGET_DURATION,
        Duration::from_millis(u64::from(PART_MS)),
        test_harness::pending_limits(),
    )
    .expect("segmenter");
    store.set_init(program, seg.init_segment().expect("init"));
    store.set_track_specs(program, specs);

    let mut streams = HashMap::new();
    streams.insert("cam".to_string(), (store.clone(), vec![output]));
    let app = router(Arc::new(AppState::new(streams)));

    let mut samples = track.samples.into_iter();
    let mut published = 0u32;
    let mut first: Option<Edge> = None;
    while published < PUBLISHED {
        let s = samples
            .next()
            .expect("fixture has enough video for the run");
        seg.push(TrackId::new(1), s).expect("push");
        for part in seg.take_ready_parts() {
            store.add_part(program, part);
        }
        for segment in seg.take_ready_segments() {
            store.add_segment(program, segment).expect("add_segment");
            published += 1;

            // The MPD at this moment: exactly `published` segments exist and the
            // client's clock stands at their end, `published * D` after AST.
            let resp = app.clone().oneshot(get(manifest_path)).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let xml = body_string(resp).await;

            let mut report = media_doctor::Report::with_cap(10_000);
            media_doctor::check_dash_mpd(&xml, &mut report, &test_harness::limits::dash());
            assert!(
                report.findings().is_empty(),
                "media-doctor DASH findings after {published} segments: {:?}\n{xml}",
                report.findings()
            );

            let edge = read_mpd(&xml);
            let base = first.get_or_insert_with(|| Edge {
                start_number: edge.start_number,
                seg_secs: edge.seg_secs,
                tsbd_secs: 0.0,
                media: edge.media.clone(),
            });
            assert_eq!(
                edge.start_number, base.start_number,
                "startNumber moved after {published} segments (window slid): {xml}"
            );
            assert_eq!(edge.seg_secs, base.seg_secs, "@duration changed: {xml}");

            let elapsed = f64::from(published) * edge.seg_secs;
            let range = derivable(&edge, elapsed);
            assert!(
                !range.is_empty(),
                "client derives no segments at {elapsed}s: {xml}"
            );
            for n in range.clone() {
                let uri = edge
                    .media
                    .replace("$RepresentationID$", "1")
                    .replace("$Number$", &n.to_string());
                let resp = app
                    .clone()
                    .oneshot(get(&format!("/cam/{uri}")))
                    .await
                    .unwrap();
                assert_eq!(
                    resp.status(),
                    StatusCode::OK,
                    "{uri} derived from the MPD after {published} segments \
                     (client range {range:?}) is not served:\n{xml}"
                );
            }
            // The newest derivable number is the newest published one.
            assert_eq!(
                *range.end(),
                edge.start_number + u64::from(published) - 1,
                "live edge disagrees with what was published"
            );
        }
    }
    assert!(
        PUBLISHED as usize > WINDOW * 2,
        "the scenario must slide the window several times"
    );
}

#[tokio::test]
async fn dash_mpd_stays_servable_as_the_window_slides() {
    slide(Arc::new(DashOutput), "/cam/manifest.mpd").await;
}

#[tokio::test]
async fn ll_dash_mpd_stays_servable_as_the_window_slides() {
    slide(Arc::new(LlDashOutput), "/cam/manifest-ll.mpd").await;
}
