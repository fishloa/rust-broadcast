//! `dash_pull` against real fMP4 and real servers: the static fixtures of
//! `fixtures/dash/`, a simulated live origin that serves them under a dynamic
//! MPD with availability enforced against the true clock, and the drive loop's
//! wire rules (byte ranges, conditional refreshes, credentials).
//!
//! Every pull here runs the production pull (`run_with_clock`, a relay `broadcast_client::Session`
//! through the shared session host) over a real loopback socket; only the clock is injected
//! (`SkewedClock`), and a collector reads the route's `Trunk` the way the segmenter does.

use crate::route::RouteConfig;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, Method, StatusCode as AxumStatus, header};
use axum::response::{IntoResponse, Response as AxumResponse};
use axum::routing::get;
use broadcast_core::ids::TrackId;
use broadcast_core::stage;
use headers::HeaderMapExt;
use media_plane::ingress::HandshakePolicy;
use media_plane::trunk::{SampleCursorItem, TrunkConfig};
use transmux::{CodecConfig, Sample, TrackSpec};

use super::DashPullRoute;
use crate::clock::{HostClock, SystemHostClock};
use crate::error::{MultimuxError, Result};
use crate::source::pull_target::run_segmented;
use tokio_util::sync::CancellationToken;

const CEILING: Duration = Duration::from_secs(120);
/// A static presentation over loopback ends in well under a second; the
/// ceiling only turns a hang into a failure.
const STATIC_CEILING: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(20);

use test_harness::values::nz;
fn trunk_config() -> TrunkConfig {
    crate::source::base_trunk_config()
        .with_timed_capacity(nz(4096))
        .with_sparse_capacity(nz(16))
        .with_segment_capacity(nz(8))
        .with_event_capacity(nz(8))
        .with_part_capacity(nz(8))
}

fn handshake() -> HandshakePolicy {
    HandshakePolicy::establish_by(stage::Instant::from_nanos(u64::MAX))
}

fn fixture(rel: &str) -> PathBuf {
    test_fixtures::path(&format!("dash/{rel}"))
}

fn now_unix_us() -> i64 {
    jiff::Timestamp::now().as_microsecond()
}

fn xs_datetime(unix_us: i64) -> String {
    jiff::Timestamp::from_microsecond(unix_us)
        .expect("in range")
        .to_string()
}

/// The operating system's monotonic clock and a wall clock that is wrong by
/// `skew_us`.
struct SkewedClock {
    inner: SystemHostClock,
    skew_us: i64,
    stalled_us: AtomicU64,
}

impl SkewedClock {
    fn new(skew_us: i64) -> Arc<Self> {
        Arc::new(Self {
            inner: SystemHostClock::new(),
            skew_us,
            stalled_us: AtomicU64::new(0),
        })
    }

    /// Time passes for the pull, instantly and on both of its clocks, as if
    /// the process had been suspended for `us`.
    fn suspend(&self, us: u64) {
        self.stalled_us.fetch_add(us, Ordering::SeqCst);
    }
}

impl HostClock for SkewedClock {
    fn mono_us(&self) -> u64 {
        self.inner.mono_us() + self.stalled_us.load(Ordering::SeqCst)
    }

    fn unix_us(&self) -> u64 {
        u64::try_from(now_unix_us().saturating_add(self.skew_us)).unwrap_or(0)
            + self.stalled_us.load(Ordering::SeqCst)
    }
}

// ---------------------------------------------------------------------------
// What a pull delivered
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Delivered {
    specs: Vec<TrackSpec>,
    samples: Vec<(TrackId, Sample)>,
    lagged: u64,
}

impl Delivered {
    fn of_kind(&self, video: bool) -> Vec<Sample> {
        let ids: Vec<TrackId> = self
            .specs
            .iter()
            .filter(|s| matches!(s.config, CodecConfig::Avc { .. }) == video)
            .map(|s| s.track_id)
            .collect();
        self.samples
            .iter()
            .filter(|(id, _)| ids.contains(id))
            .map(|(_, s)| s.clone())
            .collect()
    }

    fn video(&self) -> Vec<Sample> {
        self.of_kind(true)
    }

    fn audio(&self) -> Vec<Sample> {
        self.of_kind(false)
    }
}

const COLLECT_POLL: Duration = Duration::from_millis(5);
/// How long the collector gets to read what a finished pull published last; a pull that failed
/// before publishing anything leaves it waiting for a `Trunk` that never comes.
const COLLECT_GRACE: Duration = Duration::from_secs(1);

/// Reads the route's `Trunk` the way the segmenter does, into `delivered`, until told to stop (and
/// once more after, so what the pull published last is not missed).
async fn collect(
    route_handle: Arc<crate::route::RouteHandle>,
    delivered: Arc<Mutex<Delivered>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
) {
    let trunk = route_handle.await_first_trunk().await;
    let mut cursor = trunk.subscribe_from_backlog();
    loop {
        let finishing = stop.load(Ordering::SeqCst);
        {
            let mut delivered = delivered.lock().expect("lock");
            delivered.specs = trunk.tracks().to_vec();
            while let Some(item) = cursor.poll() {
                match item {
                    SampleCursorItem::Timed { track_id, sample } => {
                        delivered.samples.push((track_id, sample));
                    }
                    SampleCursorItem::Lagged { skipped } => delivered.lagged += skipped,
                    _ => {}
                }
            }
        }
        if finishing {
            return;
        }
        tokio::time::sleep(COLLECT_POLL).await;
    }
}

struct Pull {
    delivered: Arc<Mutex<Delivered>>,
    task: tokio::task::JoinHandle<Result<()>>,
    collector: tokio::task::JoinHandle<()>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    cancel: CancellationToken,
}

impl Pull {
    fn start(route: DashPullRoute, clock: Arc<dyn HostClock>) -> Self {
        Self::start_on(
            route,
            clock,
            crate::route::RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(std::time::Duration::from_secs(4))
                    .with_part_target(std::time::Duration::from_millis(500))
                    .with_window_segments(4),
            ),
        )
    }

    /// [`Self::start`], on a route the caller names and labels with its input
    /// kind, so a test can find what that input reported in the metrics.
    fn start_named(
        route: DashPullRoute,
        clock: Arc<dyn HostClock>,
        name: &'static str,
        kind: &'static str,
    ) -> Self {
        Self::start_on(
            route,
            clock,
            crate::route::RouteHandle::new(
                RouteConfig::default()
                    .with_target_duration(std::time::Duration::from_secs(4))
                    .with_part_target(std::time::Duration::from_millis(500))
                    .with_window_segments(4),
            )
            .with_name(name)
            .with_input_kind(kind),
        )
    }

    fn start_on(
        route: DashPullRoute,
        clock: Arc<dyn HostClock>,
        route_handle: crate::route::RouteHandle,
    ) -> Self {
        let delivered = Arc::new(Mutex::new(Delivered::default()));
        let route_handle = Arc::new(route_handle);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel = CancellationToken::new();
        let task = tokio::spawn({
            let route_handle = Arc::clone(&route_handle);
            let cancel = cancel.clone();
            async move {
                run_segmented(
                    &route,
                    trunk_config(),
                    handshake(),
                    &route_handle,
                    cancel,
                    clock,
                )
                .await
            }
        });
        let collector = tokio::spawn(collect(
            route_handle,
            Arc::clone(&delivered),
            Arc::clone(&stop),
        ));
        Self {
            delivered,
            task,
            collector,
            stop,
            cancel,
        }
    }

    fn now(&self) -> std::sync::MutexGuard<'_, Delivered> {
        self.delivered.lock().expect("lock")
    }

    /// Wait until `done` holds or the attempt ended; returns the attempt's
    /// result when it ended on its own.
    async fn until(&mut self, done: impl Fn(&Delivered) -> bool) -> Option<Result<()>> {
        let deadline = tokio::time::Instant::now() + CEILING;
        while tokio::time::Instant::now() < deadline {
            if done(&self.now()) {
                return None;
            }
            if self.task.is_finished() {
                return Some((&mut self.task).await.expect("pull task"));
            }
            tokio::time::sleep(POLL).await;
        }
        panic!("the pull neither delivered what the test waits for nor ended within the ceiling");
    }

    /// Run a static presentation to its end.
    async fn finish(mut self) -> (Delivered, Result<()>) {
        let result = tokio::time::timeout(STATIC_CEILING, &mut self.task)
            .await
            .expect("a static presentation must end")
            .expect("pull task");
        self.stop.store(true, Ordering::SeqCst);
        if tokio::time::timeout(COLLECT_GRACE, &mut self.collector)
            .await
            .is_err()
        {
            self.collector.abort();
        }
        let delivered = std::mem::take(&mut *self.now());
        (delivered, result)
    }

    fn stop(self) -> Delivered {
        self.cancel.cancel();
        self.task.abort();
        self.collector.abort();
        let mut guard = self.delivered.lock().expect("lock");
        std::mem::take(&mut *guard)
    }
}

// ---------------------------------------------------------------------------
// Oracles
// ---------------------------------------------------------------------------

