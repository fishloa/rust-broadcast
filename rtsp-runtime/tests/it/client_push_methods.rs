//! `AsyncRtspClient::announce`/`record`/`send_interleaved` (W2b-1 Task 6) — the
//! RTSP push (ANNOUNCE -> SETUP -> RECORD with interleaved delivery) needs them.
#![cfg(feature = "tokio")]

use std::time::Duration;

use rtsp_runtime::client::ClientEvent;
use rtsp_runtime::sdp::control_url;
use rtsp_runtime::server::ServerEvent;
use rtsp_runtime::{
    AsyncRtspClient, AsyncRtspServer, SessionState, StatusCode, Transport, TransportSpec,
};
use tokio::io::duplex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn test_timeouts() -> broadcast_net::timeouts::Timeouts {
    broadcast_net::timeouts::Timeouts::for_profile(broadcast_core::Profile::Headend)
        .with_connect(core::time::Duration::from_secs(10))
        .with_handshake(core::time::Duration::from_secs(10))
        .with_read_idle(core::time::Duration::from_secs(30))
        .with_write(core::time::Duration::from_secs(10))
}

/// The `Public` value a server that implements the keepalive advertises
/// (RFC 2326 §12.28); without it the client keeps alive with `OPTIONS`.
const PUBLIC_GET_PARAMETER: &str =
    "Public: OPTIONS, ANNOUNCE, SETUP, RECORD, TEARDOWN, GET_PARAMETER";

const URI: &str = "rtsp://127.0.0.1/live";

fn tcp_interleaved() -> Transport {
    Transport::single(TransportSpec::rtp_avp_tcp_interleaved(0, 1))
}

const SDP: &str = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n";

#[tokio::test]
async fn announce_then_record_round_trips_over_loopback() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let mut srv = AsyncRtspServer::from_stream(sock, crate::support::server_config())
            .expect("a server over the stream");
        // ANNOUNCE, SETUP, RECORD = 3 requests.
        let mut methods = Vec::new();
        for _ in 0..3 {
            let events = srv.next_request().await.unwrap().expect("request");
            for e in events {
                if let ServerEvent::RequestAccepted { method, .. } = e {
                    methods.push(method);
                }
            }
        }
        methods
    });

    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    let ev = client.announce(URI, SDP).await.unwrap();
    assert!(
        matches!(ev, ClientEvent::Response { status, .. } if status == StatusCode::Ok),
        "{ev:?}"
    );
    let ev = client.setup(URI, &tcp_interleaved()).await.unwrap();
    assert!(matches!(ev, ClientEvent::Response { .. }), "{ev:?}");
    let ev = client.record(URI).await.unwrap();
    assert!(
        matches!(ev, ClientEvent::Response { status, .. } if status == StatusCode::Ok),
        "{ev:?}"
    );
    // After RECORD the client session must be in the Recording state.
    assert_eq!(
        client.state(),
        rtsp_runtime::SessionState::Recording,
        "a pusher that has RECORDed must be in the Recording state"
    );

    let methods = server.await.unwrap();
    assert_eq!(methods.len(), 3, "server saw {methods:?}");
}

#[tokio::test]
async fn a_client_interleaved_send_arrives_as_a_frame_at_the_server() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let mut srv = AsyncRtspServer::from_stream(sock, crate::support::server_config())
            .expect("a server over the stream");
        loop {
            let events = srv.next_request().await.unwrap()?;
            for e in events {
                if let ServerEvent::MediaData { channel, data } = e {
                    return Some((channel, data));
                }
            }
        }
    });

    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    client.send_interleaved(0, b"media-payload").await.unwrap();

    let got = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server must receive the interleaved frame")
        .unwrap()
        .expect("a MediaData event");
    assert_eq!(got.0, 0, "channel");
    assert_eq!(got.1, b"media-payload".to_vec());
}

#[tokio::test(start_paused = true)]
async fn a_stalled_interleaved_send_times_out_at_the_write_bound() {
    // An 8-byte duplex pipe whose peer is kept alive but never drained: the
    // write blocks, and the `write` bound must fail it (paused virtual time).
    let (client_io, _server_io) = duplex(8);
    let timeouts = test_timeouts().with_write(Duration::from_secs(1));
    let mut client = AsyncRtspClient::from_stream(
        client_io,
        crate::support::io_config()
            .with_session(crate::support::session())
            .with_timeouts(timeouts),
    );
    assert_eq!(
        client.timeouts(),
        timeouts,
        "the config's timeouts reach the adapter"
    );
    // Wrapped in an outer virtual-time bound so a MISSING write bound fails
    // with a clear message instead of hanging the suite.
    let err = tokio::time::timeout(
        Duration::from_secs(5),
        client.send_interleaved(0, &[0u8; 64]),
    )
    .await
    .expect("the stalled send must fail at the write bound, not hang")
    .expect_err("the stalled send must fail at the write bound");
    assert!(
        matches!(err, rtsp_runtime::Error::Timeout { what: "write", .. }),
        "got {err:?}"
    );
}

