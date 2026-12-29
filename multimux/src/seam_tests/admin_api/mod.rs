//! Admin API seam tests, grouped by endpoint.

mod auth;
mod confinement;
mod reload;
mod routes;
mod secrets;

use crate::config::{
    AdminSpec, Config, DEFAULT_HEALTHY_CONNECTION, InputSpec, OutputAuthSpec, Route,
};
use crate::dvr::DvrConfig;
use crate::output::OutputKind;
use crate::registry::{InputCtx, InputFactory};
use crate::route::RouteHandle;
use crate::seam_tests::support::{track_spec as instant_track_spec, wait_until_live};
use crate::source::{DriverProgress, advance_route};
use crate::support::listener;
use crate::support::shared_it::nz;
use crate::{Backoff, SchemeRegistry};
use broadcast_core::ParseWith;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{self, Demand, Stage};
use listener::bind_tcp;
use media_plane::ingress::{
    Dialer, HandshakePolicy, IngestDriver, IngestSession, ProgramId, SessionEvent,
};
use media_plane::trunk::RetentionClass;
use std::collections::VecDeque;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use test_fixtures::process::wait_for_port;
use transmux::pipeline::{CodecConfig, Sample, TrackSpec};
const ADMIN_TOKEN: &str = "admin-test-token";

// --- The "instant" synthetic Custom input scheme ---
const SPROP: &str = "Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==";
const VIDEO_TIMESCALE: broadcast_core::timescale::Timescale = broadcast_core::timescale!(90_000);
const FRAME_DUR: u32 = VIDEO_TIMESCALE.get() / 30;
/// ~0.8 s @ 30 fps — comfortably enough for several `target_duration_secs =
/// 0.2` closed segments once fed through the real segmenter.
const FRAME_COUNT: u32 = 24;
const SYNC_INTERVAL_FRAMES: u32 = 8;
/// The init segment a ticker source publishes: [`instant_track_spec`] for `variant == 0`, and for
/// any other variant the same track at another `level_idc` (in the SPS and the `avcC` record
/// alike), so both the RFC 6381 codec string and the fMP4 init bytes differ (issue #2611's "the
/// codec changed").
const TAG_TICKER: &str = "ticker";
const TAG_TICKER_HI: &str = "ticker-hi";
const SPS_LEVEL_IDC: usize = 3;
const VARIANT_LEVEL_IDC: u8 = 0x1F;
fn ticker_track_spec(variant: u8) -> TrackSpec {
    if variant == 0 {
        return instant_track_spec();
    }
    let mut config = transmux::avc_config_from_sprop(SPROP).expect("valid sprop");
    if let Some(sps) = config.config.sps.first_mut() {
        let mut bytes = sps.get().to_vec();
        if let Some(level) = bytes.get_mut(SPS_LEVEL_IDC) {
            *level = VARIANT_LEVEL_IDC;
            *sps = isobmff::AvcSps::new(bytes);
        }
    }
    config.config.level_indication = VARIANT_LEVEL_IDC;
    TrackSpec::new(
        TrackId::new(1),
        VIDEO_TIMESCALE,
        CodecConfig::Avc {
            config,
            width: 64,
            height: 64,
        },
    )
}
/// Mirrors `examples/custom_scheme.rs`'s `DemoSession`: announces one
/// program and queues every synthetic sample in its first `feed` call.
struct InstantSession {
    pending: VecDeque<SessionEvent>,
    sent: bool,
}
impl InstantSession {
    fn new() -> Self {
        let mut pending = VecDeque::new();
        pending.push_back(SessionEvent::Established);
        InstantSession {
            pending,
            sent: false,
        }
    }
}
impl Stage for InstantSession {
    type In<'a> = &'a [u8];
    type Out = SessionEvent;
    type Error = Infallible;

    fn demand(&self) -> Demand {
        Demand::Next { hint: 1 }
    }