/// The samples of `init ++ segment`, demuxed directly: the independent
/// expectation for what a segment must deliver.
fn demux_pair(init: &[u8], segment: &[u8]) -> Vec<Sample> {
    let mut whole = init.to_vec();
    whole.extend_from_slice(segment);
    test_harness::collect::media_from_mp4(
        whole.as_slice(),
        test_harness::collect::CollectMode::Seekable,
    )
    .expect("oracle demux")
    .tracks
    .into_iter()
    .flat_map(|t| t.samples)
    .collect()
}

fn expected(dir: &str, init: &str, segments: &[&str]) -> Vec<Sample> {
    let init = std::fs::read(fixture(&format!("{dir}{init}"))).expect("init fixture");
    segments
        .iter()
        .flat_map(|s| {
            let bytes = std::fs::read(fixture(&format!("{dir}{s}"))).expect("segment fixture");
            demux_pair(&init, &bytes)
        })
        .collect()
}

fn same(a: &Sample, b: &Sample) -> bool {
    a.data == b.data && a.timing == b.timing && a.flags == b.flags
}

fn assert_same(got: &[Sample], want: &[Sample], what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: sample count");
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        assert!(same(g, w), "{what}: sample {i} differs from the oracle");
    }
}

// ---------------------------------------------------------------------------
// Static file origin
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Hit {
    name: String,
    range: Option<String>,
    status: u16,
    at: std::time::Instant,
}

#[derive(Clone)]
struct FileState {
    dir: PathBuf,
    stall: Option<&'static str>,
    honour_range: bool,
    /// Answer a `Range` with a `206` that carries no `Content-Range`: a
    /// malformed answer the fetch must refuse (RFC 9110 §15.3.7).
    omit_content_range: bool,
    throttle_once: Option<&'static str>,
    throttled: Arc<std::sync::atomic::AtomicBool>,
    hits: Arc<Mutex<Vec<Hit>>>,
}

async fn file_handler(
    AxumPath(name): AxumPath<String>,
    State(state): State<FileState>,
    headers: HeaderMap,
) -> AxumResponse {
    if state.stall == Some(name.as_str()) {
        std::future::pending::<()>().await;
        unreachable!("pending future never resolves");
    }
    let range_text = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let respond = |status: AxumStatus, response: AxumResponse| {
        state.hits.lock().expect("lock").push(Hit {
            name: name.clone(),
            range: range_text.clone(),
            status: status.as_u16(),
            at: std::time::Instant::now(),
        });
        response
    };
    if state.throttle_once == Some(name.as_str()) && !state.throttled.swap(true, Ordering::SeqCst) {
        let mut response = AxumStatus::SERVICE_UNAVAILABLE.into_response();
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, header::HeaderValue::from_static("2"));
        return respond(AxumStatus::SERVICE_UNAVAILABLE, response);
    }
    let Ok(bytes) = std::fs::read(state.dir.join(&name)) else {
        return respond(AxumStatus::NOT_FOUND, AxumStatus::NOT_FOUND.into_response());
    };
    if state.honour_range
        && let Some(range) = headers.typed_get::<headers::Range>()
        && let Some((start, end)) = range.satisfiable_ranges(bytes.len() as u64).next()
    {
        let first = match start {
            std::ops::Bound::Included(n) => n,
            std::ops::Bound::Excluded(n) => n + 1,
            std::ops::Bound::Unbounded => 0,
        };
        let last = match end {
            std::ops::Bound::Included(n) => n,
            std::ops::Bound::Excluded(n) => n - 1,
            std::ops::Bound::Unbounded => bytes.len() as u64 - 1,
        };
        let slice = bytes[first as usize..=last as usize].to_vec();
        let mut response = (AxumStatus::PARTIAL_CONTENT, slice).into_response();
        if !state.omit_content_range {
            response.headers_mut().typed_insert(
                headers::ContentRange::bytes(first..=last, bytes.len() as u64)
                    .expect("valid range"),
            );
        }
        return respond(AxumStatus::PARTIAL_CONTENT, response);
    }
    respond(AxumStatus::OK, bytes.into_response())
}

struct FileOrigin {
    base: String,
    hits: Arc<Mutex<Vec<Hit>>>,
    task: tokio::task::JoinHandle<()>,
}

impl FileOrigin {
    fn url(&self, name: &str) -> String {
        format!("{}/{name}", self.base)
    }

    fn hits(&self) -> Vec<Hit> {
        self.hits.lock().expect("lock").clone()
    }
}

impl Drop for FileOrigin {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve_files(
    dir: PathBuf,
    auth: Option<crate::testutil::MockAuthScheme>,
    stall: Option<&'static str>,
    honour_range: bool,
) -> FileOrigin {
    serve_files_throttling(dir, auth, stall, honour_range, None).await
}

async fn serve_files_throttling(
    dir: PathBuf,
    auth: Option<crate::testutil::MockAuthScheme>,
    stall: Option<&'static str>,
    honour_range: bool,
    throttle_once: Option<&'static str>,
) -> FileOrigin {
    let hits = Arc::new(Mutex::new(Vec::new()));
    let mut app = Router::new()
        .route("/{name}", get(file_handler))
        .with_state(FileState {
            dir,
            stall,
            honour_range,
            omit_content_range: false,
            throttle_once,
            throttled: Arc::default(),
            hits: Arc::clone(&hits),
        });
    if let Some(scheme) = auth {
        app = crate::testutil::require_auth(app, scheme);
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral loopback port");
    let addr = listener.local_addr().expect("local addr");
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("axum server");
    });
    FileOrigin {
        base: format!("http://{addr}"),
        hits,
        task,
    }
}

/// The on-demand fixture's origin, honouring `Range` but answering every
/// `206` without a `Content-Range`.
async fn serve_ranged_without_content_range(dir: PathBuf) -> FileOrigin {
    let hits = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/{name}", get(file_handler))
        .with_state(FileState {
            dir,
            stall: None,
            honour_range: true,
            omit_content_range: true,
            throttle_once: None,
            throttled: Arc::default(),
            hits: Arc::clone(&hits),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral loopback port");
    let addr = listener.local_addr().expect("local addr");
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("axum server");
    });
    FileOrigin {
        base: format!("http://{addr}"),
        hits,
        task,
    }
}

fn route(url: String) -> DashPullRoute {
    DashPullRoute::new("dash-test", url)
}

// ---------------------------------------------------------------------------
// Static presentations: every addressing form, byte-exact against the oracle
// ---------------------------------------------------------------------------

const FFMPEG_VIDEO: [&str; 3] = [
    "chunk-stream0-00001.m4s",
    "chunk-stream0-00002.m4s",
    "chunk-stream0-00003.m4s",
];
const FFMPEG_AUDIO: [&str; 4] = [
    "chunk-stream1-00001.m4s",
    "chunk-stream1-00002.m4s",
    "chunk-stream1-00003.m4s",
    "chunk-stream1-00004.m4s",
];

/// The real ffmpeg presentation (SegmentTimeline, one AVC and one AAC
/// Representation): every sample of both tracks reaches the `Trunk` in order
/// and byte for byte, on unique track ids although both inits declare
/// `tkhd@track_ID` 1 (issue #738 gap 2).
#[tokio::test]
async fn a_static_timeline_presentation_reaches_the_trunk_byte_exact() {
    let origin = serve_files(fixture(""), None, None, false).await;
    let (delivered, result) = Pull::start(route(origin.url("manifest.mpd")), SkewedClock::new(0))
        .finish()
        .await;
    result.expect("a static presentation ends cleanly");

    assert_eq!(delivered.specs.len(), 2, "{:?}", delivered.specs);
    let mut ids: Vec<TrackId> = delivered.specs.iter().map(|s| s.track_id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 2, "track ids are unique");
    assert_eq!(delivered.lagged, 0);
    assert_same(
        &delivered.video(),
        &expected("", "init-stream0.m4s", &FFMPEG_VIDEO),
        "video",
    );
    assert_same(
        &delivered.audio(),
        &expected("", "init-stream1.m4s", &FFMPEG_AUDIO),
        "audio",
    );
}

/// A `503` with `Retry-After: 2` on a segment holds its retry back at least
/// that long, past the backoff's first step.
#[tokio::test]
async fn a_segment_retry_waits_out_the_server_retry_after() {
    let throttled = FFMPEG_VIDEO[0];
    let origin = serve_files_throttling(fixture(""), None, None, false, Some(throttled)).await;
    let (_, result) = Pull::start(route(origin.url("manifest.mpd")), SkewedClock::new(0))
        .finish()
        .await;
    result.expect("a static presentation ends cleanly");
    let hits: Vec<Hit> = origin
        .hits()
        .into_iter()
        .filter(|hit| hit.name == throttled)
        .collect();
    assert_eq!(hits.len(), 2, "{hits:?}");
    assert_eq!(hits[0].status, 503);
    assert!(
        hits[1].at.duration_since(hits[0].at) >= Duration::from_secs(2),
        "the retry came {:?} after the 503",
        hits[1].at.duration_since(hits[0].at)
    );
}

