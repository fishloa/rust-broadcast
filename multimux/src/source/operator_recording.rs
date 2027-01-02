//! What an operator reads when a pull input loses its connection, recorded per input kind and
//! cause: the error of the attempt, the route's `source_error`, and the
//! `multimux_source_failures_total` cause label.
//!
//! Each case runs the real `run_*` of its kind once under `supervise_driver`, against a scripted
//! peer on loopback. The clock is the machine's: the peers answer through real sockets, and a
//! paused clock runs a timeout out while an answer is still on its way. `OPERATOR_RECORDING_BLESS=<file>` writes the recording
//! instead of comparing it.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use broadcast_core::ids::TrackId;
use futures_util::future::BoxFuture;
use media_plane::ts_session::test_support::{build_ts_bytes, trunk_config};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio_util::sync::CancellationToken;

use crate::route::{RouteConfig, RouteHandle};
use crate::source::rtp_udp::{RtpUdpRoute, run_rtp_udp};
use crate::source::rtsp::{RtspRoute, run_rtsp};
use crate::source::srt::{SrtRoute, io_config, run_srt_caller};
use crate::source::ts_http::{TsHttpRoute, run_ts_http};
use crate::source::ts_udp::{TsUdpRoute, run_ts_udp};
use crate::source::{default_timeouts, handshake_policy};

const GOLDEN: &str = include_str!("operator_recording.golden.txt");
const BLESS_ENV: &str = "OPERATOR_RECORDING_BLESS";
const CONNECT: Duration = Duration::from_secs(5);
/// For the cases that test what follows media: however late a busy machine delivers it.
const MEDIA_COMES: Duration = Duration::from_secs(60);
const SHORT_CONNECT: Duration = Duration::from_secs(1);
const READ: Duration = Duration::from_secs(2);
const STALL_AFTER_MEDIA: Duration = Duration::from_secs(10);
const LONG_READ: Duration = Duration::from_secs(60);
const CEILING: Duration = Duration::from_secs(600);
const TS_UNITS: u32 = 10;
const PROMISED_TIMES: usize = 10;
const TS_DATAGRAM_PACKETS: usize = 7;
const TS_PACKET: usize = 188;
const PEER_REQUEST_BYTES: usize = 4096;
const MEDIA_SPACING: Duration = Duration::from_millis(10);
const SENDS: usize = 20;
const SEND_SPACING: Duration = Duration::from_millis(50);
const SRT_MEDIA_UNITS: u32 = 40;

type Run = Box<
    dyn FnOnce(String, Arc<RouteHandle>, CancellationToken) -> BoxFuture<'static, crate::Result<()>>
        + Send,
>;

fn scrub(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = ["127.0.0.1:", "localhost:", "(os error "]
        .iter()
        .filter_map(|needle| rest.find(needle).map(|at| (at, *needle)))
        .min()
    {
        let (at, needle) = at;
        let (head, tail) = rest.split_at(at + needle.len());
        out.push_str(head);
        let digits = tail.chars().take_while(char::is_ascii_digit).count();
        out.push_str(if needle.ends_with(':') {
            "<port>"
        } else {
            "<n>"
        });
        rest = &tail[digits..];
    }
    out.push_str(rest);
    out.replace(
        &format!("no data within {STALL_AFTER_MEDIA:?}"),
        "no data within <stall>",
    )
}