    fn feed(&mut self, _input: &[u8], _now: stage::Instant) -> Result<(), Infallible> {
        if !self.sent {
            self.sent = true;
            self.pending.push_back(SessionEvent::NewProgram {
                program: ProgramId::new(0),
                tracks: vec![instant_track_spec()],
            });
            for i in 0..FRAME_COUNT {
                let is_sync = i % SYNC_INTERVAL_FRAMES == 0;
                let data = vec![0xAAu8.wrapping_add((i % 251) as u8); 32];
                let sample = Sample::new(
                    data,
                    Some(i64::from(i) * i64::from(FRAME_DUR)),
                    Some(i64::from(i) * i64::from(FRAME_DUR)),
                    Some(FRAME_DUR),
                    is_sync,
                )
                .expect("valid timing");
                self.pending.push_back(SessionEvent::Sample {
                    program: ProgramId::new(0),
                    track_id: TrackId::new(1),
                    retention: RetentionClass::Timed,
                    sample,
                });
            }
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        self.pending.pop_front()
    }

    fn finish(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}
impl IngestSession for InstantSession {
    type Request = Infallible;
}
#[derive(Clone, Copy, Default)]
struct InstantDialer;
impl Dialer for InstantDialer {
    type Session = InstantSession;
    type Error = Infallible;

    fn dial(&mut self) -> Result<InstantSession, Infallible> {
        Ok(InstantSession::new())
    }
}
async fn run_instant(route_handle: Arc<RouteHandle>) -> crate::Result<()> {
    let mut dialer = InstantDialer;
    let session = dialer.dial().unwrap_or_else(|never| match never {});
    let trunk_config = test_harness::plane::trunk_config()
        .with_timed_capacity(nz(64))
        .with_sparse_capacity(nz(16))
        .with_segment_capacity(nz(8))
        .with_event_capacity(nz(64))
        .with_part_capacity(nz(64));
    let handshake = HandshakePolicy::establish_by(stage::Instant::from_nanos(u64::MAX));
    let mut driver: IngestDriver<InstantSession> = IngestDriver::new(
        session,
        test_harness::plane::ingest_config(handshake).with_trunk(trunk_config),
    );
    let mut progress = DriverProgress::new();
    driver.feed(&[], stage::Instant::from_nanos(0));
    advance_route(&mut driver, &route_handle, &mut progress).await;
    driver.finish();
    advance_route(&mut driver, &route_handle, &mut progress).await;
    Ok(())
}
/// Like [`run_instant`] but the session never ends: the route reaches `Live`
/// and stays there until the supervisor is told to stop.
async fn run_hold(route_handle: Arc<RouteHandle>) -> crate::Result<()> {
    let mut dialer = InstantDialer;
    let session = dialer.dial().unwrap_or_else(|never| match never {});
    let trunk_config = test_harness::plane::trunk_config()
        .with_timed_capacity(nz(64))
        .with_sparse_capacity(nz(16))
        .with_segment_capacity(nz(8))
        .with_event_capacity(nz(64))
        .with_part_capacity(nz(64));
    let handshake = HandshakePolicy::establish_by(stage::Instant::from_nanos(u64::MAX));
    let mut driver: IngestDriver<InstantSession> = IngestDriver::new(
        session,
        test_harness::plane::ingest_config(handshake).with_trunk(trunk_config),
    );
    let mut progress = DriverProgress::new();
    driver.feed(&[], stage::Instant::from_nanos(0));
    advance_route(&mut driver, &route_handle, &mut progress).await;
    std::future::pending::<()>().await;
    Ok(())
}
/// A steady live source for the production segmenting path: announces one program and then
/// publishes one 30 fps AVC sample per `feed`, a sync sample every `TICKER_GOP` frames.
struct TickerSession {
    pending: VecDeque<SessionEvent>,
    frame: u32,
    variant: u8,
}
const TICKER_GOP: u32 = 6;
impl Stage for TickerSession {
    type In<'a> = &'a [u8];
    type Out = SessionEvent;
    type Error = Infallible;

    fn demand(&self) -> Demand {
        Demand::Next { hint: 1 }
    }

    fn feed(&mut self, _input: &[u8], _now: stage::Instant) -> Result<(), Infallible> {
        if self.frame == 0 {
            self.pending.push_back(SessionEvent::NewProgram {
                program: ProgramId::new(0),
                tracks: vec![ticker_track_spec(self.variant)],
            });
        }
        let pts = i64::from(self.frame) * i64::from(FRAME_DUR);
        self.pending.push_back(SessionEvent::Sample {
            program: ProgramId::new(0),
            track_id: TrackId::new(1),
            retention: RetentionClass::Timed,
            sample: Sample::new(
                vec![0xAA; 32],
                Some(pts),
                Some(pts),
                Some(FRAME_DUR),
                self.frame.is_multiple_of(TICKER_GOP),
            )
            .expect("valid timing"),
        });
        self.frame += 1;
        Ok(())
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        self.pending.pop_front()
    }

    fn finish(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}
impl IngestSession for TickerSession {
    type Request = Infallible;
}
/// Feeds a [`TickerSession`] through the real driver, segmenter and publisher
/// (`advance_route`) at 30 frames per second until the supervisor stops it.
async fn run_ticker(route_handle: Arc<RouteHandle>) -> crate::Result<()> {
    run_ticker_variant(route_handle, 0).await
}
/// [`run_ticker`] with the `variant`-th [`ticker_track_spec`]: a second ticker source that
/// publishes a DIFFERENT init segment, for the reload tests (issue #2611).
async fn run_ticker_variant(route_handle: Arc<RouteHandle>, variant: u8) -> crate::Result<()> {
    let session = TickerSession {
        pending: VecDeque::from([SessionEvent::Established]),
        frame: 0,
        variant,
    };
    let trunk_config = test_harness::plane::trunk_config()
        .with_timed_capacity(nz(256))
        .with_sparse_capacity(nz(16))
        .with_segment_capacity(nz(16))
        .with_event_capacity(nz(64))
        .with_part_capacity(nz(256));
    let handshake = HandshakePolicy::establish_by(stage::Instant::from_nanos(u64::MAX));
    let mut driver: IngestDriver<TickerSession> = IngestDriver::new(
        session,
        test_harness::plane::ingest_config(handshake).with_trunk(trunk_config),
    );
    let mut progress = DriverProgress::new();
    let mut ticker = tokio::time::interval(Duration::from_millis(1000 / 30));
    loop {
        ticker.tick().await;
        driver.feed(&[], stage::Instant::from_nanos(0));
        advance_route(&mut driver, &route_handle, &mut progress).await;
    }
}
/// A [`SchemeRegistry`] with the `"instant"` tag registered — every test
/// below shares this factory (the tag is arbitrary and route-count-agnostic:
/// several routes can each independently name `"instant"`, exactly like
/// several real cameras could each name `"rtsp"`).
fn instant_registry() -> SchemeRegistry {
    let mut registry = SchemeRegistry::new();
    registry.register_input(
        "instant",
        Arc::new(|ctx: InputCtx| {
            Ok(tokio::spawn(crate::supervise_driver(
                run_instant,
                ctx.store,
                Backoff::production_default(DEFAULT_HEALTHY_CONNECTION),
                ctx.name,
                ctx.cancel,
            )))
        }) as InputFactory,
    );
    registry.register_input(
        TAG_TICKER,
        Arc::new(|ctx: InputCtx| {
            Ok(tokio::spawn(crate::supervise_driver(
                run_ticker,
                ctx.store,
                Backoff::production_default(DEFAULT_HEALTHY_CONNECTION),
                ctx.name,
                ctx.cancel,
            )))
        }) as InputFactory,
    );
    registry.register_input(
        TAG_TICKER_HI,
        Arc::new(|ctx: InputCtx| {
            Ok(tokio::spawn(crate::supervise_driver(
                |route_handle| run_ticker_variant(route_handle, 1),
                ctx.store,
                Backoff::production_default(DEFAULT_HEALTHY_CONNECTION),
                ctx.name,
                ctx.cancel,
            )))
        }) as InputFactory,
    );
    registry.register_input(
        "hold",
        Arc::new(|ctx: InputCtx| {
            Ok(tokio::spawn(crate::supervise_driver(
                run_hold,
                ctx.store,
                Backoff::production_default(DEFAULT_HEALTHY_CONNECTION),
                ctx.name,
                ctx.cancel,
            )))
        }) as InputFactory,
    );
    registry
}
/// A route that reaches `Live` and stays there (see [`run_hold`]).
fn hold_route(name: &str) -> Route {
    Route {
        damage_policy: Default::default(),
        input: InputSpec::Custom {
            type_tag: "hold".to_string(),
            params: serde_json::Value::Null,
        },
        ..instant_route(name)
    }
}
fn instant_route(name: &str) -> Route {
    Route {
        damage_policy: Default::default(),
        name: name.to_string(),
        input: InputSpec::Custom {
            type_tag: "instant".to_string(),
            params: serde_json::Value::Null,
        },
        outputs: vec![OutputKind::LlHls],
        dvr: DvrConfig::default(),
        ts_hls_cut: Default::default(),
        ts_hls_idr_fallback: Default::default(),
        declared_bandwidth_bps: None,
        audio_renditions: Vec::new(),
        audio_rendition_sources: Vec::new(),
        closed_caption_overrides: Vec::new(),
        audio_profiles: Vec::new(),
        subtitles: true,
    }
}
/// An `InputSpec::Rtsp` route that never connects (loopback port `1`, which
/// nothing listens on) — used for routes this file only needs to *exist*
/// (for `GET`/`DELETE`/reload-diff bookkeeping), never to actually serve
/// media. `unique` keeps two such routes from comparing `PartialEq`-equal.
fn unreachable_rtsp_route(name: &str, unique: &str) -> Route {
    Route {
        damage_policy: Default::default(),
        name: name.to_string(),
        input: InputSpec::Rtsp {
            url: format!("rtsp://127.0.0.1:1/{unique}"),
            auth: None,
            rtsp_version: Default::default(),
            tls: Default::default(),
        },
        outputs: vec![OutputKind::LlHls],
        dvr: DvrConfig::default(),
        ts_hls_cut: Default::default(),
        ts_hls_idr_fallback: Default::default(),
        declared_bandwidth_bps: None,
        audio_renditions: Vec::new(),
        audio_rendition_sources: Vec::new(),
        closed_caption_overrides: Vec::new(),
        audio_profiles: Vec::new(),
        subtitles: true,
    }
}
/// `Route`/`InputSpec`/`AuthSpec` are `Deserialize`-only in production (they
/// may carry credentials that must never round-trip back out as JSON), so
/// this test-only helper hand-builds the equivalent request body/config-file
/// JSON for exactly the two `InputSpec` shapes this file uses.
/// `OutputKind` (config-safe, no credentials) does derive `Serialize` and is
/// reused directly.
fn route_json(route: &Route) -> serde_json::Value {
    let input = match &route.input {
        InputSpec::Rtsp { url, .. } => serde_json::json!({ "type": "rtsp", "url": url }),
        InputSpec::Custom { type_tag, params } => {
            serde_json::json!({ "type": "custom", "type_tag": type_tag, "params": params })
        }
        other => panic!("route_json: unsupported InputSpec variant in this test helper: {other:?}"),
    };
    let outputs: Vec<serde_json::Value> = route
        .outputs
        .iter()
        .map(|k| serde_json::to_value(k).expect("OutputKind serializes"))
        .collect();
    serde_json::json!({ "name": route.name, "input": input, "outputs": outputs })
}
fn admin_config(media_bind: SocketAddr, admin_bind: SocketAddr, routes: Vec<Route>) -> Config {
    Config::default()
        .with_bind(media_bind.to_string())
        .with_target_duration(Duration::from_millis(200))
        .with_part_target(Duration::from_millis(50))
        .with_window_segments(8)
        .with_routes(routes)
        .with_admin(AdminSpec::new(
            admin_bind.to_string(),
            OutputAuthSpec::Bearer {
                token: ADMIN_TOKEN.to_string(),
            },
        ))
}
/// Polls `playlist_url` until its body carries a real closed-segment
/// `#EXTINF:` line — a generous hang guard (issue #807 style), not a
/// latency assertion: the synthetic "instant" scheme produces samples with
/// no real I/O wait, so this normally lands in well under a second.
fn media_playlist_url(media_addr: SocketAddr, name: &str) -> String {
    format!("http://{media_addr}/{name}/media.m3u8")
}
async fn admin_json(
    client: &reqwest::Client,
    admin_addr: SocketAddr,
    method: reqwest::Method,
    path: &str,
    token: Option<&str>,
    body: Option<serde_json::Value>,
) -> reqwest::Response {
    let mut req = client.request(method, format!("http://{admin_addr}{path}"));
    if let Some(token) = token {
        req = req.bearer_auth(token);
    }
    if let Some(body) = body {
        req = req.json(&body);
    }
    req.send().await.expect("admin request must complete")
}
async fn admin_get(
    client: &reqwest::Client,
    admin_addr: SocketAddr,
    path: &str,
) -> reqwest::Response {
    admin_json(
        client,
        admin_addr,
        reqwest::Method::GET,
        path,
        Some(ADMIN_TOKEN),
        None,
    )
    .await
}
fn created_at_nanos(route_json: &serde_json::Value) -> u128 {
    route_json["created_at_unix_nanos"]
        .as_u64()
        .map(u128::from)
        .unwrap_or_else(|| panic!("no created_at_unix_nanos in {route_json}"))
}
/// The `multimux_route_up` value for `route` from `/metrics`.
async fn route_up(client: &reqwest::Client, media_addr: SocketAddr, route: &str) -> Option<f64> {
    let body = client
        .get(format!("http://{media_addr}/metrics"))
        .send()
        .await
        .expect("GET /metrics")
        .text()
        .await
        .expect("metrics body");
    body.lines()
        .filter(|l| l.starts_with("multimux_route_up{"))
        .find(|l| l.contains(&format!("route=\"{route}\"")))
        .and_then(|l| l.rsplit(' ').next()?.parse().ok())
}
/// Every bound on a reload test: a wrong expectation fails with a message instead of hanging.
const RELOAD_DEADLINE: Duration = Duration::from_secs(60);
/// What a client sees on route `"reload"` just before and just after `/admin/reload` replaces it.
struct ReloadObservation {
    /// The server, still running: dropping the observation stops it.
    server: tokio::task::JoinHandle<crate::Result<()>>,
    config_path: std::path::PathBuf,
    client: reqwest::Client,
    media_addr: SocketAddr,
    /// `(number, bytes)` of every segment the replaced route's playlist listed just before the
    /// reload.
    old_segments: Vec<(u64, Vec<u8>)>,
    old_mpd: broadcast_dash::Mpd,
    old_mpd_text: String,
    old_init: Vec<u8>,
    old_last_number: u64,
    new_mpd: broadcast_dash::Mpd,
    new_mpd_text: String,
    new_init: Vec<u8>,
    new_playlist: broadcast_hls::MediaPlaylist,
    new_first_segment: Vec<u8>,
}
impl Drop for ReloadObservation {
    fn drop(&mut self) {
        self.server.abort();
        let _ = std::fs::remove_file(&self.config_path);
    }
}
impl ReloadObservation {
    fn url(&self, name: &str) -> String {
        format!("http://{}/reload/{name}", self.media_addr)
    }

    async fn status_and_body(&self, name: &str) -> (reqwest::StatusCode, Vec<u8>) {
        let response = self.client.get(self.url(name)).send().await.expect("GET");
        let status = response.status();
        (status, response.bytes().await.expect("body").to_vec())
    }

    async fn mpd(&self) -> (broadcast_dash::Mpd, String) {
        let text = String::from_utf8(get_bytes(&self.client, &self.url("manifest.mpd")).await)
            .expect("utf-8");
        let mpd = broadcast_dash::Mpd::parse_with(text.as_bytes(), &test_harness::limits::dash())
            .expect("MPD parses");
        (mpd, text)
    }
}
/// The `candidates` that are Media Segments of `period` of `mpd` still inside the time-shift
/// buffer at `MPD@publishTime`: within the Period (`@duration`, when it has one), and with an
/// availability end time, MPD start + segment end within the Period + `@timeShiftBufferDepth`
/// (ISO/IEC 23009-1 §5.3.9.5.3), not before it.
fn available_numbers(
    mpd: &broadcast_dash::Mpd,
    period: &broadcast_dash::Period,
    candidates: impl IntoIterator<Item = u64>,
) -> Vec<u64> {
    const NANOS: u128 = 1_000_000_000;
    let template = template(period);
    let timescale = u128::from(template.multi.base.timescale.expect("timescale").get());
    let ticks = u128::from(template.multi.duration.expect("@duration"));
    let first = template.multi.start_number.expect("startNumber");
    let start_ns = period.start.expect("Period@start").as_nanos();
    let count = period.duration.map_or(u64::MAX, |duration| {
        u64::try_from(duration.as_nanos() * timescale / (ticks * NANOS)).expect("count")
    });
    let publish_ns = mpd
        .publish_time
        .expect("publishTime")
        .duration_since(mpd.availability_start_time.expect("AST"))
        .as_nanos() as u128;
    let tsbd_ns = mpd
        .time_shift_buffer_depth
        .expect("timeShiftBufferDepth")
        .as_nanos();
    candidates
        .into_iter()
        .filter(|number| *number >= first && number - first < count)
        .filter(|number| {
            let end_ns = start_ns + u128::from(number - first + 1) * ticks * NANOS / timescale;
            end_ns + tsbd_ns >= publish_ns
        })
        .collect()
}
/// The one `SegmentTemplate` of a single-rendition `period`.
fn template(period: &broadcast_dash::Period) -> &broadcast_dash::SegmentTemplate {
    period.adaptation_sets[0].representations[0]
        .segment
        .template
        .as_ref()
        .expect("a SegmentTemplate")
}
async fn get_bytes(client: &reqwest::Client, url: &str) -> Vec<u8> {
    let response = client.get(url).send().await.expect("GET");
    assert_eq!(response.status(), reqwest::StatusCode::OK, "{url}");
    response.bytes().await.expect("body").to_vec()
}
/// The init segment the last Period of `mpd` names, as served under `/reload/`.
async fn last_period_init(
    client: &reqwest::Client,
    media_addr: SocketAddr,
    mpd: &broadcast_dash::Mpd,
) -> Vec<u8> {
    let period = mpd.periods.last().expect("a Period");
    let name = template(period)
        .initialization
        .as_deref()
        .expect("SegmentTemplate@initialization")
        .replace("$RepresentationID$", "1");
    get_bytes(client, &format!("http://{media_addr}/reload/{name}")).await
}
/// Serve route `"reload"` from the input tagged `first_tag`, let it publish segments, rewrite the
/// config file to `second_tag` (with other input params, so the route always counts as changed)
/// and `/admin/reload`, then observe the replacement once it has closed its first
/// segment. The whole run is bounded by [`RELOAD_DEADLINE`].
async fn observe_reload(who: &'static str, first_tag: &str, second_tag: &str) -> ReloadObservation {
    let (media_addr, media_listener) = bind_tcp();
    let (admin_addr, admin_listener) = bind_tcp();
    let config = |tag: &str, version: u32| {
        let mut route = instant_route("reload");
        route.outputs = vec![OutputKind::LlHls, OutputKind::Dash];
        route.input = InputSpec::Custom {
            type_tag: tag.to_string(),
            params: serde_json::json!({ "version": version }),
        };
        initial_as_json(&admin_config(media_addr, admin_addr, vec![route]))
    };
    let config_path_scratch = test_fixtures::process::scratch_dir(&format!(
        "multimux-admin-api-test-{who}-{}",
        admin_addr.port()
    ));
    let config_path = config_path_scratch.join("file.json");
    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&config(first_tag, 1)).expect("serialize"),
    )
    .expect("write config");
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::from_json_file(config_path.clone())
                .unwrap()
                .with_registry(instant_registry())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );
    let observation = tokio::time::timeout(RELOAD_DEADLINE, async {
        wait_for_port(admin_addr).await;
        let client = crate::support::http::client();
        let playlist_url = media_playlist_url(media_addr, "reload");
        let mpd_url = format!("http://{media_addr}/reload/manifest.mpd");
        let old_playlist = loop {
            let body = wait_until_live(&client, media_addr, "reload").await;
            let playlist = broadcast_hls::MediaPlaylist::parse(&body, &test_harness::limits::hls())
                .expect("playlist parses");
            if playlist.segments.len() >= 2 {
                break playlist;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let old_mpd_text = String::from_utf8(get_bytes(&client, &mpd_url).await).expect("utf-8");
        let old_mpd =
            broadcast_dash::Mpd::parse_with(old_mpd_text.as_bytes(), &test_harness::limits::dash())
                .expect("old MPD parses");
        let old_init = last_period_init(&client, media_addr, &old_mpd).await;
        let mut old_segments = Vec::new();
        for (number, segment) in (old_playlist.msn.value()..).zip(&old_playlist.segments) {
            let bytes = get_bytes(
                &client,
                &format!("http://{media_addr}/reload/{}", segment.uri),
            )
            .await;
            old_segments.push((number, bytes));
        }
        let before = admin_get(&client, admin_addr, "/admin/routes/reload")
            .await
            .json::<serde_json::Value>()
            .await
            .expect("status before");

        std::fs::write(
            &config_path,
            serde_json::to_string_pretty(&config(second_tag, 2)).expect("serialize"),
        )
        .expect("rewrite config");
        let reload = admin_json(
            &client,
            admin_addr,
            reqwest::Method::POST,
            "/admin/reload",
            Some(ADMIN_TOKEN),
            None,
        )
        .await;
        assert_eq!(reload.status(), reqwest::StatusCode::OK);

        let new_playlist = loop {
            let after = admin_get(&client, admin_addr, "/admin/routes/reload")
                .await
                .json::<serde_json::Value>()
                .await
                .expect("status after");
            if created_at_nanos(&before) != created_at_nanos(&after)
                && let Ok(response) = client.get(&playlist_url).send().await
                && response.status() == reqwest::StatusCode::OK
                && let Ok(body) = response.text().await
                && let Ok(playlist) =
                    broadcast_hls::MediaPlaylist::parse(&body, &test_harness::limits::hls())
                && !playlist.segments.is_empty()
            {
                break playlist;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let new_mpd_text = String::from_utf8(get_bytes(&client, &mpd_url).await).expect("utf-8");
        let new_mpd =
            broadcast_dash::Mpd::parse_with(new_mpd_text.as_bytes(), &test_harness::limits::dash())
                .expect("new MPD parses");
        let new_init = last_period_init(&client, media_addr, &new_mpd).await;
        let first_uri = &new_playlist.segments[0].uri;
        let new_first_segment =
            get_bytes(&client, &format!("http://{media_addr}/reload/{first_uri}")).await;
        (
            client,
            old_segments,
            old_mpd,
            old_mpd_text,
            old_init,
            old_playlist.msn.value() + old_playlist.segments.len() as u64 - 1,
            new_mpd,
            new_mpd_text,
            new_init,
            new_playlist,
            new_first_segment,
        )
    })
    .await;
    let Ok((
        client,
        old_segments,
        old_mpd,
        old_mpd_text,
        old_init,
        old_last_number,
        new_mpd,
        new_mpd_text,
        new_init,
        new_playlist,
        new_first_segment,
    )) = observation
    else {
        server.abort();
        let _ = std::fs::remove_file(&config_path);
        panic!("{who}: the reload was not observed within {RELOAD_DEADLINE:?}");
    };
    ReloadObservation {
        server,
        config_path,
        client,
        media_addr,
        old_segments,
        old_mpd,
        old_mpd_text,
        old_init,
        old_last_number,
        new_mpd,
        new_mpd_text,
        new_init,
        new_playlist,
        new_first_segment,
    }
}
fn validate_mpd(mpd: &str, name: &str) {
    if let Some(schema) = test_fixtures::process::xsd::dash_mpd_schema("admin_api") {
        test_fixtures::process::xsd::validate(&schema, name, mpd)
            .unwrap_or_else(|e| panic!("{name} fails the ISO ed6 MPD schema: {e}\n{mpd}"));
    }
}
/// The Media Segment numbers `period` of `mpd` lists that are available at `MPD@publishTime`:
/// every number from `startNumber` whose segment lies inside the Period (before its
/// `@duration` ends, or before the next Period's `@start`, ISO/IEC 23009-1 §5.3.2.1), has
/// become available by `publishTime` and is still inside the time-shift buffer
/// ([`available_numbers`], §5.3.9.5.3).
fn listed_available_numbers(mpd: &broadcast_dash::Mpd, index: usize) -> Vec<u64> {
    const NANOS: u128 = 1_000_000_000;
    let period = &mpd.periods[index];
    let template = template(period);
    let timescale = u128::from(template.multi.base.timescale.expect("timescale").get());
    let ticks = u128::from(template.multi.duration.expect("@duration"));
    let first = template.multi.start_number.expect("startNumber");
    let start_ns = period.start.expect("Period@start").as_nanos();
    let end_ns = period
        .duration
        .map(|duration| start_ns + duration.as_nanos())
        .or_else(|| {
            mpd.periods
                .get(index + 1)
                .map(|next| next.start.expect("Period@start").as_nanos())
        });
    let publish_ns = mpd
        .publish_time
        .expect("publishTime")
        .duration_since(mpd.availability_start_time.expect("AST"))
        .as_nanos() as u128;
    let candidates = (first..)
        .take_while(|number| {
            let segment_start = start_ns + u128::from(number - first) * ticks * NANOS / timescale;
            let segment_end = segment_start + ticks * NANOS / timescale;
            segment_end <= publish_ns && end_ns.is_none_or(|end| segment_start < end)
        })
        .collect::<Vec<_>>();
    available_numbers(mpd, period, candidates)
}
/// `Config` is `Deserialize`-only (no `Serialize` — several nested types
/// carry credentials that must never round-trip to JSON in production), so
/// this test-only helper hand-builds the equivalent JSON `serde_json::Value`
/// from the handful of fields these tests actually vary, mirroring the
/// config-file shape a real operator would hand-author (see this crate's
/// README "Config shape" section).
fn initial_as_json(config: &Config) -> serde_json::Value {
    let routes: Vec<serde_json::Value> = config.routes.iter().map(route_json).collect();
    let admin = config.admin.as_ref().map(|a| {
        serde_json::json!({
            "bind": a.bind,
            "auth": { "scheme": "bearer", "token": ADMIN_TOKEN },
        })
    });
    serde_json::json!({
        "bind": config.bind,
        "target_duration_secs": config.target_duration.as_secs_f64(),
        "part_target_ms": u32::try_from(config.part_target.as_millis()).unwrap_or(u32::MAX),
        "window_segments": config.window_segments,
        "routes": routes,
        "admin": admin,
    })
}

// --- W5 (audit run 7): path traversal via a route name, and route-add with
// a name that would panic the router build ---
/// Send a literally-constructed `GET` for `path` over a raw TCP connection
/// and return the whole response as a string. No URL library is involved, so
/// the bytes on the wire are exactly `path`.
async fn raw_get(addr: SocketAddr, path: &str) -> String {
    let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    crate::support::raw_http::exchange(addr, &req, Duration::from_secs(10)).await
}

// --- W5/A1 (audit run 7): a router-build panic must not register the route ---
/// A `Custom` output whose `manifest_routes` panics — a genuine router-build
/// panic (the same class as an overlapping-path `Router::merge` panic),
/// reachable through the public registry with no test-only hook.
struct PanickingManifestOutput;
impl crate::output::Output for PanickingManifestOutput {
    fn kind(&self) -> OutputKind {
        OutputKind::Custom {
            type_tag: "boom".to_string(),
            params: serde_json::Value::Null,
        }
    }

    fn manifest_routes(&self, _route: Arc<RouteHandle>) -> axum::Router {
        panic!("router build panics on purpose (test)")
    }
}
fn panicking_router_registry() -> SchemeRegistry {
    use crate::registry::OutputFactory;
    let mut registry = instant_registry();
    registry.register_output(
        "boom",
        Arc::new(|_ctx: &crate::registry::OutputCtx| {
            Ok(Arc::new(PanickingManifestOutput) as Arc<dyn crate::output::Output>)
        }) as OutputFactory,
    );
    registry
}
