//! A push output whose peer stops reading in mid-stream for a few seconds,
//! for a minute, or for ever, and one that closes after half a message.
//!
//! The route is a looping file source with `llhls` beside the push, so the
//! other output can be watched while the push is stuck. Measured: the live
//! bytes of the process, that the LL-HLS playlist keeps moving, and whether
//! the push comes back (media received again) once the peer resumes reading.
//!
//! A stalled peer is a socket with no reader: the kernel takes what fits in
//! its buffers, the push's writes then block, and the push's own write bound
//! (`PUSH_FLUSH_TIMEOUT`) ends the connection. How much the kernel takes
//! before the first write blocks differs by platform (Linux grows its send
//! buffer toward several megabytes), so no test waits a fixed time for a
//! stall: where a test needs a stall to have happened, it waits for the
//! condition the test itself makes -- the push reconnecting after the peer
//! stopped reading -- and never for a duration that assumes the buffers' size.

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

/// How long a test waits for the push to reach its first media, or for a
/// reconnect: a guard against a hanging run, not a limit on a stall.
const GUARD: Duration = Duration::from_secs(120);
/// How long a stalled test lets the push run before it resumes the peer:
/// shorter than the push's write bound (`PUSH_FLUSH_TIMEOUT`), so the push
/// has not given up yet.
const SHORT_STALL: Duration = Duration::from_secs(5);
/// How long the reconnected stall tests watch the live bytes while the peer
/// stays silent.
const WATCH: Duration = Duration::from_secs(60);
/// How often the endless-stall tests sample the live bytes while they watch.
const SAMPLE_EVERY: Duration = Duration::from_secs(10);
/// The read timeout a peer's sockets apply (`SO_RCVTIMEO`): with it, a peer
/// sees the push stop being read as a read that times out while the push
/// still has bytes to deliver, long before the push's write bound.
const PEER_READ_TIMEOUT: Duration = Duration::from_secs(2);
/// How long after the peer stopped reading the push must have reconnected:
/// twice the push's write bound (`PUSH_FLUSH_TIMEOUT`), a guard against a
/// hanging run, wide enough for the bytes the kernel still takes before the
/// push's write blocks (a few megabytes on Linux, at the source's rate).
const STALL_TO_RECONNECT: Duration = Duration::from_secs(120);
/// How often a test's wait loop looks at its condition.
const POLL: Duration = Duration::from_millis(20);
/// While a peer does not read, how often its protocol side checks that the
/// peer still should: it does nothing with the socket in between.
const PAUSE_POLL: Duration = Duration::from_millis(50);
/// The stalled peer's fixed receive buffer (set on the listener before
/// `listen`, so the kernel does not autotune the window up to megabytes).
const PEER_RECV_BUFFER: usize = 32 * 1024;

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
struct PeerSeen {
    connections: AtomicUsize,
    /// Whether the peer reads requests off its socket right now.
    reading: AtomicBool,
    /// Media bytes the peer's protocol side has accepted, before the resume
    /// and after it.
    media_bytes_after_resume: AtomicU64,
    media_bytes: AtomicU64,
    resumed: AtomicBool,
    /// Wakes a writer task that waits for the peer to read again.
    event: tokio::sync::Notify,
}

impl PeerSeen {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            connections: AtomicUsize::new(0),
            reading: AtomicBool::new(true),
            media_bytes_after_resume: AtomicU64::new(0),
            media_bytes: AtomicU64::new(0),
            resumed: AtomicBool::new(false),
            event: tokio::sync::Notify::new(),
        })
    }

    fn stop_reading(&self) {
        self.reading.store(false, Ordering::SeqCst);
    }

    fn start_reading(&self) {
        self.resumed.store(true, Ordering::SeqCst);
        self.reading.store(true, Ordering::SeqCst);
        self.event.notify_one();
    }

    fn count_media(&self, bytes: usize) {
        self.media_bytes.fetch_add(bytes as u64, Ordering::SeqCst);
        if self.resumed.load(Ordering::SeqCst) {
            self.media_bytes_after_resume
                .fetch_add(bytes as u64, Ordering::SeqCst);
        }
    }
}

