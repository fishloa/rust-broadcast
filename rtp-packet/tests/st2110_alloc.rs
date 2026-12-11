//! ST 2110-20 `depacketise` holds a picture as its octets arrive: a stream
//! that alternates timestamps on every packet (review of #4540) costs the
//! octets received, not a zeroed full picture per packet.

use broadcast_core::Serialize;
use rtp_packet::payload::st2110_20::{
    DepacketiseLimits, Depth, Sampling, Scan, SrdSegment, VideoFormat, VideoPayload, depacketise,
};
use rtp_packet::{RtpPacket, SeqNo, Ssrc};
use test_alloc::ProcessPeak;

#[global_allocator]
static ALLOC: ProcessPeak = ProcessPeak::new();

const PACKETS: u16 = 64;

#[test]
fn alternating_timestamps_hold_only_what_arrived() {
    let format =
        VideoFormat::new(Sampling::Rgb, Depth::Bits8, 1024, 1024, Scan::Progressive).unwrap();
    let row = [1u8; 3];
    let payload = VideoPayload::new(0, vec![SrdSegment::new(false, 0, 0, &row)])
        .try_to_bytes()
        .unwrap();
    let packets: Vec<Vec<u8>> = (0..PACKETS)
        .map(|n| {
            RtpPacket {
                marker: false,
                payload_type: 96,
                sequence_number: SeqNo::new(n),
                timestamp: u32::from(n % 2),
                ssrc: Ssrc::new(7),
                csrc: vec![],
                extension: None,
                padding: None,
                payload: &payload,
            }
            .try_to_bytes()
            .unwrap()
        })
        .collect();
    let limits = DepacketiseLimits::for_profile(broadcast_core::Profile::Embedded);
    let (peak, out) = ALLOC.peak_during(|| depacketise(&format, &limits, &packets).unwrap());
    assert!(out.units.is_empty());
    assert_eq!(out.damage.len(), usize::from(PACKETS));
    assert!(peak < format.picture_octets(false), "peak {peak}");
}
