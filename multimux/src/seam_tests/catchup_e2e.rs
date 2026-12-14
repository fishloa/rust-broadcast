use std::time::Duration;

const WINDOW_SECS: f64 = 1.0;
const READY_DEADLINE: Duration = Duration::from_secs(30);

use crate::config::{Config, InputSpec, Route};
use crate::dvr::DvrConfig;
use crate::output::OutputKind;
use crate::registry::SchemeRegistry;
use crate::support::listener::bind_tcp;
use crate::support::shared_it::fixture_string;
use axum::http::StatusCode;
use broadcast_hls::MediaPlaylist;
use transmux::validate::{SegmentOrigin, Severity, validate_media_segment};

fn dvr_config(tmp: &std::path::Path) -> DvrConfig {
    DvrConfig::default()
        .with_enabled(true)
        .with_archive_root(tmp.to_string_lossy().to_string())
        .with_retention_periods(1)
        .with_retention_bytes(0)
        .with_period_duration_secs(1)
}

fn file_config(bind: std::net::SocketAddr, path: String, tmp: &std::path::Path) -> Config {
    Config::default()
        .with_bind(bind.to_string())
        .with_target_duration(Duration::from_millis(500))
        .with_part_target(Duration::from_millis(100))
        .with_window_segments(8)
        .with_routes(vec![Route {
            damage_policy: Default::default(),
            name: "cam".to_string(),
            input: InputSpec::File {
                path,
                loop_file: true,
            },
            outputs: vec![OutputKind::Catchup],
            dvr: dvr_config(tmp),
            ts_hls_cut: Default::default(),
            ts_hls_idr_fallback: Default::default(),
            declared_bandwidth_bps: None,
            audio_renditions: Vec::new(),
            audio_rendition_sources: Vec::new(),
            closed_caption_overrides: Vec::new(),
            audio_profiles: Vec::new(),
            subtitles: true,
        }])
}

async fn wait_for_archived_segment(root: &std::path::Path) {
    let dir = root.join("cam");
    let deadline = tokio::time::Instant::now() + READY_DEADLINE;
    loop {
        let archived = std::fs::read_dir(&dir).is_ok_and(|entries| {
            entries.filter_map(Result::ok).any(|entry| {
                let path = entry.path();
                let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                    return false;
                };
                path.extension().and_then(|ext| ext.to_str()) == Some("m3u8")
                    && std::fs::read_to_string(&path).is_ok_and(|text| text.contains("#EXTINF:"))
                    && [format!("{stem}.ts"), format!("{stem}.m4s")]
                        .iter()
                        .any(|media| {
                            std::fs::metadata(dir.join(media)).is_ok_and(|meta| meta.len() > 0)
                        })
            })
        });
        if archived {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no archived segment appeared in {}",
            dir.display()
        );
        tokio::task::yield_now().await;
    }
}

async fn get_playlist(client: &reqwest::Client, url: &str) -> String {
    let resp = client.get(url).send().await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "GET {url}");
    resp.text().await.unwrap()
}

#[tokio::test]
async fn catchup_output_end_to_end() {
    let tmp = test_fixtures::process::scratch_dir("catchup-e2e");

    let (bind_addr, bind_listener) = bind_tcp();
    let config = file_config(bind_addr, fixture_string("ts/h264-aac.ts"), &tmp);
    let server = tokio::spawn(
        crate::Server::new(
            crate::ServeRequest::new(config)
                .with_registry(SchemeRegistry::new())
                .with_prebound_media(bind_listener),
        )
        .serve(),
    );

    let client = crate::support::http::client();
    let playlist_url = format!("http://{bind_addr}/cam/catchup.m3u8");

    wait_for_archived_segment(&tmp).await;
    let body = get_playlist(&client, &playlist_url).await;
    assert!(body.contains("#EXTINF:"), "playlist: {body}");

    // Request a catch-up window and the full playlist back to back until both
    // share one live edge, then check the window is exactly the trailing run of
    // the full playlist whose span before the edge segment fits the window.
    let windowed_url = format!("{playlist_url}?window_secs=1");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let (full, windowed) = loop {
        assert!(
            tokio::time::Instant::now() < deadline,
            "full and windowed playlists never shared a live edge"
        );
        let full_text = get_playlist(&client, &playlist_url).await;
        let windowed_text = get_playlist(&client, &windowed_url).await;
        let full = MediaPlaylist::parse(&full_text, &test_harness::limits::hls())
            .expect("full catch-up playlist parses");
        let windowed = MediaPlaylist::parse(&windowed_text, &test_harness::limits::hls())
            .expect("windowed catch-up playlist parses");
        let same_edge =
            full.segments.last().map(|s| &s.uri) == windowed.segments.last().map(|s| &s.uri);
        if same_edge && full.segments.len() >= 3 {
            break (full, windowed);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let mut keep_from = full.segments.len() - 1;
    let mut span = 0.0_f64;
    for (i, segment) in full.segments[..keep_from].iter().enumerate().rev() {
        span += segment.duration.get();
        if span > WINDOW_SECS {
            break;
        }
        keep_from = i;
    }
    let expected: Vec<&str> = full.segments[keep_from..]
        .iter()
        .map(|s| s.uri.as_str())
        .collect();
    let got: Vec<&str> = windowed.segments.iter().map(|s| s.uri.as_str()).collect();
    assert_eq!(
        got, expected,
        "window_secs=1 must keep exactly the trailing 1 s of the archive"
    );
    assert!(
        got.len() < full.segments.len(),
        "the window must trim at least one segment: full={}",
        full.segments.len()
    );

    // Fetch every referenced segment: served and right container.
    for segment in &windowed.segments {
        let url = reqwest::Url::parse(&playlist_url)
            .and_then(|base| base.join(&segment.uri))
            .expect("segment URI resolves against the playlist URL");
        let resp = client.get(url.clone()).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "GET {url}");
        let bytes = resp.bytes().await.unwrap();
        assert!(!bytes.is_empty(), "empty segment {url}");
        let issues = validate_media_segment(
            &bytes,
            SegmentOrigin::FromIr,
            &test_harness::isobmff_limits(),
        );
        let errors: Vec<_> = issues
            .iter()
            .filter(|i| i.severity == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "{url}: {errors:?}");
    }

    // Request a window that has been evicted -> documented error status (404). With one
    // retained period, period 0 is evicted as soon as the archive rolls; period 1 itself is
    // evicted by period 2 a second later, so it is not a stable thing to wait for: poll period 0
    // itself until it answers 404.
    let vod0 = format!("http://{bind_addr}/cam/vod/p0.m3u8");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut status = client.get(&vod0).send().await.unwrap().status();
    while status != StatusCode::NOT_FOUND && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
        status = client.get(&vod0).send().await.unwrap().status();
    }
    assert_eq!(status, StatusCode::NOT_FOUND, "evicted period must be 404");

    server.abort();
}
