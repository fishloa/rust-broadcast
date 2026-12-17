//! Issue #5018: paced TS push over UDP and RTP.
//!
//! A committed real capture (`fixtures/ts/h264-aac.ts`) is muxed through the
//! push transports' own TS muxer and pushed one muxed payload at a time to
//! loopback receivers:
//!
//! - `udp://`: raw TS, whole TS packets per datagram; the datagrams
//!   reassemble byte-identical and in order to the muxer's own output;
//! - `rtp://`: RFC 2250 §2 RTP, payload type 33, gapless sequence numbers;
//! - both are paced by `buffering_runtime::pacer::PcrPacer`: under paused
//!   tokio time the release instants of the datagrams follow the PCR elapsed
//!   time, and the RTSP push spreads its output over the PCR span instead of
//!   one burst.

use std::time::Duration;

use broadcast_core::Parse as _;
use media_plane::{NegotiationOutcome, PushEgress};
use mpeg_ts::pcr::PcrTimeline;
use mpeg_ts::ts::TS_PACKET_SIZE;
use multimux::push::{
    PushTransport, PushTransportEgress, RtspTransport, UdpTransport, UdpTransportConfig,
};
use rtp_packet::RtpPacket;
use rtp_packet::payload::mp2t::PAYLOAD_TYPE;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use transmux::TsMuxStage;
use transmux::mux_stage::MuxOutput;

/// Bound on a loopback push.
const GUARD: Duration = Duration::from_secs(20);

/// One datagram received on loopback, with its arrival instant.
type Datagram = (Vec<u8>, tokio::time::Instant);

