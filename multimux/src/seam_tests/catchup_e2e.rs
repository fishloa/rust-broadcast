use std::time::Duration;

const WINDOW_SECS: f64 = 1.0;
const READY_DEADLINE: Duration = Duration::from_secs(30);
const MIN_FULL_SEGMENTS: usize = 3;
const PERIOD_SECS: u64 = 5;
const EVICTING_PERIOD: u32 = 2;
const RETAINED_PERIODS: usize = 2;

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
        .with_retention_periods(RETAINED_PERIODS)
        .with_retention_bytes(0)
        .with_period_duration_secs(PERIOD_SECS)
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

async fn wait_for_evicting_period(root: &std::path::Path) {
    let dir = root.join("cam");
    let deadline = tokio::time::Instant::now() + READY_DEADLINE;
    loop {
        let ready = std::fs::read_to_string(dir.join(format!("p{EVICTING_PERIOD}.m3u8")))
            .is_ok_and(|text| text.contains("#EXTINF:"));
        if ready {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "period {EVICTING_PERIOD} never appeared in {}",
            dir.display()
        );
        tokio::task::yield_now().await;
    }
}

async fn wait_for_source_stop() {
    let deadline = tokio::time::Instant::now() + READY_DEADLINE;
    while !crate::source::file_reader::test_stop_complete() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the file source never finished its DVR flush"
        );
        tokio::task::yield_now().await;
    }
}

async fn wait_for_closed_archive(root: &std::path::Path) {
    let dir = root.join("cam");
    let deadline = tokio::time::Instant::now() + READY_DEADLINE;
    loop {
        let closed = std::fs::read_dir(&dir).is_ok_and(|entries| {
            entries.filter_map(Result::ok).any(|entry| {
                let path = entry.path();
                let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                    return false;
                };
                let Some(text) = (path.extension().and_then(|ext| ext.to_str()) == Some("m3u8"))
                    .then(|| std::fs::read_to_string(&path).ok())
                    .flatten()
                else {
                    return false;
                };
                text.contains("#EXT-X-ENDLIST")
                    && text.matches("#EXTINF:").count() >= MIN_FULL_SEGMENTS
                    && [format!("{stem}.ts"), format!("{stem}.m4s")]
                        .iter()
                        .any(|media| {
                            std::fs::metadata(dir.join(media)).is_ok_and(|meta| meta.len() > 0)
                        })
            })
        });
        if closed {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no closed archive with {MIN_FULL_SEGMENTS} segments appeared in {}",
            dir.display()
        );
        tokio::task::yield_now().await;
    }
}

async fn get_playlist(client: &reqwest::Client, url: &str) -> String {
    let resp = client.get(url).send().await.unwrap();
    let status = resp.status();
    let text = resp.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "GET {url}: {text}");
    text
}

