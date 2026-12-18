//! `rtsp-runtime`'s server session against an outside RTSP client: ffmpeg does
//! DESCRIBE, SETUP and PLAY over TCP-interleaved and over UDP, with and without
//! Digest, and records what it receives; ffprobe reads the recording back.
//!
//! The media is ffmpeg's own: a second ffmpeg packetises an x264 test pattern
//! to RTP (`-f rtp`, which also writes the SDP DESCRIBE returns) and the test
//! forwards each datagram over whichever transport the client negotiated. The
//! server's Digest check is `broadcast-auth`'s `Verifier`, which the server
//! session leaves to its host (see the crate's README); ffmpeg's Digest client
//! is the independent party to it.
//!
//! Skips loudly without ffmpeg and ffprobe; a hard failure under
//! `REQUIRE_EXTERNAL_TOOLS` (set by `tools/run-oracles.sh`).

use std::net::SocketAddr;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use broadcast_auth::{AuthResult, DigestLimits, RequestContext, Verifier};
use broadcast_core::Parse as _;
use broadcast_core::Serialize as _;
use rtp_packet::Ssrc;
use rtp_packet::rtcp::SenderReport;
use rtsp_runtime::{
    InterleavedFrame, LowerTransport, Method, RtspServerConfig, ServerEvent, ServerSession,
    SessionIdSource,
};
use test_fixtures::process::{
    REQUIRE_EXTERNAL_TOOLS, output_bounded, require_tool, scratch_dir, spawn_tied_to_parent,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::broadcast;

use crate::support::mediamtx::Mediamtx;
use crate::support::oracle_media::{
    VIDEO_TICKS_PER_FRAME_25FPS, assert_decodes_a_keyframe, codec_of, packets,
};

const MEDIAMTX_READ_ATTEMPTS: usize = 20;
const MEDIAMTX_READ_RETRY: Duration = Duration::from_millis(500);
const RETIMED_LEAD_DELTAS: usize = 2;
const USER: &str = "viewer";
const PASSWORD: &str = "s3cret";
const REALM: &str = "multimux-test";
const HANG_GUARD: Duration = Duration::from_secs(600);
const RECORD_SECONDS: usize = 3;
const SOURCE_FRAME_RATE: usize = 25;
const RTP_PAYLOAD_TYPE_AT: usize = 1;
const RTCP_PACKET_TYPES: std::ops::RangeInclusive<u8> = 192..=223;
const RTCP_PACKET_TYPE_AT: usize = 1;
const RTP_TIMESTAMP_AT: std::ops::Range<usize> = 4..8;
const RTP_SSRC_AT: std::ops::Range<usize> = 8..12;
const RTCP_SR_INTERVAL: Duration = Duration::from_secs(5);
const NTP_UNIX_OFFSET_SECS: u64 = 2_208_988_800;
const MIN_SETTLED_FRAMES: usize = 16;
const MAX_GUESSED_FRAMES: usize = 0;
const MIN_RECEIVED_FRAMES: usize = 40;
const UDP_LOSS_SLACK_FRAMES: usize = 5;
const UDP_LOSS_LIMIT_FRAMES: usize = SOURCE_FRAME_RATE + UDP_LOSS_SLACK_FRAMES;
const UDP_SETTLED_GAP_LIMIT_FRAMES: usize = 2;
const DROP_EVERY_OTHER: usize = 2;
const DROP_ONE_IN_TEN: usize = 10;
const NONCE_LIFETIME: Duration = Duration::from_secs(60);
const NONCE_CAPACITY: usize = 64;
const SERVER_RTP_PORT_GAP: u16 = 1;
const READ_CHUNK: usize = 4096;
const INTERLEAVED_HEADER: usize = 4;
const INTERLEAVED_RTCP_CHANNEL: u8 = 1;
const INTERLEAVED_RTCP_GAP: u8 = 1;

struct CapturedPacket {
    bytes: Vec<u8>,
    source: SocketAddr,
    destination_port: u16,
}

#[derive(Default)]
struct Served {
    methods: Vec<Method>,
    timestamps: Vec<u32>,
    rtp_ssrc: u32,
    rtp_ssrcs: Vec<(u16, u32)>,
    sr_rtp_timestamps: Vec<u32>,
    transport: Option<LowerTransport>,
    unauthorised: usize,
    ended: Vec<String>,
    accepted: usize,
    settled: Arc<tokio::sync::Notify>,
}

type Log = Arc<Mutex<Served>>;

struct Request {
    method: String,
    uri: String,
    cseq: String,
    headers: Vec<(String, String)>,
    raw: Vec<u8>,
}

fn parse_request(raw: &[u8]) -> Request {
    let text = String::from_utf8_lossy(raw);
    let mut lines = text.split("\r\n");
    let start = lines.next().unwrap_or_default();
    let mut parts = start.split(' ');
    let method = parts.next().unwrap_or_default().to_string();
    let uri = parts.next().unwrap_or_default().to_string();
    let headers: Vec<(String, String)> = lines
        .take_while(|l| !l.is_empty())
        .filter_map(|l| {
            let (name, value) = l.split_once(':')?;
            Some((name.trim().to_string(), value.trim().to_string()))
        })
        .collect();
    let cseq = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("cseq"))
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    Request {
        method,
        uri,
        cseq,
        headers,
        raw: raw.to_vec(),
    }
}

