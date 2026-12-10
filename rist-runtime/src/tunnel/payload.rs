//! What a tunnel packet carries once its payload is in the clear: VSF
//! TR-06-2:2024 §5.2 (the VSF Packet Header, Figure 3, and its type and
//! subtype values), §5.3.1 (Full Datagram Mode), §5.3.2 (the Reduced UDP
//! Header, Figure 5, in the VSF and legacy encapsulations of Figure 6),
//! §5.6.3 (the keep-alive in both encapsulations of Figure 7), §7.5 (EAPoL,
//! Figure 12) and §7.6 (the Future PSK Nonce message, Figure 13).
//!
//! A full datagram is the IP packet itself; this crate does not decode IP
//! headers. EAPoL (Annex D, EAP SRP-SHA256 authentication) and any other
//! EtherType are carried as [`TunnelPayload::Unsupported`]: a receiver
//! discards them but counts them as tunnel traffic (§5.1).

use broadcast_core::error::LengthMismatch;
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

use super::gre::{Nonce, ProtocolType};
use super::keep_alive::KeepAlive;
use crate::error::{Error, Result};

/// Bytes of the VSF Packet Header (Figure 3).
pub const VSF_HEADER_LEN: usize = 4;
/// Bytes of the Reduced UDP Header (Figure 5).
pub const REDUCED_UDP_HEADER_LEN: usize = 4;
const FUTURE_NONCE_LEN: usize = 4;

/// VSF Protocol Type of a RIST packet (§5.2).
pub const VSF_TYPE_RIST: u16 = 0x0000;
/// VSF Protocol Subtype of a Reduced Overhead packet (§5.2).
pub const VSF_SUBTYPE_REDUCED_OVERHEAD: u16 = 0x0000;
/// VSF Protocol Subtype of a keep-alive (§5.2).
pub const VSF_SUBTYPE_KEEP_ALIVE: u16 = 0x8000;
/// VSF Protocol Subtype of a Future Nonce Announcement (§5.2).
pub const VSF_SUBTYPE_FUTURE_NONCE: u16 = 0x8001;
/// First VSF Protocol Subtype of the control range (§5.2: `0x8000`..`0xFFFF`
/// are control packets, below it data packets).
pub const VSF_SUBTYPE_CONTROL_FIRST: u16 = 0x8000;

/// A Reduced Overhead packet: a UDP datagram with only its ports kept
/// (§5.3.2). The datagram's length comes from the tunnel packet's, its
/// addresses are the tunnel endpoints' and its checksum is assumed correct.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReducedOverhead<'a> {
    /// The UDP source port.
    pub source_port: u16,
    /// The UDP destination port.
    pub destination_port: u16,
    /// The UDP payload, unchanged: a RIST Simple Profile RTP or RTCP packet.
    pub payload: &'a [u8],
}

impl<'a> Parse<'a> for ReducedOverhead<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        Ok(Self {
            source_port: r.u16("udp_source_port")?,
            destination_port: r.u16("udp_destination_port")?,
            payload: r.rest(),
        })
    }
}

impl Serialize for ReducedOverhead<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        REDUCED_UDP_HEADER_LEN + self.payload.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut w = Writer::new(buf);
        w.u16(self.source_port, "udp_source_port")?;
        w.u16(self.destination_port, "udp_destination_port")?;
        w.bytes(self.payload, "udp_payload")?;
        Ok(w.position())
    }
}

/// The Future PSK Nonce message (§7.6): the nonce the sender will use next,
/// announced at least a second ahead so the receiver can derive its key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FutureNonce {
    /// The next nonce.
    pub nonce: Nonce,
}

impl<'a> Parse<'a> for FutureNonce {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let nonce = Nonce::new(r.u32("future_psk_nonce")?);
        if r.remaining() != 0 {
            return Err(
                LengthMismatch::new("future_psk_nonce", FUTURE_NONCE_LEN, bytes.len()).into(),
            );
        }
        Ok(Self { nonce })
    }
}

impl Serialize for FutureNonce {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        FUTURE_NONCE_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut w = Writer::new(buf);
        w.u32(self.nonce.get(), "future_psk_nonce")?;
        Ok(w.position())
    }
}

