//! RTSP push output — real-server oracle (audit run-07 C3 / run-09 C1, #1025).
//!
//! Before this fix, `multimux::push::RtspTransport` could not push to any
//! real RTSP server: every request went to a hard-coded `rtsp://localhost/
//! push` regardless of the configured URL, no response status was ever
//! checked, the SDP had no `c=` line and mismatched the single SETUP/
//! interleaved-channel it actually used, and the interleaved payload was
//! raw MPEG-2 TS bytes with no RTP header (RFC 2326 §10.12 requires
//! interleaved data to be RTP/RTCP). Separately, `rtsp-runtime`'s auth
//! retry (audit run-09 C1) rebuilt a 401 retry with an empty body, so even
//! after fixing this transport, an authenticated ANNOUNCE never carried its
//! SDP.
//!
//! This test exercises both fixes together, end-to-end, over a real,
//! independent RTSP server (`mediamtx`, MIT-licensed) — not a mock, not an
//! inspection of our own client's byte construction: `mediamtx` decodes the
//! MPEG-2 TS this transport ships (its own doc calls this out: it has a
//! dedicated `rtsp.MPEGTSDemuxer` for exactly this SDP shape, RFC 2250 §2's
//! static-payload-type-33 "MP2T/90000"), and a real, independent reader
//! (`ffprobe`) reads the stream back from `mediamtx` and recovers real
//! H.264 + AAC streams. Both a Digest and a Basic challenge are exercised,
//! so the auth-retry fix (body + `Content-Type` survival) is proven against
//! Digest specifically (the case audit run-09 C1 called out), not just an
//! unauthenticated push.
//!
//! Both external tools are optional: this file skips itself — loudly, via
//! `eprintln!` naming the reason — when either is missing (macOS dev-host
//! and CI without them stay green; `brew install mediamtx` is MIT-licensed
//! and safe to add locally). Run with `--nocapture` to see the skip line or
//! the pre-fix failure this test is designed to catch.

use std::cell::Cell;
use std::process::{Command, Stdio};
use std::time::Duration;

use test_fixtures::process::{ParentTied, free_tcp_port, output_bounded, spawn_tied_to_parent};

/// Hard deadline for a `--version`/`-version` availability probe.
const PROBE_DEADLINE: Duration = Duration::from_secs(10);
/// Hard deadline for one `ffprobe` read of a short local file or capped live
/// read (`-read_intervals %+3`); it is killed and the test fails on overrun.
const FFPROBE_DEADLINE: Duration = Duration::from_secs(60);

use crate::support::shared_it::fixture_path;
use multimux::push::{PushTransport, RtspTransport, RtspTransportConfig};
use transmux::CodecConfig;

/// HANG GUARD (workspace precedent, issue #826): every blocking wait below
/// is bounded, so a broken connect/push path fails the test rather than
/// hanging the suite.
const GUARD: Duration = Duration::from_secs(20);
const MEDIAMTX_START_ATTEMPTS: usize = 4;
const MEDIAMTX_READY_POLL: Duration = Duration::from_millis(50);

/// The workspace scratch directory, removed when the test ends.
fn scratch_dir(name: &str) -> test_fixtures::process::Scratch {
    test_fixtures::process::scratch_dir(&format!("push-rtsp-{name}"))
}

// ── External-tool availability gates ────────────────────────────────────────

/// Run an availability probe; a probe that hangs panics loudly rather than
/// reading as "tool absent" (a silent skip is worse than no oracle).
fn probe_ok(bin: &str, arg: &str) -> bool {
    match output_bounded(
        Command::new(test_fixtures::process::tool(bin)).arg(arg),
        PROBE_DEADLINE,
    ) {
        Ok(o) => o.status.success(),
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => panic!("{e}"),
        Err(_) => false,
    }
}

fn mediamtx_available() -> bool {
    probe_ok("mediamtx", "--version")
}

fn ffprobe_available() -> bool {
    probe_ok("ffprobe", "-version")
}

/// Skip this test cleanly, but LOUDLY: a silently-skipped oracle reads as a
/// pass, which is worse than no oracle at all (workspace precedent, issue
/// #870's `mediastreamvalidator_oracle`).
macro_rules! skip_unless_tools_available {
    () => {
        if !mediamtx_available() || !ffprobe_available() {
            eprintln!(
                "SKIP push_rtsp: `mediamtx` and/or `ffprobe` not on PATH \
                 (real-server RTSP push oracle, audit run-07 C3 / run-09 C1, \
                 #1025). `brew install mediamtx` + `brew install ffmpeg` to \
                 get the genuine check. This test is a no-op result on this \
                 host, not real coverage."
            );
            return;
        }
    };
}

