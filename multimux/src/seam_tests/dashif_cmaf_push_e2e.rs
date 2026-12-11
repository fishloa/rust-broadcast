//! #4882: a `dashif_cmaf_push` output uploads a file route as CMAF tracks
//! to DASH-IF Interface-1 receivers: this crate's own `dashif_ingest` input
//! (which then serves it as LL-HLS), and the DASH-IF reference receiver
//! livesim2 `cmaf-ingest-receiver` when it is installed (skips loudly
//! otherwise; fails under `REQUIRE_EXTERNAL_TOOLS`).

use std::net::SocketAddr;
use std::time::Duration;

use test_fixtures::process::{REQUIRE_EXTERNAL_TOOLS, require_tool};

use crate::config::{CmafPushNaming, Config, DashifCmafPushSpec, InputSpec, Route};
use crate::dvr::DvrConfig;
use crate::output::OutputKind;
use crate::support::listener::bind_tcp;
use crate::support::shared_it::{fixture_string, poll_until_extinf};

const PUSH_WAIT: Duration = Duration::from_secs(60);
/// How many stored segments of each track are decoded.
const STORED_SEGMENTS: usize = 4;

fn route(name: &str, input: InputSpec, outputs: Vec<OutputKind>) -> Route {
    Route {
        damage_policy: Default::default(),
        name: name.to_string(),
        input,
        outputs,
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

fn file_route_pushing(spec: DashifCmafPushSpec) -> Route {
    route(
        "cam",
        InputSpec::File {
            path: fixture_string("ts/h264-aac.ts"),
            loop_file: true,
        },
        vec![OutputKind::LlHls, OutputKind::DashifCmafPush(spec)],
    )
}

fn serve(
    routes: Vec<Route>,
    prebound: crate::config::PreboundBinds,
) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let (bind_addr, bind_listener) = bind_tcp();
    let mut config = Config::default()
        .with_bind(bind_addr.to_string())
        .with_target_duration(Duration::from_millis(500))
        .with_part_target(Duration::from_millis(100))
        .with_window_segments(8)
        .with_hold_cold_playlist(false)
        .with_routes(routes);
    config.prebound = prebound;
    config.validate().expect("valid config");
    let server = tokio::spawn(async move {
        let _ = crate::Server::new(
            crate::ServeRequest::new(config)
                .with_registry(crate::registry::SchemeRegistry::new())
                .with_prebound_media(bind_listener),
        )
        .serve()
        .await;
    });
    (bind_addr, server)
}

/// Our own Interface-1 receiver takes the push and serves it as LL-HLS.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cmaf_push_feeds_our_interface1_receiver() {
    let (ingest_addr, ingest_listener) = bind_tcp();
    let mut prebound = crate::config::PreboundBinds::default();
    prebound.with_tcp(ingest_addr.to_string(), ingest_listener);
    let receiver = route(
        "relay",
        InputSpec::DashifIngest {
            listen: ingest_addr.to_string(),
            publishing_point: "/".into(),
            auth: None,
            max_object_bytes: None,
            body_timeout_secs: None,
        },
        vec![OutputKind::LlHls],
    );
    let sender = file_route_pushing(DashifCmafPushSpec::new(format!("http://{ingest_addr}/")));
    let (bind, server) = serve(vec![receiver, sender], prebound);
    let client = crate::support::http::client();
    let playlist = tokio::time::timeout(
        PUSH_WAIT,
        poll_until_extinf(&client, &format!("http://{bind}/relay/media.m3u8")),
    )
    .await
    .expect("the relay route serves the pushed tracks");
    assert!(playlist.contains("#EXTINF:"), "{playlist}");
    server.abort();
}

/// What livesim2 stored for one track: `init.cmf?` and the numbered
/// segments in order, or `None` until it holds the init and `segments` of
/// them.
fn stored_track(channel: &std::path::Path, media: &str, segments: usize) -> Option<Vec<u8>> {
    let dir = std::fs::read_dir(channel)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.is_dir()
                && p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with(media))
        })?;
    let mut numbered: Vec<(u64, std::path::PathBuf)> = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter_map(|p| {
            let number = p.file_stem()?.to_string_lossy().parse().ok()?;
            Some((number, p))
        })
        .collect();
    numbered.sort();
    let init = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.file_stem().is_some_and(|n| n == "init"))?;
    if numbered.len() < segments {
        return None;
    }
    let mut image = std::fs::read(init).ok()?;
    for (_, path) in &numbered[..segments] {
        image.extend(std::fs::read(path).ok()?);
    }
    Some(image)
}