async fn record(kind: &str, cause: &str, run: Run) -> String {
    let metrics = crate::prometheus::install();
    let name = format!("rec-{kind}-{}", cause.replace(' ', "-"));
    let seen: Arc<Mutex<(Option<String>, String)>> = Arc::default();
    let handle = Arc::new(RouteHandle::new(
        RouteConfig::default()
            .with_target_duration(Duration::from_secs(4))
            .with_part_target(Duration::from_millis(500))
            .with_window_segments(4),
    ));
    let cancel = CancellationToken::new();
    let run = Arc::new(Mutex::new(Some(run)));
    let attempt = {
        let (seen, cancel, name) = (Arc::clone(&seen), cancel.clone(), name.clone());
        move |handle: Arc<RouteHandle>| {
            let run = run.lock().expect("lock").take().expect("one attempt");
            let (seen, cancel, name) = (Arc::clone(&seen), cancel.clone(), name.clone());
            Box::pin(async move {
                let result =
                    tokio::time::timeout(CEILING, run(name, handle.clone(), cancel.clone()))
                        .await
                        .expect("the attempt ends inside the ceiling");
                *seen.lock().expect("lock") = (
                    result.as_ref().err().map(ToString::to_string),
                    format!("{:?}", handle.health()),
                );
                cancel.cancel();
                result
            }) as Pin<Box<dyn Future<Output = crate::Result<()>> + Send>>
        }
    };
    let backoff = crate::origin::supervisor::Backoff::new(
        Duration::from_millis(1),
        Duration::from_millis(1),
        1.0,
        crate::config::DEFAULT_HEALTHY_CONNECTION,
    );
    crate::origin::supervisor::supervise_driver(
        attempt,
        Arc::clone(&handle),
        backoff,
        name.clone(),
        cancel,
    )
    .await;
    let (error, health) = seen.lock().expect("lock").clone();
    let failures = metrics
        .render()
        .lines()
        .find(|line| {
            line.starts_with(crate::prometheus::SOURCE_FAILURES_TOTAL)
                && line.contains(&format!("route=\"{name}\""))
        })
        .and_then(|line| {
            let label = line.split("cause=\"").nth(1)?.split('"').next()?;
            let count = line.rsplit(' ').next()?;
            Some(format!("cause={label} count={count}"))
        });
    format!(
        "[{kind}] {cause}\n  error: {}\n  source_error: {}\n  failures_total: {}\n  health: {health}\n",
        error.as_deref().map_or_else(|| "none".to_owned(), scrub),
        handle
            .source_error()
            .as_deref()
            .map_or_else(|| "none".to_owned(), scrub),
        failures.as_deref().unwrap_or("none"),
    )
}

enum Case {
    Run(&'static str, &'static str, Run),
    Na(String),
}

fn na(kind: &str, cause: &str, why: &str) -> Case {
    Case::Na(format!("[{kind}] {cause}\n  not applicable: {why}\n"))
}

async fn tcp_peer<F, Fut>(script: F) -> u16
where
    F: FnOnce(TcpStream) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        script(stream).await;
    });
    port
}

async fn read_some(stream: &mut TcpStream) -> Vec<u8> {
    let mut buf = vec![0u8; PEER_REQUEST_BYTES];
    let n = stream.read(&mut buf).await.unwrap_or(0);
    buf.truncate(n);
    buf
}

fn ts_media() -> Vec<u8> {
    build_ts_bytes(TrackId::new(1), 0xAB, TS_UNITS)
}

fn chunked(bytes: &[u8]) -> Vec<u8> {
    [format!("{:x}\r\n", bytes.len()).as_bytes(), bytes, b"\r\n"].concat()
}

const CHUNKED_HEAD: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nTransfer-Encoding: chunked\r\n\r\n";

fn status_answer(status: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes()
}

fn ts_http(url: String, connect: Duration, read: Duration) -> Run {
    Box::new(move |name, handle, cancel| {
        Box::pin(async move {
            let route = TsHttpRoute::new(name, url).with_timeouts(
                default_timeouts()
                    .with_connect(connect)
                    .with_read_idle(read),
            );
            run_ts_http(
                &route,
                trunk_config(),
                handshake_policy(connect),
                &handle,
                cancel,
            )
            .await
        })
    })
}

