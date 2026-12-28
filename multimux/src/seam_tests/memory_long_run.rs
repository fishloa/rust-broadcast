//! A plain TS input with no viewer, in this test's own process: the live bytes
//! every 10 s over an endless TS-over-HTTP stream, to say whether a TS input
//! that nobody consumes grows.

use std::time::Duration;

use axum::Router;
use axum::response::IntoResponse as _;
use axum::routing::get;

use crate::route::{RouteConfig, RouteHandle};
use crate::source::ts_http::{TsHttpRoute, run_ts_http};

const SAMPLE_EVERY: Duration = Duration::from_secs(10);
const SHORT_SECONDS: u64 = 20;

fn live_kb() -> usize {
    crate::seam_tests::mp4_file_memory::A.live() >> 10
}

/// A TS-over-HTTP endpoint that sends `fixtures/ts/h264-aac.ts` over and over:
/// a plain TS input that never ends, like a live encoder's HTTP output.
async fn endless_ts_server() -> String {
    let ts = std::sync::Arc::new(test_fixtures::read("ts/h264-aac.ts"));
    let app = Router::new().route(
        "/stream.ts",
        get(move || {
            let ts = std::sync::Arc::clone(&ts);
            async move {
                let bodies = futures_util::stream::unfold(0usize, move |at| {
                    let ts = std::sync::Arc::clone(&ts);
                    async move {
                        let start = at % ts.len();
                        let end = (start + 7 * 188 * 8).min(ts.len());
                        Some((
                            Ok::<_, std::io::Error>(axum::body::Bytes::from(
                                ts[start..end].to_vec(),
                            )),
                            end,
                        ))
                    }
                });
                (
                    [(axum::http::header::CONTENT_TYPE, "video/mp2t")],
                    axum::body::Body::from_stream(bodies),
                )
                    .into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}/stream.ts")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ts_input_without_a_viewer_plateaus() {
    let seconds: u64 = std::env::var("WHIP_MEMORY_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(SHORT_SECONDS);
    let url = endless_ts_server().await;
    let route = TsHttpRoute::new("ts-memory", url);
    let trunk = crate::source::base_trunk_config();
    let window = 8usize;
    let ring_bytes = trunk.timed_capacity.get()
        + trunk.sparse_capacity.get()
        + trunk.segment_capacity.get()
        + trunk.event_capacity.get()
        + trunk.part_capacity.get();
    let route_handle = std::sync::Arc::new(RouteHandle::new(
        RouteConfig::default()
            .with_target_duration(Duration::from_millis(500))
            .with_part_target(Duration::from_millis(100))
            .with_window_segments(window),
    ));
    let cancel = tokio_util::sync::CancellationToken::new();
    let run = {
        let cancel = cancel.clone();
        let route_handle = std::sync::Arc::clone(&route_handle);
        async move {
            let _ = run_ts_http(
                &route,
                trunk,
                media_plane::ts_session::test_support::handshake(),
                &route_handle,
                cancel,
            )
            .await;
        }
    };
    let probe = {
        async move {
            let started = std::time::Instant::now();
            let mut samples = Vec::new();
            println!("t s, live KB, rss MB");
            loop {
                tokio::time::sleep(SAMPLE_EVERY).await;
                let t = started.elapsed().as_secs();
                let rss = std::process::Command::new("ps")
                    .args(["-o", "rss=", "-p", &std::process::id().to_string()])
                    .output()
                    .ok()
                    .and_then(|o| String::from_utf8(o.stdout).ok())
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .map_or(0, |kb| kb >> 10);
                let kb = live_kb();
                println!("{t}, {kb}, {rss}");
                samples.push(kb);
                if t >= seconds {
                    break;
                }
            }
            samples
        }
    };
    let samples = tokio::select! {
        () = run => {
            println!("the TS input ended on its own");
            Vec::new()
        }
        samples = probe => {
            cancel.cancel();
            samples
        }
    };
    println!("ts input done: live {} KB", live_kb());
    // The input's rings and segment window fill within the first samples
    // (a few MiB); from then on the live bytes stay within 1 MiB.
    let rest: Vec<usize> = samples.iter().skip(1).copied().collect();
    assert!(
        samples.first().is_some(),
        "the TS input ended before the first sample: {} KB left",
        live_kb()
    );
    assert!(
        !rest.is_empty(),
        "the run took a single sample: check WHIP_MEMORY_SECONDS"
    );
    let low = rest.iter().copied().min().unwrap_or(0);
    let high = rest.iter().copied().max().unwrap_or(0);
    assert!(
        high.saturating_sub(low) <= 1 << 10,
        "live KB after the first sample span {} KB: {samples:?}",
        high.saturating_sub(low)
    );
    println!(
        "rings: {} timed + {} sparse + {} segment + {} event + {} part = {ring_bytes} slots, window {window} segments",
        trunk.timed_capacity,
        trunk.sparse_capacity,
        trunk.segment_capacity,
        trunk.event_capacity,
        trunk.part_capacity
    );
    assert!(high > 0, "the TS input held nothing: it never ran");
}
