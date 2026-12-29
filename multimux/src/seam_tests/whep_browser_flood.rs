//! #4955 area 3: a real browser playing WHEP and publishing WHIP on a multimux origin while
//! a flood of the kinds of `webrtc_hostile_peers` runs against the same origin.
//!
//! The harness `tests/assets/whep_playback_flood.mjs` is `whep_playback.mjs` with a sample a
//! second: `framesDecoded`, `framesReceived`, `framesDropped`, `packetsLost` and the
//! `<video>` element's `currentTime`. It announces every stage on stderr (`STAGE {...}` as
//! `browser-launched`, `page-open`, `whip-post-sent`/`-answered`, `publisher-connected`,
//! `whep-post-sent`/`-answered`, `viewer-connected`, `viewer-track`, `first-frame-decoded`,
//! `loop-ended`, `evaluate-returned`, `browser-closed`), and the test reads them as they
//! arrive. The flood starts only once `first-frame-decoded` has been read, and
//! [`assert_flood_inside_samples`] checks that it started no earlier than the first sample
//! and ended no later than the last. Every wait in the harness (ICE gathering, the POST
//! fetches, the track event, `videoEl.play()`) is time-bounded, and the loop holds for
//! `hold_ms` from the first decoded frame, giving up with `no decoded frame within ...`
//! after `FIRST_FRAME_TIMEOUT_MS`.
//!
//! The regression test (`real_browser_whep_playback_decodes_under_flood`) runs a 6 s flood
//! and asserts, for the samples inside the flood window only, a minimum decode rate
//! ([`MIN_FRAMES_PER_SECOND_UNDER_FLOOD`]), no frozen interval, no frame dropped and no
//! packet lost. The measurement runs a baseline (no flood) and a 20 s flood and prints the
//! frames per second before, during and after, dropped, lost and freezes.

use std::io::BufRead as _;
use std::net::SocketAddr;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::{mpsc, oneshot};

use crate::config::{Config, InputSpec, Route};
use crate::dvr::DvrConfig;
use crate::output::OutputKind;
use crate::registry::SchemeRegistry;
use crate::seam_tests::webrtc_hostile_peers::{FLOODS, FloodRng, Peer};
use crate::test_support::listener::bind_tcp;

/// How long the harness waits for each `RTCPeerConnection.connectionState` to reach
/// `"connected"`.
const CONNECT_TIMEOUT_MS: u64 = 15_000;

/// The longest the harness waits for the viewer's first decoded frame before it gives up
/// and reports `no decoded frame within ...`. The viewer's play() and every other wait in the
/// harness are bounded too, so a stream the viewer never receives cannot hang the run.
/// With the WHIP ingest asking its publisher for a keyframe (Picture Loss Indication) the
/// first picture comes within a few hundred milliseconds of the viewer connecting; the bound
/// is only a hang guard well above that.
const FIRST_FRAME_TIMEOUT_MS: u64 = 30_000;

/// The viewer's first decoded picture must arrive within this many milliseconds of it
/// connecting: well inside the 3 s the WHIP keyframe request makes it (measured ~100 ms).
const FIRST_PICTURE_BOUND_MS: u64 = 3_000;

fn assets_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/assets"))
}

fn browser_ready() -> bool {
    test_fixtures::process::browser::ready(
        "whep_browser_flood",
        &assets_dir(),
        &["whep_playback_flood.mjs"],
    )
}

/// One sample of the viewer's own statistics, as the harness prints them.
#[derive(Debug, serde::Deserialize)]
struct Sample {
    at: u64,
    t: u64,
    #[serde(rename = "framesDecoded")]
    frames_decoded: u64,
    #[serde(rename = "framesReceived")]
    frames_received: u64,
    #[serde(rename = "framesDropped")]
    frames_dropped: u64,
    #[serde(rename = "packetsLost")]
    packets_lost: u64,
    #[serde(rename = "videoCurrentTime")]
    video_current_time: f64,
    /// Key frames the publisher's encoder has sent on this connection so far.
    #[serde(rename = "keyFramesEncoded", default)]
    key_frames_encoded: u64,
}

