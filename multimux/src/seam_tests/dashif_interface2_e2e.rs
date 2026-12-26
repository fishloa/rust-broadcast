//! DASH-IF Live Media Ingest Interface-2 through `crate::Server` (#4538):
//! the `dashif_interface2` input answers every request with the engine's
//! status and serves what it holds; FFmpeg 8 pushes DASH and HLS to it and
//! ffprobe reads the result back from it; and a `dashif_push` output uploads
//! a file route to it. ffprobe and FFmpeg share no code with this
//! workspace.
//!
//! The FFmpeg and ffprobe parts skip loudly without the tools and fail under
//! `REQUIRE_EXTERNAL_TOOLS`; `tools/run-oracles.sh` runs them with it set
//! (suite `multimux-interface2`). The DASH read-back needs an ffprobe with the
//! `dash` demuxer: `RUST_BROADCAST_FFPROBE_DASH` names one when the ffprobe on
//! `PATH` lacks it.

use std::net::SocketAddr;
use std::process::Command;
use std::time::Duration;

use reqwest::StatusCode;
use test_fixtures::process::{REQUIRE_EXTERNAL_TOOLS, output_bounded, require_tool, spawn_group};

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
        max_in_flight_bytes: None,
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
    start_with(auth, extra, |_| {})
}

/// [`start`] with a last change to the config.
fn start_with(
    auth: Option<OutputAuthSpec>,
    extra: impl FnOnce(SocketAddr) -> Vec<Route>,
    tweak: impl FnOnce(&mut Config),
) -> Rig {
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
    tweak(&mut config);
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
async fn a_body_over_the_limit_is_400_whether_it_is_compressed_or_streamed() {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;
    let rig = start(None, |_| Vec::new());
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&vec![0u8; 4 << 20]).unwrap();
    let bomb = encoder.finish().unwrap();
    assert!(bomb.len() < 1 << 20, "the bomb itself is under the limit");
    let compressed = rig
        .client
        .put(format!("{}/live/bomb.m4s", rig.base))
        .header("content-encoding", "gzip")
        .body(bomb)
        .send()
        .await
        .unwrap();
    assert_eq!(compressed.status(), StatusCode::BAD_REQUEST);
    let chunks = (0..5).map(|_| Ok::<_, std::io::Error>(vec![0u8; 1 << 19]));
    let streamed = rig
        .client
        .put(format!("{}/live/stream.m4s", rig.base))
        .body(reqwest::Body::wrap_stream(futures_util::stream::iter(
            chunks,
        )))
        .send()
        .await
        .unwrap();
    assert_eq!(streamed.status(), StatusCode::BAD_REQUEST);
    let torn = rig
        .client
        .put(format!("{}/live/torn.m4s", rig.base))
        .header("content-encoding", "gzip")
        .body(b"not gzip at all".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(torn.status(), StatusCode::BAD_REQUEST);
    let ok = rig
        .send(reqwest::Method::PUT, "/live/fine.m4s", b"seg")
        .await;
    assert_eq!(ok.status(), StatusCode::OK, "the route is not poisoned");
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
                OutputKind::DashifPush(crate::config::DashifPushSpec::new(format!(
                    "http://{ingest}/live/cam"
                ))),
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

/// Review M4: every answer carries `X-Content-Type-Options: nosniff`, and a
/// `.ts` is served as `video/mp2t`.
#[tokio::test]
async fn review_m4_reads_carry_nosniff_and_a_fixed_type() {
    let rig = start(None, |_| Vec::new());
    rig.send(reqwest::Method::PUT, "/live/x.ts", b"G").await;
    let get = rig.send(reqwest::Method::GET, "/live/x.ts", b"").await;
    assert_eq!(get.headers()["x-content-type-options"], "nosniff");
    assert_eq!(get.headers()["content-type"], "video/mp2t");
    let html = rig
        .client
        .put(format!("{}/live/y.ts", rig.base))
        .header("content-type", "text/html")
        .body("<script>")
        .send()
        .await
        .unwrap();
    assert_eq!(html.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

/// Review M7: wrong write credentials are 403 (DASH-IF ingest §5.3 item 4);
/// a request with none is still challenged (RFC 9110 §15.5.2), so a client
/// can learn the scheme.
#[tokio::test]
async fn review_m7_wrong_write_credentials_are_403() {
    let spec = OutputAuthSpec::Basic {
        username: "u".into(),
        password: "p".into(),
    };
    let rig = start(Some(spec), |_| Vec::new());
    let none = rig.send(reqwest::Method::PUT, "/live/a.m4s", b"x").await;
    assert_eq!(none.status(), StatusCode::UNAUTHORIZED);
    assert!(none.headers().contains_key("www-authenticate"));
    let wrong = rig
        .client
        .put(format!("{}/live/a.m4s", rig.base))
        .basic_auth("u", Some("wrong"))
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::FORBIDDEN);
}

/// Owner decision on review m8: reads go through the route's output auth,
/// like every other multimux output (key files included).
#[tokio::test]
async fn review_m8_reads_go_through_the_output_auth() {
    let rig = start_with(
        None,
        |_| Vec::new(),
        |config| {
            config.output_auth = Some(OutputAuthSpec::Bearer {
                token: "viewer".into(),
            });
        },
    );
    let put = rig
        .send(reqwest::Method::PUT, "/live/k.key", b"0123456789abcdef")
        .await;
    assert_eq!(put.status(), StatusCode::OK);
    let anonymous = rig.send(reqwest::Method::GET, "/live/k.key", b"").await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    let viewer = rig
        .client
        .get(format!("{}/live/k.key", rig.base))
        .bearer_auth("viewer")
        .send()
        .await
        .unwrap();
    assert_eq!(viewer.status(), StatusCode::OK);
}

/// Review m6: a body that stalls past its deadline is 400 (§5.3 item 5e),
/// not 408.
#[tokio::test]
async fn review_m6_a_stalled_body_is_400() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let rig = start_with(
        None,
        |_| Vec::new(),
        |config| {
            if let InputSpec::DashifInterface2 {
                body_timeout_secs, ..
            } = &mut config.routes[0].input
            {
                *body_timeout_secs = Some(0.3);
            }
        },
    );
    let _ = rig.send(reqwest::Method::GET, "/live/warm.m4s", b"").await;
    let addr = rig.base.trim_start_matches("http://").to_owned();
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(b"PUT /live/a.m4s HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nabcd\r\n")
        .await
        .unwrap();
    let mut answer = vec![0; 64];
    let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut answer))
        .await
        .expect("answered")
        .unwrap();
    let head = String::from_utf8_lossy(&answer[..n]).into_owned();
    assert!(head.starts_with("HTTP/1.1 400"), "{head}");
}

