//! Issue #5020: boundedness, one-PID PCR reading and the RECORD sender
//! report's place on the RTSP push wire.
//!
//! These drive the real `RtspTransport` to a loopback record peer with raw
//! TS payloads. They need no internals: only the transport's own API.

use std::time::Duration;

use broadcast_core::Parse as _;
use multimux::push::{PushTransport, RtspTransport, RtspTransportConfig};
use rtp_packet::RtpPacket;
use rtp_packet::rtcp::SenderReport;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

const GUARD: Duration = Duration::from_secs(20);
const TS_PACKET_SIZE: usize = 188;
const INTERLEAVED_HEADER_LEN: usize = 4;

struct Frame {
    channel: u8,
    payload: Vec<u8>,
}

async fn serve(mut sock: TcpStream, frames: mpsc::Sender<Frame>) {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 8192];
    loop {
        let n = match sock.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        loop {
            if buf.first() == Some(&b'$') {
                if buf.len() < INTERLEAVED_HEADER_LEN {
                    break;
                }
                let channel = buf[1];
                let len = usize::from(buf[2]) << 8 | usize::from(buf[3]);
                if buf.len() < INTERLEAVED_HEADER_LEN + len {
                    break;
                }
                let payload = buf[INTERLEAVED_HEADER_LEN..INTERLEAVED_HEADER_LEN + len].to_vec();
                buf.drain(..INTERLEAVED_HEADER_LEN + len);
                if frames.send(Frame { channel, payload }).await.is_err() {
                    return;
                }
                continue;
            }
            let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
                break;
            };
            let head = String::from_utf8_lossy(&buf[..end]).into_owned();
            let body_len = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            if buf.len() < end + 4 + body_len {
                break;
            }
            buf.drain(..end + 4 + body_len);
            let method = head.split_whitespace().next().unwrap_or("").to_string();
            let cseq = head
                .lines()
                .find_map(|l| l.strip_prefix("CSeq:").map(|v| v.trim().to_string()))
                .unwrap_or_else(|| "1".to_string());
            let extra = if method == "SETUP" {
                "Transport: RTP/AVP/TCP;unicast;interleaved=0-1;mode=record\r\nSession: 1\r\n"
            } else {
                "Session: 1\r\n"
            };
            let resp = format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{extra}\r\n");
            if sock.write_all(resp.as_bytes()).await.is_err() {
                return;
            }
        }
    }
}

async fn connect() -> (RtspTransport, mpsc::Receiver<Frame>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (tx, rx) = mpsc::channel(256);
    tokio::spawn(async move {
        let Ok((sock, _)) = listener.accept().await else {
            return;
        };
        serve(sock, tx).await;
    });
    let url = format!("rtsp://{addr}/live/key");
    let mut transport = tokio::time::timeout(
        GUARD,
        RtspTransport::connect(&url, &RtspTransportConfig::default()),
    )
    .await
    .expect("connect must not hang")
    .expect("connect");
    tokio::time::timeout(GUARD, transport.setup(&[]))
        .await
        .expect("setup must not hang")
        .expect("setup");
    (transport, rx)
}