/// The measured result `tests/assets/whep_playback_flood.mjs` prints.
#[derive(Debug, serde::Deserialize)]
struct FloodPlayback {
    ok: bool,
    #[serde(rename = "loopEnded")]
    loop_ended: Option<u64>,
    #[serde(rename = "slowestStats")]
    slowest_stats: Option<u64>,
    #[serde(rename = "statsCalls")]
    stats_calls: Option<u64>,
    error: Option<String>,
    #[serde(rename = "publishConnectionState")]
    publish_connection_state: Option<String>,
    #[serde(rename = "viewerConnectionState")]
    viewer_connection_state: Option<String>,
    samples: Vec<Sample>,
    #[serde(rename = "framesDecoded")]
    frames_decoded: u64,
    #[serde(rename = "framesReceived")]
    frames_received: u64,
    #[serde(rename = "framesDropped")]
    frames_dropped: u64,
    #[serde(rename = "packetsLost")]
    packets_lost: u64,
    #[serde(rename = "videoCurrentTime")]
    video_current_time: f64,
    freezes: u64,
}

/// One line the harness wrote on stderr and when the test read it.
#[derive(Debug, Clone)]
struct Line {
    text: String,
    received_at_ms: u64,
}

/// One `STAGE {"stage":"...","at":<epoch ms>,...}` line the harness writes as it goes.
#[derive(Debug, serde::Deserialize)]
struct Stage {
    stage: String,
    at: u64,
}

fn parse_stage(text: &str) -> Option<Stage> {
    let json = text.strip_prefix("STAGE ")?;
    serde_json::from_str(json).ok()
}

/// Milliseconds on the epoch: the same clock `Date.now()` in the harness reads.
fn now_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("the clock is after the epoch")
            .as_millis(),
    )
    .expect("epoch ms fits in u64")
}

/// A running `whep_playback_flood.mjs` whose stderr is read live.
struct Harness {
    child: Option<std::process::Child>,
    lines: mpsc::UnboundedReceiver<Line>,
    collected: Arc<Mutex<Vec<Line>>>,
    stdout: oneshot::Receiver<String>,
}

