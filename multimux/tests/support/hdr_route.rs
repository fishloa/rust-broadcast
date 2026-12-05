//! Shared helpers for the multimux HEVC HDR route tests (`hdr10_route`, `hdr10plus_route`, `dovi_route`, `heaac_override`): one `RouteHandle` + `ProgramSegmenter` over a `Trunk`, read back through the axum router.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use broadcast_hls::MediaPlaylist;
use media_plane::ProgramId;
use media_plane::trunk::{RetentionClass, Trunk};
use test_fixtures::process::msv;
use tower::ServiceExt;
use transmux::pipeline::{Sample, TrackSpec};

use media_plane::segmenter::ProgramSegmenter;
use multimux::origin::{AppState, router};
use multimux::output::Output;
use multimux::output::hls::HlsOutput;
use multimux::route::{RouteConfig, RouteHandle};

use crate::support::shared;

#[doc = "Test-only item."]
pub const TARGET_DURATION: Duration = Duration::from_secs(1);
#[doc = "Test-only item."]
pub const PART_TARGET_MS: u32 = 200;
#[doc = "Test-only item."]
pub const WINDOW_SEGMENTS: usize = 64;
#[doc = "Test-only item."]
pub const RING: usize = 1 << 16;
#[doc = "Test-only item."]
pub const PUMP_EVERY: usize = 64;
#[doc = "Test-only item."]
pub const STREAM: &str = "cam";
#[doc = "Test-only item."]
pub const DECLARED_BPS: u64 = 4_000_000;

#[doc = "Test-only item."]
pub struct Source {
    #[doc = "Test-only item."]
    pub spec: TrackSpec,
    #[doc = "Test-only item."]
    pub samples: Vec<Sample>,
}

#[doc = "Test-only item."]
pub fn load(fixture: &str) -> Vec<Source> {
    let bytes = test_fixtures::require_bytes(fixture, "hevc_route").expect("fixture");
    let media = test_harness::collect::media_from_ts(&bytes).expect("demux fixture");
    media
        .tracks
        .into_iter()
        .map(|t| Source {
            spec: t.spec,
            samples: t
                .samples
                .into_iter()
                .map(|mut s| {
                    if let Some(t) = s.timing.as_mut()
                        && t.dts() == Some(0)
                    {
                        t.shift(t.pts().unwrap_or(0));
                    }
                    s
                })
                .collect(),
        })
        .collect()
}

#[doc = "Test-only item."]
pub fn new_trunk() -> Arc<Trunk> {
    let nz = |n: usize| NonZeroUsize::new(n).expect("non-zero");
    Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(RING))
            .with_sparse_capacity(nz(64))
            .with_segment_capacity(nz(WINDOW_SEGMENTS))
            .with_event_capacity(nz(64))
            .with_part_capacity(nz(RING)),
    )
}

/// One route per fixture, built once per process. The first request to a
/// freshly built route populates its playlist state, and two tests making that
/// first request concurrently see an empty playlist on one of them, so the
/// builder makes it before the route is shared.
pub fn route_app(fixture: &str) -> Router {
    shared::shared(&format!("route:{fixture}"), || {
        let app = route_app_from(load(fixture));
        shared::run_async(async {
            let _ = get(&app, "media.m3u8").await;
            let _ = get(&app, "master.m3u8").await;
        });
        app
    })
    .clone()
}

#[doc = "Test-only item."]
pub fn route_app_from(sources: Vec<Source>) -> Router {
    route_app_with_profiles(sources, Vec::new())
}

#[doc = "Test-only item."]
pub fn route_app_with_profiles(
    sources: Vec<Source>,
    profiles: Vec<transmux::audio_profile::AudioProfileOverride>,
) -> Router {
    let trunk = new_trunk();
    let writer = trunk.writer().expect("trunk writer");
    writer.set_tracks(sources.iter().map(|s| s.spec.clone()).collect());
    let route = Arc::new(
        RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(TARGET_DURATION)
                .with_part_target(std::time::Duration::from_millis(u64::from(PART_TARGET_MS)))
                .with_window_segments(WINDOW_SEGMENTS),
        )
        .with_declared_bandwidth_bps(Some(DECLARED_BPS))
        .with_audio_profiles(profiles),
    );
    route.publish_program(ProgramId::new(0), Arc::clone(&trunk));
    route.set_track_specs(ProgramId::new(0), trunk.tracks().to_vec());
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
    let mut order: Vec<(f64, usize, usize)> = Vec::new();
    for (ti, src) in sources.iter().enumerate() {
        if !src.spec.config.is_muxable_in_bmff() {
            continue;
        }
        let scale = f64::from(src.spec.timescale.get());
        for (si, s) in src.samples.iter().enumerate() {
            order.push((
                s.timing.and_then(|t| t.dts()).unwrap_or(0) as f64 / scale,
                ti,
                si,
            ));
        }
    }
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (n, (_, ti, si)) in order.into_iter().enumerate() {
        writer.publish(
            sources[ti].spec.track_id,
            RetentionClass::Timed,
            sources[ti].samples[si].clone(),
        );
        if n % PUMP_EVERY == 0 {
            multimux::source::segment::pump_segmenter(
                &mut segmenter,
                ProgramId::new(0),
                &trunk,
                &route,
                broadcast_core::stage::Instant::ZERO,
            );
        }
    }
    multimux::source::segment::pump_segmenter(
        &mut segmenter,
        ProgramId::new(0),
        &trunk,
        &route,
        broadcast_core::stage::Instant::ZERO,
    );
    segmenter.flush(broadcast_core::stage::Instant::ZERO);
    let mut streams = HashMap::new();
    streams.insert(
        STREAM.to_string(),
        (
            route,
            vec![Arc::new(HlsOutput::default()) as Arc<dyn Output>],
        ),
    );
    router(Arc::new(AppState::new(streams)))
}