fn next_item(buf: &mut Vec<u8>) -> Option<Option<Request>> {
    if buf.first() == Some(&b'$') {
        let len = usize::from(u16::from_be_bytes([*buf.get(2)?, *buf.get(3)?]));
        if buf.len() < INTERLEAVED_HEADER + len {
            return None;
        }
        buf.drain(..INTERLEAVED_HEADER + len);
        return Some(None);
    }
    let end = buf.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
    let raw: Vec<u8> = buf.drain(..end).collect();
    Some(Some(parse_request(&raw)))
}

fn rtp_timestamp(datagram: &[u8]) -> Option<u32> {
    if datagram
        .get(RTP_PAYLOAD_TYPE_AT)
        .is_some_and(|byte| RTCP_PACKET_TYPES.contains(byte))
    {
        return None;
    }
    let bytes: [u8; 4] = datagram.get(RTP_TIMESTAMP_AT)?.try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

fn ntp_seconds_now() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .wrapping_add(NTP_UNIX_OFFSET_SECS) as u32
}

fn sender_report(rtp: &[u8], wall: std::time::SystemTime) -> Vec<u8> {
    let ssrc: [u8; 4] = rtp
        .get(RTP_SSRC_AT)
        .and_then(|b| b.try_into().ok())
        .expect("RTP header has an SSRC");
    let timestamp: [u8; 4] = rtp
        .get(RTP_TIMESTAMP_AT)
        .and_then(|b| b.try_into().ok())
        .expect("RTP header has a timestamp");
    let since_unix = wall
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let ntp_msw = since_unix.as_secs().wrapping_add(NTP_UNIX_OFFSET_SECS) as u32;
    let ntp_lsw = ((since_unix.subsec_nanos() as u64) << 32) / 1_000_000_000;
    let report = SenderReport::new(
        Ssrc::new(u32::from_be_bytes(ssrc)),
        ntp_msw,
        ntp_lsw as u32,
        u32::from_be_bytes(timestamp),
        0,
        0,
        Vec::new(),
    );
    let mut bytes = vec![0u8; report.serialized_len()];
    let written = report.serialize_into(&mut bytes).expect("serialize SR");
    bytes.truncate(written);
    bytes
}

#[derive(Default)]
struct CaptureState {
    packets: Vec<CapturedPacket>,
    negotiated: Vec<(u16, u16)>,
    rtp_senders: Vec<SocketAddr>,
}

struct Server {
    addr: SocketAddr,
    log: Log,
    sr_capture: Arc<Mutex<CaptureState>>,
}

#[derive(Clone)]
struct Shared {
    sdp: String,
    verifier: Option<Arc<Verifier>>,
    server_rtp: Arc<UdpSocket>,
    server_rtcp: Arc<UdpSocket>,
    server_ports: (u16, u16),
    drop_one_in: Option<usize>,
    sr_capture: Arc<Mutex<CaptureState>>,
    media_tx: broadcast::Sender<Vec<u8>>,
    log: Log,
}

async fn serve(shared: Shared) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind rtsp");
    let addr = listener.local_addr().expect("rtsp addr");
    let log = Arc::clone(&shared.log);
    let sr_capture = Arc::clone(&shared.sr_capture);
    tokio::spawn(async move {
        loop {
            let Ok((stream, peer)) = listener.accept().await else {
                return;
            };
            tokio::spawn(connection(stream, peer, shared.clone()));
        }
    });
    Server {
        addr,
        log,
        sr_capture,
    }
}

fn record_control_frames(chunk: &[u8], buf: &mut Vec<u8>, capture: &Arc<Mutex<CaptureState>>) {
    buf.extend_from_slice(chunk);
    loop {
        let Some(pos) = buf.iter().position(|b| *b == b'$') else {
            buf.clear();
            return;
        };
        if pos > 0 {
            buf.drain(..pos);
        }
        if buf.len() < INTERLEAVED_HEADER {
            return;
        }
        let channel = buf[1];
        let len = usize::from(u16::from_be_bytes([buf[2], buf[3]]));
        if buf.len() < INTERLEAVED_HEADER + len {
            return;
        }
        if channel == INTERLEAVED_RTCP_CHANNEL {
            let mut state = capture.lock().expect("capture");
            let track = (
                u16::from(channel.wrapping_sub(INTERLEAVED_RTCP_GAP)),
                u16::from(channel),
            );
            if !state.negotiated.contains(&track) {
                state.negotiated.push(track);
            }
            state.packets.push(CapturedPacket {
                bytes: buf[INTERLEAVED_HEADER..INTERLEAVED_HEADER + len].to_vec(),
                source: SocketAddr::from(([127, 0, 0, 1], 0)),
                destination_port: channel.into(),
            });
        }
        buf.drain(..INTERLEAVED_HEADER + len);
    }
}

const CLIENT_PORT_KEY: &str = "client_port=";

fn client_ports(request: &[u8]) -> Option<(u16, u16)> {
    let text = std::str::from_utf8(request).ok()?;
    let value = text.split_once(CLIENT_PORT_KEY)?.1;
    let pair = value
        .split(|c: char| !(c.is_ascii_digit() || c == '-'))
        .next()?;
    let (rtp, rtcp) = pair.split_once('-')?;
    Some((rtp.parse().ok()?, rtcp.parse().ok()?))
}

fn rewrite_client_ports(request: &[u8], from: (u16, u16), to: (u16, u16)) -> Vec<u8> {
    String::from_utf8_lossy(request)
        .replace(
            &format!("{CLIENT_PORT_KEY}{}-{}", from.0, from.1),
            &format!("{CLIENT_PORT_KEY}{}-{}", to.0, to.1),
        )
        .into_bytes()
}