impl Harness {
    fn spawn(whip_url: &str, whep_url: &str, hold_ms: u64) -> Self {
        let mut child = Command::new("node")
            .arg(assets_dir().join("whep_playback_flood.mjs"))
            .arg(whip_url)
            .arg(whep_url)
            .arg(CONNECT_TIMEOUT_MS.to_string())
            .arg(hold_ms.to_string())
            .arg(FIRST_FRAME_TIMEOUT_MS.to_string())
            .current_dir(assets_dir())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn node whep_playback_flood.mjs");
        let stderr = child.stderr.take().expect("stderr");
        let mut stdout = child.stdout.take().expect("stdout");
        let (lines_tx, lines) = mpsc::unbounded_channel();
        let (stdout_tx, stdout_rx) = oneshot::channel();
        let collected = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&collected);
        std::thread::spawn(move || {
            for text in std::io::BufReader::new(stderr)
                .lines()
                .map_while(Result::ok)
            {
                let line = Line {
                    text,
                    received_at_ms: now_ms(),
                };
                eprintln!("[harness {}] {}", line.received_at_ms, line.text);
                heard.lock().expect("lines lock").push(line.clone());
                let _ = lines_tx.send(line);
            }
            let mut rest = String::new();
            let _ = std::io::Read::read_to_string(&mut stdout, &mut rest);
            let _ = stdout_tx.send(rest);
        });
        Self {
            child: Some(child),
            lines,
            collected,
            stdout: stdout_rx,
        }
    }

    /// Wait for the line that announces `stage`; returns its `at` on the harness's clock.
    /// Wait for the line that announces `stage`; `None` when the harness ends without it.
    async fn wait_stage(&mut self, stage: &str) -> Option<u64> {
        loop {
            let line = self.lines.recv().await?;
            if let Some(parsed) = parse_stage(&line.text)
                && parsed.stage == stage
            {
                return Some(parsed.at);
            }
        }
    }

    fn lines_so_far(&self) -> Vec<Line> {
        self.collected.lock().expect("lines lock").clone()
    }

    /// The `at` of the first line in `lines` announcing `stage`.
    fn stage_at(lines: &[Line], stage: &str) -> Option<u64> {
        lines
            .iter()
            .filter_map(|line| parse_stage(&line.text))
            .find(|parsed| parsed.stage == stage)
            .map(|parsed| parsed.at)
    }

    /// Wait for the harness to exit and return its measured result, with the
    /// epoch-ms instants of the `viewer-connected` and `first-frame-decoded`
    /// stages.
    async fn finish(mut self) -> (FloodPlayback, Option<u64>, Option<u64>) {
        let stdout = (&mut self.stdout)
            .await
            .expect("the harness thread must deliver its stdout");
        let status = self
            .child
            .take()
            .expect("the child is held until finish")
            .wait()
            .expect("wait for the harness");
        let lines = self.lines_so_far();
        let stderr_text: String = lines
            .iter()
            .map(|line| format!("{} {}\n", line.received_at_ms, line.text))
            .collect();
        eprintln!("[whep_playback_flood.mjs stderr, received_at_ms text]\n{stderr_text}");
        assert!(
            status.success(),
            "whep_playback_flood.mjs must exit 0: {stderr_text}"
        );
        let playback = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| {
            panic!("whep_playback_flood.mjs must print one JSON object: {e}\nstdout: {stdout}")
        });
        (
            playback,
            Self::stage_at(&lines, "viewer-connected"),
            Self::stage_at(&lines, "first-frame-decoded"),
        )
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Start the WHIP-ingest -> WHEP-egress origin on loopback, as `whep_egress.rs` does.
/// Returns the server task, the WHIP and WHEP addresses (each serves `/whip` and `/whep`).
fn start_origin() -> (
    tokio::task::JoinHandle<Result<(), crate::MultimuxError>>,
    SocketAddr,
    SocketAddr,
    std::net::SocketAddr,
) {
    let (bind_addr, bind_listener) = bind_tcp();
    let (whip_addr, whip_listener) = bind_tcp();
    let (whep_addr, whep_listener) = bind_tcp();
    let mut prebound = crate::config::PreboundBinds::default();
    prebound
        .with_tcp(whip_addr.to_string(), whip_listener)
        .with_tcp(whep_addr.to_string(), whep_listener);
    let mut config = Config::default()
        .with_bind(bind_addr.to_string())
        .with_target_duration(Duration::from_millis(500))
        .with_part_target(Duration::from_millis(100))
        .with_window_segments(8)
        .with_routes(vec![Route {
            damage_policy: Default::default(),
            name: "cam".to_string(),
            input: InputSpec::Whip {
                listen: whip_addr.to_string(),
            },
            outputs: vec![OutputKind::Whep {
                listen: whep_addr.to_string(),
            }],
            dvr: DvrConfig::default(),
            ts_hls_cut: Default::default(),
            ts_hls_idr_fallback: Default::default(),
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_rendition_sources: Vec::new(),
            closed_caption_overrides: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles: true,
        }]);
    config.prebound = prebound;

    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(config)
                .with_registry(SchemeRegistry::new())
                .with_prebound_media(bind_listener),
        )
        .serve(),
    );
    // `_` keeps the compiler from warning about the unused address when only `whip_addr`
    // and `whep_addr` are needed; bind_addr is the media address.
    (server, whip_addr, whep_addr, bind_addr)
}

/// Flood the origin's WHEP and WHIP routes with all eight kinds at once for `seconds`: four
/// peers on `/whep`, four on `/whip`, each its own kind; a task per peer. Each stops after
/// `seconds`.
fn spawn_flood(
    whep_addr: SocketAddr,
    whip_addr: SocketAddr,
    seconds: u64,
) -> Vec<tokio::task::JoinHandle<u64>> {
    let mut tasks = Vec::new();
    for (index, kind) in FLOODS.into_iter().enumerate() {
        let (addr, path) = if index % 2 == 0 {
            (whep_addr, "/whep")
        } else {
            (whip_addr, "/whip")
        };
        tasks.push(tokio::spawn(async move {
            let mut peer = Peer::connect(addr, path).await;
            let mut rng = FloodRng(0x9e37_79b9_7f4a_7c15 ^ (index as u64) << 40);
            let deadline = Instant::now() + Duration::from_secs(seconds);
            let mut sent = 0u64;
            while let Some(()) = peer.flood_one(kind, &mut rng, deadline).await {
                sent += 1;
            }
            eprintln!("flood {kind:?} on {path}: sent {sent}");
            sent
        }));
    }
    tasks
}