/// The ANNOUNCE the pusher sends must carry the SDP body and
/// `Content-Type: application/sdp` on the wire (the round-trip test above only
/// counted methods). Captured by a raw listener, since `AsyncRtspServer` does
/// not surface the request body.
#[tokio::test]
async fn announce_carries_the_sdp_body_and_content_type_to_the_server() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        // Read the ANNOUNCE request (head + Content-Length body), then ack it.
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        let head_end = loop {
            let n = sock.read(&mut tmp).await.unwrap();
            assert!(n > 0, "peer closed before a full request");
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let clen = head
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().parse::<usize>().ok())?
            })
            .unwrap_or(0);
        while buf.len() < head_end + clen {
            let n = sock.read(&mut tmp).await.unwrap();
            assert!(n > 0, "peer closed before the body");
            buf.extend_from_slice(&tmp[..n]);
        }
        sock.write_all(b"RTSP/1.0 200 OK\r\nCSeq: 1\r\n\r\n")
            .await
            .unwrap();
        buf
    });

    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    let ev = client.announce(URI, SDP).await.unwrap();
    assert!(matches!(ev, ClientEvent::Response { .. }), "{ev:?}");

    let text = String::from_utf8_lossy(&server.await.unwrap()).to_string();
    assert!(
        text.starts_with("ANNOUNCE "),
        "first request must be ANNOUNCE: {text}"
    );
    assert!(
        text.to_ascii_lowercase()
            .contains("content-type: application/sdp"),
        "ANNOUNCE must declare application/sdp: {text}"
    );
    assert!(
        text.contains(SDP.trim_end_matches("\r\n")),
        "ANNOUNCE body must carry the SDP: {text}"
    );
}

/// A SEND-ONLY pusher that only calls `send_interleaved` must still refresh its
/// session: the keepalive fires at the session's half-timeout.
///
/// PRE-FIX: `send_interleaved` never drove the keepalive, so a pusher that only
/// sent interleaved media emitted no `GET_PARAMETER` and its session expired.
///
/// Driven over an in-memory duplex with the test acting as the server in
/// lockstep, so the keepalive assertion does not depend on a real IO driver
/// being polled between a clock advance and a read.
#[tokio::test(start_paused = true)]
async fn a_send_only_pusher_still_emits_a_get_parameter_keepalive() {
    let (client_io, mut peer) = duplex(64 * 1024);
    let mut client = AsyncRtspClient::from_stream(
        client_io,
        crate::support::io_config()
            .with_session(crate::support::session())
            .with_timeouts(test_timeouts()),
    );

    // Advertise `GET_PARAMETER`, so the keepalive below is that method.
    let resp = tokio::join!(
        client.options(URI),
        answer_next(&mut peer, Some(PUBLIC_GET_PARAMETER))
    );
    assert!(matches!(resp.0.unwrap(), ClientEvent::Response { .. }));
    let resp = tokio::join!(client.announce(URI, SDP), answer_next(&mut peer, None));
    assert!(matches!(resp.0.unwrap(), ClientEvent::Response { .. }));
    let transport = tcp_interleaved();
    let resp = tokio::join!(
        client.setup(URI, &transport),
        answer_next(&mut peer, Some("Session: 12345678;timeout=2"))
    );
    assert!(matches!(resp.0.unwrap(), ClientEvent::Response { .. }));
    let resp = tokio::join!(client.record(URI), answer_next(&mut peer, None));
    assert!(matches!(resp.0.unwrap(), ClientEvent::Response { .. }));

    // The first send writes an interleaved frame (and no keepalive yet); read
    // and discard it.
    client.send_interleaved(0, b"frame").await.unwrap();
    let frame = read_one_interleaved(&mut peer).await;
    assert_eq!(frame, b"frame", "the pusher's frame must reach the peer");

    // Advance past the keepalive half-timeout (timeout=2 -> 1 s) so the next
    // send must emit a GET_PARAMETER as well.
    tokio::time::advance(Duration::from_secs(5)).await;

    // `send_interleaved` must emit the keepalive BEFORE the frame: read the
    // GET_PARAMETER, answer it 200, then read the frame it wrote after it.
    client.send_interleaved(0, b"frame").await.unwrap();
    // Bounded so a MISSING keepalive fails cleanly instead of hanging the run.
    let (head, _) = tokio::time::timeout(Duration::from_secs(60), read_one_request(&mut peer))
        .await
        .expect("the pusher must emit its keepalive instead of blocking the peer");
    assert!(
        head.starts_with("GET_PARAMETER"),
        "a send-only pusher must emit a GET_PARAMETER keepalive; got: {head}"
    );
    let cseq = header_of(&head, "cseq");
    peer.write_all(
        format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nSession: 12345678\r\n\r\n").as_bytes(),
    )
    .await
    .unwrap();
    let frame = read_one_interleaved(&mut peer).await;
    assert_eq!(
        frame, b"frame",
        "the post-keepalive frame must reach the peer"
    );
}

/// Read one interleaved frame (`$` + channel + big-endian length + payload) off
/// `peer` and return its payload.
async fn read_one_interleaved(peer: &mut tokio::io::DuplexStream) -> Vec<u8> {
    let mut hdr = [0u8; 4];
    peer.read_exact(&mut hdr).await.unwrap();
    assert_eq!(hdr[0], b'$', "interleaved frame must start with $");
    let len = usize::from(u16::from_be_bytes([hdr[2], hdr[3]]));
    let mut payload = vec![0u8; len];
    peer.read_exact(&mut payload).await.unwrap();
    payload
}