async fn ts_http_cases() -> Vec<Case> {
    let url = |port: u16, scheme: &str| format!("{scheme}://127.0.0.1:{port}/stream.ts");
    let media = ts_media();
    let mut out = Vec::new();
    let mut add = |cause: &'static str, run: Run| out.push((cause, run));

    add(
        "connect refused",
        ts_http(
            url(test_fixtures::process::refusing_tcp_port(), "http"),
            MEDIA_COMES,
            LONG_READ,
        ),
    );
    let port = tcp_peer(|mut s| async move {
        read_some(&mut s).await;
        let _ = s.write_all(&status_answer("400 Bad Request")).await;
    })
    .await;
    add(
        "tls failure",
        ts_http(url(port, "https"), MEDIA_COMES, LONG_READ),
    );
    let port = tcp_peer(|mut s| async move {
        read_some(&mut s).await;
    })
    .await;
    add(
        "closed before media, no answer",
        ts_http(url(port, "http"), MEDIA_COMES, LONG_READ),
    );
    let port = tcp_peer(|mut s| async move {
        read_some(&mut s).await;
        let _ = s.write_all(CHUNKED_HEAD).await;
    })
    .await;
    add(
        "closed before media, after the headers",
        ts_http(url(port, "http"), MEDIA_COMES, LONG_READ),
    );
    let pat = media[..TS_PACKET].to_vec();
    let port = tcp_peer(move |mut s| async move {
        read_some(&mut s).await;
        let _ = s.write_all(CHUNKED_HEAD).await;
        let _ = s.write_all(&chunked(&pat)).await;
        std::future::pending::<()>().await;
    })
    .await;
    add(
        "no media within the connect timeout",
        ts_http(url(port, "http"), SHORT_CONNECT, LONG_READ),
    );
    let body = media.clone();
    let port = tcp_peer(move |mut s| async move {
        read_some(&mut s).await;
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {}\r\n\r\n",
            body.len() * PROMISED_TIMES
        );
        let _ = s.write_all(head.as_bytes()).await;
        let _ = s.write_all(&body).await;
        std::future::pending::<()>().await;
    })
    .await;
    add(
        "stalled after media",
        ts_http(url(port, "http"), MEDIA_COMES, STALL_AFTER_MEDIA),
    );
    let body = media.clone();
    let port = tcp_peer(move |mut s| async move {
        read_some(&mut s).await;
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {}\r\n\r\n",
            body.len() * PROMISED_TIMES
        );
        let _ = s.write_all(head.as_bytes()).await;
        let _ = s.write_all(&body).await;
    })
    .await;
    add(
        "cut short",
        ts_http(url(port, "http"), MEDIA_COMES, LONG_READ),
    );
    for (cause, status) in [
        ("refused with a status 503", "503 Service Unavailable"),
        ("refused with a status 404", "404 Not Found"),
        ("refused with a status 401", "401 Unauthorized"),
        ("refused with a status 403", "403 Forbidden"),
    ] {
        let port = tcp_peer(move |mut s| async move {
            read_some(&mut s).await;
            let _ = s.write_all(&status_answer(status)).await;
        })
        .await;
        let (connect, read) = if status.starts_with("503") {
            (CONNECT, LONG_READ)
        } else {
            (MEDIA_COMES, LONG_READ)
        };
        add(cause, ts_http(url(port, "http"), connect, read));
    }
    let body = media;
    let port = tcp_peer(move |mut s| async move {
        read_some(&mut s).await;
        let _ = s.write_all(CHUNKED_HEAD).await;
        let _ = s.write_all(&chunked(&body)).await;
        let _ = s.write_all(b"0\r\n\r\n").await;
    })
    .await;
    add(
        "ended by the server",
        ts_http(url(port, "http"), MEDIA_COMES, LONG_READ),
    );
    let mut lines = Vec::new();
    for (cause, run) in out {
        lines.push(Case::Run("ts_http", cause, run));
    }
    lines
}

fn rtsp(url: String, connect: Duration, read: Duration) -> Run {
    Box::new(move |name, handle, cancel| {
        Box::pin(async move {
            let route = crate::source::rtsp::tests::rtsp1(RtspRoute::new(name, url)).with_timeouts(
                default_timeouts()
                    .with_connect(connect)
                    .with_read_idle(read),
            );
            Err(run_rtsp(
                &route,
                trunk_config(),
                handshake_policy(connect),
                &handle,
                cancel,
            )
            .await)
        })
    })
}