/// `SegmentList`, a form the pre-core planner could not address at all.
#[tokio::test]
async fn a_segment_list_presentation_plays_byte_exact() {
    let origin = serve_files(fixture("segmentlist"), None, None, false).await;
    let (delivered, result) = Pull::start(route(origin.url("list.mpd")), SkewedClock::new(0))
        .finish()
        .await;
    result.expect("ends cleanly");
    let video: Vec<String> = (1..=6).map(|n| format!("seg-0-{n:03}.m4s")).collect();
    let audio: Vec<String> = (1..=6).map(|n| format!("seg-1-{n:03}.m4s")).collect();
    let video: Vec<&str> = video.iter().map(String::as_str).collect();
    let audio: Vec<&str> = audio.iter().map(String::as_str).collect();
    assert_same(
        &delivered.video(),
        &expected("segmentlist/", "init-0.m4s", &video),
        "video",
    );
    assert_same(
        &delivered.audio(),
        &expected("segmentlist/", "init-1.m4s", &audio),
        "audio",
    );
}

/// On-demand profile: one file per Representation, `SegmentBase` with a `sidx`,
/// every request a byte range. The delivered samples are those of the whole
/// files demuxed directly.
#[tokio::test]
async fn an_on_demand_sidx_presentation_plays_with_byte_range_requests() {
    let origin = serve_files(fixture("ondemand-sidx"), None, None, true).await;
    let (delivered, result) = Pull::start(route(origin.url("ondemand.mpd")), SkewedClock::new(0))
        .finish()
        .await;
    result.expect("ends cleanly");

    let whole = |name: &str| -> Vec<Sample> {
        let bytes = std::fs::read(fixture(&format!("ondemand-sidx/{name}"))).expect("fixture");
        test_harness::collect::media_from_mp4(
            bytes.as_slice(),
            test_harness::collect::CollectMode::Seekable,
        )
        .expect("oracle demux")
        .tracks
        .into_iter()
        .flat_map(|t| t.samples)
        .collect()
    };
    assert_same(&delivered.video(), &whole("v_dashinit.mp4"), "video");
    assert_same(&delivered.audio(), &whole("a_dashinit.mp4"), "audio");

    let hits = origin.hits();
    let ranged: Vec<&Hit> = hits
        .iter()
        .filter(|h| h.name.ends_with(".mp4") && h.range.is_some())
        .collect();
    assert!(
        ranged.len() >= 6 && ranged.iter().all(|h| h.status == 206),
        "init, sidx and subsegments are all byte-range requests: {hits:?}"
    );
}

/// A server that ignores `Range` and answers `200` with the whole file still
/// plays: the loop slices the part it asked for.
#[tokio::test]
async fn a_server_that_ignores_range_is_sliced_to_the_requested_part() {
    let origin = serve_files(fixture("ondemand-sidx"), None, None, false).await;
    let (delivered, result) = Pull::start(route(origin.url("ondemand.mpd")), SkewedClock::new(0))
        .finish()
        .await;
    result.expect("ends cleanly");
    let bytes = std::fs::read(fixture("ondemand-sidx/v_dashinit.mp4")).expect("fixture");
    let whole: Vec<Sample> = test_harness::collect::media_from_mp4(
        bytes.as_slice(),
        test_harness::collect::CollectMode::Seekable,
    )
    .expect("oracle demux")
    .tracks
    .into_iter()
    .flat_map(|t| t.samples)
    .collect();
    assert_same(&delivered.video(), &whole, "video");
    assert!(origin.hits().iter().all(|h| h.status == 200));
}

/// A `206 Partial Content` whose payload is not named by a `Content-Range` is
/// refused (RFC 9110 §15.3.7), not accepted for happening to be the right
/// length: the presentation cannot play, and the session says so rather than
/// serving bytes it cannot vouch for.
#[tokio::test]
async fn a_206_without_content_range_is_refused_not_judged_by_its_length() {
    let origin = serve_ranged_without_content_range(fixture("ondemand-sidx")).await;
    let (delivered, result) = Pull::start(route(origin.url("ondemand.mpd")), SkewedClock::new(0))
        .finish()
        .await;
    let error = result.expect_err("a 206 without Content-Range cannot be trusted");
    assert!(
        delivered.video().is_empty(),
        "nothing unverified is served: {} samples",
        delivered.video().len()
    );
    assert!(
        origin
            .hits()
            .iter()
            .any(|h| h.status == 206 && h.range.is_some()),
        "the origin did answer 206 to a ranged request: {:?}",
        origin.hits()
    );
    assert!(
        format!("{error}").contains("InitFetchFailed"),
        "the unranged answer fails the initialisation fetch: {error}"
    );
}

/// Two Periods whose media clock restarts at zero (GPAC `multiperiod`): both
/// play, every sample of both Periods arrives byte for byte, and the timeline
/// the `Trunk` carries moves forward across the boundary.
#[tokio::test]
async fn every_period_plays_and_the_timeline_continues_across_the_boundary() {
    let origin = serve_files(fixture("multiperiod-restart"), None, None, false).await;
    let (delivered, result) =
        Pull::start(route(origin.url("multiperiod.mpd")), SkewedClock::new(0))
            .finish()
            .await;
    result.expect("ends cleanly");

    let video = delivered.video();
    let audio = delivered.audio();
    let p1v = expected(
        "multiperiod-restart/",
        "p1_dash_track1_init.mp4",
        &[
            "p1_dash_track1_1.m4s",
            "p1_dash_track1_2.m4s",
            "p1_dash_track1_3.m4s",
        ],
    );
    let p2v = expected(
        "multiperiod-restart/",
        "p2_dash_track1_init.mp4",
        &[
            "p2_dash_track1_1.m4s",
            "p2_dash_track1_2.m4s",
            "p2_dash_track1_3.m4s",
        ],
    );
    let p1a = expected(
        "multiperiod-restart/",
        "p1_dash_track2_init.mp4",
        &[
            "p1_dash_track2_1.m4s",
            "p1_dash_track2_2.m4s",
            "p1_dash_track2_3.m4s",
        ],
    );
    let p2a = expected(
        "multiperiod-restart/",
        "p2_dash_track2_init.mp4",
        &[
            "p2_dash_track2_1.m4s",
            "p2_dash_track2_2.m4s",
            "p2_dash_track2_3.m4s",
        ],
    );
    assert_eq!(video.len(), p1v.len() + p2v.len(), "both Periods' video");
    assert_eq!(audio.len(), p1a.len() + p2a.len(), "both Periods' audio");
    for (got, want) in video.iter().zip(p1v.iter().chain(&p2v)) {
        assert_eq!(got.data, want.data, "video payload order");
    }
    for (got, want) in audio.iter().zip(p1a.iter().chain(&p2a)) {
        assert_eq!(got.data, want.data, "audio payload order");
    }

    for (name, samples, boundary) in [("video", &video, p1v.len()), ("audio", &audio, p1a.len())] {
        let dts: Vec<i64> = samples
            .iter()
            .map(|s| s.timing.and_then(|t| t.dts()).expect("dts"))
            .collect();
        assert!(
            dts.windows(2).all(|w| w[0] < w[1]),
            "{name}: the stitched timeline is strictly increasing"
        );
        let last_of_first = &samples[boundary - 1];
        let end = last_of_first.timing.and_then(|t| t.dts()).unwrap()
            + i64::from(last_of_first.timing.and_then(|t| t.duration()).unwrap());
        let first_of_second = samples[boundary].timing.and_then(|t| t.dts()).unwrap();
        assert!(
            first_of_second >= end,
            "{name}: the second Period starts after the first one ended ({first_of_second} < {end})"
        );
    }
    assert!(
        p2v[0].timing.and_then(|t| t.dts()).unwrap()
            < p1v.last().unwrap().timing.and_then(|t| t.dts()).unwrap(),
        "the source's second Period restarts its clock, so the stitch is what makes it monotonic"
    );
}

/// A video AdaptationSet with a low and a high bandwidth Representation: the
/// pull plays one of them, the highest the policy allows, not the first.
#[tokio::test]
async fn the_highest_bandwidth_representation_plays_not_the_first_listed() {
    let mpd = std::fs::read_to_string(fixture("manifest.mpd")).expect("fixture");
    let video_rep = |id: &str, bandwidth: u32, dir: &str| {
        format!(
            r#"<Representation id="{id}" mimeType="video/mp4" codecs="avc1.4d400d" bandwidth="{bandwidth}" width="320" height="240">
<SegmentTemplate timescale="90000" initialization="{dir}/init-stream0.m4s" media="{dir}/chunk-stream0-$Number%05d$.m4s" startNumber="1"><SegmentTimeline><S t="2070" d="90000" r="2"/></SegmentTimeline></SegmentTemplate>
</Representation>"#
        )
    };
    let start = mpd.find("<Representation id=\"0\"").expect("video rep");
    let end =
        mpd[start..].find("</Representation>").expect("end") + start + "</Representation>".len();
    let ladder = format!(
        "{}{}{}",
        video_rep("low", 50_000, "low"),
        video_rep("high", 900_000, "high"),
        ""
    );
    let mpd = format!("{}{}{}", &mpd[..start], ladder, &mpd[end..]);

    #[derive(Clone)]
    struct Ladder {
        dir: PathBuf,
        mpd: String,
        hits: Arc<Mutex<Vec<String>>>,
    }
    async fn handler(State(s): State<Ladder>, AxumPath(path): AxumPath<String>) -> AxumResponse {
        s.hits.lock().expect("lock").push(path.clone());
        if path == "ladder.mpd" {
            return s.mpd.clone().into_response();
        }
        let file = path.rsplit('/').next().expect("file name").to_owned();
        match std::fs::read(s.dir.join(file)) {
            Ok(b) => b.into_response(),
            Err(_) => AxumStatus::NOT_FOUND.into_response(),
        }
    }
    let hits = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/{*path}", get(handler))
        .with_state(Ladder {
            dir: fixture(""),
            mpd,
            hits: Arc::clone(&hits),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });

    let (delivered, result) = Pull::start(
        route(format!("http://{addr}/ladder.mpd")),
        SkewedClock::new(0),
    )
    .finish()
    .await;
    server.abort();
    result.expect("ends cleanly");
    let hits = hits.lock().expect("lock");
    assert!(hits.iter().any(|p| p.starts_with("high/")), "{hits:?}");
    assert!(
        !hits.iter().any(|p| p.starts_with("low/")),
        "the low Representation is never fetched: {hits:?}"
    );
    assert_same(
        &delivered.video(),
        &expected("", "init-stream0.m4s", &FFMPEG_VIDEO),
        "video",
    );
}

