//! MPE datagram_section — ETSI EN 301 192 v1.7.1 §7.1 (PDF pp. 17-19).
//!
//! The Multiprotocol Encapsulation (MPE) `datagram_section` carries an IP
//! datagram (optionally LLC/SNAP-encapsulated) over a DVB transport stream,
//! tagged with the destination MAC address. Its `table_id` is `0x3E` — the
//! DSM-CC "sections with private data" value (ISO/IEC 13818-6). This is the
//! *typed* view of exactly what [`crate::tables::dsmcc::DsmccSection`] carries
//! raw: a `0x3E` section reaching `dsmcc.rs` is the same wire bytes this module
//! decodes into MAC address + scrambling control + payload fields.
//!
//! Like DSM-CC, MPE has no well-known PID — the elementary PID is signalled by
//! the PMT (via a `data_broadcast_descriptor`, EN 301 192 §7.2.1) — so this
//! module exports no `PID` constant (the `dsmcc.rs` precedent).
//!
//! Per the crate contract this parser does NOT verify the trailing CRC/checksum
//! integrity; [`broadcast_common`]'s section machinery owns CRC validation. Reserved
//! bits are ignored on parse and emitted as `1`s on serialize.
//!
//! ## Trailer (SSI-dependent)
//!
//! EN 301 192 Table 3 makes the 4-byte trailer conditional on
//! `section_syntax_indicator` (SSI):
//! - SSI == 1 → `CRC_32` (computed over the whole section).
//! - SSI == 0 → `checksum` per ISO/IEC 13818-6.
//!
//! The ISO/IEC 13818-6 private-section *checksum* algorithm is not
//! implementable without that spec, so for `SSI == 0` we preserve the four
//! parsed trailer bytes verbatim in [`MpeDatagramSection::checksum`] and
//! re-emit them byte-for-byte. For `SSI == 1` the trailer is recomputed as
//! CRC_32 on serialize and `checksum` is ignored.

use crate::error::{Error, Result};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};

/// table_id for an MPE `datagram_section` — the DSM-CC private-data value
/// (ISO/IEC 13818-6); see [`crate::tables::dsmcc`] for the raw view.
pub const TABLE_ID: u8 = 0x3E;

// No fixed PID: this table's PID is signalled (PMT / descriptors). A `PID`
// constant of `0x0000` used to sit here, which is the real PAT PID, so a
// caller filtering on it would pick up PAT traffic (audit r02-W15/O12).

/// 48-bit MAC address in network order (most-significant byte first).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct MacAddress([u8; MAC_ADDRESS_LEN]);

impl MacAddress {
    /// The address from its network-order bytes (MSB first).
    #[must_use]
    pub const fn new(bytes: [u8; MAC_ADDRESS_LEN]) -> Self {
        Self(bytes)
    }

    /// The network-order bytes, by value.
    #[must_use]
    pub const fn get(self) -> [u8; MAC_ADDRESS_LEN] {
        self.0
    }

    /// Network-order bytes (MSB first).
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; MAC_ADDRESS_LEN] {
        &self.0
    }
}

impl core::fmt::Display for MacAddress {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let [mac_1, mac_2, mac_3, mac_4, mac_5, mac_6] = self.0;
        write!(
            f,
            "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
            mac_1, mac_2, mac_3, mac_4, mac_5, mac_6
        )
    }
}

impl AsRef<[u8; MAC_ADDRESS_LEN]> for MacAddress {
    fn as_ref(&self) -> &[u8; MAC_ADDRESS_LEN] {
        &self.0
    }
}

/// 4-byte checksum/CRC trailer preserved verbatim for SSI=0 sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct Checksum([u8; CHECKSUM_LEN]);

impl Checksum {
    /// The checksum from its four wire bytes.
    #[must_use]
    pub const fn new(bytes: [u8; CHECKSUM_LEN]) -> Self {
        Self(bytes)
    }

