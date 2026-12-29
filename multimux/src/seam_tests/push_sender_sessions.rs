//! Recorded behaviour of the two push senders (RTP over UDP and the RTSP
//! interleaved push): for whole sessions of chosen TS payloads, every RTP
//! datagram and every RTCP sender report they put on the wire and when, as the
//! code is today. Times are simulated-clock microseconds since the session
//! started (`@<us>`); sequence numbers and RTP timestamps are relative to the
//! first RTP packet; payloads are FNV-1a digests. The SSRC and the NTP field of
//! a report are drawn afresh per connection and are not recorded.
//! `golden/rtp/push-sender-sessions.txt`; `REGENERATE_PUSH_SENDER_SESSIONS=1`
//! rewrites it.
//!
//! Scenarios: PCR jumps (a flagged discontinuity and an unflagged step past the
//! pacer limit), no PCR (no track announced), a slow receiver (a datagram send
//! cut off at the per-write limit and the retry), and the sender reports (the
//! first after the first packet, then the periodic one).

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::Parse as _;
use rtp_packet::RtpPacket;
use rtp_packet::rtcp::SenderReport;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, mpsc};

use crate::push::rtsp::RtpWireState;
use crate::push::udp::{TestSend, UdpTransport, UdpTransportConfig};
use crate::push::{PushTransport, RtspTransport, RtspTransportConfig, WriteOutcome};

const GOLDEN: &str = "golden/rtp/push-sender-sessions.txt";
const REGENERATE_ENV: &str = "REGENERATE_PUSH_SENDER_SESSIONS";
const GUARD: Duration = Duration::from_secs(30);
const SEND_LIMIT: Duration = Duration::from_millis(50);
const SSRC: u32 = 0x5EED_0D07;
const TS: usize = mpeg_ts::ts::TS_PACKET_SIZE;
const TICKS_PER_MS: u64 = 27_000;
const FIRST_PCR_MS: u64 = 1_000;

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn pcr_packet(pid: u16, pcr_ms: u64, discontinuity: bool) -> Vec<u8> {
    let mut pkt = vec![0xFFu8; TS];
    pkt[0] = 0x47;
    pkt[1] = 0x40 | u8::try_from(pid >> 8).unwrap_or(0);
    pkt[2] = u8::try_from(pid & 0xFF).unwrap_or(0);
    pkt[3] = 0x20;
    pkt[4] = 183;
    pkt[5] = if discontinuity { 0x90 } else { 0x10 };
    let pcr = mpeg_ts::ts::Pcr::from_27mhz(pcr_ms * TICKS_PER_MS).expect("a valid PCR");
    pkt[6..12].copy_from_slice(&pcr.to_field_bytes());
    pkt
}

fn plain_packet(pid: u16) -> Vec<u8> {
    let mut pkt = vec![0xFFu8; TS];
    pkt[0] = 0x47;
    pkt[1] = u8::try_from(pid >> 8).unwrap_or(0);
    pkt[2] = u8::try_from(pid & 0xFF).unwrap_or(0);
    pkt[3] = 0x10;
    pkt
}

