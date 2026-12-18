//! Issue #5018: the real UDP per-write timeout path, through the injected
//! sender seam on [`UdpTransport`]. A datagram or RTCP send that never
//! completes times out after the per-write limit, while the pacer's waits are
//! never counted against that limit; a sequence number is committed only
//! after its datagram's send succeeds.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::Parse as _;
use multimux::push::udp::TestSend;
use multimux::push::{PushTransport, UdpTransport, UdpTransportConfig, WriteOutcome};
use rtp_packet::RtpPacket;
use tokio::sync::Mutex;

const PUSH_LIMIT: Duration = Duration::from_millis(50);
const GUARD: Duration = Duration::from_secs(30);

/// The datagrams sent and where they went.
type Sent = Arc<Mutex<Vec<(Vec<u8>, SocketAddr)>>>;
/// The destination of every send call, blocked ones included.
type Calls = Arc<Mutex<Vec<SocketAddr>>>;

/// How one scripted `send_to` call behaves.
#[derive(Clone, Copy)]
enum Step {
    /// Complete the send, recording the datagram.
    Send,
    /// Never complete this call (the future stays pending).
    Block,
}

/// A scripted datagram sender for the `UdpTransport` seam: one `Step` per
/// call, then `Send`.
struct ScriptedSend {
    steps: VecDeque<Step>,
    sent: Sent,
    calls: Calls,
}

impl ScriptedSend {
    fn new(steps: Vec<Step>, sent: Sent, calls: Calls) -> Self {
        Self {
            steps: steps.into(),
            sent,
            calls,
        }
    }
}

#[async_trait::async_trait]
impl TestSend for ScriptedSend {
    async fn send_to(&mut self, datagram: &[u8], dst: SocketAddr) -> std::io::Result<usize> {
        self.calls.lock().await.push(dst);
        match self.steps.pop_front().unwrap_or(Step::Send) {
            Step::Block => std::future::pending().await,
            Step::Send => {
                self.sent.lock().await.push((datagram.to_vec(), dst));
                Ok(datagram.len())
            }
        }
    }
}

fn pcr_packet(pid: u16, pcr_27mhz: u64) -> Vec<u8> {
    let mut pkt = vec![0xFFu8; mpeg_ts::ts::TS_PACKET_SIZE];
    pkt[0] = 0x47;
    pkt[1] = 0x40 | u8::try_from(pid >> 8).unwrap_or(0);
    pkt[2] = u8::try_from(pid & 0xFF).unwrap_or(0);
    pkt[3] = 0x20;
    pkt[4] = 183;
    pkt[5] = 0x10;
    let pcr = mpeg_ts::ts::Pcr::from_27mhz(pcr_27mhz).expect("a valid PCR");
    pkt[6..12].copy_from_slice(&pcr.to_field_bytes());
    pkt
}

fn plain_packet(pid: u16) -> Vec<u8> {
    let mut pkt = vec![0xFFu8; mpeg_ts::ts::TS_PACKET_SIZE];
    pkt[0] = 0x47;
    pkt[1] = u8::try_from(pid >> 8).unwrap_or(0);
    pkt[2] = u8::try_from(pid & 0xFF).unwrap_or(0);
    pkt[3] = 0x10;
    pkt
}