/// A `454 Session Not Found` (RFC 2326 §11.3.2) that the server sends in
/// answer to our `GET_PARAMETER` keepalive must be SURFACED to the pusher, not
/// silently discarded by the send-only drain: `send_interleaved` must fail with
/// [`rtsp_runtime::Error::SessionNotFound`] so the pusher learns the session is
/// gone on its next call (instead of only via a later write error).
///
/// PRE-FIX: `drain_inbound` matched every control response into `_ => {}`, so
/// the 454 was swallowed and the pusher kept sending into a dead session.
///
/// Driven over an in-memory duplex with the test itself acting as the server in
/// lockstep (read a request, write its response), so there is no reliance on a
/// real IO driver being polled between a clock advance and a read — the whole
/// exchange is deterministic.
#[tokio::test(start_paused = true)]
async fn a_454_keepalive_response_is_surfaced_not_discarded() {
    // 64 KiB each way — the manually-driven peer never fills them.
    let (client_io, mut peer) = duplex(64 * 1024);
    let mut client = AsyncRtspClient::from_stream(
        client_io,
        crate::support::io_config()
            .with_session(crate::support::session())
            .with_timeouts(test_timeouts()),
    );

    // Advertise `GET_PARAMETER`, so the keepalive below is that method.
    let resp = tokio::join!(
        client.options(URI),
        answer_next(&mut peer, Some(PUBLIC_GET_PARAMETER))
    );
    assert!(matches!(resp.0.unwrap(), ClientEvent::Response { .. }));
    // ANNOUNCE.
    let resp = tokio::join!(client.announce(URI, SDP), answer_next(&mut peer, None));
    assert!(matches!(resp.0.unwrap(), ClientEvent::Response { .. }));
    // SETUP: allocate a session with a 2 s timeout so the keepalive is due
    // after 1 s (its half-timeout floor).
    let transport = tcp_interleaved();
    let resp = tokio::join!(
        client.setup(URI, &transport),
        answer_next(&mut peer, Some("Session: 12345678;timeout=2"))
    );
    assert!(matches!(resp.0.unwrap(), ClientEvent::Response { .. }));
    // RECORD.
    let resp = tokio::join!(client.record(URI), answer_next(&mut peer, None));
    assert!(matches!(resp.0.unwrap(), ClientEvent::Response { .. }));

    // Advance past the keepalive half-timeout so the next send emits a
    // GET_PARAMETER (a no-op before this point).
    tokio::time::advance(Duration::from_secs(5)).await;

    // Drive the keepalive explicitly, read its request to learn the CSeq, then
    // queue the 454 the "server" answers with.
    client.poll_keepalive().await.unwrap();
    let cseq = read_cseq_of(&mut peer, "GET_PARAMETER").await;
    peer.write_all(
        format!("RTSP/1.0 454 Session Not Found\r\nCSeq: {cseq}\r\nSession: 12345678\r\n\r\n")
            .as_bytes(),
    )
    .await
    .unwrap();

    // The NEXT send must surface the 454 it drains, not swallow it.
    let err = client
        .send_interleaved(0, b"frame")
        .await
        .expect_err("a drained 454 must surface, not be discarded");
    assert!(
        matches!(
            err,
            rtsp_runtime::Error::SessionNotFound {
                method: rtsp_runtime::Method::GetParameter,
                ..
            }
        ),
        "a 454 to the keepalive must surface as SessionNotFound(GetParameter), got {err:?}"
    );
}

