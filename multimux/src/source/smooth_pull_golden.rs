//! Sample-sequence goldens for the Smooth pull ingest session playing the
//! committed `fixtures/smooth/{av,av-low}` fixtures from a loopback origin.
//! `SMOOTH_PULL_GOLDEN_BLESS=<dir>` writes the traces instead of comparing.
//!
//! The engine plays each stream's chunks in order but the streams independently, so the order
//! across tracks is the order the origin's answers arrive in. The goldens therefore pin each
//! track's own sequence ([`per_track_order`]), and a delayed-origin test makes the arrival
//! order differ on purpose.
//!
//! The session's instants run on a clock [`CLOCK_SPEEDUP`] times faster than real time
//! ([`ScaledHostClock`]), so its retry backoff for the deliberately missing fragment (2 s, 4 s,
//! 8 s, then 10 s per attempt) costs a fraction of that in wall time. The loopback origin answers
//! in real time, well inside the scaled request timers.

use std::sync::Arc;
use std::time::Duration;

use crate::clock::ScaledHostClock;
use crate::source::pull_target::run_segmented;
use crate::source::smooth_pull::SmoothPullRoute;
use crate::{MultimuxError, RouteConfig, RouteHandle};
use axum::Router;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use broadcast_client::ErrorKind;
use broadcast_core::stage::Instant;
use media_plane::ProgramId;
use media_plane::ingress::HandshakePolicy;
use media_plane::trunk::SampleCursorItem;
use tokio_util::sync::CancellationToken;

use test_harness::values::nz;
const TIMED_RING: usize = 4096;
const RING: usize = 16;
const CLOCK_SPEEDUP: u32 = 20;
const PULL_CEILING: Duration = Duration::from_secs(150);
const READ_TIMEOUT: Duration = Duration::from_secs(120);
const TRACKS_PREFIX: &str = "tracks ";
const SAMPLE_PREFIX: &str = "sample track=";
const VIDEO_MARKER: &str = "video=";
const AUDIO_MARKER: &str = "audio=";
const ORIGIN_DELAY: Duration = Duration::from_millis(150);
const TAIL_LINES: usize = 3;
const GOLDEN_BLESS_ENV: &str = "SMOOTH_PULL_GOLDEN_BLESS";
const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(FNV_OFFSET_BASIS, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(FNV_PRIME)
    })
}

fn fnv1a_trace_line(track: u32, sample: &transmux::Sample) -> String {
    format!(
        "sample track={} dts={:?} pts={:?} dur={:?} sync={} len={} fnv={:016x}\n",
        track,
        sample.timing.and_then(|t| t.dts()),
        sample.timing.and_then(|t| t.pts()),
        sample.timing.and_then(|t| t.duration()),
        sample.flags.is_sync,
        sample.data.len(),
        fnv1a(&sample.data),
    )
}

struct Origin {
    fixture: String,
    delayed_marker: Option<&'static str>,
}