fn avc_spec() -> transmux::ir::TrackSpec {
    transmux::ir::TrackSpec::new(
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

fn ms(n: u64) -> u64 {
    n * 27_000
}

/// A `rtp://127.0.0.1:<port>` transport with `datagram_packets` 1, one
/// announced track and the scripted sender installed. Returns the transport,
/// the recorded datagrams and the announced PCR PID.
async fn transport_with_sender(port: u16, steps: Vec<Step>) -> (UdpTransport, Sent, Calls, u16) {
    let config = UdpTransportConfig::default().with_datagram_packets(1);
    let mut transport = UdpTransport::connect(&format!("rtp://127.0.0.1:{port}"), &config)
        .await
        .expect("connect");
    transport
        .media_muxer()
        .expect("the TS push carries a muxer")
        .set_tracks(&[avc_spec()])
        .expect("announce a track");
    let pid = transport.pcr_pid_for_test().expect("a PCR PID");
    let sent = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::new(Mutex::new(Vec::new()));
    transport.set_test_sender(Box::new(ScriptedSend::new(
        steps,
        Arc::clone(&sent),
        Arc::clone(&calls),
    )));
    (transport, sent, calls, pid)
}

/// A blocked datagram send is bounded by the per-datagram limit, and a pacer
/// wait before it is never counted against that limit: the 80 ms wait
/// completes, then the blocked send is cut off `PUSH_LIMIT` later.
#[tokio::test(start_paused = true)]
async fn udp_per_datagram_limit_fires_and_never_counts_a_pacing_wait() {
    let (mut transport, sent, _calls, pid) =
        transport_with_sender(9500, vec![Step::Send, Step::Send, Step::Block]).await;
    // datagram 0: PCR at t0 (release now); datagram 1: plain (release t0);
    // datagram 2: PCR at +80 ms (release 80 ms out).
    let mut chunk = Vec::new();
    chunk.extend(pcr_packet(pid, ms(1_000)));
    chunk.extend(plain_packet(pid));
    chunk.extend(pcr_packet(pid, ms(1_080)));

    let started = tokio::time::Instant::now();
    let outcome =
        match tokio::time::timeout(GUARD, transport.write_message_within(&chunk, PUSH_LIMIT)).await
        {
            Err(_) => panic!("a blocked datagram send must be bounded by the per-write limit"),
            Ok(outcome) => outcome,
        };
    let elapsed = started.elapsed();
    assert!(
        matches!(outcome, WriteOutcome::TimedOut),
        "the blocked datagram must time out: {outcome:?}"
    );
    assert_eq!(
        sent.lock().await.len(),
        2,
        "the two datagrams before the blocked one were sent"
    );
    assert!(
        elapsed >= Duration::from_millis(130) && elapsed <= Duration::from_millis(131),
        "80 ms pacing wait plus 50 ms send limit = 130 ms (pacing never counted), took {elapsed:?}"
    );
}

/// The RTCP sender report goes through the same per-write limit: the RTP
/// datagram succeeds, then the report send to `port + 1` blocks and is cut
/// off after `PUSH_LIMIT`.
#[tokio::test(start_paused = true)]
async fn the_rtcp_sender_report_send_is_bounded_by_the_per_write_limit() {
    let (mut transport, _sent, calls, pid) =
        transport_with_sender(9501, vec![Step::Send, Step::Block]).await;
    let mut chunk = Vec::new();
    chunk.extend(pcr_packet(pid, ms(1_000)));

    let started = tokio::time::Instant::now();
    let outcome =
        match tokio::time::timeout(GUARD, transport.write_message_within(&chunk, PUSH_LIMIT)).await
        {
            Err(_) => panic!("the RTCP sender report send must be bounded by the per-write limit"),
            Ok(outcome) => outcome,
        };
    let elapsed = started.elapsed();
    assert!(
        matches!(outcome, WriteOutcome::TimedOut),
        "the blocked RTCP send must time out: {outcome:?}"
    );
    let calls = calls.lock().await;
    assert_eq!(calls.len(), 2, "the RTP datagram, then the report send");
    assert_eq!(
        calls[0].port(),
        9501,
        "the RTP datagram goes to the data port"
    );
    assert_eq!(calls[1].port(), 9502, "the report goes to port + 1");
    assert!(
        elapsed >= PUSH_LIMIT && elapsed <= PUSH_LIMIT + Duration::from_millis(1),
        "the blocked report must time out after the limit ({PUSH_LIMIT:?}), took {elapsed:?}"
    );
}

/// A cancel during `send_to` commits no RTP sequence number: the next call
/// retries the same datagram with the same sequence number, gapless.
#[tokio::test(start_paused = true)]
async fn a_cancel_during_send_to_commits_no_rtp_sequence_number() {
    // datagrams 0,1 send; datagram 2 blocks until the write is cancelled;
    // the retry then sends the rest.
    let (mut transport, sent, _calls, pid) =
        transport_with_sender(9503, vec![Step::Send, Step::Send, Step::Block]).await;
    let mut chunk = Vec::new();
    chunk.extend(pcr_packet(pid, ms(1_000)));
    chunk.extend(plain_packet(pid));
    chunk.extend(plain_packet(pid));
    chunk.extend(plain_packet(pid));

    {
        let mut write = Box::pin(transport.write_message_within(&chunk, Duration::from_secs(60)));
        tokio::select! {
            outcome = &mut write => panic!("the write finished too early: {outcome:?}"),
            () = tokio::time::sleep(Duration::from_millis(10)) => {}
        }
    }
    assert_eq!(
        sent.lock().await.len(),
        2,
        "two datagrams left before the cancel"
    );
    let outcome = transport
        .write_message_within(&chunk, Duration::from_secs(60))
        .await;
    assert!(matches!(outcome, WriteOutcome::Written), "{outcome:?}");

    let sent = sent.lock().await;
    let datagrams: Vec<&(Vec<u8>, SocketAddr)> =
        sent.iter().filter(|(_, dst)| dst.port() == 9503).collect();
    assert_eq!(datagrams.len(), 4, "every datagram sent exactly once");
    let mut seq: Option<u16> = None;
    for (datagram, _) in &datagrams {
        let packet = RtpPacket::parse(datagram).expect("RTP packet");
        if let Some(prev) = seq {
            assert_eq!(
                packet.sequence_number.get(),
                prev.wrapping_add(1),
                "gapless sequence numbers after a cancel during send_to"
            );
        }
        seq = Some(packet.sequence_number.get());
    }
}

/// A sender whose every call never completes: the socket's datagram send
/// genuinely blocks.
struct NeverSend;

#[async_trait::async_trait]
impl TestSend for NeverSend {
    async fn send_to(&mut self, _datagram: &[u8], _dst: SocketAddr) -> std::io::Result<usize> {
        std::future::pending().await
    }
}

/// A `UdpTransport` with its real `write_inner` timeout path and the
/// never-completing datagram sender: `drive_push` must time out each datagram
/// write at the flush limit and reconnect.
struct InjectedUdp {
    inner: UdpTransport,
}

#[async_trait::async_trait]
impl PushTransport for InjectedUdp {
    type Config = Arc<std::sync::atomic::AtomicUsize>;
    type Error = multimux::push::UdpPushError;

    async fn connect(url: &str, config: &Self::Config) -> Result<Self, Self::Error> {
        let mut inner = UdpTransport::connect(url, &UdpTransportConfig::default()).await?;
        inner.set_test_sender(Box::new(NeverSend));
        config.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Self { inner })
    }

    async fn send(&mut self, data: &[u8]) -> Result<(), Self::Error> {
        self.inner.send(data).await
    }

    async fn write_message_within(
        &mut self,
        message: &[u8],
        limit: Duration,
    ) -> WriteOutcome<Self::Error> {
        self.inner.write_message_within(message, limit).await
    }

    fn media_muxer(&mut self) -> Option<&mut dyn multimux::push::MediaMuxer> {
        self.inner.media_muxer()
    }

    fn close(&mut self) {
        self.inner.close();
    }
}

/// A blocked datagram send through the real `UdpTransport` write path times
/// out at the flush limit and the driver reconnects.
#[tokio::test(start_paused = true)]
async fn a_blocked_udp_datagram_send_times_out_at_the_flush_limit_and_reconnects() {
    use media_plane::trunk::{RetentionClass, Trunk};
    use std::num::NonZeroUsize;
    let nz = |n| NonZeroUsize::new(n).expect("non-zero");
    let port = test_fixtures::process::free_udp_port();
    let url = format!("udp://127.0.0.1:{port}");
    let trunk = Trunk::new(
        crate::source::base_trunk_config()
            .with_timed_capacity(nz(64))
            .with_sparse_capacity(nz(64))
            .with_segment_capacity(nz(64))
            .with_event_capacity(nz(64))
            .with_part_capacity(nz(64)),
    );
    let writer = trunk.writer().expect("the writer is free");
    let spec = transmux::ir::TrackSpec::new(
        broadcast_core::ids::TrackId::new(1),
        broadcast_core::timescale::Timescale::new(90_000).expect("timescale"),
        transmux::CodecConfig::Data {
            identity: transmux::ir::DataIdentity::Ts {
                stream_type: 0x06,
                descriptors: Vec::new(),
                carriage: transmux::ir::DataCarriage::Pes,
            },
        },
    );
    writer.set_tracks(vec![spec]);
    let connect_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let cancel = tokio_util::sync::CancellationToken::new();
    let task = tokio::spawn(crate::push::drive_push::<InjectedUdp>(
        trunk,
        url,
        Arc::clone(&connect_count),
        crate::config::PushFormat::Ts,
        broadcast_net::backoff::ReconnectPolicy::doubling(
            Duration::ZERO,
            Duration::ZERO,
            broadcast_net::backoff::RetryLimit::Forever,
        ),
        cancel.clone(),
    ));
    let payload = transmux::ir::Sample::new(
        bytes::Bytes::from_static(&[1, 2, 3, 4]),
        Some(0),
        Some(0),
        None,
        true,
    )
    .expect("valid timing");
    // Well past the flush limit, one sample per step so each fresh
    // connection has something to block on.
    for _ in 0..300 {
        writer.publish(
            broadcast_core::ids::TrackId::new(1),
            RetentionClass::Timed,
            payload.clone(),
        );
        tokio::time::advance(Duration::from_millis(100)).await;
        tokio::task::yield_now().await;
    }
    cancel.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(1), task).await;
    assert!(
        connect_count.load(std::sync::atomic::Ordering::SeqCst) >= 2,
        "a blocked datagram send must time out at the flush limit and reconnect (connected {} times)",
        connect_count.load(std::sync::atomic::Ordering::SeqCst)
    );
}