// ---------------------------------------------------------------------------
// The four route-level behaviours the module always had
// ---------------------------------------------------------------------------

/// A missing MPD must fail the run, not hang or silently proceed.
///
/// The attempt's own retry budget is the default `read_idle` (30 s), which this
/// test would otherwise sit through: it bounds that budget as its stalling
/// sibling does, because the property under test is the failure, not the wait.
#[tokio::test]
async fn a_missing_mpd_fails_the_attempt() {
    let origin = serve_files(fixture(""), None, None, false).await;
    let route = route(origin.url("does-not-exist.mpd")).with_timeouts(
        crate::source::default_timeouts()
            .with_connect(Duration::from_secs(5))
            .with_read_idle(Duration::from_millis(150)),
    );
    let (_, result) = Pull::start(route, SkewedClock::new(0)).finish().await;
    assert!(
        matches!(result, Err(crate::error::MultimuxError::Connect { .. })),
        "a 404 MPD must fail the attempt"
    );
}

/// A server that resolves the MPD and the inits but stalls on a segment must
/// fail within the retry budget of `Timeouts::read_idle`, not hang forever.
#[tokio::test]
async fn a_server_that_stalls_on_a_segment_fails_the_attempt() {
    let origin = serve_files(fixture(""), None, Some("chunk-stream0-00001.m4s"), false).await;
    let route = route(origin.url("manifest.mpd")).with_timeouts(
        crate::source::default_timeouts()
            .with_connect(Duration::from_secs(5))
            .with_read_idle(Duration::from_millis(150)),
    );
    let (_, result) = Pull::start(route, SkewedClock::new(0)).finish().await;
    assert!(
        result.is_err(),
        "a stalled segment ends the attempt after its failures, it does not hang"
    );
}

const AUTH_USER: &str = "dash-user";
const AUTH_PASS: &str = "dash-pass";

/// Basic auth from URL userinfo is sent to the origin the MPD came from, for
/// the MPD, the inits and the segments alike.
#[tokio::test]
async fn basic_auth_from_url_userinfo_authenticates_and_pulls_samples() {
    let origin = serve_files(
        fixture(""),
        Some(crate::testutil::MockAuthScheme::Basic {
            username: AUTH_USER.into(),
            password: AUTH_PASS.into(),
        }),
        None,
        false,
    )
    .await;
    let credentialed = origin.url("manifest.mpd").replacen(
        "http://",
        &format!("http://{AUTH_USER}:{AUTH_PASS}@"),
        1,
    );
    let (delivered, result) = Pull::start(route(credentialed), SkewedClock::new(0))
        .finish()
        .await;
    result.expect("Basic auth from URL userinfo must authenticate");
    assert!(!delivered.video().is_empty());
}

/// A refused credential is an authentication error that ends the attempt at
/// once, not a failure retried with backoff.
#[tokio::test]
async fn a_wrong_password_ends_the_attempt_with_an_auth_error() {
    let origin = serve_files(
        fixture(""),
        Some(crate::testutil::MockAuthScheme::Basic {
            username: AUTH_USER.into(),
            password: AUTH_PASS.into(),
        }),
        None,
        false,
    )
    .await;
    let wrong =
        origin
            .url("manifest.mpd")
            .replacen("http://", &format!("http://{AUTH_USER}:nope@"), 1);
    let started = std::time::Instant::now();
    let (_, result) = Pull::start(route(wrong), SkewedClock::new(0))
        .finish()
        .await;
    assert!(matches!(result, Err(MultimuxError::Auth(_))), "{result:?}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "no backoff first: {:?}",
        started.elapsed()
    );
}

// ---------------------------------------------------------------------------
// Cross-origin URLs (design R3)
// ---------------------------------------------------------------------------