async fn bind_relay_pair() -> (UdpSocket, UdpSocket) {
    loop {
        let rtp = UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind relay rtp");
        let port = rtp.local_addr().expect("relay rtp addr").port();
        if let Ok(rtcp) = UdpSocket::bind(SocketAddr::from((
            [127, 0, 0, 1],
            port.wrapping_add(SERVER_RTP_PORT_GAP),
        )))
        .await
        {
            return (rtp, rtcp);
        }
    }
}

fn spawn_udp_relay(socket: UdpSocket, client_port: u16, capture: Option<Arc<Mutex<CaptureState>>>) {
    tokio::spawn(async move {
        let client = SocketAddr::from(([127, 0, 0, 1], client_port));
        let destination_port = socket.local_addr().expect("relay addr").port();
        let mut buf = [0u8; READ_CHUNK];
        while let Ok((n, source)) = socket.recv_from(&mut buf).await {
            if let Some(capture) = &capture {
                capture
                    .lock()
                    .expect("capture")
                    .packets
                    .push(CapturedPacket {
                        bytes: buf[..n].to_vec(),
                        source,
                        destination_port,
                    });
            }
            let _ = socket.send_to(&buf[..n], client).await;
        }
    });
}

async fn sr_capture_proxy(upstream: SocketAddr, capture: Arc<Mutex<CaptureState>>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind proxy");
    let addr = listener.local_addr().expect("proxy addr");
    tokio::spawn(async move {
        let Ok((client, _)) = listener.accept().await else {
            return;
        };
        let Ok(upstream) = TcpStream::connect(upstream).await else {
            return;
        };
        let (mut client_read, mut client_write) = tokio::io::split(client);
        let (mut upstream_read, mut upstream_write) = tokio::io::split(upstream);
        let udp_capture = Arc::clone(&capture);
        tokio::spawn(async move {
            let mut chunk = [0u8; READ_CHUNK];
            let mut relayed = false;
            loop {
                let Ok(n) = client_read.read(&mut chunk).await else {
                    return;
                };
                if n == 0 {
                    let _ = upstream_write.shutdown().await;
                    return;
                }
                let mut request = chunk[..n].to_vec();
                if !relayed && let Some(ports) = client_ports(&request) {
                    let (rtp_relay, rtcp_relay) = bind_relay_pair().await;
                    let relay_ports = (
                        rtp_relay.local_addr().expect("relay rtp").port(),
                        rtcp_relay.local_addr().expect("relay rtcp").port(),
                    );
                    udp_capture
                        .lock()
                        .expect("capture")
                        .negotiated
                        .push(relay_ports);
                    request = rewrite_client_ports(&request, ports, relay_ports);
                    spawn_udp_relay(rtp_relay, ports.0, None);
                    spawn_udp_relay(rtcp_relay, ports.1, Some(Arc::clone(&udp_capture)));
                    relayed = true;
                }
                if upstream_write.write_all(&request).await.is_err() {
                    return;
                }
            }
        });
        let mut capture_buf = Vec::new();
        let mut chunk = [0u8; READ_CHUNK];
        loop {
            let Ok(n) = upstream_read.read(&mut chunk).await else {
                return;
            };
            if n == 0 {
                let _ = client_write.shutdown().await;
                return;
            }
            record_control_frames(&chunk[..n], &mut capture_buf, &capture);
            if client_write.write_all(&chunk[..n]).await.is_err() {
                return;
            }
        }
    });
    addr
}

async fn connection(stream: TcpStream, peer: SocketAddr, shared: Shared) {
    let log = Arc::clone(&shared.log);
    log.lock().expect("log").accepted += 1;
    let ended = connection_loop(stream, peer, shared).await;
    let settled = {
        let mut served = log.lock().expect("log");
        served.ended.push(ended);
        Arc::clone(&served.settled)
    };
    settled.notify_one();
}

async fn wait_for_connections_to_end(log: &Log) {
    let settled = Arc::clone(&log.lock().expect("log").settled);
    let all_ended = async {
        loop {
            {
                let served = log.lock().expect("log");
                if served.accepted > 0 && served.ended.len() >= served.accepted {
                    return;
                }
            }
            settled.notified().await;
        }
    };
    let _ = tokio::time::timeout(HANG_GUARD, all_ended).await;
}

async fn send_datagram(
    stream: &mut TcpStream,
    server_rtp: &UdpSocket,
    server_rtcp: &UdpSocket,
    peer: SocketAddr,
    spec: &rtsp_runtime::TransportSpec,
    datagram: &[u8],
    rtcp: bool,
) -> std::io::Result<()> {
    if spec.lower_transport == Some(LowerTransport::Tcp) {
        let channel = spec
            .interleaved
            .map_or(if rtcp { 1 } else { 0 }, |(lo, hi)| {
                if rtcp {
                    if hi > lo { hi } else { lo + 1 }
                } else {
                    lo
                }
            });
        let frame = InterleavedFrame::slice_to_bytes(channel, datagram)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        stream.write_all(&frame).await
    } else if let Some((rtp_port, rtcp_port)) = spec.client_port {
        let port = if rtcp {
            if rtcp_port > rtp_port {
                rtcp_port
            } else {
                rtp_port + 1
            }
        } else {
            rtp_port
        };
        let socket = if rtcp { server_rtcp } else { server_rtp };
        socket
            .send_to(datagram, SocketAddr::new(peer.ip(), port))
            .await?;
        Ok(())
    } else {
        Ok(())
    }
}

