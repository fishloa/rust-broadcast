//! Test-only mock HTTP auth server (issue #663 "Finish client-side
//! multi-scheme auth"; dedup issue #724): an axum middleware layer that
//! gates a router behind Basic (RFC 7617), Digest (RFC 7616), or Bearer (RFC
//! 6750) auth, for `source::ts_http`/`source::hls_pull`'s own loopback tests
//! to drive the *real* `TsHttpRoute`/`HlsPullRoute` (and therefore the real
//! `broadcast_client::Session` challenge-response code) against.
//!
//! A thin wrapper over the real [`broadcast_auth::Verifier`] — the same
//! production challenge/verify code `crate::origin::output_auth_gate` gates
//! every media output route with (see that function). Before issue #724 this
//! module hand-rolled its own independent RFC 7616 §3.4.1 Digest computation
//! (a small, deliberate exception to "no hand-rolled digest in multimux",
//! since `http-auth` — this workspace's Digest client library — has no
//! server-side counterpart); that computation had no request-target check at
//! all (it hashed whatever `uri` the client claimed, unconditionally), so it
//! predated and never exercised `broadcast_auth::Verifier`'s
//! absolute-vs-origin-form `uri`-match fix (issue #724). Wrapping the real
//! `Verifier` here means the mock server now proves the exact same code path
//! multimux's real output-auth middleware runs, including that fix, rather
//! than a second, independently-behaving oracle.

use crate::route::RouteConfig;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use broadcast_auth::{Credentials, Verifier};

/// Which scheme a [`require_auth`]-wrapped router demands, and the
/// credentials it demands them for.
///
/// Digest carries no `nonce` field (unlike the pre-#724 hand-rolled version):
/// [`Verifier`] issues a fresh, time-limited nonce on every challenge (see
/// its "Nonce handling" module doc) rather than one fixed nonce for the
/// verifier's whole lifetime, which is exactly what a real client answering a
/// real challenge needs — the mock server's nonce value itself is never
/// asserted on by any test.
pub(crate) enum MockAuthScheme {
    /// HTTP Basic (RFC 7617).
    Basic { username: String, password: String },
    /// HTTP Digest (RFC 7616), `qop=auth`/`algorithm=MD5` — the shape
    /// the session's client answers.
    Digest {
        username: String,
        password: String,
        realm: String,
    },
    /// Bearer (RFC 6750) — config-supplied only, never from URL userinfo.
    Bearer { token: String },
}

use broadcast_core::ParseWith;
use test_harness::values::timescale;
impl MockAuthScheme {
    /// Builds the one [`Verifier`] this scheme's requests are gated by (see
    /// [`require_auth`] for why this is built once, not per-request).
    fn into_verifier(self) -> Verifier {
        match self {
            MockAuthScheme::Basic { username, password } => {
                Verifier::new(Credentials::Basic { username, password }, "mock")
                    .expect("OS random source")
            }
            MockAuthScheme::Digest {
                username,
                password,
                realm,
            } => Verifier::digest(
                username,
                password,
                realm,
                crate::config::DEFAULT_DIGEST_LIMITS,
                jiff::Timestamp::now,
            )
            .expect("OS random source"),
            MockAuthScheme::Bearer { token } => {
                Verifier::new(Credentials::bearer(token), "mock").expect("OS random source")
            }
        }
    }
}

/// Wraps `router` behind `scheme`: every request needs a valid
/// `Authorization` matching `scheme`'s credentials, or gets a `401` +
/// `WWW-Authenticate` challenge naming it.
///
/// Builds `scheme`'s [`Verifier`] exactly once (wrapped in an `Arc` so axum's
/// `State` extractor can cheaply clone the handle per request) — a Digest
/// verifier's nonce secret is generated at construction and must stay stable
/// across every challenge and the client's follow-up retry, so this must not
/// rebuild a fresh `Verifier` (and therefore a fresh secret) on every
/// request.
pub(crate) fn require_auth(router: Router, scheme: MockAuthScheme) -> Router {
    let verifier = Arc::new(scheme.into_verifier());
    router.layer(middleware::from_fn_with_state(verifier, auth_gate))
}