/// Read one RTSP request off `peer` and answer it `200 OK` (the ANNOUNCE
/// round-trip needs a CSeq); `extra_headers` is appended verbatim, e.g. a
/// `Session` header. Returns nothing — used via `join!` alongside the client's
/// own round-trip call.
async fn answer_next(peer: &mut tokio::io::DuplexStream, extra_headers: Option<&str>) {
    let (head, _body) = read_one_request(peer).await;
    let cseq = header_of(&head, "cseq");
    let extra = extra_headers
        .map(|h| format!("{h}\r\n"))
        .unwrap_or_default();
    peer.write_all(format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{extra}\r\n").as_bytes())
        .await
        .unwrap();
}

/// Read one request off `peer`, assert its method, and return its `CSeq`.
async fn read_cseq_of(peer: &mut tokio::io::DuplexStream, method: &str) -> String {
    let (head, _body) = read_one_request(peer).await;
    assert!(
        head.starts_with(method),
        "expected a {method} request, got: {head}"
    );
    header_of(&head, "cseq")
}

/// Read one RTSP request (head + `Content-Length` body) off `peer`, returning
/// the head text and the body bytes. Reads byte-by-byte so it never over-reads
/// past this request into a following interleaved frame.
async fn read_one_request(peer: &mut tokio::io::DuplexStream) -> (String, Vec<u8>) {
    const BLANK: [u8; 4] = [0x0D, 0x0A, 0x0D, 0x0A];
    let mut buf: Vec<u8> = Vec::new();
    let mut byte = [0u8; 1];
    let head_end = loop {
        let n = peer.read(&mut byte).await.unwrap();
        assert!(n > 0, "peer closed before a full request");
        buf.push(byte[0]);
        if buf.len() >= 4 && buf[buf.len() - 4..] == BLANK {
            break buf.len();
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let clen = header_of(&head, "content-length")
        .parse::<usize>()
        .unwrap_or(0);
    let mut body = vec![0u8; clen];
    if clen > 0 {
        peer.read_exact(&mut body).await.unwrap();
    }
    (head, body)
}

/// Case-insensitive lookup of a header's value in a raw RTSP head.
fn header_of(head: &str, name: &str) -> String {
    head.lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case(name).then(|| v.trim().to_string())
        })
        .unwrap_or_default()
}

/// A peer that floods interleaved frames must not make `send_interleaved`'s
/// inbound drain loop forever: the drain is capped per call, so the pusher's
/// own send still completes. PRE-FIX `drain_inbound` looped until the socket
/// went quiet, so a continuously-streaming (or hostile RECORD peer) starved the
/// send — this call would never return.
#[tokio::test]
async fn a_flooding_peer_does_not_starve_the_send() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    // The peer writes interleaved RTP frames (`$` + channel + len + payload)
    // as fast as it can, forever, until the client drops the connection.
    let http_server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        // A 32-byte frame on channel 0: no `\r\n` so it can never be mistaken
        // for a control response.
        let mut frame = vec![b'$', 0u8, 0u8, 30u8];
        frame.extend(std::iter::repeat_n(0xABu8, 30));
        loop {
            if sock.write_all(&frame).await.is_err() {
                return;
            }
        }
    });

    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    // `send_interleaved` drains inbound first; against a peer that never stops
    // writing it must still return promptly (the drain is capped per call).
    let sent =
        tokio::time::timeout(Duration::from_secs(5), client.send_interleaved(0, b"ping")).await;
    assert!(
        sent.is_ok(),
        "send_interleaved must return even while the peer floods interleaved frames"
    );
    http_server.abort();
}

/// `send_interleaved` probes the inbound side once per frame (`drain_inbound`).
/// That probe must be a single non-blocking poll, NOT a `timeout(ZERO, ..)`:
/// tokio rounds a timer deadline up to its next 1 ms tick, so a zero timeout
/// that finds nothing ready parks the task ~1.5 ms per frame, capping a pusher
/// at ~650 packets/s (~0.85 MB/s of TS). This needs REAL time (paused virtual
/// time resolves a zero deadline instantly and hides the park): the broken
/// path costs >= 1.5 s for these 1000 frames, a healthy one tens of ms, so
/// the 750 ms bound has a >20x margin on the healthy side.
#[tokio::test]
async fn send_interleaved_never_parks_on_the_inbound_probe() {
    const FRAMES: usize = 1000;
    const BOUND: Duration = Duration::from_millis(750);
    let (client_io, _server_io) = duplex(8 << 20);
    let mut client = AsyncRtspClient::from_stream(
        client_io,
        crate::support::io_config()
            .with_session(crate::support::session())
            .with_timeouts(test_timeouts()),
    );
    let start = std::time::Instant::now();
    for _ in 0..FRAMES {
        client.send_interleaved(0, &[0u8; 1316]).await.unwrap();
    }
    let took = start.elapsed();
    assert!(
        took < BOUND,
        "{FRAMES} sends against an idle peer took {took:?} (>= {BOUND:?}): the inbound \
         probe is waiting on a timer tick instead of polling once"
    );
}

#[tokio::test]
async fn start_record_announces_sets_up_the_control_url_and_records() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    // A recording relay: keeps each request's line and headers, and answers
    // every one with 200 OK plus a Session id on SETUP (RFC 2326 §12.37).
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = match sock.read(&mut chunk).await {
                Ok(0) | Err(_) => return seen,
                Ok(n) => n,
            };
            buf.extend_from_slice(&chunk[..n]);
            while let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..end]).into_owned();
                let body_len = head
                    .lines()
                    .find_map(|l| {
                        let (name, value) = l.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                if buf.len() < end + 4 + body_len {
                    break;
                }
                buf.drain(..end + 4 + body_len);
                let request_line = head.lines().next().unwrap_or_default().to_string();
                let is_setup = request_line.starts_with("SETUP ");
                let cseq = head
                    .lines()
                    .find_map(|l| l.strip_prefix("CSeq:"))
                    .unwrap_or("1")
                    .trim()
                    .to_string();
                seen.push(head);
                let extra = if is_setup { "Session: 1\r\n" } else { "" };
                let response = format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{extra}\r\n");
                if sock.write_all(response.as_bytes()).await.is_err() {
                    return seen;
                }
            }
        }
    });

    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    let url = url::Url::parse(&format!("rtsp://{addr}/live/key")).unwrap();
    client.start_record(&url, SDP, 0).await.unwrap();
    assert_eq!(client.state(), SessionState::Recording);
    client.teardown(url.as_str()).await.unwrap();
    drop(client);

    let seen = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server must finish")
        .unwrap();
    let lines: Vec<&str> = seen
        .iter()
        .map(|h| h.lines().next().unwrap_or(""))
        .collect();
    assert_eq!(
        lines,
        vec![
            format!("ANNOUNCE rtsp://{addr}/live/key RTSP/1.0"),
            format!("SETUP rtsp://{addr}/live/key/trackID=0 RTSP/1.0"),
            format!("RECORD rtsp://{addr}/live/key RTSP/1.0"),
            format!("TEARDOWN rtsp://{addr}/live/key RTSP/1.0"),
        ]
    );
    assert!(
        seen[1].contains("interleaved=0-1") && seen[1].contains("mode=\"RECORD\""),
        "SETUP must ask for record mode on the interleaved pair: {}",
        seen[1]
    );
    assert!(
        seen[0].contains("Content-Type: application/sdp"),
        "{}",
        seen[0]
    );
}