async fn connection_loop(mut stream: TcpStream, peer: SocketAddr, shared: Shared) -> String {
    let Shared {
        sdp,
        verifier,
        server_rtp,
        server_rtcp,
        server_ports,
        drop_one_in,
        sr_capture: _,
        media_tx,
        log,
    } = shared;
    let config = RtspServerConfig::new(
        rtsp_runtime::RtspLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_head_bytes(64 * 1024)
            .with_max_message_bytes(2 * 1024 * 1024)
            .with_max_inbound_bytes(1024 * 1024)
            .with_max_pending_requests(64)
            .with_max_session_warnings(16)
            .with_min_keepalive_interval(core::time::Duration::from_secs(1))
            .with_max_pending_media_frames(1024)
            .with_max_drain_items(64)
            .with_max_auth_retries(2)
            .with_max_auth_challenges(16),
        broadcast_net::timeouts::Timeouts::for_profile(broadcast_core::Profile::Headend)
            .with_connect(Duration::from_secs(10))
            .with_handshake(Duration::from_secs(10))
            .with_read_idle(Duration::from_secs(30))
            .with_write(Duration::from_secs(10)),
    )
    .with_session_ids(SessionIdSource::counter(1))
    .with_describe_sdp(sdp)
    .with_server_ports(server_ports.0, server_ports.1);
    let mut session = ServerSession::new(config).expect("server session");
    let mut buf = Vec::new();
    let mut chunk = [0u8; READ_CHUNK];
    let mut playing: Option<rtsp_runtime::TransportSpec> = None;
    let mut media_rx: Option<broadcast::Receiver<Vec<u8>>> = None;
    let mut sr_sent = false;
    let mut last_sr: Option<tokio::time::Instant> = None;
    let mut datagram_index = 0usize;
    loop {
        tokio::select! {
            read = stream.read(&mut chunk) => {
                let n = match read {
                    Ok(n) => n,
                    Err(e) => return format!("read failed: {e}"),
                };
                if n == 0 {
                    return "client closed the connection".to_string();
                }
                buf.extend_from_slice(&chunk[..n]);
                while let Some(item) = next_item(&mut buf) {
                    let Some(request) = item else { continue };
                    if let Some(verifier) = &verifier {
                        let headers: Vec<(&str, &str)> = request
                            .headers
                            .iter()
                            .map(|(n, v)| (n.as_str(), v.as_str()))
                            .collect();
                        let ctx = RequestContext::new(&request.method, &request.uri)
                            .with_headers(&headers);
                        if !matches!(verifier.verify(&ctx), AuthResult::Ok) {
                            log.lock().expect("log").unauthorised += 1;
                            let challenge = verifier.challenge_for(&ctx);
                            let reply = format!(
                                "RTSP/1.0 401 Unauthorized\r\nCSeq: {}\r\nWWW-Authenticate: {challenge}\r\n\r\n",
                                request.cseq
                            );
                            if let Err(e) = stream.write_all(reply.as_bytes()).await {
                                return format!("401 reply write failed: {e}");
                            }
                            continue;
                        }
                    }
                    let (reply, events) = match session.handle_request(&request.raw) {
                        Ok(handled) => handled,
                        Err(e) => return format!("request refused: {e}"),
                    };
                    let mut torn_down = false;
                    for event in events {
                        match event {
                            ServerEvent::SessionSetup { transport, .. } => {
                                playing = transport.specs.first().cloned();
                                if let Some(spec) = &playing {
                                    log.lock().expect("log").transport =
                                        Some(spec.lower_transport.unwrap_or(LowerTransport::Udp));
                                }
                            }
                            ServerEvent::RequestAccepted { method, .. } => {
                                log.lock().expect("log").methods.push(method.clone());
                                if method == Method::Play {
                                    media_rx = Some(media_tx.subscribe());
                                }
                                torn_down |= method == Method::Teardown;
                            }
                            _ => {}
                        }
                    }
                    let written = stream.write_all(&reply).await;
                    if torn_down {
                        return "teardown accepted".to_string();
                    }
                    if let Err(e) = written {
                        return format!("reply write failed: {e}");
                    }
                }
            }
            datagram = async {
                match media_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending::<Result<Vec<u8>, broadcast::error::RecvError>>().await,
                }
            }, if session.state() == rtsp_runtime::SessionState::Playing => {
                let Ok(datagram) = datagram else { continue };
                let is_rtp = rtp_timestamp(&datagram).is_some();
                if let Some(ts) = rtp_timestamp(&datagram) {
                    let mut served = log.lock().expect("log");
                    served.timestamps.push(ts);
                    if let Some(ssrc) = datagram.get(RTP_SSRC_AT).and_then(|b| b.try_into().ok()) {
                        served.rtp_ssrc = u32::from_be_bytes(ssrc);
                        if let Some(spec) = &playing
                            && let Some(track) = spec
                                .client_port
                                .map(|ports| ports.0)
                                .or_else(|| spec.interleaved.map(|(rtp, _)| rtp.into()))
                        {
                            let ssrc = served.rtp_ssrc;
                            served.rtp_ssrcs.push((track, ssrc));
                        }
                    }
                }
                let dropped = is_rtp && drop_one_in.is_some_and(|n| datagram_index % n == n - 1);
                datagram_index += 1;
                if dropped {
                    continue;
                }
                let Some(spec) = &playing else { continue };
                let ts = rtp_timestamp(&datagram);
                let due = !sr_sent || last_sr.is_some_and(|at| at.elapsed() >= RTCP_SR_INTERVAL);
                if let (Some(ts), true) = (ts, due) {
                    let report = sender_report(&datagram, std::time::SystemTime::now());
                    let sent = send_datagram(
                        &mut stream,
                        &server_rtp,
                        &server_rtcp,
                        peer,
                        spec,
                        &report,
                        true,
                    )
                    .await;
                    if let Err(e) = sent {
                        return format!("sender report write failed: {e}");
                    }
                    let mut served = log.lock().expect("log");
                    served.sr_rtp_timestamps.push(ts);
                    sr_sent = true;
                    last_sr = Some(tokio::time::Instant::now());
                }
                if let Err(e) = send_datagram(
                    &mut stream,
                    &server_rtp,
                    &server_rtcp,
                    peer,
                    spec,
                    &datagram,
                    false,
                )
                .await
                {
                    return format!("media write failed: {e}");
                }
            }
        }
    }
}