fn avc_spec() -> transmux::TrackSpec {
    transmux::TrackSpec::new(
        broadcast_core::ids::TrackId::new(1),
        broadcast_core::timescale::Timescale::new(90_000).expect("timescale"),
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

/// One observed send: when (µs since the session started), where, and what.
struct Seen {
    at: u64,
    bytes: Vec<u8>,
}

impl Seen {
    /// The recording's line for an RTP datagram or a sender report.
    fn line(&self, first: &mut Option<(u16, u32)>) -> String {
        if self.bytes.get(1) == Some(&200) {
            let report = SenderReport::parse(&self.bytes).expect("a sender report");
            let base = first.map_or(report.rtp_timestamp, |(_, ts)| ts);
            return format!(
                "@{} sr ts+{} packets={} octets={} blocks={}",
                self.at,
                report.rtp_timestamp.wrapping_sub(base),
                report.packet_count,
                report.octet_count,
                report.report_blocks.len()
            );
        }
        let packet = RtpPacket::parse(&self.bytes).expect("an RTP packet");
        let (seq, ts) = *first.get_or_insert((packet.sequence_number.get(), packet.timestamp));
        format!(
            "@{} rtp seq+{} ts+{} m={} pt={} octets={} fnv={:016x}",
            self.at,
            packet.sequence_number.get().wrapping_sub(seq),
            packet.timestamp.wrapping_sub(ts),
            u8::from(packet.marker),
            packet.payload_type,
            packet.payload.len(),
            fnv(packet.payload)
        )
    }
}

fn render(name: &str, _start: tokio::time::Instant, seen: &[Seen]) -> String {
    let mut out = format!("== {name} ==\n");
    let mut first = None;
    for item in seen {
        let _ = writeln!(out, "{}", item.line(&mut first));
    }
    out
}

/// A scripted datagram sink for the UDP transport's seam: records every send
/// with its simulated time, and blocks the calls `block` names.
struct Sink {
    start: tokio::time::Instant,
    sent: Arc<Mutex<Vec<Seen>>>,
    /// Indices of send calls (0-based) that never complete.
    blocked: Vec<usize>,
    calls: usize,
}

#[async_trait::async_trait]
impl TestSend for Sink {
    async fn send_to(&mut self, datagram: &[u8], _dst: SocketAddr) -> std::io::Result<usize> {
        let call = self.calls;
        self.calls += 1;
        if self.blocked.contains(&call) {
            std::future::pending::<()>().await;
        }
        self.sent.lock().await.push(Seen {
            at: u64::try_from(self.start.elapsed().as_micros()).unwrap_or(u64::MAX),
            bytes: datagram.to_vec(),
        });
        Ok(datagram.len())
    }
}

/// Open an `rtp://127.0.0.1:<port>` transport with the SSRC and clock origin
/// pinned, one announced track (unless `announce` is false) and the sink.
async fn udp_session(
    port: u16,
    announce: bool,
    blocked: Vec<usize>,
) -> (UdpTransport, Arc<Mutex<Vec<Seen>>>, Option<u16>) {
    let start = tokio::time::Instant::now();
    let mut config = UdpTransportConfig::default().with_datagram_packets(1);
    config.test_wire = Some(RtpWireState::new(SSRC, std::time::Instant::now()));
    let mut transport = UdpTransport::connect(&format!("rtp://127.0.0.1:{port}"), &config)
        .await
        .expect("connect the rtp transport");
    let pid = if announce {
        transport
            .media_muxer()
            .expect("the TS push carries a muxer")
            .set_tracks(&[avc_spec()])
            .expect("announce a track");
        transport.pcr_pid_for_test()
    } else {
        None
    };
    let sent = Arc::new(Mutex::new(Vec::new()));
    transport.set_test_sender(Box::new(Sink {
        start,
        sent: Arc::clone(&sent),
        blocked,
        calls: 0,
    }));
    (transport, sent, pid)
}

/// A message of `count` whole TS packets: a PCR packet on `pid` at `pcr_ms`
/// (flagged a discontinuity when `jump`), then plain packets.
fn message(pid: u16, pcr_ms: u64, jump: bool, count: usize) -> Vec<u8> {
    let mut msg = Vec::new();
    if pcr_ms > 0 {
        msg.extend(pcr_packet(pid, pcr_ms, jump));
    }
    while msg.len() < count * TS {
        msg.extend(plain_packet(pid));
    }
    msg[..count * TS].to_vec()
}

async fn take(sent: &Arc<Mutex<Vec<Seen>>>) -> Vec<Seen> {
    std::mem::take(&mut *sent.lock().await)
}

/// RTP over UDP: a PCR every 40 ms, then a flagged discontinuity that jumps
/// the clock on, then an unflagged step past the pacer's limit (re-anchor).
#[tokio::test(start_paused = true)]
async fn udp_rtp_pcr_jumps_are_recorded() {
    let (mut transport, sent, pid) = udp_session(9610, true, Vec::new()).await;
    let pid = pid.expect("a PCR PID");
    let start = tokio::time::Instant::now();
    for (pcr_ms, jump, count) in [
        (FIRST_PCR_MS, false, 4),
        (FIRST_PCR_MS + 40, false, 4),
        (FIRST_PCR_MS + 5_040, true, 4),
        (FIRST_PCR_MS + 9_040, false, 4),
    ] {
        let msg = message(pid, pcr_ms, jump, count);
        tokio::time::timeout(GUARD, transport.send(&msg))
            .await
            .expect("send")
            .expect("send");
    }
    let seen = take(&sent).await;
    check("udp-rtp pcr-jumps", &seen, start);
}

/// RTP over UDP before any track is announced: no PCR PID, so every row
/// takes the connection's initial timestamp.
#[tokio::test(start_paused = true)]
async fn udp_rtp_a_message_with_no_pcr_is_recorded() {
    let (mut transport, sent, _pid) = udp_session(9611, false, Vec::new()).await;
    let start = tokio::time::Instant::now();
    let msg: Vec<u8> = [0u16, 1, 2].into_iter().flat_map(plain_packet).collect();
    tokio::time::timeout(GUARD, transport.send(&msg))
        .await
        .expect("send")
        .expect("send");
    let seen = take(&sent).await;
    check("udp-rtp no-pcr", &seen, start);
}

/// RTP over UDP against a slow receiver: the datagram send is cut off at the
/// per-write limit; the next write resumes at the first unsent datagram with
/// the same sequence number (gapless).
#[tokio::test(start_paused = true)]
async fn udp_rtp_a_failed_send_and_its_retry_are_recorded() {
    // send call 2 (the third datagram) blocks.
    let (mut transport, sent, pid) = udp_session(9612, true, vec![2]).await;
    let pid = pid.expect("a PCR PID");
    let start = tokio::time::Instant::now();
    let msg = message(pid, FIRST_PCR_MS, false, 5);
    let outcome = tokio::time::timeout(GUARD, transport.write_message_within(&msg, SEND_LIMIT))
        .await
        .expect("the send is bounded");
    assert!(matches!(outcome, WriteOutcome::TimedOut), "{outcome:?}");
    let outcome = tokio::time::timeout(GUARD, transport.write_message_within(&msg, SEND_LIMIT))
        .await
        .expect("the retry is bounded");
    assert!(matches!(outcome, WriteOutcome::Written), "{outcome:?}");
    let seen = take(&sent).await;
    check("udp-rtp failed-send-retry", &seen, start);
}

/// RTP over UDP sender report: the first follows the first datagram.
#[tokio::test(start_paused = true)]
async fn udp_rtp_the_first_sender_report_is_recorded() {
    let (mut transport, sent, pid) = udp_session(9613, true, Vec::new()).await;
    let pid = pid.expect("a PCR PID");
    let start = tokio::time::Instant::now();
    let msg = message(pid, FIRST_PCR_MS, false, 2);
    tokio::time::timeout(GUARD, transport.send(&msg))
        .await
        .expect("send")
        .expect("send");
    let seen = take(&sent).await;
    check("udp-rtp first-sender-report", &seen, start);
}

/// The golden text of every scenario: the block for `name` is replaced in
/// place (or appended) under one lock, so tests can run in any order.
static GOLDEN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn check(name: &str, seen: &[Seen], start: tokio::time::Instant) {
    let text = render(name, start, seen);
    let guard = GOLDEN_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if std::env::var(REGENERATE_ENV).is_ok() {
        let dir = std::env::var("GOLDEN_BLESS").expect("set GOLDEN_BLESS to the golden dir");
        let path = std::path::Path::new(&dir).join(GOLDEN);
        std::fs::create_dir_all(path.parent().expect("golden dir")).expect("create golden dir");
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        std::fs::write(&path, replace_section(&old, name, &text)).expect("write golden");
        return;
    }
    let expected = std::fs::read_to_string(test_fixtures::path(GOLDEN)).expect("read golden");
    assert!(
        expected.contains(&text),
        "{name}: recording differs from the golden:\n{text}"
    );
    drop(guard);
}

/// `doc` with the block of scenario `name` replaced by `block` (or appended).
fn replace_section(doc: &str, name: &str, block: &str) -> String {
    let header = format!("== {name} ==");
    let mut blocks: Vec<String> = Vec::new();
    let mut current = String::new();
    for line in doc.lines() {
        if line.starts_with("== ") && !current.is_empty() {
            blocks.push(std::mem::take(&mut current));
        }
        current.push_str(line);
        current.push('\n');
    }
    if !current.is_empty() {
        blocks.push(current);
    }
    blocks.retain(|b| !b.starts_with(&format!("{header}\n")));
    blocks.push(block.to_string());
    blocks.sort();
    let joined: Vec<&str> = blocks.iter().map(|b| b.trim_end()).collect();
    format!("{}\n", joined.join("\n\n"))
}

// ---------------------------------------------------------------------------
// RTSP: the interleaved push to a loopback record peer.
// ---------------------------------------------------------------------------

/// One interleaved RTSP frame, with its arrival time (µs since the session
/// started).
struct Frame {
    channel: u8,
    payload: Vec<u8>,
}

async fn serve_rtsp(mut sock: TcpStream, tx: mpsc::Sender<Frame>) {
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
                if buf.len() < 4 {
                    break;
                }
                let channel = buf[1];
                let len = usize::from(buf[2]) << 8 | usize::from(buf[3]);
                if buf.len() < 4 + len {
                    break;
                }
                let payload = buf[4..4 + len].to_vec();
                buf.drain(..4 + len);
                if tx.send(Frame { channel, payload }).await.is_err() {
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

/// A connected and recording RTSP push to a loopback record peer, with the
/// SSRC pinned, and the frames the peer received.
async fn rtsp_session() -> (RtspTransport, mpsc::Receiver<Frame>, tokio::time::Instant) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (tx, rx) = mpsc::channel(4096);
    tokio::spawn(async move {
        let Ok((sock, _)) = listener.accept().await else {
            return;
        };
        serve_rtsp(sock, tx).await;
    });
    let url = format!("rtsp://{addr}/live/key");
    let config = RtspTransportConfig::default()
        .with_test_wire(RtpWireState::new(SSRC, std::time::Instant::now()));
    let mut transport = tokio::time::timeout(GUARD, RtspTransport::connect(&url, &config))
        .await
        .expect("connect")
        .expect("connect");
    tokio::time::timeout(GUARD, transport.setup(&[]))
        .await
        .expect("setup")
        .expect("setup");
    // The pacing clock starts frozen now, at the first media message.
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    (transport, rx, start)
}

/// Collects the frames the peer received until the socket stays quiet for a
/// moment. The RTSP push's wall-clock instants are not part of the recording:
/// the connection's peer is real IO the simulated clock cannot freeze, so its
/// ordering and the RTP timestamps (the PCR transmission times) are recorded.
async fn rtsp_frames(rx: &mut mpsc::Receiver<Frame>, _start: tokio::time::Instant) -> Vec<Seen> {
    let mut out = Vec::new();
    while let Ok(Some(frame)) = tokio::time::timeout(Duration::from_millis(20), rx.recv()).await {
        let _ = frame.channel;
        out.push(Seen {
            at: 0,
            bytes: frame.payload,
        });
    }
    out
}

/// The elementary PID the TS muxer gives the first announced track
/// (ISO/IEC 13818-1 §2.4.4.9: starts at `0x0100`), which is the PCR PID for
/// one AVC track.
const FIRST_ES_PID: u16 = 0x0100;

/// The interleaved push: a PCR every 40 ms, a flagged discontinuity that
/// jumps the clock on, then an unflagged step past the pacer's limit.
#[tokio::test]
async fn rtsp_pcr_jumps_are_recorded() {
    let (mut transport, mut rx, start) = rtsp_session().await;
    transport
        .media_muxer()
        .expect("a TS push carries a muxer")
        .set_tracks(&[avc_spec()])
        .expect("announce a track");
    for (pcr_ms, jump, count) in [
        (FIRST_PCR_MS, false, 4),
        (FIRST_PCR_MS + 40, false, 4),
        (FIRST_PCR_MS + 5_040, true, 4),
        (FIRST_PCR_MS + 9_040, false, 4),
    ] {
        let msg = message(FIRST_ES_PID, pcr_ms, jump, count);
        tokio::time::timeout(GUARD, transport.send(&msg))
            .await
            .expect("send")
            .expect("send");
    }
    tokio::time::sleep(Duration::from_millis(10)).await;
    let seen = rtsp_frames(&mut rx, start).await;
    check("rtsp pcr-jumps", &seen, start);
}

/// The interleaved push before any track is announced: no PCR PID, so every
/// row takes the connection's initial timestamp.
#[tokio::test]
async fn rtsp_a_message_with_no_pcr_is_recorded() {
    let (mut transport, mut rx, start) = rtsp_session().await;
    let msg: Vec<u8> = [0u16, 1, 2].into_iter().flat_map(plain_packet).collect();
    tokio::time::timeout(GUARD, transport.send(&msg))
        .await
        .expect("send")
        .expect("send");
    tokio::time::sleep(Duration::from_millis(10)).await;
    let seen = rtsp_frames(&mut rx, start).await;
    check("rtsp no-pcr", &seen, start);
}

/// The interleaved push sender report: the first follows the first RTP
/// packet.
#[tokio::test]
async fn rtsp_the_first_sender_report_is_recorded() {
    let (mut transport, mut rx, start) = rtsp_session().await;
    transport
        .media_muxer()
        .expect("a TS push carries a muxer")
        .set_tracks(&[avc_spec()])
        .expect("announce a track");
    let msg = message(FIRST_ES_PID, FIRST_PCR_MS, false, 2);
    tokio::time::timeout(GUARD, transport.send(&msg))
        .await
        .expect("send")
        .expect("send");
    tokio::time::sleep(Duration::from_millis(10)).await;
    let seen = rtsp_frames(&mut rx, start).await;
    check("rtsp first-sender-report", &seen, start);
}