#[tokio::test]
async fn start_record_fails_a_rejected_request_naming_its_method() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut chunk = [0u8; 4096];
        loop {
            let n = match sock.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            let text = String::from_utf8_lossy(&chunk[..n]).into_owned();
            if !text.contains("\r\n\r\n") {
                continue;
            }
            let cseq = text
                .lines()
                .find_map(|l| l.strip_prefix("CSeq:"))
                .unwrap_or("1")
                .trim()
                .to_string();
            let response = if text.starts_with("SETUP ") {
                format!("RTSP/1.0 461 Unsupported Transport\r\nCSeq: {cseq}\r\n\r\n")
            } else if text.starts_with("DESCRIBE ") {
                let body = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\na=control:trackID=0\r\n";
                format!(
                    "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                )
            } else {
                format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n\r\n")
            };
            if sock.write_all(response.as_bytes()).await.is_err() {
                return;
            }
        }
    });

    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    let url = url::Url::parse(&format!("rtsp://{addr}/live/key")).unwrap();
    let err = client.start_record(&url, SDP, 0).await.expect_err("461");
    assert!(
        matches!(
            err,
            rtsp_runtime::Error::UnexpectedResponse {
                method: rtsp_runtime::Method::Setup,
                ..
            }
        ),
        "{err:?}"
    );
    drop(server);
}

#[test]
fn control_url_appends_one_track_id_segment() {
    let base = url::Url::parse("rtsp://h:554/push/").unwrap();
    assert_eq!(control_url(&base).unwrap(), "rtsp://h:554/push/trackID=0");
    let base = url::Url::parse("rtsp://[::1]/push").unwrap();
    assert_eq!(control_url(&base).unwrap(), "rtsp://[::1]/push/trackID=0");
    let cannot_be_a_base = url::Url::parse("rtsp:cam").unwrap();
    assert!(matches!(
        control_url(&cannot_be_a_base),
        Err(rtsp_runtime::Error::InvalidUrl { .. })
    ));
}

fn request_transport(head: &str) -> Option<String> {
    head.lines()
        .find_map(|l| l.strip_prefix("Transport:"))
        .map(|t| t.trim().to_owned())
}

#[tokio::test]
async fn start_play_describes_sets_up_and_plays() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = match sock.read(&mut chunk).await {
                Ok(0) | Err(_) => return seen,
                Ok(n) => n,
            };
            buf.extend_from_slice(&chunk[..n]);
            while let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..end]).into_owned();
                let body_len = head
                    .lines()
                    .find_map(|l| {
                        let (name, value) = l.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                if buf.len() < end + 4 + body_len {
                    break;
                }
                buf.drain(..end + 4 + body_len);
                let request_line = head.lines().next().unwrap_or_default().to_string();
                let is_setup = request_line.starts_with("SETUP ");
                let cseq = head
                    .lines()
                    .find_map(|l| l.strip_prefix("CSeq:"))
                    .unwrap_or("1")
                    .trim()
                    .to_string();
                let echoed = request_transport(&head)
                    .map(|t| format!("Transport: {t}\r\n"))
                    .unwrap_or_default();
                seen.push(head);
                let extra = if is_setup {
                    format!("Session: 1\r\n{echoed}")
                } else {
                    String::new()
                };
                let body = if request_line.starts_with("DESCRIBE ") {
                    "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\na=control:trackID=0\r\n"
                } else {
                    ""
                };
                let response = if body.is_empty() {
                    format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{extra}\r\n")
                } else {
                    format!(
                        "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n{extra}\r\n{}",
                        body.len(),
                        body
                    )
                };
                if sock.write_all(response.as_bytes()).await.is_err() {
                    return seen;
                }
            }
        }
    });

    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    let url = url::Url::parse(&format!("rtsp://{addr}/live/key")).unwrap();
    let session = client.start_play(&url, 0, usize::MAX).await.unwrap();
    assert_eq!(session.tracks.len(), 1);
    assert_eq!(session.tracks[0].channel, 0);
    client.teardown(url.as_str()).await.unwrap();
    drop(client);

    let seen = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server must finish")
        .unwrap();
    let lines: Vec<&str> = seen
        .iter()
        .map(|h| h.lines().next().unwrap_or(""))
        .collect();
    assert_eq!(
        lines,
        vec![
            format!("DESCRIBE rtsp://{addr}/live/key RTSP/1.0"),
            format!("SETUP rtsp://{addr}/live/key/trackID=0 RTSP/1.0"),
            format!("PLAY rtsp://{addr}/live/key RTSP/1.0"),
            format!("TEARDOWN rtsp://{addr}/live/key RTSP/1.0"),
        ]
    );
}

