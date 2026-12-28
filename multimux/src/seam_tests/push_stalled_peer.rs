//! A push output whose peer stops reading in mid-stream for a few seconds,
//! for a minute, or for ever, and one that closes after half a message.
//!
//! The route is a looping file source with `llhls` beside the push, so the
//! other output can be watched while the push is stuck. Measured: the live
//! bytes of the process, that the LL-HLS playlist keeps moving, and whether
//! the push comes back (media received again) once the peer resumes reading.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::config::{Config, InputSpec, Route};
use crate::dvr::DvrConfig;
use crate::output::OutputKind;
use crate::registry::SchemeRegistry;
use crate::support::listener::bind_tcp;
use crate::support::shared_it::{fixture_string, poll_until_extinf};
use rtmp_runtime::message::{MessageTypeId, ProtocolControl};
use rtmp_runtime::server::{ServerEvent, ServerSession as RtmpSession};
use rtsp_runtime::{RtspServerConfig, ServerSession, SessionIdSource};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const GUARD: Duration = Duration::from_secs(40);
/// How long the peer takes to stop reading after the first media arrives.
const STALL_SETTLE: Duration = Duration::from_millis(200);
/// The push's own write bound (`PUSH_FLUSH_TIMEOUT`): a stall longer than this
/// reconnects.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(10);

fn route_with(outputs: Vec<OutputKind>) -> Route {
    Route {
        damage_policy: Default::default(),
        name: "cam".to_string(),
        input: InputSpec::File {
            path: fixture_string("ts/h264-aac.ts"),
            loop_file: true,
        },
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

fn config(bind: SocketAddr, outputs: Vec<OutputKind>) -> Config {
    Config::default()
        .with_bind(bind.to_string())
        .with_target_duration(Duration::from_millis(500))
        .with_part_target(Duration::from_millis(100))
        .with_window_segments(8)
        .with_routes(vec![route_with(outputs)])
}

fn serve(config: Config, bind_listener: TcpListener) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let _ = crate::Server::new(
            crate::ServeRequest::new(config)
                .with_registry(SchemeRegistry::new())
                .with_prebound_media(bind_listener),
        )
        .serve()
        .await;
    })
}

/// What the peer saw across every connection: how many were opened, whether
/// it stopped reading at some point, and the media bytes received after the
/// stall started (if any).
#[derive(Default)]
struct PeerSeen {
    connections: AtomicUsize,
    /// Whether the peer reads from the socket right now.
    reading: AtomicBool,
    media_bytes_after_resume: AtomicU64,
    media_bytes: AtomicU64,
    resumed: AtomicBool,
}

impl PeerSeen {
    fn new() -> Arc<Self> {
        let seen = Arc::new(Self::default());
        seen.reading.store(true, Ordering::SeqCst);
        seen
    }

    /// From now on the peer does not read.
    fn stop_reading(&self) {
        self.reading.store(false, Ordering::SeqCst);
    }

    /// From now on the peer reads again, and counts what it reads as media
    /// received after the resume.
    fn start_reading(&self) {
        self.resumed.store(true, Ordering::SeqCst);
        self.reading.store(true, Ordering::SeqCst);
    }

    fn count_media(&self, bytes: usize) {
        self.media_bytes.fetch_add(bytes as u64, Ordering::SeqCst);
        if self.resumed.load(Ordering::SeqCst) {
            self.media_bytes_after_resume
                .fetch_add(bytes as u64, Ordering::SeqCst);
        }
    }
}

/// Serve RTMP: a real publish handshake, and media after it while `seen`
/// says the peer reads. While it does not, the peer leaves the socket alone
/// so the TCP window fills.
async fn serve_rtmp_connection(mut sock: tokio::net::TcpStream, seen: Arc<PeerSeen>) {
    let mut session = RtmpSession::new(rtmp_runtime::server::RtmpServerConfig::for_profile(
        broadcast_core::Profile::Server,
    ));
    let mut buf = vec![0u8; 65536];
    let mut published = false;
    loop {
        if published && !seen.reading.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
            continue;
        }
        let n = match sock.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        let Ok((out, events)) = session.handle_data(&buf[..n]) else {
            return;
        };
        if !out.is_empty() && sock.write_all(&out).await.is_err() {
            return;
        }
        for event in events {
            match event {
                ServerEvent::Publish { .. } => published = true,
                ServerEvent::Media { flv } => seen.count_media(flv.len()),
                _ => {}
            }
        }
    }
}