/// What one run of the harness measured, with the window the flood occupied.
struct Run {
    playback: FloodPlayback,
    /// When the harness announced the viewer connected and its first decoded
    /// frame (epoch ms).
    viewer_connected_at: Option<u64>,
    first_frame_at: Option<u64>,
    /// When the flood's datagrams started and the last datagram went (epoch ms).
    flood_start_at: Option<u64>,
    flood_end_at: Option<u64>,
    flood_datagrams: u64,
}

/// Run the browser harness for `hold_ms`. With `flood_seconds > 0`, all eight flood kinds
/// run for `flood_seconds` starting only once the harness has reported the first decoded
/// frame, so the flood is known to fall inside playback.
async fn play(
    whep_addr: SocketAddr,
    whip_addr: SocketAddr,
    hold_ms: u64,
    flood_seconds: u64,
) -> Run {
    let whip_url = format!("http://{whip_addr}/whip");
    let whep_url = format!("http://{whep_addr}/whep");
    let mut harness = Harness::spawn(&whip_url, &whep_url, hold_ms);
    let mut first_frame_at = None;
    let mut flood_start_at = None;
    let flood_done = if flood_seconds > 0 {
        match harness.wait_stage("first-frame-decoded").await {
            Some(first_frame) => {
                first_frame_at = Some(first_frame);
                let started = now_ms();
                flood_start_at = Some(started);
                let tasks = spawn_flood(whep_addr, whip_addr, flood_seconds);
                Some(tokio::spawn(async move {
                    let mut total = 0u64;
                    for task in tasks {
                        total += task.await.unwrap_or(0);
                    }
                    (total, now_ms())
                }))
            }
            None => None,
        }
    } else {
        None
    };
    let (playback, viewer_connected_at, finished_first_frame_at) = harness.finish().await;
    let first_frame_at = first_frame_at.or(finished_first_frame_at);
    let (flood_datagrams, flood_end_at) = match flood_done {
        Some(done) => {
            let (total, end) = done.await.expect("the flood tasks must finish");
            (total, Some(end))
        }
        None => (0, None),
    };
    Run {
        playback,
        viewer_connected_at,
        first_frame_at,
        flood_start_at,
        flood_end_at,
        flood_datagrams,
    }
}

fn print_summary(label: &str, run: &Run) {
    let result = &run.playback;
    eprintln!(
        "loopEnded={:?} slowestStats={:?} statsCalls={:?}",
        result.loop_ended, result.slowest_stats, result.stats_calls
    );
    eprintln!(
        "{label}: ok={} publish={:?} viewer={:?} decoded={} received={} dropped={} lost={} \
         freezes={} currentTime={:.2} samples={} error={:?}",
        result.ok,
        result.publish_connection_state,
        result.viewer_connection_state,
        result.frames_decoded,
        result.frames_received,
        result.frames_dropped,
        result.packets_lost,
        result.freezes,
        result.video_current_time,
        result.samples.len(),
        result.error
    );
    eprintln!(
        "  window: first_frame_at={:?} flood_start_at={:?} flood_end_at={:?} \
         first_sample_at={:?} last_sample_at={:?} flood_datagrams={}",
        run.first_frame_at,
        run.flood_start_at,
        run.flood_end_at,
        result.samples.first().map(|s| s.at),
        result.samples.last().map(|s| s.at),
        run.flood_datagrams
    );
    let mut previous: Option<(u64, u64)> = None;
    for sample in &result.samples {
        let rate = match previous {
            Some((t, frames)) if sample.t > t => {
                ((sample.frames_decoded - frames) as f64 * 1000.0) / (sample.t - t) as f64
            }
            _ => 0.0,
        };
        eprintln!(
            "  t={:5}ms at={} decoded={} ({rate:.1}/s) received={} dropped={} lost={} ct={:.2}",
            sample.t,
            sample.at,
            sample.frames_decoded,
            sample.frames_received,
            sample.frames_dropped,
            sample.packets_lost,
            sample.video_current_time
        );
        previous = Some((sample.t, sample.frames_decoded));
    }
}