fn avc_spec(track_id: broadcast_core::ids::TrackId) -> transmux::TrackSpec {
    transmux::TrackSpec::new(
        track_id,
        test_harness::values::timescale(90_000),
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

fn pcr_packet(pid: u16, pcr_27mhz: u64, discontinuity: bool) -> [u8; TS_PACKET_SIZE] {
    let mut pkt = [0xFFu8; TS_PACKET_SIZE];
    pkt[0] = 0x47;
    pkt[1] = 0x40 | u8::try_from(pid >> 8).unwrap_or(0);
    pkt[2] = u8::try_from(pid & 0xFF).unwrap_or(0);
    pkt[3] = 0x20;
    pkt[4] = 183;
    pkt[5] = if discontinuity { 0x90 } else { 0x10 };
    let pcr = mpeg_ts::ts::Pcr::from_27mhz(pcr_27mhz).expect("a valid PCR");
    pkt[6..12].copy_from_slice(&pcr.to_field_bytes());
    pkt
}

fn plain_packet(pid: u16) -> [u8; TS_PACKET_SIZE] {
    let mut pkt = [0xFFu8; TS_PACKET_SIZE];
    pkt[0] = 0x47;
    pkt[1] = u8::try_from(pid >> 8).unwrap_or(0);
    pkt[2] = u8::try_from(pid & 0xFF).unwrap_or(0);
    pkt[3] = 0x10;
    pkt
}

fn rtp_timestamps(frames: &[Frame]) -> Vec<u32> {
    frames
        .iter()
        .filter(|f| f.channel == 0)
        .map(|f| RtpPacket::parse(&f.payload).expect("RTP packet").timestamp)
        .collect()
}

/// The sender report owed at RECORD follows the first RTP packet and pairs
/// its NTP timestamp with that packet's RTP timestamp.
#[tokio::test]
async fn the_record_sender_report_follows_the_first_rtp_packet() {
    let (mut transport, mut frames) = connect().await;
    transport
        .media_muxer()
        .expect("a TS push carries its own mux")
        .set_tracks(&[avc_spec(broadcast_core::ids::TrackId::new(1))])
        .expect("announce tracks");
    let mut stream = Vec::new();
    stream.extend_from_slice(&pcr_packet(0x0100, 0, false));
    stream.extend_from_slice(&pcr_packet(0x0100, 3_600 * 300, false));
    for _ in 0..12 {
        stream.extend_from_slice(&plain_packet(0x0100));
    }
    transport.send(&stream).await.expect("send");
    transport.close();

    let mut got = Vec::new();
    while let Ok(Some(frame)) = tokio::time::timeout(GUARD, frames.recv()).await {
        got.push(frame);
        if got.len() >= 2 {
            break;
        }
    }
    assert!(got.len() >= 2, "want an RTP packet and a sender report");
    assert_eq!(
        got[0].channel, 0,
        "the first RTP packet precedes the report"
    );
    assert_eq!(got[1].channel, 1, "the RECORD sender report follows it");
    let first = RtpPacket::parse(&got[0].payload).expect("RTP packet");
    let report = SenderReport::parse(&got[1].payload).expect("sender report");
    assert_eq!(report.rtp_timestamp, first.timestamp);
    assert_eq!(report.packet_count, 1);
}

/// A PCR-less tail is stamped and sent at once: nothing waits for a future
/// PCR.
#[tokio::test]
async fn pcr_less_tail_packets_are_sent_without_waiting_for_another_pcr() {
    let (mut transport, mut frames) = connect().await;
    transport
        .media_muxer()
        .expect("a TS push carries its own mux")
        .set_tracks(&[avc_spec(broadcast_core::ids::TrackId::new(1))])
        .expect("announce tracks");
    let mut head = Vec::new();
    head.extend_from_slice(&pcr_packet(0x0100, 0, false));
    for _ in 0..20 {
        head.extend_from_slice(&plain_packet(0x0100));
    }
    transport.send(&head).await.expect("send head");
    // No close: rows of the PCR-less tail must already be on the wire.
    let mut received = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while received < 2 {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, frames.recv()).await {
            Ok(Some(frame)) if frame.channel == 0 => received += 1,
            Ok(Some(_)) => {}
            _ => break,
        }
    }
    assert!(
        received >= 2,
        "rows past the only PCR must be on the wire at once, not held (got {received})"
    );
    transport.close();
}

/// PCRs on another PID are ignored: only the programme's PCR PID is read.
#[tokio::test]
async fn pcr_on_another_pid_does_not_move_the_timestamps() {
    let (mut transport, mut frames) = connect().await;
    transport
        .media_muxer()
        .expect("a TS push carries its own mux")
        .set_tracks(&[avc_spec(broadcast_core::ids::TrackId::new(1))])
        .expect("announce tracks");
    const HOUR_10_90K: u64 = 10 * 3_600 * 90_000;
    let mut stream = Vec::new();
    stream.extend_from_slice(&pcr_packet(0x0100, 0, false));
    stream.extend_from_slice(&pcr_packet(0x0200, HOUR_10_90K * 300, false));
    for _ in 0..10 {
        stream.extend_from_slice(&plain_packet(0x0100));
    }
    stream.extend_from_slice(&pcr_packet(0x0100, 3_600 * 300, false));
    stream.extend_from_slice(&pcr_packet(0x0200, (HOUR_10_90K + 3_600) * 300, false));
    for _ in 0..30 {
        stream.extend_from_slice(&plain_packet(0x0100));
    }
    transport.send(&stream).await.expect("send");
    transport.close();

    let mut got = Vec::new();
    while let Ok(Some(frame)) = tokio::time::timeout(GUARD, frames.recv()).await {
        got.push(frame);
    }
    let stamps = rtp_timestamps(&got);
    assert!(stamps.len() >= 4, "want several rows");
    let first = stamps[0];
    let span = u64::from(stamps.last().expect("last").wrapping_sub(first));
    assert!(
        span < 90_000,
        "PCRs of the other programme (10 h base) must not move the timestamps: span {span} ticks"
    );
}