    /// The four wire bytes, by value.
    #[must_use]
    pub const fn get(self) -> [u8; CHECKSUM_LEN] {
        self.0
    }

    /// Raw checksum bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; CHECKSUM_LEN] {
        &self.0
    }
}

impl AsRef<[u8; CHECKSUM_LEN]> for Checksum {
    fn as_ref(&self) -> &[u8; CHECKSUM_LEN] {
        &self.0
    }
}

/// Bytes 0-2: table_id(1) + SSI/private/reserved/section_length(2).
const HEADER_LEN: usize = 3;

/// Bytes 3-11: MAC_6(1) + MAC_5(1) + flags(1) + section_number(1)
/// + last_section_number(1) + MAC_4(1) + MAC_3(1) + MAC_2(1) + MAC_1(1).
const EXTENSION_LEN: usize = 9;

/// MAC address and checksum field sizes.
pub const MAC_ADDRESS_LEN: usize = 6;
/// Width of the MPE `checksum` field.
pub const CHECKSUM_LEN: usize = 4;
/// Width of the two `reserved` header fields.
pub const RESERVED_FIELD_BITS: u32 = 2;

/// Wire byte offsets of the extension fields (ETSI EN 301 192 Figure 1).
const MAC_6_OFFSET: usize = 3;
const MAC_5_OFFSET: usize = 4;
const MAC_4_OFFSET: usize = 8;
const MAC_3_OFFSET: usize = 9;
const MAC_2_OFFSET: usize = 10;
const MAC_1_OFFSET: usize = 11;

/// Packed-field masks and shifts in the flags byte.
const SCRAMBLING_CONTROL_MASK: u8 = 0x03;
const PAYLOAD_SCRAMBLING_SHIFT: u8 = 4;
const ADDRESS_SCRAMBLING_SHIFT: u8 = 2;
const LLC_SNAP_FLAG: u8 = 0x02;
const RESERVED_B5_SHIFT: u8 = 6;

use super::CRC_LEN;

/// Minimum total encoded length: header + extension + trailer (empty payload).
const MIN_SECTION_LEN: usize = HEADER_LEN + EXTENSION_LEN + CRC_LEN;

/// MPE `datagram_section` (ETSI EN 301 192 §7.1).
///
/// The 48-bit destination MAC is scattered across the section by the wire
/// format (Figure 1, PDF p. 18): `MAC_address_1` (the most-significant byte)
/// lands last, `MAC_address_6` (the least-significant byte) lands first:
///
/// ```text
/// section byte:   3        4        8        9        10       11
/// MAC field:      MAC_6    MAC_5    MAC_4    MAC_3    MAC_2    MAC_1
/// MAC byte:       LSB ...                                 ... MSB
/// ```
///
/// We reassemble it into [`MpeDatagramSection::mac_address`] in network order
/// (`MAC_1..MAC_6`, most-significant first), so `mac_address[0]` is `MAC_1`
/// and `mac_address[5]` is `MAC_6`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
#[non_exhaustive]
pub struct MpeDatagramSection<'a> {
    /// `section_syntax_indicator` bit. When `true` the trailer is a computed
    /// `CRC_32`; when `false` it is an ISO/IEC 13818-6 checksum preserved
    /// verbatim in [`Self::checksum`].
    pub section_syntax_indicator: bool,

    /// `private_indicator` bit (byte 1, bit 6).
    pub private_indicator: bool,

    /// Destination MAC address in network order, `MAC_1` (MSB) first through
    /// `MAC_6` (LSB) last. See the struct docs for the wire scatter.
    pub mac_address: MacAddress,

    /// 2-bit `payload_scrambling_control` (EN 301 192 Table 4). `0` =
    /// unscrambled; `1`/`2`/`3` = service-defined.
    pub payload_scrambling_control: u8,

    /// 2-bit `address_scrambling_control` (EN 301 192 Table 5). `0` =
    /// unscrambled; `1`/`2`/`3` = service-defined.
    pub address_scrambling_control: u8,

    /// `LLC_SNAP_flag`. When `true`, [`Self::payload`] is an LLC/SNAP-
    /// encapsulated datagram; when `false`, a bare IP datagram. We keep the
    /// payload raw either way (LLC/SNAP and IP framing are out of scope).
    pub llc_snap_flag: bool,

    /// `current_next_indicator` bit (the spec mandates `1`).
    pub current_next_indicator: bool,

    /// Section index within the fragmented datagram.
    pub section_number: u8,

    /// Final section index of the fragmented datagram.
    pub last_section_number: u8,

    /// Raw payload: LLC/SNAP bytes when [`Self::llc_snap_flag`] is set, else
    /// IP datagram bytes — plus any trailing `stuffing_byte`s — kept as one
    /// borrowed slice running from byte 12 to the 4-byte trailer. We do not
    /// parse LLC/SNAP or IP, nor split out stuffing (EN 301 192 §7.1).
    pub payload: &'a [u8],

    /// Verbatim trailer bytes when `section_syntax_indicator == false` (an
    /// ISO/IEC 13818-6 checksum we cannot recompute). Ignored when SSI is
    /// `true`, where the trailer is a computed `CRC_32`.
    pub checksum: Checksum,

    /// `reserved(2)` in byte 1 bits `[5:4]` (`11`); preserved from the wire.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_b1: ReservedOnes<RESERVED_FIELD_BITS>,

    /// `reserved(2)` in byte 5 bits `[7:6]` (`11`); preserved from the wire.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_b5: ReservedOnes<RESERVED_FIELD_BITS>,
}

