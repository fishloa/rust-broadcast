//! `webrtc-runtime`'s WHIP client and WHEP player, and its ICE + DTLS-SRTP transport in both
//! DTLS roles' directions, against an outside WebRTC server: mediamtx (pion) answers and
//! serves, ffmpeg and ffprobe are the media source and the oracle.
//!
//! - WHIP: an ffmpeg-packetised x264 stream is encrypted by `MediaTransport` and published
//!   through `WhipClient` into mediamtx; ffmpeg reads it back over RTSP.
//! - WHEP: ffmpeg publishes into mediamtx over RTSP; `WhepPlayer` plays it, the decrypted RTP
//!   is forwarded to an ffmpeg RTP receiver, and ffprobe reads its recording.
//!
//! Skips loudly without mediamtx, ffmpeg or ffprobe; a hard failure under
//! `REQUIRE_EXTERNAL_TOOLS` (set by `tools/run-oracles.sh`).

use std::net::SocketAddr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use broadcast_core::Parse as _;
use rtc_dtls::crypto::Certificate;
use rtc_dtls::crypto_provider::default_provider;
use test_fixtures::process::{
    REQUIRE_EXTERNAL_TOOLS, free_udp_port, output_bounded, require_tool, scratch_dir,
    spawn_tied_to_parent,
};
use tokio::net::UdpSocket;
use webrtc_runtime::media::{
    MediaEvent, MediaTransport, MediaTransportBounds, MediaTransportConfig, SetupRole,
    certificate_fingerprint,
};
use webrtc_runtime::session::client::WebRtcClientConfig;
use webrtc_runtime::whep::player::{Event as WhepEvent, WhepPlayer};
use webrtc_runtime::whip::client::{Event as WhipEvent, HttpRequest, HttpResponse, WhipClient};

use crate::support::mediamtx::Mediamtx;
use crate::support::oracle_media::{
    TOOL_DEADLINE, VIDEO_TICKS_PER_FRAME_25FPS, assert_decodes_a_keyframe, codec_of, packets,
};

const HANDSHAKE_BUDGET: Duration = Duration::from_secs(15);
const PUBLISH_SECONDS: Duration = Duration::from_secs(8);
const PLAY_SECONDS: Duration = Duration::from_secs(6);
const STEP: Duration = Duration::from_millis(20);
const RECORD_SECONDS: &str = "3";
const READ_ATTEMPTS: usize = 20;
const READ_RETRY: Duration = Duration::from_millis(500);
const MIN_FRAMES: usize = 40;
const RETIMED_LEAD_DELTAS: usize = 2;
const MAX_DATAGRAM: usize = 2048;
const H264_PAYLOAD_TYPE: u8 = 96;
const RECEIVER_START_GRACE: Duration = Duration::from_millis(500);

const AUTH_BOUNDS: webrtc_runtime::AuthBounds =
    webrtc_runtime::AuthBounds::for_profile(broadcast_core::Profile::Headend)
        .with_max_replays(1)
        .with_limits(
            broadcast_auth::AuthLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_cookie_bytes(4096)
                .with_max_cookies(8)
                .with_max_path_bytes(1024)
                .with_max_header_bytes(8192)
                .with_max_challenges(8),
        );

fn tools_present() -> bool {
    require_tool("mediamtx", "--version", REQUIRE_EXTERNAL_TOOLS)
        && require_tool("ffmpeg", "-version", REQUIRE_EXTERNAL_TOOLS)
        && require_tool("ffprobe", "-version", REQUIRE_EXTERNAL_TOOLS)
}

struct Peer {
    media: MediaTransport,
    socket: UdpSocket,
    remote: SocketAddr,
    buf: Vec<u8>,
}

struct Answer {
    ufrag: String,
    pwd: String,
    fingerprint: String,
    setup: String,
    candidates: Vec<String>,
}

fn attribute(sdp: &str, name: &str) -> String {
    sdp.lines()
        .find_map(|l| l.strip_prefix(name))
        .unwrap_or_else(|| panic!("the answer has no {name}:\n{sdp}"))
        .trim_end_matches('\r')
        .to_string()
}