/// Serve RTSP: a real `ServerSession` answers `OPTIONS`, `ANNOUNCE`,
/// `SETUP` and `RECORD`; after that the peer reads requests and interleaved
/// frames only while `seen` says it reads.
async fn serve_rtsp_connection(mut sock: tokio::net::TcpStream, seen: Arc<PeerSeen>) {
    let mut session = ServerSession::new(
        RtspServerConfig::new(
            rtsp_runtime::RtspLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_head_bytes(64 * 1024)
                .with_max_message_bytes(2 * 1024 * 1024)
                .with_max_inbound_bytes(1024 * 1024)
                .with_max_pending_requests(64)
                .with_max_session_warnings(16)
                .with_min_keepalive_interval(Duration::from_secs(1))
                .with_max_pending_media_frames(1024)
                .with_max_drain_items(64)
                .with_max_auth_retries(3)
                .with_max_auth_challenges(16),
            broadcast_net::timeouts::Timeouts::for_profile(broadcast_core::Profile::Headend)
                .with_connect(Duration::from_secs(10))
                .with_handshake(Duration::from_secs(10))
                .with_read_idle(Duration::from_secs(30))
                .with_write(Duration::from_secs(10)),
        )
        .with_session_ids(SessionIdSource::counter(1)),
    )
    .expect("a server session");
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 8192];
    let mut recording = false;
    loop {
        if recording && !seen.reading.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
            continue;
        }
        let n = match sock.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        loop {
            if buf.first() == Some(&b'$') {
                if buf.len() < 4 {
                    break;
                }
                let len = usize::from(buf[2]) << 8 | usize::from(buf[3]);
                if buf.len() < 4 + len {
                    break;
                }
                buf.drain(..4 + len);
                seen.count_media(len);
                continue;
            }
            let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
                break;
            };
            let head_len = end + 4;
            let headers = String::from_utf8_lossy(&buf[..head_len]).into_owned();
            let body_len = headers
                .lines()
                .find_map(|l| {
                    let (name, value) = l.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            if buf.len() < head_len + body_len {
                break;
            }
            let request: Vec<u8> = buf.drain(..head_len + body_len).collect();
            let response = session
                .handle_request(&request)
                .ok()
                .map(|(response, _)| response)
                .unwrap_or_default();
            if response.is_empty() || sock.write_all(&response).await.is_err() {
                return;
            }
            if headers.starts_with("RECORD ") {
                recording = true;
            }
        }
    }
}

fn spawn_peer<F, Fut>(
    listener: TcpListener,
    seen: Arc<PeerSeen>,
    serve_one: F,
) -> tokio::task::JoinHandle<()>
where
    F: Fn(tokio::net::TcpStream, Arc<PeerSeen>) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let serve_one = Arc::new(serve_one);
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                return;
            };
            seen.connections.fetch_add(1, Ordering::SeqCst);
            let seen = Arc::clone(&seen);
            let serve_one = Arc::clone(&serve_one);
            tokio::spawn(async move { serve_one(sock, seen).await });
        }
    })
}

fn live_mb() -> usize {
    crate::seam_tests::mp4_file_memory::A.live() >> 20
}