const RTSP_SESSION: &str = "Session: 12345678\r\n";

async fn rtsp_answer(stream: &mut TcpStream, status: &str) -> bool {
    use crate::source::rtsp::tests::{rtsp_response, sdp_body};
    let request = String::from_utf8_lossy(&read_some(stream).await).to_string();
    let method = request.split_whitespace().next().unwrap_or("").to_owned();
    let cseq: u32 = request
        .lines()
        .find_map(|line| line.strip_prefix("CSeq:"))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    let answer = match method.as_str() {
        "" => return false,
        "DESCRIBE" if status != "200 OK" => rtsp_response(cseq, status, "", ""),
        "DESCRIBE" => rtsp_response(
            cseq,
            "200 OK",
            "Content-Type: application/sdp\r\n",
            &sdp_body(),
        ),
        "SETUP" => rtsp_response(
            cseq,
            "200 OK",
            &format!("{RTSP_SESSION}Transport: RTP/AVP/TCP;interleaved=0-1\r\n"),
            "",
        ),
        "PLAY" => rtsp_response(cseq, "200 OK", RTSP_SESSION, ""),
        _ => rtsp_response(cseq, "200 OK", RTSP_SESSION, ""),
    };
    stream.write_all(&answer).await.is_ok()
}

async fn rtsp_until_play(stream: &mut TcpStream) {
    for _ in 0..3 {
        if !rtsp_answer(stream, "200 OK").await {
            return;
        }
    }
}

async fn rtsp_media(stream: &mut TcpStream) {
    use crate::source::rtp_udp::tests::h264_rtp_packet;
    let (idr, non1, non2) = (
        [0x65u8, 0xAA, 0xBB],
        [0x41u8, 0xAA, 0xBB],
        [0x41u8, 0xCC, 0xDD],
    );
    for (i, (ts, nal)) in [(1000u32, &idr), (4000, &non1), (7000, &non2)]
        .into_iter()
        .enumerate()
    {
        let packet = h264_rtp_packet(1 + u16::try_from(i).unwrap_or(0), ts, true, nal);
        let frame = rtsp_runtime::interleaved::InterleavedFrame::new(0, packet)
            .to_bytes()
            .expect("frame");
        let _ = stream.write_all(&frame).await;
        tokio::time::sleep(MEDIA_SPACING).await;
    }
}

async fn end_gracefully(mut stream: TcpStream) {
    let _ = stream.shutdown().await;
    std::future::pending::<()>().await;
}

