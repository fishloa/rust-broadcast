//! DASH-IF Live Media Ingest Interface-2 through `crate::Server` (#4538):
//! the `dashif_interface2` input answers every request with the engine's
//! status and serves what it holds; FFmpeg 8 pushes DASH and HLS to it and
//! ffprobe reads the result back from it; and a `dashif_push` output uploads
//! a file route to it. ffprobe and FFmpeg share no code with this
//! workspace.
//!
//! The FFmpeg and ffprobe parts skip loudly without the tools and fail under
//! `REQUIRE_EXTERNAL_TOOLS`.

use std::net::SocketAddr;
use std::process::Command;
use std::time::Duration;

use reqwest::StatusCode;
use test_fixtures::process::{REQUIRE_EXTERNAL_TOOLS, output_bounded, require_tool};

use crate::config::{Config, InputSpec, Interface2StoreFull, OutputAuthSpec, Route};
use crate::dvr::DvrConfig;
use crate::output::OutputKind;
use crate::support::listener::bind_tcp;
use crate::support::shared_it::fixture_string;

const FFMPEG_DEADLINE: Duration = Duration::from_secs(90);
const PROBE_DEADLINE: Duration = Duration::from_secs(30);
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

fn receiver_input(listen: SocketAddr, auth: Option<OutputAuthSpec>) -> InputSpec {
    InputSpec::DashifInterface2 {
        listen: listen.to_string(),
        publishing_point: "/live".into(),
        auth,
        max_object_bytes: Some(1 << 20),
        max_stored_objects: None,
        max_stored_bytes: None,
        on_full: Interface2StoreFull::EvictOldestMedia,
        body_timeout_secs: None,
    }
}

struct Rig {
    base: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// A server with the receiver route `store` and, beside it, `extra` routes.
fn start(auth: Option<OutputAuthSpec>, extra: impl FnOnce(SocketAddr) -> Vec<Route>) -> Rig {
    let (bind_addr, bind_listener) = bind_tcp();
    let (ingest_addr, ingest_listener) = bind_tcp();
    let mut prebound = crate::config::PreboundBinds::default();
    prebound.with_tcp(ingest_addr.to_string(), ingest_listener);
    let mut routes = vec![route(
        "store",
        receiver_input(ingest_addr, auth),
        Vec::new(),
    )];
    routes.extend(extra(ingest_addr));
    let mut config = Config::default()
        .with_bind(bind_addr.to_string())
        .with_target_duration(Duration::from_millis(500))
        .with_part_target(Duration::from_millis(100))
        .with_window_segments(8)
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
    Rig {
        base: format!("http://{ingest_addr}"),
        client: crate::support::http::client(),
        server,
    }
}

impl Rig {
    async fn send(&self, method: reqwest::Method, path: &str, body: &[u8]) -> reqwest::Response {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            match self
                .client
                .request(method.clone(), format!("{}{path}", self.base))
                .body(body.to_vec())
                .send()
                .await
            {
                Ok(r) => return r,
                Err(e) if e.is_connect() && tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(e) => panic!("{method} {path}: {e}"),
            }
        }
    }
}

