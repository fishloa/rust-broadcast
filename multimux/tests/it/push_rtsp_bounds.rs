//! RTSP push: every awaited IO is bounded (SP6.1, defect 4).
use broadcast_core::ids::TrackId;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use broadcast_net::backoff::ReconnectPolicy;
use multimux::config::PushFormat;
use multimux::push::{PushTransport, RtspTransport, RtspTransportConfig, drive_push};
use test_harness::values::timescale;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Real-time guard: a bounded path returns long before this; an unbounded
/// one hangs and trips it.
const GUARD: Duration = Duration::from_secs(5);

/// Wait budget for the end-to-end reconnect. It must stay strictly below
/// `drive_push`'s 10 s flush bound, so a reconnect inside it can only have
/// come from the transport's own 300 ms write bound. The bound cannot start
/// until the sender's socket buffer is full, and that fill is paced by the
/// transport's per-frame cost: the flake (#1165) was `send_interleaved` parking
/// ~1.5 ms per frame on a zero-duration timer (fixed in rtsp-runtime), which
/// stretched the fill to ~4.5 s on a 2-CPU debug runner against the old 5 s
/// guard. The slack here is for a loaded runner, not for that defect.
const RECONNECT_GUARD: Duration = Duration::from_secs(8);

/// The receive buffer the stalled peer asks for. Small, so the sender's
/// socket fills after a few KiB of payload on any OS — instead of depending
/// on how many MiB the host's loopback autotuning will absorb (Linux CI
/// absorbs ~10 MiB, which took seconds of debug-build muxing to exceed).
const STALLED_PEER_RCVBUF: usize = 4096;

/// Tight bounds so a bounded path returns in ~300 ms while an unbounded one
/// hits `GUARD`.
fn config_with_bounds() -> RtspTransportConfig {
    RtspTransportConfig::default().with_timeouts(
        multimux::source::default_timeouts()
            .with_read_idle(Duration::from_millis(300))
            .with_write(Duration::from_millis(300)),
    )
}

/// How the scripted peer treats the connection after RECORD.
#[derive(Clone, Copy)]
enum AfterRecord {
    /// Hold the socket open and never read again (a live peer that stopped
    /// consuming).
    StopReading,
    /// Keep reading and discarding (a healthy peer).
    Drain,
}

/// Read one RTSP request (headers + `Content-Length` body) off `sock`;
/// returns `(method, cseq)`.
async fn read_request(sock: &mut TcpStream, buf: &mut Vec<u8>) -> Option<(String, String)> {
    loop {
        if buf.first() == Some(&b'$') {
            if buf.len() < 4 {
                let mut chunk = [0u8; 2048];
                let n = sock.read(&mut chunk).await.ok()?;
                if n == 0 {
                    return None;
                }
                buf.extend_from_slice(&chunk[..n]);
                continue;
            }
            let len = usize::from(u16::from_be_bytes([buf[2], buf[3]]));
            if buf.len() < 4 + len {
                let mut chunk = [0u8; 2048];
                let n = sock.read(&mut chunk).await.ok()?;
                if n == 0 {
                    return None;
                }
                buf.extend_from_slice(&chunk[..n]);
                continue;
            }
            buf.drain(..4 + len);
            continue;
        }
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..end]).into_owned();
            let body_len = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                })
                .unwrap_or(0);
            if buf.len() >= end + 4 + body_len {
                buf.drain(..end + 4 + body_len);
                let method = head.split_whitespace().next()?.to_string();
                let cseq = head
                    .lines()
                    .find_map(|l| l.strip_prefix("CSeq:").map(|v| v.trim().to_string()))?;
                return Some((method, cseq));
            }
        }
        let mut chunk = [0u8; 2048];
        let n = sock.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// An RTSP record-mode peer: answers OPTIONS/ANNOUNCE/SETUP/RECORD with 200,
