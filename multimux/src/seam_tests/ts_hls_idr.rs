//! Apple HLS authoring conformance for the `ts_hls` output (issue #1425):
//! segments start on an IDR (spec 7.4) and HEVC/AV1 are refused (spec 1.5).
//!
//! The ingest is real: the committed `fixtures/ts/france2.ts` capture (real
//! H.264 whose GOPs open with an IDR at samples 0 and 48 and with non-IDR
//! sync samples at 20 and 65) is demuxed, looped with rebased timestamps,
//! re-muxed to a TS file and played through `InputSpec::File` into
//! `ServeRequest::with_prebound_media`; every segment is fetched back over a real HTTP
//! `GET` and demuxed to check which picture it starts on.

use crate::config::{AdminSpec, Config, InputSpec, OutputAuthSpec, Route, TsHlsCutPolicy};
use crate::dvr::DvrConfig;
use crate::output::OutputKind;
use crate::registry::SchemeRegistry;
use broadcast_bitstream::{NalCodec, access_unit_is_idr};
use std::net::SocketAddr;
use std::time::Duration;
use test_harness::collect::{Collected as Media, CollectedTrack as Track};
use transmux::pipeline::{CodecConfig, Sample, TrackSpec};

use crate::support::listener;
use listener::bind_tcp;

/// Mux a whole `Media` through one TS muxer stage.
fn mux_ts(media: &test_harness::collect::Collected) -> Vec<u8> {
    let mut stage = transmux::TsMuxStage::new(
        Some(transmux::DEFAULT_PSI_INTERVAL),
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    );
    let out = test_harness::collect::drive(&mut stage, media, broadcast_core::stage::Instant::ZERO)
        .expect("mux to TS");
    let mut bytes = Vec::new();
    for output in out {
        if let transmux::mux_stage::MuxOutput::Bytes(chunk) = output {
            bytes.extend_from_slice(&chunk);
        }
    }
    bytes
}

const ADMIN_TOKEN: &str = "ts-hls-idr-admin";
const FIRST_NON_IDR_SYNC: usize = 20;
const LOOP_REPS: usize = 4;
const MIN_CLOSED_SEGMENTS: usize = 3;
const HANG_GUARD: Duration = Duration::from_secs(40);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const MOVIE_TIMESCALE: broadcast_core::timescale::Timescale = broadcast_core::timescale!(90_000);

fn france2_video() -> (TrackSpec, Vec<Sample>) {
    let bytes = std::fs::read(test_fixtures::path("ts/france2.ts")).expect("france2.ts fixture");
    let ir = test_harness::collect::media_from_ts(&bytes).expect("demux france2");
    let track = ir
        .tracks
        .into_iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
        .expect("france2 carries AVC video");
    (track.spec, track.samples)
}

fn looped_from(samples: &[Sample], start: usize, reps: usize) -> Vec<Sample> {
    let body = &samples[start..];
    let first = body[0].timing.and_then(|t| t.dts()).expect("dts");
    let last = body.last().expect("sample");
    let span = last.timing.and_then(|t| t.dts()).expect("dts")
        + i64::from(last.timing.and_then(|t| t.duration()).expect("duration"))
        - first;
    let mut out = Vec::new();
    for k in 0..reps as i64 {
        for s in body {
            out.push(
                Sample::new(
                    s.data.to_vec(),
                    s.timing.and_then(|t| t.dts()).map(|d| d + span * k),
                    s.timing.and_then(|t| t.pts()).map(|p| p + span * k),
                    s.timing.and_then(|t| t.duration()),
                    s.flags.is_sync,
                )
                .expect("valid timing"),
            );
        }
    }
    out
}

fn write_ts(tag: &str) -> test_fixtures::process::ScratchFile {
    let (spec, samples) = france2_video();
    let stream = looped_from(&samples, FIRST_NON_IDR_SYNC, LOOP_REPS);
    let media = Media::new(vec![Track::new(spec, stream)], MOVIE_TIMESCALE);
    let ts = mux_ts(&media);
    let path =
        test_fixtures::process::scratch_file(&format!("multimux-ts-hls-idr-{tag}"), "file.ts");
    std::fs::write(&path, ts).expect("write ts");
    path
}

fn route(path: &std::path::Path, outputs: Vec<OutputKind>, cut: TsHlsCutPolicy) -> Route {
    Route {
        damage_policy: Default::default(),
        name: "cam".to_string(),
        input: InputSpec::File {
            path: path.to_string_lossy().into_owned(),
            loop_file: false,
        },
        outputs,
        dvr: DvrConfig::default(),
        ts_hls_cut: cut,
        ts_hls_idr_fallback: Default::default(),
        declared_bandwidth_bps: None,
        audio_renditions: Vec::new(),
        audio_rendition_sources: Vec::new(),
        closed_caption_overrides: Vec::new(),
        audio_profiles: Vec::new(),
        subtitles: true,
    }
}