async fn wait_for_sdp(path: &Path) -> String {
    let deadline = tokio::time::Instant::now() + HANG_GUARD;
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && text.contains("\nm=video")
        {
            return text;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "ffmpeg never wrote {path:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn tools_present() -> bool {
    require_tool("ffmpeg", "-version", REQUIRE_EXTERNAL_TOOLS)
        && require_tool("ffprobe", "-version", REQUIRE_EXTERNAL_TOOLS)
}

struct Case {
    transport: &'static str,
    digest: bool,
    password: &'static str,
    via_mediamtx: bool,
}

struct Outcome {
    client_succeeded: bool,
    stderr: String,
    served: Log,
    recorded: std::path::PathBuf,
    relayed: bool,
    server_rtcp_port: u16,
    sr_capture: Arc<Mutex<CaptureState>>,
    _scratch: test_fixtures::process::Scratch,
}

async fn run(case: &Case) -> Outcome {
    run_with(case, None).await
}

async fn run_with(case: &Case, drop_one_in: Option<usize>) -> Outcome {
    let dir = scratch_dir("rtsp-server-ffmpeg");
    let source = UdpSocket::bind("127.0.0.1:0").await.expect("bind source");
    let source_port = source.local_addr().expect("source addr").port();
    let sdp_file = dir.join("source.sdp");
    let mut source_cmd = Command::new(test_fixtures::process::tool("ffmpeg"));
    source_cmd.args(["-v", "error", "-re", "-f", "lavfi", "-i"]);
    source_cmd.arg(format!("testsrc=size=320x240:rate={SOURCE_FRAME_RATE}"));
    source_cmd.args([
        "-pix_fmt",
        "yuv420p",
        "-c:v",
        "libx264",
        "-profile:v",
        "baseline",
    ]);
    source_cmd.args([
        "-bf",
        "0",
        "-g",
        "25",
        "-preset",
        "ultrafast",
        "-tune",
        "zerolatency",
    ]);
    source_cmd.args(["-f", "rtp", "-sdp_file"]);
    source_cmd.arg(&sdp_file);
    source_cmd.arg(format!("rtp://127.0.0.1:{source_port}"));
    let _source = spawn_tied_to_parent(&source_cmd, Stdio::null(), Stdio::null())
        .expect("spawn the RTP source");
    let sdp = wait_for_sdp(&sdp_file)
        .await
        .replace(
            "a=framerate:25\r\n",
            "a=framerate:25\r\na=control:streamid=0\r\n",
        )
        .replace("a=framerate:25\n", "a=framerate:25\na=control:streamid=0\n");

    let sr_capture: Arc<Mutex<CaptureState>> = Arc::default();
    let (media, _) = broadcast::channel(1024);
    let feeder = media.clone();
    let senders = Arc::clone(&sr_capture);
    let feed = tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        while let Ok((n, sender)) = source.recv_from(&mut buf).await {
            senders.lock().expect("capture").rtp_senders.push(sender);
            let _ = feeder.send(buf[..n].to_vec());
        }
    });

    let (server_rtp, server_rtcp) = loop {
        let rtp = Arc::new(
            UdpSocket::bind("127.0.0.1:0")
                .await
                .expect("bind server rtp"),
        );
        let port = rtp.local_addr().expect("server rtp addr").port();
        if let Ok(rtcp) = UdpSocket::bind(SocketAddr::from((
            [127, 0, 0, 1],
            port.wrapping_add(SERVER_RTP_PORT_GAP),
        )))
        .await
        {
            break (rtp, Arc::new(rtcp));
        }
    };
    let rtp_port = server_rtp.local_addr().expect("server rtp addr").port();
    let server_rtcp_port = server_rtcp.local_addr().expect("server rtcp addr").port();
    let verifier = case.digest.then(|| {
        Arc::new(
            Verifier::digest(
                USER,
                PASSWORD,
                REALM,
                DigestLimits::for_profile(broadcast_core::Profile::Headend)
                    .with_nonce_lifetime(NONCE_LIFETIME)
                    .with_nc_capacity(NONCE_CAPACITY),
                jiff::Timestamp::now,
            )
            .expect("digest verifier"),
        )
    });
    let server = serve(Shared {
        sdp,
        verifier,
        server_rtp,
        server_rtcp,
        server_ports: (rtp_port, rtp_port.wrapping_add(SERVER_RTP_PORT_GAP)),
        drop_one_in,
        sr_capture: Arc::clone(&sr_capture),
        media_tx: media.clone(),
        log: Arc::default(),
    })
    .await;

    let userinfo = if case.digest {
        format!("{USER}:{}@", case.password)
    } else {
        String::new()
    };
    let recorded = dir.join("recorded.ts");
    let (client_url, _mediamtx) = if case.via_mediamtx {
        let mediamtx = Mediamtx::start(
            "rtsp-source",
            false,
            &format!(
                "  p:\n    source: rtsp://127.0.0.1:{}/live\n    rtspTransport: {}\n    sourceOnDemand: no\n",
                server.addr.port(),
                case.transport
            ),
        );
        (mediamtx.rtsp_url("p"), Some(mediamtx))
    } else {
        let proxy = sr_capture_proxy(server.addr, Arc::clone(&sr_capture)).await;
        (format!("rtsp://{userinfo}{proxy}/live"), None)
    };
    let output = tokio::task::spawn_blocking({
        let transport = if case.via_mediamtx {
            "tcp"
        } else {
            case.transport
        };
        let recorded = recorded.clone();
        let retries = if case.via_mediamtx {
            MEDIAMTX_READ_ATTEMPTS
        } else {
            1
        };
        move || {
            let mut last = None;
            for _ in 0..retries {
                let out = output_bounded(
                    Command::new(test_fixtures::process::tool("ffmpeg"))
                        .args(["-v", "error", "-rtsp_transport", transport, "-i"])
                        .arg(&client_url)
                        .args([
                            "-t",
                            &RECORD_SECONDS.to_string(),
                            "-map",
                            "0:v:0",
                            "-c",
                            "copy",
                            "-y",
                        ])
                        .arg(&recorded),
                    HANG_GUARD,
                )
                .expect("ffmpeg rtsp client");
                let done = out.status.success();
                last = Some(out);
                if done {
                    break;
                }
                std::thread::sleep(MEDIAMTX_READ_RETRY);
            }
            last.expect("at least one attempt")
        }
    })
    .await
    .expect("client task");
    if !case.via_mediamtx {
        wait_for_connections_to_end(&server.log).await;
    }
    feed.abort();
    Outcome {
        client_succeeded: output.status.success(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        served: server.log,
        recorded,
        relayed: case.via_mediamtx,
        server_rtcp_port,
        sr_capture: Arc::clone(&server.sr_capture),
        _scratch: dir,
    }
}