/// Review m10: a store refusal after the body was read is answered with
/// its status.
#[tokio::test]
async fn review_m10_a_full_store_answers_507_after_the_body() {
    let rig = start_with(
        None,
        |_| Vec::new(),
        |config| {
            if let InputSpec::DashifInterface2 {
                max_stored_objects,
                on_full,
                ..
            } = &mut config.routes[0].input
            {
                *max_stored_objects = Some(1);
                *on_full = Interface2StoreFull::Refuse;
            }
        },
    );
    rig.send(reqwest::Method::PUT, "/live/a.m4s", b"x").await;
    let second = rig.send(reqwest::Method::PUT, "/live/b.m4s", b"x").await;
    assert_eq!(second.status(), StatusCode::INSUFFICIENT_STORAGE);
}

/// Review m10: a chunked body over the cap is 400 without a
/// `Content-Length` to refuse it early.
#[tokio::test]
async fn review_m10_a_chunked_body_over_the_cap_is_400() {
    let rig = start(None, |_| Vec::new());
    let _ = rig.send(reqwest::Method::GET, "/live/warm.m4s", b"").await;
    let chunks = (0..17).map(|_| Ok::<_, std::io::Error>(bytes::Bytes::from(vec![0u8; 64 << 10])));
    let big = rig
        .client
        .put(format!("{}/live/big.m4s", rig.base))
        .body(reqwest::Body::wrap_stream(futures_util::stream::iter(
            chunks,
        )))
        .send()
        .await
        .unwrap();
    assert_eq!(big.status(), StatusCode::BAD_REQUEST);
}