/// then behaves per `after`. `accepted` counts connections.
async fn scripted_record_peer(
    listener: TcpListener,
    accepted: Arc<AtomicUsize>,
    connected: Arc<tokio::sync::Notify>,
    after: AfterRecord,
) {
    loop {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        accepted.fetch_add(1, Ordering::SeqCst);
        // Wake any waiter (the reconnect condition) without spinning (m-3).
        connected.notify_waiters();
        tokio::spawn(async move {
            let mut buf = Vec::new();
            loop {
                let Some((method, cseq)) = read_request(&mut sock, &mut buf).await else {
                    return;
                };
                let extra = if method == "SETUP" {
                    "Transport: RTP/AVP/TCP;unicast;interleaved=0-1;mode=record\r\nSession: 1\r\n"
                } else {
                    "Session: 1\r\n"
                };
                let resp = format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{extra}\r\n");
                if sock.write_all(resp.as_bytes()).await.is_err() {
                    return;
                }
                if method == "RECORD" {
                    break;
                }
            }
            match after {
                AfterRecord::StopReading => std::future::pending::<()>().await,
                AfterRecord::Drain => {
                    let mut sink = [0u8; 65536];
                    while matches!(sock.read(&mut sink).await, Ok(n) if n > 0) {}
                }
            }
        });
    }
}

async fn peer(after: AfterRecord) -> (String, Arc<AtomicUsize>, Arc<tokio::sync::Notify>) {
    let listener = match after {
        // Accepted sockets inherit the listener's SO_RCVBUF, which must be
        // set before listen() for the advertised window to honour it.
        AfterRecord::StopReading => {
            let sock = socket2::Socket::new(
                socket2::Domain::IPV4,
                socket2::Type::STREAM,
                Some(socket2::Protocol::TCP),
            )
            .unwrap();
            sock.set_recv_buffer_size(STALLED_PEER_RCVBUF).unwrap();
            sock.bind(
                &"127.0.0.1:0"
                    .parse::<std::net::SocketAddr>()
                    .unwrap()
                    .into(),
            )
            .unwrap();
            sock.listen(16).unwrap();
            sock.set_nonblocking(true).unwrap();
            TcpListener::from_std(sock.into()).unwrap()
        }
        AfterRecord::Drain => TcpListener::bind("127.0.0.1:0").await.unwrap(),
    };
    let url = format!("rtsp://{}/live/key", listener.local_addr().unwrap());
    let accepted = Arc::new(AtomicUsize::new(0));
    let connected = Arc::new(tokio::sync::Notify::new());
    tokio::spawn(scripted_record_peer(
        listener,
        Arc::clone(&accepted),
        Arc::clone(&connected),
        after,
    ));
    (url, accepted, connected)
}

/// Whole TS packets, a multiple of the 7-packet RTP payload.
const CHUNK: usize = 188 * 7 * 50;

/// CONTROL: the scripted peer is a faithful record-mode server — a healthy
/// (draining) peer accepts connect/setup/send.
#[tokio::test]
async fn control_a_healthy_peer_accepts_connect_setup_and_send() {
    let (url, _, _) = peer(AfterRecord::Drain).await;
    let mut t = tokio::time::timeout(GUARD, RtspTransport::connect(&url, &config_with_bounds()))
        .await
        .expect("connect must not hang")
        .expect("connect");
    tokio::time::timeout(GUARD, t.setup(&[]))
        .await
        .expect("setup must not hang")
        .expect("setup");
    tokio::time::timeout(GUARD, t.send(&vec![0u8; CHUNK]))
        .await
        .expect("send must not hang")
        .expect("send");
}

/// A peer that accepts TCP and never answers OPTIONS fails `connect` at the
/// response bound.
#[tokio::test]
async fn a_peer_that_never_answers_options_fails_connect_at_the_bound() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("rtsp://{}/live/key", listener.local_addr().unwrap());
    let _held = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        std::future::pending::<()>().await;
        drop(sock);
    });
    let r = tokio::time::timeout(GUARD, RtspTransport::connect(&url, &config_with_bounds()))
        .await
        .expect("connect must fail at its bound, not hang on a peer that never answers OPTIONS");
    assert!(
        matches!(r, Err(multimux::push::rtsp::RtspPushError::Protocol(..))),
        "no answer is a failure"
    );
}