fn assert_received_what_was_served(outcome: &Outcome, lower: LowerTransport) {
    assert!(
        outcome.client_succeeded,
        "ffmpeg failed: {}",
        outcome.stderr
    );
    let served = outcome.served.lock().expect("log");
    assert_eq!(served.transport, Some(lower), "negotiated transport");
    for expected in [
        Method::Describe,
        Method::Setup,
        Method::Play,
        Method::Teardown,
    ] {
        assert!(
            served.methods.contains(&expected),
            "server never accepted {expected:?}: {:?}, connections ended: {:?}",
            served.methods,
            served.ended
        );
    }
    let sent: Vec<u32> = {
        let mut seen = served.timestamps.clone();
        seen.dedup();
        seen
    };
    let deltas: Vec<u32> = sent.windows(2).map(|w| w[1].wrapping_sub(w[0])).collect();
    assert!(
        deltas
            .iter()
            .all(|d| *d == VIDEO_TICKS_PER_FRAME_25FPS as u32),
        "the source's own timestamps are not one frame apart: {deltas:?}"
    );
    if !outcome.relayed {
        let capture = outcome.sr_capture.lock().expect("capture");
        let mut rtp_ssrcs: Vec<(u16, u32)> = Vec::new();
        for (port, ssrc) in &served.rtp_ssrcs {
            let track = (*port, *ssrc);
            if !rtp_ssrcs.contains(&track) {
                rtp_ssrcs.push(track);
            }
        }
        let mut rtp_senders: Vec<SocketAddr> = Vec::new();
        for sender in &capture.rtp_senders {
            if !rtp_senders.contains(sender) {
                rtp_senders.push(*sender);
            }
        }
        eprintln!(
            "rtsp_server_ffmpeg: RTP SSRCs {rtp_ssrcs:?}, senders {rtp_senders:?}, negotiated {:?}, server RTCP port {}",
            capture.negotiated, outcome.server_rtcp_port
        );
        for packet in &capture.packets {
            let kind = packet
                .bytes
                .get(RTCP_PACKET_TYPE_AT)
                .copied()
                .unwrap_or_default();
            let ssrc = packet
                .bytes
                .get(4..8)
                .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
                .map(u32::from_be_bytes)
                .unwrap_or_default();
            let track = capture
                .negotiated
                .iter()
                .find(|(_, rtcp)| *rtcp == packet.destination_port)
                .map(|(rtp, _)| *rtp);
            eprintln!(
                "rtsp_server_ffmpeg: captured RTCP type={kind} ssrc={ssrc} from={source} to={destination} track_rtp_port={track:?}",
                source = packet.source,
                destination = packet.destination_port
            );
        }
        let reports: Vec<(SenderReport, u16)> = capture
            .packets
            .iter()
            .filter(|packet| {
                lower == LowerTransport::Tcp || packet.source.port() == outcome.server_rtcp_port
            })
            .filter_map(|packet| {
                let report = SenderReport::parse(&packet.bytes).ok()?;
                let (rtp_port, _) = capture
                    .negotiated
                    .iter()
                    .find(|(_, rtcp)| *rtcp == packet.destination_port)?;
                Some((report, *rtp_port))
            })
            .collect();
        assert!(
            !reports.is_empty(),
            "client never captured an RTCP sender report on the negotiated transport"
        );
        for (report, rtp_port) in &reports {
            let track_ssrcs: Vec<u32> = rtp_ssrcs
                .iter()
                .filter(|(port, _)| port == rtp_port)
                .map(|(_, ssrc)| *ssrc)
                .collect();
            assert!(
                !track_ssrcs.is_empty(),
                "no RTP SSRC for negotiated track rtp port {rtp_port}"
            );
            assert!(
                track_ssrcs.iter().all(|ssrc| *ssrc == report.ssrc.get()),
                "captured sender-report SSRC {} does not match track {rtp_port} RTP SSRCs {track_ssrcs:?}",
                report.ssrc.get()
            );
            assert!(
                served.sr_rtp_timestamps.contains(&report.rtp_timestamp),
                "captured sender-report RTP timestamp is not a packet sent at that time"
            );
        }
        let now_ntp = ntp_seconds_now();
        assert!(
            reports
                .iter()
                .all(|(report, _)| report.ntp_msw.abs_diff(now_ntp)
                    <= RTCP_SR_INTERVAL.as_secs() as u32),
            "captured sender-report NTP time is not the time the report was sent"
        );
    }

    drop(served);
    assert_decodable_and_paced(outcome, lower);
}