async fn rtsp_cases() -> Vec<Case> {
    let url = |port: u16, scheme: &str| format!("{scheme}://127.0.0.1:{port}/stream");
    let mut out = Vec::new();
    let mut add = |cause: &'static str, run: Run| out.push((cause, run));

    add(
        "connect refused",
        rtsp(
            url(test_fixtures::process::refusing_tcp_port(), "rtsp"),
            MEDIA_COMES,
            LONG_READ,
        ),
    );
    let port = tcp_peer(|mut s| async move {
        read_some(&mut s).await;
    })
    .await;
    add(
        "tls failure",
        rtsp(url(port, "rtsps"), MEDIA_COMES, LONG_READ),
    );
    let port = tcp_peer(|mut s| async move {
        read_some(&mut s).await;
    })
    .await;
    add(
        "closed before media, no answer",
        rtsp(url(port, "rtsp"), CONNECT, LONG_READ),
    );
    let port = tcp_peer(|mut s| async move {
        rtsp_until_play(&mut s).await;
        end_gracefully(s).await;
    })
    .await;
    add(
        "closed before media, after PLAY",
        rtsp(url(port, "rtsp"), CONNECT, LONG_READ),
    );
    let port = tcp_peer(|mut s| async move {
        rtsp_until_play(&mut s).await;
        std::future::pending::<()>().await;
    })
    .await;
    add(
        "no media within the connect timeout",
        rtsp(url(port, "rtsp"), CONNECT, LONG_READ),
    );
    let port = tcp_peer(|mut s| async move {
        rtsp_until_play(&mut s).await;
        rtsp_media(&mut s).await;
        std::future::pending::<()>().await;
    })
    .await;
    add(
        "stalled after media",
        rtsp(url(port, "rtsp"), MEDIA_COMES, STALL_AFTER_MEDIA),
    );
    for (cause, status) in [
        ("refused with a status 503", "503 Service Unavailable"),
        ("refused with a status 404", "404 Not Found"),
        ("refused with a status 401", "401 Unauthorized"),
        ("refused with a status 403", "403 Forbidden"),
    ] {
        let port = tcp_peer(move |mut s| async move {
            rtsp_answer(&mut s, status).await;
        })
        .await;
        add(cause, rtsp(url(port, "rtsp"), MEDIA_COMES, LONG_READ));
    }
    let port = tcp_peer(|mut s| async move {
        rtsp_until_play(&mut s).await;
        rtsp_media(&mut s).await;
        end_gracefully(s).await;
    })
    .await;
    add(
        "ended by the server",
        rtsp(url(port, "rtsp"), MEDIA_COMES, LONG_READ),
    );
    let mut lines = Vec::new();
    for (cause, run) in out {
        lines.push(Case::Run("rtsp", cause, run));
    }
    lines
}

fn ts_udp(addr: String, connect: Duration, read: Duration) -> Run {
    Box::new(move |name, handle, cancel| {
        Box::pin(async move {
            let route = TsUdpRoute::new(name, addr).with_timeouts(
                default_timeouts()
                    .with_connect(connect)
                    .with_read_idle(read),
            );
            Err(run_ts_udp(
                &route,
                trunk_config(),
                handshake_policy(connect),
                &handle,
                cancel,
            )
            .await)
        })
    })
}

fn rtp_udp(addr: String, connect: Duration, read: Duration) -> Run {
    Box::new(move |name, handle, cancel| {
        Box::pin(async move {
            let route = RtpUdpRoute::new(name, addr, crate::source::rtp_udp::tests::sdp_body())
                .with_timeouts(
                    default_timeouts()
                        .with_connect(connect)
                        .with_read_idle(read),
                );
            Err(run_rtp_udp(
                &route,
                trunk_config(),
                handshake_policy(connect),
                &handle,
                cancel,
            )
            .await)
        })
    })
}

fn free_udp_addr() -> std::net::SocketAddr {
    ([127, 0, 0, 1], test_fixtures::process::free_udp_port()).into()
}

/// `run` with a peer that starts to send to `addr` when the run starts, not while the other cases
/// are still being set up.
fn fed(addr: std::net::SocketAddr, datagrams: Vec<Vec<u8>>, run: Run) -> Run {
    Box::new(move |name, handle, cancel| {
        send_for_a_while(addr, datagrams);
        run(name, handle, cancel)
    })
}

fn send_for_a_while(addr: std::net::SocketAddr, datagrams: Vec<Vec<u8>>) {
    tokio::spawn(async move {
        let sender = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
        for _ in 0..SENDS {
            for datagram in &datagrams {
                let _ = sender.send_to(datagram, addr).await;
            }
            tokio::time::sleep(SEND_SPACING).await;
        }
    });
}

