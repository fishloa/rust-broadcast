//! #5332: the WHIP ingest asks its publisher for a keyframe with a Picture
//! Loss Indication (RFC 4585 §6.3.1) over the loopback peer stack: no keyframe
//! at first -> a PLI at once, SRTCP-decrypted and parsed, sender and media
//! SSRC right; keyframes every second -> none; a lost frame -> one; a flood of
//! losses -> a bounded number; an offer without `nack pli` -> none.

use std::time::Duration;

use crate::seam_tests::webrtc_hostile_peers::{Peer, real_video};
use rtp_packet::Ssrc;

const SSRC: u32 = 0x5332_0001;
/// An H.264 non-IDR slice (NAL type 1).
const NON_IDR_SLICE: [u8; 8] = [0x41, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07];
/// An H.264 IDR slice (NAL type 5).
const IDR_SLICE: [u8; 8] = [0x65, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07];
const RTCP_FB_PLI: &str = "a=rtcp-fb:96 nack pli\r\n";

async fn whip_route() -> (
    std::net::SocketAddr,
    crate::source::whip::WhipRouteShared,
    tokio_util::sync::CancellationToken,
) {
    crate::source::whip::serve_for_test_with_read_load().await
}

/// Packetise `sample` of `spec` as RTP and send it on `peer`, advancing
/// `seq`; the packet is sent as a keyframe's packetisation of a sync sample
/// (SPS/PPS in a leading STAP-A).
async fn send_sample(
    peer: &mut Peer,
    spec: &transmux::pipeline::TrackSpec,
    sample: &transmux::pipeline::Sample,
    timestamp: u32,
    seq: &mut u16,
) {
    let packets =
        transmux::packetise_video_sample(spec, sample, 1200, 96, SSRC, sample.flags.is_sync)
            .expect("packetise");
    for packet in packets {
        let mut header = packet.header.to_vec();
        header[2..4].copy_from_slice(&seq.to_be_bytes());
        header[4..8].copy_from_slice(&timestamp.to_be_bytes());
        header[8..12].copy_from_slice(&SSRC.to_be_bytes());
        peer.send_rtp_header(&header, &packet.payload).await;
        *seq = seq.wrapping_add(1);
    }
}

/// Drive the peer's receive side for `how_long`.
async fn pump(peer: &mut Peer, how_long: Duration) {
    let until = tokio::time::Instant::now() + how_long;
    while tokio::time::Instant::now() < until {
        peer.step().await;
    }
}

