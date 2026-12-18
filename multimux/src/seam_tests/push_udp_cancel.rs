//! Issue #5018: a flush cancelled (or timed out) while the pacer waits for the
//! next datagram must not lose the queued message and must leave no RTP
//! sequence gap: the egress peeks the front message, sends it, and only then
//! pops; the transport packetises each datagram after its wait.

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

/// Empty receiver polls in a row that mean "nothing more arrived".
const IDLE_POLLS: usize = 2_000;

/// The samples `PushTransportEgress::send` admits, in decode-time order from
/// the first video sync sample.
fn admitted_samples(
    media: &test_harness::collect::Collected,
) -> Vec<(broadcast_core::ids::TrackId, Sample)> {
    let mut items = Vec::new();
    for track in &media.tracks {
        for sample in &track.samples {
            let dts = i128::from(sample.timing.and_then(|t| t.dts()).unwrap_or(0));
            items.push((
                dts * 90_000 / i128::from(track.spec.timescale.get()),
                track.spec.track_id,
                sample.clone(),
            ));
        }
    }
    items.sort_by_key(|(clock, track, _)| (*clock, *track));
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

/// One RTP push of `samples` to a loopback receiver, with an optional cancel
/// injected into the flush of the second batch. Returns every datagram
/// (sequence number and payload) the receiver saw.
async fn push_and_collect(
    specs: &[TrackSpec],
    samples: Vec<(broadcast_core::ids::TrackId, Sample)>,
    cancel_second_flush: bool,
) -> Vec<(u16, Vec<u8>)> {
    let mut pair = test_fixtures::process::free_udp_port_pair();
    let data = pair.take_data().expect("the bound data socket");
    let rtcp_reserved = pair.take_rtcp().expect("the bound RTCP socket");
    let socket = UdpSocket::from_std(data).expect("tokio socket");
    let addr = socket.local_addr().expect("local addr");
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(4096);
    tokio::spawn(async move {
        let _rtcp_reserved = rtcp_reserved;
        let mut buf = vec![0u8; 65_536];
        loop {
            match socket.recv_from(&mut buf).await {
                Ok((n, _)) => {
                    let datagram = buf[..n].to_vec();
                    if RtpPacket::parse(&datagram).is_ok_and(|p| p.payload_type == PAYLOAD_TYPE)
                        && tx.send(datagram).await.is_err()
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
        egress.negotiate(specs),
        NegotiationOutcome::Accepted(_)
    ));
    let selected = egress.selected_tracks().to_vec();
    egress
        .transport_mut()
        .setup(&selected)
        .await
        .expect("setup");

    let mut iter = samples.into_iter();
    let mut batch = |egress: &mut PushTransportEgress<UdpTransport>, n: usize| -> bool {
        let mut any = false;
        for _ in 0..n {
            if let Some((track, sample)) = iter.next() {
                egress
                    .send(&SampleCursorItem::Timed {
                        track_id: track,
                        sample,
                    })
                    .expect("send");
                any = true;
            }
        }
        any
    };

    let cancel = tokio_util::sync::CancellationToken::new();
    // Batches of samples queue messages; each batch leaves one flush later,
    // which drains what the muxer has ready (its decode-order interleave
    // keeps the rest until the stream is finished).
    let mut batches = 0usize;
    while batch(&mut egress, 3) {
        batches += 1;
        if cancel_second_flush && batches == 2 {
            // Cancel while the flush is waiting for the pacer: the message is
            // still queued (and the transport resumes it) when the next
            // flush runs.
            let token = cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(5)).await;
                token.cancel();
            });
            let outcome = egress
                .flush_transmit_bounded(&cancel, PUSH_FLUSH_TIMEOUT)
                .await;
            assert!(
                matches!(outcome, FlushOutcome::Cancelled),
                "the flush must be cut off by the cancellation while the pacer waits: {outcome:?}"
            );
        }
        egress.flush_transmit().await.expect("flush");
    }
    egress.finish().expect("finish the muxer");
    egress.flush_transmit().await.expect("flush the tail");
    egress.transport_mut().close();

    // Drain without a timer: under a paused clock a timeout can fire before
    // the socket's readiness reaches the receiver task.
    let mut datagrams = Vec::new();
    let mut idle = 0usize;
    while idle < IDLE_POLLS {
        match rx.try_recv() {
            Ok(datagram) => {
                datagrams.push(datagram);
                idle = 0;
            }
            Err(mpsc::error::TryRecvError::Empty) => {
                idle += 1;
                tokio::task::yield_now().await;
            }
            Err(mpsc::error::TryRecvError::Disconnected) => break,
        }
    }
    datagrams
        .iter()
        .map(|datagram| {
            let packet = RtpPacket::parse(datagram).expect("RTP packet");
            (packet.sequence_number.get(), packet.payload.to_vec())
        })
        .collect()
}

/// A cancel or timeout while the paced flush waits keeps the queued message
/// in the egress, and the next write sends every RTP datagram in one gapless
/// sequence: the stream is byte-identical to an uncancelled run.
#[tokio::test(start_paused = true)]
async fn a_cancel_mid_wait_keeps_the_message_and_the_rtp_sequence_gapless() {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let media = test_harness::collect::media_from_ts(&ts).expect("demux h264-aac.ts");
    let specs: Vec<TrackSpec> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let samples = admitted_samples(&media);

    let control = push_and_collect(&specs, samples.clone(), false).await;
    let cancelled = push_and_collect(&specs, samples, true).await;
    assert!(control.len() > 2, "datagrams were sent");
    assert_eq!(
        cancelled.len(),
        control.len(),
        "the cancelled flush must not drop a message (got {} datagrams, control {} )",
        cancelled.len(),
        control.len()
    );
    for (index, ((seq, payload), (control_seq, control_payload))) in
        cancelled.iter().zip(&control).enumerate()
    {
        let _ = control_seq;
        assert_eq!(payload, control_payload, "datagram {index} payload differs");
        if index > 0 {
            assert_eq!(
                *seq,
                cancelled[index - 1].0.wrapping_add(1),
                "gapless RTP sequence numbers at datagram {index}"
            );
        }
    }
}
