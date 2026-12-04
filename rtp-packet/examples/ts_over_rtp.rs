//! Send MPEG-2 TS over RTP and read it back (RFC 2250 §2, payload type 33).
//!
//! [`mp2t::Packetiser`] packs whole 188-byte TS packets into RTP packets
//! (seven per packet, the usual Ethernet fit) under one SSRC with consecutive
//! sequence numbers. On the receiving side [`mp2t::ts_payload`] finds the TS
//! bytes inside each datagram and [`mp2t::is_aligned_ts`] checks they start on
//! a sync byte.
//!
//! Run with `cargo run -p rtp-packet --example ts_over_rtp`.

use rtp_packet::payload::mp2t::{self, Packetiser, SyncCheck};

const TS_PACKET: usize = 188;
const PACKETS_PER_DATAGRAM: usize = 7;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let capture = test_fixtures::read("ts/h264-aac.ts");
    let ts = &capture[..TS_PACKET * PACKETS_PER_DATAGRAM * 4];
    let mut packetiser = Packetiser::new(0x5EED_0001, 1000);
    let mut datagrams = Vec::new();
    for (i, run) in ts.chunks(TS_PACKET * PACKETS_PER_DATAGRAM).enumerate() {
        datagrams.extend(packetiser.packetise(run, 90_000 * i as u32)?);
    }
    println!(
        "{} RTP packets, next sequence {}, SDP {}",
        datagrams.len(),
        packetiser.next_seq(),
        mp2t::rtpmap()
    );

    let mut received = Vec::new();
    for datagram in &datagrams {
        let (offset, len) =
            mp2t::ts_payload(datagram, SyncCheck::Every).ok_or("not an RTP TS datagram")?;
        received.extend_from_slice(&datagram[offset..offset + len]);
    }
    println!(
        "{} TS bytes back, aligned: {}",
        received.len(),
        mp2t::is_aligned_ts(&received, SyncCheck::Every)
    );
    if received != ts {
        return Err("the TS bytes did not come back unchanged".into());
    }
    Ok(())
}
