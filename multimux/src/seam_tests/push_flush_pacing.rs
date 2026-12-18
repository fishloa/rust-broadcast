//! Issue #5018: the flush timeout bounds a stalled write, not the pacer's
//! waits. A paced egress holding 15 s of media must flush with no timeout and
//! no reconnect; a write that genuinely blocks must still time out after
//! `PUSH_FLUSH_TIMEOUT`.

use std::time::Duration;

use broadcast_core::Parse as _;
use media_plane::{NegotiationOutcome, PushEgress, SampleCursorItem};
use multimux::push::{PushTransport, PushTransportEgress, UdpTransport, UdpTransportConfig};
use rtp_packet::RtpPacket;
use rtp_packet::payload::mp2t::PAYLOAD_TYPE;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use transmux::ir::{Sample, TrackSpec};

use crate::defaults::PUSH_FLUSH_TIMEOUT;
use crate::push::egress::FlushOutcome;

/// The samples `PushTransportEgress::send` admits, in decode-time order from
/// the first video sync sample, up to `span` of media time.
fn admitted_samples(
    media: &test_harness::collect::Collected,
    span: Duration,
) -> Vec<(broadcast_core::ids::TrackId, Sample)> {
    let origin = media
        .tracks
        .iter()
        .flat_map(|track| {
            let ts = i128::from(track.spec.timescale.get());
            track.samples.iter().filter_map(move |sample| {
                sample
                    .timing
                    .and_then(|t| t.dts())
                    .map(|dts| i128::from(dts) * 1_000_000_000 / ts)
            })
        })
        .min()
        .unwrap_or(0);
    let mut items = Vec::new();
    for track in &media.tracks {
        for sample in &track.samples {
            let dts = i128::from(sample.timing.and_then(|t| t.dts()).unwrap_or(0));
            let at = dts * 1_000_000_000 / i128::from(track.spec.timescale.get()) - origin;
            if at <= i128::try_from(span.as_nanos()).unwrap_or(i128::MAX) {
                items.push((at, track.spec.track_id, sample.clone()));
            }
        }
    }
    items.sort_by_key(|(at, track, _)| (*at, *track));
    let has_video = media.tracks.iter().any(|t| t.spec.config.is_video());
    let mut gate = transmux::live_join::SyncGate::new(has_video);
    items
        .into_iter()
        .filter(|(_, track, sample)| {
            let video = media
                .tracks
                .iter()
                .find(|t| t.spec.track_id == *track)
                .is_some_and(|t| t.spec.config.is_video());
            gate.admit(video, sample.flags.is_sync)
        })
        .map(|(_, track, sample)| (track, sample))
        .collect()
}

fn bind_receiver() -> (UdpSocket, std::net::SocketAddr) {
    loop {
        let port = test_fixtures::process::free_udp_port();
        if let Ok(socket) = std::net::UdpSocket::bind(("127.0.0.1", port)) {
            socket.set_nonblocking(true).expect("nonblocking");
            return (
                UdpSocket::from_std(socket).expect("tokio"),
                ([127, 0, 0, 1], port).into(),
            );
        }
    }
}