/// A packet on the VSF EtherType: the VSF Packet Header and its message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum VsfPacket<'a> {
    /// Subtype `0x0000`: a Reduced Overhead packet.
    ReducedOverhead(ReducedOverhead<'a>),
    /// Subtype `0x8000`: a keep-alive.
    KeepAlive(KeepAlive<'a>),
    /// Subtype `0x8001`: a Future Nonce Announcement.
    FutureNonce(FutureNonce),
    /// A VSF Protocol Type or Subtype the specification reserves; a receiver
    /// discards it.
    Reserved {
        /// The VSF Protocol Type.
        protocol_type: u16,
        /// The VSF Protocol Subtype.
        subtype: u16,
        /// The message after the VSF Packet Header.
        body: &'a [u8],
    },
}

impl VsfPacket<'_> {
    /// The VSF Protocol Type and Subtype.
    #[must_use]
    pub const fn type_and_subtype(&self) -> (u16, u16) {
        match self {
            Self::ReducedOverhead(_) => (VSF_TYPE_RIST, VSF_SUBTYPE_REDUCED_OVERHEAD),
            Self::KeepAlive(_) => (VSF_TYPE_RIST, VSF_SUBTYPE_KEEP_ALIVE),
            Self::FutureNonce(_) => (VSF_TYPE_RIST, VSF_SUBTYPE_FUTURE_NONCE),
            Self::Reserved {
                protocol_type,
                subtype,
                ..
            } => (*protocol_type, *subtype),
        }
    }

    fn body_len(&self) -> usize {
        match self {
            Self::ReducedOverhead(p) => p.serialized_len(),
            Self::KeepAlive(k) => k.serialized_len(),
            Self::FutureNonce(n) => n.serialized_len(),
            Self::Reserved { body, .. } => body.len(),
        }
    }
}

impl<'a> Parse<'a> for VsfPacket<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let protocol_type = r.u16("vsf_protocol_type")?;
        let subtype = r.u16("vsf_protocol_subtype")?;
        let body = r.rest();
        Ok(match (protocol_type, subtype) {
            (VSF_TYPE_RIST, VSF_SUBTYPE_REDUCED_OVERHEAD) => {
                Self::ReducedOverhead(ReducedOverhead::parse(body)?)
            }
            (VSF_TYPE_RIST, VSF_SUBTYPE_KEEP_ALIVE) => Self::KeepAlive(KeepAlive::parse(body)?),
            (VSF_TYPE_RIST, VSF_SUBTYPE_FUTURE_NONCE) => {
                Self::FutureNonce(FutureNonce::parse(body)?)
            }
            _ => Self::Reserved {
                protocol_type,
                subtype,
                body,
            },
        })
    }
}

impl Serialize for VsfPacket<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        VSF_HEADER_LEN + self.body_len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let (protocol_type, subtype) = self.type_and_subtype();
        let mut w = Writer::new(buf);
        w.u16(protocol_type, "vsf_protocol_type")?;
        w.u16(subtype, "vsf_protocol_subtype")?;
        let at = w.position();
        let rest = buf.get_mut(at..).unwrap_or_default();
        let body = match self {
            Self::ReducedOverhead(p) => p.serialize_into(rest)?,
            Self::KeepAlive(k) => k.serialize_into(rest)?,
            Self::FutureNonce(n) => n.serialize_into(rest)?,
            Self::Reserved { body, .. } => {
                let mut w = Writer::new(rest);
                w.bytes(body, "vsf_body")?;
                w.position()
            }
        };
        Ok(at + body)
    }
}