/// A loopback UDP receiver collecting every datagram and its arrival instant.
async fn receiver(
    port: u16,
    carriage: Carriage,
) -> (std::net::SocketAddr, mpsc::Receiver<Datagram>) {
    let socket = UdpSocket::bind(("127.0.0.1", port))
        .await
        .expect("bind receiver");
    let addr = socket.local_addr().expect("local addr");
    let (tx, rx) = mpsc::channel(4096);
    tokio::spawn(async move {
        let mut buf = vec![0u8; 65_536];
        loop {
            match socket.recv_from(&mut buf).await {
                Ok((n, _)) => {
                    let datagram = buf[..n].to_vec();
                    if carriage == Carriage::Rtp
                        && !RtpPacket::parse(&datagram)
                            .is_ok_and(|p| p.payload_type == PAYLOAD_TYPE)
                    {
                        // A stray datagram from another test's socket on a
                        // reused port is ignored, as a receiver would.
                        continue;
                    }
                    if tx
                        .send((datagram, tokio::time::Instant::now()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                Err(_) => return,
            }
        }
    });
    (addr, rx)
}

/// The datagram framing a receiver expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Carriage {
    RawTs,
    Rtp,
}

/// The push transport's own TS mux output for `fixtures/ts/h264-aac.ts`: one
/// payload per chunk the muxer emits.
fn muxed_fixture() -> (Vec<transmux::ir::TrackSpec>, Vec<bytes::Bytes>) {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let media = test_harness::collect::media_from_ts(&ts).expect("demux h264-aac.ts");
    let specs: Vec<transmux::ir::TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let mut stage = TsMuxStage::new(
        Some(transmux::DEFAULT_PSI_INTERVAL),
        64 << 20,
        Duration::from_secs(10),
    );
    let out =
        test_harness::collect::drive(&mut stage, &media, broadcast_core::stage::Instant::ZERO)
            .expect("mux fixture");
    let mut chunks = Vec::new();
    for item in out {
        if let MuxOutput::Bytes(bytes) = item {
            chunks.push(bytes);
        }
    }
    (specs, chunks)
}

/// Negotiate, set up, then push every muxed chunk through a connected
/// transport, as `drive_push` does one message at a time through the egress.
async fn push_all<T: PushTransport>(
    mut egress: PushTransportEgress<T>,
    specs: &[transmux::ir::TrackSpec],
    chunks: &[bytes::Bytes],
) {
    assert!(matches!(
        egress.negotiate(specs),
        NegotiationOutcome::Accepted(_)
    ));
    let selected = egress.selected_tracks().to_vec();
    egress
        .transport_mut()
        .setup(&selected)
        .await
        .expect("setup");
    for chunk in chunks {
        egress
            .transport_mut()
            .write_message(chunk)
            .await
            .expect("write chunk");
    }
    egress.transport_mut().close();
}

/// Drain everything a receiver collected until it has `expected` bytes, or
/// the guard expires.
async fn collect_n(rx: &mut mpsc::Receiver<Datagram>, expected: usize) -> Vec<Datagram> {
    let mut out = Vec::new();
    let mut bytes = 0usize;
    let deadline = tokio::time::Instant::now() + GUARD;
    while bytes < expected {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let Ok(Some((datagram, at))) = tokio::time::timeout(remaining, rx.recv()).await else {
            break;
        };
        bytes += datagram.len();
        out.push((datagram, at));
    }
    out
}

/// Drain until the receiver has been quiet for `IDLE` (paused time).
async fn collect_until_idle(rx: &mut mpsc::Receiver<Datagram>) -> Vec<Datagram> {
    const IDLE: Duration = Duration::from_millis(50);
    let mut out = Vec::new();
    while let Ok(Some(item)) = tokio::time::timeout(IDLE, rx.recv()).await {
        out.push(item);
    }
    out
}

#[tokio::test(start_paused = true)]
async fn udp_push_reassembles_the_muxed_fixture_byte_identical_in_order() {
    let (specs, chunks) = muxed_fixture();
    let muxed: Vec<u8> = chunks.iter().flat_map(|c| c.iter().copied()).collect();
    let port = test_fixtures::process::free_udp_port();
    let (addr, mut rx) = receiver(port, Carriage::RawTs).await;
    let url = format!("udp://{addr}");
    let transport = UdpTransport::connect(&url, &UdpTransportConfig::default())
        .await
        .expect("connect udp");
    let egress = PushTransportEgress::new(transport);
    tokio::select! {
        () = push_all(egress, &specs, &chunks) => {}
        () = tokio::time::sleep(GUARD) => panic!("the udp push must finish inside the guard"),
    }
    let datagrams = collect_n(&mut rx, muxed.len()).await;
    let mut reassembled = Vec::new();
    for (index, (datagram, _)) in datagrams.iter().enumerate() {
        assert_eq!(
            datagram.len() % TS_PACKET_SIZE,
            0,
            "every udp datagram is whole TS packets"
        );
        if index == 0 {
            assert_eq!(
                datagram.len(),
                7 * TS_PACKET_SIZE,
                "the default datagram carries 7 TS packets"
            );
        }
        reassembled.extend_from_slice(datagram);
    }
    assert_eq!(reassembled, muxed, "byte-identical TS, in order");

    // Release instants follow the PCR elapsed time: the last datagram leaves
    // at least one PCR-span later than the first, and the spread of the
    // datagram arrival instants matches the PCR span within a factor of 2.
    let span = pcr_span(&reassembled);
    let first = datagrams.first().expect("datagrams").1;
    let last = datagrams.last().expect("datagrams").1;
    let spread = last.saturating_duration_since(first);
    assert!(span > Duration::ZERO, "the fixture carries a PCR span");
    assert!(
        spread >= span / 2,
        "datagrams must spread over the PCR span ({spread:?} vs PCR span {span:?})"
    );
}

#[tokio::test(start_paused = true)]
async fn rtp_push_is_gapless_payload_type_33_and_paced_by_pcr() {
    let (specs, chunks) = muxed_fixture();
    let muxed: Vec<u8> = chunks.iter().flat_map(|c| c.iter().copied()).collect();
    let port = test_fixtures::process::free_udp_port();
    let (addr, mut rx) = receiver(port, Carriage::Rtp).await;
    let url = format!("rtp://{addr}");
    let transport = UdpTransport::connect(&url, &UdpTransportConfig::default())
        .await
        .expect("connect rtp");
    let egress = PushTransportEgress::new(transport);
    tokio::select! {
        () = push_all(egress, &specs, &chunks) => {}
        () = tokio::time::sleep(GUARD) => panic!("the rtp push must finish inside the guard"),
    }
    let datagrams = collect_until_idle(&mut rx).await;
    let mut reassembled = Vec::new();
    let mut expected_seq: Option<u16> = None;
    let mut arrivals = Vec::new();
    for (datagram, at) in &datagrams {
        let packet = RtpPacket::parse(datagram).expect("RTP packet");
        assert_eq!(packet.payload_type, PAYLOAD_TYPE, "payload type 33");
        let seq = packet.sequence_number.get();
        if let Some(prev) = expected_seq {
            assert_eq!(seq, prev.wrapping_add(1), "gapless sequence numbers");
        }
        expected_seq = Some(seq);
        reassembled.extend_from_slice(packet.payload);
        arrivals.push(*at);
    }
    assert!(
        reassembled == muxed,
        "byte-identical TS, in order (first difference at {:?})",
        reassembled.iter().zip(&muxed).position(|(a, b)| a != b)
    );

    let span = pcr_span(&reassembled);
    let spread = arrivals
        .last()
        .zip(arrivals.first())
        .map_or(Duration::ZERO, |(last, first)| {
            last.saturating_duration_since(*first)
        });
    assert!(
        spread >= span / 2,
        "RTP datagrams must spread over the PCR span ({spread:?} vs PCR span {span:?})"
    );
}

/// The PCR span of a TS stream: the last PCR minus the first, on the 27 MHz
/// clock.
fn pcr_span(ts: &[u8]) -> Duration {
    let pid = ts
        .chunks_exact(TS_PACKET_SIZE)
        .find_map(|p| {
            let parsed = mpeg_ts::TsPacket::parse(p).ok()?;
            let af = parsed.adaptation_field()?.ok()?;
            af.pcr.map(|_| parsed.header.pid)
        })
        .expect("a PCR in the fixture");
    let mut timeline = PcrTimeline::new(pid, Duration::from_millis(100));
    timeline.push(ts, |_| {});
    let first = timeline.first_time().expect("first PCR");
    let last = timeline
        .time_at(timeline.ingested())
        .expect("last PCR time");
    let ticks = u64::try_from(last - first).unwrap_or(0);
    Duration::from_nanos(ticks * 1_000_000_000 / 27_000_000)
}

/// The RTSP push is now paced too: its interleaved RTP rows leave spread
/// over the PCR span, not in one burst. A scripted record peer timestamps
/// every interleaved frame it reads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rtsp_push_output_is_spread_over_the_pcr_span() {
    use multimux::push::RtspTransportConfig;
    use std::time::Duration;

    let (specs, chunks) = muxed_fixture();
    let muxed: Vec<u8> = chunks.iter().flat_map(|c| c.iter().copied()).collect();
    let span = pcr_span(&muxed);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let (frame_tx, mut frame_rx) = mpsc::channel::<(tokio::time::Instant, usize)>(4096);
    tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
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
                    let len = usize::from(buf[2]) << 8 | usize::from(buf[3]);
                    if buf.len() < 4 + len {
                        break;
                    }
                    let channel = buf[1];
                    buf.drain(..4 + len);
                    if channel == 0
                        && frame_tx
                            .send((tokio::time::Instant::now(), len))
                            .await
                            .is_err()
                    {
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
                        let (n, v) = l.split_once(':')?;
                        n.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                if buf.len() < end + 4 + body_len {
                    break;
                }
                buf.drain(..end + 4 + body_len);
                let cseq = head
                    .lines()
                    .find_map(|l| l.strip_prefix("CSeq:").map(|v| v.trim().to_string()))
                    .unwrap_or_else(|| "1".to_string());
                let extra = if head.starts_with("SETUP") {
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
    });
    let url = format!("rtsp://{addr}/live/key");
    let transport = tokio::time::timeout(
        GUARD,
        RtspTransport::connect(&url, &RtspTransportConfig::default()),
    )
    .await
    .expect("connect")
    .expect("connect");
    let egress = PushTransportEgress::new(transport);
    tokio::select! {
        () = push_all(egress, &specs, &chunks) => {}
        () = tokio::time::sleep(GUARD) => panic!("the rtsp push must finish inside the guard"),
    }
    let mut first = None;
    let mut last = None;
    let mut frames = 0usize;
    while let Ok(Some((at, _len))) =
        tokio::time::timeout(Duration::from_millis(200), frame_rx.recv()).await
    {
        first.get_or_insert(at);
        last = Some(at);
        frames += 1;
    }
    assert!(frames > 1, "frames were written");
    let spread = last
        .zip(first)
        .map_or(Duration::ZERO, |(l, f)| l.saturating_duration_since(f));
    assert!(
        spread >= span / 2,
        "RTSP push frames must spread over the PCR span ({spread:?} vs PCR span {span:?} over {frames} frames)"
    );
}

/// ffprobe reads the pushed stream back from a loopback `udp://` and `rtp://`
/// receiver. Skips loudly without ffprobe (hard failure under
/// `REQUIRE_EXTERNAL_TOOLS`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ffprobe_reads_the_pushed_udp_and_rtp_streams() {
    use test_fixtures::process::{REQUIRE_EXTERNAL_TOOLS, output_bounded, require_tool};
    if !require_tool("ffprobe", "-version", REQUIRE_EXTERNAL_TOOLS) {
        return;
    }
    for (scheme, input_args) in [
        (
            "udp",
            vec!["-f", "mpegts"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>(),
        ),
        (
            "rtp",
            vec!["-f", "rtp"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>(),
        ),
    ] {
        let (specs, chunks) = muxed_fixture();
        let port = test_fixtures::process::free_udp_port();
        let url = format!("{scheme}://127.0.0.1:{port}");
        let probe_for_url = url.clone();
        let probe = tokio::spawn(async move {
            let probe_url = format!("{probe_for_url}?timeout=5000000");
            let mut cmd = std::process::Command::new(test_fixtures::process::tool("ffprobe"));
            cmd.args([
                "-v",
                "error",
                "-of",
                "csv=p=0",
                "-show_entries",
                "stream=codec_name",
            ])
            .args(&input_args)
            .arg(probe_url);
            output_bounded(&mut cmd, Duration::from_secs(15))
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        let transport = UdpTransport::connect(&url, &UdpTransportConfig::default())
            .await
            .expect("connect");
        let mut egress = PushTransportEgress::new(transport);
        assert!(matches!(
            egress.negotiate(&specs),
            NegotiationOutcome::Accepted(_)
        ));
        let selected = egress.selected_tracks().to_vec();
        egress
            .transport_mut()
            .setup(&selected)
            .await
            .expect("setup");
        for (i, chunk) in chunks.iter().enumerate() {
            egress
                .transport_mut()
                .write_message(chunk)
                .await
                .expect("write chunk");
            if i % 20 == 0 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        egress.transport_mut().close();
        let out = probe.await.expect("join").expect("ffprobe runs");
        assert!(
            out.status.success(),
            "ffprobe {url}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let codecs = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(
            codecs.contains("h264") && codecs.contains("aac"),
            "ffprobe {url} saw {codecs:?}"
        );
    }
}