#[tokio::test]
async fn catchup_output_end_to_end() {
    let tmp = test_fixtures::process::scratch_dir("catchup-e2e");

    let (bind_addr, bind_listener) = bind_tcp();
    let fixture = tmp.join("source.ts");
    std::fs::copy(fixture_string("ts/h264-aac.ts"), &fixture).expect("fixture copy");
    let fixture = fixture.to_string_lossy().into_owned();
    let config = file_config(bind_addr, fixture.clone(), &tmp);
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

    wait_for_evicting_period(&tmp).await;
    crate::source::file_reader::test_stop_file_source(&fixture);
    wait_for_source_stop().await;
    wait_for_closed_archive(&tmp).await;
    crate::source::file_reader::test_clear_stop_file_source();
    let body = get_playlist(&client, &playlist_url).await;
    assert!(body.contains("#EXTINF:"), "playlist: {body}");

    let windowed_url = format!("{playlist_url}?window_secs=1");
    let full_text = get_playlist(&client, &playlist_url).await;
    let windowed_text = get_playlist(&client, &windowed_url).await;
    let full = MediaPlaylist::parse(&full_text, &test_harness::limits::hls())
        .expect("full catch-up playlist parses");
    let windowed = MediaPlaylist::parse(&windowed_text, &test_harness::limits::hls())
        .expect("windowed catch-up playlist parses");
    assert!(
        full.segments.len() >= MIN_FULL_SEGMENTS,
        "full playlist has {} segments, need at least {MIN_FULL_SEGMENTS}",
        full.segments.len()
    );
    assert_eq!(
        full.segments.last().map(|s| s.uri.as_str()),
        windowed.segments.last().map(|s| s.uri.as_str()),
        "full and windowed playlists must share a live edge"
    );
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

fn listed_addresses(playlist_url: &str, text: &str) -> Vec<reqwest::Url> {
    let playlist = MediaPlaylist::parse(text, &test_harness::limits::hls())
        .unwrap_or_else(|e| panic!("{playlist_url}: {e}\n{text}"));
    let base = reqwest::Url::parse(playlist_url).expect("playlist URL");
    let maps = text
        .lines()
        .filter_map(|line| line.strip_prefix("#EXT-X-MAP:URI=\"")?.split('"').next());
    let mut addresses: Vec<reqwest::Url> = playlist
        .segments
        .iter()
        .map(|segment| segment.uri.as_str())
        .chain(maps)
        .map(|uri| base.join(uri).expect("address"))
        .collect();
    addresses.sort();
    addresses.dedup();
    addresses
}

/// Fetches every address the playlist lists, segments and inits. An address
/// may stop answering only once the playlist has stopped listing it.
async fn every_address_answers(client: &reqwest::Client, playlist_url: &str) -> usize {
    let addresses = listed_addresses(playlist_url, &get_playlist(client, playlist_url).await);
    assert!(addresses.iter().any(|a| a.path().contains("init-")));
    for address in &addresses {
        let resp = client.get(address.clone()).send().await.unwrap();
        if resp.status() != StatusCode::OK {
            let again = client.get(playlist_url).send().await.unwrap();
            let listed = again.status() == StatusCode::OK
                && listed_addresses(playlist_url, &again.text().await.unwrap()).contains(address);
            assert!(!listed, "{playlist_url} lists {address}: {}", resp.status());
            continue;
        }
        assert!(!resp.bytes().await.unwrap().is_empty(), "{address}");
    }
    addresses.len()
}

async fn wait_for_period(root: &std::path::Path, period: usize) {
    let playlist = root.join("cam").join(format!("p{period}.m3u8"));
    let deadline = tokio::time::Instant::now() + READY_DEADLINE;
    while !std::fs::read_to_string(&playlist).is_ok_and(|text| text.contains("#EXTINF:")) {
        assert!(tokio::time::Instant::now() < deadline, "no {playlist:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn every_catchup_playlist_answers(
    client: &reqwest::Client,
    stream: &str,
    periods: impl Iterator<Item = usize>,
) {
    for name in ["catchup.m3u8", "catchup.m3u8?window_secs=2"] {
        every_address_answers(client, &format!("{stream}/{name}")).await;
    }
    for period in periods {
        let listed = every_address_answers(client, &format!("{stream}/vod/p{period}.m3u8")).await;
        assert!(listed > 1, "period {period} lists {listed} addresses");
    }
}

fn start(tmp: &std::path::Path) -> (String, tokio::task::JoinHandle<crate::Result<()>>) {
    let (bind, listener) = bind_tcp();
    let config = file_config(bind, fixture_string("ts/h264-aac.ts"), tmp);
    let request = crate::ServeRequest::new(config)
        .with_registry(SchemeRegistry::new())
        .with_prebound_media(listener);
    let server = tokio::spawn(crate::Server::new(request).serve());
    (format!("http://{bind}/cam"), server)
}

/// #5276: `/vod/pN.m3u8` lies one level below the segments it lists, and its
/// addresses did not say so. Fetched as a player does, against the address of
/// the playlist: while a period records, after it closed, after the oldest was
/// pruned and after a restart.
#[tokio::test]
async fn every_address_a_catch_up_playlist_lists_answers() {
    let tmp = test_fixtures::process::scratch_dir("catchup-addresses");
    let client = crate::support::http::client();
    let (stream, server) = start(&tmp);

    wait_for_period(&tmp, 0).await;
    every_catchup_playlist_answers(&client, &stream, 0..1).await;
    wait_for_period(&tmp, 1).await;
    every_catchup_playlist_answers(&client, &stream, 0..2).await;
    wait_for_period(&tmp, 3).await;
    every_catchup_playlist_answers(&client, &stream, 2..4).await;
    let pruned_url = format!("{stream}/vod/p0.m3u8");
    let deadline = tokio::time::Instant::now() + READY_DEADLINE;
    let mut status = client.get(&pruned_url).send().await.unwrap().status();
    while status != StatusCode::NOT_FOUND && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
        status = client.get(&pruned_url).send().await.unwrap().status();
    }
    assert_eq!(status, StatusCode::NOT_FOUND, "the oldest period is pruned");

    server.abort();
    let _ = server.await;
    let (stream, server) = start(&tmp);
    let newest = std::fs::read_dir(tmp.join("cam"))
        .expect("archive")
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            name.strip_prefix('p')?.strip_suffix(".m3u8")?.parse().ok()
        })
        .max()
        .unwrap_or(0usize);
    wait_for_period(&tmp, newest + 1).await;
    every_catchup_playlist_answers(&client, &stream, newest..newest + 2).await;
    server.abort();
}
