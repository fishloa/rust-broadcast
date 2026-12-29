//! A Smooth pull from a loopback origin that serves no fragment for longer than its window, on a
//! clock [`SPEEDUP`] times faster than real time.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use broadcast_core::stage::Instant;
use media_plane::ingress::HandshakePolicy;
use media_plane::trunk::SampleCursorItem;
use test_harness::smooth_live::{self, AUDIO, TICKS_PER_SECOND, VIDEO};
use test_harness::values::nz;
use tokio_util::sync::CancellationToken;

use crate::clock::{HostClock, ScaledHostClock};
use crate::source::pull_target::run_segmented;
use crate::source::smooth_pull::SmoothPullRoute;
use crate::{RouteConfig, RouteHandle};

const SPEEDUP: u32 = 20;
const SECOND_US: u64 = 1_000_000;
const CHUNK_S: u64 = 2;
const CHUNK_TICKS: u64 = CHUNK_S * TICKS_PER_SECOND;
const FIRST_EDGE: u64 = 100;
const WINDOW: u64 = 8;
const OUTAGE: std::ops::Range<u64> = 10..30;
/// HANG GUARD: many times the run on the scaled clock.
const CEILING: Duration = Duration::from_secs(60);
const TIMED_RING: usize = 1 << 14;
const RING: usize = 16;

async fn serve(
    AxumPath(path): AxumPath<String>,
    State(clock): State<Arc<ScaledHostClock>>,
) -> axum::response::Response {
    let second = clock.mono_us() / SECOND_US;
    let edge = FIRST_EDGE + second / CHUNK_S;
    let held = edge - WINDOW..edge;
    let Some((stream, start)) = smooth_live::requested(&path) else {
        return smooth_live::manifest(&[held.clone(), held], [CHUNK_S; 2], true).into_response();
    };
    if OUTAGE.contains(&second) || !held.contains(&(start / CHUNK_TICKS)) {
        return StatusCode::NOT_FOUND.into_response();
    }
    smooth_live::fragment(stream, start).into_response()
}

#[tokio::test]
async fn a_smooth_route_plays_again_after_an_outage_longer_than_the_window() {
    let clock = Arc::new(ScaledHostClock::new(SPEEDUP));
    let app = Router::new()
        .route("/{*path}", get(serve))
        .with_state(Arc::clone(&clock));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let url = format!("http://{}/Manifest", listener.local_addr().expect("addr"));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let route_handle = Arc::new(RouteHandle::new(RouteConfig::default()));
    let cancel = CancellationToken::new();
    let pull = tokio::spawn({
        let (route_handle, cancel) = (Arc::clone(&route_handle), cancel.clone());
        let clock = Arc::clone(&clock);
        async move {
            let config = crate::source::base_trunk_config()
                .with_timed_capacity(nz(TIMED_RING))
                .with_sparse_capacity(nz(RING))
                .with_segment_capacity(nz(RING))
                .with_event_capacity(nz(RING))
                .with_part_capacity(nz(RING));
            let handshake = HandshakePolicy::establish_by(Instant::from_nanos(u64::MAX));
            let route = SmoothPullRoute::new("outage", url);
            run_segmented(&route, config, handshake, &route_handle, cancel, clock).await
        }
    });
    let after = FIRST_EDGE + OUTAGE.end / CHUNK_S;
    let played = tokio::time::timeout(CEILING, async {
        let trunk = route_handle.await_first_trunk().await;
        let mut cursor = trunk.subscribe_from_backlog();
        let mut chunks = [Vec::new(), Vec::new()];
        while chunks.iter().any(|c: &Vec<u64>| c.last() <= Some(&after)) {
            match cursor.poll() {
                Some(SampleCursorItem::Timed { track_id, sample }) => {
                    let dts = sample.timing.and_then(|t| t.dts()).expect("a time");
                    let dts = u64::try_from(dts).expect("positive");
                    if dts % CHUNK_TICKS == 0 {
                        chunks[track_id.value() as usize - 1].push(dts / CHUNK_TICKS);
                    }
                }
                Some(_) => {}
                None => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        }
        chunks
    })
    .await
    .expect("the route plays media made after the outage");
    let second = clock.mono_us() / SECOND_US;
    cancel.cancel();
    let _ = pull.await;
    server.abort();
    println!("both streams play on by {second} s: {played:?}");
    for stream in [VIDEO, AUDIO] {
        let chunks = &played[stream];
        assert!(chunks.windows(2).all(|w| w[1] > w[0]), "{chunks:?}");
        let jumps = chunks.windows(2).filter(|w| w[1] != w[0] + 1).count();
        assert_eq!(jumps, 1, "{chunks:?}");
    }
}
