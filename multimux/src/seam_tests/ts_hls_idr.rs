//! Apple HLS authoring conformance for the `ts_hls` output (issue #1425):
//! segments start on an IDR (spec 7.4) and AV1 is refused (no TS carriage in
//! RFC 8216bis §3.1); HEVC segments start on an IRAP.
//! The ingest is real: the committed `fixtures/ts/france2.ts` capture (real
//! H.264 whose GOPs open with an IDR at samples 0 and 48 and with non-IDR
//! sync samples at 20 and 65) is demuxed, looped with rebased timestamps,
//! re-muxed to a TS file and played through `InputSpec::File` into
//! `ServeRequest::with_prebound_media`; every segment is fetched back over a real HTTP
//! `GET` and demuxed to check which picture it starts on.

use crate::config::{Config, InputSpec, Route, TsHlsCutPolicy};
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
    min_segments: usize,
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
            if uris.len() >= min_segments {
                return (body, uris);
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "fewer than {min_segments} closed {suffix} segments within the hang guard"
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
    let (_, uris) = playlist_with_segments(&client, &base, ".ts", MIN_CLOSED_SEGMENTS).await;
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

#[tokio::test]
async fn hevc_program_on_ts_hls_segments_and_starts_on_irap() {
    const FOUR_K_DV: &str = "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.ts";
    let Some(hevc) = test_fixtures::require(FOUR_K_DV, "ts_hls_idr") else {
        eprintln!("SKIP hevc_program_on_ts_hls_segments_and_starts_on_irap: fixture absent");
        return;
    };
    let (media, media_listener) = bind_tcp();
    let cfg = config(
        media,
        route(&hevc, vec![OutputKind::TsHls], TsHlsCutPolicy::default()),
    );
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(cfg)
                .with_registry(SchemeRegistry::new())
                .with_prebound_media(media_listener),
        )
        .serve(),
    );

    let client = crate::support::http::client();
    let base = format!("http://{media}/cam");
    let (playlist, uris) = playlist_with_segments(&client, &base, ".ts", 1).await;
    assert!(
        playlist.contains("#EXT-X-TARGETDURATION"),
        "HEVC route published a playlist"
    );
    let master = get_text(&client, &format!("{base}/master.m3u8"))
        .await
        .expect("HEVC route published a master playlist");
    assert!(
        master.contains("CODECS=\"hvc1.2.4.L150.B0,"),
        "base HEVC codec, not a dvh1 codec: {master}"
    );
    assert!(
        master.contains("SUPPLEMENTAL-CODECS=\"dvh1.08.07/db4h\""),
        "Dolby Vision 8.4 is only a supplemental codec: {master}"
    );
    assert!(
        master.contains("VIDEO-RANGE=HLG"),
        "HLG base range: {master}"
    );
    let mut starts = Vec::new();
    for uri in &uris {
        let bytes = get_bytes(&client, &format!("{base}/{uri}")).await;
        let ir = test_harness::collect::media_from_ts(&bytes).expect("demux HEVC TS-HLS segment");
        let video = ir
            .tracks
            .iter()
            .find(|t| matches!(t.spec.config, CodecConfig::Hevc { .. }))
            .expect("served segment carries HEVC video");
        assert!(!video.samples.is_empty(), "served segment carries samples");
        starts.push(access_unit_is_idr(NalCodec::Hevc, &video.samples[0].data));
    }
    assert!(
        starts.iter().all(|irap| *irap),
        "every HEVC ts_hls segment must start on an IRAP, got {starts:?}"
    );
    server.abort();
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
    let (body, uris) = playlist_with_segments(&client, &base, ".m4s", MIN_CLOSED_SEGMENTS).await;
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
