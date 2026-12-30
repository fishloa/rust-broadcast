//! An MPD request made before the route has a closed segment to state is held until the first
//! one closes, as a cold HLS playlist is, then answered; a hold that runs out is a `503` with
//! `Retry-After`, never a `404` and never a bare `503`.

use std::sync::Arc;
use std::time::Duration;

use axum::http::{StatusCode, header};
use tokio::time::Instant;
use tower::ServiceExt;

use crate::output::dash::DashOutput;
use crate::route::{RouteConfig, RouteHandle};
use crate::support::origin::{body_string, get};
use crate::testutil::{app_with, ingest_run};

const PUBLISH_DELAY: Duration = Duration::from_secs(1);
const MIN_BLOCKING_TIMEOUT: Duration = Duration::from_secs(5);
const SEGMENTS_FED: u32 = 3;

fn cold_route() -> Arc<RouteHandle> {
    Arc::new(RouteHandle::new(
        RouteConfig::default().with_target_duration(Duration::from_secs(1)),
    ))
}

#[tokio::test(start_paused = true)]
async fn a_cold_mpd_request_is_held_until_the_first_segment_closes() {
    let route = cold_route();
    let app = app_with(&route, Arc::new(DashOutput));

    let started = Instant::now();
    let request = app.clone().oneshot(get("/cam/manifest.mpd"));
    let publish = async {
        tokio::time::sleep(PUBLISH_DELAY).await;
        ingest_run(&route, SEGMENTS_FED).await
    };
    let (resp, _driver) = tokio::join!(request, publish);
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