/// A peer that completes RECORD then stops reading fails `send` at the write
/// bound instead of blocking forever.
#[tokio::test]
async fn a_stalled_interleaved_write_fails_send_at_the_write_bound() {
    let (url, _, _) = peer(AfterRecord::StopReading).await;
    let mut t = RtspTransport::connect(&url, &config_with_bounds())
        .await
        .expect("connect");
    t.setup(&[]).await.expect("setup");
    let chunk = vec![0u8; CHUNK];
    let sent = tokio::time::timeout(GUARD, async {
        for _ in 0..4096 {
            // 4096 * CHUNK (~330 KB) = ~1.3 GB: far beyond any loopback buffer.
            if t.send(&chunk).await.is_err() {
                return true;
            }
        }
        false
    })
    .await
    .expect(
        "send must fail at the write bound, not block forever against a peer that stopped reading",
    );
    assert!(
        sent,
        "a peer that stopped reading must eventually fail a send"
    );
}

fn avc_spec(track_id: TrackId) -> transmux::TrackSpec {
    transmux::TrackSpec::new(
        track_id,
        timescale(90_000),
        transmux::CodecConfig::Avc {
            config: isobmff::AVCConfigurationBox::new(isobmff::AVCDecoderConfigurationRecord {
                configuration_version: 1,
                profile_indication: 0x42,
                profile_compatibility: 0,
                level_indication: 0x1f,
                length_size_minus_one: 3,
                sps: Vec::new(),
                pps: Vec::new(),
                chroma_format: None,
                bit_depth_luma_minus8: None,
                bit_depth_chroma_minus8: None,
                sps_ext: Vec::new(),
            }),
            width: 0,
            height: 0,
        },
    )
}

fn big_sample() -> transmux::ir::Sample {
    // AVCC framing (`length_size_minus_one: 3`): a 4-byte big-endian length
    // prefix, then exactly that many bytes of NAL — one 256 KiB IDR slice.
    let nal_len = 256 * 1024;
    let mut data = Vec::with_capacity(4 + nal_len);
    data.extend_from_slice(&(nal_len as u32).to_be_bytes());
    data.push(0x65); // IDR-slice NAL header (ISO/IEC 14496-10 Table 7-1).
    data.resize(4 + nal_len, 0xAA);
    transmux::ir::Sample::new(
        bytes::Bytes::from(data),
        Some(0),
        Some(0),
        Some(3_000),
        true,
    )
    .expect("valid timing")
}

/// Wait on the acceptor's `Notify` until at least `n` connections have been
/// accepted (m-3: no yield spin). The `notified()` future is registered
/// BEFORE re-reading the counter so a notify between the check and the await
/// is not lost.
async fn wait_for_connections(accepted: &AtomicUsize, connected: &tokio::sync::Notify, n: usize) {
    loop {
        let notified = connected.notified();
        if accepted.load(Ordering::SeqCst) >= n {
            return;
        }
        notified.await;
    }
}

