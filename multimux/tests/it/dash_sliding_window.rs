//! DASH / LL-DASH MPDs stay valid while the live window slides (issue #1058, audit r07-C9).
//!
//! `SegmentTemplate@startNumber` once followed the window's oldest segment while
//! `MPD@availabilityStartTime` stayed fixed, and a player that derived segment numbers from
//! `@duration` asked for segments that were never published. The MPD now lists the segments the
//! window holds, each at its own time (`SegmentTimeline`), so what a player may ask for is read
//! off the MPD, not derived.
//!
//! Here real H.264 access units (the committed `h264-aac-40s.ts` fixture) are cut by the real
//! `LlHlsSegmenter` into far more segments than the window holds. After each new segment the
//! MPD is fetched through the real router and must pass `media-doctor`'s DASH validator; the
//! segments it lists are exactly the ones the window holds, the newest is the newest published,
//! each is served, and `S@t` of each is the `tfdt` it is served with.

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

/// The segments `xml` lists as `(number, S@t)`, and the media template.
fn listed(xml: &str) -> (Vec<(u64, u64)>, String) {
    let mpd = Mpd::parse_with(xml.as_bytes(), &test_harness::limits::dash())
        .unwrap_or_else(|e| panic!("MPD parse: {e:?}\n{xml}"));
    assert_eq!(mpd.periods.len(), 1, "{xml}");
    let template = test_harness::dash::timeline::template_of(&mpd.periods[0]);
    let segments = test_harness::dash::timeline::listed_segments(template)
        .into_iter()
        .map(|segment| (segment.number, segment.t))
        .collect();
    (segments, template.media.clone().expect("media template"))
}

/// Run one output (`manifest_path`) through the sliding-window scenario.
async fn slide(output: Arc<dyn Output>, manifest_path: &str, lists_segment_under_way: bool) {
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

            let (mut segments, media) = listed(&xml);
            if lists_segment_under_way
                && segments
                    .last()
                    .is_some_and(|(n, _)| *n > u64::from(published))
            {
                let (number, _) = segments.pop().expect("the segment under way");
                assert_eq!(number, u64::from(published) + 1, "{xml}");
            }
            let held = u64::from(published).min(WINDOW as u64);
            let first_held = u64::from(published) - held + 1;
            assert_eq!(
                segments
                    .iter()
                    .map(|(number, _)| *number)
                    .collect::<Vec<_>>(),
                (first_held..=u64::from(published)).collect::<Vec<_>>(),
                "the MPD lists the segments the window holds: {xml}"
            );
            let init = store.init_bytes(program).expect("init");
            for (number, t) in &segments {
                let uri = media
                    .replace("$RepresentationID$", "1")
                    .replace("$Number$", &number.to_string());
                let resp = app
                    .clone()
                    .oneshot(get(&format!("/cam/{uri}")))
                    .await
                    .unwrap();
                assert_eq!(
                    resp.status(),
                    StatusCode::OK,
                    "{uri} listed by the MPD after {published} segments is not served:\n{xml}"
                );
                let segment = axum::body::to_bytes(resp.into_body(), usize::MAX)
                    .await
                    .expect("body");
                let media = test_harness::collect::media_from_mp4(
                    &[init.to_vec(), segment.to_vec()].concat(),
                    test_harness::collect::CollectMode::Seekable,
                )
                .expect("demux");
                let shown = media.tracks[0]
                    .samples
                    .iter()
                    .filter_map(|sample| sample.timing.and_then(|timing| timing.pts()))
                    .min()
                    .expect("a presentation time");
                assert_eq!(
                    i64::try_from(*t).expect("fits"),
                    shown,
                    "S@t of segment {number} is not where its first picture is shown:\n{xml}"
                );
            }
        }
    }
    assert!(
        PUBLISHED as usize > WINDOW * 2,
        "the scenario must slide the window several times"
    );
}

#[tokio::test]
async fn dash_mpd_stays_servable_as_the_window_slides() {
    slide(Arc::new(DashOutput), "/cam/manifest.mpd", false).await;
}

#[tokio::test]
async fn ll_dash_mpd_stays_servable_as_the_window_slides() {
    slide(Arc::new(LlDashOutput), "/cam/manifest-ll.mpd", true).await;
}