fn assert_decodable_and_paced(outcome: &Outcome, lower: LowerTransport) {
    assert!(
        outcome.client_succeeded,
        "client failed: {}",
        outcome.stderr
    );
    let served = outcome.served.lock().expect("log");
    let sent: Vec<u32> = {
        let mut seen = served.timestamps.clone();
        seen.dedup();
        seen
    };
    assert_eq!(codec_of(&outcome.recorded, "v:0"), "h264", "video codec");
    let received = packets(&outcome.recorded, "v:0");
    assert!(
        received.len() >= MIN_RECEIVED_FRAMES,
        "only {} frames received",
        received.len()
    );
    eprintln!(
        "rtsp_server_ffmpeg: served {} frames, received {}, lost {}",
        sent.len(),
        received.len(),
        sent.len().saturating_sub(received.len()),
    );
    assert!(
        received.len() <= sent.len()
            && (outcome.relayed
                || lower == LowerTransport::Udp
                || received.len() >= RECORD_SECONDS * SOURCE_FRAME_RATE),
        "received {} frames of {} served, {} wanted",
        received.len(),
        sent.len(),
        RECORD_SECONDS * SOURCE_FRAME_RATE
    );
    let received_deltas: Vec<i64> = received.windows(2).map(|w| w[1].1 - w[0].1).collect();
    if lower == LowerTransport::Udp && !outcome.relayed {
        let lost = sent.len().saturating_sub(received.len());
        assert!(
            lost <= UDP_LOSS_LIMIT_FRAMES,
            "UDP loss {lost} frames exceeds GOP plus slack ({UDP_LOSS_LIMIT_FRAMES})"
        );
        assert_paced_after_udp_startup(&received_deltas);
    } else {
        let settled = received_deltas
            .get(RETIMED_LEAD_DELTAS..)
            .unwrap_or_default();
        assert!(
            settled.iter().all(|d| *d == VIDEO_TICKS_PER_FRAME_25FPS),
            "received timestamps are not one frame apart: {received_deltas:?}"
        );
    }
    assert_decodes_a_keyframe(&outcome.recorded);
}

