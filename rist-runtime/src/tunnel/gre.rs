//! The GRE-over-UDP header of a RIST Main Profile tunnel: VSF TR-06-2:2024
//! §5.1 (Figures 1 and 2, the `H` and `RV` fields), §7.1 (Figure 9, the
//! Key/Nonce) and §7.4 (Figure 11, the odd/even bit), over RFC 8086 / RFC 2784
//! §2 (the `C` bit, Reserved0, Ver and the checksum word) and RFC 2890 §2 (the
//! `K` and `S` bits and the order of the optional words). Transcription:
//! `private/specs-verified/vsf/rist-runtime/tr-06-2-main-profile-full.md`,
//! checked against `private/specs/vsf_tr-06-2_2024_rist_timing_main_profile.pdf`.
//!
//! ```text
//!  0                   1                   2                   3
//!  0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
//! |C| |K|S|Reserved0|H| RV | Ver |         Protocol Type         |
//! |   Checksum (C = 1)            |     Reserved1 (C = 1)         |
//! |                    Key / Nonce (K = 1)                        |
//! |                 Sequence Number (S = 1)                       |
//! ```
//!
//! Reserved bits are kept as parsed, so a header re-serializes byte for byte.

use broadcast_core::error::{BufferTooShort, UnsupportedVersion};
use broadcast_core::reserved::{FieldValue, ReservedZero};
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

use crate::error::{Error, Result};

const FLAG_C: u16 = 0x8000;
const RESERVED_LEAD: u16 = 0x4000;
const RESERVED_LEAD_SHIFT: u32 = 14;
const FLAG_K: u16 = 0x2000;
const FLAG_S: u16 = 0x1000;
const RESERVED0_MASK: u16 = 0x0F80;
const RESERVED0_SHIFT: u32 = 7;
const RESERVED0_BITS: u32 = 5;
/// Bits 4 and 5 of the header: the top two of the five Reserved0 bits kept.
const RESERVED0_RFC2784_DISCARD: u64 = 0b1_1000;
const FLAG_H: u16 = 0x0040;
const RV_MASK: u16 = 0x0038;
const RV_SHIFT: u32 = 3;
const RV_BITS: u32 = 3;
const VER_MASK: u16 = 0x0007;
const RESERVED1_BITS: u32 = 16;

/// The GRE version RFC 2784 §2.1.1 requires (`Ver = 0`).
pub const GRE_VERSION: u16 = 0;

/// Bytes of the GRE header without optional words (RFC 2784 §2).
pub const GRE_BASE_LEN: usize = 4;
/// Bytes of each optional word: checksum + Reserved1, Key, Sequence Number.
pub const GRE_OPTION_LEN: usize = 4;

const RV_2020: u8 = 0b000;
const RV_2021: u8 = 0b001;
const RV_2022: u8 = 0b010;
/// The highest `RV` a receiver processes as TR-06-2:2022-compatible (§5.1:
/// `011` and `100` are processed, `101`..`111` discarded).
const RV_HIGHEST_COMPATIBLE: u8 = 0b100;

/// The `RV` field: which edition of TR-06-2 the sender follows (§5.1).
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum RistVersion {
    /// `000`: TR-06-2:2020.
    Tr2020,
    /// `001`: TR-06-2:2021.
    Tr2021,
    /// `010`: TR-06-2:2022 (and this 2024 edition).
    Tr2022,
    /// `011`..`111`, not assigned.
    Reserved(FieldValue<RV_BITS>),
}

impl RistVersion {
    /// The version a sender of this edition writes on the VSF EtherType
    /// (§5.2: never `000` or `001` with Protocol Type `0xCCE0`).
    pub const CURRENT: Self = Self::Tr2022;

    /// The field's 3-bit value.
    #[must_use]
    pub const fn bits(self) -> u8 {
        match self {
            Self::Tr2020 => RV_2020,
            Self::Tr2021 => RV_2021,
            Self::Tr2022 => RV_2022,
            Self::Reserved(v) => v.get(),
        }
    }

    const fn from_bits(bits: u8) -> Self {
        match bits {
            RV_2020 => Self::Tr2020,
            RV_2021 => Self::Tr2021,
            RV_2022 => Self::Tr2022,
            other => Self::Reserved(FieldValue::from_bits(other)),
        }
    }

