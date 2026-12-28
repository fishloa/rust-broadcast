//! What real DASH clients compute for a SCTE-35 `emsg` event (issue #5314),
//! in dash.js and Shaka Player in headless Chromium.
//!
//! The origin is a real route with its `ProgramSegmenter`, fed a real capture
//! at a live pace, its DASH manifest and segments served by the real axum
//! router. A SCTE-35 cue is published at a known point of the source's clock;
//! dash.js reports the time it computes for the event
//! (`calculatedPresentationTime`) and the playback time it fires it at, and
//! Shaka Player reports its SCTE-35 region's `startTime` (its `scte35enter`
//! and `emsg` events). The expected value is the event's place on the served
//! timeline (the source time less the source DTS of the first sample), not
//! the source's own PTS.
//!
//! Skips (printing why) without a launchable Chromium, as `dash_av_dashjs.rs`
//! does, and fails instead under `REQUIRE_BROWSER_TESTS=1`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use media_plane::ProgramId;
use media_plane::segmenter::ProgramSegmenter;
use media_plane::trunk::{EventAnchor, RetentionClass, Trunk};
use multimux::origin::{AppState, router};
use multimux::output::Output;
use multimux::output::dash::DashOutput;
use multimux::route::{RouteConfig, RouteHandle};
use test_fixtures::process::output_bounded;
use timed_metadata::MediaTime;
use transmux::pipeline::{Sample, TrackSpec};

const PLAY_SECS: &str = "9";
const PLAYER_TIMEOUT_MS: u64 = 30_000;
const HARNESS_TIMEOUT: Duration = Duration::from_secs(90);
/// The served target duration: one second.
const TARGET_DURATION: Duration = Duration::from_secs(1);
/// One second of the 90 kHz video track.
const ONE_SECOND: i64 = 90_000;
/// The cue is placed this many seconds after the source's first sample: late
/// enough that both players have joined and are playing when it comes.
const CUE_AT_SECS: i64 = 6;
/// Where in its segment the cue sits: half a second into the second segment
/// after the one the cue's second is in.
const CUE_OFFSET_TICKS: i64 = ONE_SECOND / 2;

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    scheme: String,
    id: String,
    presentation_time: f64,
    fired_at: Option<f64>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Played {
    played: f64,
    current_time: f64,
    events: Vec<Event>,
    errors: Vec<String>,
}

/// The Shaka Player build the lock file pins (Apache-2.0), run in place of the vendored dash.js.
const SHAKA_SCRIPT: &str = "node_modules/shaka-player/dist/shaka-player.compiled.js";

fn assets() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/assets"))
}

fn player_ready() -> bool {
    test_fixtures::process::browser::ready(
        "dash_av_emsg",
        &assets(),
        &["dash.all.min.js", SHAKA_SCRIPT],
    )
}

fn play_with(url: &str, shaka: bool) -> Played {
    let mut command = Command::new("node");
    command
        .arg(assets().join("check_dash_emsg.mjs"))
        .arg(url)
        .args([PLAY_SECS, &PLAYER_TIMEOUT_MS.to_string()])
        .current_dir(assets());
    if shaka {
        command.arg(assets().join(SHAKA_SCRIPT));
    }
    let output = output_bounded(&mut command, HARNESS_TIMEOUT).expect("node");
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the harness could not run: {errors}"
    );
    let played: Played = serde_json::from_slice(&output.stdout).expect("one JSON object");
    eprintln!(
        "{player} {url}: {played:?}",
        player = if shaka { "Shaka" } else { "dash.js" }
    );
    played
}

