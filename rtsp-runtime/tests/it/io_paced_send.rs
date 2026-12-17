//! Interleaved RTP send pacing in the tokio adapter, under paused tokio time
//! (issue #5019): frames are queued without blocking, packets leave at the
//! pacer's deadlines on the current monotonic time base (never the process
//! epoch plus a wait), and an empty frame is refused rather than hanging.
#![cfg(feature = "tokio")]

use core::time::Duration;

use broadcast_core::Profile;
use broadcast_core::stage::Instant;
use buffering_runtime::pacer::{PacerConfig, RtpSendPacer, RtpSpreadConfig};
use rtsp_runtime::AsyncRtspClient;

fn pacer() -> RtpSendPacer<Vec<u8>, 90_000> {
    RtpSendPacer::new(
        PacerConfig::for_profile(Profile::Server),
        RtpSpreadConfig::for_profile(Profile::Server)
            .with_initial_interval(Duration::from_nanos(1_000_000_000 / 60))
            .expect("60 fps initial interval"),
    )
    .expect("valid pacing config")
}

/// A connected loopback client paired with a server task that reads every
/// interleaved frame and counts them on a channel.
async fn connected() -> (
    AsyncRtspClient<tokio::io::DuplexStream>,
    tokio::sync::mpsc::UnboundedReceiver<Instant>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};
    let (client_io, mut server_io) = duplex(64 * 1024);
    let client = AsyncRtspClient::from_stream(client_io, crate::support::io_config());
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
                    let _ = tx.send(Instant::from_micros(0));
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
    (client, rx)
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
    let events = tokio::time::timeout(
        Duration::from_secs(1),
        client.send_interleaved_paced(0, &mut pacer, packets, 0, now),
    )
    .await
    .expect("a send made 10 s after start completes")
    .expect("paced send completes");
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, buffering_runtime::pacer::RtpPacingEvent::Late { .. })),
        "an on-time first frame is never late: {events:?}"
    );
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
    let mut last_frame_elapsed = Duration::ZERO;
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
        let deadline = client
            .pump_interleaved_paced(0, &mut pacer, now)
            .await
            .expect("pump");
        // The producer never waits for a whole frame: the next deadline it is
        // told to sleep to is within one frame of now.
        if let Some(deadline) = deadline {
            let wait = deadline.saturating_duration_since(now);
            assert!(
                wait <= Duration::from_nanos(1_000_000_000 / 60),
                "frame {step}: the pump asks to wait {wait:?}"
            );
            tokio::time::sleep_until(tokio::time::Instant::now() + wait).await;
            let at = rtsp_runtime::pacing_now();
            client
                .pump_interleaved_paced(0, &mut pacer, at)
                .await
                .expect("pump after wait");
        }
        last_frame_elapsed = start.elapsed();
    }
    assert!(
        worst_late <= Duration::from_nanos(1_000_000_000 / 60),
        "worst lateness {worst_late:?}"
    );
    let pacer_lag = last_frame_elapsed.saturating_sub(Duration::from_secs(10));
    println!("LAG {pacer_lag:?} elapsed {last_frame_elapsed:?}");
    assert!(
        pacer_lag <= Duration::from_nanos(1_000_000_000 / 60),
        "10 s of 60 fps stays within one frame: {last_frame_elapsed:?}"
    );
    while pacer.queued() > 0 {
        let Some(deadline) = pacer.next_deadline() else {
            break;
        };
        let wait = deadline.saturating_duration_since(rtsp_runtime::pacing_now());
        tokio::time::sleep_until(tokio::time::Instant::now() + wait).await;
        let at = rtsp_runtime::pacing_now();
        client
            .pump_interleaved_paced(0, &mut pacer, at)
            .await
            .expect("final pump");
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
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        client.send_interleaved_paced(0, &mut pacer, Vec::<Vec<u8>>::new(), 0, now),
    )
    .await
    .expect("an empty frame returns at once, never hangs");
    assert!(
        matches!(result, Err(rtsp_runtime::Error::Pacing(_))),
        "{result:?}"
    );
    assert_eq!(pacer.queued(), 0, "nothing queued by an empty frame");
}