struct PlayServer {
    describe_headers: &'static str,
    media_controls: &'static [&'static str],
    setup_transport: Option<&'static str>,
}

fn play_sdp(controls: &[&str]) -> String {
    let mut sdp = String::from("v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n");
    for control in controls {
        sdp.push_str(&format!("m=video 0 RTP/AVP 96\r\na=control:{control}\r\n"));
    }
    sdp
}

async fn spawn_play_server(
    config: PlayServer,
) -> (std::net::SocketAddr, tokio::task::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut seen: Vec<String> = Vec::new();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = match sock.read(&mut chunk).await {
                Ok(0) | Err(_) => return seen,
                Ok(n) => n,
            };
            buf.extend_from_slice(&chunk[..n]);
            while let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..end]).into_owned();
                buf.drain(..end + 4);
                let request_line = head.lines().next().unwrap_or_default().to_string();
                let cseq = head
                    .lines()
                    .find_map(|l| l.strip_prefix("CSeq:"))
                    .unwrap_or("1")
                    .trim()
                    .to_string();
                let head_for_transport = head.clone();
                seen.push(head);
                let response = if request_line.starts_with("DESCRIBE ") {
                    let body = play_sdp(config.media_controls);
                    format!(
                        "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{}Content-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{}",
                        config.describe_headers.replace("{addr}", &addr.to_string()),
                        body.len(),
                        body
                    )
                } else if request_line.starts_with("SETUP ") {
                    let transport = config
                        .setup_transport
                        .map(str::to_owned)
                        .or_else(|| request_transport(&head_for_transport))
                        .map(|t| format!("Transport: {t}\r\n"))
                        .unwrap_or_default();
                    format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nSession: 1\r\n{transport}\r\n")
                } else {
                    format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n\r\n")
                };
                if sock.write_all(response.as_bytes()).await.is_err() {
                    return seen;
                }
            }
        }
    });
    (addr, handle)
}

fn request_lines(seen: &[String]) -> Vec<&str> {
    seen.iter()
        .map(|h| h.lines().next().unwrap_or(""))
        .collect()
}

#[tokio::test]
async fn start_play_assigns_consecutive_interleaved_pairs_per_media() {
    let (addr, server) = spawn_play_server(PlayServer {
        describe_headers: "",
        media_controls: &["trackID=0", "trackID=1"],
        setup_transport: None,
    })
    .await;
    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    let url = url::Url::parse(&format!("rtsp://{addr}/live/key")).unwrap();
    let session = client.start_play(&url, 0, usize::MAX).await.unwrap();
    let channels: Vec<u8> = session.tracks.iter().map(|t| t.channel).collect();
    assert_eq!(channels, vec![0, 2]);
    assert!(session.skipped.is_empty());
    drop(client);

    let seen = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server must finish")
        .unwrap();
    assert_eq!(
        request_lines(&seen),
        vec![
            format!("DESCRIBE rtsp://{addr}/live/key RTSP/1.0"),
            format!("SETUP rtsp://{addr}/live/key/trackID=0 RTSP/1.0"),
            format!("SETUP rtsp://{addr}/live/key/trackID=1 RTSP/1.0"),
            format!("PLAY rtsp://{addr}/live/key RTSP/1.0"),
        ]
    );
    assert!(seen[1].contains("interleaved=0-1"), "{}", seen[1]);
    assert!(seen[2].contains("interleaved=2-3"), "{}", seen[2]);
}

#[tokio::test]
async fn start_play_skips_foreign_authority_media() {
    let (addr, server) = spawn_play_server(PlayServer {
        describe_headers: "",
        media_controls: &["trackID=0", "rtsp://other.example/x"],
        setup_transport: None,
    })
    .await;
    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    let url = url::Url::parse(&format!("rtsp://{addr}/live/key")).unwrap();
    let session = client.start_play(&url, 0, usize::MAX).await.unwrap();
    assert_eq!(session.tracks.len(), 1);
    assert_eq!(session.skipped, vec!["rtsp://other.example/x".to_string()]);
    drop(client);

    let seen = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server must finish")
        .unwrap();
    let setups = request_lines(&seen)
        .into_iter()
        .filter(|l| l.starts_with("SETUP "))
        .count();
    assert_eq!(setups, 1);
}

#[tokio::test]
async fn start_play_rejects_a_server_reusing_an_interleaved_channel() {
    let (addr, _server) = spawn_play_server(PlayServer {
        describe_headers: "",
        media_controls: &["trackID=0", "trackID=1"],
        setup_transport: Some("RTP/AVP/TCP;unicast;interleaved=0-1"),
    })
    .await;
    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    let url = url::Url::parse(&format!("rtsp://{addr}/live/key")).unwrap();
    let err = client
        .start_play(&url, 0, usize::MAX)
        .await
        .expect_err("collision");
    assert!(matches!(
        err,
        rtsp_runtime::Error::InterleavedChannelCollision { channel: 0, .. }
    ));
}