fn parse_answer(sdp: &str) -> Answer {
    Answer {
        ufrag: attribute(sdp, "a=ice-ufrag:"),
        pwd: attribute(sdp, "a=ice-pwd:"),
        fingerprint: attribute(sdp, "a=fingerprint:"),
        setup: attribute(sdp, "a=setup:"),
        candidates: sdp
            .lines()
            .filter_map(|l| l.strip_prefix("a=candidate:"))
            .map(|c| c.trim_end_matches('\r').to_string())
            .collect(),
    }
}

fn candidate_addr(candidate: &str) -> Option<SocketAddr> {
    let mut fields = candidate.split_whitespace().skip(4);
    let ip = fields.next()?;
    let port = fields.next()?;
    format!("{ip}:{port}").parse().ok()
}

struct Local {
    certificate: Certificate,
    socket: std::net::UdpSocket,
    ufrag: String,
    pwd: String,
}

impl Local {
    fn new() -> Self {
        let provider = default_provider().expect("crypto provider");
        let certificate =
            Certificate::generate_self_signed(vec!["localhost".to_string()], provider.crypto())
                .expect("certificate");
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind media socket");
        socket.set_nonblocking(true).expect("nonblocking");
        Self {
            certificate,
            socket,
            ufrag: "clientuf".to_string(),
            pwd: "clientpwd0000000000000000".to_string(),
        }
    }

    fn offer(&self, direction: &str) -> String {
        let port = self.socket.local_addr().expect("local addr").port();
        format!(
            "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\na=group:BUNDLE 0\r\n\
             m=video 9 UDP/TLS/RTP/SAVPF {H264_PAYLOAD_TYPE}\r\nc=IN IP4 127.0.0.1\r\n\
             a=ice-ufrag:{}\r\na=ice-pwd:{}\r\na=fingerprint:sha-256 {}\r\na=setup:actpass\r\n\
             a=mid:0\r\na={direction}\r\na=rtcp-mux\r\na=rtpmap:{H264_PAYLOAD_TYPE} H264/90000\r\n\
             a=fmtp:{H264_PAYLOAD_TYPE} level-asymmetry-allowed=1;packetization-mode=1;\
             profile-level-id=42e01f\r\na=candidate:1 1 udp 2130706431 127.0.0.1 {port} typ host\r\n\
             a=end-of-candidates\r\n",
            self.ufrag,
            self.pwd,
            certificate_fingerprint(&self.certificate),
        )
    }

    fn into_peer(self, answer: &Answer) -> Peer {
        let local_addr = self.socket.local_addr().expect("local addr");
        let role = if answer.setup == "active" {
            SetupRole::Passive
        } else {
            SetupRole::Active
        };
        let mut media = MediaTransport::with_certificate_for_test(
            MediaTransportConfig::new(
                local_addr,
                self.ufrag,
                self.pwd,
                answer.ufrag.clone(),
                answer.pwd.clone(),
                role,
                format!(
                    "sha-256 {}",
                    answer.fingerprint.trim_start_matches("sha-256 ")
                ),
            )
            .with_is_controlling(true),
            self.certificate,
            broadcast_core::stage::Instant::from_micros(1),
            MediaTransportBounds::for_profile(
                broadcast_core::Profile::Headend,
                std::time::Instant::now(),
            )
            .with_max_remote_candidates(webrtc_runtime::media::MAX_REMOTE_CANDIDATES)
            .with_timer_floor(Duration::from_millis(1))
            .with_replay_window(1024)
            .with_max_consecutive_bad_dtls_records(8),
        )
        .expect("media transport");
        let mut remote = None;
        for candidate in &answer.candidates {
            if media.add_remote_candidate(candidate).is_ok() && remote.is_none() {
                remote = candidate_addr(candidate).filter(|a| a.ip().is_loopback());
            }
        }
        Peer {
            media,
            socket: UdpSocket::from_std(self.socket).expect("tokio socket"),
            remote: remote.expect("the answer has a loopback candidate"),
            buf: vec![0; MAX_DATAGRAM],
        }
    }
}