/// 15 s of `h264-aac-40s.ts` queued in one egress is delivered paced over its
/// PCR span: `flush_transmit_bounded` with `PUSH_FLUSH_TIMEOUT` must not cut
/// the smooth pacer's waits, and the whole stream arrives.
#[tokio::test(start_paused = true)]
async fn udp_push_flushes_15s_of_paced_media_without_timing_out() {
    let span = Duration::from_secs(15);
    let ts = test_fixtures::read("ts/h264-aac-40s.ts");
    let media = test_harness::collect::media_from_ts(&ts).expect("demux h264-aac-40s.ts");
    let specs: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let samples = admitted_samples(&media, span);
    assert!(!samples.is_empty(), "samples in the span");

    let (socket, addr) = bind_receiver();
    let (tx, mut rx) = mpsc::channel::<usize>(16384);
    tokio::spawn(async move {
        let mut buf = vec![0u8; 65_536];
        loop {
            match socket.recv_from(&mut buf).await {
                Ok((n, _)) => {
                    let datagram = &buf[..n];
                    if RtpPacket::parse(datagram).is_ok_and(|p| p.payload_type == PAYLOAD_TYPE)
                        && tx.send(n).await.is_err()
                    {
                        return;
                    }
                }
                Err(_) => return,
            }
        }
    });

    let url = format!("rtp://{addr}");
    let transport = UdpTransport::connect(&url, &UdpTransportConfig::default())
        .await
        .expect("connect rtp");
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
    for (track, sample) in &samples {
        egress
            .send(&SampleCursorItem::Timed {
                track_id: *track,
                sample: sample.clone(),
            })
            .expect("send");
    }
    egress.flush_mux().await.expect("flush mux");
    let cancel = tokio_util::sync::CancellationToken::new();
    let started = tokio::time::Instant::now();
    let outcome = egress
        .flush_transmit_bounded(&cancel, PUSH_FLUSH_TIMEOUT)
        .await;
    let elapsed = started.elapsed();
    assert!(
        matches!(outcome, FlushOutcome::Flushed),
        "the paced 15 s flush must not time out at {PUSH_FLUSH_TIMEOUT:?}: {outcome:?} after {elapsed:?}"
    );
    assert!(
        elapsed >= Duration::from_secs(12),
        "the flush must still be paced over the media's PCR span, took {elapsed:?}"
    );
    egress.transport_mut().close();

    let mut datagrams = 0usize;
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(50), rx.recv()).await {
        datagrams += 1;
    }
    assert!(datagrams > 0, "datagrams reached the receiver");
}

/// A scripted RTSP record-mode peer: answers every request with `200 OK`
/// (naming interleaved channels 0-1 at SETUP), then reads interleaved frames
/// and reports each channel-0 frame's length over `frames`. With `read` false
/// it stops reading after RECORD (a stalled peer).
async fn record_peer(
    listener: tokio::net::TcpListener,
    read_after_record: bool,
) -> mpsc::Receiver<usize> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let (frame_tx, frame_rx) = mpsc::channel::<usize>(16384);
    tokio::spawn(async move {
        let Ok((mut sock, _)) = listener.accept().await else {
            return;
        };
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
                    if channel == 0 && frame_tx.send(len).await.is_err() {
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
                if head.starts_with("RECORD") && !read_after_record {
                    // A stalled peer: never reads the media again.
                    std::future::pending::<()>().await;
                }
            }
        }
    });
    frame_rx
}

/// 15 s of `h264-aac-40s.ts` queued in one RTSP push egress is flushed paced
/// over its PCR span: no `TimedOut` at `PUSH_FLUSH_TIMEOUT`, every frame
/// arrives.
#[tokio::test]
async fn rtsp_push_flushes_15s_of_paced_media_without_timing_out() {
    let span = Duration::from_secs(15);
    let ts = test_fixtures::read("ts/h264-aac-40s.ts");
    let media = test_harness::collect::media_from_ts(&ts).expect("demux h264-aac-40s.ts");
    let specs: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let samples = admitted_samples(&media, span);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let mut frames = record_peer(listener, true).await;
    let url = format!("rtsp://{addr}/live/key");
    let transport = multimux::push::RtspTransport::connect(
        &url,
        &multimux::push::RtspTransportConfig::default(),
    )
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
    for (track, sample) in &samples {
        egress
            .send(&SampleCursorItem::Timed {
                track_id: *track,
                sample: sample.clone(),
            })
            .expect("send");
    }
    egress.flush_mux().await.expect("flush mux");
    // Pause the clock so the pacer's waits are virtual.
    tokio::time::pause();
    let cancel = tokio_util::sync::CancellationToken::new();
    let started = tokio::time::Instant::now();
    let outcome = egress
        .flush_transmit_bounded(&cancel, PUSH_FLUSH_TIMEOUT)
        .await;
    let elapsed = started.elapsed();
    assert!(
        matches!(outcome, FlushOutcome::Flushed),
        "the paced 15 s RTSP flush must not time out at {PUSH_FLUSH_TIMEOUT:?}: {outcome:?} after {elapsed:?}"
    );
    assert!(
        elapsed >= Duration::from_secs(12),
        "the RTSP flush must be paced over the media's PCR span, took {elapsed:?}"
    );
    egress.transport_mut().close();
    let mut count = 0usize;
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(50), frames.recv()).await {
        count += 1;
    }
    assert!(count > 0, "RTP frames reached the RTSP peer");
}