/// END TO END through `drive_push`: a trunk WITH a video track and a steady
/// stream of large samples, pushed at a peer that stops reading after RECORD.
/// The transport's write bound (300 ms) must trip and `drive_push` must
/// reconnect long before `drive_push`'s own 10 s flush bound would.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drive_push_reconnects_at_the_transport_write_bound_not_the_ten_second_flush_bound() {
    use media_plane::trunk::{RetentionClass, Trunk};
    let nz = |n| std::num::NonZeroUsize::new(n).unwrap();
    let trunk = Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(64))
            .with_segment_capacity(nz(64))
            .with_event_capacity(nz(64))
            .with_part_capacity(nz(64)),
    );
    let writer = trunk.writer().expect("writer is free");
    writer.set_tracks(vec![avc_spec(TrackId::new(1))]);

    let (url, accepted, connected) = peer(AfterRecord::StopReading).await;
    let cancel = tokio_util::sync::CancellationToken::new();
    let task = tokio::spawn(drive_push::<RtspTransport>(
        Arc::clone(&trunk),
        url,
        config_with_bounds(),
        PushFormat::Ts,
        ReconnectPolicy::doubling(
            Duration::ZERO,
            Duration::ZERO,
            broadcast_net::backoff::RetryLimit::Forever,
        ),
        cancel.clone(),
    ));
    // Wait for the FIRST connection before publishing anything: `drive_push`
    // subscribes its cursor before it dials, so once the peer has accepted,
    // every sample published from here on is seen. Priming earlier raced the
    // task's first poll (samples published before `subscribe()` are never
    // delivered to the cursor, leaving nothing to stall on).
    let first = tokio::time::timeout(
        RECONNECT_GUARD,
        wait_for_connections(&accepted, &connected, 1),
    )
    .await;
    assert!(first.is_ok(), "the first connection was never accepted");
    // Prime the trunk with enough large samples (32 x 256 KiB = 8 MiB, well
    // inside the 64-slot ring) to overflow the stalled peer's tiny receive
    // window plus any sender-side buffering, then just wait for the
    // reconnect (a condition wait, not a ticker): once the socket is full the
    // transport's own write bound will trip without further publishing.
    for _ in 0..32 {
        writer.publish(TrackId::new(1), RetentionClass::Timed, big_sample());
    }
    let reconnected = tokio::time::timeout(
        RECONNECT_GUARD,
        wait_for_connections(&accepted, &connected, 2),
    )
    .await;
    cancel.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
    assert!(
        reconnected.is_ok(),
        "the stalled write must be failed by the transport's own bound (reconnect within {RECONNECT_GUARD:?}); \
         connections seen: {}",
        accepted.load(Ordering::SeqCst)
    );
}

/// A peer answering the record-mode handshake that then keeps reading and
/// reports (over `seen`) the method of every request it receives after RECORD —
/// so a test can prove the transport sent `TEARDOWN` on `close()`.
async fn teardown_recording_peer(
    listener: TcpListener,
    seen: tokio::sync::mpsc::UnboundedSender<String>,
) {
    let Ok((mut sock, _)) = listener.accept().await else {
        return;
    };
    let mut buf = Vec::new();
    loop {
        let Some((method, cseq)) = read_request(&mut sock, &mut buf).await else {
            return;
        };
        let extra = if method == "SETUP" {
            "Transport: RTP/AVP/TCP;unicast;interleaved=0-1;mode=record\r\nSession: 1\r\n"
        } else {
            "Session: 1\r\n"
        };
        let resp = format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{extra}\r\n");
        if sock.write_all(resp.as_bytes()).await.is_err() {
            return;
        }
        let _ = seen.send(method.clone());
        if method == "TEARDOWN" {
            return;
        }
        // No media is sent in this test, so just loop for the next request.
    }
}

/// I5: `close()` sends a bounded best-effort `TEARDOWN` (RFC 2326 §10.10), so
/// the server frees the publisher slot instead of waiting for its own timeout.
///
/// Revert-check: restore `fn close(&mut self) { self.client = None; }` and no
/// TEARDOWN is received — the `seen` assertion times out.
#[tokio::test]
async fn close_sends_a_teardown() {
    use tokio::sync::mpsc;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("rtsp://{}/live/key", listener.local_addr().unwrap());
    let (tx, mut rx) = mpsc::unbounded_channel();
    tokio::spawn(teardown_recording_peer(listener, tx));

    let mut t = tokio::time::timeout(GUARD, RtspTransport::connect(&url, &config_with_bounds()))
        .await
        .expect("connect")
        .expect("connect");
    t.setup(&[]).await.expect("setup");
    t.close();
    // Drop so the transport's ownership of the teardown task ends cleanly.
    drop(t);

    let mut saw_teardown = false;
    let deadline = tokio::time::Instant::now() + GUARD;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Some(m)) if m == "TEARDOWN" => {
                saw_teardown = true;
                break;
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => break,
        }
    }
    assert!(saw_teardown, "close() must send a TEARDOWN");
}

