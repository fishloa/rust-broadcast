//! The tunnel keep-alive message: VSF TR-06-2:2024 §5.6.3 (Figure 8: the
//! 48-bit MAC address, the capability flags and the JSON payload), with the
//! Disconnect (§5.6.5) and Reconnect (§5.6.6) flags it carries. The JSON
//! parameter set of §5.6.4 is kept as its UTF-8 text (RFC 8259 §8.1); its
//! members are not decoded here.

use broadcast_core::error::InvalidField;
use broadcast_core::reserved::ReservedZero;
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

use crate::error::{Error, Result};

/// Bytes of the MAC address field.
pub const MAC_LEN: usize = 6;
/// Bytes of the fixed part of the message (MAC address + capability flags).
pub const KEEP_ALIVE_FIXED_LEN: usize = MAC_LEN + CAPABILITIES_LEN;
const CAPABILITIES_LEN: usize = 2;

const CAP_X: u16 = 0x8000;
const CAP_R: u16 = 0x4000;
const CAP_B: u16 = 0x2000;
const CAP_A: u16 = 0x1000;
const CAP_P: u16 = 0x0800;
const CAP_E: u16 = 0x0400;
const CAP_L: u16 = 0x0200;
const CAP_N: u16 = 0x0100;
const CAP_D: u16 = 0x0080;
const CAP_T: u16 = 0x0040;
const CAP_V: u16 = 0x0020;
const CAP_J: u16 = 0x0010;
const CAP_F: u16 = 0x0008;
const RSVD1_MASK: u16 = 0x0007;
const RSVD1_BITS: u32 = 3;
const FLAG_COUNT: usize = 13;

/// A device identifier: one of the sender's MAC addresses (§5.6.3), unique
/// among the devices of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MacAddress([u8; MAC_LEN]);

impl MacAddress {
    /// The address with these six octets.
    #[must_use]
    pub const fn new(octets: [u8; MAC_LEN]) -> Self {
        Self(octets)
    }

    /// The six octets.
    #[must_use]
    pub const fn get(self) -> [u8; MAC_LEN] {
        self.0
    }
}

/// The capability flags of Figure 8, one field per flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Capabilities {
    /// `X`: more capabilities follow in the JSON message (reserved for
    /// future use).
    pub more: bool,
    /// `R`: willing to transmit and receive non-RIST traffic.
    pub routing: bool,
    /// `B`: supports bonding as specified in RIST Simple Profile
    /// (TR-06-1 §5.4: every connection fed to one [`crate::arq::Receiver`]).
    pub bonding: bool,
    /// `A`: supports adaptive encoding.
    pub adaptive_encoding: bool,
    /// `P`: supports SMPTE 2022-1 FEC.
    pub fec: bool,
    /// `E`: supports seamless redundancy switching as per SMPTE 2022-7.
    pub seamless_switching: bool,
    /// `L`: supports load sharing (reserved for future use).
    pub load_sharing: bool,
    /// `N`: supports NULL packet deletion (§8.3).
    pub null_packet_deletion: bool,
    /// `D`: this is a Disconnect message (§5.6.5).
    pub disconnect: bool,
    /// `T`: this is a Reconnect message (§5.6.6).
    pub reconnect: bool,
    /// `V`: supports Reduced Overhead Mode (§5.3.2).
    pub reduced_overhead: bool,
    /// `J`: sends, receives and processes the JSON payload (§5.6.4).
    pub json: bool,
    /// `F`: supports on-the-fly passphrase change (§7.4).
    pub passphrase_change: bool,
    /// `Rsvd1`, zero on transmission and kept as received.
    pub reserved: ReservedZero<RSVD1_BITS>,
}

impl Capabilities {
    fn flags(&self) -> [(bool, u16); FLAG_COUNT] {
        [
            (self.more, CAP_X),
            (self.routing, CAP_R),
            (self.bonding, CAP_B),
            (self.adaptive_encoding, CAP_A),
            (self.fec, CAP_P),
            (self.seamless_switching, CAP_E),
            (self.load_sharing, CAP_L),
            (self.null_packet_deletion, CAP_N),
            (self.disconnect, CAP_D),
            (self.reconnect, CAP_T),
            (self.reduced_overhead, CAP_V),
            (self.json, CAP_J),
            (self.passphrase_change, CAP_F),
        ]
    }