#[tokio::test]
async fn start_play_resolves_controls_against_content_base() {
    let (addr, server) = spawn_play_server(PlayServer {
        describe_headers: "Content-Base: rtsp://{addr}/base/\r\n",
        media_controls: &["trackID=0"],
        setup_transport: None,
    })
    .await;
    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    let url = url::Url::parse(&format!("rtsp://{addr}/live/key")).unwrap();
    client.start_play(&url, 0, usize::MAX).await.unwrap();
    drop(client);

    let seen = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server must finish")
        .unwrap();
    assert_eq!(
        request_lines(&seen)[1],
        format!("SETUP rtsp://{addr}/base/trackID=0 RTSP/1.0")
    );
}

#[tokio::test]
async fn start_play_fails_when_channels_run_out() {
    let (addr, _server) = spawn_play_server(PlayServer {
        describe_headers: "",
        media_controls: &["trackID=0", "trackID=1"],
        setup_transport: None,
    })
    .await;
    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    let url = url::Url::parse(&format!("rtsp://{addr}/live/key")).unwrap();
    let err = client
        .start_play(&url, 254, usize::MAX)
        .await
        .expect_err("exhausted");
    assert!(matches!(
        err,
        rtsp_runtime::Error::InterleavedChannelExhausted
    ));
}

#[test]
fn resolve_control_refuses_foreign_authority() {
    let req = url::Url::parse("rtsp://cam/live").unwrap();
    let base = url::Url::parse("rtsp://other/base").unwrap();
    assert!(rtsp_runtime::sdp::resolve_control(&req, &base, Some("trackID=1")).is_none());
}

#[tokio::test]
async fn start_play_unexpected_response_yields_typed_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut chunk = [0u8; 4096];
        loop {
            let n = match sock.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            let text = String::from_utf8_lossy(&chunk[..n]).into_owned();
            if !text.contains("\r\n\r\n") {
                continue;
            }
            let cseq = text
                .lines()
                .find_map(|l| l.strip_prefix("CSeq:"))
                .unwrap_or("1")
                .trim()
                .to_string();
            let response = if text.starts_with("SETUP ") {
                format!("RTSP/1.0 461 Unsupported Transport\r\nCSeq: {cseq}\r\n\r\n")
            } else if text.starts_with("DESCRIBE ") {
                let body = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\na=control:trackID=0\r\n";
                format!(
                    "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                )
            } else {
                format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n\r\n")
            };
            if sock.write_all(response.as_bytes()).await.is_err() {
                return;
            }
        }
    });
    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    let url = url::Url::parse(&format!("rtsp://{addr}/live/key")).unwrap();
    let err = client
        .start_play(&url, 0, usize::MAX)
        .await
        .expect_err("461");
    assert!(matches!(
        err,
        rtsp_runtime::Error::UnexpectedResponse { .. }
    ));
    drop(server);
}

#[tokio::test]
async fn start_record_announce_rejected_sends_only_one_request() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = match sock.read(&mut chunk).await {
                Ok(0) | Err(_) => return buf,
                Ok(n) => n,
            };
            buf.extend_from_slice(&chunk[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                let cseq = String::from_utf8_lossy(&buf)
                    .lines()
                    .find_map(|l| l.strip_prefix("CSeq:"))
                    .unwrap_or("1")
                    .trim()
                    .to_string();
                let _ = sock
                    .write_all(format!("RTSP/1.0 403 Forbidden\r\nCSeq: {cseq}\r\n\r\n").as_bytes())
                    .await;
                return buf;
            }
        }
    });

    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    let url = url::Url::parse(&format!("rtsp://user:secret@{addr}/live/key")).unwrap();
    let err = client.start_record(&url, SDP, 0).await.expect_err("403");
    assert!(
        matches!(
            err,
            rtsp_runtime::Error::UnexpectedResponse {
                method: rtsp_runtime::Method::Announce,
                ..
            }
        ),
        "{err:?}"
    );
    let seen = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server must finish")
        .unwrap();
    let text = String::from_utf8_lossy(&seen);
    let count = text.matches("ANNOUNCE ").count()
        + text.matches("SETUP ").count()
        + text.matches("RECORD ").count();
    assert_eq!(count, 1, "server saw more than one request: {text}");
    drop(client);
}

#[tokio::test]
async fn start_record_channel_255_is_exhausted() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = listener.accept().await;
    });
    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    let url = url::Url::parse(&format!("rtsp://{addr}/live/key")).unwrap();
    let err = client
        .start_record(&url, SDP, 255)
        .await
        .expect_err("exhausted");
    assert!(
        matches!(err, rtsp_runtime::Error::InterleavedChannelExhausted),
        "{err:?}"
    );
    drop(server);
    drop(client);
}