    /// Whether a receiver processes the packet (§5.1): every listed version
    /// and `011`/`100` (assumed compatible with TR-06-2:2022); `101`..`111`
    /// are of unknown format and discarded.
    #[must_use]
    pub const fn is_processable(self) -> bool {
        self.bits() <= RV_HIGHEST_COMPATIBLE
    }

    /// Whether the `H` bit states the PSK key length (§5.1: `RV = 001` or
    /// higher; under `000` the length is configured out of band).
    #[must_use]
    pub const fn signals_key_length(self) -> bool {
        self.bits() != RV_2020
    }

    /// Spec label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Tr2020 => "TR-06-2:2020",
            Self::Tr2021 => "TR-06-2:2021",
            Self::Tr2022 => "TR-06-2:2022",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(RistVersion, Reserved);

impl PartialEq for RistVersion {
    fn eq(&self, other: &Self) -> bool {
        self.bits() == other.bits()
    }
}

impl Eq for RistVersion {}

impl core::hash::Hash for RistVersion {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.bits().hash(state);
    }
}

/// The `H` bit: the AES key length of PSK operation (§5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum PskKeyLength {
    /// `H = 0`: a 128-bit AES key (also the value a non-PSK sender writes).
    #[default]
    Aes128,
    /// `H = 1`: a 256-bit AES key.
    Aes256,
}

impl PskKeyLength {
    /// Key length in bytes.
    #[must_use]
    pub const fn key_bytes(self) -> usize {
        match self {
            Self::Aes128 => AES_128_KEY_BYTES,
            Self::Aes256 => AES_256_KEY_BYTES,
        }
    }

    /// Spec label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Aes128 => "AES-128",
            Self::Aes256 => "AES-256",
        }
    }
}

broadcast_core::impl_spec_display!(PskKeyLength);

/// Bytes of an AES-128 key.
pub const AES_128_KEY_BYTES: usize = 16;
/// Bytes of an AES-256 key.
pub const AES_256_KEY_BYTES: usize = 32;

const ETHERTYPE_IPV4: u16 = 0x0800;
const ETHERTYPE_EAPOL: u16 = 0x888E;
const ETHERTYPE_LEGACY_KEEP_ALIVE: u16 = 0x88B5;
const ETHERTYPE_LEGACY_REDUCED_OVERHEAD: u16 = 0x88B6;
const ETHERTYPE_VSF: u16 = 0xCCE0;

/// The GRE Protocol Type: the EtherType of what the tunnel packet carries.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum ProtocolType {
    /// `0x0800`: a full IPv4 datagram (Full Datagram Mode, §5.3.1).
    Ipv4,
    /// `0x888E`: an EAPoL message (PSK authentication, §7.5 and Annex D).
    Eapol,
    /// `0x88B5`: the keep-alive message in the legacy TR-06-2:2020/2021
    /// encapsulation (§5.6.3, Figure 7).
    LegacyKeepAlive,
    /// `0x88B6`: a Reduced Overhead packet in the legacy encapsulation
    /// (§5.3.2, Figure 6).
    LegacyReducedOverhead,
    /// `0xCCE0`: the VSF EtherType, followed by the VSF Packet Header (§5.2).
    Vsf,
    /// Any other EtherType; a RIST device discards it (§5.1).
    Other(u16),
}

impl ProtocolType {
    /// The 16-bit EtherType.
    #[must_use]
    pub const fn get(self) -> u16 {
        match self {
            Self::Ipv4 => ETHERTYPE_IPV4,
            Self::Eapol => ETHERTYPE_EAPOL,
            Self::LegacyKeepAlive => ETHERTYPE_LEGACY_KEEP_ALIVE,
            Self::LegacyReducedOverhead => ETHERTYPE_LEGACY_REDUCED_OVERHEAD,
            Self::Vsf => ETHERTYPE_VSF,
            Self::Other(v) => v,
        }
    }