impl Peer {
    async fn step(&mut self, max_wait: Duration) -> Vec<MediaEvent> {
        while let Some(datagram) = self.media.poll_transmit() {
            let _ = self.socket.send_to(&datagram.bytes, datagram.peer).await;
        }
        let now = tokio::time::Instant::now();
        let wake = self
            .media
            .next_deadline()
            .map(tokio::time::Instant::from_std)
            .map_or(now + max_wait, |t| t.min(now + max_wait));
        tokio::select! {
            received = self.socket.recv_from(&mut self.buf) => match received {
                Ok((n, from)) => self
                    .media
                    .handle_datagram(from, &self.buf[..n], self.media.stamp_of(std::time::Instant::now()))
                    .unwrap_or_default(),
                Err(_) => Vec::new(),
            },
            () = tokio::time::sleep_until(wake) => self
                .media
                .on_deadline(self.media.stamp_of(std::time::Instant::now())),
        }
    }

    async fn until_dtls(&mut self) {
        let deadline = tokio::time::Instant::now() + HANDSHAKE_BUDGET;
        let mut connected = false;
        while !connected {
            assert!(
                tokio::time::Instant::now() < deadline,
                "ICE and DTLS did not complete against mediamtx"
            );
            connected = self
                .step(STEP)
                .await
                .iter()
                .any(|e| matches!(e, MediaEvent::DtlsHandshakeComplete));
        }
    }
}

async fn post(client: &reqwest::Client, request: HttpRequest) -> HttpResponse {
    let response = client
        .request(request.method, request.url)
        .headers(request.headers)
        .body(request.body)
        .send()
        .await
        .expect("send the signalling request");
    let mut out = HttpResponse::new(response.status());
    out.headers = response.headers().clone();
    out.body = response.bytes().await.expect("response body").to_vec();
    out
}

fn x264_source(source: &mut Command) -> &mut Command {
    source
        .args(["-f", "lavfi", "-i", "testsrc=size=320x240:rate=25"])
        .args([
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
            "-profile:v",
            "baseline",
        ])
        .args([
            "-bf",
            "0",
            "-g",
            "25",
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
        ])
        .args(["-x264-params", "repeat-headers=1"])
}

fn record_rtsp(url: &str, out: &Path) -> bool {
    for _ in 0..READ_ATTEMPTS {
        let result = output_bounded(
            Command::new(test_fixtures::process::tool("ffmpeg"))
                .args(["-v", "error", "-rtsp_transport", "tcp", "-i"])
                .arg(url)
                .args(["-t", RECORD_SECONDS, "-map", "0:v:0", "-c", "copy", "-y"])
                .arg(out),
            TOOL_DEADLINE,
        )
        .expect("ffmpeg record");
        if result.status.success() && out.exists() {
            return true;
        }
        std::thread::sleep(READ_RETRY);
    }
    false
}