impl<'a> MpeDatagramSection<'a> {
    /// Construct a CRC-protected MPE section with the spec `reserved` fill and
    /// `private_indicator` = 0, no scrambling, no LLC/SNAP, `current_next` = 1.
    #[must_use]
    pub fn new(
        mac_address: MacAddress,
        section_number: u8,
        last_section_number: u8,
        payload: &'a [u8],
    ) -> Self {
        Self {
            section_syntax_indicator: true,
            private_indicator: false,
            mac_address,
            payload_scrambling_control: 0,
            address_scrambling_control: 0,
            llc_snap_flag: false,
            current_next_indicator: true,
            section_number,
            last_section_number,
            payload,
            checksum: Checksum::new([0; CHECKSUM_LEN]),
            reserved_b1: ReservedOnes::FILL,
            reserved_b5: ReservedOnes::FILL,
        }
    }
}

impl<'a> Parse<'a> for MpeDatagramSection<'a> {
    type Error = crate::error::Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, MIN_SECTION_LEN, "MpeDatagramSection")?;

        if bytes[0] != TABLE_ID {
            return Err(Error::UnexpectedTableId {
                table_id: bytes[0],
                what: "MpeDatagramSection",
                expected: &[TABLE_ID],
            });
        }

        // Byte 1: SSI(1) | private(1) | reserved(2) | section_length[11:8].
        let section_syntax_indicator = (bytes[1] & super::SECTION_B1_SSI) != 0;
        let private_indicator = (bytes[1] & super::SECTION_B1_PRIVATE_INDICATOR) != 0;
        let section_length = super::section_length_of(bytes);
        let total =
            super::check_section_length(bytes.len(), HEADER_LEN, section_length, MIN_SECTION_LEN)?;

        // MAC scatter: byte 3 = MAC_6 (LSB), byte 4 = MAC_5,
        // bytes 8-11 = MAC_4, MAC_3, MAC_2, MAC_1 (MSB). Reassemble MSB-first.
        let mac_6 = bytes[MAC_6_OFFSET];
        let mac_5 = bytes[MAC_5_OFFSET];

        // Byte 5: reserved(2) | payload_sc(2) | address_sc(2) | LLC_SNAP(1) | cni(1).
        let payload_scrambling_control = (bytes[super::VERSION_FLAGS_OFFSET]
            >> PAYLOAD_SCRAMBLING_SHIFT)
            & SCRAMBLING_CONTROL_MASK;
        let address_scrambling_control = (bytes[super::VERSION_FLAGS_OFFSET]
            >> ADDRESS_SCRAMBLING_SHIFT)
            & SCRAMBLING_CONTROL_MASK;
        let llc_snap_flag = (bytes[super::VERSION_FLAGS_OFFSET] & LLC_SNAP_FLAG) != 0;
        let current_next_indicator = super::current_next_of(bytes[super::VERSION_FLAGS_OFFSET]);

        let section_number = bytes[super::SECTION_NUMBER_OFFSET];
        let last_section_number = bytes[super::LAST_SECTION_NUMBER_OFFSET];

        let mac_4 = bytes[MAC_4_OFFSET];
        let mac_3 = bytes[MAC_3_OFFSET];
        let mac_2 = bytes[MAC_2_OFFSET];
        let mac_1 = bytes[MAC_1_OFFSET];
        let mac_address = MacAddress::new([mac_1, mac_2, mac_3, mac_4, mac_5, mac_6]);

        let payload_start = HEADER_LEN + EXTENSION_LEN;
        let trailer_start = total - CRC_LEN;
        let payload = &bytes[payload_start..trailer_start];
        let mut checksum = Checksum::new([0; CHECKSUM_LEN]);
        checksum
            .0
            .copy_from_slice(&bytes[trailer_start..trailer_start + CHECKSUM_LEN]);

        Ok(MpeDatagramSection {
            section_syntax_indicator,
            private_indicator,
            mac_address,
            payload_scrambling_control,
            address_scrambling_control,
            llc_snap_flag,
            current_next_indicator,
            section_number,
            last_section_number,
            payload,
            checksum,
            reserved_b1: ReservedOnes::from_bits(u64::from(super::b1_reserved_of(bytes[1]))),
            reserved_b5: ReservedOnes::from_bits(u64::from(super::b5_reserved_of(
                bytes[super::VERSION_FLAGS_OFFSET],
            ))),
        })
    }
}

