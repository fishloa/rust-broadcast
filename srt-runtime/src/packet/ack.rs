//! ACK (Acknowledgment) control packet — `draft-sharabayko-srt-01` §3.2.4,
//! Figure 13.
//!
//! Three variants share the same header shape and differ only in how much of
//! the CIF is present, distinguished by CIF length on the wire:
//!
//! - **Full** (28-byte CIF): all seven fields, sent every 10 ms.
//! - **Small** (16-byte CIF): fields up to and including Available Buffer
//!   Size.
//! - **Light** (4-byte CIF): only Last Acknowledged Packet Sequence Number.

use super::number::{AckNumber, SeqNo, SocketId, SrtTimestamp};
use super::{Error, Result, put_be32};

/// CIF length, in bytes, of a Full ACK (§3.2.4).
pub const ACK_CIF_LEN_FULL: usize = 28;
/// CIF length, in bytes, of a Small ACK (§3.2.4).
pub const ACK_CIF_LEN_SMALL: usize = 16;
/// CIF length, in bytes, of a Light ACK (§3.2.4).
pub const ACK_CIF_LEN_LIGHT: usize = 4;

/// Byte offsets of the ACK CIF fields, in the Full/Small order of
/// §3.2.4 Figure 13.
const CIF_RTT_OFFSET: usize = 4;
const CIF_RTT_VAR_OFFSET: usize = 8;
const CIF_AVAIL_BUF_OFFSET: usize = 12;
const CIF_PKT_RECV_RATE_OFFSET: usize = 16;
const CIF_EST_LINK_CAPACITY_OFFSET: usize = 20;
const CIF_RECV_RATE_OFFSET: usize = 24;

/// The ACK Control Information Field — its shape (Full/Small/Light) is
/// selected by which fields are present on the wire (§3.2.4). Data-carrying
/// ADT: see [`AckPacket`] for the label convention rationale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum AckCif {
    /// Full ACK — all seven CIF fields.
    Full {
        /// Last Acknowledged Packet Sequence Number.
        last_ack_seq: SeqNo,
        /// RTT estimate, in microseconds.
        rtt_us: u32,
        /// RTT variance, in microseconds.
        rtt_var_us: u32,
        /// Available receiver buffer size, in packets.
        avail_buf_size: u32,
        /// Packets receiving rate, in packets per second.
        pkt_recv_rate: u32,
        /// Estimated link capacity, in packets per second.
        est_link_capacity: u32,
        /// Estimated receiving rate, in bytes per second.
        recv_rate_bps: u32,
    },
    /// Small ACK — fields up to and including Available Buffer Size.
    Small {
        /// Last Acknowledged Packet Sequence Number.
        last_ack_seq: SeqNo,
        /// RTT estimate, in microseconds.
        rtt_us: u32,
        /// RTT variance, in microseconds.
        rtt_var_us: u32,
        /// Available receiver buffer size, in packets.
        avail_buf_size: u32,
    },
    /// Light ACK — only Last Acknowledged Packet Sequence Number.
    Light {
        /// Last Acknowledged Packet Sequence Number.
        last_ack_seq: SeqNo,
    },
}

/// ACK control packet (§3.2.4, Figure 13). `ack_number` occupies the header
/// `Type-specific Information` word ("the sequential number of the full
/// acknowledgment packet starting from 1") in full — a 32-bit
/// [`AckNumber`]; per §3.2.4 it "should be set to 0" for Small/Light ACKs,
/// but is stored and round-tripped verbatim regardless of variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct AckPacket {
    /// Acknowledgement Number (§3.2.4, Figure 13).
    pub ack_number: AckNumber,
    /// Timestamp (§3).
    pub timestamp: SrtTimestamp,
    /// Destination Socket ID (§3).
    pub dest_socket_id: SocketId,
    /// The CIF, shaped per variant.
    pub cif: AckCif,
}