/// A running `mediamtx` child process configured with one publish+read user,
/// on ephemeral ports, RTSP-TCP-only (every other server it can run is
/// disabled so it never contends for a well-known port with anything else
/// on the host).
struct MediaMtx {
    _server: ParentTied,
    rtsp_port: u16,
    /// The control API (`/v3/paths/get/{path}`), used to learn when a reader
    /// is attached instead of sleeping and hoping.
    api_port: u16,
    _dir: test_fixtures::process::Scratch,
}

impl MediaMtx {
    /// `auth_method` is `"basic"` or `"digest"` (`rtspAuthMethods`), also
    /// used to name this instance's scratch dir so the two tests' config
    /// files never collide.
    fn start(auth_method: &str, user: &str, pass: &str) -> Self {
        let mut last = String::new();
        for _ in 0..MEDIAMTX_START_ATTEMPTS {
            match Self::launch_once(auth_method, user, pass) {
                Ok(server) => return server,
                Err((server, error)) => {
                    crate::support::mediamtx::kill_pid(server._server.pid);
                    last = error;
                }
            }
        }
        panic!("mediamtx never started after {MEDIAMTX_START_ATTEMPTS} attempts: {last}");
    }

    fn launch_once(auth_method: &str, user: &str, pass: &str) -> Result<Self, (Box<Self>, String)> {
        let rtsp_port = free_tcp_port();
        let api_port = free_tcp_port();
        let config_dir = scratch_dir(auth_method);
        let config_path = config_dir.join("mediamtx.yml");
        let config = format!(
            "logLevel: info\n\
             logDestinations: [stdout]\n\
             rtsp: true\n\
             rtspAddress: :{rtsp_port}\n\
             rtspTransports: [tcp]\n\
             rtspEncryption: \"no\"\n\
             rtspAuthMethods: [{auth_method}]\n\
             rtmp: no\n\
             hls: no\n\
             webrtc: no\n\
             srt: no\n\
             api: yes\n\
             apiAddress: 127.0.0.1:{api_port}\n\
             moq: no\n\
             authMethod: internal\n\
             authInternalUsers:\n\
             \x20\x20- user: {user}\n\
             \x20\x20\x20\x20pass: {pass}\n\
             \x20\x20\x20\x20ips: []\n\
             \x20\x20\x20\x20permissions:\n\
             \x20\x20\x20\x20\x20\x20- action: publish\n\
             \x20\x20\x20\x20\x20\x20\x20\x20path:\n\
             \x20\x20\x20\x20\x20\x20- action: read\n\
             \x20\x20\x20\x20\x20\x20\x20\x20path:\n\
             \x20\x20- user: any\n\
             \x20\x20\x20\x20pass:\n\
             \x20\x20\x20\x20ips: [127.0.0.1, \"::1\"]\n\
             \x20\x20\x20\x20permissions:\n\
             \x20\x20\x20\x20\x20\x20- action: api\n\
             paths:\n\
             \x20\x20all_others:\n"
        );
        std::fs::write(&config_path, config).expect("write mediamtx config");

        let mut command = Command::new(test_fixtures::process::tool("mediamtx"));
        command.arg(&config_path).current_dir(&config_dir);
        let server =
            spawn_tied_to_parent(&command, Stdio::null(), Stdio::null()).expect("spawn mediamtx");

        // Both listeners must answer, and the process must still be alive: a
        // port stolen between the free-port probe and mediamtx's bind exits
        // the process and leaves another listener answering connect().
        let me = Self {
            _server: server,
            rtsp_port,
            api_port,
            _dir: config_dir,
        };
        let deadline = std::time::Instant::now() + GUARD;
        loop {
            let rtsp = std::net::TcpStream::connect(("127.0.0.1", rtsp_port)).is_ok();
            let api = std::net::TcpStream::connect(("127.0.0.1", api_port)).is_ok();
            if rtsp && api {
                return Ok(me);
            }
            if !crate::support::mediamtx::process_alive(me._server.pid) {
                return Err((
                    Box::new(me),
                    format!("mediamtx exited (rtsp={rtsp}, api={api})"),
                ));
            }
            if std::time::Instant::now() >= deadline {
                return Err((
                    Box::new(me),
                    format!("mediamtx never opened its ports (rtsp={rtsp}, api={api})"),
                ));
            }
            std::thread::sleep(MEDIAMTX_READY_POLL);
        }
    }