async fn udp_cases() -> Vec<Case> {
    use crate::source::rtp_udp::tests::h264_rtp_packet;
    let mut lines = Vec::new();
    let addr = free_udp_addr();
    lines.push(Case::Run(
        "ts_udp",
        "no media within the connect timeout",
        ts_udp(addr.to_string(), SHORT_CONNECT, LONG_READ),
    ));
    let addr = free_udp_addr();
    let datagrams = ts_media()
        .chunks(TS_DATAGRAM_PACKETS * TS_PACKET)
        .map(<[u8]>::to_vec)
        .collect();
    lines.push(Case::Run(
        "ts_udp",
        "stalled after media",
        fed(
            addr,
            datagrams,
            ts_udp(addr.to_string(), MEDIA_COMES, STALL_AFTER_MEDIA),
        ),
    ));
    let addr = free_udp_addr();
    lines.push(Case::Run(
        "rtp_udp",
        "no media within the connect timeout",
        rtp_udp(addr.to_string(), SHORT_CONNECT, LONG_READ),
    ));
    let addr = free_udp_addr();
    let (idr, non1, non2) = (
        [0x65u8, 0xAA, 0xBB],
        [0x41u8, 0xAA, 0xBB],
        [0x41u8, 0xCC, 0xDD],
    );
    let packets = [(1000u32, &idr), (4000, &non1), (7000, &non2)]
        .into_iter()
        .enumerate()
        .map(|(i, (ts, nal))| h264_rtp_packet(1 + u16::try_from(i).unwrap_or(0), ts, true, nal))
        .collect();
    lines.push(Case::Run(
        "rtp_udp",
        "stalled after media",
        fed(
            addr,
            packets,
            rtp_udp(addr.to_string(), MEDIA_COMES, STALL_AFTER_MEDIA),
        ),
    ));
    for kind in ["ts_udp", "rtp_udp"] {
        for cause in [
            "connect refused",
            "tls failure",
            "closed before media",
            "cut short",
            "refused with a status",
            "ended by the server",
        ] {
            lines.push(na(
                kind,
                cause,
                "a datagram input has no connection to lose",
            ));
        }
    }
    lines
}

fn srt(remote: String, connect: Duration, read: Duration) -> Run {
    Box::new(move |name, handle, cancel| {
        Box::pin(async move {
            let route = SrtRoute::new_caller(name, remote).with_timeouts(
                default_timeouts()
                    .with_connect(connect)
                    .with_handshake(connect)
                    .with_read_idle(read),
            );
            run_srt_caller(
                &route,
                trunk_config(),
                handshake_policy(connect),
                &handle,
                cancel,
            )
            .await
        })
    })
}

async fn srt_listener() -> (srt_runtime::io::SrtListener, std::net::SocketAddr) {
    let listener = srt_runtime::io::SrtListener::bind(
        "127.0.0.1:0",
        srt_runtime::io::SrtSocketConfig::new(
            srt_runtime::HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            io_config(),
            broadcast_net::net::UdpOptions::new(),
        ),
    )
    .await
    .expect("listener");
    let addr = listener.local_addr().expect("addr");
    (listener, addr)
}

async fn srt_send_media(socket: &mut srt_runtime::io::SrtSocket) -> bool {
    for chunk in build_ts_bytes(TrackId::new(1), 0xAA, SRT_MEDIA_UNITS)
        .chunks(TS_DATAGRAM_PACKETS * TS_PACKET)
    {
        if socket.send(chunk).await.is_err() {
            return false;
        }
        tokio::time::sleep(MEDIA_SPACING).await;
    }
    true
}

fn srt_with_media_peer<F, Fut>(connect: Duration, read: Duration, after_media: F) -> Run
where
    F: FnOnce(srt_runtime::io::SrtSocket, CancellationToken) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    Box::new(move |name, handle, cancel| {
        Box::pin(async move {
            let (mut listener, addr) = srt_listener().await;
            let peer_handle = Arc::clone(&handle);
            let peer_cancel = cancel.clone();
            tokio::spawn(async move {
                let Ok(mut socket) = listener.accept().await else {
                    return;
                };
                let first_trunk = peer_handle.await_first_trunk();
                tokio::pin!(first_trunk);
                loop {
                    tokio::select! {
                        biased;
                        () = peer_cancel.cancelled() => return,
                        _ = &mut first_trunk => break,
                        sent = srt_send_media(&mut socket) => {
                            if !sent {
                                return;
                            }
                        }
                    }
                }
                after_media(socket, peer_cancel).await;
            });
            let route = SrtRoute::new_caller(name, addr.to_string()).with_timeouts(
                default_timeouts()
                    .with_connect(connect)
                    .with_handshake(connect)
                    .with_read_idle(read),
            );
            run_srt_caller(
                &route,
                trunk_config(),
                handshake_policy(connect),
                &handle,
                cancel,
            )
            .await
        })
    })
}