/// Wait until `peer` has decrypted at least `n` PLIs, or time runs out.
async fn wait_plis(peer: &mut Peer, n: usize, within: Duration) -> Vec<Ssrc> {
    let deadline = tokio::time::Instant::now() + within;
    while peer.pli_media_ssrcs().len() < n && tokio::time::Instant::now() < deadline {
        peer.step().await;
    }
    peer.pli_media_ssrcs()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_keyframe_gets_a_pli_with_the_publishers_media_ssrc() {
    let (addr, _shared, token) = whip_route().await;
    let mut peer = Peer::connect_with_rtcp_fb(addr, "/whip", RTCP_FB_PLI).await;
    peer.send_packet(0, 0, SSRC, &NON_IDR_SLICE).await;
    let plis = wait_plis(&mut peer, 1, Duration::from_secs(5)).await;
    assert_eq!(plis, vec![Ssrc::new(SSRC)]);
    let pli = peer
        .rtcp
        .iter()
        .flat_map(|compound| compound.packets.iter())
        .find_map(|packet| match packet {
            rtp_packet::rtcp::RtcpPacket::PayloadFeedback(
                rtp_packet::rtcp::PayloadFeedback::PictureLossIndication(pli),
            ) => Some(pli),
            _ => None,
        })
        .expect("a typed PLI");
    assert_eq!(pli.sender_ssrc.get(), 0x5748_4950);
    assert_eq!(pli.media_ssrc.get(), SSRC);
    token.cancel();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keyframes_every_second_get_no_pli() {
    let (addr, _shared, token) = whip_route().await;
    let (spec, samples) = real_video();
    let mut peer = Peer::connect_with_rtcp_fb(addr, "/whip", RTCP_FB_PLI).await;
    let mut seq = 0u16;
    let started = tokio::time::Instant::now();
    // A keyframe every 750 ms (inside the harness route's 1 s segment target:
    // the fixture flags a sync sample every 25 frames, paced 30 ms each), for
    // 3 s: no rule may ask.
    for lap in 0..4u32 {
        for (index, sample) in samples.iter().enumerate().take(25) {
            let ts = (lap * 25 + index as u32) * 3600;
            send_sample(&mut peer, &spec, sample, ts, &mut seq).await;
            pump(&mut peer, Duration::from_millis(30)).await;
        }
    }
    assert!(
        peer.pli_media_ssrcs().is_empty(),
        "{:?} at {:?} after start",
        peer.pli_media_ssrcs(),
        started.elapsed()
    );
    token.cancel();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_frame_gets_one_pli() {
    let (addr, _shared, token) = whip_route().await;
    let mut peer = Peer::connect_with_rtcp_fb(addr, "/whip", RTCP_FB_PLI).await;
    peer.send_packet(0, 0, SSRC, &IDR_SLICE).await;
    pump(&mut peer, Duration::from_millis(100)).await;
    assert!(peer.pli_media_ssrcs().is_empty());
    // Sequence number 1 is skipped, so the depacketiser sees the gap.
    peer.send_packet(2, 7200, SSRC, &NON_IDR_SLICE).await;
    let plis = wait_plis(&mut peer, 1, Duration::from_secs(5)).await;
    assert_eq!(plis, vec![Ssrc::new(SSRC)]);
    token.cancel();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flood_of_losses_is_bounded_by_the_spacing() {
    let (addr, _shared, token) = whip_route().await;
    let mut peer = Peer::connect_with_rtcp_fb(addr, "/whip", RTCP_FB_PLI).await;
    peer.send_packet(0, 0, SSRC, &IDR_SLICE).await;
    pump(&mut peer, Duration::from_millis(50)).await;
    let started = tokio::time::Instant::now();
    for i in 1..=100u16 {
        peer.send_packet(i.wrapping_mul(2), u32::from(i) * 3600, SSRC, &NON_IDR_SLICE)
            .await;
        pump(&mut peer, Duration::from_millis(5)).await;
    }
    pump(&mut peer, Duration::from_secs(1)).await;
    let plis = peer.pli_media_ssrcs().len();
    let waited = started.elapsed();
    let bound = waited.as_secs() as usize + 2;
    assert!(plis >= 1, "at least one PLI");
    assert!(plis <= bound, "{plis} PLIs in {waited:?}");
    token.cancel();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pli_is_never_sent_when_the_offer_did_not_offer_it() {
    let (addr, _shared, token) = whip_route().await;
    let mut peer = Peer::connect(addr, "/whip").await;
    peer.send_packet(0, 0, SSRC, &NON_IDR_SLICE).await;
    pump(&mut peer, Duration::from_secs(2)).await;
    assert!(
        peer.pli_media_ssrcs().is_empty(),
        "no PLI without negotiation"
    );
    token.cancel();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_publisher_that_changed_its_ssrc_is_asked_for_the_new_one_only() {
    let (addr, _shared, token) = whip_route().await;
    let mut peer = Peer::connect_with_rtcp_fb(addr, "/whip", RTCP_FB_PLI).await;
    let started = tokio::time::Instant::now();
    for i in 0..60u16 {
        peer.send_packet(
            i,
            u32::from(i) * 3600,
            SSRC + u32::from(i % 6),
            &NON_IDR_SLICE,
        )
        .await;
        pump(&mut peer, Duration::from_millis(5)).await;
    }
    pump(&mut peer, Duration::from_secs(3)).await;
    let plis = peer.pli_media_ssrcs();
    let waited = started.elapsed();
    let bound = waited.as_secs() as usize + 2;
    assert!(!plis.is_empty(), "at least one PLI");
    assert!(
        plis.len() <= bound,
        "{} PLIs in {waited:?}: {plis:?}",
        plis.len()
    );
    assert_eq!(plis.last(), Some(&Ssrc::new(SSRC + 5)), "{plis:?}");
    token.cancel();
}