/// The flood must have run inside the sampled playback: started no earlier than the first
/// sample and finished no later than the last.
fn assert_flood_inside_samples(label: &str, run: &Run) {
    let first = run
        .playback
        .samples
        .first()
        .expect("at least one sample")
        .at;
    let last = run.playback.samples.last().expect("at least one sample").at;
    let start = run.flood_start_at.expect("the flood started");
    let end = run.flood_end_at.expect("the flood ended");
    assert!(
        first <= start,
        "{label}: the flood started at {start} before the first sample at {first}"
    );
    assert!(
        end <= last,
        "{label}: the flood ended at {end} after the last sample at {last}"
    );
}

/// What the viewer's own statistics say between the last sample at or before `from` and the
/// first sample at or after `to`.
#[derive(Debug)]
struct Window {
    frames_decoded: u64,
    frames_received: u64,
    frames_dropped: u64,
    packets_lost: u64,
    span_ms: u64,
    /// Consecutive samples inside the window whose decoded-frame count did not move.
    frozen: usize,
}

fn window_of(samples: &[Sample], from: u64, to: u64) -> Window {
    let before = samples
        .iter()
        .rev()
        .find(|s| s.at <= from)
        .expect("a sample at or before the window");
    let after = samples
        .iter()
        .find(|s| s.at >= to)
        .expect("a sample at or after the window");
    let first = samples
        .iter()
        .position(|s| s.at == before.at)
        .expect("the before sample is in the list");
    let last = samples
        .iter()
        .position(|s| s.at == after.at)
        .expect("the after sample is in the list");
    let frozen = samples[first..=last]
        .windows(2)
        .filter(|pair| pair[1].frames_decoded == pair[0].frames_decoded)
        .count();
    Window {
        frames_decoded: after.frames_decoded - before.frames_decoded,
        frames_received: after.frames_received - before.frames_received,
        frames_dropped: after.frames_dropped - before.frames_dropped,
        packets_lost: after.packets_lost - before.packets_lost,
        span_ms: after.at - before.at,
        frozen,
    }
}

impl Window {
    fn frames_per_second(&self) -> f64 {
        self.frames_decoded as f64 * 1000.0 / self.span_ms.max(1) as f64
    }
}

/// The viewer must keep decoding at this rate while the flood runs. The fake camera produces
/// 20 frames a second; a viewer that froze for the whole flood decodes 0 and fails.
const MIN_FRAMES_PER_SECOND_UNDER_FLOOD: f64 = 10.0;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_browser_whep_playback_decodes_under_flood() {
    if !browser_ready() {
        return;
    }
    let (server, whip_addr, whep_addr, _media) = start_origin();
    // Hold 12 s; the flood runs 6 s starting at the first decoded frame.
    let run = play(whep_addr, whip_addr, 12_000, 6).await;
    server.abort();
    print_summary("browser under flood", &run);
    assert_flood_inside_samples("browser under flood", &run);
    let result = &run.playback;
    assert_eq!(
        result.publish_connection_state.as_deref(),
        Some("connected"),
        "the publisher must connect: {:?}",
        result.error
    );
    assert_eq!(
        result.viewer_connection_state.as_deref(),
        Some("connected"),
        "the viewer must connect: {:?}",
        result.error
    );
    let connected = run.viewer_connected_at.expect("the viewer connected");
    let first_frame = run.first_frame_at.expect("the viewer decoded a frame");
    eprintln!(
        "first picture {} ms after the viewer connected",
        first_frame.saturating_sub(connected)
    );
    assert!(
        first_frame.saturating_sub(connected) <= FIRST_PICTURE_BOUND_MS,
        "the viewer's first picture came {} ms after it connected (bound {FIRST_PICTURE_BOUND_MS} ms)",
        first_frame.saturating_sub(connected)
    );
    let during = window_of(
        &result.samples,
        run.flood_start_at.expect("the flood started"),
        run.flood_end_at.expect("the flood ended"),
    );
    eprintln!(
        "during the flood: {during:?} ({:.1} frames/s)",
        during.frames_per_second()
    );
    assert!(
        during.frames_per_second() >= MIN_FRAMES_PER_SECOND_UNDER_FLOOD,
        "the decoder stopped while the flood ran: {during:?} ({:.1} frames/s, need {MIN_FRAMES_PER_SECOND_UNDER_FLOOD})",
        during.frames_per_second()
    );
    assert_eq!(
        during.frozen, 0,
        "the viewer froze for part of the flood: {during:?}"
    );
    assert_eq!(
        during.frames_dropped, 0,
        "frames dropped under the flood: {during:?}"
    );
    assert!(
        during.packets_lost <= 2,
        "packets lost under the flood: {during:?}"
    );
    assert!(
        during.frames_received >= during.frames_decoded && during.frames_received > 0,
        "frames stopped arriving under the flood: {during:?}"
    );
}