fn config(bind: SocketAddr, route: Route) -> Config {
    Config::default()
        .with_bind(bind.to_string())
        .with_target_duration(Duration::from_secs(1))
        .with_part_target(Duration::from_millis(200))
        .with_window_segments(32)
        .with_routes(vec![route])
}

async fn get_text(client: &reqwest::Client, url: &str) -> Option<String> {
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.text().await.ok()
}

async fn get_bytes(client: &reqwest::Client, url: &str) -> Vec<u8> {
    let resp = client
        .get(url)
        .send()
        .await
        .unwrap_or_else(|e| panic!("GET {url}: {e}"));
    assert_eq!(resp.status(), reqwest::StatusCode::OK, "GET {url}");
    resp.bytes().await.expect("body").to_vec()
}

async fn playlist_with_segments(
    client: &reqwest::Client,
    base: &str,
    suffix: &str,
) -> (String, Vec<String>) {
    let deadline = tokio::time::Instant::now() + HANG_GUARD;
    let mut tick = tokio::time::interval(POLL_INTERVAL);
    loop {
        tick.tick().await;
        if let Some(body) = get_text(client, &format!("{base}/media.m3u8")).await {
            let uris: Vec<String> = body
                .lines()
                .filter(|l| !l.starts_with('#') && l.ends_with(suffix))
                .map(str::to_owned)
                .collect();
            if uris.len() >= MIN_CLOSED_SEGMENTS {
                return (body, uris);
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "fewer than {MIN_CLOSED_SEGMENTS} closed {suffix} segments within the hang guard"
        );
    }
}

fn ts_segment_starts_on_idr(bytes: &[u8]) -> bool {
    let ir = test_harness::collect::media_from_ts(bytes).expect("demux served segment");
    let video = ir
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
        .expect("served segment carries AVC video");
    access_unit_is_idr(NalCodec::Avc, &video.samples[0].data)
}

async fn served_ts_segment_starts(cut: TsHlsCutPolicy, tag: &str) -> Vec<bool> {
    let path = write_ts(tag);
    let (bind, listener) = bind_tcp();
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(config(bind, route(&path, vec![OutputKind::TsHls], cut)))
                .with_registry(SchemeRegistry::new())
                .with_prebound_media(listener),
        )
        .serve(),
    );
    let client = crate::support::http::client();
    let base = format!("http://{bind}/cam");
    let (_, uris) = playlist_with_segments(&client, &base, ".ts").await;
    let mut starts = Vec::new();
    for uri in &uris {
        starts.push(ts_segment_starts_on_idr(
            &get_bytes(&client, &format!("{base}/{uri}")).await,
        ));
    }
    server.abort();
    let _ = std::fs::remove_file(&path);
    starts
}

#[tokio::test]
async fn ts_hls_default_cuts_on_idr_only() {
    let starts = served_ts_segment_starts(TsHlsCutPolicy::default(), "default").await;
    assert!(starts.len() >= MIN_CLOSED_SEGMENTS);
    assert!(
        starts.iter().all(|&idr| idr),
        "every default ts_hls segment must start on an IDR, got {starts:?}"
    );
}

#[tokio::test]
async fn ts_hls_option_any_rap_restores_old_behaviour() {
    let starts = served_ts_segment_starts(TsHlsCutPolicy::AnyRap, "anyrap").await;
    assert!(starts.len() >= MIN_CLOSED_SEGMENTS);
    assert!(
        starts.iter().any(|&idr| !idr),
        "any_rap must still cut on non-IDR random-access points, got {starts:?}"
    );
}

async fn assert_ts_hls_output_refusal(fixture: &std::path::Path, expected: &str) {
    let (media, media_listener) = bind_tcp();
    let (admin, admin_listener) = bind_tcp();
    let mut cfg = config(
        media,
        route(fixture, vec![OutputKind::TsHls], TsHlsCutPolicy::default()),
    );
    cfg.admin = Some(AdminSpec::new(
        admin.to_string(),
        OutputAuthSpec::Bearer {
            token: ADMIN_TOKEN.to_string(),
        },
    ));
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(cfg)
                .with_registry(SchemeRegistry::new())
                .with_prebound_listeners(media_listener, admin_listener),
        )
        .serve(),
    );

    let client = crate::support::http::client();
    let deadline = tokio::time::Instant::now() + HANG_GUARD;
    let mut tick = tokio::time::interval(POLL_INTERVAL);
    let error = loop {
        tick.tick().await;
        if let Ok(resp) = client
            .get(format!("http://{admin}/admin/routes/cam"))
            .bearer_auth(ADMIN_TOKEN)
            .send()
            .await
            && resp.status().is_success()
            && let Ok(status) = resp.json::<serde_json::Value>().await
            && let Some(text) = status["output_error"].as_str()
        {
            break text.to_owned();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no output_error reported for a refused program on ts_hls"
        );
    };
    assert_eq!(error, expected);

    let playlist = get_text(&client, &format!("http://{media}/cam/media.m3u8"))
        .await
        .unwrap_or_default();
    assert!(
        !playlist.contains("#EXTINF:"),
        "a failed ts_hls output must not publish segments: {playlist}"
    );
    server.abort();
}