    /// Waits (bounded) until `mediamtx` reports an RTSP session in the `read` state, i.e. the
    /// reader's `PLAY` completed. The path's `readers` list is not enough: it names a reader
    /// from `SETUP` on, and a packet published before `PLAY` has started its writer is not
    /// delivered to it, which leaves `ffprobe` waiting for a first packet that never comes.
    async fn wait_for_reader(&self, guard: Duration) {
        let url = format!("http://127.0.0.1:{}/v3/rtspsessions/list", self.api_port);
        let client = crate::support::http::client();
        let deadline = tokio::time::Instant::now() + guard;
        loop {
            if let Ok(resp) = client.get(&url).send().await
                && resp.status().is_success()
                && let Ok(body) = resp.json::<serde_json::Value>().await
                && body["items"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|i| i["state"] == "read"))
            {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "mediamtx never reported a session in the read state"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    fn url(&self, path: &str) -> String {
        format!("rtsp://127.0.0.1:{}/{path}", self.rtsp_port)
    }

    fn url_with_creds(&self, user: &str, pass: &str, path: &str) -> String {
        format!("rtsp://{user}:{pass}@127.0.0.1:{}/{path}", self.rtsp_port)
    }
}

/// Runs `ffprobe` against `url`, capping the read at 3 s (`-read_intervals
/// %+3`; RTSP is a live source with no natural EOF once a publisher is
/// connected) so a regression that makes the stream unreadable fails fast
/// rather than hanging. Returns `(success, stdout, stderr)`.
fn ffprobe_read(url: &str) -> (bool, String, String) {
    let out = output_bounded(
        Command::new(test_fixtures::process::tool("ffprobe"))
            .args([
                "-v",
                "error",
                "-rtsp_transport",
                "tcp",
                "-read_intervals",
                "%+3",
                "-show_entries",
                "stream=codec_name,codec_type",
                "-of",
                "json",
            ])
            .arg(url),
        FFPROBE_DEADLINE,
    )
    .expect("run ffprobe");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Pushes the real `h264-aac.ts` fixture to `push_url` via [`RtspTransport`],
/// then reads it back from `read_url` with `ffprobe`, asserting both codecs
/// come back. Runs the push and the read concurrently: `mediamtx` only
/// serves a path once a publisher has completed RECORD, and (being a live
/// source, not a file) only from the moment a reader joins — so `ffprobe`
/// must already be connected and reading before the muxer ships the
/// (effectively instantaneous, no real-time pacing) fixture bytes.
async fn push_and_read_back(
    server: &MediaMtx,
    cfg: RtspTransportConfig,
    push_url: String,
    read_url: String,
) {
    let ts = std::fs::read(fixture_path("ts/h264-aac.ts")).expect("h264-aac.ts fixture must exist");
    let media = test_harness::collect::media_from_ts(&ts).expect("demux h264-aac.ts");
    assert!(
        media
            .tracks
            .iter()
            .any(|t| matches!(t.spec.config, CodecConfig::Avc { .. })),
        "fixture must carry AVC video"
    );
    assert!(
        media
            .tracks
            .iter()
            .any(|t| matches!(t.spec.config, CodecConfig::Aac { .. })),
        "fixture must carry AAC audio"
    );

    let mut transport = tokio::time::timeout(GUARD, RtspTransport::connect(&push_url, &cfg))
        .await
        .expect("connect must not hang")
        .unwrap_or_else(|e| panic!("connect (OPTIONS) failed: {e}"));

    let tracks: Vec<transmux::TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    tokio::time::timeout(GUARD, transport.setup(&tracks))
        .await
        .expect("setup must not hang")
        .unwrap_or_else(|e| panic!("setup (ANNOUNCE/SETUP/RECORD) failed: {e}"));

    // `mediamtx` now has an active publisher for this path. Start the
    // reader concurrently with the push so it is mid-`PLAY` by the time
    // the muxer ships the fixture.
    let reader_url = read_url.clone();
    let reader = tokio::task::spawn_blocking(move || ffprobe_read(&reader_url));
    server.wait_for_reader(GUARD).await;

    push_per_sample(&mut transport, &media).await;

    let (ok, stdout, stderr) = tokio::time::timeout(GUARD, reader)
        .await
        .expect("ffprobe task must not hang")
        .expect("ffprobe task panicked");
    transport.close();

    assert!(ok, "ffprobe rejected {read_url}: stderr={stderr}");
    assert!(
        stdout.contains("h264") && stdout.contains("aac"),
        "ffprobe did not recover both H.264 and AAC from mediamtx: stdout={stdout} stderr={stderr}"
    );
}

/// **THE BITE**: before rtsp-runtime's C1 fix, the Digest-authenticated
/// ANNOUNCE retry carried `Content-Length: 0` and no SDP — `mediamtx`
/// answered with a 4xx (no SDP to parse) and RECORD was never reached, so
/// this push failed outright. Before the matching multimux fix, the
/// `AuthRetry` bytes were never even written to the socket, so the *first*
/// 401 already ended the exchange.
#[tokio::test]
async fn rtsp_push_survives_digest_auth_against_mediamtx() {
    skip_unless_tools_available!();
    let server = MediaMtx::start("digest", "pushuser", "pushpass123");
    const PATH: &str = "digest-test";
    let push_url = server.url(PATH);
    let read_url = server.url_with_creds("pushuser", "pushpass123", PATH);
    let cfg = RtspTransportConfig::default()
        .with_credentials("pushuser".to_string(), "pushpass123".to_string());
    push_and_read_back(&server, cfg, push_url, read_url).await;
}

/// Same oracle, Basic auth (RFC 2326 §14 / RFC 7617) — the other scheme
/// `rtsp-runtime`'s `Authenticator` supports.
#[tokio::test]
async fn rtsp_push_survives_basic_auth_against_mediamtx() {
    skip_unless_tools_available!();
    let server = MediaMtx::start("basic", "pushuser", "pushpass123");
    const PATH: &str = "basic-test";
    let push_url = server.url(PATH);
    let read_url = server.url_with_creds("pushuser", "pushpass123", PATH);
    let cfg = RtspTransportConfig::default()
        .with_credentials("pushuser".to_string(), "pushpass123".to_string());
    push_and_read_back(&server, cfg, push_url, read_url).await;
}

/// Regression for #5005: a mediamtx start that exits before it opens its RTSP
/// port must be retried on fresh ports instead of failing the push test.
#[test]
fn mediamtx_start_retries_after_a_failed_start() {
    if !mediamtx_available() {
        eprintln!("SKIP mediamtx_start_retries_after_a_failed_start: mediamtx not on PATH");
        return;
    }
    const READY: Duration = Duration::from_secs(3);
    let attempts = Cell::new(0);
    let server = crate::support::mediamtx::Mediamtx::start_with_ports_and_config(
        "failed-start",
        false,
        false,
        "  all_others:\n",
        READY,
        crate::support::mediamtx::fresh_ports,
        |config| {
            if attempts.get() == 0 {
                config.push_str("broken: [\n");
            }
            attempts.set(attempts.get() + 1);
        },
    );
    assert!(attempts.get() > 1, "helper never retried the failed start");
    assert_ne!(server.webrtc_port, 0);
    assert!(
        std::net::TcpStream::connect(("127.0.0.1", server.rtsp_port)).is_ok(),
        "mediamtx did not bind the retried RTSP port {}",
        server.rtsp_port
    );
}

/// Feed the whole `Media` through the transport one sample at a time, in
/// decode order, writing every message the TS muxer emits — the live push
/// egress path without a `Trunk`.
async fn push_per_sample(transport: &mut RtspTransport, media: &test_harness::collect::Collected) {
    let specs: Vec<transmux::TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    transport
        .media_muxer()
        .expect("a TS push carries its own mux")
        .set_tracks(&specs)
        .expect("announce tracks");
    let mut items: Vec<(i128, broadcast_core::ids::TrackId, transmux::Sample)> = Vec::new();
    for track in &media.tracks {
        for sample in &track.samples {
            let dts = i128::from(sample.timing.and_then(|t| t.dts()).unwrap_or(0)) * 90_000
                / i128::from(track.spec.timescale.get());
            items.push((dts, track.spec.track_id, sample.clone()));
        }
    }
    items.sort_by_key(|(dts, track, _)| (*dts, *track));
    for (_, track, sample) in items {
        let messages = transport
            .media_muxer()
            .expect("a TS push carries its own mux")
            .encode_sample(track, &sample)
            .expect("encode sample");
        for message in messages {
            tokio::time::timeout(GUARD, transport.send(&message))
                .await
                .expect("send must not hang")
                .unwrap_or_else(|e| panic!("send failed: {e}"));
        }
    }
}