#[tokio::test]
async fn the_receiver_route_answers_with_the_engines_statuses_and_serves_what_it_holds() {
    let rig = start(None, |_| Vec::new());
    let put = rig.send(reqwest::Method::PUT, "/live/a.m4s", b"seg").await;
    assert_eq!(put.status(), StatusCode::OK);
    let get = rig.send(reqwest::Method::GET, "/live/a.m4s", b"").await;
    assert_eq!(get.status(), StatusCode::OK);
    assert_eq!(get.headers()["content-type"], "video/iso.segment");
    assert_eq!(get.bytes().await.unwrap().as_ref(), b"seg");
    let head = rig.send(reqwest::Method::HEAD, "/live/a.m4s", b"").await;
    assert_eq!(head.status(), StatusCode::OK);
    assert_eq!(head.headers()["content-length"], "3");

    let post = rig.send(reqwest::Method::POST, "/live/a.m4s", b"new").await;
    assert_eq!(post.status(), StatusCode::OK);
    let get = rig.send(reqwest::Method::GET, "/live/a.m4s", b"").await;
    assert_eq!(get.bytes().await.unwrap().as_ref(), b"new");

    let outside = rig.send(reqwest::Method::PUT, "/other/a.m4s", b"x").await;
    assert_eq!(outside.status(), StatusCode::FORBIDDEN);
    let patch = rig.send(reqwest::Method::PATCH, "/live/a.m4s", b"x").await;
    assert_eq!(patch.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(patch.headers()["allow"], "PUT, POST, DELETE, GET, HEAD");
    let webm = rig.send(reqwest::Method::PUT, "/live/a.webm", b"x").await;
    assert_eq!(webm.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let typed = rig
        .client
        .put(format!("{}/live/b.m4s", rig.base))
        .header("content-type", "audio/mp4")
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(typed.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let big = rig
        .send(
            reqwest::Method::PUT,
            "/live/big.m4s",
            &vec![0; (1 << 20) + 1],
        )
        .await;
    assert_eq!(big.status(), StatusCode::BAD_REQUEST);

    let delete = rig.send(reqwest::Method::DELETE, "/live/a.m4s", b"").await;
    assert_eq!(delete.status(), StatusCode::OK);
    let gone = rig.send(reqwest::Method::GET, "/live/a.m4s", b"").await;
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn auth_guards_the_writes_and_leaves_reads_open() {
    let spec = OutputAuthSpec::Basic {
        username: "u".into(),
        password: "p".into(),
    };
    let rig = start(Some(spec), |_| Vec::new());
    let anonymous = rig.send(reqwest::Method::PUT, "/live/a.m4s", b"x").await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    let signed = rig
        .client
        .put(format!("{}/live/a.m4s", rig.base))
        .basic_auth("u", Some("p"))
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(signed.status(), StatusCode::OK);
    let read = rig.send(reqwest::Method::GET, "/live/a.m4s", b"").await;
    assert_eq!(read.status(), StatusCode::OK);
    let delete = rig.send(reqwest::Method::DELETE, "/live/a.m4s", b"").await;
    assert_eq!(delete.status(), StatusCode::UNAUTHORIZED);
}

fn ffmpeg_push(url: &str, format_args: &[&str]) -> Command {
    let mut cmd = Command::new(test_fixtures::process::tool("ffmpeg"));
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"])
        .args(["-f", "lavfi", "-i", "testsrc2=size=320x240:rate=25"])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000"])
        .args(["-t", "6", "-c:v", "libx264", "-preset", "ultrafast"])
        .args([
            "-g",
            "50",
            "-keyint_min",
            "50",
            "-sc_threshold",
            "0",
            "-c:a",
            "aac",
        ])
        .args(format_args)
        .args(["-method", "PUT", "-http_persistent", "1"])
        .arg(url);
    cmd
}

fn ffprobe_codecs(program: std::ffi::OsString, url: &str) -> Vec<String> {
    let mut cmd = Command::new(program);
    cmd.args(["-v", "error", "-show_entries", "stream=codec_name"])
        .args(["-of", "csv=p=0"])
        .arg(url);
    let out = output_bounded(&mut cmd, PROBE_DEADLINE).expect("ffprobe runs");
    assert!(
        out.status.success(),
        "ffprobe {url}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut codecs: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim().trim_end_matches(',').to_owned())
        .filter(|l| !l.is_empty())
        .collect();
    codecs.sort();
    codecs.dedup();
    codecs
}

async fn run_blocking(mut cmd: Command, what: &'static str) {
    let out = tokio::task::spawn_blocking(move || output_bounded(&mut cmd, FFMPEG_DEADLINE))
        .await
        .expect("join")
        .expect("ffmpeg runs");
    assert!(
        out.status.success(),
        "{what}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ffmpeg_pushes_hls_over_interface2_and_ffprobe_reads_it_back() {
    if !require_tool("ffmpeg", "-version", REQUIRE_EXTERNAL_TOOLS)
        || !require_tool("ffprobe", "-version", REQUIRE_EXTERNAL_TOOLS)
    {
        return;
    }
    let rig = start(None, |_| Vec::new());
    let _ = rig.send(reqwest::Method::GET, "/live/warm.m4s", b"").await;
    let playlist = format!("{}/live/index.m3u8", rig.base);
    let cmd = ffmpeg_push(
        &playlist,
        &[
            "-f",
            "hls",
            "-hls_time",
            "2",
            "-hls_segment_type",
            "fmp4",
            "-hls_list_size",
            "5",
        ],
    );
    run_blocking(cmd, "ffmpeg hls push").await;
    let text = rig
        .send(reqwest::Method::GET, "/live/index.m3u8", b"")
        .await
        .text()
        .await
        .unwrap();
    assert!(text.contains("#EXT-X-MAP:URI=\"init.mp4\""), "{text}");
    assert!(text.matches("#EXTINF:").count() >= 2, "{text}");
    let probe = tokio::task::spawn_blocking(move || {
        ffprobe_codecs(test_fixtures::process::tool("ffprobe"), &playlist)
    })
    .await
    .unwrap();
    assert_eq!(probe, ["aac", "h264"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ffmpeg_pushes_dash_over_interface2_and_ffprobe_reads_it_back() {
    if !require_tool("ffmpeg", "-version", REQUIRE_EXTERNAL_TOOLS) {
        return;
    }
    let Some(ffprobe) = test_fixtures::process::require_capability(
        test_fixtures::process::ffprobe_dash(),
        REQUIRE_EXTERNAL_TOOLS,
    ) else {
        return;
    };
    let rig = start(None, |_| Vec::new());
    let _ = rig.send(reqwest::Method::GET, "/live/warm.m4s", b"").await;
    let mpd = format!("{}/live/manifest.mpd", rig.base);
    let cmd = ffmpeg_push(
        &mpd,
        &[
            "-f",
            "dash",
            "-streaming",
            "1",
            "-ldash",
            "1",
            "-seg_duration",
            "2",
            "-use_template",
            "1",
            "-use_timeline",
            "0",
            "-remove_at_exit",
            "0",
        ],
    );
    run_blocking(cmd, "ffmpeg dash push").await;
    let text = rig
        .send(reqwest::Method::GET, "/live/manifest.mpd", b"")
        .await
        .text()
        .await
        .unwrap();
    assert!(text.contains("<MPD"), "{text}");
    let init = rig
        .send(reqwest::Method::GET, "/live/init-stream0.m4s", b"")
        .await;
    assert_eq!(init.status(), StatusCode::OK);
    let probe = tokio::task::spawn_blocking(move || ffprobe_codecs(ffprobe, &mpd))
        .await
        .unwrap();
    assert_eq!(probe, ["aac", "h264"]);
}

/// A file route with a `dashif_push` output uploads to this server's own
/// receiver route: the playlist lists at least two segments, every object it
/// names is held, and ffprobe reads the uploaded presentation back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dashif_push_output_uploads_the_route_to_the_receiver() {
    let started = jiff::Timestamp::now().as_second();
    let rig = start(None, |ingest| {
        vec![route(
            "cam",
            InputSpec::File {
                path: fixture_string("ts/h264-aac.ts"),
                loop_file: true,
            },
            vec![
                OutputKind::LlHls,
                OutputKind::DashifPush {
                    url: format!("http://{ingest}/live/cam"),
                    playlist_name: None,
                    delete_after_secs: None,
                },
            ],
        )]
    });
    let deadline = tokio::time::Instant::now() + PUSH_WAIT;
    let (session, text) = loop {
        let mut found = None;
        for secs in started..=jiff::Timestamp::now().as_second() {
            let path = format!("/live/cam/{secs}/media.m3u8");
            let r = rig.send(reqwest::Method::GET, &path, b"").await;
            if r.status() == StatusCode::OK {
                let text = r.text().await.unwrap();
                if text.matches("#EXTINF:").count() >= 2 {
                    found = Some((format!("/live/cam/{secs}/"), text));
                }
            }
        }
        if let Some(found) = found {
            break found;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no pushed playlist with two segments"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    let names: Vec<&str> = text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .collect();
    assert!(text.contains("#EXT-X-MAP:URI=\"init-0.init\""), "{text}");
    for name in names.iter().copied().chain(["init-0.init"]) {
        let r = rig
            .send(reqwest::Method::GET, &format!("{session}{name}"), b"")
            .await;
        assert_eq!(r.status(), StatusCode::OK, "{name}");
    }
    if !require_tool("ffprobe", "-version", REQUIRE_EXTERNAL_TOOLS) {
        return;
    }
    let url = format!("{}{session}media.m3u8", rig.base);
    let probe = tokio::task::spawn_blocking(move || {
        ffprobe_codecs(test_fixtures::process::tool("ffprobe"), &url)
    })
    .await
    .unwrap();
    assert!(probe.contains(&"h264".to_owned()), "{probe:?}");
}