#[doc = "Test-only item."]
pub async fn get(app: &Router, path: &str) -> (StatusCode, Vec<u8>) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/{STREAM}/{path}"))
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    let status = resp.status();
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("body")
        .to_vec();
    (status, body)
}

#[doc = "Test-only item."]
pub async fn ok(app: &Router, path: &str) -> Vec<u8> {
    let (status, body) = get(app, path).await;
    assert_eq!(status, StatusCode::OK, "GET {path}");
    body
}

#[doc = "Test-only item."]
pub async fn master_text(app: &Router) -> String {
    String::from_utf8(ok(app, "master.m3u8").await).expect("utf8")
}

#[doc = "Test-only item."]
pub async fn dump_route(app: &Router, dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    for name in ["master.m3u8", "media.m3u8", "iframe.m3u8"] {
        std::fs::write(dir.join(name), ok(app, name).await).unwrap();
    }
    let mut lines = Vec::new();
    for name in ["media.m3u8", "iframe.m3u8"] {
        lines.extend(
            std::fs::read_to_string(dir.join(name))
                .unwrap()
                .lines()
                .map(str::to_string),
        );
    }
    for line in &lines {
        let uri = match line.find("URI=\"") {
            Some(s) => line[s + 5..].split('"').next().map(str::to_string),
            None if !line.trim().is_empty() && !line.starts_with('#') => {
                Some(line.trim().to_string())
            }
            None => None,
        };
        if let Some(uri) = uri {
            let (status, body) = get(app, &uri).await;
            if status == StatusCode::OK {
                std::fs::write(dir.join(&uri), body).unwrap();
            }
        }
    }
}

#[doc = "Test-only item."]
pub fn scratch(name: &str) -> test_fixtures::process::Scratch {
    test_fixtures::process::scratch_dir(name)
}

#[doc = "Test-only item."]
pub fn attribute(text: &str, name: &str) -> Option<String> {
    let line = text.lines().find(|l| l.starts_with("#EXT-X-STREAM-INF:"))?;
    let key = format!("{name}=");
    let mut rest = line.strip_prefix("#EXT-X-STREAM-INF:")?;
    while !rest.is_empty() {
        let (attr_name, after) = rest.split_once('=')?;
        let (value, remainder) = if let Some(quoted) = after.strip_prefix('"') {
            let (v, r) = quoted.split_once('"')?;
            (v, r.strip_prefix(',').unwrap_or(r))
        } else {
            after.split_once(',').unwrap_or((after, ""))
        };
        if format!("{attr_name}=") == key {
            return Some(value.to_string());
        }
        rest = remainder;
    }
    None
}

#[doc = "Test-only item."]
pub fn video_codec(master: &str) -> String {
    attribute(master, "CODECS")
        .expect("CODECS")
        .split(',')
        .next()
        .unwrap()
        .to_string()
}

#[doc = "Test-only item."]
pub async fn joined_mp4(app: &Router, dir: &std::path::Path) -> std::path::PathBuf {
    dump_route(app, dir).await;
    let media = std::fs::read_to_string(dir.join("media.m3u8")).unwrap();
    let mut joined = Vec::new();
    for line in media.lines() {
        if line.starts_with("#EXT-X-MAP") {
            let s = line.find("URI=\"").unwrap();
            let uri = line[s + 5..].split('"').next().unwrap();
            joined.extend(std::fs::read(dir.join(uri)).unwrap());
        } else if !line.starts_with('#') && !line.trim().is_empty() {
            joined.extend(std::fs::read(dir.join(line.trim())).unwrap());
        }
    }
    let file = dir.join("joined.mp4");
    std::fs::write(&file, joined).unwrap();
    file
}

#[doc = "Test-only item."]
pub async fn validator_comments(app: Router, name: &str) -> Vec<String> {
    let dir = scratch(name);
    dump_route(&app, &dir).await;
    let report = msv::run_report(&dir, "master.m3u8", std::time::Duration::from_secs(35));
    msv::error_comments(&report)
}

#[doc = "Test-only item."]
pub async fn init_bytes(app: &Router) -> Vec<u8> {
    let text = String::from_utf8(ok(app, "media.m3u8").await).expect("utf8");
    let playlist = MediaPlaylist::parse(&text, &test_harness::limits::hls())
        .unwrap_or_else(|e| panic!("media must parse: {e}\n{text}"));
    let map = playlist.segments[0]
        .map
        .as_ref()
        .expect("EXT-X-MAP")
        .uri
        .clone();
    ok(app, &map).await
}

#[doc = "Test-only item."]
pub fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}