fn assert_paced_and_decodable(recording: &Path, what: &str) {
    assert_eq!(codec_of(recording, "v:0"), "h264", "{what}: video codec");
    let video = packets(recording, "v:0");
    assert!(
        video.len() >= MIN_FRAMES,
        "{what}: only {} frames",
        video.len()
    );
    let deltas: Vec<i64> = video.windows(2).map(|w| w[1].1 - w[0].1).collect();
    assert!(
        deltas
            .get(RETIMED_LEAD_DELTAS..)
            .unwrap_or_default()
            .iter()
            .all(|d| *d == VIDEO_TICKS_PER_FRAME_25FPS),
        "{what}: timestamps are not one frame apart: {deltas:?}"
    );
    assert_decodes_a_keyframe(recording);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn our_whip_client_publishes_into_mediamtx() {
    if !tools_present() {
        eprintln!("SKIP webrtc_client_mediamtx: mediamtx, ffmpeg and ffprobe are required");
        return;
    }
    let dir = scratch_dir("whip-client-mediamtx");
    let mediamtx = Mediamtx::start("whip-server", true, "  all_others:\n");
    let http = crate::support::http::client();

    let source_socket = UdpSocket::bind("127.0.0.1:0").await.expect("bind source");
    let source_port = source_socket.local_addr().expect("source addr").port();
    let mut source_cmd = Command::new(test_fixtures::process::tool("ffmpeg"));
    source_cmd.args(["-v", "error", "-re"]);
    x264_source(&mut source_cmd);
    source_cmd
        .args(["-f", "rtp"])
        .arg(format!("rtp://127.0.0.1:{source_port}"));
    let _source = spawn_tied_to_parent(&source_cmd, Stdio::null(), Stdio::null())
        .expect("spawn the RTP source");

    let local = Local::new();
    let endpoint = url::Url::parse(&format!(
        "http://127.0.0.1:{}/pub/whip",
        mediamtx.webrtc_port
    ))
    .expect("whip url");
    let mut client = WhipClient::new(WebRtcClientConfig::new(endpoint, AUTH_BOUNDS));
    let request = client
        .offer(local.offer("sendonly").into_bytes())
        .expect("offer request");
    let response = post(&http, request).await;
    let Some(WhipEvent::SdpAnswer(answer)) = client.on_response(response).expect("answer") else {
        panic!("the WHIP client did not yield an answer");
    };
    let answer = String::from_utf8(answer).expect("answer is text");
    let mut peer = local.into_peer(&parse_answer(&answer));
    peer.until_dtls().await;

    let mut sent = 0usize;
    let mut datagram = vec![0u8; MAX_DATAGRAM];
    let deadline = tokio::time::Instant::now() + PUBLISH_SECONDS;
    let recording = dir.join("published.ts");
    let reader = tokio::task::spawn_blocking({
        let recording = recording.clone();
        let url = mediamtx.rtsp_url("pub");
        move || {
            std::thread::sleep(RECEIVER_START_GRACE);
            record_rtsp(&url, &recording)
        }
    });
    while tokio::time::Instant::now() < deadline {
        tokio::select! {
            received = source_socket.recv_from(&mut datagram) => {
                let Ok((n, _)) = received else { continue };
                let Ok(packet) = rtp_packet::RtpPacket::parse(&datagram[..n]) else { continue };
                if let Ok(protected) = peer.media.encrypt_rtp(&packet) {
                    let _ = peer.socket.send_to(&protected, peer.remote).await;
                    sent += 1;
                }
            }
            _ = peer.step(STEP) => {}
        }
    }
    let read_ok = reader.await.expect("reader task");
    assert!(sent > MIN_FRAMES, "only {sent} RTP packets were sent");
    assert!(
        read_ok,
        "ffmpeg never read the stream we published\nmediamtx:\n{}",
        mediamtx.log()
    );
    assert_paced_and_decodable(&recording, "published through our WHIP client");

    let terminate = client.terminate().expect("terminate request");
    let response = post(&http, terminate).await;
    assert!(
        matches!(
            client.on_response(response),
            Ok(Some(WhipEvent::Terminated))
        ),
        "mediamtx did not accept the DELETE\nmediamtx:\n{}",
        mediamtx.log()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn our_whep_player_plays_from_mediamtx() {
    if !tools_present() {
        eprintln!("SKIP webrtc_client_mediamtx: mediamtx, ffmpeg and ffprobe are required");
        return;
    }
    let dir = scratch_dir("whep-player-mediamtx");
    let mediamtx = Mediamtx::start("whep-server", true, "  all_others:\n");
    let http = crate::support::http::client();

    let mut publisher_cmd = Command::new(test_fixtures::process::tool("ffmpeg"));
    publisher_cmd.args(["-v", "error", "-re"]);
    x264_source(&mut publisher_cmd);
    publisher_cmd
        .args(["-rtsp_transport", "tcp", "-f", "rtsp"])
        .arg(mediamtx.rtsp_url("live"));
    let _publisher = spawn_tied_to_parent(&publisher_cmd, Stdio::null(), Stdio::null())
        .expect("spawn the ffmpeg RTSP publisher");
    tokio::time::sleep(RECEIVER_START_GRACE * 4).await;

    let local = Local::new();
    let endpoint = url::Url::parse(&format!(
        "http://127.0.0.1:{}/live/whep",
        mediamtx.webrtc_port
    ))
    .expect("whep url");
    let mut player = WhepPlayer::new(WebRtcClientConfig::new(endpoint, AUTH_BOUNDS));
    let offer = local.offer("recvonly").into_bytes();
    let mut answer = None;
    for _ in 0..READ_ATTEMPTS {
        let request = player.offer(offer.clone()).expect("offer request");
        let response = post(&http, request).await;
        match player.on_response(response) {
            Ok(Some(WhepEvent::SdpAnswer(body))) => {
                answer = Some(String::from_utf8(body).expect("answer is text"));
                break;
            }
            _ => tokio::time::sleep(READ_RETRY).await,
        }
    }
    let answer = answer.expect("mediamtx never answered the WHEP offer");
    let mut peer = local.into_peer(&parse_answer(&answer));
    peer.until_dtls().await;

    let receiver_port = free_udp_port();
    let sdp = dir.join("receive.sdp");
    let pt = answer
        .lines()
        .find_map(|l| l.strip_prefix("m=video 9 UDP/TLS/RTP/SAVPF "))
        .and_then(|l| l.split_whitespace().next())
        .and_then(|t| t.parse::<u8>().ok())
        .expect("the answer's video payload type");
    std::fs::write(
        &sdp,
        format!(
            "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=whep\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\n\
             m=video {receiver_port} RTP/AVP {pt}\r\na=rtpmap:{pt} H264/90000\r\n\
             a=fmtp:{pt} packetization-mode=1;profile-level-id=42e01f\r\n"
        ),
    )
    .expect("write receive sdp");
    let recording = dir.join("played.ts");
    let receiver = tokio::task::spawn_blocking({
        let (sdp, recording) = (sdp.clone(), recording.clone());
        move || {
            output_bounded(
                Command::new(test_fixtures::process::tool("ffmpeg"))
                    .args(["-v", "error", "-protocol_whitelist", "file,udp,rtp", "-i"])
                    .arg(sdp)
                    .args(["-t", RECORD_SECONDS, "-map", "0:v:0", "-c", "copy", "-y"])
                    .arg(recording),
                TOOL_DEADLINE,
            )
            .expect("ffmpeg rtp receiver")
        }
    });
    tokio::time::sleep(RECEIVER_START_GRACE).await;

    let forward = UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("bind forwarder");
    let target: SocketAddr = ([127, 0, 0, 1], receiver_port).into();
    let mut received = 0usize;
    let mut payload_types = std::collections::BTreeSet::new();
    let deadline = tokio::time::Instant::now() + PLAY_SECONDS;
    while tokio::time::Instant::now() < deadline {
        for event in peer.step(STEP).await {
            if let MediaEvent::Rtp(rtp) = event {
                received += 1;
                payload_types.insert(rtp.payload_type);
                if let Ok(wire) = rtp.to_wire() {
                    let _ = forward.send_to(&wire, target).await;
                }
            }
        }
    }
    let recorded = receiver.await.expect("receiver task");
    assert!(
        received > MIN_FRAMES,
        "only {received} RTP packets were decrypted\nmediamtx:\n{}",
        mediamtx.log()
    );
    assert_eq!(
        payload_types,
        std::collections::BTreeSet::from([pt]),
        "the RTP payload type is not the answer's"
    );
    assert!(
        recorded.status.success(),
        "ffmpeg could not read the forwarded RTP: {}",
        String::from_utf8_lossy(&recorded.stderr)
    );
    assert_paced_and_decodable(&recording, "played through our WHEP player");

    let terminate = player.terminate().expect("terminate request");
    let response = post(&http, terminate).await;
    assert!(
        matches!(
            player.on_response(response),
            Ok(Some(WhepEvent::Terminated))
        ),
        "mediamtx did not accept the DELETE"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