/// One peer connection's write side: the protocol side puts handshake
/// replies, and the media the push sends, into `out` in order; the peer's
/// output task is the only writer of the socket.

/// Writes one peer connection's protocol replies in order, the socket's only
/// writer: the reader task sends replies here instead of writing itself.
async fn write_peer_output(
    mut writer: tokio::io::WriteHalf<tokio::net::TcpStream>,
    mut out: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
) {
    while let Some(bytes) = out.recv().await {
        if writer.write_all(&bytes).await.is_err() {
            return;
        }
    }
}

/// Serves one RTMP peer: the real `RtmpSession` answers the handshake and
/// spells out the protocol messages; [`write_peer_output`] is the socket's
/// only writer. While the peer reads, every media message (`Video`/`Audio`)
/// goes to the output channel whole. While the peer does not read, the
/// reader leaves the socket alone (the push's bytes fill the kernel's
/// buffers, its writes block, and its write bound `PUSH_FLUSH_TIMEOUT` ends
/// the connection) and the socket's bytes go to a `ChunkAssembler` that keeps
/// the chunk-stream state a pause would otherwise lose; when the peer reads
/// again, whatever the assembler completed goes out in order, ahead of new
/// media.
async fn serve_rtmp_connection(sock: tokio::net::TcpStream, seen: Arc<PeerSeen>) {
    let (mut reader, writer) = tokio::io::split(sock);
    let (out_tx, out_rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(write_peer_output(writer, out_rx));
    let mut session = RtmpSession::new(rtmp_runtime::server::RtmpServerConfig::for_profile(
        broadcast_core::Profile::Server,
    ));
    let mut buf = vec![0u8; 65536];
    let mut published = false;
    loop {
        if published && !seen.reading.load(Ordering::SeqCst) {
            tokio::time::sleep(PAUSE_POLL).await;
            continue;
        }
        let n = match reader.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        let Ok((reply, events)) = session.handle_data(&buf[..n]) else {
            return;
        };
        if !reply.is_empty() {
            let _ = out_tx.send(reply);
        }
        for event in events {
            match event {
                ServerEvent::Publish { .. } => published = true,
                ServerEvent::Media { flv } => {
                    seen.count_media(flv.len());
                    let _ = (flv, published);
                }
                _ => {}
            }
        }
    }
}

/// Serves one RTSP peer: a real `ServerSession` answers `OPTIONS`,
/// `ANNOUNCE`, `SETUP` and `RECORD`; the replies and the interleaved frames
/// go to [`write_peer_output`], which is the socket's only writer.
async fn serve_rtsp_connection(sock: tokio::net::TcpStream, seen: Arc<PeerSeen>) {
    let (mut reader, writer) = tokio::io::split(sock);
    let (out_tx, out_rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(write_peer_output(writer, out_rx));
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
            tokio::time::sleep(PAUSE_POLL).await;
            continue;
        }
        let n = match reader.read(&mut chunk).await {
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
            if !response.is_empty() {
                let _ = out_tx.send(response);
            }
            if headers.starts_with("RECORD ") {
                recording = true;
            }
        }
    }
}