async fn srt_cases() -> Vec<Case> {
    let mut lines = Vec::new();
    let refused = test_fixtures::process::free_udp_port();
    lines.push(Case::Run(
        "srt",
        "connect refused",
        srt(format!("127.0.0.1:{refused}"), LONG_READ, READ),
    ));
    let blackhole = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
    let remote = blackhole.local_addr().expect("addr").to_string();
    tokio::spawn(async move {
        let _held = blackhole;
        std::future::pending::<()>().await;
    });
    lines.push(Case::Run(
        "srt",
        "no media within the connect timeout",
        srt(remote, SHORT_CONNECT, LONG_READ),
    ));
    lines.push(na("srt", "tls failure", "SRT has no TLS"));
    let (mut listener, addr) = srt_listener().await;
    tokio::spawn(async move {
        let _socket = listener.accept().await.expect("accepted");
    });
    lines.push(Case::Run(
        "srt",
        "closed before media",
        srt(addr.to_string(), CONNECT, LONG_READ),
    ));
    lines.push(Case::Run(
        "srt",
        "stalled after media",
        srt_with_media_peer(
            MEDIA_COMES,
            STALL_AFTER_MEDIA,
            |socket, cancel| async move {
                let _socket = socket;
                cancel.cancelled().await;
            },
        ),
    ));
    lines.push(na("srt", "cut short", "an SRT stream has no length"));
    lines.push(na(
        "srt",
        "refused with a status",
        "the peer's refusal is a handshake rejection, recorded below",
    ));
    lines.push(Case::Run(
        "srt",
        "ended by the server",
        srt_with_media_peer(MEDIA_COMES, LONG_READ, |mut socket, _cancel| async move {
            let _ = socket.close().await;
        }),
    ));
    lines
}

#[tokio::test]
async fn what_an_operator_reads_for_each_input_kind_and_cause() {
    let mut cases = Vec::new();
    cases.extend(ts_http_cases().await);
    cases.extend(rtsp_cases().await);
    cases.extend(udp_cases().await);
    cases.extend(srt_cases().await);
    let recorded = cases.into_iter().map(|case| async move {
        match case {
            Case::Run(kind, cause, run) => record(kind, cause, run).await,
            Case::Na(text) => text,
        }
    });
    let recording = futures_util::future::join_all(recorded).await.concat();
    if let Ok(path) = std::env::var(BLESS_ENV) {
        std::fs::write(path, &recording).expect("write the recording");
        return;
    }
    let differing = differing_cases(&recording, GOLDEN);
    assert!(differing.is_empty(), "{}", differing.join("\n"));
}

fn cases_of(recording: &str) -> Vec<&str> {
    let mut starts: Vec<usize> = recording
        .match_indices("\n[")
        .map(|(at, _)| at + 1)
        .collect();
    starts.insert(0, 0);
    starts.push(recording.len());
    starts.windows(2).map(|w| &recording[w[0]..w[1]]).collect()
}

fn differing_cases(recording: &str, golden: &str) -> Vec<String> {
    let (got, want) = (cases_of(recording), cases_of(golden));
    let mut out = Vec::new();
    if got.len() != want.len() {
        out.push(format!(
            "{} cases recorded, {} in the golden",
            got.len(),
            want.len()
        ));
    }
    for (got, want) in got.iter().zip(&want) {
        if got != want {
            out.push(format!("--- golden\n{want}+++ recorded\n{got}"));
        }
    }
    out
}