/// A raw `udp://` destination on port 65535 has no RTCP port to need: it
/// connects. (An `rtp://` destination on 65535 is refused at config
/// validation: see `rtp_push_on_port_65535_is_refused_at_config_validation`.)
#[tokio::test(start_paused = true)]
async fn raw_udp_connect_on_port_65535_succeeds() {
    let transport = UdpTransport::connect("udp://127.0.0.1:65535", &UdpTransportConfig::default())
        .await
        .expect("a raw udp:// push on port 65535 connects");
    drop(transport);
}

/// A cancel while the RTCP sender report is being sent, after every data
/// datagram of the message has left: the message counts as written, so the
/// retry sends no data again (no duplicate TS) and delivers the report.
#[tokio::test(start_paused = true)]
async fn a_cancel_during_the_sender_report_never_resends_the_message_data() {
    const PORT: u16 = 9505;
    let (mut transport, sent, calls, pid) = transport_with_sender(
        PORT,
        vec![Step::Send, Step::Send, Step::Send, Step::Send, Step::Block],
    )
    .await;
    let mut chunk = Vec::new();
    chunk.extend(pcr_packet(pid, ms(1_000)));
    chunk.extend(plain_packet(pid));
    chunk.extend(plain_packet(pid));
    chunk.extend(plain_packet(pid));

    {
        let mut write = Box::pin(transport.write_message_within(&chunk, Duration::from_secs(60)));
        tokio::select! {
            outcome = &mut write => panic!("the write finished too early: {outcome:?}"),
            () = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    }
    assert_eq!(
        calls.lock().await.last().map(SocketAddr::port),
        Some(PORT + 1),
        "the write was cut off in the sender report send"
    );
    let outcome = transport
        .write_message_within(&chunk, Duration::from_secs(60))
        .await;
    assert!(matches!(outcome, WriteOutcome::Written), "{outcome:?}");

    let sent = sent.lock().await;
    let data: Vec<Vec<u8>> = sent
        .iter()
        .filter(|(_, dst)| dst.port() == PORT)
        .map(|(datagram, _)| {
            RtpPacket::parse(datagram)
                .expect("RTP packet")
                .payload
                .to_vec()
        })
        .collect();
    assert_eq!(data.len(), 4, "every data datagram sent exactly once");
    let packets: Vec<Vec<u8>> = chunk
        .chunks(mpeg_ts::ts::TS_PACKET_SIZE)
        .map(<[u8]>::to_vec)
        .collect();
    assert_eq!(
        data, packets,
        "the message's TS packets, each once, in order"
    );
    assert_eq!(
        sent.iter()
            .filter(|(_, dst)| dst.port() == PORT + 1)
            .count(),
        1,
        "the cut-off sender report is delivered on the retry"
    );
}