/// The WHIP ingest's keyframe requests set the publisher's keyframe interval to about the
/// route's target duration (500 ms here): over 20 s of publishing the encoder sends one keyframe
/// per target duration rather than the ~3000 frames a browser sends on its own. Not run in the
/// suite (a 20 s browser run): the regression test above is the suite gate.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "measurement: 20 s browser publish"]
async fn measure_keyframe_interval() {
    if !browser_ready() {
        return;
    }
    const HOLD_MS: u64 = 22_000;
    let (server, whip_addr, whep_addr, _media) = start_origin();
    let run = play(whep_addr, whip_addr, HOLD_MS, 0).await;
    server.abort();
    print_summary("keyframe interval", &run);
    let samples = &run.playback.samples;
    let connected = run.viewer_connected_at.expect("the viewer connected");
    let first_frame = run.first_frame_at.expect("the viewer decoded a frame");
    eprintln!(
        "first picture {} ms after the viewer connected",
        first_frame.saturating_sub(connected)
    );
    let first = samples.first().expect("a sample");
    let last = samples.last().expect("a sample");
    let seconds = (last.at - first.at) as f64 / 1000.0;
    let keyframes = last
        .key_frames_encoded
        .saturating_sub(first.key_frames_encoded);
    let interval = if keyframes > 0 {
        seconds / keyframes as f64
    } else {
        f64::INFINITY
    };
    eprintln!(
        "{keyframes} keyframes in {seconds:.1} s: one every {interval:.2} s (route target 0.5 s)"
    );
    assert!(
        interval > 0.2 && interval < 1.2,
        "the keyframe interval is {interval:.2} s, not near the 0.5 s target"
    );
}

/// Print the frames per second of a run before, during and after its flood: `before` is
/// `None` for a run whose flood started at the first decoded frame (there is no stretch of
/// playback before it).
fn print_windows(label: &str, run: &Run) {
    let samples = &run.playback.samples;
    if samples.len() < 2 {
        return;
    }
    let (Some(start), Some(end)) = (run.flood_start_at, run.flood_end_at) else {
        let first = &samples[0];
        let last = &samples[samples.len() - 1];
        let span = last.at.saturating_sub(first.at).max(1);
        eprintln!(
            "{label} whole run: {} frames in {} ms ({:.1} frames/s), dropped {} lost {} freezes {}",
            last.frames_decoded - first.frames_decoded,
            span,
            (last.frames_decoded - first.frames_decoded) as f64 * 1000.0 / span as f64,
            last.frames_dropped - first.frames_dropped,
            last.packets_lost - first.packets_lost,
            run.playback.freezes
        );
        return;
    };
    let during = window_of(samples, start, end);
    eprintln!(
        "{label} during the flood: {:.1} frames/s ({} frames in {} ms), dropped {}, lost {}, frozen {}",
        during.frames_per_second(),
        during.frames_decoded,
        during.span_ms,
        during.frames_dropped,
        during.packets_lost,
        during.frozen
    );
    if end < samples[samples.len() - 1].at {
        let after = window_of(samples, end, samples[samples.len() - 1].at);
        eprintln!(
            "{label} after the flood: {:.1} frames/s ({} frames in {} ms), dropped {}, lost {}, frozen {}",
            after.frames_per_second(),
            after.frames_decoded,
            after.span_ms,
            after.frames_dropped,
            after.packets_lost,
            after.frozen
        );
    }
}