/// A tunnel packet's payload in the clear, read according to its GRE
/// Protocol Type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TunnelPayload<'a> {
    /// Protocol Type `0xCCE0`.
    Vsf(VsfPacket<'a>),
    /// Protocol Type `0x88B5`: a keep-alive in the legacy encapsulation.
    LegacyKeepAlive(KeepAlive<'a>),
    /// Protocol Type `0x88B6`: a Reduced Overhead packet in the legacy
    /// encapsulation.
    LegacyReducedOverhead(ReducedOverhead<'a>),
    /// Protocol Type `0x0800`: a full IP datagram (Full Datagram Mode), from
    /// its IP header on.
    FullDatagram(&'a [u8]),
    /// Any other Protocol Type, EAPoL (§7.5) included: not processed here.
    Unsupported {
        /// The GRE Protocol Type.
        protocol_type: ProtocolType,
        /// The payload.
        body: &'a [u8],
    },
}

impl<'a> TunnelPayload<'a> {
    /// Read a clear payload carried under `protocol_type`.
    ///
    /// # Errors
    /// A truncated or malformed message of a type this crate decodes.
    pub fn parse_for(protocol_type: ProtocolType, bytes: &'a [u8]) -> Result<Self> {
        Ok(match protocol_type {
            ProtocolType::Vsf => Self::Vsf(VsfPacket::parse(bytes)?),
            ProtocolType::LegacyKeepAlive => Self::LegacyKeepAlive(KeepAlive::parse(bytes)?),
            ProtocolType::LegacyReducedOverhead => {
                Self::LegacyReducedOverhead(ReducedOverhead::parse(bytes)?)
            }
            ProtocolType::Ipv4 => Self::FullDatagram(bytes),
            protocol_type => Self::Unsupported {
                protocol_type,
                body: bytes,
            },
        })
    }

    /// The GRE Protocol Type this payload is carried under.
    #[must_use]
    pub const fn protocol_type(&self) -> ProtocolType {
        match self {
            Self::Vsf(_) => ProtocolType::Vsf,
            Self::LegacyKeepAlive(_) => ProtocolType::LegacyKeepAlive,
            Self::LegacyReducedOverhead(_) => ProtocolType::LegacyReducedOverhead,
            Self::FullDatagram(_) => ProtocolType::Ipv4,
            Self::Unsupported { protocol_type, .. } => *protocol_type,
        }
    }

    /// The Reduced Overhead datagram, in either encapsulation.
    #[must_use]
    pub const fn reduced_overhead(&self) -> Option<&ReducedOverhead<'a>> {
        match self {
            Self::Vsf(VsfPacket::ReducedOverhead(p)) | Self::LegacyReducedOverhead(p) => Some(p),
            _ => None,
        }
    }

    /// The keep-alive, in either encapsulation.
    #[must_use]
    pub const fn keep_alive(&self) -> Option<&KeepAlive<'a>> {
        match self {
            Self::Vsf(VsfPacket::KeepAlive(k)) | Self::LegacyKeepAlive(k) => Some(k),
            _ => None,
        }
    }
}

impl Serialize for TunnelPayload<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Vsf(v) => v.serialized_len(),
            Self::LegacyKeepAlive(k) => k.serialized_len(),
            Self::LegacyReducedOverhead(p) => p.serialized_len(),
            Self::FullDatagram(b) | Self::Unsupported { body: b, .. } => b.len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Vsf(v) => v.serialize_into(buf),
            Self::LegacyKeepAlive(k) => k.serialize_into(buf),
            Self::LegacyReducedOverhead(p) => p.serialize_into(buf),
            Self::FullDatagram(b) | Self::Unsupported { body: b, .. } => {
                let mut w = Writer::new(buf);
                w.bytes(b, "tunnel_payload")?;
                Ok(w.position())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tunnel::keep_alive::{Capabilities, MacAddress};

    fn round_trip(protocol: ProtocolType, bytes: &[u8]) -> TunnelPayload<'_> {
        let p = TunnelPayload::parse_for(protocol, bytes).unwrap();
        assert_eq!(p.protocol_type(), protocol);
        assert_eq!(p.serialized_len(), bytes.len());
        assert_eq!(p.try_to_bytes().unwrap(), bytes);
        p
    }

    #[test]
    fn vsf_reduced_overhead_keeps_the_ports_and_payload() {
        let bytes = [0, 0, 0, 0, 0x80, 0x01, 0x07, 0xB0, 0x80, 0x21];
        let p = round_trip(ProtocolType::Vsf, &bytes);
        let ro = p.reduced_overhead().unwrap();
        assert_eq!((ro.source_port, ro.destination_port), (0x8001, 1968));
        assert_eq!(ro.payload, &[0x80, 0x21]);
        assert!(p.keep_alive().is_none());
    }

    #[test]
    fn legacy_encapsulations_have_no_vsf_header() {
        let ro = round_trip(
            ProtocolType::LegacyReducedOverhead,
            &[0x80, 0, 0x07, 0xB1, 9],
        );
        assert_eq!(ro.reduced_overhead().unwrap().destination_port, 1969);
        let ka = round_trip(
            ProtocolType::LegacyKeepAlive,
            &[2, 0, 0, 0, 0, 0, 0x25, 0x20],
        );
        assert!(ka.keep_alive().unwrap().capabilities.bonding);
    }

    #[test]
    fn vsf_keep_alive_and_future_nonce_decode() {
        let ka = round_trip(
            ProtocolType::Vsf,
            &[0, 0, 0x80, 0, 2, 0, 0, 0, 0, 0, 0x25, 0x20],
        );
        assert_eq!(
            ka.keep_alive().unwrap().mac,
            MacAddress::new([2, 0, 0, 0, 0, 0])
        );
        let n = round_trip(
            ProtocolType::Vsf,
            &[0, 0, 0x80, 0x01, 0x52, 0x49, 0x53, 0x54],
        );
        assert_eq!(
            n,
            TunnelPayload::Vsf(VsfPacket::FutureNonce(FutureNonce {
                nonce: Nonce::new(0x5249_5354)
            }))
        );
    }

    #[test]
    fn a_future_nonce_with_trailing_bytes_is_refused() {
        assert!(matches!(
            TunnelPayload::parse_for(ProtocolType::Vsf, &[0, 0, 0x80, 1, 0, 0, 0, 5, 0xAA, 0xBB]),
            Err(Error::LengthMismatch(_))
        ));
    }

    #[test]
    fn reserved_subtypes_and_vsf_types_are_kept_whole() {
        let p = round_trip(
            ProtocolType::Vsf,
            &[0, 0, 0x80, 0x02, 0x04, 0x4C, 0, 0, 0, 0],
        );
        assert_eq!(
            p,
            TunnelPayload::Vsf(VsfPacket::Reserved {
                protocol_type: 0,
                subtype: 0x8002,
                body: &[0x04, 0x4C, 0, 0, 0, 0]
            })
        );
        let p = round_trip(ProtocolType::Vsf, &[0, 1, 0, 0, 7]);
        assert!(matches!(
            p,
            TunnelPayload::Vsf(VsfPacket::Reserved {
                protocol_type: 1,
                ..
            })
        ));
    }

    #[test]
    fn full_datagrams_and_other_ethertypes_are_carried() {
        assert_eq!(
            round_trip(ProtocolType::Ipv4, &[0x45, 0]),
            TunnelPayload::FullDatagram(&[0x45, 0])
        );
        assert!(matches!(
            round_trip(ProtocolType::Eapol, &[1, 0, 0, 0]),
            TunnelPayload::Unsupported {
                protocol_type: ProtocolType::Eapol,
                ..
            }
        ));
    }

    #[test]
    fn truncated_messages_are_too_short() {
        for (protocol, bytes) in [
            (ProtocolType::Vsf, &[0u8, 0][..]),
            (ProtocolType::Vsf, &[0, 0, 0x80, 0x01, 1][..]),
            (ProtocolType::Vsf, &[0, 0, 0, 0, 1][..]),
            (ProtocolType::LegacyKeepAlive, &[0, 0][..]),
        ] {
            assert!(matches!(
                TunnelPayload::parse_for(protocol, bytes),
                Err(Error::BufferTooShort(_))
            ));
        }
    }

    #[test]
    fn a_short_output_buffer_is_refused() {
        let p = TunnelPayload::Vsf(VsfPacket::KeepAlive(KeepAlive {
            mac: MacAddress::new([1; 6]),
            capabilities: Capabilities::default(),
            json: "",
        }));
        let mut buf = [0u8; 6];
        assert!(matches!(
            p.serialize_into(&mut buf),
            Err(Error::OutputBufferTooSmall(_))
        ));
    }
}
