//! Carry one H.265 access unit over RTP and read it back (RFC 7798).
//!
//! The VPS, SPS and PPS go out as one aggregation packet ([`h265::ap`]); the
//! IRAP slice is larger than the packet budget, so [`h265::fu`] splits it into
//! FU fragments (RFC 7798 §4.4.3). Each payload is wrapped in an [`RtpPacket`]
//! sharing one timestamp, the marker set on the last. [`h265::reassemble`]
//! turns the packets back into the access unit's NAL units.
//!
//! Run with `cargo run -p rtp-packet --example h265_fu`.

use broadcast_core::Serialize;
use rtp_packet::payload::h265;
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
    let vps = vec![0x40, 0x01, 0x0C, 0x01, 0xFF, 0xFF];
    let sps = vec![0x42, 0x01, 0x01, 0x01, 0x60, 0x00];
    let pps = vec![0x44, 0x01, 0xC1, 0x72, 0xB4, 0x62, 0x40];
    let mut idr = vec![0x28, 0x01];
    idr.extend((0..1800u32).map(|i| (i % 251) as u8));

    let aggregate = h265::ap(
        &[
            h265::AggregationUnit::new(vps.clone()),
            h265::AggregationUnit::new(sps.clone()),
            h265::AggregationUnit::new(pps.clone()),
        ],
        None,
    )?;
    let mut payloads = vec![aggregate];
    for fragment in h265::fu(&idr, BUDGET)? {
        payloads.push(h265::fu_payload(&idr, &fragment, None)?);
    }
    let last = payloads.len() - 1;
    let packets = payloads
        .iter()
        .enumerate()
        .map(|(i, payload)| packet(i as u16, i == last, payload))
        .collect::<Result<Vec<_>, _>>()?;
    println!("1 AP and {} FU packets", packets.len() - 1);

    let units = h265::reassemble(&packets)?;
    let unit = units.first().ok_or("no access unit came back")?;
    println!(
        "{} access unit, {} NAL units, IRAP: {}",
        units.len(),
        unit.nals.len(),
        unit.is_sync
    );
    if unit.nals != [vps, sps, pps, idr] {
        return Err("the NAL units did not come back intact".into());
    }
    Ok(())
}