/// A loopback listener whose sockets carry `PEER_READ_TIMEOUT` as
/// `SO_RCVTIMEO`.
fn peer_listener() -> TcpListener {
    use socket2::{Domain, Protocol, Socket, Type};
    let sock = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP)).expect("socket");
    sock.bind(&"127.0.0.1:0".parse::<SocketAddr>().expect("addr").into())
        .expect("bind peer");
    // A small fixed receive buffer, set before `listen` (the autotuning
    // off): without it Linux grows the receive window to megabytes and a
    // peer that stopped reading is not felt for minutes. It is the stalled
    // peer resting on its own side, not a property of the push measured.
    sock.set_recv_buffer_size(PEER_RECV_BUFFER)
        .expect("recv buffer");
    sock.listen(16).expect("listen");
    sock.set_read_timeout(Some(PEER_READ_TIMEOUT))
        .expect("read timeout");
    sock.set_nonblocking(true).expect("nonblocking");
    TcpListener::from_std(sock.into()).expect("tokio listener")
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
        tokio::time::sleep(POLL).await;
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
    let listener = peer_listener();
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
    let live_before = live_mb();
    seen.stop_reading();
    // The other output keeps moving during the stall.
    let playlist_before = poll_until_extinf(&client, &playlist_url).await;
    tokio::time::sleep(SHORT_STALL).await;
    let playlist_after = poll_until_extinf(&client, &playlist_url).await;
    assert!(
        playlist_after.contains("#EXTINF:"),
        "the LL-HLS playlist stopped during the stall"
    );
    assert_ne!(
        playlist_after, playlist_before,
        "the LL-HLS playlist did not advance during the stall"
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
    let listener = peer_listener();
    let addr = listener.local_addr().expect("addr");
    let seen = PeerSeen::new();
    let _peer = spawn_peer(listener, Arc::clone(&seen), serve_rtmp_connection);
    let (bind_addr, bind_listener) = bind_tcp();
    let server = serve(
        config(bind_addr, vec![OutputKind::LlHls, rtmp_rtmp_push(addr)]),
        bind_listener,
    );
    assert!(wait_for(GUARD, || seen.media_bytes.load(Ordering::SeqCst) > 0).await);
    let live_before = live_mb();
    seen.stop_reading();
    let stall_start = Instant::now();
    // The write times out at `PUSH_FLUSH_TIMEOUT` and the push reconnects:
    // the new connection is served by the peer, which is still not reading.
    let reconnected = wait_for(STALL_TO_RECONNECT, || {
        seen.connections.load(Ordering::SeqCst) >= 2
    })
    .await;
    println!(
        "rtmp 60 s stall: reconnected {reconnected} after {:?}, connections {}",
        stall_start.elapsed(),
        seen.connections.load(Ordering::SeqCst)
    );
    assert!(reconnected, "the stalled push never reconnected");
    let live_mid = live_mb();
    let client = crate::support::http::client();
    let playlist = poll_until_extinf(&client, &format!("http://{bind_addr}/cam/media.m3u8")).await;
    assert!(playlist.contains("#EXTINF:"));
    // While the peer stays silent the memory must not grow.
    let started = Instant::now();
    while started.elapsed() < WATCH {
        tokio::time::sleep(SAMPLE_EVERY).await;
    }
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
    let listener = peer_listener();
    let addr = listener.local_addr().expect("addr");
    let seen = PeerSeen::new();
    let _peer = spawn_peer(listener, Arc::clone(&seen), serve_rtmp_connection);
    let (bind_addr, bind_listener) = bind_tcp();
    let server = serve(
        config(bind_addr, vec![OutputKind::LlHls, rtmp_rtmp_push(addr)]),
        bind_listener,
    );
    assert!(wait_for(GUARD, || seen.media_bytes.load(Ordering::SeqCst) > 0).await);
    let live_before = live_mb();
    seen.stop_reading();
    assert!(
        wait_for(STALL_TO_RECONNECT, || seen
            .connections
            .load(Ordering::SeqCst)
            >= 2)
        .await,
        "the stalled push never tried to reconnect: connections {}",
        seen.connections.load(Ordering::SeqCst)
    );
    let client = crate::support::http::client();
    let playlist_url = format!("http://{bind_addr}/cam/media.m3u8");
    let playlist = poll_until_extinf(&client, &playlist_url).await;
    assert!(playlist.contains("#EXTINF:"));
    // The other output serves and the push's live bytes are sampled while
    // the peer stays silent.
    let started = Instant::now();
    let mut samples = Vec::new();
    while started.elapsed() < WATCH {
        tokio::time::sleep(SAMPLE_EVERY).await;
        samples.push(live_mb());
        let next = poll_until_extinf(&client, &playlist_url).await;
        assert!(
            next.contains("#EXTINF:"),
            "the other output stopped during the endless stall"
        );
    }
    let live_after = live_mb();
    println!(
        "rtmp forever stall: connections {}, live {live_before}->{live_after} MB, samples {samples:?}",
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
    let listener = peer_listener();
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
    let listener = peer_listener();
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
    let live_before = live_mb();
    seen.stop_reading();
    let client = crate::support::http::client();
    let playlist_before =
        poll_until_extinf(&client, &format!("http://{bind_addr}/cam/media.m3u8")).await;
    assert!(playlist_before.contains("#EXTINF:"));
    tokio::time::sleep(SHORT_STALL).await;
    let playlist_after =
        poll_until_extinf(&client, &format!("http://{bind_addr}/cam/media.m3u8")).await;
    assert_ne!(
        playlist_after, playlist_before,
        "the LL-HLS playlist did not advance during the stall"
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
    let listener = peer_listener();
    let addr = listener.local_addr().expect("addr");
    let seen = PeerSeen::new();
    let _peer = spawn_peer(listener, Arc::clone(&seen), serve_rtsp_connection);
    let (bind_addr, bind_listener) = bind_tcp();
    let server = serve(
        config(bind_addr, vec![OutputKind::LlHls, rtsp_push(addr)]),
        bind_listener,
    );
    assert!(wait_for(GUARD, || seen.media_bytes.load(Ordering::SeqCst) > 0).await);
    let live_before = live_mb();
    seen.stop_reading();
    let stall_start = Instant::now();
    let reconnected = wait_for(STALL_TO_RECONNECT, || {
        seen.connections.load(Ordering::SeqCst) >= 2
    })
    .await;
    println!(
        "rtsp 60 s stall: reconnected in {:?}",
        stall_start.elapsed()
    );
    assert!(reconnected, "the stalled push never reconnected");
    let live_mid = live_mb();
    let started = Instant::now();
    while started.elapsed() < WATCH {
        tokio::time::sleep(SAMPLE_EVERY).await;
    }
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
    let listener = peer_listener();
    let addr = listener.local_addr().expect("addr");
    let seen = PeerSeen::new();
    let _peer = spawn_peer(listener, Arc::clone(&seen), serve_rtsp_connection);
    let (bind_addr, bind_listener) = bind_tcp();
    let server = serve(
        config(bind_addr, vec![OutputKind::LlHls, rtsp_push(addr)]),
        bind_listener,
    );
    assert!(wait_for(GUARD, || seen.media_bytes.load(Ordering::SeqCst) > 0).await);
    let live_before = live_mb();
    seen.stop_reading();
    assert!(
        wait_for(STALL_TO_RECONNECT, || seen
            .connections
            .load(Ordering::SeqCst)
            >= 2)
        .await,
        "the stalled push never tried to reconnect: connections {}",
        seen.connections.load(Ordering::SeqCst)
    );
    let client = crate::support::http::client();
    let playlist_url = format!("http://{bind_addr}/cam/media.m3u8");
    let playlist = poll_until_extinf(&client, &playlist_url).await;
    assert!(playlist.contains("#EXTINF:"));
    let started = Instant::now();
    let mut samples = Vec::new();
    while started.elapsed() < WATCH {
        tokio::time::sleep(SAMPLE_EVERY).await;
        samples.push(live_mb());
        let next = poll_until_extinf(&client, &playlist_url).await;
        assert!(
            next.contains("#EXTINF:"),
            "the other output stopped during the endless stall"
        );
    }
    let live_after = live_mb();
    println!(
        "rtsp forever stall: connections {}, live {live_before}->{live_after} MB, samples {samples:?}",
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
    let listener = peer_listener();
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
                    ),
                )
                .with_session_ids(SessionIdSource::counter(1)),
            )
            .expect("a server session");
            let mut buf: Vec<u8> = Vec::new();
            let mut chunk = vec![0u8; 8192];
            let mut recording = false;
            let mut interleaved = 0usize;
            loop {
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
                        interleaved += 1;
                        if recording && interleaved >= 3 {
                            drop(sock);
                            return;
                        }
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
    println!(
        "rtsp half-message close: reconnected {back}, connections {}",
        seen.connections.load(Ordering::SeqCst)
    );
    assert!(
        back,
        "the push did not come back after the half-message close"
    );
    let media = wait_for(GUARD, || seen.media_bytes.load(Ordering::SeqCst) > 0).await;
    assert!(media, "media did not flow on the new connection");
    server.abort();
}