    /// The type an EtherType names.
    #[must_use]
    pub const fn new(ethertype: u16) -> Self {
        match ethertype {
            ETHERTYPE_IPV4 => Self::Ipv4,
            ETHERTYPE_EAPOL => Self::Eapol,
            ETHERTYPE_LEGACY_KEEP_ALIVE => Self::LegacyKeepAlive,
            ETHERTYPE_LEGACY_REDUCED_OVERHEAD => Self::LegacyReducedOverhead,
            ETHERTYPE_VSF => Self::Vsf,
            other => Self::Other(other),
        }
    }

    /// Spec label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Ipv4 => "IPv4",
            Self::Eapol => "EAPoL",
            Self::LegacyKeepAlive => "legacy keep-alive",
            Self::LegacyReducedOverhead => "legacy reduced overhead",
            Self::Vsf => "VSF",
            Self::Other(_) => "other",
        }
    }
}

impl PartialEq for ProtocolType {
    fn eq(&self, other: &Self) -> bool {
        self.get() == other.get()
    }
}

impl Eq for ProtocolType {}

impl core::hash::Hash for ProtocolType {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.get().hash(state);
    }
}

impl core::fmt::Display for ProtocolType {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Other(v) => write!(f, "{}(0x{v:04X})", self.name()),
            known => f.write_str(known.name()),
        }
    }
}

/// The GRE Key field of a PSK tunnel: the nonce the AES key is derived from
/// (§7.2), whose most significant bit picks the odd or even passphrase when
/// on-the-fly passphrase change is in use (§7.4).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Nonce(u32);

impl Nonce {
    /// The `B` bit: the nonce's most significant bit (§7.4, Figure 11).
    pub const PASSPHRASE_BIT: u32 = 0x8000_0000;

    /// The nonce with this value.
    #[must_use]
    pub const fn new(value: u32) -> Self {
        Self(value)
    }

    /// The 32-bit value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// The passphrase the `B` bit selects (§7.4).
    #[must_use]
    pub const fn passphrase(self) -> PassphraseSlot {
        if self.0 & Self::PASSPHRASE_BIT == 0 {
            PassphraseSlot::Even
        } else {
            PassphraseSlot::Odd
        }
    }

    /// The nonce as the PBKDF2 salt (§7.3): its four bytes, network order.
    #[must_use]
    pub const fn salt(self) -> [u8; GRE_OPTION_LEN] {
        self.0.to_be_bytes()
    }
}

impl core::fmt::Debug for Nonce {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Nonce(0x{:08X})", self.0)
    }
}

/// Which of the two passphrases of §7.4 a nonce selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PassphraseSlot {
    /// `B = 0`.
    Even,
    /// `B = 1`.
    Odd,
}

impl PassphraseSlot {
    /// Spec label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Even => "even",
            Self::Odd => "odd",
        }
    }
}

broadcast_core::impl_spec_display!(PassphraseSlot);

/// The GRE Sequence Number (RFC 2890 §2.2), also the high word of the PSK
/// counter block (§7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TunnelSeq(u32);

impl TunnelSeq {
    /// The sequence number with this value.
    #[must_use]
    pub const fn new(value: u32) -> Self {
        Self(value)
    }

    /// The 32-bit value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// The optional checksum word (`C = 1`, RFC 2784 §2.5): TR-06-2 senders
/// should not send it (§5.1) and receivers need not verify it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GreChecksum {
    /// The checksum as received.
    pub checksum: u16,
    /// Reserved1, zero on transmission (RFC 2784 §2.6).
    pub reserved1: ReservedZero<RESERVED1_BITS>,
}

/// A tunnel packet's GRE header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct GreHeader {
    /// What the payload carries.
    pub protocol_type: ProtocolType,
    /// The `RV` field.
    pub rist_version: RistVersion,
    /// The `H` bit.
    pub key_length: PskKeyLength,
    /// The checksum word, present when `C = 1`.
    pub checksum: Option<GreChecksum>,
    /// The Key/Nonce, present when `K = 1` (PSK operation, §7.1).
    pub nonce: Option<Nonce>,
    /// The Sequence Number, present when `S = 1`.
    pub sequence: Option<TunnelSeq>,
    /// Bit 1 of RFC 2784's Reserved0, kept as received.
    pub reserved_bit1: ReservedZero<1>,
    /// Bits 4 to 8 of Reserved0 that TR-06-2 leaves reserved, kept as received.
    pub reserved0: ReservedZero<RESERVED0_BITS>,
}

