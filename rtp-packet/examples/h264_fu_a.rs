//! Carry one H.264 access unit over RTP and read it back (RFC 6184).
//!
//! The parameter sets go out as one STAP-A aggregate ([`h264::stap_a`]); the
//! IDR slice is larger than the packet budget, so [`h264::fu_a`] splits it into
//! FU-A fragments. Each payload is wrapped in an [`RtpPacket`] sharing one
//! timestamp, the marker set on the last. [`h264::reassemble`] turns the
//! packets back into the access unit's NAL units.
//!
//! Run with `cargo run -p rtp-packet --example h264_fu_a`.

use broadcast_core::Serialize;
use rtp_packet::payload::h264;
use rtp_packet::{RtpPacket, SeqNo, Ssrc};

const PAYLOAD_TYPE: u8 = 96;
const BUDGET: usize = 500;
const TIMESTAMP: u32 = 90_000;

fn packet(seq: u16, marker: bool, payload: &[u8]) -> Result<Vec<u8>, rtp_packet::Error> {
    let rtp = RtpPacket {
        marker,
        payload_type: PAYLOAD_TYPE,
        sequence_number: SeqNo::new(seq),
        timestamp: TIMESTAMP,
        ssrc: Ssrc::new(0x1234_5678),
        csrc: Vec::new(),
        extension: None,
        padding: None,
        payload,
    };
    let mut bytes = vec![0u8; rtp.serialized_len()];
    rtp.serialize_into(&mut bytes)?;
    Ok(bytes)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let sps = vec![0x67, 0x42, 0xC0, 0x1E, 0xDA, 0x02, 0x80];
    let pps = vec![0x68, 0xCE, 0x3C, 0x80];
    let mut idr = vec![0x65];
    idr.extend((0..1800u32).map(|i| (i % 251) as u8));

    let mut payloads = vec![h264::stap_a(&[&sps, &pps])?];
    for fragment in h264::fu_a(&idr, BUDGET)? {
        let mut payload = vec![fragment.indicator, fragment.header];
        payload.extend_from_slice(&idr[fragment.range.clone()]);
        payloads.push(payload);
    }
    let last = payloads.len() - 1;
    let packets = payloads
        .iter()
        .enumerate()
        .map(|(i, payload)| packet(i as u16, i == last, payload))
        .collect::<Result<Vec<_>, _>>()?;
    println!("1 STAP-A and {} FU-A packets", packets.len() - 1);

    let units = h264::reassemble(&packets)?;
    let unit = units.first().ok_or("no access unit came back")?;
    println!(
        "{} access unit, {} NAL units, IDR: {}",
        units.len(),
        unit.nals.len(),
        unit.is_sync
    );
    if unit.nals != [sps, pps, idr] {
        return Err("the NAL units did not come back intact".into());
    }
    Ok(())
}
