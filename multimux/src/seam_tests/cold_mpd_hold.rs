//! An MPD request made before the route has a closed segment to state is held until the first
//! one closes, as a cold HLS playlist is, then answered; a hold that runs out is a `503` with
//! `Retry-After`, never a `404` and never a bare `503`.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::http::{StatusCode, header};
use broadcast_core::ids::TrackId;
use tokio::time::Instant;
use tower::ServiceExt;

use crate::output::dash::DashOutput;
use crate::route::{RouteConfig, RouteHandle, SPTS_PROGRAM_ID};
use crate::support::origin::{body_string, get};
use crate::testutil::{app_with, first_segment, ingest_run, video_spec};

const PUBLISH_DELAY: Duration = Duration::from_secs(1);
const MIN_BLOCKING_TIMEOUT: Duration = Duration::from_secs(5);
const SEGMENTS_FED: u32 = 3;
const LONGER_THAN_RETAINED: Duration = Duration::from_secs(3600);

fn cold_route() -> Arc<RouteHandle> {
    Arc::new(RouteHandle::new(
        RouteConfig::default().with_target_duration(Duration::from_secs(1)),
    ))
}

/// Asks `route` for its MPD and fails unless the answer waits for `publish`, which starts
/// [`PUBLISH_DELAY`] later.
async fn is_held_until<T>(route: &Arc<RouteHandle>, publish: impl Future<Output = T>) {
    let started = Instant::now();
    let request = app_with(route, Arc::new(DashOutput)).oneshot(get("/cam/manifest.mpd"));
    let publish = async {
        tokio::time::sleep(PUBLISH_DELAY).await;
        publish.await
    };
    let (resp, _published) = tokio::join!(request, publish);
    let resp = resp.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        started.elapsed() >= PUBLISH_DELAY,
        "answered after {:?}, before the segment closed",
        started.elapsed()
    );
    assert!(body_string(resp).await.contains("<SegmentTimeline>"));
}

/// Announces a program with a picture and no segment.
fn announce(route: &RouteHandle) {
    route.publish_new_program(SPTS_PROGRAM_ID);
    route.set_track_specs(SPTS_PROGRAM_ID, vec![video_spec(TrackId::new(1))]);
}

async fn close_a_segment(route: &RouteHandle) {
    route
        .add_segment(SPTS_PROGRAM_ID, first_segment(1))
        .expect("add_segment");
}

#[tokio::test(start_paused = true)]
async fn a_cold_mpd_request_is_held_until_the_first_segment_closes() {
    let route = cold_route();
    is_held_until(&route, ingest_run(&route, SEGMENTS_FED)).await;
}

#[tokio::test(start_paused = true)]
async fn an_mpd_request_of_an_announced_program_is_held_until_its_first_segment_closes() {
    let route = cold_route();
    announce(&route);
    is_held_until(&route, close_a_segment(&route)).await;
}

#[tokio::test(start_paused = true)]
async fn an_mpd_request_is_held_once_the_replaced_programs_segments_have_expired() {
    let old = cold_route();
    announce(&old);
    close_a_segment(&old).await;
    let route = cold_route();
    route.continue_from(&old);
    announce(&route);
    let listed = || {
        let serving = route.serving(SPTS_PROGRAM_ID).expect("published");
        serving.dash_window_segments().len()
    };
    assert_eq!(listed(), 1, "the replaced program's segment");
    tokio::time::sleep(LONGER_THAN_RETAINED).await;
    assert_eq!(listed(), 0);
    is_held_until(&route, close_a_segment(&route)).await;
}

#[tokio::test(start_paused = true)]
async fn a_cold_mpd_hold_that_runs_out_is_503_with_retry_after() {
    let app = app_with(&cold_route(), Arc::new(DashOutput));

    let started = Instant::now();
    let resp = app.oneshot(get("/cam/manifest.mpd")).await.unwrap();
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(resp.headers().get(header::RETRY_AFTER).unwrap(), "1");
    assert!(
        started.elapsed() >= MIN_BLOCKING_TIMEOUT - Duration::from_millis(100),
        "gave up after {:?}",
        started.elapsed()
    );
}
