//! Interleaved RTP send pacing in the tokio adapter, under paused tokio time
//! (issue #5019): frames are queued without blocking, packets leave at the
//! pacer's deadlines on the current monotonic time base (never the process
//! epoch plus a wait), and an empty frame is refused rather than hanging.
#![cfg(feature = "tokio")]

use core::time::Duration;

use broadcast_core::Profile;
use buffering_runtime::pacer::{PacerConfig, RtpSendPacer, RtpSpreadConfig};
use rtsp_runtime::AsyncRtspClient;

fn pacer() -> RtpSendPacer<Vec<u8>, 90_000> {
    RtpSendPacer::new(
        PacerConfig::for_rtp_profile(Profile::Server),
        RtpSpreadConfig::for_profile(Profile::Server)
            .with_initial_interval(Duration::from_nanos(1_000_000_000 / 60))
            .expect("60 fps initial interval"),
    )
    .expect("valid pacing config")
}

/// One interleaved frame the loopback server read: its channel, the RTP
/// sequence number (bytes 2..4 of the payload) and the paused-clock instant.
#[derive(Clone, Copy, Debug)]
struct Received {
    channel: u8,
    seq: u16,
    at: tokio::time::Instant,
}

/// Read every interleaved frame off `server_io` and report it, answering
/// RTSP requests with a bare 200.
fn serve<S>(mut server_io: S) -> tokio::sync::mpsc::UnboundedReceiver<Received>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        let mut pending = Vec::new();
        loop {
            let Ok(read) = server_io.read(&mut buf).await else {
                return;
            };
            if read == 0 {
                return;
            }
            pending.extend_from_slice(&buf[..read]);
            loop {
                if pending.first() == Some(&b'$') {
                    if pending.len() < 4 {
                        break;
                    }
                    let len = usize::from(u16::from_be_bytes([pending[2], pending[3]]));
                    if pending.len() < 4 + len {
                        break;
                    }
                    let payload = &pending[4..4 + len];
                    let seq = if payload.len() >= 4 {
                        u16::from_be_bytes([payload[2], payload[3]])
                    } else {
                        0
                    };
                    let _ = tx.send(Received {
                        channel: pending[1],
                        seq,
                        at: tokio::time::Instant::now(),
                    });
                    pending.drain(..4 + len);
                    continue;
                }
                let Some(end) = pending.windows(4).position(|window| window == b"\r\n\r\n") else {
                    break;
                };
                let text = String::from_utf8_lossy(&pending[..end]).to_string();
                let body_len = text
                    .lines()
                    .find_map(|line| line.strip_prefix("Content-Length:"))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if pending.len() < end + 4 + body_len {
                    break;
                }
                pending.drain(..end + 4 + body_len);
                let cseq = text
                    .lines()
                    .find_map(|line| line.strip_prefix("CSeq:"))
                    .map(|value| value.trim().to_string())
                    .unwrap_or_else(|| "1".to_string());
                let setup = text.starts_with("SETUP ");
                let session = if setup {
                    "Session: 12345678;timeout=60\r\n"
                } else {
                    ""
                };
                let response = format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{session}\r\n");
                let _ = server_io.write_all(response.as_bytes()).await;
            }
        }
    });
    rx
}

/// A connected loopback client paired with a server task that reports every
/// interleaved frame it reads.
async fn connected() -> (
    AsyncRtspClient<tokio::io::DuplexStream>,
    tokio::sync::mpsc::UnboundedReceiver<Received>,
) {
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let client = AsyncRtspClient::from_stream(client_io, crate::support::io_config());
    (client, serve(server_io))
}