/// I-D(2): calling `close()` twice sends exactly ONE TEARDOWN (the second is a
/// no-op because the client is already taken).
#[tokio::test]
async fn close_twice_sends_exactly_one_teardown() {
    use tokio::sync::mpsc;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("rtsp://{}/live/key", listener.local_addr().unwrap());
    let (tx, mut rx) = mpsc::unbounded_channel();
    tokio::spawn(teardown_recording_peer(listener, tx));

    let mut t = tokio::time::timeout(GUARD, RtspTransport::connect(&url, &config_with_bounds()))
        .await
        .expect("connect")
        .expect("connect");
    t.setup(&[]).await.expect("setup");
    t.close();
    t.close(); // no-op: exactly one TEARDOWN
    drop(t);

    let mut teardowns = 0usize;
    let deadline = tokio::time::Instant::now() + GUARD;
    while let Ok(Some(m)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        if m == "TEARDOWN" {
            teardowns += 1;
        }
    }
    assert_eq!(teardowns, 1, "close() twice must send exactly one TEARDOWN");
}

/// A non-success OPTIONS reply is a failed connect, never a live connection:
/// the status guard picks the rejection arm rather than treating any
/// response as success.
#[tokio::test]
async fn a_non_success_options_reply_fails_connect_with_the_status() {
    use multimux::push::RtspPushError;
    use multimux::push::rtsp::RtspProtocolError;

    for status in ["454 Session Not Found", "500 Internal Server Error"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("rtsp://{}/live/key", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let Some((method, cseq)) = read_request(&mut sock, &mut buf).await else {
                return;
            };
            assert_eq!(method, "OPTIONS", "connect starts with OPTIONS");
            let response = format!("RTSP/1.0 {status}\r\nCSeq: {cseq}\r\n\r\n");
            let _ = sock.write_all(response.as_bytes()).await;
            let mut sink = [0u8; 1024];
            while matches!(sock.read(&mut sink).await, Ok(n) if n > 0) {}
        });
        let err = tokio::time::timeout(GUARD, RtspTransport::connect(&url, &config_with_bounds()))
            .await
            .expect("connect must not hang")
            .expect_err("a non-2xx OPTIONS reply must fail connect");
        match err {
            RtspPushError::Protocol(RtspProtocolError::Status { status, .. }) => assert!(
                status.contains("OPTIONS rejected"),
                "the error must name the rejected OPTIONS: {status}"
            ),
            other => panic!("expected Protocol(Status), got {other:?}"),
        }
        server.abort();
    }
}

/// The RTSP transport keeps its own long-lived streaming mux: two identical
/// batches in a row must not be byte-identical, because the second continues
/// the continuity counters (a fresh one-shot mux would restart them).
#[tokio::test]
async fn the_transport_muxes_through_its_own_streaming_mux() {
    let (url, _, _) = peer(AfterRecord::Drain).await;
    let mut t = tokio::time::timeout(GUARD, RtspTransport::connect(&url, &config_with_bounds()))
        .await
        .expect("connect must not hang")
        .expect("connect");
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let mut media = test_harness::collect::media_from_ts(&ts).expect("demux fixture");
    for track in &mut media.tracks {
        track.samples.truncate(2);
    }
    let first = encode_pass(&mut t, &media);
    let second = encode_pass(&mut t, &media);
    assert!(!first.is_empty(), "the fixture must produce TS bytes");
    assert_ne!(
        first, second,
        "continuity counters must continue across passes, not restart at zero"
    );
}

/// One pass of `media` through the transport's per-connection TS muxer,
/// samples fed in decode order.
fn encode_pass(transport: &mut RtspTransport, media: &test_harness::collect::Collected) -> Vec<u8> {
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
    let mut out = Vec::new();
    for (_, track, sample) in items {
        for message in transport
            .media_muxer()
            .expect("a TS push carries its own mux")
            .encode_sample(track, &sample)
            .expect("encode sample")
        {
            out.extend_from_slice(&message);
        }
    }
    out
}
