#![no_main]

use broadcast_core::{Parse, Serialize};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Every RFC 3550 §6 packet type has independent buffer-slicing logic
    // (sender-info length, report-block count, SDES chunk/item walking, BYE
    // reason length, APP data), plus the dispatch enum and the compound
    // packet's multi-packet framing loop.
    if let Ok(packet) = rtp_packet::rtcp::RtcpPacket::parse(data) {
        let bytes = packet.try_to_bytes().unwrap();
        assert_eq!(rtp_packet::rtcp::RtcpPacket::parse(&bytes).unwrap(), packet);
    }
    let _ = rtp_packet::rtcp::SenderReport::parse(data);
    let _ = rtp_packet::rtcp::ReceiverReport::parse(data);
    let _ = rtp_packet::rtcp::SourceDescription::parse(data);
    let _ = rtp_packet::rtcp::Bye::parse(data);
    let _ = rtp_packet::rtcp::App::parse(data);
    if let Ok(parsed) = rtp_packet::rtcp::CompoundPacket::parse_lenient(data) {
        assert_eq!(
            parsed.compound.try_to_bytes().unwrap(),
            data,
            "lenient compound round-trip mismatch"
        );
    }
    let _ = rtp_packet::rtcp::CompoundPacket::parse_strict(data);
    let _ = rtp_packet::rtcp::CommonHeader::parse(data);
    if let Ok(nack) = rtp_packet::rtcp::GenericNack::parse(data) {
        let bytes = nack.try_to_bytes().unwrap();
        assert_eq!(rtp_packet::rtcp::GenericNack::parse(&bytes).unwrap(), nack);
    }
    if let Ok(pli) = rtp_packet::rtcp::PictureLossIndication::parse(data) {
        let bytes = pli.try_to_bytes().unwrap();
        assert_eq!(
            rtp_packet::rtcp::PictureLossIndication::parse(&bytes).unwrap(),
            pli
        );
    }
    let _ = rtp_packet::rtcp::PayloadFeedback::parse(data);
});