impl GreHeader {
    /// A header with no optional words and every reserved bit zero.
    #[must_use]
    pub const fn new(protocol_type: ProtocolType, rist_version: RistVersion) -> Self {
        Self {
            protocol_type,
            rist_version,
            key_length: PskKeyLength::Aes128,
            checksum: None,
            nonce: None,
            sequence: None,
            reserved_bit1: ReservedZero::FILL,
            reserved0: ReservedZero::FILL,
        }
    }

    /// This header with the Sequence Number word.
    #[must_use]
    pub const fn with_sequence(mut self, sequence: TunnelSeq) -> Self {
        self.sequence = Some(sequence);
        self
    }

    /// This header with the `H` bit for `key_length` and no Key/Nonce word
    /// (the Future Nonce message of Figure 13).
    #[must_use]
    pub const fn with_key_length(mut self, key_length: PskKeyLength) -> Self {
        self.key_length = key_length;
        self
    }

    /// Whether RFC 2784 §2.5 has a receiver discard this header: any of
    /// bits 1, 4 or 5 set (bits 2 and 3 are RFC 2890's `K` and `S`; §5.1 of
    /// TR-06-2 ignores the remaining Reserved0 bits 6 to 8 "as per RFC
    /// 2784").
    #[must_use]
    pub const fn discard_per_rfc2784(&self) -> bool {
        self.reserved_bit1.get() != 0 || self.reserved0.get() & RESERVED0_RFC2784_DISCARD != 0
    }

    /// This header with the Key/Nonce word and the `H` bit for `key_length`.
    #[must_use]
    pub const fn with_nonce(mut self, nonce: Nonce, key_length: PskKeyLength) -> Self {
        self.nonce = Some(nonce);
        self.key_length = key_length;
        self
    }
}

impl<'a> Parse<'a> for GreHeader {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let flags = r.u16("gre_flags")?;
        let version = flags & VER_MASK;
        if version != GRE_VERSION {
            return Err(UnsupportedVersion::new("GRE", u32::from(version)).into());
        }
        let protocol_type = ProtocolType::new(r.u16("protocol_type")?);
        let checksum = if flags & FLAG_C == 0 {
            None
        } else {
            Some(GreChecksum {
                checksum: r.u16("gre_checksum")?,
                reserved1: ReservedZero::from_bits(u64::from(r.u16("gre_reserved1")?)),
            })
        };
        let nonce = if flags & FLAG_K == 0 {
            None
        } else {
            Some(Nonce(r.u32("gre_key")?))
        };
        let sequence = if flags & FLAG_S == 0 {
            None
        } else {
            Some(TunnelSeq(r.u32("gre_sequence")?))
        };
        Ok(Self {
            protocol_type,
            rist_version: RistVersion::from_bits(((flags & RV_MASK) >> RV_SHIFT) as u8),
            key_length: if flags & FLAG_H == 0 {
                PskKeyLength::Aes128
            } else {
                PskKeyLength::Aes256
            },
            checksum,
            nonce,
            sequence,
            reserved_bit1: ReservedZero::from_bits(u64::from(
                (flags & RESERVED_LEAD) >> RESERVED_LEAD_SHIFT,
            )),
            reserved0: ReservedZero::from_bits(u64::from(
                (flags & RESERVED0_MASK) >> RESERVED0_SHIFT,
            )),
        })
    }
}

impl GreHeader {
    /// Parse the header at the front of `bytes`, returning it and its length.
    ///
    /// # Errors
    /// As [`Parse::parse`].
    pub fn parse_prefix(bytes: &[u8]) -> Result<(Self, usize)> {
        let header = Self::parse(bytes)?;
        Ok((header, header.serialized_len()))
    }

    fn flags(&self) -> u16 {
        let mut flags = (u16::from(self.rist_version.bits()) << RV_SHIFT)
            | ((self.reserved_bit1.get() as u16) << RESERVED_LEAD_SHIFT)
            | ((self.reserved0.get() as u16) << RESERVED0_SHIFT)
            | GRE_VERSION;
        if self.checksum.is_some() {
            flags |= FLAG_C;
        }
        if self.nonce.is_some() {
            flags |= FLAG_K;
        }
        if self.sequence.is_some() {
            flags |= FLAG_S;
        }
        if self.key_length == PskKeyLength::Aes256 {
            flags |= FLAG_H;
        }
        flags
    }
}