fn ffmpeg_mpd_with_base_url(base: &str) -> String {
    std::fs::read_to_string(fixture("manifest.mpd"))
        .expect("fixture")
        .replacen(
            "<Period ",
            &format!(r#"<BaseURL>{base}/</BaseURL><Period "#),
            1,
        )
}

struct TwoOrigins {
    mpd_origin: tokio::task::JoinHandle<()>,
    mpd_url: String,
    media: FileOrigin,
}

impl Drop for TwoOrigins {
    fn drop(&mut self) {
        self.mpd_origin.abort();
    }
}

async fn mpd_here_media_there() -> TwoOrigins {
    let media = serve_files(fixture(""), None, None, false).await;
    let mpd = ffmpeg_mpd_with_base_url(&media.base);
    let app = Router::new().route(
        "/manifest.mpd",
        get(move || {
            let mpd = mpd.clone();
            async move { mpd }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let mpd_origin = tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    TwoOrigins {
        mpd_origin,
        mpd_url: format!("http://{addr}/manifest.mpd"),
        media,
    }
}

/// A server-side pull does not fetch what a remote MPD points at on another
/// origin: nothing is requested from the second origin and the attempt ends.
#[tokio::test]
async fn a_base_url_on_another_origin_is_refused_by_default() {
    let origins = mpd_here_media_there().await;
    let (delivered, result) = Pull::start(route(origins.mpd_url.clone()), SkewedClock::new(0))
        .finish()
        .await;
    assert!(
        matches!(
            result,
            Err(crate::error::MultimuxError::Session {
                kind: broadcast_client::ErrorKind::MpdInvalid { .. },
                ..
            })
        ),
        "no Representation is left to play: {result:?}"
    );
    assert!(delivered.samples.is_empty());
    assert!(
        origins.media.hits().is_empty(),
        "the other origin is never contacted: {:?}",
        origins.media.hits()
    );
}

/// The route's opt-in: the same MPD plays, its media coming from the other
/// origin.
#[tokio::test]
async fn a_base_url_on_another_origin_plays_when_the_route_allows_it() {
    let origins = mpd_here_media_there().await;
    let allowed = route(origins.mpd_url.clone()).with_cross_origin_urls(true);
    let (delivered, result) = Pull::start(allowed, SkewedClock::new(0)).finish().await;
    result.expect("plays");
    assert!(!origins.media.hits().is_empty());
    assert_same(
        &delivered.video(),
        &expected("", "init-stream0.m4s", &FFMPEG_VIDEO),
        "video",
    );
}

/// The same-origin default does not get in the way of a plain pull whose MPD
/// and media share an origin (the whole static suite above runs under it).
#[test]
fn a_route_refuses_cross_origin_urls_until_told_otherwise() {
    let route = DashPullRoute::new("r", "http://example.test/a.mpd");
    assert!(!route.allow_cross_origin());
    assert!(!super::session_config(&route).dash.cross_origin_urls);
    let allowed = route.with_cross_origin_urls(true);
    assert!(allowed.allow_cross_origin());
    assert!(super::session_config(&allowed).dash.cross_origin_urls);
}

// ---------------------------------------------------------------------------
// A live origin that enforces availability against the true clock
// ---------------------------------------------------------------------------

const SEGMENT_US: i64 = 200_000;
const VIDEO_TIMESCALE: i64 = 90_000;
const AUDIO_TIMESCALE: i64 = 44_100;
const HALF: i64 = 2;
const ETAG: &str = "\"live-v1\"";

#[derive(Clone, Copy)]
struct LiveShape {
    tsb_us: i64,
    utc_timing: bool,
    mup_secs: u32,
    etag: bool,
    garbage_mpds: (usize, usize),
    /// The segment this many numbers past the live edge at the first segment
    /// request answers `404` for good.
    missing_ahead: Option<u64>,
    head_utc: bool,
    /// How long the origin sits on a `UTCTiming` request before it reads its clock and
    /// answers.
    time_delay: Duration,
}

impl Default for LiveShape {
    fn default() -> Self {
        Self {
            tsb_us: 4_000_000,
            utc_timing: true,
            mup_secs: 1,
            etag: false,
            garbage_mpds: (usize::MAX, 0),
            missing_ahead: None,
            head_utc: false,
            time_delay: Duration::ZERO,
        }
    }
}

#[derive(Clone, Debug)]
struct LiveHit {
    name: String,
    method: String,
    authorized: bool,
    status: u16,
}

struct LiveOrigin {
    shape: LiveShape,
    base: String,
    ast_us: i64,
    hits: Mutex<Vec<LiveHit>>,
    mpd_gets: AtomicUsize,
    conditional_hits: AtomicUsize,
    early: AtomicUsize,
    /// The largest amount, microseconds, by which a request preceded its
    /// segment's availability.
    max_early_us: std::sync::atomic::AtomicI64,
    missing: std::sync::OnceLock<u64>,
    elapsed_us: std::sync::atomic::AtomicI64,
}

impl LiveOrigin {
    fn now_us(&self) -> i64 {
        now_unix_us() + self.elapsed_us.load(Ordering::SeqCst)
    }

    fn mpd(&self) -> String {
        let utc = if self.shape.utc_timing {
            let scheme = if self.shape.head_utc {
                "http-head"
            } else {
                "http-xsdate"
            };
            format!(
                r#"<UTCTiming schemeIdUri="urn:mpeg:dash:utc:{scheme}:2014" value="{}/time"/>"#,
                self.base
            )
        } else {
            String::new()
        };
        let template = |timescale: i64| {
            format!(
                r#"<SegmentTemplate timescale="{timescale}" duration="{}" initialization="init-stream$RepresentationID$.m4s" media="seg-$RepresentationID$-$Number%05d$.m4s" startNumber="1"/>"#,
                timescale * SEGMENT_US / 1_000_000
            )
        };
        format!(
            r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" profiles="urn:mpeg:dash:profile:isoff-live:2011" type="dynamic" availabilityStartTime="{ast}" publishTime="{ast}" minimumUpdatePeriod="PT{mup}S" suggestedPresentationDelay="PT0.4S" timeShiftBufferDepth="PT{tsb}S" maxSegmentDuration="PT0.2S" minBufferTime="PT0.4S">
{utc}
<Period id="0" start="PT0S">
<AdaptationSet id="0" contentType="video" segmentAlignment="true" startWithSAP="1">
<Representation id="0" mimeType="video/mp4" codecs="avc1.4d400d" bandwidth="58141" width="320" height="240">{video}</Representation>
</AdaptationSet>
<AdaptationSet id="1" contentType="audio" segmentAlignment="true" startWithSAP="1">
<Representation id="1" mimeType="audio/mp4" codecs="mp4a.40.2" bandwidth="96013" audioSamplingRate="44100">{audio}</Representation>
</AdaptationSet>
</Period>
</MPD>
"#,
            ast = xs_datetime(self.ast_us),
            mup = self.shape.mup_secs,
            tsb = self.shape.tsb_us / 1_000_000,
            video = template(VIDEO_TIMESCALE),
            audio = template(AUDIO_TIMESCALE),
        )
    }

    fn log(&self, name: &str, method: &Method, authorized: bool, status: AxumStatus) {
        self.hits.lock().expect("lock").push(LiveHit {
            name: name.to_owned(),
            method: method.to_string(),
            authorized,
            status: status.as_u16(),
        });
    }

    fn served(&self, rep: u32) -> Vec<u64> {
        let prefix = format!("seg-{rep}-");
        let mut numbers: Vec<u64> = self
            .hits
            .lock()
            .expect("lock")
            .iter()
            .filter(|h| h.status == 200 && h.name.starts_with(&prefix))
            .filter_map(|h| {
                h.name
                    .strip_prefix(&prefix)?
                    .strip_suffix(".m4s")?
                    .parse()
                    .ok()
            })
            .collect();
        numbers.sort_unstable();
        numbers.dedup();
        numbers
    }

    /// The longest `UTCTiming` exchange the pull made, microseconds, from the request being
    /// issued to the answer being taken up: the pull's own measure, queueing in the
    /// process included.
    fn longest_time_exchange_us(&self) -> i64 {
        let prefix = format!("{}/time", self.base);
        i64::try_from(crate::source::client_host::exchanges::longest(&prefix)).expect("small")
    }

    /// How early a request may precede its segment's availability when the pull took the
    /// time from a `UTCTiming` answer: the client places the time in the middle of the
    /// exchange, so it can be wrong by half of the longest one, and by the resolution the
    /// answer states it in.
    fn clock_tolerance_us(&self, resolution_us: i64) -> i64 {
        self.longest_time_exchange_us() / HALF + resolution_us
    }

    fn requests_for(&self, rep: u32, number: u64) -> usize {
        let name = format!("seg-{rep}-{number:05}.m4s");
        self.hits
            .lock()
            .expect("lock")
            .iter()
            .filter(|h| h.name == name)
            .count()
    }
}

async fn live_handler(
    AxumPath(name): AxumPath<String>,
    State(origin): State<Arc<LiveOrigin>>,
    method: Method,
    headers: HeaderMap,
) -> AxumResponse {
    let authorized = headers.contains_key(header::AUTHORIZATION);
    let reply = |status: AxumStatus, response: AxumResponse| {
        origin.log(&name, &method, authorized, status);
        response
    };
    if name == "time" {
        tokio::time::sleep(origin.shape.time_delay).await;
        let ms = origin.now_us() / 1_000;
        let text = jiff::Timestamp::from_millisecond(ms)
            .expect("in range")
            .to_string();
        return reply(AxumStatus::OK, text.into_response());
    }
    if name == "live.mpd" {
        let nth = origin.mpd_gets.fetch_add(1, Ordering::SeqCst) + 1;
        let (from, count) = origin.shape.garbage_mpds;
        if nth >= from && nth < from.saturating_add(count) {
            return reply(AxumStatus::OK, "<this is not an mpd".into_response());
        }
        if origin.shape.etag
            && headers
                .get(header::IF_NONE_MATCH)
                .and_then(|v| v.to_str().ok())
                == Some(ETAG)
        {
            origin.conditional_hits.fetch_add(1, Ordering::SeqCst);
            return reply(
                AxumStatus::NOT_MODIFIED,
                AxumStatus::NOT_MODIFIED.into_response(),
            );
        }
        let mut response = origin.mpd().into_response();
        if origin.shape.etag {
            response
                .headers_mut()
                .insert(header::ETAG, ETAG.parse().expect("etag"));
        }
        return reply(AxumStatus::OK, response);
    }
    if let Some(init) = name.strip_prefix("init-stream") {
        return match std::fs::read(fixture(&format!("init-stream{init}"))) {
            Ok(bytes) => reply(AxumStatus::OK, bytes.into_response()),
            Err(_) => reply(AxumStatus::NOT_FOUND, AxumStatus::NOT_FOUND.into_response()),
        };
    }
    let parsed = name
        .strip_prefix("seg-")
        .and_then(|rest| rest.split_once('-'))
        .and_then(|(rep, num)| {
            Some((
                rep.parse::<u32>().ok()?,
                num.strip_suffix(".m4s")?.parse::<u64>().ok()?,
            ))
        });
    let Some((rep, number)) = parsed else {
        return reply(AxumStatus::NOT_FOUND, AxumStatus::NOT_FOUND.into_response());
    };
    let available_from = origin.ast_us + i64::try_from(number).expect("small") * SEGMENT_US;
    let now = origin.now_us();
    if now < available_from {
        origin.early.fetch_add(1, Ordering::SeqCst);
        origin
            .max_early_us
            .fetch_max(available_from - now, Ordering::SeqCst);
        return reply(
            AxumStatus::from_u16(425).expect("425"),
            AxumStatus::from_u16(425).expect("425").into_response(),
        );
    }
    if now > available_from + origin.shape.tsb_us + 2 * SEGMENT_US {
        return reply(AxumStatus::GONE, AxumStatus::GONE.into_response());
    }
    if let Some(ahead) = origin.shape.missing_ahead {
        let edge = u64::try_from((now - origin.ast_us) / SEGMENT_US).unwrap_or(0);
        origin.missing.get_or_init(|| edge + ahead);
    }
    if origin.missing.get() == Some(&number) {
        return reply(AxumStatus::NOT_FOUND, AxumStatus::NOT_FOUND.into_response());
    }
    let (cycle, prefix) = if rep == 0 {
        (3, "chunk-stream0")
    } else {
        (4, "chunk-stream1")
    };
    let file = format!("{prefix}-{:05}.m4s", (number - 1) % cycle + 1);
    match std::fs::read(fixture(&file)) {
        Ok(bytes) => reply(AxumStatus::OK, bytes.into_response()),
        Err(_) => reply(AxumStatus::NOT_FOUND, AxumStatus::NOT_FOUND.into_response()),
    }
}

struct RunningLive {
    origin: Arc<LiveOrigin>,
    task: tokio::task::JoinHandle<()>,
}

impl RunningLive {
    fn url(&self) -> String {
        format!("{}/live.mpd", self.origin.base)
    }
}

impl Drop for RunningLive {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// An origin whose availability start time is 20 s in the past.
async fn serve_live(shape: LiveShape) -> RunningLive {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let origin = Arc::new(LiveOrigin {
        shape,
        base: format!("http://{addr}"),
        ast_us: (now_unix_us() - 20_000_000) / 1_000 * 1_000,
        hits: Mutex::new(Vec::new()),
        mpd_gets: AtomicUsize::new(0),
        conditional_hits: AtomicUsize::new(0),
        early: AtomicUsize::new(0),
        max_early_us: std::sync::atomic::AtomicI64::new(0),
        missing: std::sync::OnceLock::new(),
        elapsed_us: std::sync::atomic::AtomicI64::new(0),
    });
    let app = Router::new()
        .route("/{name}", get(live_handler))
        .with_state(Arc::clone(&origin));
    let task = tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    RunningLive { origin, task }
}

/// The oracle for a live pull: the samples of the segments the origin served,
/// in order, each demuxed directly from the fixture it was cut from.
fn live_expected(rep: u32, numbers: &[u64]) -> Vec<Sample> {
    let (init, prefix, cycle) = if rep == 0 {
        ("init-stream0.m4s", "chunk-stream0", 3)
    } else {
        ("init-stream1.m4s", "chunk-stream1", 4)
    };
    let init = std::fs::read(fixture(init)).expect("init");
    numbers
        .iter()
        .flat_map(|n| {
            let name = format!("{prefix}-{:05}.m4s", (n - 1) % cycle + 1);
            let bytes = std::fs::read(fixture(&name)).expect("segment");
            demux_pair(&init, &bytes)
        })
        .collect()
}

const FEW_SEGMENTS: usize = 8;

/// The `timeShiftBufferDepth` of a live pull whose oracle assumes every segment
/// is requested in order and a missing one is retried before it is given up. A
/// pull that falls further behind the live edge than this jumps forward by
/// design, which those oracles do not model; the value is how long a loaded
/// machine may stall the pull before that happens.
const STALL_TOLERANT_TSB_US: i64 = 120_000_000;

/// A live `$Number$` presentation over a real socket: the pull joins near the
/// live edge, and the samples that reach the `Trunk` are, in order and byte for
/// byte, those of the segments the origin served.
#[tokio::test]
async fn a_live_presentation_delivers_the_served_segments_byte_exact() {
    let live = serve_live(LiveShape {
        tsb_us: STALL_TOLERANT_TSB_US,
        ..LiveShape::default()
    })
    .await;
    let mut pull = Pull::start(route(live.url()), SkewedClock::new(0));
    let ended = pull.until(|d| d.video().len() >= FEW_SEGMENTS * 25).await;
    assert!(ended.is_none(), "a live pull does not end: {ended:?}");
    let delivered = pull.stop();

    let video_numbers = live.origin.served(0);
    let audio_numbers = live.origin.served(1);
    let want_video = live_expected(0, &video_numbers);
    let got_video = delivered.video();
    assert!(got_video.len() >= FEW_SEGMENTS * 25, "{}", got_video.len());
    for (i, (g, w)) in got_video.iter().zip(&want_video).enumerate() {
        assert!(same(g, w), "video sample {i} differs from the oracle");
    }
    let want_audio = live_expected(1, &audio_numbers);
    for (i, (g, w)) in delivered.audio().iter().zip(&want_audio).enumerate() {
        assert!(same(g, w), "audio sample {i} differs from the oracle");
    }
    assert!(!delivered.audio().is_empty());
    assert_eq!(delivered.lagged, 0);
    let first = *video_numbers.first().expect("served");
    assert!(
        first > 80,
        "the pull joined near the live edge (segment {first} of ~100), not at startNumber"
    );
    assert!(
        video_numbers.windows(2).all(|w| w[1] == w[0] + 1),
        "no segment skipped: {video_numbers:?}"
    );
}

const SUSPENDED_US: u64 = 10_000_000;
const MIN_FORWARD_JUMP_SEGMENTS: u64 = 20;

/// A pull whose process is suspended for longer than the DVR window finds the
/// segment it wants gone, skips forward to the window's start and carries on
/// delivering consecutive segments rather than ending or retrying the lost one.
#[tokio::test]
async fn a_live_pull_that_falls_behind_the_dvr_window_jumps_forward_and_keeps_playing() {
    let live = serve_live(LiveShape {
        utc_timing: false,
        ..LiveShape::default()
    })
    .await;
    let clock = SkewedClock::new(0);
    let mut pull = Pull::start(route(live.url()), clock.clone());
    let ended = pull.until(|d| d.video().len() >= 3 * 25).await;
    assert!(ended.is_none(), "{ended:?}");
    let before = live.origin.served(0);
    let last_before = *before.last().expect("served before the stall");

    live.origin.elapsed_us.fetch_add(
        i64::try_from(SUSPENDED_US).expect("small"),
        Ordering::SeqCst,
    );
    clock.suspend(SUSPENDED_US);
    let ended = pull
        .until(|_| {
            live.origin
                .served(0)
                .iter()
                .filter(|n| **n > last_before + MIN_FORWARD_JUMP_SEGMENTS)
                .count()
                >= 6
        })
        .await;
    assert!(
        ended.is_none(),
        "the pull ends instead of jumping: {ended:?}"
    );
    drop(pull.stop());

    let served = live.origin.served(0);
    let jumps: Vec<usize> = (1..served.len())
        .filter(|i| served[*i] > served[i - 1] + MIN_FORWARD_JUMP_SEGMENTS)
        .collect();
    assert!(!jumps.is_empty(), "no jump forward: {served:?}");
    let head = &served[..jumps[0]];
    let tail = &served[*jumps.last().expect("a jump")..];
    assert!(
        head.windows(2).all(|w| w[1] == w[0] + 1),
        "no segment skipped before the first jump: {head:?}"
    );
    assert!(
        tail.len() >= 3 && tail.windows(2).all(|w| w[1] == w[0] + 1),
        "segments after the last jump are consecutive: {tail:?}"
    );
}

/// No segment is requested before the origin says it exists, whatever the host
/// clock says, as long as the MPD announces a `UTCTiming` source: the ladder
/// trusts the packager's clock over the host's.
async fn utc_timing_run(shape: LiveShape, skew_us: i64) -> UtcTimedRun {
    let live = serve_live(shape).await;
    let mut pull = Pull::start(route(live.url()), SkewedClock::new(skew_us));
    let ended = pull.until(|d| d.video().len() >= 60).await;
    assert!(ended.is_none(), "{ended:?}");
    let delivered = pull.stop();
    assert!(!delivered.video().is_empty());
    UtcTimedRun {
        served: live.origin.served(0),
        early_us: live.origin.max_early_us.load(Ordering::SeqCst),
        longest_exchange_us: live.origin.longest_time_exchange_us(),
        tolerance_us: live.origin.clock_tolerance_us(MILLISECOND_RESOLUTION_US),
    }
}

struct UtcTimedRun {
    served: Vec<u64>,
    early_us: i64,
    longest_exchange_us: i64,
    tolerance_us: i64,
}

impl UtcTimedRun {
    fn never_early(&self) -> bool {
        self.early_us < self.tolerance_us
    }
}

/// A `UTCTiming` answer carries milliseconds.
const MILLISECOND_RESOLUTION_US: i64 = 1_000;

/// An answer the origin sat on for this long: the exchange is slow by far more than a
/// loopback socket would make it, and a client that ignored the time in it would be
/// early by a minute.
const SLOW_ANSWER: Duration = Duration::from_millis(600);

#[tokio::test]
async fn a_host_clock_one_minute_fast_never_makes_a_utc_timed_pull_request_early() {
    let run = utc_timing_run(LiveShape::default(), 60_000_000).await;
    assert!(!run.served.is_empty());
    assert!(
        run.never_early(),
        "requests before availability, by at most {} us, in exchanges of up to {} us",
        run.early_us,
        run.longest_exchange_us
    );
}

#[tokio::test]
async fn a_host_clock_one_minute_slow_never_makes_a_utc_timed_pull_request_early() {
    let run = utc_timing_run(LiveShape::default(), -60_000_000).await;
    assert!(!run.served.is_empty());
    assert!(
        run.never_early(),
        "requests before availability, by at most {} us, in exchanges of up to {} us",
        run.early_us,
        run.longest_exchange_us
    );
}

/// The error of a `UTCTiming` time is half of the exchange, so a slow answer is what
/// makes a pull early, and by that much and no more: the tolerance follows it.
#[tokio::test]
async fn a_slow_utc_timing_answer_makes_the_pull_early_by_half_the_exchange_and_no_more() {
    let shape = LiveShape {
        time_delay: SLOW_ANSWER,
        ..LiveShape::default()
    };
    let run = utc_timing_run(shape, 60_000_000).await;
    let delay_us = i64::try_from(SLOW_ANSWER.as_micros()).expect("small");
    assert!(
        run.longest_exchange_us >= delay_us,
        "{} us measured",
        run.longest_exchange_us
    );
    assert!(
        run.early_us > delay_us / HALF / HALF,
        "the answer was slow and the pull was not early: {} us",
        run.early_us
    );
    assert!(
        run.never_early(),
        "{} us early, in exchanges of up to {} us",
        run.early_us,
        run.longest_exchange_us
    );
}

/// Without a `UTCTiming` element the host clock is the best source there is,
/// and a fast one does make the pull ask too soon: the case `UTCTiming` exists
/// for, and the reason the test above bites.
#[tokio::test]
async fn without_utc_timing_a_fast_host_clock_requests_segments_early() {
    let live = serve_live(LiveShape {
        utc_timing: false,
        ..LiveShape::default()
    })
    .await;
    let mut pull = Pull::start(route(live.url()), SkewedClock::new(60_000_000));
    let started = tokio::time::Instant::now();
    while live.origin.early.load(Ordering::SeqCst) == 0
        && started.elapsed() < Duration::from_secs(30)
    {
        tokio::time::sleep(POLL).await;
    }
    let early_us = live.origin.max_early_us.load(Ordering::SeqCst);
    assert!(
        early_us > 5_000_000,
        "the fast host clock must show as requests many seconds early"
    );
    assert!(
        early_us > live.origin.clock_tolerance_us(MILLISECOND_RESOLUTION_US),
        "the tolerance of the `UTCTiming` tests would not hide it"
    );
    assert!(pull.until(|_| true).await.is_none());
    drop(pull.stop());
}

/// The first request after an MPD was fetched is conditional, a `304` is
/// absorbed, and the pull keeps playing through several refreshes.
#[tokio::test]
async fn a_conditional_refresh_is_sent_and_its_304_is_absorbed() {
    let live = serve_live(LiveShape {
        etag: true,
        mup_secs: 1,
        ..LiveShape::default()
    })
    .await;
    let mut pull = Pull::start(route(live.url()), SkewedClock::new(0));
    let ended = pull
        .until(|_| live.origin.conditional_hits.load(Ordering::SeqCst) >= 2)
        .await;
    assert!(ended.is_none(), "{ended:?}");
    let before = pull.now().video().len();
    let ended = pull.until(|d| d.video().len() > before).await;
    drop(pull.stop());
    assert!(ended.is_none(), "still playing after the 304s: {ended:?}");
}

/// A refresh answered with something that is not an MPD does not end a live
/// pull: it is retried, and playback goes on.
#[tokio::test]
async fn a_garbage_mpd_refresh_does_not_end_a_live_pull() {
    let live = serve_live(LiveShape {
        garbage_mpds: (2, 2),
        mup_secs: 1,
        ..LiveShape::default()
    })
    .await;
    let mut pull = Pull::start(route(live.url()), SkewedClock::new(0));
    let ended = pull
        .until(|_| live.origin.mpd_gets.load(Ordering::SeqCst) >= 4)
        .await;
    assert!(ended.is_none(), "the pull survived the bad MPDs: {ended:?}");
    let before = pull.now().video().len();
    let kept_playing = pull.until(|d| d.video().len() > before).await;
    assert!(kept_playing.is_none(), "and kept playing: {kept_playing:?}");
    drop(pull.stop());
}

/// A garbage MPD as the very first answer fails the attempt (the supervisor
/// reconnects); there is nothing to keep playing.
#[tokio::test]
async fn a_garbage_first_mpd_fails_the_attempt() {
    let live = serve_live(LiveShape {
        garbage_mpds: (1, 100),
        ..LiveShape::default()
    })
    .await;
    let mut pull = Pull::start(route(live.url()), SkewedClock::new(0));
    let ended = pull.until(|_| false).await;
    assert!(matches!(ended, Some(Err(_))), "{ended:?}");
    drop(pull.stop());
}

/// A segment inside the window that never appears (`404` for good) is given up
/// after its failures; the segments after it still play.
#[tokio::test]
async fn a_segment_that_never_appears_is_given_up_and_playback_continues() {
    let live = serve_live(LiveShape {
        tsb_us: STALL_TOLERANT_TSB_US,
        missing_ahead: Some(4),
        ..LiveShape::default()
    })
    .await;
    let mut pull = Pull::start(route(live.url()), SkewedClock::new(0));
    let ended = pull
        .until(|_| {
            live.origin
                .missing
                .get()
                .is_some_and(|m| live.origin.served(0).iter().any(|n| *n > m + 3))
        })
        .await;
    assert!(ended.is_none(), "{ended:?}");
    drop(pull.stop());
    let missing = *live
        .origin
        .missing
        .get()
        .expect("a segment was made missing");
    assert!(
        live.origin.requests_for(0, missing) > 1,
        "the missing segment was retried before it was given up"
    );
    assert!(live.origin.served(0).iter().all(|n| *n != missing));
}

/// A `Date` header is whole seconds and the client places the true time in the
/// middle of that second, so a pull timed by it may ask up to this much early, and
/// as much again as half of the exchange.
const HEAD_DATE_RESOLUTION_US: i64 = 1_000_000;

/// `http-head` is answered with `HEAD` requests whose `Date` is the time, and
/// a host clock a minute fast is still not trusted over it.
#[tokio::test]
async fn an_http_head_utc_timing_is_followed_with_head_requests() {
    let live = serve_live(LiveShape {
        head_utc: true,
        ..LiveShape::default()
    })
    .await;
    let mut pull = Pull::start(route(live.url()), SkewedClock::new(60_000_000));
    let ended = pull.until(|d| d.video().len() >= 50).await;
    assert!(ended.is_none(), "{ended:?}");
    drop(pull.stop());
    let hits = live.origin.hits.lock().expect("lock").clone();
    let time: Vec<&LiveHit> = hits.iter().filter(|h| h.name == "time").collect();
    assert!(
        !time.is_empty() && time.iter().all(|h| h.method == "HEAD"),
        "{time:?}"
    );
    let early_us = live.origin.max_early_us.load(Ordering::SeqCst);
    let tolerance_us = live.origin.clock_tolerance_us(HEAD_DATE_RESOLUTION_US);
    assert!(
        early_us < tolerance_us,
        "a `Date` header is whole seconds, so a pull may ask up to a second too soon, \
         never the minute the host clock is off by: {early_us} us, allowed {tolerance_us} us"
    );
}

/// Credentials go to the origin the MPD came from and to nobody else: the
/// `UTCTiming` server is named by the MPD, so a request to it carries none,
/// even when it happens to be on the same origin.
#[tokio::test]
async fn utc_timing_requests_carry_no_credentials_but_every_other_request_does() {
    let live = serve_live(LiveShape::default()).await;
    let route = route(live.url()).with_auth(Some(broadcast_auth::Credentials::Basic {
        username: "user".into(),
        password: "pass".into(),
    }));
    let mut pull = Pull::start(route, SkewedClock::new(0));
    let ended = pull.until(|d| d.video().len() >= 50).await;
    assert!(ended.is_none(), "{ended:?}");
    drop(pull.stop());
    let hits = live.origin.hits.lock().expect("lock").clone();
    let by = |prefix: &str| -> Vec<bool> {
        hits.iter()
            .filter(|h| h.name.starts_with(prefix))
            .map(|h| h.authorized)
            .collect()
    };
    let time = by("time");
    assert!(!time.is_empty() && time.iter().all(|a| !a), "{time:?}");
    for prefix in ["live.mpd", "init-", "seg-"] {
        let seen = by(prefix);
        assert!(
            !seen.is_empty() && seen.iter().all(|a| *a),
            "{prefix}: {seen:?}"
        );
    }
}

/// Cross-Period track ids must not be recycled for a different media kind: a
/// middle Period carrying only audio must not hand the video track's id to its
/// audio track, otherwise the `Trunk`/stitcher merge two different tracks under
/// one id (issue lane/ltrackid).
#[tokio::test]
async fn bltrackid_multi_period_audio_only_middle_keeps_track_ids_stable() {
    let src = test_fixtures::path("dash/multiperiod-restart");
    let dir = test_fixtures::process::scratch_dir("bltrackid-pin");
    for entry in std::fs::read_dir(&src).expect("read src") {
        let entry = entry.expect("entry");
        if entry.file_type().expect("ft").is_file() {
            std::fs::copy(entry.path(), dir.join(entry.file_name())).expect("copy");
        }
    }
    let mpd = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" minBufferTime="PT2.000S" type="static" mediaPresentationDuration="PT0H0M18.000S" maxSegmentDuration="PT0H0M2.021S" profiles="urn:mpeg:dash:profile:full:2011">
 <Period id="1" duration="PT0H0M6.013S">
  <AdaptationSet segmentAlignment="true" maxWidth="320" maxHeight="240" maxFrameRate="25" par="4:3" mimeType="video/mp4" startWithSAP="1">
   <SegmentTemplate media="p1_dash_track1_$Number$.m4s" initialization="p1_dash_track1_init.mp4" timescale="12800" startNumber="1" duration="25600"/>
   <Representation id="1" codecs="avc1.4D400D" width="320" height="240" frameRate="25" sar="1:1" bandwidth="84313"/>
  </AdaptationSet>
  <AdaptationSet segmentAlignment="true" mimeType="audio/mp4" startWithSAP="1">
   <SegmentTemplate media="p1_dash_track2_$Number$.m4s" initialization="p1_dash_track2_init.mp4" timescale="44100" startNumber="1" duration="88200"/>
   <Representation id="2" codecs="mp4a.40.2" audioSamplingRate="44100" bandwidth="48523">
    <AudioChannelConfiguration schemeIdUri="urn:mpeg:dash:23003:3:audio_channel_configuration:2011" value="1"/>
   </Representation>
  </AdaptationSet>
 </Period>
 <Period id="2" start="PT0H0M6.000S" duration="PT0H0M6.000S">
  <AdaptationSet segmentAlignment="true" mimeType="audio/mp4" startWithSAP="1">
   <SegmentTemplate media="p2_dash_track2_$Number$.m4s" initialization="p2_dash_track2_init.mp4" timescale="44100" startNumber="1" duration="88200"/>
   <Representation id="4" codecs="mp4a.40.2" audioSamplingRate="44100" bandwidth="48855">
    <AudioChannelConfiguration schemeIdUri="urn:mpeg:dash:23003:3:audio_channel_configuration:2011" value="1"/>
   </Representation>
  </AdaptationSet>
 </Period>
 <Period id="3" start="PT0H0M12.000S" duration="PT0H0M6.000S">
  <AdaptationSet segmentAlignment="true" maxWidth="320" maxHeight="240" maxFrameRate="25" par="4:3" mimeType="video/mp4" startWithSAP="1">
   <SegmentTemplate media="p2_dash_track1_$Number$.m4s" initialization="p2_dash_track1_init.mp4" timescale="12800" startNumber="1" duration="25600"/>
   <Representation id="3" codecs="avc1.4D400D" width="320" height="240" frameRate="25" sar="1:1" bandwidth="115070"/>
  </AdaptationSet>
  <AdaptationSet segmentAlignment="true" mimeType="audio/mp4" startWithSAP="1">
   <SegmentTemplate media="p2_dash_track2_$Number$.m4s" initialization="p2_dash_track2_init.mp4" timescale="44100" startNumber="1" duration="88200"/>
   <Representation id="4" codecs="mp4a.40.2" audioSamplingRate="44100" bandwidth="48855">
    <AudioChannelConfiguration schemeIdUri="urn:mpeg:dash:23003:3:audio_channel_configuration:2011" value="1"/>
   </Representation>
  </AdaptationSet>
 </Period>
</MPD>
"#;
    std::fs::write(dir.join("bltrackid.mpd"), mpd).expect("write mpd");

    let origin = serve_files(dir.to_path_buf(), None, None, false).await;
    let (delivered, result) = Pull::start(route(origin.url("bltrackid.mpd")), SkewedClock::new(0))
        .finish()
        .await;
    result.expect("ends cleanly");

    // Track ids are stable: video is always 1, audio always 2, even though
    // Period 2 carries audio only.
    let mut ids_seen: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    for (id, _) in &delivered.samples {
        ids_seen.insert(id.value());
    }
    assert_eq!(ids_seen, std::collections::BTreeSet::from([1u32, 2u32]));

    let video = delivered.video();
    let audio = delivered.audio();
    let p1v = expected(
        "multiperiod-restart/",
        "p1_dash_track1_init.mp4",
        &[
            "p1_dash_track1_1.m4s",
            "p1_dash_track1_2.m4s",
            "p1_dash_track1_3.m4s",
        ],
    );
    let p2v = expected(
        "multiperiod-restart/",
        "p2_dash_track1_init.mp4",
        &[
            "p2_dash_track1_1.m4s",
            "p2_dash_track1_2.m4s",
            "p2_dash_track1_3.m4s",
        ],
    );
    let p1a = expected(
        "multiperiod-restart/",
        "p1_dash_track2_init.mp4",
        &[
            "p1_dash_track2_1.m4s",
            "p1_dash_track2_2.m4s",
            "p1_dash_track2_3.m4s",
        ],
    );
    let p2a = expected(
        "multiperiod-restart/",
        "p2_dash_track2_init.mp4",
        &[
            "p2_dash_track2_1.m4s",
            "p2_dash_track2_2.m4s",
            "p2_dash_track2_3.m4s",
        ],
    );
    assert_eq!(video.len(), p1v.len() + p2v.len(), "video sample count");
    assert_eq!(
        audio.len(),
        p1a.len() + p2a.len() + p2a.len(),
        "audio sample count"
    );

    // Strictly increasing per output track.
    for (name, samples) in [("video", &video), ("audio", &audio)] {
        let dts: Vec<i64> = samples
            .iter()
            .map(|s| s.timing.and_then(|t| t.dts()).expect("dts"))
            .collect();
        assert!(
            dts.windows(2).all(|w| w[0] < w[1]),
            "{name}: stitched timeline not strictly increasing"
        );
    }

    // Audio continues across every boundary (it plays in all three Periods).
    let audio_dts: Vec<i64> = audio
        .iter()
        .map(|s| s.timing.and_then(|t| t.dts()).expect("dts"))
        .collect();
    let audio_dur: Vec<i64> = audio
        .iter()
        .map(|s| i64::from(s.timing.and_then(|t| t.duration()).unwrap_or(0)))
        .collect();
    for boundary in [p1a.len(), p1a.len() + p2a.len()] {
        let prev_end = audio_dts[boundary - 1] + audio_dur[boundary - 1];
        let first = audio_dts[boundary];
        assert!(
            first >= prev_end,
            "audio: Period boundary overlap: {first} < {prev_end}"
        );
        // The audio track must be stitched to the end of the preceding
        // Period's content, not to the stale end of the old video track
        // (6 s at 44100 = 264600 ticks). Period 2 ends at ~12 s.
        if boundary == p1a.len() + p2a.len() {
            assert!(
                first >= 12 * 44_100,
                "audio after Period 2 inherited the old video clock: {first} < {}",
                12 * 44_100
            );
        }
    }

    // Video's Period-3 samples must start after Period 2 (which has no video)
    // rather than overlapping Period 1.
    let video_dts: Vec<i64> = video
        .iter()
        .map(|s| s.timing.and_then(|t| t.dts()).expect("dts"))
        .collect();
    let v_boundary = p1v.len();
    assert!(
        video_dts[v_boundary] >= 12 * 12800,
        "video Period 3 overlapped Period 1: {} < {}",
        video_dts[v_boundary],
        12 * 12800
    );
}

/// The route's `PullLimits` are the session's bounds: the queue is twice the
/// body cap, and the segment window is half the in-flight budget (the MPD,
/// inits and UTCTiming requests need the other half).
#[test]
fn the_session_bounds_are_the_routes_pull_limits() {
    let limits = crate::source::PullLimits {
        max_http_body_bytes: 1000,
        max_inflight_fetches: 6,
        live_event_queue_bytes: 77,
    };
    let config = super::session_config(
        &DashPullRoute::new("q", "http://127.0.0.1:1/a.mpd").with_limits(limits),
    );
    assert_eq!(config.max_queued_bytes, 2000);
    assert_eq!(config.max_segment_bytes, 1000);
    assert_eq!(config.max_inflight_segments, 3);
}

/// The `dash_pull` input kind's reader damage reaches the route's damage
/// metric: a segment the origin never serves is given up on and reported as
/// lost media, labelled with the kind an operator configured.
#[tokio::test]
async fn a_dropped_segment_reaches_the_route_damage_metric() {
    const ROUTE: &str = "dash-pull-damage-probe";
    const KIND: &str = "dash_pull";
    const MISSING_AHEAD: u64 = 4;
    const PLAYED_PAST_THE_GAP: u64 = 3;
    crate::prometheus::install();
    let live = serve_live(LiveShape {
        tsb_us: STALL_TOLERANT_TSB_US,
        missing_ahead: Some(MISSING_AHEAD),
        ..LiveShape::default()
    })
    .await;
    let mut pull = Pull::start_named(route(live.url()), SkewedClock::new(0), ROUTE, KIND);
    let ended = pull
        .until(|_| {
            live.origin.missing.get().is_some_and(|m| {
                live.origin
                    .served(0)
                    .iter()
                    .any(|n| *n > m + PLAYED_PAST_THE_GAP)
            })
        })
        .await;
    assert!(ended.is_none(), "{ended:?}");
    drop(pull.stop());
    let line = crate::testutil::rendered_line(
        "multimux_source_damage_total",
        &[("route", ROUTE), ("source", KIND)],
    );
    assert!(
        line.is_some(),
        "a segment the origin never serves is lost media: the reader's report \
         must reach the route's damage metric"
    );
}

/// A DASH server that answers in `gzip` is named in one warning, retried, and the pull plays once
/// it stops (#5228): the MPD, then a segment.
#[tokio::test]
async fn a_dash_server_that_compresses_is_named_retried_and_then_played() {
    for (only, count) in [("manifest.mpd", 2), ("chunk-stream0-00002.m4s", 1)] {
        let origin = serve_files(fixture(""), None, None, false).await;
        let (through, compressed, proxy) =
            crate::testutil::gzip_proxy(&origin.url("manifest.mpd"), only, count).await;
        let (log, _guard) = crate::testutil::LogCapture::install();
        let (delivered, result) = Pull::start(route(through), SkewedClock::new(0))
            .finish()
            .await;
        result.expect("a static presentation ends cleanly");
        assert_eq!(compressed.load(Ordering::SeqCst), count, "{only}");
        assert_same(
            &delivered.video(),
            &expected("", "init-stream0.m4s", &FFMPEG_VIDEO),
            only,
        );
        let text = log.text();
        assert_eq!(
            text.matches("cause=\"content_encoding\"").count(),
            1,
            "{only}: {text}"
        );
        assert!(text.contains("encoding=\"gzip\""), "{text}");
        proxy.abort();
    }
}