    /// The flags as the 16-bit wire word.
    #[must_use]
    pub fn to_bits(&self) -> u16 {
        self.flags()
            .into_iter()
            .filter(|(set, _)| *set)
            .fold(self.reserved.get() as u16, |word, (_, bit)| word | bit)
    }

    /// The flags of a 16-bit wire word.
    #[must_use]
    pub fn from_bits(word: u16) -> Self {
        let on = |bit: u16| word & bit != 0;
        Self {
            more: on(CAP_X),
            routing: on(CAP_R),
            bonding: on(CAP_B),
            adaptive_encoding: on(CAP_A),
            fec: on(CAP_P),
            seamless_switching: on(CAP_E),
            load_sharing: on(CAP_L),
            null_packet_deletion: on(CAP_N),
            disconnect: on(CAP_D),
            reconnect: on(CAP_T),
            reduced_overhead: on(CAP_V),
            json: on(CAP_J),
            passphrase_change: on(CAP_F),
            reserved: ReservedZero::from_bits(u64::from(word & RSVD1_MASK)),
        }
    }
}

/// A keep-alive message (Figure 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeepAlive<'a> {
    /// The sender's identifier.
    pub mac: MacAddress,
    /// The sender's enabled capabilities and the D/T message flags.
    pub capabilities: Capabilities,
    /// The JSON payload of §5.6.4, empty when the message carries none.
    pub json: &'a str,
}

impl<'a> Parse<'a> for KeepAlive<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let mac = MacAddress(*r.array::<MAC_LEN>("keep_alive_mac")?);
        let capabilities = Capabilities::from_bits(r.u16("keep_alive_capabilities")?);
        let json = core::str::from_utf8(r.rest())
            .map_err(|_| InvalidField::new("keep_alive_json", "not UTF-8 (RFC 8259 §8.1)"))?;
        Ok(Self {
            mac,
            capabilities,
            json,
        })
    }
}

impl Serialize for KeepAlive<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        KEEP_ALIVE_FIXED_LEN + self.json.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut w = Writer::new(buf);
        w.bytes(&self.mac.get(), "keep_alive_mac")?;
        w.u16(self.capabilities.to_bits(), "keep_alive_capabilities")?;
        w.bytes(self.json.as_bytes(), "keep_alive_json")?;
        Ok(w.position())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn librist_keep_alive_decodes_its_capabilities() {
        let bytes = [0x02, 0, 0, 0, 0, 0, 0x25, 0x20];
        let k = KeepAlive::parse(&bytes).unwrap();
        assert_eq!(k.mac, MacAddress::new([2, 0, 0, 0, 0, 0]));
        let c = k.capabilities;
        assert!(c.bonding && c.seamless_switching && c.null_packet_deletion && c.reduced_overhead);
        assert!(!c.routing && !c.json && !c.disconnect && !c.reconnect && !c.load_sharing);
        assert_eq!(k.json, "");
        assert_eq!(k.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn every_flag_maps_to_its_own_bit() {
        for bit in 0..u16::BITS {
            let word = 1u16 << bit;
            let c = Capabilities::from_bits(word);
            assert_eq!(c.to_bits(), word, "bit {bit}");
        }
        assert_eq!(Capabilities::from_bits(0xFFFF).to_bits(), 0xFFFF);
        assert!(Capabilities::from_bits(CAP_D).disconnect);
        assert!(Capabilities::from_bits(CAP_T).reconnect);
        assert!(Capabilities::from_bits(CAP_F).passphrase_change);
        assert!(Capabilities::from_bits(CAP_X).more);
    }

    #[test]
    fn json_payload_round_trips_and_must_be_utf8() {
        let mut bytes = alloc::vec![1, 2, 3, 4, 5, 6, 0, 0x10];
        bytes.extend_from_slice(br#"{"routing":false}"#);
        let k = KeepAlive::parse(&bytes).unwrap();
        assert!(k.capabilities.json);
        assert_eq!(k.json, r#"{"routing":false}"#);
        assert_eq!(k.try_to_bytes().unwrap(), bytes);
        bytes.push(0xFF);
        assert!(matches!(
            KeepAlive::parse(&bytes),
            Err(Error::InvalidField(_))
        ));
        assert!(matches!(
            KeepAlive::parse(&[0; 7]),
            Err(Error::BufferTooShort(_))
        ));
    }
}