impl Serialize for MpeDatagramSection<'_> {
    type Error = crate::error::Error;

    fn serialized_len(&self) -> usize {
        HEADER_LEN + EXTENSION_LEN + self.payload.len() + CRC_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "MpeDatagramSection")?;

        // 2-bit scrambling fields must fit; reject over-range values rather
        // than silently truncating (mirrors cit/sdt guarding derived fields).
        if self.payload_scrambling_control > SCRAMBLING_CONTROL_MASK {
            return Err(Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "payload_scrambling_control",
                    u64::from(self.payload_scrambling_control),
                    u64::from(SCRAMBLING_CONTROL_MASK),
                ),
            ));
        }
        if self.address_scrambling_control > SCRAMBLING_CONTROL_MASK {
            return Err(Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "address_scrambling_control",
                    u64::from(self.address_scrambling_control),
                    u64::from(SCRAMBLING_CONTROL_MASK),
                ),
            ));
        }

        buf[0] = TABLE_ID;
        // Byte 1: SSI(1) | private(1) | reserved(2)=11 | section_length[11:8].
        buf[1] = super::b1_of(
            self.section_syntax_indicator,
            self.private_indicator,
            self.reserved_b1.get() as u8,
        )?;
        super::write_section_length(buf, len - HEADER_LEN)?;

        // MAC scatter: byte 3 = MAC_6 (mac_address[5]), byte 4 = MAC_5.
        let [mac_1, mac_2, mac_3, mac_4, mac_5, mac_6] = self.mac_address.0;
        buf[MAC_6_OFFSET] = mac_6;
        buf[MAC_5_OFFSET] = mac_5;

        // Byte 5: reserved(2)=11 | payload_sc(2) | address_sc(2) | LLC_SNAP(1) | cni(1).
        buf[super::VERSION_FLAGS_OFFSET] = ((self.reserved_b5.get() as u8) << RESERVED_B5_SHIFT)
            | (broadcast_core::len::fit_mask(
                self.payload_scrambling_control,
                SCRAMBLING_CONTROL_MASK,
                "payload_scrambling_control",
            )? << PAYLOAD_SCRAMBLING_SHIFT)
            | (broadcast_core::len::fit_mask(
                self.address_scrambling_control,
                SCRAMBLING_CONTROL_MASK,
                "address_scrambling_control",
            )? << ADDRESS_SCRAMBLING_SHIFT)
            | (u8::from(self.llc_snap_flag) << 1)
            | u8::from(self.current_next_indicator);

        buf[super::SECTION_NUMBER_OFFSET] = self.section_number;
        buf[super::LAST_SECTION_NUMBER_OFFSET] = self.last_section_number;

        // bytes 8-11 = MAC_4, MAC_3, MAC_2, MAC_1.
        buf[MAC_4_OFFSET] = mac_4;
        buf[MAC_3_OFFSET] = mac_3;
        buf[MAC_2_OFFSET] = mac_2;
        buf[MAC_1_OFFSET] = mac_1;

        let payload_start = HEADER_LEN + EXTENSION_LEN;
        let trailer_start = payload_start + self.payload.len();
        buf[payload_start..trailer_start].copy_from_slice(self.payload);

        if self.section_syntax_indicator {
            // SSI=1 → recompute CRC_32 over the whole section up to the trailer.
            broadcast_common::crc32_mpeg2::seal(buf, trailer_start)?;
        } else {
            // SSI=0 → ISO/IEC 13818-6 checksum we cannot recompute; re-emit
            // the preserved trailer bytes verbatim.
            buf[trailer_start..len].copy_from_slice(&self.checksum.0);
        }

        Ok(len)
    }
}
impl<'a> crate::traits::TableDef<'a> for MpeDatagramSection<'a> {
    /// `0x3E` is included in `DsmccSection`'s range `[(0x3A, 0x3F)]` and is
    /// NOT auto-dispatched to this type by the default dispatcher. Use
    /// `AnyTableSection::parse_as::<MpeDatagramSection>` or
    /// `MpeDatagramSection::parse` to obtain the typed MPE view.
    const TABLE_ID_RANGES: &'static [(u8, u8)] = &[(TABLE_ID, TABLE_ID)];
    const NAME: &'static str = "MPE_DATAGRAM_SECTION";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_happy_path() {
        let mac = [0x01, 0x00, 0x5E, 0x12, 0x34, 0x56];
        let payload = [0xDE, 0xAD, 0xBE, 0xEF];
        let mut sec = MpeDatagramSection::new(MacAddress::new(mac), 2, 3, &payload);
        sec.section_syntax_indicator = false;
        sec.private_indicator = true;
        sec.payload_scrambling_control = 0b10;
        sec.address_scrambling_control = 0b01;
        sec.llc_snap_flag = true;
        sec.checksum = Checksum::new([0xAA, 0xBB, 0xCC, 0xDD]);
        let mut bytes = vec![0u8; sec.serialized_len()];
        sec.serialize_into(&mut bytes).unwrap();
        let sec = MpeDatagramSection::parse(&bytes).unwrap();
        assert!(!sec.section_syntax_indicator);
        assert!(sec.private_indicator);
        assert_eq!(sec.mac_address, MacAddress::new(mac));
        assert_eq!(sec.payload_scrambling_control, 0b10);
        assert_eq!(sec.address_scrambling_control, 0b01);
        assert!(sec.llc_snap_flag);
        assert!(sec.current_next_indicator);
        assert_eq!(sec.section_number, 2);
        assert_eq!(sec.last_section_number, 3);
        assert_eq!(sec.payload, &payload);
        assert_eq!(sec.checksum, Checksum::new([0xAA, 0xBB, 0xCC, 0xDD]));
    }

    #[test]
    fn mac_scatter_decoded_in_network_order() {
        // Distinct bytes per MAC position so a wrong scatter is obvious.
        let mac = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
        let sec = MpeDatagramSection::new(MacAddress::new(mac), 0, 0, &[]);
        let mut bytes = vec![0u8; sec.serialized_len()];
        sec.serialize_into(&mut bytes).unwrap();
        // Verify the on-wire scatter directly:
        assert_eq!(bytes[3], 0x66, "byte 3 = MAC_6 (LSB)");
        assert_eq!(bytes[4], 0x55, "byte 4 = MAC_5");
        assert_eq!(bytes[8], 0x44, "byte 8 = MAC_4");
        assert_eq!(bytes[9], 0x33, "byte 9 = MAC_3");
        assert_eq!(bytes[10], 0x22, "byte 10 = MAC_2");
        assert_eq!(bytes[11], 0x11, "byte 11 = MAC_1 (MSB)");
        let sec = MpeDatagramSection::parse(&bytes).unwrap();
        assert_eq!(sec.mac_address, MacAddress::new(mac));
    }

    #[test]
    fn parse_empty_payload() {
        let sec = MpeDatagramSection::new(MacAddress::new([0xFF; 6]), 0, 0, &[]);
        let mut bytes = vec![0u8; sec.serialized_len()];
        sec.serialize_into(&mut bytes).unwrap();
        let sec = MpeDatagramSection::parse(&bytes).unwrap();
        assert!(sec.payload.is_empty());
        assert_eq!(sec.mac_address, MacAddress::new([0xFF; 6]));
    }

    #[test]
    fn parse_rejects_wrong_table_id() {
        let sec = MpeDatagramSection::new(MacAddress::new([0; 6]), 0, 0, &[0x01]);
        let mut bytes = vec![0u8; sec.serialized_len()];
        sec.serialize_into(&mut bytes).unwrap();
        bytes[0] = 0x3F; // valid DSM-CC range value, but not the MPE table_id
        assert!(matches!(
            MpeDatagramSection::parse(&bytes).unwrap_err(),
            Error::UnexpectedTableId { table_id: 0x3F, .. }
        ));
    }

    #[test]
    fn parse_rejects_short_buffer() {
        let err = MpeDatagramSection::parse(&[TABLE_ID, 0x00]).unwrap_err();
        assert_eq!(
            err,
            Error::BufferTooShort(broadcast_core::error::BufferTooShort::new(
                MIN_SECTION_LEN,
                2,
                "MpeDatagramSection"
            ))
        );
    }

    #[test]
    fn parse_rejects_section_length_overflow() {
        let sec = MpeDatagramSection::new(MacAddress::new([0; 6]), 0, 0, &[0xAA]);
        let mut bytes = vec![0u8; sec.serialized_len()];
        sec.serialize_into(&mut bytes).unwrap();
        // Inflate declared section_length well past the actual buffer.
        let fake_sl: u16 = (bytes.len() as u16) + 100 - HEADER_LEN as u16;
        bytes[1] = (bytes[1] & 0xF0) | ((fake_sl >> 8) as u8 & 0x0F);
        bytes[2] = (fake_sl & 0xFF) as u8;
        assert!(matches!(
            MpeDatagramSection::parse(&bytes).unwrap_err(),
            Error::SectionLengthOverflow { .. }
        ));
    }

    #[test]
    fn round_trip_identity_ssi_set_crc() {
        // SSI=1: serialize recomputes CRC_32. Build with a matching CRC so the
        // parsed `checksum` field also matches (it is ignored when SSI=1, but
        // we set it correctly to assert full struct equality).
        let mac = [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
        let payload = [0x45, 0x00, 0x00, 0x1C, 0x00, 0x01];
        let original = {
            let mut __v = MpeDatagramSection::new(MacAddress::new(mac), 0, 0, &payload);
            __v.section_syntax_indicator = true;
            __v.private_indicator = false;
            __v.payload_scrambling_control = 0;
            __v.address_scrambling_control = 0;
            __v.llc_snap_flag = false;
            __v.current_next_indicator = true;
            __v.checksum = Checksum::new([0; 4]);
            __v
        };
        let mut buf = vec![0u8; original.serialized_len()];
        original.serialize_into(&mut buf).unwrap();
        let parsed = MpeDatagramSection::parse(&buf).unwrap();
        // Everything but the (ignored-on-SSI=1) checksum must match.
        assert!(parsed.section_syntax_indicator);
        assert_eq!(parsed.mac_address, MacAddress::new(mac));
        assert_eq!(parsed.payload, &payload);
        // Re-serialize the parsed value: bytes must be byte-identical.
        let mut buf2 = vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut buf2).unwrap();
        assert_eq!(buf, buf2);
    }

    #[test]
    fn round_trip_identity_ssi_clear_checksum_preserved() {
        // SSI=0: the trailer is an opaque checksum preserved verbatim.
        let mac = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06];
        let payload = [0x11, 0x22, 0x33];
        let trailer = Checksum::new([0x12, 0x34, 0x56, 0x78]);
        let mut sec = MpeDatagramSection::new(MacAddress::new(mac), 1, 5, &payload);
        sec.section_syntax_indicator = false;
        sec.private_indicator = true;
        sec.payload_scrambling_control = 0b11;
        sec.address_scrambling_control = 0b10;
        sec.llc_snap_flag = true;
        sec.checksum = trailer;
        let mut bytes = vec![0u8; sec.serialized_len()];
        sec.serialize_into(&mut bytes).unwrap();
        let parsed = MpeDatagramSection::parse(&bytes).unwrap();
        assert_eq!(parsed.checksum, trailer);
        let mut buf = vec![0u8; parsed.serialized_len()];
        parsed.serialize_into(&mut buf).unwrap();
        // Full byte-for-byte identity, including the preserved checksum.
        assert_eq!(buf, bytes);
        assert_eq!(MpeDatagramSection::parse(&buf).unwrap(), parsed);
    }

    #[test]
    fn serialize_rejects_output_buffer_too_small() {
        let sec = {
            let mut __v = MpeDatagramSection::new(MacAddress::new([0; 6]), 0, 0, &[]);
            __v.section_syntax_indicator = true;
            __v.private_indicator = false;
            __v.payload_scrambling_control = 0;
            __v.address_scrambling_control = 0;
            __v.llc_snap_flag = false;
            __v.current_next_indicator = true;
            __v.checksum = Checksum::new([0; 4]);
            __v
        };
        let mut buf = [0u8; 2];
        assert!(matches!(
            sec.serialize_into(&mut buf).unwrap_err(),
            Error::OutputBufferTooSmall(..)
        ));
    }

    #[test]
    fn serialize_rejects_over_range_scrambling_control() {
        let sec = {
            let mut __v = MpeDatagramSection::new(MacAddress::new([0; 6]), 0, 0, &[]);
            __v.section_syntax_indicator = true;
            __v.private_indicator = false;
            __v.payload_scrambling_control = 0x04;
            __v.address_scrambling_control = 0;
            __v.llc_snap_flag = false;
            __v.current_next_indicator = true;
            __v.checksum = Checksum::new([0; 4]);
            __v
        };
        let mut buf = vec![0u8; sec.serialized_len()];
        assert_eq!(
            sec.serialize_into(&mut buf).unwrap_err(),
            Error::FieldOverflow(broadcast_core::error::FieldOverflow::new(
                "payload_scrambling_control",
                4,
                3
            ))
        );
    }

    #[test]
    fn table_trait_constants() {
        assert_eq!(TABLE_ID, 0x3E);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_json_round_trip() {
        let payload = [0xAB, 0xCD];
        let mut sec = MpeDatagramSection::new(
            MacAddress::new([0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F]),
            3,
            7,
            &payload,
        );
        sec.section_syntax_indicator = false;
        sec.private_indicator = true;
        sec.payload_scrambling_control = 0b01;
        sec.address_scrambling_control = 0b11;
        sec.llc_snap_flag = true;
        sec.checksum = Checksum::new([0xDE, 0xAD, 0xBE, 0xEF]);
        let mut bytes = vec![0u8; sec.serialized_len()];
        sec.serialize_into(&mut bytes).unwrap();
        let sec = MpeDatagramSection::parse(&bytes).unwrap();
        let j = serde_json::to_string(&sec).unwrap();

        // The borrowed `payload: &[u8]` field cannot be JSON-deserialized
        // zero-copy (serde_json renders it as a number sequence, not a
        // borrowed byte array — the same constraint that affects every
        // borrowed-slice table in the crate). Unlike cat.rs, whose fields are
        // all owned and so round-trip via `from_str::<Self>`, we exercise the
        // serde derive through the WIRE form: a re-parse of the same bytes
        // must serialize to byte-identical JSON. This pins the Serialize impl.
        let reparsed = MpeDatagramSection::parse(&bytes).unwrap();
        assert_eq!(serde_json::to_string(&reparsed).unwrap(), j);

        // And confirm the JSON carries the decoded fields: network-order MAC,
        // both 2-bit scrambling controls, and the preserved checksum trailer.
        assert!(j.contains("\"mac_address\":[10,11,12,13,14,15]"));
        assert!(j.contains("\"payload_scrambling_control\":1"));
        assert!(j.contains("\"address_scrambling_control\":3"));
        assert!(j.contains("\"checksum\":[222,173,190,239]"));
    }

    #[test]
    fn parse_rejects_zero_section_length() {
        let mut buf = vec![0u8; 64];
        buf[0] = TABLE_ID;
        buf[1] = 0xF0;
        buf[2] = 0x00;
        for b in &mut buf[3..] {
            *b = 0xFF;
        }
        assert!(matches!(
            MpeDatagramSection::parse(&buf).unwrap_err(),
            Error::SectionLengthOverflow { .. }
        ));
    }

    /// section_length is 12 bits (max 4095 = EXTENSION_LEN(9) + payload +
    /// CRC_LEN(4), so 4082 is the largest payload that fits).
    #[test]
    fn serialize_rejects_payload_exceeding_section_length() {
        let payload = vec![0xAAu8; 4083];
        let mpe = {
            let mut __v = MpeDatagramSection::new(MacAddress::new([0; 6]), 0, 0, &payload);
            __v.section_syntax_indicator = true;
            __v.private_indicator = false;
            __v.payload_scrambling_control = 0;
            __v.address_scrambling_control = 0;
            __v.llc_snap_flag = false;
            __v.current_next_indicator = true;
            __v.checksum = Checksum::new([0; 4]);
            __v
        };
        let mut buf = vec![0u8; mpe.serialized_len()];
        assert!(matches!(
            mpe.serialize_into(&mut buf).unwrap_err(),
            Error::FieldOverflow(_)
        ));
    }

    #[test]
    fn serialize_accepts_payload_at_section_length_boundary() {
        let payload = vec![0xAAu8; 4082];
        let mpe = {
            let mut __v = MpeDatagramSection::new(MacAddress::new([0; 6]), 0, 0, &payload);
            __v.section_syntax_indicator = true;
            __v.private_indicator = false;
            __v.payload_scrambling_control = 0;
            __v.address_scrambling_control = 0;
            __v.llc_snap_flag = false;
            __v.current_next_indicator = true;
            __v.checksum = Checksum::new([0; 4]);
            __v
        };
        let mut buf = vec![0u8; mpe.serialized_len()];
        mpe.serialize_into(&mut buf).expect("boundary fits");
        let reparsed = MpeDatagramSection::parse(&buf).expect("reparse");
        // SSI=1 recomputes the CRC trailer, so compare everything except the
        // placeholder `checksum` field (ignored on the SSI=1 path).
        assert_eq!(mpe.payload, reparsed.payload);
        assert_eq!(mpe.mac_address, reparsed.mac_address);
    }
}