/// Decode `image` with FFmpeg: no error, and at least `frames` frames.
fn assert_decodes(scratch: &std::path::Path, name: &str, image: &[u8], frames: usize) {
    use test_fixtures::process::{output_bounded, tool};
    let file = scratch.join(format!("{name}.mp4"));
    std::fs::write(&file, image).expect("write the stored track");
    let decode = output_bounded(
        std::process::Command::new(tool("ffmpeg"))
            .args(["-nostdin", "-v", "error", "-i"])
            .arg(&file)
            .args(["-f", "null", "-"]),
        PUSH_WAIT,
    )
    .expect("ffmpeg runs");
    assert!(decode.status.success(), "{name}: {decode:?}");
    assert_eq!(
        String::from_utf8_lossy(&decode.stderr),
        "",
        "{name}: FFmpeg reported errors"
    );
    let probe = output_bounded(
        std::process::Command::new(tool("ffprobe"))
            .args([
                "-v",
                "error",
                "-count_frames",
                "-show_entries",
                "stream=nb_read_frames",
                "-of",
                "csv=p=0",
            ])
            .arg(&file),
        PUSH_WAIT,
    )
    .expect("ffprobe runs");
    let count: usize = String::from_utf8_lossy(&probe.stdout)
        .trim()
        .trim_end_matches(',')
        .parse()
        .unwrap_or_else(|_| panic!("{name}: ffprobe said {probe:?}"));
    assert!(count >= frames, "{name}: {count} frames decoded");
}

/// Push a file route to livesim2 `cmaf-ingest-receiver` under `naming`:
/// it stores both tracks' init and segments, FFmpeg decodes what it stored
/// without an error, and its log has no error line.
async fn livesim2_takes_the_push(naming: CmafPushNaming) {
    if !require_tool("cmaf-ingest-receiver", "-version", REQUIRE_EXTERNAL_TOOLS)
        || !require_tool("ffmpeg", "-version", REQUIRE_EXTERNAL_TOOLS)
        || !require_tool("ffprobe", "-version", REQUIRE_EXTERNAL_TOOLS)
    {
        return;
    }
    let storage = test_fixtures::process::scratch_dir("livesim2-cmaf-ingest");
    let log_path = storage.path().join("receiver.log");
    let log = std::fs::File::create(&log_path).expect("receiver log");
    let port = test_fixtures::process::free_tcp_port();
    let mut receiver =
        std::process::Command::new(test_fixtures::process::tool("cmaf-ingest-receiver"));
    receiver
        .args(["-port", &port.to_string(), "-prefix", "/upload", "-storage"])
        .arg(storage.path())
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().expect("receiver log"))
        .stderr(log);
    let receiver = test_fixtures::process::KillOnDrop(receiver.spawn().expect("receiver starts"));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_err()
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "receiver never listened"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut spec = DashifCmafPushSpec::new(format!("http://127.0.0.1:{port}/upload/chan/"));
    spec.naming = naming;
    let (_, server) = serve(
        vec![file_route_pushing(spec)],
        crate::config::PreboundBinds::default(),
    );
    let channel = storage.path().join("chan");
    let deadline = tokio::time::Instant::now() + PUSH_WAIT;
    let stored = loop {
        let tracks = (
            stored_track(&channel, "video", STORED_SEGMENTS),
            stored_track(&channel, "audio", STORED_SEGMENTS),
        );
        if let (Some(video), Some(audio)) = tracks {
            break Some((video, audio));
        }
        if tokio::time::Instant::now() > deadline {
            break None;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    server.abort();
    drop(receiver);
    let log = std::fs::read_to_string(&log_path).unwrap_or_default();
    let errors: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("ERROR") || line.contains("ERR "))
        .collect();
    assert!(
        errors.is_empty(),
        "livesim2 logged errors:\n{}",
        errors.join("\n")
    );
    let (video, audio) =
        stored.unwrap_or_else(|| panic!("livesim2 stored both tracks' init and segments:\n{log}"));
    assert!(channel.join("manifest.mpd").exists(), "livesim2's own MPD");
    assert_eq!(
        channel.join("received.mpd").exists(),
        naming == CmafPushNaming::Manifest,
        "the pushed manifest"
    );
    assert_decodes(storage.path(), "video", &video, STORED_SEGMENTS);
    assert_decodes(storage.path(), "audio", &audio, STORED_SEGMENTS);
}

/// The DASH-IF reference receiver takes the default naming: the manifest
/// first, then each object as `<track>/<segment>.cmf?`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn livesim2_cmaf_ingest_receiver_takes_the_manifest_naming() {
    livesim2_takes_the_push(CmafPushNaming::Manifest).await;
}

/// The DASH-IF reference receiver takes the push named by `Streams()`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn livesim2_cmaf_ingest_receiver_takes_the_streams_naming() {
    livesim2_takes_the_push(CmafPushNaming::Streams).await;
}