/// Wait until `condition()` or `budget`, returning whether it held.
async fn wait_for(budget: Duration, condition: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + budget;
    while !condition() {
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    true
}

// --- RTMP ---

fn rtmp_url(addr: SocketAddr) -> String {
    format!("rtmp://{addr}/live/SECRETKEY")
}

fn rtmp_rtmp_push(addr: SocketAddr) -> OutputKind {
    OutputKind::RtmpPush {
        tls: Default::default(),
        url: rtmp_url(addr),
        format: None,
        reconnect: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_rtmp_peer_that_stops_reading_for_five_seconds_keeps_the_connection_and_resumes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind rtmp");
    let addr = listener.local_addr().expect("addr");
    let seen = PeerSeen::new();
    let _peer = spawn_peer(listener, Arc::clone(&seen), serve_rtmp_connection);
    let (bind_addr, bind_listener) = bind_tcp();
    let server = serve(
        config(bind_addr, vec![OutputKind::LlHls, rtmp_rtmp_push(addr)]),
        bind_listener,
    );

    let client = crate::support::http::client();
    let playlist_url = format!("http://{bind_addr}/cam/media.m3u8");
    assert!(
        wait_for(GUARD, || seen.media_bytes.load(Ordering::SeqCst) > 0).await,
        "the push never delivered media"
    );
    tokio::time::sleep(STALL_SETTLE).await;
    let live_before = live_mb();
    seen.stop_reading();
    // The other output keeps moving during the stall.
    let playlist_before = poll_until_extinf(&client, &playlist_url).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let playlist_after = poll_until_extinf(&client, &playlist_url).await;
    assert!(
        playlist_after.contains("#EXTINF:"),
        "the LL-HLS playlist stopped during the stall"
    );
    assert_ne!(
        playlist_after, playlist_before,
        "the LL-HLS playlist did not advance during the 5 s stall"
    );
    let live_after_stall = live_mb();
    seen.start_reading();
    let resumed = wait_for(Duration::from_secs(10), || {
        seen.media_bytes_after_resume.load(Ordering::SeqCst) > 0
    })
    .await;
    println!(
        "rtmp 5 s stall: connections {}, media before {} KB, after resume {} KB, live {live_before}->{live_after_stall}->{} MB",
        seen.connections.load(Ordering::SeqCst),
        seen.media_bytes.load(Ordering::SeqCst) / 1024,
        seen.media_bytes_after_resume.load(Ordering::SeqCst) / 1024,
        live_mb()
    );
    assert!(
        resumed,
        "media did not resume after the 5 s stall: connections {}",
        seen.connections.load(Ordering::SeqCst)
    );
    assert_eq!(
        seen.connections.load(Ordering::SeqCst),
        1,
        "a stall shorter than the write timeout reconnects nothing"
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_rtmp_peer_that_stops_reading_for_a_minute_is_reconnected_and_media_resumes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind rtmp");
    let addr = listener.local_addr().expect("addr");
    let seen = PeerSeen::new();
    let _peer = spawn_peer(listener, Arc::clone(&seen), serve_rtmp_connection);
    let (bind_addr, bind_listener) = bind_tcp();
    let server = serve(
        config(bind_addr, vec![OutputKind::LlHls, rtmp_rtmp_push(addr)]),
        bind_listener,
    );
    assert!(wait_for(GUARD, || seen.media_bytes.load(Ordering::SeqCst) > 0).await);
    tokio::time::sleep(STALL_SETTLE).await;
    seen.stop_reading();
    let stall_start = Instant::now();
    let live_before = live_mb();
    // The write times out at FLUSH_TIMEOUT and the push reconnects: the new
    // connection is served by the peer, which is still not reading.
    let reconnected = wait_for(FLUSH_TIMEOUT + Duration::from_secs(30), || {
        seen.connections.load(Ordering::SeqCst) >= 2
    })
    .await;
    println!(
        "rtmp 60 s stall: reconnected {reconnected} after {} s, connections {}",
        FLUSH_TIMEOUT.as_secs(),
        seen.connections.load(Ordering::SeqCst)
    );
    assert!(reconnected, "the stalled push never reconnected");
    // For the rest of the minute the peer does not read; memory must not grow
    // over it.
    let live_mid = live_mb();
    let client = crate::support::http::client();
    let playlist = poll_until_extinf(&client, &format!("http://{bind_addr}/cam/media.m3u8")).await;
    assert!(playlist.contains("#EXTINF:"));
    // Let the stall last a minute in all.
    let left = Duration::from_secs(60).saturating_sub(stall_start.elapsed());
    tokio::time::sleep(left).await;
    let live_after = live_mb();
    println!("rtmp 60 s stall: live {live_before}->{live_mid}->{live_after} MB");
    assert!(
        live_after <= live_before.saturating_add(64),
        "memory grew during the stalled minute: {live_before}->{live_after} MB"
    );
    seen.start_reading();
    let resumed = wait_for(Duration::from_secs(20), || {
        seen.media_bytes_after_resume.load(Ordering::SeqCst) > 0
    })
    .await;
    println!(
        "rtmp 60 s stall: media after resume {} KB, connections {}",
        seen.media_bytes_after_resume.load(Ordering::SeqCst) / 1024,
        seen.connections.load(Ordering::SeqCst)
    );
    assert!(resumed, "the push never came back after the stall");
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_rtmp_peer_that_stops_reading_for_ever_is_bounded_and_the_other_output_serves() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind rtmp");
    let addr = listener.local_addr().expect("addr");
    let seen = PeerSeen::new();
    let _peer = spawn_peer(listener, Arc::clone(&seen), serve_rtmp_connection);
    let (bind_addr, bind_listener) = bind_tcp();
    let server = serve(
        config(bind_addr, vec![OutputKind::LlHls, rtmp_rtmp_push(addr)]),
        bind_listener,
    );
    assert!(wait_for(GUARD, || seen.media_bytes.load(Ordering::SeqCst) > 0).await);
    tokio::time::sleep(STALL_SETTLE).await;
    let live_before = live_mb();
    seen.stop_reading();
    tokio::time::sleep(Duration::from_secs(30)).await;
    let client = crate::support::http::client();
    let playlist = poll_until_extinf(&client, &format!("http://{bind_addr}/cam/media.m3u8")).await;
    assert!(playlist.contains("#EXTINF:"));
    tokio::time::sleep(Duration::from_secs(30)).await;
    let live_after = live_mb();
    println!(
        "rtmp forever stall: connections {}, live {live_before}->{live_after} MB",
        seen.connections.load(Ordering::SeqCst)
    );
    assert!(
        live_after <= live_before.saturating_add(64),
        "memory grew over the endless stall: {live_before}->{live_after} MB"
    );
    assert!(
        seen.connections.load(Ordering::SeqCst) >= 2,
        "the stalled push never tried to reconnect"
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_rtmp_peer_that_closes_after_half_a_message_gets_the_push_back() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind rtmp");
    let addr = listener.local_addr().expect("addr");
    let seen = PeerSeen::new();
    let first = Arc::clone(&seen);
    let _peer = spawn_peer(listener, Arc::clone(&seen), move |mut sock, seen| {
        let first = Arc::clone(&first);
        async move {
            let is_first = first.connections.load(Ordering::SeqCst) == 1;
            if !is_first {
                return serve_rtmp_connection(sock, seen).await;
            }
            let mut session =
                RtmpSession::new(rtmp_runtime::server::RtmpServerConfig::for_profile(
                    broadcast_core::Profile::Server,
                ));
            let mut buf = vec![0u8; 65536];
            let mut published = false;
            // Read until a media message is under way (some bytes after
            // `Publish`), then close in the middle of it.
            let mut after_publish = 0usize;
            loop {
                let n = match sock.read(&mut buf).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => n,
                };
                if published {
                    after_publish += n;
                    if after_publish > 37 {
                        // half a message: enough bytes read to be inside one,
                        // not enough for its end
                        drop(sock);
                        return;
                    }
                }
                let Ok((out, events)) = session.handle_data(&buf[..n]) else {
                    return;
                };
                if !out.is_empty() && sock.write_all(&out).await.is_err() {
                    return;
                }
                for event in events {
                    match event {
                        ServerEvent::Publish { .. } => published = true,
                        ServerEvent::Media { flv } => seen.count_media(flv.len()),
                        _ => {}
                    }
                }
            }
        }
    });
    let (bind_addr, bind_listener) = bind_tcp();
    let server = serve(
        config(bind_addr, vec![OutputKind::LlHls, rtmp_rtmp_push(addr)]),
        bind_listener,
    );
    let back = wait_for(GUARD, || seen.connections.load(Ordering::SeqCst) >= 2).await;
    println!(
        "rtmp half-message close: reconnected {back}, connections {}",
        seen.connections.load(Ordering::SeqCst)
    );
    assert!(
        back,
        "the push did not come back after the half-message close"
    );
    let media = wait_for(GUARD, || seen.media_bytes.load(Ordering::SeqCst) > 0).await;
    assert!(media, "media did not flow on the new connection");
    let _ = MessageTypeId::Video;
    let _ = ProtocolControl::WindowAckSize(1);
    server.abort();
}

// --- RTSP ---

fn rtsp_push(addr: SocketAddr) -> OutputKind {
    OutputKind::RtspPush {
        url: format!("rtsp://{addr}/ingest/key"),
        format: None,
        reconnect: None,
        pacer: None,
        tls: Default::default(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_rtsp_peer_that_stops_reading_for_five_seconds_keeps_the_connection_and_resumes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind rtsp");
    let addr = listener.local_addr().expect("addr");
    let seen = PeerSeen::new();
    let _peer = spawn_peer(listener, Arc::clone(&seen), serve_rtsp_connection);
    let (bind_addr, bind_listener) = bind_tcp();
    let server = serve(
        config(bind_addr, vec![OutputKind::LlHls, rtsp_push(addr)]),
        bind_listener,
    );
    assert!(
        wait_for(GUARD, || seen.media_bytes.load(Ordering::SeqCst) > 0).await,
        "the push never delivered media"
    );
    tokio::time::sleep(STALL_SETTLE).await;
    let live_before = live_mb();
    seen.stop_reading();
    let client = crate::support::http::client();
    let playlist_before =
        poll_until_extinf(&client, &format!("http://{bind_addr}/cam/media.m3u8")).await;
    assert!(playlist_before.contains("#EXTINF:"));
    tokio::time::sleep(Duration::from_secs(5)).await;
    let playlist_after =
        poll_until_extinf(&client, &format!("http://{bind_addr}/cam/media.m3u8")).await;
    assert_ne!(
        playlist_after, playlist_before,
        "the LL-HLS playlist did not advance during the 5 s stall"
    );
    let live_mid = live_mb();
    seen.start_reading();
    let resumed = wait_for(Duration::from_secs(10), || {
        seen.media_bytes_after_resume.load(Ordering::SeqCst) > 0
    })
    .await;
    println!(
        "rtsp 5 s stall: connections {}, media before {} KB, after resume {} KB, live {live_before}->{live_mid}->{} MB",
        seen.connections.load(Ordering::SeqCst),
        seen.media_bytes.load(Ordering::SeqCst) / 1024,
        seen.media_bytes_after_resume.load(Ordering::SeqCst) / 1024,
        live_mb()
    );
    assert!(resumed, "media did not resume after the 5 s stall");
    assert_eq!(
        seen.connections.load(Ordering::SeqCst),
        1,
        "a stall shorter than the write timeout reconnects nothing"
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_rtsp_peer_that_stops_reading_for_a_minute_is_reconnected_and_media_resumes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind rtsp");
    let addr = listener.local_addr().expect("addr");
    let seen = PeerSeen::new();
    let _peer = spawn_peer(listener, Arc::clone(&seen), serve_rtsp_connection);
    let (bind_addr, bind_listener) = bind_tcp();
    let server = serve(
        config(bind_addr, vec![OutputKind::LlHls, rtsp_push(addr)]),
        bind_listener,
    );
    assert!(wait_for(GUARD, || seen.media_bytes.load(Ordering::SeqCst) > 0).await);
    tokio::time::sleep(STALL_SETTLE).await;
    seen.stop_reading();
    let stall_start = Instant::now();
    let live_before = live_mb();
    let reconnected = wait_for(FLUSH_TIMEOUT + Duration::from_secs(30), || {
        seen.connections.load(Ordering::SeqCst) >= 2
    })
    .await;
    println!("reconnected in {:?}", stall_start.elapsed());
    assert!(reconnected, "the stalled push never reconnected");
    let live_mid = live_mb();
    let left = Duration::from_secs(60).saturating_sub(stall_start.elapsed());
    tokio::time::sleep(left).await;
    let live_after = live_mb();
    println!("rtsp 60 s stall: live {live_before}->{live_mid}->{live_after} MB");
    assert!(
        live_after <= live_before.saturating_add(64),
        "memory grew during the stalled minute: {live_before}->{live_after} MB"
    );
    seen.start_reading();
    let resumed = wait_for(Duration::from_secs(20), || {
        seen.media_bytes_after_resume.load(Ordering::SeqCst) > 0
    })
    .await;
    println!(
        "rtsp 60 s stall: media after resume {} KB, connections {}",
        seen.media_bytes_after_resume.load(Ordering::SeqCst) / 1024,
        seen.connections.load(Ordering::SeqCst)
    );
    assert!(resumed, "the push never came back after the stall");
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_rtsp_peer_that_stops_reading_for_ever_is_bounded_and_the_other_output_serves() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind rtsp");
    let addr = listener.local_addr().expect("addr");
    let seen = PeerSeen::new();
    let _peer = spawn_peer(listener, Arc::clone(&seen), serve_rtsp_connection);
    let (bind_addr, bind_listener) = bind_tcp();
    let server = serve(
        config(bind_addr, vec![OutputKind::LlHls, rtsp_push(addr)]),
        bind_listener,
    );
    assert!(wait_for(GUARD, || seen.media_bytes.load(Ordering::SeqCst) > 0).await);
    tokio::time::sleep(STALL_SETTLE).await;
    let live_before = live_mb();
    seen.stop_reading();
    tokio::time::sleep(Duration::from_secs(30)).await;
    let client = crate::support::http::client();
    let playlist = poll_until_extinf(&client, &format!("http://{bind_addr}/cam/media.m3u8")).await;
    assert!(playlist.contains("#EXTINF:"));
    tokio::time::sleep(Duration::from_secs(30)).await;
    let live_after = live_mb();
    println!(
        "rtsp forever stall: connections {}, live {live_before}->{live_after} MB",
        seen.connections.load(Ordering::SeqCst)
    );
    assert!(
        live_after <= live_before.saturating_add(64),
        "memory grew over the endless stall: {live_before}->{live_after} MB"
    );
    assert!(
        seen.connections.load(Ordering::SeqCst) >= 2,
        "the stalled push never tried to reconnect"
    );
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_rtsp_peer_that_closes_after_half_a_message_gets_the_push_back() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind rtsp");
    let addr = listener.local_addr().expect("addr");
    let seen = PeerSeen::new();
    let first = Arc::clone(&seen);
    let _peer = spawn_peer(listener, Arc::clone(&seen), move |mut sock, seen| {
        let first = Arc::clone(&first);
        async move {
            let is_first = first.connections.load(Ordering::SeqCst) == 1;
            if !is_first {
                return serve_rtsp_connection(sock, seen).await;
            }
            // Read the handshake, then close after a few interleaved bytes.
            let mut session = ServerSession::new(
                RtspServerConfig::new(
                    rtsp_runtime::RtspLimits::for_profile(broadcast_core::Profile::Headend)
                        .with_max_head_bytes(64 * 1024)
                        .with_max_message_bytes(2 * 1024 * 1024)
                        .with_max_inbound_bytes(1024 * 1024)
                        .with_max_pending_requests(64)
                        .with_max_session_warnings(16)
                        .with_min_keepalive_interval(Duration::from_secs(1))
                        .with_max_pending_media_frames(1024)
                        .with_max_drain_items(64)
                        .with_max_auth_retries(3)
                        .with_max_auth_challenges(16),
                    broadcast_net::timeouts::Timeouts::for_profile(
                        broadcast_core::Profile::Headend,
                    )
                    .with_connect(Duration::from_secs(10))
                    .with_handshake(Duration::from_secs(10))
                    .with_read_idle(Duration::from_secs(30))
                    .with_write(Duration::from_secs(10)),
                )
                .with_session_ids(SessionIdSource::counter(1)),
            )
            .expect("a server session");
            let mut buf: Vec<u8> = Vec::new();
            let mut chunk = vec![0u8; 8192];
            let mut recording = false;
            let mut after_record = 0usize;
            loop {
                let n = match sock.read(&mut chunk).await {
                    Ok(0) | Err(_) => return,
                    Ok(n) => n,
                };
                buf.extend_from_slice(&chunk[..n]);
                if recording {
                    after_record += n;
                    if after_record > 37 {
                        drop(sock);
                        return;
                    }
                }
                loop {
                    if buf.first() == Some(&b'$') {
                        if buf.len() < 4 {
                            break;
                        }
                        let len = usize::from(buf[2]) << 8 | usize::from(buf[3]);
                        if buf.len() < 4 + len {
                            break;
                        }
                        buf.drain(..4 + len);
                        seen.count_media(len);
                        continue;
                    }
                    let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
                        break;
                    };
                    let head_len = end + 4;
                    let headers = String::from_utf8_lossy(&buf[..head_len]).into_owned();
                    let body_len = headers
                        .lines()
                        .find_map(|l| {
                            let (name, value) = l.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if buf.len() < head_len + body_len {
                        break;
                    }
                    let request: Vec<u8> = buf.drain(..head_len + body_len).collect();
                    let response = session
                        .handle_request(&request)
                        .ok()
                        .map(|(response, _)| response)
                        .unwrap_or_default();
                    if response.is_empty() || sock.write_all(&response).await.is_err() {
                        return;
                    }
                    if headers.starts_with("RECORD ") {
                        recording = true;
                    }
                }
            }
        }
    });
    let (bind_addr, bind_listener) = bind_tcp();
    let server = serve(
        config(bind_addr, vec![OutputKind::LlHls, rtsp_push(addr)]),
        bind_listener,
    );
    let back = wait_for(GUARD, || seen.connections.load(Ordering::SeqCst) >= 2).await;
    assert!(
        back,
        "the push did not come back after the half-message close"
    );
    let media = wait_for(GUARD, || seen.media_bytes.load(Ordering::SeqCst) > 0).await;
    assert!(media, "media did not flow on the new connection");
    server.abort();
}