/// A RTSP peer that stops reading after RECORD: once the TCP buffers fill,
/// the next socket write genuinely blocks and the bounded write ends
/// `TimedOut` after exactly `PUSH_FLUSH_TIMEOUT`.
#[tokio::test]
async fn rtsp_blocked_socket_times_out_after_push_flush_timeout() {
    use multimux::push::RtspTransportConfig;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let _frames = record_peer(listener, false).await;
    let url = format!("rtsp://{addr}/live/key");
    // A long transport write bound, so the egress's PUSH_FLUSH_TIMEOUT is the
    // bound that trips (not rtsp-runtime's own default 10 s write bound).
    let config = RtspTransportConfig::default()
        .with_timeouts(crate::source::default_timeouts().with_write(Duration::from_secs(120)));
    let mut transport = multimux::push::RtspTransport::connect(&url, &config)
        .await
        .expect("connect");
    transport.setup(&[]).await.expect("setup");
    // Whole TS packets, no PCR: pacing does not wait; the TCP socket fills.
    let chunk = vec![0x47u8; 188 * 7 * 64];
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let mut blocked = false;
    let result = tokio::time::timeout(Duration::from_secs(60), async {
        for _ in 0..4096 {
            match transport
                .write_message_within(&chunk, PUSH_FLUSH_TIMEOUT)
                .await
            {
                multimux::push::WriteOutcome::Written => {}
                multimux::push::WriteOutcome::TimedOut => {
                    blocked = true;
                    break;
                }
                multimux::push::WriteOutcome::Failed(error) => panic!("write failed: {error}"),
            }
        }
    })
    .await;
    assert!(
        result.is_ok(),
        "a blocked write must be bounded by PUSH_FLUSH_TIMEOUT, not hang"
    );
    let elapsed = started.elapsed();
    assert!(
        blocked,
        "a peer that stopped reading must make the write time out at PUSH_FLUSH_TIMEOUT"
    );
    assert!(
        elapsed >= PUSH_FLUSH_TIMEOUT && elapsed <= PUSH_FLUSH_TIMEOUT + Duration::from_secs(1),
        "the blocked write must time out after PUSH_FLUSH_TIMEOUT ({PUSH_FLUSH_TIMEOUT:?}), took {elapsed:?}"
    );
}

/// A `UdpTransport` whose socket stops accepting writes: every write waits
/// forever (a datagram send that genuinely blocks).
struct BlockedUdpTransport {
    inner: UdpTransport,
}

#[async_trait::async_trait]
impl PushTransport for BlockedUdpTransport {
    type Config = std::sync::Arc<std::sync::atomic::AtomicUsize>;
    type Error = multimux::push::UdpPushError;

    async fn connect(url: &str, config: &Self::Config) -> Result<Self, Self::Error> {
        let inner = UdpTransport::connect(url, &UdpTransportConfig::default()).await?;
        config.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Self { inner })
    }

    async fn send(&mut self, _data: &[u8]) -> Result<(), Self::Error> {
        std::future::pending().await
    }

    fn media_muxer(&mut self) -> Option<&mut dyn multimux::push::MediaMuxer> {
        self.inner.media_muxer()
    }

    fn close(&mut self) {
        self.inner.close();
    }
}

/// A UDP push whose datagram send genuinely blocks is timed out by the flush
/// bound (`PUSH_FLUSH_TIMEOUT`) and reconnected: the blocked flush ends as a
/// push failure, never wedges the task.
#[tokio::test(start_paused = true)]
async fn a_blocked_udp_send_times_out_and_reconnects() {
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
    let spec = TrackSpec::new(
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
    let connect_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let cancel = tokio_util::sync::CancellationToken::new();
    let task = tokio::spawn(crate::push::drive_push::<BlockedUdpTransport>(
        trunk,
        url,
        std::sync::Arc::clone(&connect_count),
        crate::config::PushFormat::Ts,
        broadcast_net::backoff::ReconnectPolicy::doubling(
            Duration::ZERO,
            Duration::ZERO,
            broadcast_net::backoff::RetryLimit::Forever,
        ),
        cancel.clone(),
    ));
    let payload = Sample::new(
        bytes::Bytes::from_static(&[1, 2, 3, 4]),
        Some(0),
        Some(0),
        None,
        true,
    )
    .expect("valid timing");
    // Well past the flush timeout, feeding one sample per step so every fresh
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
        "a blocked send must time out at PUSH_FLUSH_TIMEOUT and reconnect (connected {} times)",
        connect_count.load(std::sync::atomic::Ordering::SeqCst)
    );
}