async fn auth_gate(State(verifier): State<Arc<Verifier>>, req: Request, next: Next) -> Response {
    match crate::origin::verify_request(&verifier, &req) {
        None => next.run(req).await,
        Some(refusal) => refusal,
    }
}

pub(crate) async fn body_string(resp: Response) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// Counts the timed samples currently readable from `cursor`.
pub(crate) fn drain(cursor: &mut media_plane::trunk::SampleCursor) -> usize {
    let mut n = 0;
    while let Some(item) = cursor.poll() {
        if matches!(item, media_plane::trunk::SampleCursorItem::Timed { .. }) {
            n += 1;
        }
    }
    n
}

pub(crate) fn video_spec(track_id: broadcast_core::ids::TrackId) -> transmux::pipeline::TrackSpec {
    transmux::pipeline::TrackSpec::new(
        track_id,
        timescale(90_000),
        transmux::pipeline::CodecConfig::Vp8 {
            config: transmux::matroska_demux::webm_vpcc(),
            width: 1280,
            height: 720,
        },
    )
}

/// Frames per closed segment of [`ingest_run`]'s stream: a sync sample every
/// 30 frames at 30 fps, one second per segment.
pub(crate) const INGEST_GOP_FRAMES: u32 = 30;

/// Pump one source run through the real driver and segmenter into `route`:
/// `segments` GOPs of video, of which the last stays open, as when a live
/// source drops. Returns the driver so the caller can release it.
pub(crate) async fn ingest_run(
    route: &crate::route::RouteHandle,
    segments: u32,
) -> media_plane::ingress::IngestDriver<media_plane::ts_session::TsIngestSession> {
    use media_plane::ingress::{HandshakePolicy, IngestDriver};
    use media_plane::ts_session::TsIngestSession;

    let mut driver = IngestDriver::new(
        TsIngestSession::new(media_plane::ts_session::test_support::session_limits(
            test_harness::collect::ts_limits(),
        )),
        crate::source::base_ingest_config(HandshakePolicy::establish_by(
            broadcast_core::stage::Instant::from_nanos(u64::MAX),
        ))
        .with_trunk(crate::source::pull_trunk_config(8)),
    );
    driver.feed(
        &media_plane::ts_session::test_support::build_ts_bytes_with_gop(
            broadcast_core::ids::TrackId::new(1),
            0xAB,
            segments * INGEST_GOP_FRAMES,
            INGEST_GOP_FRAMES,
        ),
        broadcast_core::stage::Instant::ZERO,
    );
    let mut progress = crate::source::DriverProgress::new();
    crate::source::advance_route(&mut driver, route, &mut progress).await;
    driver
}

pub(crate) fn app_with(
    route: &std::sync::Arc<crate::route::RouteHandle>,
    output: std::sync::Arc<dyn crate::output::Output>,
) -> axum::Router {
    let mut streams = std::collections::HashMap::new();
    streams.insert("cam".to_string(), (route.clone(), vec![output]));
    crate::origin::router(std::sync::Arc::new(crate::origin::AppState::new(streams)))
}

