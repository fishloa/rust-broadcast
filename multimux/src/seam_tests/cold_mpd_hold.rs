//! An MPD request made before the route has a closed segment to state is held until the first
//! one closes, as a cold HLS playlist is, then answered; a hold that runs out is a `503` with
//! `Retry-After`, never a `404` and never a bare `503`.

use crate::route::RouteConfig;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::http::{StatusCode, header};
use tokio::time::Instant;
use tower::ServiceExt;

use crate::origin::{AppState, router};
use crate::output::Output;
use crate::output::dash::DashOutput;
use crate::route::RouteHandle;

use crate::support::origin::{body_string, get};
use crate::support::segmenter_feed::{
    FRAME_DUR, PART_TARGET_MS, TARGET_DURATION, drain_ready, feed_open_segment, video_batches_n,
    video_track_spec,
};

const FRAMES_PER_SEGMENT: u32 = 30;
const COLD_FRAMES: u32 = 20;
const SEGMENT_CLOSING_FRAMES: u32 = FRAMES_PER_SEGMENT + 2;
const PUBLISH_DELAY: Duration = Duration::from_secs(1);
const MIN_BLOCKING_TIMEOUT: Duration = Duration::from_secs(5);

fn cold_route() -> (Arc<RouteHandle>, transmux::ll_hls::LlHlsSegmenter) {
    let store = Arc::new(RouteHandle::new(
        RouteConfig::default()
            .with_target_duration(TARGET_DURATION)
            .with_part_target(std::time::Duration::from_millis(u64::from(PART_TARGET_MS)))
            .with_window_segments(8),
    ));
    let seg = feed_open_segment(
        &store,
        vec![video_track_spec()],
        video_batches_n(COLD_FRAMES),
    );
    (store, seg)
}

fn push_frames(
    store: &RouteHandle,
    seg: &mut transmux::ll_hls::LlHlsSegmenter,
    frames: std::ops::Range<u32>,
) {
    for i in frames {
        let ts = i64::from(i) * i64::from(FRAME_DUR);
        let sample = transmux::pipeline::Sample::new(
            vec![0xAA; 64],
            Some(ts),
            Some(ts),
            Some(FRAME_DUR),
            i % FRAMES_PER_SEGMENT == 0,
        )
        .expect("valid timing");
        seg.push(broadcast_core::ids::TrackId::new(1), sample)
            .expect("push");
        drain_ready(store, seg);
    }
}

fn app(store: &Arc<RouteHandle>) -> axum::Router {
    let mut streams = HashMap::new();
    streams.insert(
        "cam".to_string(),
        (
            Arc::clone(store),
            vec![Arc::new(DashOutput) as Arc<dyn Output>],
        ),
    );
    router(Arc::new(AppState::new(streams)))
}

#[tokio::test(start_paused = true)]
async fn a_cold_mpd_request_is_held_until_the_first_segment_closes() {
    let (store, mut seg) = cold_route();
    let app = app(&store);

    let started = Instant::now();
    let request = app.clone().oneshot(get("/cam/manifest.mpd"));
    let publish = async {
        tokio::time::sleep(PUBLISH_DELAY).await;
        push_frames(&store, &mut seg, COLD_FRAMES..SEGMENT_CLOSING_FRAMES);
    };
    let (resp, ()) = tokio::join!(request, publish);
    let resp = resp.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        started.elapsed() >= PUBLISH_DELAY,
        "answered after {:?}, before the segment closed",
        started.elapsed()
    );
    assert!(body_string(resp).await.contains("<SegmentTimeline>"));
}

#[tokio::test(start_paused = true)]
async fn a_cold_mpd_hold_that_runs_out_is_503_with_retry_after() {
    let (store, _seg) = cold_route();
    let app = app(&store);

    let started = Instant::now();
    let resp = app.clone().oneshot(get("/cam/manifest.mpd")).await.unwrap();
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(resp.headers().get(header::RETRY_AFTER).unwrap(), "1");
    assert!(
        started.elapsed() >= MIN_BLOCKING_TIMEOUT - Duration::from_millis(100),
        "gave up after {:?}",
        started.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn an_mpd_request_before_the_program_is_announced_is_held_too() {
    let store = Arc::new(RouteHandle::new(
        RouteConfig::default()
            .with_target_duration(TARGET_DURATION)
            .with_part_target(std::time::Duration::from_millis(u64::from(PART_TARGET_MS)))
            .with_window_segments(8),
    ));
    let app = app(&store);

    let started = Instant::now();
    let request = app.clone().oneshot(get("/cam/manifest.mpd"));
    let announce = async {
        tokio::time::sleep(PUBLISH_DELAY).await;
        let mut seg = feed_open_segment(
            &store,
            vec![video_track_spec()],
            video_batches_n(COLD_FRAMES),
        );
        push_frames(&store, &mut seg, COLD_FRAMES..SEGMENT_CLOSING_FRAMES);
    };
    let (resp, ()) = tokio::join!(request, announce);
    let resp = resp.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(started.elapsed() >= PUBLISH_DELAY);
}