/// A client transport whose writes and flushes pend while its gate is shut,
/// so a write in flight can be cancelled.
struct Gated {
    io: tokio::io::DuplexStream,
    open: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Gated {
    fn shut(&self) -> bool {
        !self.open.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl tokio::io::AsyncRead for Gated {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for Gated {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if self.shut() {
            return std::task::Poll::Pending;
        }
        std::pin::Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if self.shut() {
            return std::task::Poll::Pending;
        }
        std::pin::Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

async fn gated() -> (
    AsyncRtspClient<Gated>,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
    tokio::sync::mpsc::UnboundedReceiver<Received>,
) {
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let open = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let client = AsyncRtspClient::from_stream(
        Gated {
            io: client_io,
            open: open.clone(),
        },
        crate::support::io_config(),
    );
    (client, open, serve(server_io))
}

/// A minimal RTP packet (RFC 3550 §5.1 fixed header) carrying `seq`.
fn rtp(seq: u16) -> Vec<u8> {
    let mut packet = vec![0x80, 33];
    packet.extend_from_slice(&seq.to_be_bytes());
    packet.extend_from_slice(&[0u8; 8]);
    packet.extend_from_slice(&[0xAB; 16]);
    packet
}

/// Everything the server has reported once the client has gone quiet.
async fn received(arrivals: &mut tokio::sync::mpsc::UnboundedReceiver<Received>) -> Vec<Received> {
    let mut all = Vec::new();
    while let Ok(Some(frame)) =
        tokio::time::timeout(Duration::from_millis(1), arrivals.recv()).await
    {
        all.push(frame);
    }
    all
}

const POLL_BUDGET: usize = 64;

/// The producer's driving loop: pump what is due, then drop the client and
/// wait (`sleep_until_pacing`) for the next deadline, at most `POLL_BUDGET`
/// times. A pacer that never makes progress (an epoch-based wait that returns
/// at once and spins) exhausts the budget and fails instead of hanging.
async fn drive<S, const HZ: u32>(
    client: &mut AsyncRtspClient<S>,
    pacer: &mut RtpSendPacer<Vec<u8>, HZ>,
) -> usize
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut polls = 0usize;
    loop {
        polls += 1;
        assert!(
            polls <= POLL_BUDGET,
            "pacing did not settle in {POLL_BUDGET} polls (the wait returned at once?)"
        );
        let now = rtsp_runtime::pacing_now();
        let deadline = client
            .pump_interleaved_paced(0, pacer, now)
            .await
            .expect("pump");
        let Some(deadline) = deadline else {
            return polls;
        };
        rtsp_runtime::sleep_until_pacing(deadline).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_send_made_ten_seconds_after_start_completes() {
    let (mut client, mut arrivals) = connected().await;
    let mut pacer = pacer();
    let start = tokio::time::Instant::now();
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(start.elapsed() >= Duration::from_secs(10));
    let now = rtsp_runtime::pacing_now();
    let packets = vec![vec![1u8, 2, 3], vec![4, 5, 6]];
    let events = client
        .queue_interleaved_paced(&mut pacer, packets, 0, now)
        .expect("a non-empty frame queues at once");
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, buffering_runtime::pacer::RtpPacingEvent::Late { .. })),
        "an on-time first frame is never late: {events:?}"
    );
    let polls = tokio::time::timeout(Duration::from_secs(2), drive(&mut client, &mut pacer))
        .await
        .expect("a send made 10 s after start completes within its bound");
    assert!(polls >= 2, "the driver waited between polls: {polls}");
    for index in 0..2 {
        tokio::time::timeout(Duration::from_secs(1), arrivals.recv())
            .await
            .unwrap_or_else(|_| panic!("arrival {index} within a second"))
            .expect("a frame");
    }
}

#[tokio::test(start_paused = true)]
async fn sixty_fps_for_ten_seconds_stays_within_one_frame_of_real_time() {
    let (mut client, mut arrivals) = connected().await;
    let mut pacer = pacer();
    let start = tokio::time::Instant::now();
    let mut sent = 0usize;
    let mut worst_late = Duration::ZERO;
    let mut polls = 0usize;
    for step in 0..600u32 {
        let due = Duration::from_nanos(u64::from(step) * 1_000_000_000 / 60);
        let elapsed = start.elapsed();
        if due > elapsed {
            tokio::time::sleep(due - elapsed).await;
        }
        let before = start.elapsed();
        let now = rtsp_runtime::pacing_now();
        let late = before.saturating_sub(due);
        worst_late = worst_late.max(late);
        assert!(
            late <= Duration::from_nanos(1_000_000_000 / 60),
            "frame {step} is pushed {late:?} past its due time"
        );
        let packets = vec![
            vec![step as u8; 8],
            vec![step as u8; 8],
            vec![step as u8; 8],
        ];
        let send_ts = step * 1_500;
        let events = client
            .queue_interleaved_paced(&mut pacer, packets, send_ts, now)
            .expect("queue does not block");
        assert!(events.iter().all(|event| !matches!(
            event,
            buffering_runtime::pacer::RtpPacingEvent::Core(
                buffering_runtime::pacer::PacerEvent::Reanchored(_)
            )
        )));
        sent += 3;
        // One pump per frame: the producer never waits for the whole frame.
        let deadline = client
            .pump_interleaved_paced(0, &mut pacer, now)
            .await
            .expect("pump");
        if let Some(deadline) = deadline {
            let wait = deadline.saturating_duration_since(now);
            assert!(
                wait <= Duration::from_nanos(1_000_000_000 / 60),
                "frame {step}: the pump asks to wait {wait:?}"
            );
            polls += 1;
            assert!(polls <= 600 * POLL_BUDGET);
            rtsp_runtime::sleep_until_pacing(deadline).await;
        }
    }
    assert!(
        worst_late <= Duration::from_nanos(1_000_000_000 / 60),
        "worst lateness {worst_late:?}"
    );
    let elapsed = start.elapsed();
    assert!(
        elapsed <= Duration::from_secs(10) + Duration::from_nanos(1_000_000_000 / 60),
        "10 s of 60 fps stays within one frame: {elapsed:?}"
    );
    while pacer.queued() > 0 {
        let polls = tokio::time::timeout(Duration::from_secs(1), drive(&mut client, &mut pacer))
            .await
            .expect("the tail drains within its bound");
        assert!(polls <= POLL_BUDGET);
    }
    let mut received = 0usize;
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(1), arrivals.recv()).await {
        received += 1;
    }
    assert_eq!(received, sent, "every queued packet left");
    assert_eq!(pacer.stats().reanchors, 0);
}

#[tokio::test(start_paused = true)]
async fn an_empty_frame_is_an_error_and_never_hangs() {
    let (mut client, _arrivals) = connected().await;
    let mut pacer = pacer();
    let now = rtsp_runtime::pacing_now();
    let result = client.queue_interleaved_paced(&mut pacer, Vec::<Vec<u8>>::new(), 0, now);
    assert!(
        matches!(result, Err(rtsp_runtime::Error::Pacing(_))),
        "{result:?}"
    );
    assert_eq!(pacer.queued(), 0, "nothing queued by an empty frame");
}

#[tokio::test(start_paused = true)]
async fn the_client_is_not_held_across_a_wait_so_control_keeps_flowing() {
    let (mut client, mut arrivals) = connected().await;
    let mut pacer = pacer();
    let now = rtsp_runtime::pacing_now();
    let packets = vec![vec![1u8; 8], vec![2u8; 8], vec![3u8; 8]];
    client
        .queue_interleaved_paced(&mut pacer, packets, 0, now)
        .expect("queued");
    let deadline = client
        .pump_interleaved_paced(0, &mut pacer, now)
        .await
        .expect("pump");
    let deadline = deadline.expect("a second packet is pending");
    assert!(deadline > now, "the next packet is in the future");
    // Between polls the client is free: the keepalive drive can run and the
    // wait does not borrow it.
    client
        .poll_keepalive()
        .await
        .expect("keepalive while paused");
    let first = arrivals.recv().await.expect("first packet");
    let _ = first;
    rtsp_runtime::sleep_until_pacing(deadline).await;
    let at = rtsp_runtime::pacing_now();
    assert!(at >= deadline, "the wait ended at the deadline");
    client
        .pump_interleaved_paced(0, &mut pacer, at)
        .await
        .expect("pump after wait");
    let _ = tokio::time::timeout(Duration::from_millis(100), arrivals.recv()).await;
}

#[tokio::test(start_paused = true)]
async fn a_pump_cancelled_during_its_flush_neither_duplicates_nor_loses_a_packet() {
    let (mut client, open, mut arrivals) = gated().await;
    let mut pacer = pacer();
    let now = rtsp_runtime::pacing_now();
    client
        .queue_interleaved_paced(&mut pacer, (0..3).map(rtp).collect(), 0, now)
        .expect("queued");
    open.store(false, std::sync::atomic::Ordering::SeqCst);
    let all_due = now.checked_add(Duration::from_secs(1)).expect("fits");
    let cancelled = tokio::time::timeout(
        Duration::from_millis(10),
        client.pump_interleaved_paced(0, &mut pacer, all_due),
    )
    .await;
    assert!(
        cancelled.is_err(),
        "the flush pends and the pump is cancelled"
    );
    open.store(true, std::sync::atomic::Ordering::SeqCst);
    client
        .queue_interleaved_paced(
            &mut pacer,
            (3..5).map(rtp).collect(),
            1_500,
            rtsp_runtime::pacing_now(),
        )
        .expect("queued after the cancel");
    tokio::time::timeout(Duration::from_secs(1), drive(&mut client, &mut pacer))
        .await
        .expect("drains");
    let seqs: Vec<u16> = received(&mut arrivals)
        .await
        .iter()
        .filter(|frame| frame.channel == 0)
        .map(|frame| frame.seq)
        .collect();
    assert_eq!(seqs, vec![0, 1, 2, 3, 4], "no duplicate, no loss");
}

#[tokio::test(start_paused = true)]
async fn sixty_fps_frames_of_twenty_packets_leave_one_step_apart_on_the_wire() {
    // Every frame after the first is pushed ahead of its due time (odd frames
    // 5 ms, even ones 2 ms, more than the 1 ms timer granularity), while the
    // previous frame is still being paced: the previous frame keeps its own
    // step and is never flushed by the push.
    const FRAMES: u16 = 120;
    const PACKETS: u16 = 20;
    let (mut client, mut arrivals) = connected().await;
    let mut pacer = pacer();
    let interval_ns = 1_000_000_000u64 / 60;
    let start = tokio::time::Instant::now();
    for frame in 0..FRAMES {
        let ahead = match frame {
            0 => Duration::ZERO,
            odd if odd % 2 == 1 => Duration::from_millis(5),
            _ => Duration::from_millis(2),
        };
        let push_at = start + Duration::from_nanos(u64::from(frame) * interval_ns) - ahead;
        loop {
            let deadline = client
                .pump_interleaved_paced(0, &mut pacer, rtsp_runtime::pacing_now())
                .await
                .expect("pump");
            let now = tokio::time::Instant::now();
            if now >= push_at {
                break;
            }
            let wake = deadline.map_or(push_at, |deadline| {
                push_at.min(now + deadline.saturating_duration_since(rtsp_runtime::pacing_now()))
            });
            tokio::time::sleep_until(wake).await;
        }
        let packets = (0..PACKETS).map(|k| rtp(frame * PACKETS + k)).collect();
        client
            .queue_interleaved_paced(
                &mut pacer,
                packets,
                u32::from(frame) * 1_500,
                rtsp_runtime::pacing_now(),
            )
            .expect("queued");
    }
    tokio::time::timeout(Duration::from_secs(1), drive(&mut client, &mut pacer))
        .await
        .expect("the tail drains");
    let frames = received(&mut arrivals).await;
    assert_eq!(frames.len(), usize::from(FRAMES * PACKETS));
    let origin = frames[0].at;
    let step_ns = interval_ns / u64::from(PACKETS - 1);
    for (index, frame) in frames.iter().enumerate() {
        assert_eq!(usize::from(frame.seq), index, "in order");
        let n = u64::from(frame.seq / PACKETS);
        let k = u64::from(frame.seq % PACKETS);
        let expected = origin + Duration::from_nanos(n * 1_000_000_000 / 60 + k * step_ns);
        let error = if frame.at > expected {
            frame.at - expected
        } else {
            expected - frame.at
        };
        assert!(
            error <= Duration::from_millis(1),
            "frame {n} packet {k}: on the wire {error:?} off its step"
        );
    }
    assert_eq!(pacer.stats().reanchors, 0);
}

#[tokio::test(start_paused = true)]
async fn rtcp_sender_reports_keep_flowing_while_a_long_frame_is_paced() {
    const PACKETS: u16 = 101;
    const REPORT_EVERY: Duration = Duration::from_millis(100);
    let (mut client, mut arrivals) = connected().await;
    let mut pacer: RtpSendPacer<Vec<u8>, 90_000> = RtpSendPacer::new(
        PacerConfig::for_rtp_profile(Profile::Server),
        RtpSpreadConfig::for_profile(Profile::Server)
            .with_initial_interval(Duration::from_secs(1))
            .expect("a one-second frame")
            .with_max_hold(Duration::from_secs(2))
            .expect("a hold past the frame"),
    )
    .expect("valid pacing config");
    let start = tokio::time::Instant::now();
    client
        .queue_interleaved_paced(
            &mut pacer,
            (0..PACKETS).map(rtp).collect(),
            0,
            rtsp_runtime::pacing_now(),
        )
        .expect("queued");
    let mut next_report = start;
    let mut reports = 0u16;
    loop {
        let deadline = client
            .pump_interleaved_paced(0, &mut pacer, rtsp_runtime::pacing_now())
            .await
            .expect("pump");
        let now = tokio::time::Instant::now();
        if now >= next_report {
            client
                .send_interleaved(1, &rtp(reports))
                .await
                .expect("sender report");
            reports += 1;
            next_report += REPORT_EVERY;
        }
        let Some(deadline) = deadline else {
            break;
        };
        let wake =
            next_report.min(now + deadline.saturating_duration_since(rtsp_runtime::pacing_now()));
        tokio::time::sleep_until(wake).await;
    }
    let frames = received(&mut arrivals).await;
    let media: Vec<&Received> = frames.iter().filter(|frame| frame.channel == 0).collect();
    assert_eq!(media.len(), usize::from(PACKETS));
    let first = media[0].at;
    let last = media[media.len() - 1].at;
    assert!(
        last - first >= Duration::from_millis(999),
        "the frame spans its second"
    );
    let during: Vec<&Received> = frames
        .iter()
        .filter(|frame| frame.channel == 1 && frame.at > first && frame.at < last)
        .collect();
    assert!(
        during.len() >= 9,
        "sender reports during the frame: {}",
        during.len()
    );
    for report in &during {
        let since = report.at - start;
        let offset = since.as_nanos() % REPORT_EVERY.as_nanos();
        assert!(
            offset <= Duration::from_millis(1).as_nanos(),
            "report {} sent {since:?} after start, not on its 100 ms tick",
            report.seq
        );
    }
}