fn assert_paced_after_udp_startup(deltas: &[i64]) {
    let ticks = VIDEO_TICKS_PER_FRAME_25FPS;
    let guesses = deltas.iter().take_while(|d| **d < ticks / 2).count();
    eprintln!(
        "rtsp_server_ffmpeg: guessed {guesses} start-up frames, rebase {:?}",
        deltas.get(guesses)
    );
    assert!(
        guesses == MAX_GUESSED_FRAMES,
        "ffmpeg guessed {guesses} start-up frames, limit {MAX_GUESSED_FRAMES}: {deltas:?}"
    );
    let (rebase, settled) = deltas[guesses..].split_first().unwrap_or((&0, &[]));
    assert!(
        *rebase > 0,
        "ffmpeg never moved off its guessed start-up timestamps: {deltas:?}"
    );
    assert!(
        settled.len() >= MIN_SETTLED_FRAMES,
        "only {} settled UDP frames: {deltas:?}",
        settled.len()
    );
    let excess_ticks: i64 = settled
        .iter()
        .filter(|d| **d > ticks)
        .map(|d| (*d / ticks - 1) * ticks)
        .sum();
    assert!(
        excess_ticks <= UDP_SETTLED_GAP_LIMIT_FRAMES as i64 * ticks,
        "UDP gap {excess_ticks} ticks exceeds {UDP_SETTLED_GAP_LIMIT_FRAMES} missing frames: {deltas:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ffmpeg_plays_over_tcp_interleaved() {
    if !tools_present() {
        eprintln!("SKIP rtsp_server_ffmpeg: ffmpeg and ffprobe are required");
        return;
    }
    let outcome = run(&Case {
        transport: "tcp",
        digest: false,
        password: PASSWORD,
        via_mediamtx: false,
    })
    .await;
    assert_received_what_was_served(&outcome, LowerTransport::Tcp);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ffmpeg_plays_over_udp() {
    if !tools_present() {
        eprintln!("SKIP rtsp_server_ffmpeg: ffmpeg and ffprobe are required");
        return;
    }
    let outcome = run(&Case {
        transport: "udp",
        digest: false,
        password: PASSWORD,
        via_mediamtx: false,
    })
    .await;
    assert_received_what_was_served(&outcome, LowerTransport::Udp);
}

async fn failure_of_dropping(drop_one_in: usize) -> Option<String> {
    if !tools_present() {
        eprintln!("SKIP rtsp_server_ffmpeg: ffmpeg and ffprobe are required");
        return None;
    }
    let outcome = run_with(
        &Case {
            transport: "udp",
            digest: false,
            password: PASSWORD,
            via_mediamtx: false,
        },
        Some(drop_one_in),
    )
    .await;
    let err = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_decodable_and_paced(&outcome, LowerTransport::Udp)
    }))
    .expect_err("a server dropping frames must fail the UDP pacing gate");
    Some(
        err.downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| err.downcast_ref::<&str>().copied())
            .unwrap_or("")
            .to_string(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropping_every_other_frame_fails_the_udp_loss_bound() {
    if let Some(message) = failure_of_dropping(DROP_EVERY_OTHER).await {
        assert!(message.contains("UDP loss"), "wrong failure: {message}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropping_one_frame_in_ten_fails_the_udp_gap_bound() {
    if let Some(message) = failure_of_dropping(DROP_ONE_IN_TEN).await {
        assert!(message.contains("UDP gap"), "wrong failure: {message}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ffmpeg_plays_over_tcp_interleaved_with_digest() {
    if !tools_present() {
        eprintln!("SKIP rtsp_server_ffmpeg: ffmpeg and ffprobe are required");
        return;
    }
    let outcome = run(&Case {
        transport: "tcp",
        digest: true,
        password: PASSWORD,
        via_mediamtx: false,
    })
    .await;
    assert!(outcome.served.lock().expect("log").unauthorised > 0);
    assert_received_what_was_served(&outcome, LowerTransport::Tcp);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ffmpeg_plays_over_udp_with_digest() {
    if !tools_present() {
        eprintln!("SKIP rtsp_server_ffmpeg: ffmpeg and ffprobe are required");
        return;
    }
    let outcome = run(&Case {
        transport: "udp",
        digest: true,
        password: PASSWORD,
        via_mediamtx: false,
    })
    .await;
    assert!(outcome.served.lock().expect("log").unauthorised > 0);
    assert_received_what_was_served(&outcome, LowerTransport::Udp);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ffmpeg_with_the_wrong_password_is_refused() {
    if !tools_present() {
        eprintln!("SKIP rtsp_server_ffmpeg: ffmpeg and ffprobe are required");
        return;
    }
    let outcome = run(&Case {
        transport: "tcp",
        digest: true,
        password: "wrong",
        via_mediamtx: false,
    })
    .await;
    assert!(!outcome.client_succeeded, "a wrong password was accepted");
    let served = outcome.served.lock().expect("log");
    assert!(
        !served.methods.contains(&Method::Play),
        "PLAY was accepted without valid credentials"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mediamtx_pulls_the_server_over_tcp_interleaved() {
    if !tools_present() || !require_tool("mediamtx", "--version", REQUIRE_EXTERNAL_TOOLS) {
        eprintln!("SKIP rtsp_server_ffmpeg: mediamtx, ffmpeg and ffprobe are required");
        return;
    }
    let outcome = run(&Case {
        transport: "tcp",
        digest: false,
        password: PASSWORD,
        via_mediamtx: true,
    })
    .await;
    assert_decodable_and_paced(&outcome, LowerTransport::Tcp);
    let served = outcome.served.lock().expect("log");
    assert_eq!(
        served.transport,
        Some(LowerTransport::Tcp),
        "negotiated transport"
    );
    assert!(
        served.methods.contains(&Method::Play),
        "{:?}",
        served.methods
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mediamtx_pulls_the_server_over_udp() {
    if !tools_present() || !require_tool("mediamtx", "--version", REQUIRE_EXTERNAL_TOOLS) {
        eprintln!("SKIP rtsp_server_ffmpeg: mediamtx, ffmpeg and ffprobe are required");
        return;
    }
    let outcome = run(&Case {
        transport: "udp",
        digest: false,
        password: PASSWORD,
        via_mediamtx: true,
    })
    .await;
    assert_decodable_and_paced(&outcome, LowerTransport::Udp);
    let served = outcome.served.lock().expect("log");
    assert_eq!(
        served.transport,
        Some(LowerTransport::Udp),
        "negotiated transport"
    );
}

#[test]
fn an_rtcp_packet_is_not_an_rtp_timestamp() {
    let mut rtcp_sender_report = [0u8; 28];
    rtcp_sender_report[0] = 0x80;
    rtcp_sender_report[RTP_PAYLOAD_TYPE_AT] = 200;
    rtcp_sender_report[RTP_TIMESTAMP_AT].copy_from_slice(&0xDEAD_BEEFu32.to_be_bytes());
    assert_eq!(rtp_timestamp(&rtcp_sender_report), None);

    let mut rtp = [0u8; 12];
    rtp[0] = 0x80;
    rtp[RTP_PAYLOAD_TYPE_AT] = 96;
    rtp[RTP_TIMESTAMP_AT].copy_from_slice(&3600u32.to_be_bytes());
    assert_eq!(rtp_timestamp(&rtp), Some(3600));
}