/// Review M9: bodies in flight share one byte budget per route (the
/// Interface-1 listener's): a second upload past it is 503, and the budget
/// comes back when the first one ends.
#[tokio::test]
async fn review_m9_bodies_in_flight_share_one_budget() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    const HELD: usize = 48 << 10;
    let rig = start_with(
        None,
        |_| Vec::new(),
        |config| {
            if let InputSpec::DashifInterface2 {
                max_in_flight_bytes,
                ..
            } = &mut config.routes[0].input
            {
                *max_in_flight_bytes = Some(64 << 10);
            }
        },
    );
    let _ = rig.send(reqwest::Method::GET, "/live/warm.m4s", b"").await;
    let addr = rig.base.trim_start_matches("http://").to_owned();
    let mut first = tokio::net::TcpStream::connect(addr).await.unwrap();
    first
        .write_all(
            format!("PUT /live/a.m4s HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n{HELD:x}\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    first.write_all(&vec![0u8; HELD]).await.unwrap();
    first.write_all(b"\r\n").await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let refused = loop {
        let second = rig
            .send(reqwest::Method::PUT, "/live/b.m4s", &vec![0u8; HELD])
            .await;
        if second.status() == StatusCode::SERVICE_UNAVAILABLE
            || tokio::time::Instant::now() > deadline
        {
            break second;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(refused.headers()["retry-after"], "1");
    first.write_all(b"0\r\n\r\n").await.unwrap();
    let mut answer = vec![0; 32];
    let n = first.read(&mut answer).await.unwrap();
    assert!(String::from_utf8_lossy(&answer[..n]).starts_with("HTTP/1.1 200"));
    let third = rig
        .send(reqwest::Method::PUT, "/live/c.m4s", &vec![0u8; HELD])
        .await;
    assert_eq!(third.status(), StatusCode::OK);
}

/// Review M7: a `dashif_push` output answers its receiver's challenge with
/// the configured `auth` and uploads behind it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_m7_push_answers_the_receivers_challenge() {
    let started = jiff::Timestamp::now().as_second();
    let spec = OutputAuthSpec::Basic {
        username: "enc".into(),
        password: "pw".into(),
    };
    let rig = start(Some(spec), |ingest| {
        let mut push = crate::config::DashifPushSpec::new(format!("http://{ingest}/live/cam"));
        push.auth = Some(crate::config::AuthSpec::Password {
            username: "enc".into(),
            password: "pw".into(),
        });
        vec![route(
            "cam",
            InputSpec::File {
                path: fixture_string("ts/h264-aac.ts"),
                loop_file: true,
            },
            vec![OutputKind::LlHls, OutputKind::DashifPush(push)],
        )]
    });
    let deadline = tokio::time::Instant::now() + PUSH_WAIT;
    loop {
        let mut found = false;
        for secs in started..=jiff::Timestamp::now().as_second() {
            let r = rig
                .send(
                    reqwest::Method::GET,
                    &format!("/live/cam/{secs}/media.m3u8"),
                    b"",
                )
                .await;
            found |= r.status() == StatusCode::OK;
        }
        if found {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "nothing pushed behind auth"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// A receiver standing in for a misbehaving one: the first request fails
/// with 500, the second is redirected to `/alt/...`, the third stalls past
/// its upload deadline; every later one is stored.
/// One request a stand-in receiver saw: method, path, body.
type Seen = (String, String, Vec<u8>);

#[derive(Clone, Default)]
struct Flaky {
    seen: std::sync::Arc<parking_lot::Mutex<Vec<Seen>>>,
}

async fn flaky(
    axum::extract::State(state): axum::extract::State<Flaky>,
    req: axum::extract::Request,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let method = req.method().to_string();
    let path = req.uri().path().to_owned();
    let body = axum::body::to_bytes(req.into_body(), 1 << 20)
        .await
        .unwrap_or_default()
        .to_vec();
    let n = {
        let mut seen = state.seen.lock();
        seen.push((method, path.clone(), body));
        seen.len()
    };
    match n {
        1 => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        2 => (
            StatusCode::TEMPORARY_REDIRECT,
            [("location", format!("/alt{path}"))],
        )
            .into_response(),
        3 => {
            tokio::time::sleep(Duration::from_secs(2)).await;
            StatusCode::OK.into_response()
        }
        _ => StatusCode::OK.into_response(),
    }
}

fn publish(trunk: &std::sync::Arc<media_plane::trunk::Trunk>, count: u32) {
    publish_range(trunk, 1..=count);
}

fn publish_range(
    trunk: &std::sync::Arc<media_plane::trunk::Trunk>,
    seqs: std::ops::RangeInclusive<u32>,
) {
    let writer = trunk.segment_writer().expect("segment writer");
    for seq in seqs {
        writer
            .publish_segment(media_plane::trunk::SegmentEntry::new(
                bytes::Bytes::from(vec![seq as u8; 16]),
                media_plane::ids::SegmentSeq::new(seq),
                Duration::from_millis(500),
                broadcast_core::stage::Instant::from_millis(u64::from(seq) * 500),
                false,
            ))
            .expect("published");
    }
}

/// Review m3 and m10: the push driver survives a 5xx, a redirect and an
/// upload that times out, names objects by their own names in the playlist,
/// and ends the stream with `EXT-X-ENDLIST` when it stops.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_m10_push_driver_failure_paths_and_end_of_stream() {
    let state = Flaky::default();
    let (addr, listener) = bind_tcp();
    let app = axum::Router::new()
        .fallback(flaky)
        .with_state(state.clone());
    let stop = tokio_util::sync::CancellationToken::new();
    let server = tokio::spawn(crate::origin::serve_hyper_util(listener, app, stop.clone()));
    let trunk = media_plane::trunk::Trunk::new(
        crate::source::base_trunk_config().with_segment_capacity(test_harness::values::nz(64)),
    );
    let config = crate::push::dashif::sender_config(
        &crate::config::DashifPushSpec::new(format!("http://{addr}/live")),
        jiff::Timestamp::from_second(1_765_000_000).unwrap(),
    )
    .unwrap();
    let cancel = tokio_util::sync::CancellationToken::new();
    let client = crate::source::client_host::http_client().unwrap();
    let push = {
        let trunk = std::sync::Arc::clone(&trunk);
        let cancel = cancel.clone();
        tokio::spawn(async move {
            crate::push::dashif::drive_dashif_push(
                &client,
                trunk,
                || Some(bytes::Bytes::from_static(b"init")),
                config,
                crate::config::default_push_reconnect(),
                cancel,
                crate::push::dashif::DamageLogging {
                    route: "push",
                    interval: Duration::from_secs(10),
                    status: None,
                },
            )
            .await;
        })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    publish(&trunk, 4);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let uploaded = state
            .seen
            .lock()
            .iter()
            .filter(|(_, p, _)| p.ends_with(".m4s"))
            .count();
        if uploaded >= 4 || tokio::time::Instant::now() > deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(20), push)
        .await
        .expect("push stops")
        .unwrap();
    stop.cancel();
    let _ = server.await;
    let seen = state.seen.lock().clone();
    assert!(
        seen.iter().any(|(_, p, _)| p.starts_with("/alt/live/")),
        "{:?}",
        paths(&seen)
    );
    let playlists: Vec<String> = seen
        .iter()
        .filter(|(_, p, _)| p.ends_with("media.m3u8"))
        .map(|(_, _, b)| String::from_utf8_lossy(b).into_owned())
        .collect();
    let last = playlists.last().expect("a playlist went up");
    assert!(last.contains("#EXT-X-ENDLIST"), "{last}");
    assert!(!last.contains("/alt/") && !last.contains("http"), "{last}");
}

fn paths(seen: &[Seen]) -> Vec<String> {
    seen.iter().map(|(m, p, _)| format!("{m} {p}")).collect()
}

/// Review M7: a TLS client certificate is read from PEM files, and an
/// unreadable one is a config error naming its field.
#[test]
fn review_m7_client_certificates_load_from_pem_files() {
    let cert = rcgen::generate_simple_self_signed(vec!["encoder.test".into()]).unwrap();
    let dir = test_fixtures::process::scratch_dir("dashif-push-cert");
    let cert_path = dir.path().join("cert.pem");
    let key_path = dir.path().join("key.pem");
    std::fs::write(&cert_path, cert.cert.pem()).unwrap();
    std::fs::write(&key_path, cert.signing_key.serialize_pem()).unwrap();
    let spec = crate::config::ClientCertificateSpec::new(
        cert_path.to_string_lossy(),
        key_path.to_string_lossy(),
    );
    let identity = crate::source::client_host::client_identity(&spec).expect("loads");
    assert_eq!(identity.0.len(), 1);
    assert!(crate::source::client_host::http_client_with(Some(identity), None).is_ok());

    let mut push = crate::config::DashifPushSpec::new("https://rx/live");
    push.client_certificate = Some(crate::config::ClientCertificateSpec::new(
        cert_path.to_string_lossy(),
        dir.path().join("missing.pem").to_string_lossy(),
    ));
    let mut config = Config::default().with_routes(vec![route(
        "cam",
        InputSpec::File {
            path: fixture_string("ts/h264-aac.ts"),
            loop_file: true,
        },
        vec![OutputKind::LlHls, OutputKind::DashifPush(push)],
    )]);
    config.window_segments = 8;
    match config.validate() {
        Err(crate::MultimuxError::ConfigInvalid { field, .. }) => {
            assert_eq!(field, crate::ConfigField::RoutesOutputsClientCertificate);
        }
        other => panic!("expected ConfigInvalid, got {other:?}"),
    }
}

/// #4880: a `dashif_push` output with `"manifest": "dash"` uploads an MPD
/// and the segments it names to the receiver, and ffprobe reads the
/// uploaded presentation back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dash_push_output_uploads_an_mpd_ffprobe_reads() {
    let started = jiff::Timestamp::now().as_second();
    let rig = start(None, |ingest| {
        let mut push = crate::config::DashifPushSpec::new(format!("http://{ingest}/live/cam"));
        push.manifest = crate::config::PushManifest::Dash;
        vec![route(
            "cam",
            InputSpec::File {
                path: fixture_string("ts/h264-aac.ts"),
                loop_file: true,
            },
            vec![OutputKind::LlHls, OutputKind::DashifPush(push)],
        )]
    });
    let deadline = tokio::time::Instant::now() + PUSH_WAIT;
    let (session, text) = loop {
        let mut found = None;
        for secs in started..=jiff::Timestamp::now().as_second() {
            let path = format!("/live/cam/{secs}/media.mpd");
            let r = rig.send(reqwest::Method::GET, &path, b"").await;
            if r.status() == StatusCode::OK {
                let text = r.text().await.unwrap();
                if text.matches("<SegmentURL").count() >= 2 {
                    found = Some((format!("/live/cam/{secs}/"), text));
                }
            }
        }
        if let Some(found) = found {
            break found;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no pushed MPD with two segments"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert!(text.contains(r#"sourceURL="init-0.init""#), "{text}");
    let init = rig
        .send(reqwest::Method::GET, &format!("{session}init-0.init"), b"")
        .await;
    assert_eq!(init.status(), StatusCode::OK);
    let Some(ffprobe) = test_fixtures::process::require_capability(
        test_fixtures::process::ffprobe_dash(),
        REQUIRE_EXTERNAL_TOOLS,
    ) else {
        return;
    };
    let url = format!("{}{session}media.mpd", rig.base);
    let probe = tokio::task::spawn_blocking(move || ffprobe_codecs(ffprobe, &url))
        .await
        .unwrap();
    assert!(probe.contains(&"h264".to_owned()), "{probe:?}");
}

/// #4881: while FFmpeg uploads a low-latency DASH segment in real time, a
/// player's GET of that segment is answered at once with the bytes so far
/// and follows the upload to its end; the bytes it read are the object the
/// receiver holds once the upload completes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_get_during_a_chunked_ffmpeg_upload_follows_it() {
    use futures_util::StreamExt;
    if !require_tool("ffmpeg", "-version", REQUIRE_EXTERNAL_TOOLS) {
        return;
    }
    let rig = start(None, |_| Vec::new());
    let _ = rig.send(reqwest::Method::GET, "/live/warm.m4s", b"").await;
    let mut cmd = ffmpeg_push(
        &format!("{}/live/manifest.mpd", rig.base),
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
    cmd.arg("-re");
    let args: Vec<_> = cmd.get_args().map(std::ffi::OsString::from).collect();
    let mut realtime = Command::new(cmd.get_program());
    let split = args.iter().position(|a| a == "-f").unwrap_or(0);
    realtime
        .args(&args[..split])
        .arg("-re")
        .args(&args[split..args.len() - 1])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let ffmpeg = spawn_group(&mut realtime).expect("ffmpeg starts");
    let path = "/live/chunk-stream0-00002.m4s";
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let response = loop {
        let r = rig.send(reqwest::Method::GET, path, b"").await;
        if r.status() == StatusCode::OK {
            break r;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the upload never started"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(
        response.headers().get("content-length").is_none(),
        "a growing object is streamed"
    );
    let started = tokio::time::Instant::now();
    let mut read = Vec::new();
    let mut pieces = 0;
    let mut body = response.bytes_stream();
    while let Some(piece) = body.next().await {
        read.extend_from_slice(&piece.expect("the upload completes"));
        pieces += 1;
    }
    let followed = started.elapsed();
    let held = rig.send(reqwest::Method::GET, path, b"").await;
    assert_eq!(held.status(), StatusCode::OK);
    let held = held.bytes().await.unwrap();
    drop(ffmpeg);
    assert_eq!(read, held.as_ref());
    assert!(pieces > 1, "{pieces}");
    assert!(followed >= Duration::from_millis(500), "{followed:?}");
}

/// Review 3 m2: a reader following an upload that a second upload to the
/// same path replaces is ended at the replacement, not left hanging until
/// the body deadline.
#[tokio::test]
async fn review3_m2_a_replaced_upload_ends_its_reader_at_once() {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    let rig = start(None, |_| Vec::new());
    let _ = rig.send(reqwest::Method::GET, "/live/warm.m4s", b"").await;
    let addr = rig.base.trim_start_matches("http://").to_owned();
    let open_upload = |body: &'static [u8]| {
        let addr = addr.clone();
        async move {
            let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            let head = b"PUT /live/r.m4s HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n";
            stream.write_all(head).await.unwrap();
            stream.write_all(body).await.unwrap();
            stream
        }
    };
    let first = open_upload(b"8\r\nAAAAAAAA\r\n").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let response = loop {
        let r = rig.send(reqwest::Method::GET, "/live/r.m4s", b"").await;
        if r.status() == StatusCode::OK {
            break r;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the upload never started"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let mut body = response.bytes_stream();
    let piece = body.next().await.expect("the bytes so far").unwrap();
    assert_eq!(piece.as_ref(), b"AAAAAAAA");
    let second = open_upload(b"8\r\nBBBBBBBB\r\n").await;
    let started = tokio::time::Instant::now();
    let mut rest = Vec::new();
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(piece) = body.next().await {
            match piece {
                Ok(bytes) => rest.extend_from_slice(&bytes),
                Err(_) => break,
            }
        }
    })
    .await;
    assert!(
        ended.is_ok(),
        "the reader of the replaced upload hung for {:?}",
        started.elapsed()
    );
    assert!(rest.is_empty(), "no byte of the second upload: {rest:?}");
    drop((first, second));
}

/// #5173: a push that keeps losing segments logs the first loss and then one summary, not a
/// line for each.
#[tokio::test]
async fn lost_segments_are_logged_once_and_then_summarised() {
    let (log, _guard) = crate::source::damage_log_tests::capture();
    let state = Flaky::default();
    let (addr, listener) = bind_tcp();
    let app = axum::Router::new()
        .fallback(|| async { StatusCode::OK })
        .with_state(state);
    let stop = tokio_util::sync::CancellationToken::new();
    let server = tokio::spawn(crate::origin::serve_hyper_util(listener, app, stop.clone()));
    let trunk = media_plane::trunk::Trunk::new(
        crate::source::base_trunk_config().with_segment_capacity(test_harness::values::nz(2)),
    );
    let config = crate::push::dashif::sender_config(
        &crate::config::DashifPushSpec::new(format!("http://{addr}/live")),
        jiff::Timestamp::from_second(1_765_000_000).unwrap(),
    )
    .unwrap();
    let cancel = tokio_util::sync::CancellationToken::new();
    let client = crate::source::client_host::http_client().unwrap();
    let push = {
        let trunk = std::sync::Arc::clone(&trunk);
        let cancel = cancel.clone();
        tokio::spawn(async move {
            crate::push::dashif::drive_dashif_push(
                &client,
                trunk,
                || Some(bytes::Bytes::from_static(b"init")),
                config,
                crate::config::default_push_reconnect(),
                cancel,
                crate::push::dashif::DamageLogging {
                    route: "push",
                    interval: Duration::from_secs(3600),
                    status: None,
                },
            )
            .await;
        })
    };
    for burst in 0..3u32 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        publish_range(&trunk, burst * 8 + 1..=burst * 8 + 8);
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    cancel.cancel();
    push.await.unwrap();
    stop.cancel();
    let _ = server.await;
    let lines = log.all_lines();
    assert!(
        lines
            .iter()
            .all(|l| !l.contains("segments lost before upload") || l.contains("input damage")),
        "{lines:?}"
    );
    let damage: Vec<_> = lines
        .iter()
        .filter(|l| l.contains("input damage"))
        .collect();
    assert_eq!(
        damage.len(),
        2,
        "first loss, then the summary at the end: {lines:?}"
    );
    assert!(damage[1].contains("end of the pull"), "{damage:?}");
}