#[tokio::test]
async fn start_record_does_not_leak_password_in_request_line() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = match sock.read(&mut chunk).await {
                Ok(0) | Err(_) => return seen,
                Ok(n) => n,
            };
            buf.extend_from_slice(&chunk[..n]);
            while let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..end]).into_owned();
                let body_len = head
                    .lines()
                    .find_map(|l| {
                        let (name, value) = l.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                if buf.len() < end + 4 + body_len {
                    break;
                }
                buf.drain(..end + 4 + body_len);
                let request_line = head.lines().next().unwrap_or_default().to_string();
                let is_setup = request_line.starts_with("SETUP ");
                seen.push(head);
                let cseq = seen
                    .last()
                    .unwrap()
                    .lines()
                    .find_map(|l| l.strip_prefix("CSeq:"))
                    .unwrap_or("1")
                    .trim()
                    .to_string();
                let extra = if is_setup { "Session: 1\r\n" } else { "" };
                let response = format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{extra}\r\n");
                if sock.write_all(response.as_bytes()).await.is_err() {
                    return seen;
                }
            }
        }
    });

    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    let url = url::Url::parse(&format!("rtsp://user:secret@{addr}/live/key")).unwrap();
    client.start_record(&url, SDP, 0).await.unwrap();
    client
        .teardown(format!("rtsp://{addr}/live/key").as_str())
        .await
        .unwrap();
    drop(client);

    let seen = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("server must finish")
        .unwrap();
    for head in &seen {
        let line = head.lines().next().unwrap_or("");
        assert!(
            !line.contains("secret"),
            "password leaked in request line: {line}"
        );
    }
}

/// A `SETUP` the server refuses (461: this transport is not supported for
/// that section) drops that media section and the rest still play; the whole
/// flow ends only when nothing could be set up.
#[tokio::test]
async fn start_play_skips_a_refused_media_section() {
    const SDP: &str = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
        m=video 0 RTP/AVP 96\r\na=control:trackID=0\r\n\
        m=audio 0 RTP/AVP 97\r\na=control:trackID=1\r\n";

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut setups = 0usize;
        let mut chunk = [0u8; 4096];
        loop {
            let n = match sock.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            buf.extend_from_slice(&chunk[..n]);
            while let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..end]).into_owned();
                let body_len = head
                    .lines()
                    .find_map(|l| {
                        let (name, value) = l.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                if buf.len() < end + 4 + body_len {
                    break;
                }
                buf.drain(..end + 4 + body_len);
                let request_line = head.lines().next().unwrap_or_default().to_string();
                let cseq = head
                    .lines()
                    .find_map(|l| l.strip_prefix("CSeq:"))
                    .unwrap_or("1")
                    .trim()
                    .to_string();
                let response = if request_line.starts_with("DESCRIBE ") {
                    format!(
                        "RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{SDP}",
                        SDP.len()
                    )
                } else if request_line.starts_with("SETUP ") {
                    setups += 1;
                    if setups == 1 {
                        // The first section's transport is refused.
                        format!("RTSP/1.0 461 Unsupported Transport\r\nCSeq: {cseq}\r\n\r\n")
                    } else {
                        let echoed = request_transport(&head)
                            .map(|t| format!("Transport: {t}\r\n"))
                            .unwrap_or_default();
                        format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\nSession: 1\r\n{echoed}\r\n")
                    }
                } else {
                    format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n\r\n")
                };
                if sock.write_all(response.as_bytes()).await.is_err() {
                    return;
                }
            }
        }
    });

    let mut client = AsyncRtspClient::connect(addr, crate::support::io_config())
        .await
        .unwrap();
    let url = url::Url::parse(&format!("rtsp://{addr}/live/key")).unwrap();
    let session = client
        .start_play(&url, 0, usize::MAX)
        .await
        .expect("the section that did set up still plays");
    assert_eq!(session.tracks.len(), 1, "one section was refused");
    assert_eq!(session.damage.len(), 1, "the refusal is reported");
    assert_eq!(
        session.damage[0].kind(),
        broadcast_core::damage::DamageKind::TrackDropped
    );
    // The report names the SDP media section that was refused.
    assert_eq!(session.damage[0].location().ordinal(), Some(0));
    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test(start_paused = true)]
async fn bytes_read_before_the_client_took_the_stream_are_read_first() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (client_io, mut peer) = duplex(4096);
    let received = b"$\x00\x00\x02ab$\x01\x00\x02c";
    let config = crate::support::client_config().with_initial_cseq(8);
    let session = rtsp_runtime::ClientSession::new(config).unwrap();
    let config = crate::support::io_config().with_session(session);
    let mut client = AsyncRtspClient::from_stream_after(client_io, config, received);
    let media = |event| match event {
        Ok(Some(ClientEvent::MediaData { channel, data })) => (channel, data.to_vec()),
        other => panic!("{other:?}"),
    };
    let bound = Duration::from_secs(5);
    let first = tokio::time::timeout(bound, client.recv_interleaved()).await;
    let first = first.expect("the bytes are there before the peer sends any");
    assert_eq!(media(first), (0, b"ab".to_vec()));
    peer.write_all(b"d").await.unwrap();
    let second = client.recv_interleaved().await;
    assert_eq!(media(second), (1, b"cd".to_vec()));
    let answer = async {
        let mut request = vec![0; 1024];
        let count = peer.read(&mut request).await.unwrap();
        let request = String::from_utf8_lossy(&request[..count]).into_owned();
        peer.write_all(b"RTSP/1.0 200 OK\r\nCSeq: 8\r\n\r\n")
            .await
            .unwrap();
        request
    };
    let (answered, request) = tokio::join!(client.options("rtsp://h/s"), answer);
    answered.unwrap();
    assert!(request.contains("CSeq: 8\r\n"), "{request}");
}