#[tokio::test]
async fn hevc_program_on_ts_hls_fails_with_typed_error() {
    assert_ts_hls_output_refusal(
        &test_fixtures::path("ts/hevc/main.ts"),
        "ts_hls output cannot carry HEVC: HEVC needs an fMP4 route (LL-HLS or CMAF HLS): HEVC is not allowed in MPEG-TS HLS segments (Apple HLS Authoring Spec 1.5, private/specs-verified/hls/apple/hls-authoring-spec.md)",
    )
    .await;
}

#[tokio::test]
async fn av1_program_on_ts_hls_fails_with_typed_error() {
    assert_ts_hls_output_refusal(
        &test_fixtures::path("mp4/av1.mp4"),
        "ts_hls output cannot carry AV1: AV1 is not allowed in MPEG-TS HLS segments",
    )
    .await;
}

#[test]
fn config_option_parses_and_rejects_unknown_value() {
    let base = |extra: &str| {
        format!(
            r#"{{"name":"cam","input":{{"type":"file","path":"/x.ts"}},"outputs":["ts_hls"]{extra}}}"#
        )
    };
    let parse = |json: String| serde_json::from_str::<Route>(&json);

    assert_eq!(
        parse(base("")).expect("default").ts_hls_cut,
        TsHlsCutPolicy::IdrOnly
    );
    assert_eq!(
        parse(base(r#","ts_hls_cut":"idr_only""#))
            .expect("idr_only")
            .ts_hls_cut,
        TsHlsCutPolicy::IdrOnly
    );
    assert_eq!(
        parse(base(r#","ts_hls_cut":"any_rap""#))
            .expect("any_rap")
            .ts_hls_cut,
        TsHlsCutPolicy::AnyRap
    );
    for bad in ["bogus", "IdrOnly", "any-rap", ""] {
        let err = parse(base(&format!(r#","ts_hls_cut":"{bad}""#)))
            .expect_err("unknown value must be rejected");
        assert!(
            err.to_string().contains("unknown variant"),
            "rejection for {bad:?} must name the bad variant: {err}"
        );
    }
    assert_eq!(TsHlsCutPolicy::IdrOnly.name(), "idr_only");
    assert_eq!(TsHlsCutPolicy::AnyRap.to_string(), "any_rap");
}

async fn fmp4_first_segment(cut: TsHlsCutPolicy, tag: &str) -> (Vec<u8>, Vec<u8>) {
    let path = write_ts(tag);
    let (bind, listener) = bind_tcp();
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(config(bind, route(&path, vec![OutputKind::LlHls], cut)))
                .with_registry(SchemeRegistry::new())
                .with_prebound_media(listener),
        )
        .serve(),
    );
    let client = crate::support::http::client();
    let base = format!("http://{bind}/cam");
    let (body, uris) = playlist_with_segments(&client, &base, ".m4s").await;
    let init_uri = body
        .lines()
        .find_map(|l| l.strip_prefix("#EXT-X-MAP:URI=\""))
        .and_then(|r| r.split('"').next())
        .expect("playlist names an init segment")
        .to_owned();
    let init = get_bytes(&client, &format!("{base}/{init_uri}")).await;
    let segment = get_bytes(&client, &format!("{base}/{}", uris[0])).await;
    server.abort();
    let _ = std::fs::remove_file(&path);
    (init, segment)
}

#[tokio::test]
async fn fmp4_outputs_unchanged_by_policy() {
    let (init_idr, seg_idr) = fmp4_first_segment(TsHlsCutPolicy::IdrOnly, "fmp4-idr").await;
    let (init_any, seg_any) = fmp4_first_segment(TsHlsCutPolicy::AnyRap, "fmp4-any").await;
    assert_eq!(
        init_idr, init_any,
        "fMP4 init must not depend on ts_hls_cut"
    );
    assert_eq!(
        seg_idr, seg_any,
        "fMP4 segment must not depend on ts_hls_cut"
    );

    let mut whole = init_idr;
    whole.extend_from_slice(&seg_idr);
    let ir =
        test_harness::collect::media_from_mp4(&whole, test_harness::collect::CollectMode::Seekable)
            .expect("demux fMP4 segment");
    let video = ir
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, CodecConfig::Avc { .. }))
        .expect("fMP4 segment carries AVC video");
    assert!(
        !access_unit_is_idr(NalCodec::Avc, &video.samples[0].data),
        "fMP4 still opens on the first random-access point, which here is a non-IDR sync sample"
    );
}