impl AckPacket {
    pub(crate) fn parse_cif(
        ack_number: u32,
        timestamp: SrtTimestamp,
        dest_socket_id: SocketId,
        cif: &[u8],
    ) -> Result<Self> {
        let parsed = match cif.len() {
            ACK_CIF_LEN_FULL => AckCif::Full {
                last_ack_seq: SeqNo::from_wire_masked(
                    broadcast_core::wire::Reader::at(cif, 0).u32("last_ack_seq")?,
                ),
                rtt_us: broadcast_core::wire::Reader::at(cif, CIF_RTT_OFFSET).u32("rtt_us")?,
                rtt_var_us: broadcast_core::wire::Reader::at(cif, CIF_RTT_VAR_OFFSET)
                    .u32("rtt_var_us")?,
                avail_buf_size: broadcast_core::wire::Reader::at(cif, CIF_AVAIL_BUF_OFFSET)
                    .u32("avail_buf_size")?,
                pkt_recv_rate: broadcast_core::wire::Reader::at(cif, CIF_PKT_RECV_RATE_OFFSET)
                    .u32("pkt_recv_rate")?,
                est_link_capacity: broadcast_core::wire::Reader::at(
                    cif,
                    CIF_EST_LINK_CAPACITY_OFFSET,
                )
                .u32("est_link_capacity")?,
                recv_rate_bps: broadcast_core::wire::Reader::at(cif, CIF_RECV_RATE_OFFSET)
                    .u32("recv_rate_bps")?,
            },
            ACK_CIF_LEN_SMALL => AckCif::Small {
                last_ack_seq: SeqNo::from_wire_masked(
                    broadcast_core::wire::Reader::at(cif, 0).u32("last_ack_seq")?,
                ),
                rtt_us: broadcast_core::wire::Reader::at(cif, CIF_RTT_OFFSET).u32("rtt_us")?,
                rtt_var_us: broadcast_core::wire::Reader::at(cif, CIF_RTT_VAR_OFFSET)
                    .u32("rtt_var_us")?,
                avail_buf_size: broadcast_core::wire::Reader::at(cif, CIF_AVAIL_BUF_OFFSET)
                    .u32("avail_buf_size")?,
            },
            ACK_CIF_LEN_LIGHT => AckCif::Light {
                last_ack_seq: SeqNo::from_wire_masked(
                    broadcast_core::wire::Reader::at(cif, 0).u32("last_ack_seq")?,
                ),
            },
            other => return Err(Error::InvalidAckLength { len: other }),
        };
        Ok(AckPacket {
            ack_number: AckNumber::from_wire(ack_number),
            timestamp,
            dest_socket_id,
            cif: parsed,
        })
    }

    pub(crate) fn cif_len(&self) -> usize {
        match self.cif {
            AckCif::Full { .. } => ACK_CIF_LEN_FULL,
            AckCif::Small { .. } => ACK_CIF_LEN_SMALL,
            AckCif::Light { .. } => ACK_CIF_LEN_LIGHT,
        }
    }