pub(crate) async fn get_bytes(app: &axum::Router, path: &str) -> (axum::http::StatusCode, Vec<u8>) {
    use tower::ServiceExt;
    let resp = app
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .uri(path)
                .body(axum::body::Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("body")
        .to_vec();
    (status, bytes)
}

/// The decode time of the first sample of the served segment `seq`: its
/// `tfdt`, read by demuxing the init and the segment together.
pub(crate) async fn served_first_dts(app: &axum::Router, seq: u64) -> i64 {
    let (status, init) = get_bytes(app, "/cam/init-1.mp4").await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let (status, segment) = get_bytes(app, &format!("/cam/seg-1-{seq}.m4s")).await;
    assert_eq!(status, axum::http::StatusCode::OK, "segment {seq}");
    let media = test_harness::collect::media_from_mp4(
        &[init, segment].concat(),
        test_harness::collect::CollectMode::Seekable,
    )
    .expect("demux");
    media.tracks[0].samples[0]
        .timing
        .and_then(|t| t.dts())
        .expect("dts")
}

/// A media segment of track 1 (90 kHz) holding one sample that starts at
/// `start` and lasts `duration`: what the MPD's timeline reads back.
pub(crate) fn video_segment(
    seq: u32,
    start: std::time::Duration,
    duration: std::time::Duration,
) -> Vec<u8> {
    segment_of_track(broadcast_core::ids::TrackId::new(1), seq, start, duration)
}

/// How long the segment [`first_segment`] is.
const FIRST_SEGMENT_DURATION: std::time::Duration = std::time::Duration::from_secs(4);

/// The bytes of the first segment of a route: one video fragment from zero.
pub(crate) fn first_segment_bytes() -> Vec<u8> {
    video_segment(1, std::time::Duration::ZERO, FIRST_SEGMENT_DURATION)
}

/// The first segment of a route, cut in `parts` parts.
pub(crate) fn first_segment(parts: u32) -> transmux::ll_hls::SegmentInfo {
    transmux::ll_hls::SegmentInfo::new(first_segment_bytes(), FIRST_SEGMENT_DURATION, 1)
        .with_part_count(parts)
}

/// [`video_segment`] of the track `track`.
pub(crate) fn segment_of_track(
    track: broadcast_core::ids::TrackId,
    seq: u32,
    start: std::time::Duration,
    duration: std::time::Duration,
) -> Vec<u8> {
    const TICKS_PER_SEC: u128 = 90_000;
    let ticks = |time: std::time::Duration| {
        i64::try_from(
            time.as_nanos() * TICKS_PER_SEC / u128::from(broadcast_core::units::NANOS_PER_SEC),
        )
        .expect("fits")
    };
    let sample = transmux::pipeline::Sample::new(
        vec![seq as u8; 8],
        Some(ticks(start)),
        Some(ticks(start)),
        Some(u32::try_from(ticks(duration)).expect("fits")),
        true,
    )
    .expect("sample");
    transmux::pipeline::build_media_segment(
        seq,
        &[transmux::pipeline::FragmentTrackData::new(
            track,
            u64::try_from(ticks(start)).expect("fits"),
            std::slice::from_ref(&sample),
        )],
    )
    .expect("segment")
}

pub(crate) fn mpd_attribute(xml: &str, key: &str) -> String {
    let at = xml.find(key).unwrap_or_else(|| panic!("{key} in {xml}")) + key.len();
    xml[at..].split('"').next().expect("quote").to_string()
}

/// A source reconnect on a route serving `output` at `manifest_path`: the
/// numbers keep counting, `availabilityStartTime` and the Period's identity are
/// unchanged, every advertised segment is served and the `S@t` stated for its
/// number is its `tfdt` (the lost open segment's slot stays empty).
/// That slot is advertised by no Period (issue #2625): the first Period is early
/// terminated before it and the new run continues in a period-connected Period
/// starting at the next number.
pub(crate) async fn assert_dash_continues_across_a_reconnect(
    output: std::sync::Arc<dyn crate::output::Output>,
    manifest_path: &str,
    lists_segment_under_way: bool,
) {
    use axum::http::StatusCode;
    const SEGMENT_TICKS: i64 = 90_000;
    let route = std::sync::Arc::new(crate::route::RouteHandle::new(
        RouteConfig::default()
            .with_target_duration(std::time::Duration::from_secs(1))
            .with_part_target(std::time::Duration::from_millis(500))
            .with_window_segments(8),
    ));
    let app = app_with(&route, output);

    let first = ingest_run(&route, 8).await;
    let (status, before) = get_bytes(&app, manifest_path).await;
    assert_eq!(status, StatusCode::OK);
    let before = String::from_utf8(before).expect("utf8");
    let t0 = served_first_dts(&app, 1).await;
    let old_end = served_first_dts(&app, 7).await + SEGMENT_TICKS;

    crate::source::release_route(&first, &route);
    let _second = ingest_run(&route, 8).await;
    let (status, after) = get_bytes(&app, manifest_path).await;
    assert_eq!(status, StatusCode::OK);
    let after = String::from_utf8(after).expect("utf8");

    let key = "availabilityStartTime=\"";
    assert_eq!(mpd_attribute(&before, key), mpd_attribute(&after, key));
    let period = |xml: &str| {
        let at = xml.find("<Period").expect("Period");
        xml[at..].split('>').next().expect("tag").to_string()
    };
    assert_eq!(period(&before), "<Period id=\"0\" start=\"PT0S\"");
    let parsed = broadcast_dash::Mpd::parse_with(after.as_bytes(), &test_harness::limits::dash())
        .expect("MPD parses");
    assert_eq!(parsed.periods.len(), 2, "{after}");
    let (replaced, continued) = (&parsed.periods[0], &parsed.periods[1]);
    assert_eq!(replaced.id.as_deref(), Some("0"), "{after}");
    assert_eq!(replaced.start, Some(std::time::Duration::ZERO), "{after}");
    assert_eq!(
        replaced.duration,
        Some(std::time::Duration::from_secs(7)),
        "the first Period ends before the lost open segment 8: {after}"
    );
    assert_eq!(
        continued.start,
        Some(std::time::Duration::from_secs(8)),
        "{after}"
    );
    let set = &continued.adaptation_sets[0];
    assert_eq!(
        set.representations[0]
            .segment
            .template
            .as_ref()
            .and_then(|t| t.multi.start_number),
        Some(9),
        "{after}"
    );
    assert_eq!(set.supplemental_properties.len(), 1, "{after}");
    assert_eq!(
        set.supplemental_properties[0].scheme_id_uri,
        broadcast_dash::descriptors::SCHEME_PERIOD_CONNECTIVITY
    );
    assert_eq!(
        set.supplemental_properties[0].value.as_deref(),
        Some("0"),
        "{after}"
    );

    let mut listed: Vec<test_harness::dash::timeline::ListedSegment> = parsed
        .periods
        .iter()
        .flat_map(|period| {
            test_harness::dash::timeline::listed_segments(
                test_harness::dash::timeline::template_of(period),
            )
        })
        .collect();
    if lists_segment_under_way {
        listed.pop().expect("the segment under way");
    }
    assert!(old_end <= t0 + 8 * SEGMENT_TICKS);
    for segment in &listed {
        let dts = served_first_dts(&app, segment.number).await;
        assert_eq!(
            i64::try_from(segment.t).expect("fits"),
            dts,
            "segment {}: S@t is not the tfdt it is served with",
            segment.number
        );
    }
    let newest = listed.last().expect("segments").number;
    assert!(
        (14..=15).contains(&newest),
        "the MPD advertises the new run's last segment, not {newest}"
    );
}

/// Held for writing by a test that spawns processes in a loop and for reading by
/// every helper that creates a recorder on a directory a previous recorder has
/// just released. A spawn copies the descriptor table before closing the
/// close-on-exec descriptors, so it can hold that released lock file for a
/// moment and refuse the next recorder with `Locked` (#4516).
/// How long a helper waits for a directory lock a process spawn on another
/// thread still holds for a moment, and how often it asks again.
const RECORDER_LOCK_PATIENCE: std::time::Duration = std::time::Duration::from_secs(5);
const RECORDER_LOCK_RETRY: std::time::Duration = std::time::Duration::from_millis(5);

pub(crate) static PROCESS_SPAWN_FENCE: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// Record `segments` (Trunk sequence number, fill byte) as one run of the
/// archive `name` under `root`, numbered `offset` above the Trunk, the way a
/// route's recorder would; an fMP4 archive gets the init `INIT` first.
pub(crate) fn record_archive_run(
    root: &std::path::Path,
    name: &str,
    container: transmux::Container,
    offset: u64,
    segments: &[(u32, u8)],
) {
    record_archive_run_with(
        root,
        name,
        container,
        offset,
        segments,
        bytes::Bytes::from_static(b"INIT"),
        |byte| vec![byte; 24],
    );
}

/// [`record_archive_run`] with the run's `init` and the bytes of each segment
/// built from its fill byte by `payload`.
pub(crate) fn record_archive_run_with(
    root: &std::path::Path,
    name: &str,
    container: transmux::Container,
    offset: u64,
    segments: &[(u32, u8)],
    init: bytes::Bytes,
    payload: impl Fn(u8) -> Vec<u8>,
) {
    use media_plane::ids::SegmentSeq;
    use media_plane::trunk::{SegmentEntry, Trunk};

    let _no_spawn = PROCESS_SPAWN_FENCE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let config = crate::dvr::DvrConfig::default()
        .with_enabled(true)
        .with_archive_root(root.to_string_lossy().into_owned())
        .with_retention_periods(16)
        .to_archive_config(container, std::time::Duration::from_secs(3), offset)
        .expect("archive config");
    let trunk = Arc::new(Trunk::new(crate::source::base_trunk_config()));
    let writer = trunk.segment_writer().expect("segment writer");
    let deadline = std::time::Instant::now() + RECORDER_LOCK_PATIENCE;
    let mut recorder = loop {
        match dvr_runtime::fs::FsRecorder::new(
            root,
            crate::dvr::archive_name(name).expect("archive name"),
            config.clone(),
            &trunk,
        ) {
            Ok(recorder) => break recorder,
            Err(dvr_runtime::fs::FsError::Locked { .. })
                if std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(RECORDER_LOCK_RETRY);
            }
            Err(other) => panic!("recorder: {other}"),
        }
    };
    for &(seq, byte) in segments {
        writer
            .publish_segment(SegmentEntry::new(
                bytes::Bytes::from(payload(byte)),
                SegmentSeq::new(seq),
                std::time::Duration::from_secs(3),
                broadcast_core::stage::Instant::from_nanos(u64::from(seq) * 3_000_000_000),
                false,
            ))
            .expect("publish");
    }
    recorder.feed().on_init(SegmentSeq::new(0), init);
    recorder
        .poll(broadcast_core::stage::Instant::ZERO, None)
        .expect("persist");
}

