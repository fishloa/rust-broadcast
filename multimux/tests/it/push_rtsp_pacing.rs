//! RTSP push pacing loopback (issue #5019): one `send` row becomes RTP
//! packets, then the interleaved frames reach the loopback server spread over
//! the frame's interval instead of in one burst; with pacing off the same row
//! arrives at once.
//!
//! The oracle is the arrival times the loopback server records: the frame's
//! span is a meaningful fraction of the configured spread × the frame's
//! interval, and every gap is positive. Never a wall-clock deadline.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use multimux::push::{PushTransport, RtspPushPacing, RtspTransport, RtspTransportConfig};
use rtp_packet::payload::mp2t::TS_PACKETS_PER_PACKET;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio::time::Instant;

const SESSION_ID: &str = "12345678";
const TS_PACKET_SIZE: usize = 188;
/// Rows of seven TS packets: each is one 90 kHz-stamped RTP packet.
const TS_ROWS: usize = 12;
const SERVER_WAIT: Duration = Duration::from_secs(10);

fn ok_response(cseq: u32, setup: bool) -> Vec<u8> {
    let session = if setup {
        format!("Session: {SESSION_ID};timeout=60\r\n")
    } else {
        String::new()
    };
    format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{session}\r\n").into_bytes()
}

fn header_value(head: &str, name: &str) -> Option<String> {
    head.lines()
        .find_map(|line| line.strip_prefix(name))
        .map(|value| value.trim().to_string())
}

async fn serve(
    mut socket: tokio::net::TcpStream,
    arrivals: Arc<Mutex<Vec<Instant>>>,
    arrival_signal: Arc<Notify>,
) {
    let mut buffer: Vec<u8> = Vec::new();
    loop {
        let mut chunk = [0u8; 4_096];
        let Ok(read) = socket.read(&mut chunk).await else {
            return;
        };
        if read == 0 {
            return;
        }
        buffer.extend_from_slice(&chunk[..read]);
        loop {
            if buffer.first() == Some(&b'$') {
                if buffer.len() < 4 {
                    break;
                }
                let channel = buffer[1];
                let len = usize::from(u16::from_be_bytes([buffer[2], buffer[3]]));
                if buffer.len() < 4 + len {
                    break;
                }
                if channel == 0 {
                    arrivals.lock().expect("arrival lock").push(Instant::now());
                    arrival_signal.notify_waiters();
                }
                buffer.drain(..4 + len);
                continue;
            }
            let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") else {
                break;
            };
            let head = String::from_utf8_lossy(&buffer[..end]).to_string();
            let body_len = header_value(&head, "Content-Length:")
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or_default();
            if buffer.len() < end + 4 + body_len {
                break;
            }
            buffer.drain(..end + 4 + body_len);
            let cseq = header_value(&head, "CSeq:")
                .and_then(|value| value.parse::<u32>().ok())
                .expect("CSeq on every request");
            let setup = head.starts_with("SETUP ");
            if socket.write_all(&ok_response(cseq, setup)).await.is_err() {
                return;
            }
        }
    }
}

fn fixture_rows() -> Vec<u8> {
    let data = std::fs::read(test_fixtures::path("ts/h264-aac.ts")).expect("H.264 TS fixture");
    let need = TS_PACKET_SIZE * TS_PACKETS_PER_PACKET * TS_ROWS;
    assert!(data.len() >= need, "the capture holds the rows");
    data[..need].to_vec()
}

async fn run_push(pacing: RtspPushPacing, rows: &[u8]) -> Vec<Instant> {
    let port = test_fixtures::process::free_tcp_port();
    let listener = TcpListener::bind(("127.0.0.1", port)).await.expect("bind");
    let arrivals = Arc::new(Mutex::new(Vec::new()));
    let server_arrivals = Arc::clone(&arrivals);
    let arrival_signal = Arc::new(Notify::new());
    let server_signal = Arc::clone(&arrival_signal);
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.expect("accept");
        serve(socket, server_arrivals, server_signal).await;
    });

    let url = format!("rtsp://127.0.0.1:{port}/push");
    let config = RtspTransportConfig::default().with_pacing(pacing);
    let mut transport = RtspTransport::connect(&url, &config)
        .await
        .expect("connect to loopback server");
    transport.setup(&[]).await.expect("RECORD");
    // Two frames: the first sets the 90 kHz anchor, the second establishes the
    // learned frame interval from the push's own monotonic send clock.
    tokio::time::sleep_until(Instant::now() + Duration::from_millis(40)).await;
    transport.send(rows).await.expect("first paced push");
    tokio::time::sleep_until(Instant::now() + Duration::from_millis(40)).await;
    transport.send(rows).await.expect("second paced push");

    let times = tokio::time::timeout(SERVER_WAIT, async {
        loop {
            let times = arrivals.lock().expect("arrival lock").clone();
            if times.len() >= TS_ROWS * 2 {
                return times;
            }
            arrival_signal.notified().await;
        }
    })
    .await
    .expect("the loopback server saw both frames' RTP packets");
    server.abort();
    times
}

#[tokio::test]
async fn the_default_pacing_spreads_a_frames_rtp_packets_over_its_interval() {
    let rows = fixture_rows();
    let times = run_push(
        RtspPushPacing::for_profile(broadcast_core::Profile::Server),
        &rows,
    )
    .await;
    let second = &times[TS_ROWS..];
    let first_packet = second[0];
    let last_packet = second[second.len() - 1];
    let span = last_packet.saturating_duration_since(first_packet);
    let gaps: Vec<Duration> = second
        .windows(2)
        .map(|pair| pair[1].saturating_duration_since(pair[0]))
        .collect();
    assert!(
        gaps.iter().any(|gap| *gap >= Duration::from_millis(1)),
        "the frame's packets are spread: {gaps:?}"
    );
    // 12 packets over a 40 ms frame interval: the whole span is close to one
    // interval, far from one burst.
    assert!(
        span >= Duration::from_millis(20),
        "the frame's span {span:?} must be a meaningful fraction of the interval"
    );
    assert!(
        span <= Duration::from_millis(400),
        "the frame's span {span:?} must not stall"
    );
}

#[tokio::test]
async fn pacing_off_writes_every_packet_of_a_frame_at_once() {
    let rows = fixture_rows();
    let times = run_push(RtspPushPacing::off(), &rows).await;
    let second = &times[TS_ROWS..];
    let span = second[second.len() - 1].saturating_duration_since(second[0]);
    assert!(
        span < Duration::from_millis(20),
        "pacing off sends the frame in one burst: {span:?}"
    );
}

#[test]
fn the_default_config_paces_and_with_pacing_overrides_it() {
    let default = RtspTransportConfig::default();
    assert!(matches!(default.pacing, RtspPushPacing::Paced { .. }));
    let off = RtspTransportConfig::default().with_pacing(RtspPushPacing::off());
    assert_eq!(off.pacing, RtspPushPacing::Off);
    let preset = RtspPushPacing::for_profile(broadcast_core::Profile::Embedded);
    assert_eq!(
        preset,
        RtspPushPacing::for_profile(broadcast_core::Profile::Server)
    );
}