    pub(crate) fn write_cif(&self, buf: &mut [u8]) -> Result<()> {
        match self.cif {
            AckCif::Full {
                last_ack_seq,
                rtt_us,
                rtt_var_us,
                avail_buf_size,
                pkt_recv_rate,
                est_link_capacity,
                recv_rate_bps,
            } => {
                put_be32(buf, 0, last_ack_seq.value());
                put_be32(buf, CIF_RTT_OFFSET, rtt_us);
                put_be32(buf, CIF_RTT_VAR_OFFSET, rtt_var_us);
                put_be32(buf, CIF_AVAIL_BUF_OFFSET, avail_buf_size);
                put_be32(buf, CIF_PKT_RECV_RATE_OFFSET, pkt_recv_rate);
                put_be32(buf, CIF_EST_LINK_CAPACITY_OFFSET, est_link_capacity);
                put_be32(buf, CIF_RECV_RATE_OFFSET, recv_rate_bps);
            }
            AckCif::Small {
                last_ack_seq,
                rtt_us,
                rtt_var_us,
                avail_buf_size,
            } => {
                put_be32(buf, 0, last_ack_seq.value());
                put_be32(buf, CIF_RTT_OFFSET, rtt_us);
                put_be32(buf, CIF_RTT_VAR_OFFSET, rtt_var_us);
                put_be32(buf, CIF_AVAIL_BUF_OFFSET, avail_buf_size);
            }
            AckCif::Light { last_ack_seq } => {
                put_be32(buf, 0, last_ack_seq.value());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::SrtPacket;
    use super::super::control::ControlPacket;
    use super::*;

    const FULL_CIF: AckCif = AckCif::Full {
        last_ack_seq: SeqNo::MAX,
        rtt_us: 2,
        rtt_var_us: 3,
        avail_buf_size: 4,
        pkt_recv_rate: 5,
        est_link_capacity: 6,
        recv_rate_bps: 7,
    };

    #[test]
    fn full_ack_round_trips_hand_computed_bytes() {
        let pkt = ControlPacket::Ack(AckPacket {
            ack_number: AckNumber::from_wire(42),
            timestamp: SrtTimestamp::from_wire(1000),
            dest_socket_id: SocketId::from_wire(2000),
            cif: AckCif::Full {
                last_ack_seq: SeqNo::from_wire_masked(1),
                rtt_us: 2,
                rtt_var_us: 3,
                avail_buf_size: 4,
                pkt_recv_rate: 5,
                est_link_capacity: 6,
                recv_rate_bps: 7,
            },
        });
        let mut buf = [0u8; 16 + 28];
        let n = pkt.serialize_into(&mut buf).unwrap();
        assert_eq!(n, 44);
        assert_eq!(buf[0], 0x80); // F=1
        assert_eq!(&buf[0..4], &(0x8002_0000u32).to_be_bytes()); // control type=2
        assert_eq!(&buf[4..8], &42u32.to_be_bytes());
        assert_eq!(&buf[16..20], &1u32.to_be_bytes());
        assert_eq!(&buf[40..44], &7u32.to_be_bytes());
        assert_eq!(ControlPacket::parse(&buf).unwrap(), pkt);
    }

    #[test]
    fn small_and_light_ack_round_trip() {
        for cif in [
            AckCif::Small {
                last_ack_seq: SeqNo::from_wire_masked(10),
                rtt_us: 20,
                rtt_var_us: 30,
                avail_buf_size: 40,
            },
            AckCif::Light {
                last_ack_seq: SeqNo::from_wire_masked(99),
            },
        ] {
            let pkt = ControlPacket::Ack(AckPacket {
                ack_number: AckNumber::ZERO,
                timestamp: SrtTimestamp::from_wire(1),
                dest_socket_id: SocketId::from_wire(2),
                cif,
            });
            let mut buf = alloc::vec![0u8; pkt.serialized_len()];
            pkt.serialize_into(&mut buf).unwrap();
            assert_eq!(ControlPacket::parse(&buf).unwrap(), pkt);
        }
    }

    /// An Acknowledgement Number is a whole 32-bit `Type-specific
    /// Information` word (§3.2.4, Figure 13): a value above the 31-bit
    /// sequence space — which a peer can put on the wire and `parse` must
    /// accept — still serializes back byte-identically. This was a fuzz
    /// crash: the serializer bounded the field to 31 bits and refused a
    /// packet `parse` had accepted.
    #[test]
    fn every_ack_number_a_peer_can_send_serializes_back() {
        let mut ack = AckPacket {
            ack_number: AckNumber::ZERO,
            timestamp: SrtTimestamp::from_wire(1000),
            dest_socket_id: SocketId::from_wire(2000),
            cif: FULL_CIF,
        };
        for ack_number in [
            0,
            1,
            u32::from(SeqNo::MAX),
            u32::from(SeqNo::MAX) + 1,
            // The ACK fuzz crash input (high bit set, all four bytes equal).
            0x8E8E_8E8E,
            u32::MAX,
        ] {
            ack.ack_number = AckNumber::from_wire(ack_number);
            let mut buf = alloc::vec![0u8; ControlPacket::Ack(ack).serialized_len()];
            assert_eq!(
                ControlPacket::Ack(ack).serialize_into(&mut buf).unwrap(),
                44
            );
            assert_eq!(&buf[4..8], &ack_number.to_be_bytes());
            let parsed = ControlPacket::parse(&buf).unwrap();
            assert_eq!(parsed, ControlPacket::Ack(ack));
            assert_eq!(parsed.serialized_len(), buf.len());
        }
    }

    /// The minimized ACK artifact from the fuzz crash, byte for byte: an
    /// ACK whose Acknowledgement Number is `0x8E8E_8E8E`.
    #[test]
    fn fuzz_artifact_ack_round_trips() {
        let bytes = [
            128, 2, 0, 0, 142, 142, 142, 142, 142, 148, 142, 14, 142, 142, 142, 142, 142, 142, 142,
            142,
        ];
        let parsed = SrtPacket::parse(&bytes).expect("parse accepts the fuzz input");
        assert!(matches!(
            &parsed,
            SrtPacket::Control(ControlPacket::Ack(a))
                if a.ack_number == AckNumber::from_wire(0x8E8E_8E8E)
        ));
        let mut buf = alloc::vec![0u8; parsed.serialized_len()];
        assert_eq!(parsed.serialize_into(&mut buf).unwrap(), buf.len());
        // The Acknowledgement Number bytes survive verbatim; the CIF's Last
        // Acknowledged Packet Sequence Number keeps only its 31-bit value
        // (top bit masked, see `last_ack_seq_top_bit_is_masked_at_parse`).
        assert_eq!(&buf[4..8], &bytes[4..8]);
        assert_eq!(SrtPacket::parse(&buf).unwrap(), parsed);
    }

    /// The Last Acknowledged Packet Sequence Number is 31 bits of its word
    /// (the same packet-sequence space as a data packet's, §3.1): the top bit
    /// is not a sequence value, so it is masked at the parse edge rather than
    /// stored — the typed `SeqNo` cannot hold it, and serialize therefore
    /// cannot refuse a number it previously accepted.
    #[test]
    fn last_ack_seq_top_bit_is_masked_at_parse() {
        let mut buf = alloc::vec![0u8; 16 + 28];
        ControlPacket::Ack(AckPacket {
            ack_number: AckNumber::from_wire(1),
            timestamp: SrtTimestamp::from_wire(2),
            dest_socket_id: SocketId::from_wire(3),
            cif: FULL_CIF,
        })
        .serialize_into(&mut buf)
        .unwrap();
        buf[16..20].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
        let parsed = ControlPacket::parse(&buf).unwrap();
        let ControlPacket::Ack(a) = parsed else {
            panic!("an ACK");
        };
        assert_eq!(
            a.cif,
            AckCif::Full {
                last_ack_seq: SeqNo::MAX,
                rtt_us: 2,
                rtt_var_us: 3,
                avail_buf_size: 4,
                pkt_recv_rate: 5,
                est_link_capacity: 6,
                recv_rate_bps: 7,
            }
        );
        let mut out = alloc::vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut out).unwrap();
        assert_eq!(&out[16..20], &SeqNo::MAX.value().to_be_bytes());
    }

    #[test]
    fn invalid_ack_cif_length_errs() {
        let mut buf = [0u8; 16 + 5];
        buf[0] = 0x80;
        buf[1] = 0x02; // ACK
        assert_eq!(
            ControlPacket::parse(&buf).unwrap_err(),
            Error::InvalidAckLength { len: 5 }
        );
    }

    #[test]
    fn mutate_field_changes_bytes() {
        let mut pkt = AckPacket {
            ack_number: AckNumber::from_wire(1),
            timestamp: SrtTimestamp::from_wire(2),
            dest_socket_id: SocketId::from_wire(3),
            cif: AckCif::Light {
                last_ack_seq: SeqNo::from_wire_masked(4),
            },
        };
        let mut buf1 = [0u8; 20];
        ControlPacket::Ack(pkt).serialize_into(&mut buf1).unwrap();
        pkt.ack_number = AckNumber::from_wire(99);
        let mut buf2 = [0u8; 20];
        ControlPacket::Ack(pkt).serialize_into(&mut buf2).unwrap();
        assert_ne!(buf1, buf2);
    }
}