impl Serialize for GreHeader {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        GRE_BASE_LEN
            + [
                self.checksum.is_some(),
                self.nonce.is_some(),
                self.sequence.is_some(),
            ]
            .into_iter()
            .filter(|present| *present)
            .count()
                * GRE_OPTION_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let mut w = Writer::new(buf);
        w.u16(self.flags(), "gre_flags")?;
        w.u16(self.protocol_type.get(), "protocol_type")?;
        if let Some(c) = self.checksum {
            w.u16(c.checksum, "gre_checksum")?;
            w.u16(c.reserved1.get() as u16, "gre_reserved1")?;
        }
        if let Some(n) = self.nonce {
            w.u32(n.get(), "gre_key")?;
        }
        if let Some(s) = self.sequence {
            w.u32(s.get(), "gre_sequence")?;
        }
        Ok(w.position())
    }
}

/// A tunnel packet: its GRE header and the payload after it, which is
/// ciphertext when the header carries a nonce (§7: the header is sent in the
/// clear, everything after it is encrypted). Decode a clear payload with
/// [`TunnelPayload::parse_for`](super::TunnelPayload::parse_for).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrePacket<'a> {
    /// The header.
    pub header: GreHeader,
    /// Everything after the header.
    pub body: &'a [u8],
}

impl<'a> Parse<'a> for GrePacket<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (header, len) = GreHeader::parse_prefix(bytes)?;
        let body = bytes
            .get(len..)
            .ok_or(BufferTooShort::new(len, bytes.len(), "gre_header"))?;
        Ok(Self { header, body })
    }
}

