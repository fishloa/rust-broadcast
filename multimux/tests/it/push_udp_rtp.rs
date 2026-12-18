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

use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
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

/// The source address a receiver expects datagrams from: the sender's local
/// address, set once that is known; a datagram from any other source is
/// dropped.
type ExpectedSource = Arc<OnceLock<SocketAddr>>;

/// Spawn a loopback UDP receiver on `socket`, collecting every datagram it
/// accepts with its arrival instant. `reserved` (the RTCP socket of an
/// `rtp://` port pair) is held for the task's life so its port stays bound.
/// A datagram is accepted only from `expected_source` (when set), and an
/// `rtp://` receiver accepts payload type 33 only.
fn spawn_receiver(
    socket: UdpSocket,
    reserved: Option<std::net::UdpSocket>,
    carriage: Carriage,
    expected_source: ExpectedSource,
) -> mpsc::Receiver<Datagram> {
    let (tx, rx) = mpsc::channel(4096);
    tokio::spawn(async move {
        let _reserved = reserved;
        let mut buf = vec![0u8; 65_536];
        loop {
            match socket.recv_from(&mut buf).await {
                Ok((n, src)) => {
                    if let Some(expected) = expected_source.get()
                        && src != *expected
                    {
                        continue;
                    }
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
    rx
}

/// A raw-TS loopback receiver: binds a free loopback port and returns its
/// address, the collected datagrams, and the expected-source cell to fill in
/// with the sender's local address before the push starts.
async fn raw_ts_receiver() -> (SocketAddr, mpsc::Receiver<Datagram>, ExpectedSource) {
    let socket = loop {
        let port = test_fixtures::process::free_udp_port();
        match UdpSocket::bind(("127.0.0.1", port)).await {
            Ok(socket) => break socket,
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(error) => panic!("bind receiver: {error}"),
        }
    };
    let addr = socket.local_addr().expect("local addr");
    let expected = ExpectedSource::default();
    let rx = spawn_receiver(socket, None, Carriage::RawTs, Arc::clone(&expected));
    (addr, rx, expected)
}

/// The source address of datagrams a loopback push transport sends to
/// `dest`: its local port on the destination's address.
fn sender_source(transport: &UdpTransport, dest: SocketAddr) -> SocketAddr {
    let local = transport.local_addr().expect("local addr");
    SocketAddr::new(dest.ip(), local.port())
}

/// An `rtp://` loopback receiver from a free port pair: the data socket on
/// the even port, the RTCP socket (`port + 1`) held bound for the task's
/// life so no other test can take it. Returns the data address, the collected
/// datagrams and the pair guard (the RTCP port stays reserved while it lives).
async fn rtp_receiver() -> (
    SocketAddr,
    mpsc::Receiver<Datagram>,
    test_fixtures::process::UdpPortPair,
) {
    let mut pair = test_fixtures::process::free_udp_port_pair();
    let data = pair.take_data().expect("the bound data socket");
    let rtcp = pair.take_rtcp().expect("the bound RTCP socket");
    let socket = UdpSocket::from_std(data).expect("tokio socket");
    let addr = socket.local_addr().expect("local addr");
    let rx = spawn_receiver(socket, Some(rtcp), Carriage::Rtp, ExpectedSource::default());
    (addr, rx, pair)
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

/// How many empty `try_recv` polls in a row mean "the receiver has nothing
/// more": the receiver task is offered the scheduler between polls, so this
/// waits without a timer (under a paused clock a timeout can fire before the
/// socket's readiness reaches the receiver task).
const IDLE_POLLS: usize = 2_000;

/// Drain what a receiver collected until it has `expected` bytes, or the
/// receiver stays empty for [`IDLE_POLLS`] polls.
async fn collect_n(rx: &mut mpsc::Receiver<Datagram>, expected: usize) -> Vec<Datagram> {
    let mut out = Vec::new();
    let mut bytes = 0usize;
    let mut idle = 0usize;
    while bytes < expected && idle < IDLE_POLLS {
        match rx.try_recv() {
            Ok((datagram, at)) => {
                bytes += datagram.len();
                out.push((datagram, at));
                idle = 0;
            }
            Err(mpsc::error::TryRecvError::Empty) => {
                idle += 1;
                tokio::task::yield_now().await;
            }
            Err(mpsc::error::TryRecvError::Disconnected) => break,
        }
    }
    out
}

/// Drain until the receiver has stayed empty for [`IDLE_POLLS`] polls.
async fn collect_until_idle(rx: &mut mpsc::Receiver<Datagram>) -> Vec<Datagram> {
    let mut out = Vec::new();
    let mut idle = 0usize;
    while idle < IDLE_POLLS {
        match rx.try_recv() {
            Ok(item) => {
                out.push(item);
                idle = 0;
            }
            Err(mpsc::error::TryRecvError::Empty) => {
                idle += 1;
                tokio::task::yield_now().await;
            }
            Err(mpsc::error::TryRecvError::Disconnected) => break,
        }
    }
    out
}

/// Drain every datagram a plain `mpsc::Receiver` holds, waiting with
/// [`IDLE_POLLS`] empty polls.
async fn drain_all<T>(rx: &mut mpsc::Receiver<T>) -> Vec<T> {
    let mut out = Vec::new();
    let mut idle = 0usize;
    while idle < IDLE_POLLS {
        match rx.try_recv() {
            Ok(item) => {
                out.push(item);
                idle = 0;
            }
            Err(mpsc::error::TryRecvError::Empty) => {
                idle += 1;
                tokio::task::yield_now().await;
            }
            Err(mpsc::error::TryRecvError::Disconnected) => break,
        }
    }
    out
}

#[tokio::test(start_paused = true)]
async fn udp_push_reassembles_the_muxed_fixture_byte_identical_in_order() {
    let (specs, chunks) = muxed_fixture();
    let muxed: Vec<u8> = chunks.iter().flat_map(|c| c.iter().copied()).collect();
    let (addr, mut rx, expected) = raw_ts_receiver().await;
    let url = format!("udp://{addr}");
    let transport = UdpTransport::connect(&url, &UdpTransportConfig::default())
        .await
        .expect("connect udp");
    expected
        .set(sender_source(&transport, addr))
        .expect("the expected source is set once");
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
    let (addr, mut rx, _reserved) = rtp_receiver().await;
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
    let mut packets = Vec::new();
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
        packets.push(packet);
    }
    assert!(
        reassembled == muxed,
        "byte-identical TS, in order (first difference at {:?})",
        reassembled.iter().zip(&muxed).position(|(a, b)| a != b)
    );
    // Each datagram's RTP timestamp is the PCR transmission time of its first
    // TS byte (RFC 2250 §2): recompute the clock over the muxed bytes from the
    // connection's first timestamp and compare every row.
    let pcr_pid = muxed
        .chunks_exact(TS_PACKET_SIZE)
        .find_map(|p| {
            let parsed = mpeg_ts::TsPacket::parse(p).ok()?;
            let af = parsed.adaptation_field()?.ok()?;
            af.pcr.map(|_| parsed.header.pid)
        })
        .expect("a PCR in the fixture");
    let initial = packets[0].timestamp;
    let mut clock =
        transmux::rtp::Mp2tTransmissionClock::new(initial, pcr_pid, Duration::from_millis(100));
    let mut rows = Vec::new();
    for chunk in &chunks {
        rows.extend(clock.push(chunk, |_| {}));
    }
    assert_eq!(
        rows.len(),
        packets.len(),
        "one transmission-time row per datagram"
    );
    for (index, (row, packet)) in rows.iter().zip(&packets).enumerate() {
        assert_eq!(
            bytes::Bytes::copy_from_slice(packet.payload),
            row.payload,
            "datagram {index} payload"
        );
        assert_eq!(
            packet.timestamp, row.timestamp,
            "datagram {index} RTP timestamp is the transmission time of its first TS byte"
        );
    }

    // Independently of `Mp2tTransmissionClock`, hand-compute the expected
    // transmission-time stamp of a few datagrams straight from the raw PCR
    // fields and the byte offsets (ISO/IEC 13818-1 §2.4.2.3; RFC 2250 §2:
    // `initial_offset + (T - T0) / 300`).
    let space = broadcast_common::modular::Modulus::new::<32>();
    let mut anchors: Vec<RawAnchor> = Vec::new();
    let mut first_time: Option<i128> = None;
    let mut last_time: Option<i128> = None;
    let mut offset = 0u64;
    let mut expected_stamps: Vec<u32> = Vec::new();
    // Walk the stream in the transport's own units (a chunk, then rows of at
    // most seven TS packets), ingesting each row's PCR anchors and reading the
    // transmission time of the row's first byte from the anchors known so far.
    for chunk in &chunks {
        for row in chunk.chunks(rtp_packet::payload::mp2t::MAX_PAYLOAD) {
            let start = offset;
            for (index, packet) in row.chunks_exact(TS_PACKET_SIZE).enumerate() {
                let Ok(parsed) = mpeg_ts::TsPacket::parse(packet) else {
                    continue;
                };
                if parsed.header.pid.value() != pcr_pid.value() {
                    continue;
                }
                let Some(Ok(field)) = parsed.adaptation_field() else {
                    continue;
                };
                let Some(pcr) = field.pcr.and_then(|p| p.to_clock27().ok()) else {
                    continue;
                };
                let pos = start
                    + (index as u64) * TS_PACKET_SIZE as u64
                    + mpeg_ts::pcr::PCR_BASE_LAST_BYTE;
                let time = match anchors.last() {
                    None => i128::from(pcr.ticks()),
                    Some(prev) => {
                        let delta =
                            broadcast_common::clock33::pcr_forward_distance(prev.raw, pcr.ticks());
                        prev.time + i128::from(delta)
                    }
                };
                anchors.push(RawAnchor {
                    pos,
                    time,
                    raw: pcr.ticks(),
                });
                first_time.get_or_insert(time);
            }
            offset += row.len() as u64;
            // Stamps never step back: a row that the last slope ran ahead of
            // (a sparse-PCR stretch) holds at the previous row's time until
            // the timeline catches up, as the PCR model requires.
            let time = match (hand_time_at(&anchors, start), last_time) {
                (Some(time), Some(last)) => Some(time.max(last)),
                (time, last) => time.or(last),
            };
            last_time = time;
            let stamp = match time.zip(first_time) {
                Some((time, first)) => {
                    let ticks = time - first;
                    let rtp = u64::try_from(ticks.div_euclid(300)).unwrap_or(0);
                    u32::try_from(space.add(u64::from(initial), rtp)).unwrap_or(initial)
                }
                None => initial,
            };

            expected_stamps.push(stamp);
        }
    }
    assert_eq!(expected_stamps.len(), packets.len(), "a datagram per row");
    assert!(anchors.len() > 2, "the stream carries several PCRs");
    for (index, expected) in expected_stamps.iter().enumerate() {
        assert_eq!(
            packets[index].timestamp, *expected,
            "datagram {index}: hand-computed transmission stamp (got {}, hand {expected})",
            packets[index].timestamp
        );
    }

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
    // Real time (not a paused test): the peer task is still reading frames
    // off the socket, so wait for them with a short quiet timeout.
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
        // An rtp:// probe sends its RTCP sender reports to port + 1: take a
        // port pair and keep the RTCP socket bound (ffprobe binds the data
        // port itself), so no other test's receiver can claim port + 1.
        let port = if scheme == "rtp" {
            // ffprobe's rtp demuxer binds both port and port + 1, so the
            // probe takes a port pair: both reserved sockets are closed right
            // here and ffprobe owns the pair while it listens (no other test
            // in this process can be handed these ports again).
            let pair = test_fixtures::process::free_udp_port_pair();
            let port = pair.port();
            let (data, rtcp) = pair.into_sockets();
            drop(data);
            drop(rtcp);
            tokio::time::sleep(Duration::from_millis(50)).await;
            port
        } else {
            test_fixtures::process::free_udp_port()
        };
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

/// The push transport's own TS mux output for any committed TS fixture.
fn muxed_from(fixture: &str) -> (Vec<transmux::ir::TrackSpec>, Vec<bytes::Bytes>) {
    let ts = test_fixtures::read(fixture);
    let media = test_harness::collect::media_from_ts(&ts).expect("demux fixture");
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

/// A 40 s real capture is paced over its WHOLE PCR span, within one PCR
/// interval, under paused tokio time. On HEAD every `observe` ran at "now = 0"
/// so the waits summed the per-chunk target instead of the span.
#[tokio::test(start_paused = true)]
async fn udp_push_paces_a_40s_capture_over_its_whole_pcr_span() {
    use mpeg_ts::TsPacket;
    let (specs, chunks) = muxed_from("ts/h264-aac-40s.ts");
    let muxed: Vec<u8> = chunks.iter().flat_map(|c| c.iter().copied()).collect();
    let span = pcr_span(&muxed);
    assert!(
        span > Duration::from_secs(30),
        "the 40 s fixture spans at least 30 s of PCR ({span:?})"
    );
    let pcr_pid = muxed
        .chunks_exact(TS_PACKET_SIZE)
        .find_map(|p| {
            let parsed = TsPacket::parse(p).ok()?;
            let af = parsed.adaptation_field()?.ok()?;
            af.pcr.map(|_| parsed.header.pid)
        })
        .expect("a PCR in the fixture");
    let mut first_pcr: Option<u64> = None;
    let mut last_pcr: Option<u64> = None;
    let mut max_interval = Duration::ZERO;
    for p in muxed.chunks_exact(TS_PACKET_SIZE) {
        if let Ok(parsed) = TsPacket::parse(p)
            && parsed.header.pid == pcr_pid
            && let Some(Ok(af)) = parsed.adaptation_field()
            && let Some(pcr) = af.pcr.and_then(|pcr| pcr.to_clock27().ok())
        {
            if let Some(prev) = last_pcr {
                let forward = broadcast_common::clock33::pcr_forward_distance(prev, pcr.ticks());
                let interval = Duration::from_nanos(forward * 1_000_000_000 / 27_000_000);
                max_interval = max_interval.max(interval);
            }
            first_pcr.get_or_insert(pcr.ticks());
            last_pcr = Some(pcr.ticks());
        }
    }
    let pcr_span = Duration::from_nanos(
        broadcast_common::clock33::pcr_forward_distance(
            first_pcr.expect("first PCR"),
            last_pcr.expect("last PCR"),
        ) * 1_000_000_000
            / 27_000_000,
    );
    assert!(
        max_interval > Duration::ZERO && max_interval < Duration::from_secs(1),
        "{max_interval:?}"
    );

    let (addr, mut rx, expected) = raw_ts_receiver().await;
    let url = format!("udp://{addr}");
    let transport = UdpTransport::connect(&url, &UdpTransportConfig::default())
        .await
        .expect("connect udp");
    expected
        .set(sender_source(&transport, addr))
        .expect("the expected source is set once");
    let egress = PushTransportEgress::new(transport);
    let started = tokio::time::Instant::now();
    tokio::select! {
        () = push_all(egress, &specs, &chunks) => {}
        () = tokio::time::sleep(Duration::from_secs(300)) => panic!("the 40 s push must finish"),
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed >= pcr_span.saturating_sub(max_interval) && elapsed <= pcr_span + max_interval,
        "the push must take the PCR span {pcr_span:?} (stream span {span:?}) within one PCR interval {max_interval:?}, took {elapsed:?}"
    );
    let datagrams = collect_n(&mut rx, muxed.len()).await;
    let reassembled: Vec<u8> = datagrams
        .iter()
        .flat_map(|(d, _)| d.iter().copied())
        .collect();
    assert_eq!(reassembled, muxed, "byte-identical TS, in order");
}

/// A 1 s source stall followed by an already-due chunk causes no extra hold:
/// the chunk after the stall leaves at once, not one PCR interval later, and
/// the total push time is the PCR span (all of which was paced) plus the
/// stall — the stall itself adds no wait.
#[tokio::test(start_paused = true)]
async fn a_source_stall_causes_no_extra_hold() {
    let (specs, chunks) = muxed_fixture();
    let muxed: Vec<u8> = chunks.iter().flat_map(|c| c.iter().copied()).collect();
    let span = pcr_span(&muxed);
    let (addr, _rx, expected) = raw_ts_receiver().await;
    let url = format!("udp://{addr}");
    let transport = UdpTransport::connect(&url, &UdpTransportConfig::default())
        .await
        .expect("connect udp");
    expected
        .set(sender_source(&transport, addr))
        .expect("the expected source is set once");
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
    let started = tokio::time::Instant::now();
    let half = chunks.len() / 2;
    for chunk in &chunks[..half] {
        egress
            .transport_mut()
            .write_message(chunk)
            .await
            .expect("write chunk");
    }
    // The source stalls for 1 s between two chunks: the next chunk's PCR time
    // is already past, so it must leave without another wait.
    let stall = Duration::from_secs(1);
    tokio::time::sleep(stall).await;
    let resumed = tokio::time::Instant::now();
    egress
        .transport_mut()
        .write_message(&chunks[half])
        .await
        .expect("write chunk");
    let held = resumed.elapsed();
    assert!(
        held <= duration_of_bytes(&chunks[half], &muxed, &chunks),
        "the chunk after the 1 s stall is already due and must not wait (held {held:?})"
    );
    for chunk in &chunks[half + 1..] {
        egress
            .transport_mut()
            .write_message(chunk)
            .await
            .expect("write chunk");
    }
    let elapsed = started.elapsed();
    let one_pcr_interval = Duration::from_millis(40);
    assert!(
        elapsed <= span + one_pcr_interval,
        "the stall must not add to the PCR span {span:?}, took {elapsed:?}"
    );
    assert!(
        elapsed >= span.saturating_sub(stall).saturating_sub(one_pcr_interval),
        "the push is still paced over the remaining PCR span after the {stall:?} stall (span {span:?}, took {elapsed:?})"
    );
}

/// The pacing time a chunk takes: the PCR span of the packets it covers (a
/// chunk straddling a PCR boundary waits until the next PCR is due).
fn duration_of_bytes(chunk: &bytes::Bytes, muxed: &[u8], all: &[bytes::Bytes]) -> Duration {
    let mut offset = 0usize;
    for c in all {
        if std::ptr::eq(c.as_ptr(), chunk.as_ptr()) {
            break;
        }
        offset += c.len();
    }
    let end = offset + chunk.len();
    let span = |from: usize, to: usize| pcr_time_span(&muxed[from..to]);
    span(offset, end)
}

/// The PCR span of a slice of TS bytes (the first and last PCR in it, or the
/// nearest PCR bounds when it holds none).
fn pcr_time_span(ts: &[u8]) -> Duration {
    let mut first: Option<u64> = None;
    let mut last: Option<u64> = None;
    for p in ts.chunks_exact(TS_PACKET_SIZE) {
        if let Ok(parsed) = mpeg_ts::TsPacket::parse(p)
            && let Some(Ok(af)) = parsed.adaptation_field()
            && let Some(pcr) = af.pcr.and_then(|pcr| pcr.to_clock27().ok())
        {
            first.get_or_insert(pcr.ticks());
            last = Some(pcr.ticks());
        }
    }
    match (first, last) {
        (Some(f), Some(l)) if l != f => {
            let ticks = broadcast_common::clock33::pcr_forward_distance(f, l);
            Duration::from_nanos(ticks * 1_000_000_000 / 27_000_000)
        }
        _ => Duration::ZERO,
    }
}

/// An invalid pacer configuration is a typed connection error, not a silent
/// fallback to the live-edge preset.
#[tokio::test(start_paused = true)]
async fn an_invalid_pacer_config_is_a_typed_error() {
    let port = test_fixtures::process::free_udp_port();
    let url = format!("udp://127.0.0.1:{port}");
    let config = UdpTransportConfig::default()
        .with_pacer(multimux::push::PacerSpec::live_edge().with_behind_threshold(Duration::ZERO));
    let error = match UdpTransport::connect(&url, &config).await {
        Ok(_) => panic!("an invalid pacer config must be refused"),
        Err(error) => error,
    };
    assert!(
        matches!(error, multimux::push::UdpPushError::Pacer(_)),
        "expected a typed pacer error, got {error:?}"
    );
    assert!(
        error.to_string().contains("behind_threshold"),
        "the typed pacer error keeps the refused key: {error}"
    );
}

/// One PCR anchor read from raw TS bytes: the stream byte position of the
/// last bit of `program_clock_reference_base` (ISO/IEC 13818-1 §2.4.2.3,
/// §2.4.3.5) and its 27 MHz value (unwrapped).
struct RawAnchor {
    pos: u64,
    time: i128,
    raw: u64,
}

/// The transmission time of stream byte `pos` on the PCR timeline by hand
/// (ISO/IEC 13818-1 §2.4.2.3): linear in the byte position between the two
/// surrounding PCR anchors, extrapolated at the measured rate after the
/// latest anchor; `None` before the first anchor.
fn hand_time_at(anchors: &[RawAnchor], pos: u64) -> Option<i128> {
    let upper = anchors.partition_point(|anchor| anchor.pos <= pos);
    let lo_index = upper.checked_sub(1)?;
    let lo = &anchors[lo_index];
    match anchors.get(upper) {
        Some(hi) if hi.pos > lo.pos && hi.time > lo.time => Some(
            lo.time + (hi.time - lo.time) * i128::from(pos - lo.pos) / i128::from(hi.pos - lo.pos),
        ),
        Some(_) => Some(lo.time),
        None => match lo_index.checked_sub(1).map(|index| &anchors[index]) {
            Some(prev) if lo.pos > prev.pos && lo.time > prev.time => {
                let ticks = lo.time - prev.time;
                let bytes = i128::from(lo.pos - prev.pos);
                let ahead = i128::from(pos.saturating_sub(lo.pos));
                Some(lo.time + ticks * ahead / bytes)
            }
            _ => Some(lo.time),
        },
    }
}

/// RFC 3550 §11: for `rtp://host:port` the RTP data goes to `port` (payload
/// type 33 only) and RTCP sender reports go to `port + 1`, where a valid SR
/// parses.
#[tokio::test(start_paused = true)]
async fn rtp_push_sends_rtcp_sender_reports_to_port_plus_one() {
    use rtp_packet::rtcp::SenderReport;
    let mut pair = test_fixtures::process::free_udp_port_pair();
    let data = UdpSocket::from_std(pair.take_data().expect("the bound data socket"))
        .expect("tokio data socket");
    let rtcp = UdpSocket::from_std(pair.take_rtcp().expect("the bound RTCP socket"))
        .expect("tokio RTCP socket");
    let _reserved = pair;
    let data_addr = data.local_addr().expect("addr");
    let collect = |socket: UdpSocket| {
        let (tx, rx) = mpsc::channel::<Vec<u8>>(4096);
        tokio::spawn(async move {
            let mut buf = vec![0u8; 65_536];
            loop {
                match socket.recv_from(&mut buf).await {
                    Ok((n, _)) => {
                        if tx.send(buf[..n].to_vec()).await.is_err() {
                            return;
                        }
                    }
                    Err(_) => return,
                }
            }
        });
        rx
    };
    let mut data_rx = collect(data);
    let mut rtcp_rx = collect(rtcp);
    let (specs, chunks) = muxed_fixture();
    let url = format!("rtp://{data_addr}");
    let transport = UdpTransport::connect(&url, &UdpTransportConfig::default())
        .await
        .expect("connect rtp");
    let egress = PushTransportEgress::new(transport);
    tokio::select! {
        () = push_all(egress, &specs, &chunks) => {}
        () = tokio::time::sleep(GUARD) => panic!("the rtp push must finish inside the guard"),
    }
    // The data port carries RTP payload type 33 only.
    let mut data_packets = 0usize;
    for datagram in drain_all(&mut data_rx).await {
        let packet = RtpPacket::parse(&datagram).expect("an RTP packet on the data port");
        assert_eq!(packet.payload_type, PAYLOAD_TYPE, "payload type 33 only");
        data_packets += 1;
    }
    assert!(data_packets > 0, "RTP datagrams reached the data port");
    // The RTCP port (port + 1) carries a valid sender report.
    let report = drain_all(&mut rtcp_rx)
        .await
        .into_iter()
        .next()
        .expect("an RTCP sender report on port + 1");
    let report = <SenderReport as broadcast_core::Parse>::parse(&report)
        .expect("a valid RTCP sender report on port + 1");
    assert!(
        report.packet_count > 0,
        "the report counts the RTP packets sent"
    );
}