/// Every readable segment of the archive `name` under `root`.
pub(crate) fn scan_archive(
    root: &std::path::Path,
    name: &str,
    container: transmux::Container,
) -> dvr_runtime::read::ArchiveScan {
    dvr_runtime::fs::FsArchive::open(
        root,
        &crate::dvr::archive_name(name).expect("archive name"),
        crate::dvr::archive_container(container),
        crate::dvr::DvrConfig::default().cache_limits(),
    )
    .scan()
    .expect("scan")
}

/// The rendered sample line for `metric` carrying every `(label, value)`
/// pair, so a test can assert one label without depending on the others'
/// order. `None` when no such line has been recorded.
pub(crate) fn rendered_line(metric: &str, labels: &[(&str, &str)]) -> Option<String> {
    crate::prometheus::install()
        .render()
        .lines()
        .find_map(|line| {
            if !line.starts_with(metric) {
                return None;
            }
            let all = labels
                .iter()
                .all(|(name, value)| line.contains(&format!("{name}=\"{value}\"")));
            all.then(|| line.to_string())
        })
}

/// The rendered total of `metric` for `route_label`, if any line carries it.
pub(crate) fn rendered_total(metric: &str, route_label: &str) -> Option<f64> {
    crate::prometheus::install()
        .render()
        .lines()
        .find(|l| l.starts_with(metric) && l.contains(route_label))
        .and_then(|l| l.rsplit(' ').next())
        .and_then(|v| v.parse::<f64>().ok())
}