/// The audit's measurement: baseline (no flood) beside a 20 s flood of all kinds.
/// Not run in the suite.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "measurement: 20 s flood beside a baseline"]
async fn measure_browser_under_flood() {
    if !browser_ready() {
        return;
    }
    // A fresh origin per run: a WHIP publisher's session slot is held until its
    // session ends (read idle), so a second publisher on the same route is rejected
    // while the first session is still there.
    let baseline = {
        let (server, whip_addr, whep_addr, _media) = start_origin();
        let run = play(whep_addr, whip_addr, 24_000, 0).await;
        server.abort();
        run
    };
    print_summary("baseline", &baseline);
    let flooded = {
        let (server, whip_addr, whep_addr, _media) = start_origin();
        let run = play(whep_addr, whip_addr, 30_000, 20).await;
        server.abort();
        run
    };
    print_summary("flooded", &flooded);
    assert_flood_inside_samples("flooded", &flooded);
    print_windows("baseline", &baseline);
    print_windows("flooded", &flooded);
    let baseline = &baseline.playback;
    let flooded_playback = &flooded.playback;
    assert!(baseline.ok, "baseline playback: {:?}", baseline.error);
    assert!(
        flooded_playback.ok,
        "flooded playback: {:?}",
        flooded_playback.error
    );
    assert!(
        flooded_playback.packets_lost <= baseline.packets_lost + 5,
        "the page's loss grew under the flood: {} -> {}",
        baseline.packets_lost,
        flooded_playback.packets_lost
    );
}

/// A plain WHIP/WHEP offer for a probe that does not need a real peer: any well-formed offer
/// is answered with a 201 and a media socket, and the probe hangs up at once.
const PROBE_OFFER: &str = "v=0\r\n\
o=- 0 0 IN IP4 127.0.0.1\r\n\
s=-\r\n\
t=0 0\r\n\
m=video 9 UDP/TLS/RTP/SAVPF 96\r\n\
c=IN IP4 0.0.0.0\r\n\
a=ice-ufrag:abcd\r\n\
a=ice-pwd:abcdefghijklmnopqrstuvwx\r\n\
a=fingerprint:sha-256 00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:\
00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff\r\n\
a=setup:actpass\r\n\
a=mid:0\r\n\
a=rtcp-mux\r\n\
a=rtpmap:96 H264/90000\r\n\
a=fmtp:96 packetization-mode=1;profile-level-id=42e01f\r\n";

/// The longest a plain POST may take before the probe calls it unanswered.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// A plain POST from a raw TCP connection (no browser, no `Peer`): the status and how long
/// it took, or `None` when it got no status line within `PROBE_TIMEOUT`. A 201's session is
/// DELETEd again so the slot is freed.
async fn timed_post(addr: SocketAddr, path: &str) -> Option<(u16, Duration)> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let started = Instant::now();
    let attempt = async {
        let mut socket = tokio::net::TcpStream::connect(addr).await.ok()?;
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\
             Content-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{PROBE_OFFER}",
            PROBE_OFFER.len()
        );
        socket.write_all(request.as_bytes()).await.ok()?;
        let mut response = Vec::new();
        socket.read_to_end(&mut response).await.ok()?;
        let text = String::from_utf8_lossy(&response);
        let status = text
            .lines()
            .next()?
            .split_whitespace()
            .nth(1)?
            .parse::<u16>()
            .ok()?;
        let location = text.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("location")
                .then(|| value.trim().to_string())
        });
        if status == 201
            && let Some(location) = location
            && let Ok(mut cleanup) = tokio::net::TcpStream::connect(addr).await
        {
            let delete = format!(
                "DELETE {location} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nIf-Match: *\r\nContent-Length: 0\r\n\r\n"
            );
            let _ = cleanup.write_all(delete.as_bytes()).await;
            let mut ignored = Vec::new();
            let _ = cleanup.read_to_end(&mut ignored).await;
        }
        Some(status)
    };
    let status = tokio::time::timeout(PROBE_TIMEOUT, attempt).await.ok()??;
    Some((status, started.elapsed()))
}