fn source() -> (TrackSpec, Vec<Sample>) {
    let media =
        test_harness::collect::media_from_ts(&test_fixtures::read("ts/h264-only-testsrc.ts"))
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

/// One live run: the origin, its producer and the event's expected place.
struct Origin {
    url: String,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Origin {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// Starts the route serving `live/manifest.mpd` and its producer feeding the
/// capture at a live pace, publishing the cue at [`CUE_AT_SECS`] on the
/// source's clock.
async fn start(spec: TrackSpec, samples: Vec<Sample>) -> (Origin, f64) {
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(test_harness::values::nz(1 << 16))
            .with_sparse_capacity(test_harness::values::nz(64))
            .with_segment_capacity(test_harness::values::nz(64))
            .with_event_capacity(test_harness::values::nz(64))
            .with_part_capacity(test_harness::values::nz(1 << 16)),
    );
    let writer = trunk.writer().expect("trunk writer");
    writer.set_tracks(vec![spec.clone()]);
    let route = Arc::new(RouteHandle::new(
        RouteConfig::default()
            .with_target_duration(TARGET_DURATION)
            .with_part_target(Duration::from_millis(200))
            .with_window_segments(16),
    ));
    route.publish_program(ProgramId::new(0), Arc::clone(&trunk));
    route.set_track_specs(ProgramId::new(0), vec![spec.clone()]);
    let mut segmenter = ProgramSegmenter::try_new_with_siblings(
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

    let mut streams = std::collections::HashMap::new();
    streams.insert(
        "live".to_string(),
        (
            Arc::clone(&route),
            vec![Arc::new(DashOutput) as Arc<dyn Output>],
        ),
    );
    let app = router(Arc::new(AppState::new(streams)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let first_pts = samples
        .first()
        .and_then(|s| s.timing.and_then(|t| t.pts()))
        .expect("a first PTS");
    // Where the cue sits on the source clock and on the served timeline: the
    // served timeline starts at the first sample, and the capture's segments
    // are target-duration long, one per second (the capture's key frames are
    // one second apart).
    let event_at = first_pts + CUE_AT_SECS * ONE_SECOND + ONE_SECOND + CUE_OFFSET_TICKS;
    let expected = (CUE_AT_SECS + 1) as f64 + CUE_OFFSET_TICKS as f64 / ONE_SECOND as f64;

    tokio::spawn(async move {
        let mut timeline = timed_metadata::Timeline::default();
        let event = timeline.push_scte35(&splice_insert()).expect("parse");
        let mut published = false;
        let start = tokio::time::Instant::now();
        let mut first_at: Option<tokio::time::Instant> = None;
        for sample in &samples {
            let pts = sample.timing.and_then(|t| t.pts()).unwrap_or(first_pts);
            let offset = Duration::from_nanos(
                u64::try_from((pts - first_pts).max(0)).unwrap_or(0) * 1_000_000_000 / 90_000,
            );
            let first = *first_at.get_or_insert_with(tokio::time::Instant::now);
            let due = first + offset;
            let now = tokio::time::Instant::now();
            if due > now {
                tokio::time::sleep(due - now).await;
            }
            let _ = start;
            if !published && pts >= event_at {
                // The event belongs to the segment its source time falls in:
                // publish it once that segment's samples are being fed.
                writer.publish_event(
                    event.clone(),
                    EventAnchor::Media(MediaTime::from_90khz_ticks(event_at as u64)),
                );
                published = true;
            }
            writer.publish(spec.track_id, RetentionClass::Timed, sample.clone());
            multimux::source::segment::pump_segmenter(
                &mut segmenter,
                ProgramId::new(0),
                &trunk,
                &route,
                broadcast_core::stage::Instant::ZERO,
            );
        }
    });

    (
        Origin {
            url: format!("http://{addr}/live/manifest.mpd"),
            server,
        },
        expected,
    )
}

async fn plays() {
    if !player_ready() {
        return;
    }
    let mut failures = Vec::new();
    for shaka in [false, true] {
        let player = if shaka { "Shaka" } else { "dash.js" };
        let (spec, samples) = source();
        let (origin, expected) = start(spec, samples).await;
        let url = origin.url.clone();
        let played = tokio::task::spawn_blocking(move || play_with(&url, shaka))
            .await
            .expect("player");
        drop(origin);
        eprintln!(
            "{player}: played {} s, currentTime {:.3} s, events: {:?}",
            played.played, played.current_time, played.events
        );
        if !played.errors.is_empty() {
            failures.push(format!("{player}: errors {:?}", played.errors));
            continue;
        }
        let scte35: Vec<&Event> = played
            .events
            .iter()
            .filter(|e| e.scheme == "urn:scte:scte35:2013:bin" && e.id == "2002")
            .collect();
        if scte35.is_empty() {
            failures.push(format!(
                "{player}: no SCTE-35 event arrived (events: {:?}, played {} s)",
                played.events, played.played
            ));
            continue;
        }
        let times: Vec<f64> = scte35.iter().map(|e| e.presentation_time).collect();
        if times.iter().any(|t| (t - expected).abs() > 0.05) {
            failures.push(format!(
                "{player}: computed the event time {times:?}, expected {expected} s on the served timeline"
            ));
        }
        // And it fires at that time: dash.js's on-start dispatch and Shaka's
        // `scte35enter` report the playback time they reached.
        if let Some(fired) = scte35.iter().filter_map(|e| e.fired_at).next()
            && (fired - expected).abs() > 1.0
        {
            failures.push(format!(
                "{player}: fired the event at {fired} s, expected about {expected} s"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "players that disagreed with the served timeline:\n{}",
        failures.join("\n")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dashjs_and_shaka_fire_a_scte35_emsg_at_its_served_time() {
    plays().await;
}