#[derive(Clone, Default)]
pub(crate) struct LogCapture(Arc<std::sync::Mutex<String>>);

struct LogFields<'a>(&'a mut String);

impl tracing::field::Visit for LogFields<'_> {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        use std::fmt::Write as _;
        let _ = write!(self.0, "{}={value:?} ", field.name());
    }
}

impl tracing::Subscriber for LogCapture {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut lines = self.0.lock().expect("capture");
        event.record(&mut LogFields(&mut lines));
        lines.push('\n');
    }
}

impl LogCapture {
    /// Captures every event of this thread until the guard drops: the whole test on a
    /// current-thread runtime.
    pub(crate) fn install() -> (Self, tracing::subscriber::DefaultGuard) {
        let capture = Self::default();
        let guard = tracing::subscriber::set_default(capture.clone());
        (capture, guard)
    }

    pub(crate) fn text(&self) -> String {
        self.0.lock().expect("capture").clone()
    }
}

/// Every event `f` emits on this thread, one line each of `name=value` pairs.
pub(crate) fn logged(f: impl FnOnce()) -> String {
    let (capture, guard) = LogCapture::install();
    f();
    drop(guard);
    capture.text()
}

/// A loopback HTTP origin in front of `target` that answers the first `compress` requests whose
/// path contains `only` (every path when empty) with the real upstream body in `gzip`, and every
/// other request as the upstream does. Returns the URL of `target` through the proxy and the count
/// of requests it compressed.
pub(crate) async fn gzip_proxy(
    target: &str,
    only: &'static str,
    compress: usize,
) -> (
    String,
    Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone)]
    struct Proxy {
        upstream: String,
        only: &'static str,
        left: Arc<AtomicUsize>,
        compressed: Arc<AtomicUsize>,
        client: reqwest::Client,
    }

    async fn forward(State(proxy): State<Proxy>, request: Request) -> Response {
        let uri = request.uri().clone();
        let path = uri.path_and_query().map_or("/", |p| p.as_str());
        let mut upstream = proxy.client.get(format!("{}{path}", proxy.upstream));
        if let Some(range) = request.headers().get(header::RANGE) {
            upstream = upstream.header(header::RANGE, range);
        }
        let Ok(answer) = upstream.send().await else {
            return StatusCode::BAD_GATEWAY.into_response();
        };
        let status = answer.status();
        let content_type = answer.headers().get(header::CONTENT_TYPE).cloned();
        let content_range = answer.headers().get(header::CONTENT_RANGE).cloned();
        let Ok(body) = answer.bytes().await else {
            return StatusCode::BAD_GATEWAY.into_response();
        };
        let take = uri.path().contains(proxy.only)
            && proxy
                .left
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok();
        let mut response = Response::builder().status(status);
        if let Some(value) = content_type {
            response = response.header(header::CONTENT_TYPE, value);
        }
        if let Some(value) = content_range {
            response = response.header(header::CONTENT_RANGE, value);
        }
        let body = if take {
            proxy.compressed.fetch_add(1, Ordering::SeqCst);
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(&body).expect("gzip");
            response = response.header(header::CONTENT_ENCODING, "gzip");
            encoder.finish().expect("gzip")
        } else {
            body.to_vec()
        };
        response.body(Body::from(body)).expect("response")
    }

    let target = url::Url::parse(target).expect("target url");
    let upstream = format!("{}://{}", target.scheme(), target.authority());
    let compressed = Arc::new(AtomicUsize::new(0));
    let proxy = Proxy {
        upstream,
        only,
        left: Arc::new(AtomicUsize::new(compress)),
        compressed: Arc::clone(&compressed),
        client: crate::source::client_host::http_client().expect("client"),
    };
    let app = Router::new().fallback(forward).with_state(proxy);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral loopback port");
    let addr = listener.local_addr().expect("local addr");
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("axum server");
    });
    let through = format!(
        "http://{addr}{}",
        target.path().to_owned() + &target.query().map(|q| format!("?{q}")).unwrap_or_default()
    );
    (through, compressed, server)
}

/// Fails when `text` holds the user information, the stream key or the query
/// token the push redaction tests put in their destinations.
pub(crate) fn assert_no_push_secret(text: &str) {
    for secret in ["admin", "hunter2", "STREAMKEY123", "token=abc"] {
        assert!(!text.contains(secret), "{secret} leaked into: {text}");
    }
}