/// A full `Peer::connect` (POST plus the ICE/DTLS handshake) under `PROBE_TIMEOUT`; the peer
/// is closed again so the session slot is freed.
async fn timed_peer(addr: SocketAddr, path: &str) -> Option<Duration> {
    let started = Instant::now();
    match tokio::time::timeout(PROBE_TIMEOUT, Peer::connect(addr, path)).await {
        Ok(mut peer) => {
            peer.close().await;
            Some(started.elapsed())
        }
        Err(_) => None,
    }
}

/// Problem 2 of the second round: while a 20 s flood of all eight kinds runs and for 10 s
/// after it, plain WHIP and WHEP POSTs and full peers (no browser) must still be answered
/// within `PROBE_TIMEOUT`. The WHEP route is a live one (a writer publishes frames into its
/// trunk); the WHIP route is a bare listener. Not run in the suite.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "measurement: 20 s flood beside browser-independent endpoint probes"]
async fn measure_endpoints_during_flood() {
    let rig = crate::seam_tests::webrtc_hostile_peers::WhepRig::new(
        64,
        crate::config::SignallingLimits::for_profile(broadcast_core::Profile::Server),
    )
    .await;
    let (whip_addr, _route, whip_cancel) =
        crate::source::whip::serve_for_test_with_read_load().await;
    let whep_addr = rig.addr;
    let publishing = tokio::spawn(async move {
        loop {
            rig.publish();
            tokio::time::sleep(Duration::from_millis(33)).await;
        }
    });
    let tasks = spawn_flood(whep_addr, whip_addr, 20);
    let started = Instant::now();
    let mut all_ok = true;
    let mut probes = 0usize;
    loop {
        let elapsed = started.elapsed();
        let phase = if elapsed < Duration::from_secs(20) {
            "flood"
        } else {
            "after"
        };
        for (addr, path) in [(whip_addr, "/whip"), (whep_addr, "/whep")] {
            match timed_post(addr, path).await {
                Some((status, took)) => {
                    if status != 201 {
                        all_ok = false;
                    }
                    eprintln!(
                        "probe t={:5}ms {phase:5} POST {path}: {status} in {:.1} ms",
                        elapsed.as_millis(),
                        took.as_secs_f64() * 1000.0
                    );
                }
                None => {
                    all_ok = false;
                    eprintln!(
                        "probe t={:5}ms {phase:5} POST {path}: UNANSWERED after {PROBE_TIMEOUT:?}",
                        elapsed.as_millis()
                    );
                }
            }
            match timed_peer(addr, path).await {
                Some(took) => eprintln!(
                    "probe t={:5}ms {phase:5} Peer::connect {path}: connected in {:.1} ms",
                    elapsed.as_millis(),
                    took.as_secs_f64() * 1000.0
                ),
                None => {
                    all_ok = false;
                    eprintln!(
                        "probe t={:5}ms {phase:5} Peer::connect {path}: UNANSWERED after {PROBE_TIMEOUT:?}",
                        elapsed.as_millis()
                    );
                }
            }
            probes += 2;
        }
        if elapsed > Duration::from_secs(30) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let mut sent = 0u64;
    for task in tasks {
        sent += task.await.unwrap_or(0);
    }
    publishing.abort();
    whip_cancel.cancel();
    eprintln!("flood datagrams sent: {sent}; endpoint probes: {probes}; all ok: {all_ok}");
    assert!(
        all_ok,
        "an endpoint was not answered while the flood ran or after it"
    );
}
