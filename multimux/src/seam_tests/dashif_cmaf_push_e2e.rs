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

/// The DASH-IF reference receiver (livesim2 `cmaf-ingest-receiver`) takes
/// the push named by CMAF extensions and writes each track's init and
/// segments, and its own MPD over them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn livesim2_cmaf_ingest_receiver_takes_the_push() {
    if !require_tool("cmaf-ingest-receiver", "-version", REQUIRE_EXTERNAL_TOOLS) {
        return;
    }
    let storage = test_fixtures::process::scratch_dir("livesim2-cmaf-ingest");
    let port = test_fixtures::process::free_tcp_port();
    let mut receiver =
        std::process::Command::new(test_fixtures::process::tool("cmaf-ingest-receiver"));
    receiver
        .args(["-port", &port.to_string(), "-prefix", "/upload", "-storage"])
        .arg(storage.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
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
    spec.naming = CmafPushNaming::Extensions;
    let (_, server) = serve(
        vec![file_route_pushing(spec)],
        crate::config::PreboundBinds::default(),
    );
    let channel = storage.path().join("chan");
    let deadline = tokio::time::Instant::now() + PUSH_WAIT;
    let found = loop {
        let video = std::fs::read_dir(&channel)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("video"))
            });
        if let Some(dir) = video {
            let files: Vec<String> = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            let segments = files
                .iter()
                .filter(|f| !f.starts_with("init") && f.ends_with(".cmfv"))
                .count();
            if files.iter().any(|f| f == "init.cmfv") && segments >= 2 {
                break Some(files);
            }
        }
        if tokio::time::Instant::now() > deadline {
            break None;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    server.abort();
    drop(receiver);
    let files = found.expect("livesim2 stored the video track's init and segments");
    assert!(channel.join("manifest.mpd").exists(), "{files:?}");
}