async fn fixture_handler(
    AxumPath(path): AxumPath<String>,
    State(origin): State<Arc<Origin>>,
) -> axum::response::Response {
    let rel = path.replace("%28", "(").replace("%29", ")");
    if origin
        .delayed_marker
        .is_some_and(|marker| rel.contains(marker))
    {
        tokio::time::sleep(ORIGIN_DELAY).await;
    }
    let fixture = &origin.fixture;
    match std::fs::read(test_fixtures::path(&format!("smooth/{fixture}/{rel}"))) {
        Ok(bytes) => bytes.into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn serve_fixture(
    fixture: &str,
    delayed_marker: Option<&'static str>,
) -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new()
        .route("/{*path}", get(fixture_handler))
        .with_state(Arc::new(Origin {
            fixture: fixture.to_owned(),
            delayed_marker,
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("axum server");
    });
    (format!("http://{addr}/Manifest"), server)
}

/// Pulls the fixture to its end through `run_smooth_pull` and renders the track set and every
/// sample the route published, in the order it published them.
async fn sample_trace(fixture: &str, delayed_marker: Option<&'static str>) -> String {
    let (url, server) = serve_fixture(fixture, delayed_marker).await;
    let route = SmoothPullRoute::new("golden", url).with_timeouts(
        crate::source::default_timeouts()
            .with_connect(READ_TIMEOUT)
            .with_read_idle(READ_TIMEOUT),
    );
    let route_handle = Arc::new(RouteHandle::new(
        RouteConfig::default()
            .with_target_duration(std::time::Duration::from_secs(4))
            .with_part_target(std::time::Duration::from_millis(500))
            .with_window_segments(4),
    ));
    let config = crate::source::base_trunk_config()
        .with_timed_capacity(nz(TIMED_RING))
        .with_sparse_capacity(nz(RING))
        .with_segment_capacity(nz(RING))
        .with_event_capacity(nz(RING))
        .with_part_capacity(nz(RING));
    let handshake = HandshakePolicy::establish_by(Instant::from_nanos(u64::MAX));
    let result = tokio::time::timeout(
        PULL_CEILING,
        run_segmented(
            &route,
            config,
            handshake,
            &route_handle,
            CancellationToken::new(),
            Arc::new(ScaledHostClock::new(CLOCK_SPEEDUP)),
        ),
    )
    .await
    .expect("a static manifest must end");
    server.abort();
    let mut out = String::new();
    let trunk = route_handle.await_first_trunk().await;
    let specs = loop {
        let specs = route_handle.track_specs(ProgramId::new(0));
        if !specs.is_empty() {
            break specs;
        }
        tokio::task::yield_now().await;
    };
    let ids: Vec<u32> = specs.iter().map(|t| t.track_id.value()).collect();
    out.push_str(&format!("tracks {ids:?}\n"));
    let mut cursor = trunk.subscribe_from_backlog();
    while let Some(item) = cursor.poll() {
        if let SampleCursorItem::Timed { track_id, sample } = item {
            out.push_str(&fnv1a_trace_line(track_id.value(), &sample));
        }
    }
    match result {
        Ok(()) => out.push_str("ended\n"),
        Err(MultimuxError::Session {
            kind: ErrorKind::SegmentFetchFailed { status },
            ..
        }) => out.push_str(&format!(
            "fatal connect failed: smooth-pull: fragment fetch failed (status {status:?})\n"
        )),
        Err(e) => out.push_str(&format!("fatal {e}\n")),
    }
    out
}

/// `trace` with each track's lines kept in their order and the tracks' lines grouped, so two
/// traces that differ only in how the tracks interleave compare equal.
fn per_track_order(trace: &str) -> String {
    let mut head = Vec::new();
    let mut samples = Vec::new();
    let mut tail = Vec::new();
    for line in trace.lines() {
        if line.starts_with(TRACKS_PREFIX) {
            head.push(line);
        } else if line.starts_with(SAMPLE_PREFIX) {
            samples.push(line);
        } else {
            tail.push(line);
        }
    }
    samples.sort_by_key(|line| {
        line.strip_prefix(SAMPLE_PREFIX)
            .and_then(|rest| rest.split(' ').next())
            .and_then(|id| id.parse::<u32>().ok())
    });
    head.into_iter()
        .chain(samples)
        .chain(tail)
        .map(|line| format!("{line}\n"))
        .collect()
}

async fn check_golden(fixture: &str, delayed_marker: Option<&'static str>) {
    let name = format!("pull-multimux-{fixture}.txt");
    let actual = sample_trace(fixture, delayed_marker).await;
    if let Ok(dir) = std::env::var(GOLDEN_BLESS_ENV) {
        std::fs::write(std::path::Path::new(&dir).join(&name), &actual).expect("write golden");
        return;
    }
    let expected = std::fs::read_to_string(test_fixtures::path(&format!("golden/smooth/{name}")))
        .expect("read golden");
    let (actual, expected) = (per_track_order(&actual), per_track_order(&expected));
    if actual != expected {
        let actual_lines: Vec<&str> = actual.lines().collect();
        let expected_lines: Vec<&str> = expected.lines().collect();
        let first = actual_lines
            .iter()
            .zip(&expected_lines)
            .position(|(a, e)| a != e)
            .unwrap_or_else(|| actual_lines.len().min(expected_lines.len()));
        panic!(
            "{name} differs from the recorded trace at line {first} ({} lines, recorded {}):\n  \
             actual:   {:?}\n  recorded: {:?}\nactual tail: {:?}",
            actual_lines.len(),
            expected_lines.len(),
            actual_lines.get(first),
            expected_lines.get(first),
            &actual_lines[actual_lines.len().saturating_sub(TAIL_LINES)..],
        );
    }
}

#[tokio::test]
async fn smooth_pull_golden_av() {
    check_golden("av", None).await;
}

#[tokio::test]
async fn smooth_pull_golden_av_with_the_video_answers_late() {
    check_golden("av", Some(VIDEO_MARKER)).await;
}

#[tokio::test]
async fn smooth_pull_golden_av_with_the_audio_answers_late() {
    check_golden("av", Some(AUDIO_MARKER)).await;
}

#[test]
fn per_track_order_ignores_the_interleave_but_not_a_track_s_own_order() {
    let a =
        "tracks [1, 2]\nsample track=1 dts=0\nsample track=2 dts=0\nsample track=1 dts=1\nended\n";
    let b =
        "tracks [1, 2]\nsample track=2 dts=0\nsample track=1 dts=0\nsample track=1 dts=1\nended\n";
    let c =
        "tracks [1, 2]\nsample track=1 dts=1\nsample track=1 dts=0\nsample track=2 dts=0\nended\n";
    assert_eq!(per_track_order(a), per_track_order(b));
    assert_ne!(per_track_order(a), per_track_order(c));
}

#[tokio::test]
async fn smooth_pull_golden_av_low() {
    check_golden("av-low", None).await;
}