impl Serialize for GrePacket<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.header.serialized_len() + self.body.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let at = self.header.serialize_into(buf)?;
        let mut w = Writer::at(buf, at);
        w.bytes(self.body, "gre_payload")?;
        Ok(w.position())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn librist_data_header_has_sequence_and_rv_2022() {
        let bytes = [0x10, 0x10, 0xCC, 0xE0, 0, 0, 0, 0x13];
        let h = GreHeader::parse(&bytes).unwrap();
        assert_eq!(h.protocol_type, ProtocolType::Vsf);
        assert_eq!(h.rist_version, RistVersion::Tr2022);
        assert_eq!(h.sequence, Some(TunnelSeq::new(0x13)));
        assert_eq!(h.nonce, None);
        assert_eq!(h.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn every_optional_word_and_reserved_bit_round_trips() {
        let bytes = [
            0xFF, 0xF8, 0x12, 0x34, 0xAB, 0xCD, 0x00, 0x01, 0x80, 0, 0, 1, 0, 0, 0, 2,
        ];
        let h = GreHeader::parse(&bytes).unwrap();
        assert_eq!(h.serialized_len(), bytes.len());
        assert_eq!(h.key_length, PskKeyLength::Aes256);
        assert_eq!(
            h.rist_version,
            RistVersion::Reserved(FieldValue::from_bits(7))
        );
        assert!(!h.rist_version.is_processable());
        assert_eq!(h.nonce.unwrap().passphrase(), PassphraseSlot::Odd);
        assert_eq!(h.reserved_bit1.get(), 1);
        assert_eq!(h.reserved0.get(), 0x1F);
        assert_eq!(h.checksum.unwrap().reserved1.get(), 1);
        assert_eq!(h.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn a_nonzero_gre_version_is_refused() {
        assert_eq!(
            GreHeader::parse(&[0x00, 0x01, 0x88, 0x0B]).unwrap_err(),
            Error::UnsupportedVersion(UnsupportedVersion::new("GRE", 1))
        );
    }

    #[test]
    fn rfc2784_discard_bits_are_1_4_and_5_only() {
        for (byte0, discard) in [
            (0x40, true),
            (0x08, true),
            (0x04, true),
            (0x02, false),
            (0x01, false),
            (0x30, false),
        ] {
            let h = GreHeader::parse(&[byte0, 0x10, 0xCC, 0xE0, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap();
            assert_eq!(h.discard_per_rfc2784(), discard, "{byte0:#04x}");
        }
        let h = GreHeader::new(ProtocolType::Vsf, RistVersion::CURRENT)
            .with_key_length(PskKeyLength::Aes256);
        assert_eq!(h.try_to_bytes().unwrap(), [0x00, 0x50, 0xCC, 0xE0]);
    }

    #[test]
    fn a_truncated_optional_word_is_too_short() {
        assert!(matches!(
            GreHeader::parse(&[0x30, 0x10, 0xCC, 0xE0, 0, 0, 0, 1, 0, 0]),
            Err(Error::BufferTooShort(_))
        ));
    }

    #[test]
    fn rv_classification_follows_5_1() {
        for (bits, processable) in [(0, true), (3, true), (4, true), (5, false), (6, false)] {
            assert_eq!(RistVersion::from_bits(bits).is_processable(), processable);
        }
        assert!(!RistVersion::Tr2020.signals_key_length());
        assert!(RistVersion::Tr2021.signals_key_length());
        assert_eq!(
            alloc::format!("{}", RistVersion::from_bits(5)),
            "reserved(0x05)"
        );
        assert_eq!(alloc::format!("{}", RistVersion::CURRENT), "TR-06-2:2022");
    }

    #[test]
    fn protocol_types_round_trip_their_ethertype() {
        for v in [0x0800, 0x888E, 0x88B5, 0x88B6, 0xCCE0, 0x86DD] {
            assert_eq!(ProtocolType::new(v).get(), v);
        }
        assert_eq!(
            alloc::format!("{}", ProtocolType::new(0x86DD)),
            "other(0x86DD)"
        );
        assert_eq!(alloc::format!("{}", ProtocolType::Vsf), "VSF");
        assert_eq!(
            ProtocolType::Other(0xCCE0),
            ProtocolType::Vsf,
            "equality is by value"
        );
        assert_eq!(
            RistVersion::Reserved(FieldValue::from_bits(2)),
            RistVersion::Tr2022
        );
        let set: alloc::collections::BTreeSet<u16> =
            [ProtocolType::Other(0x0800), ProtocolType::Ipv4]
                .iter()
                .map(|p| p.get())
                .collect();
        assert_eq!(set.len(), 1);
    }

    #[test]
    fn builders_set_the_flags() {
        let h = GreHeader::new(ProtocolType::Vsf, RistVersion::CURRENT)
            .with_sequence(TunnelSeq::new(7))
            .with_nonce(Nonce::new(0x5249_5354), PskKeyLength::Aes256);
        let bytes = h.try_to_bytes().unwrap();
        assert_eq!(
            bytes,
            vec![0x30, 0x50, 0xCC, 0xE0, 0x52, 0x49, 0x53, 0x54, 0, 0, 0, 7]
        );
        assert_eq!(GreHeader::parse(&bytes).unwrap(), h);
        assert_eq!(Nonce::new(1).passphrase(), PassphraseSlot::Even);
        assert_eq!(Nonce::new(0x0102_0304).salt(), [1, 2, 3, 4]);
        assert_eq!(
            alloc::format!("{:?}", Nonce::new(0xAB)),
            "Nonce(0x000000AB)"
        );
        assert_eq!(PskKeyLength::Aes256.key_bytes(), 32);
        assert_eq!(alloc::format!("{}", PskKeyLength::Aes128), "AES-128");
        assert_eq!(alloc::format!("{}", PassphraseSlot::Odd), "odd");
    }

    #[test]
    fn packet_keeps_the_body_after_the_header() {
        let bytes = [0x00, 0x10, 0x08, 0x00, 0x45, 0x00];
        let p = GrePacket::parse(&bytes).unwrap();
        assert_eq!(p.header.protocol_type, ProtocolType::Ipv4);
        assert_eq!(p.body, &[0x45, 0x00]);
        assert_eq!(p.try_to_bytes().unwrap(), bytes);
        let (_, len) = GreHeader::parse_prefix(&bytes).unwrap();
        assert_eq!(len, GRE_BASE_LEN);
    }
}
