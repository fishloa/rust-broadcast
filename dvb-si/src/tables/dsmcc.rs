//! DSM-CC section parser — ISO/IEC 13818-6 + ETSI EN 301 192 §9.
//!
//! This is intentionally minimal: header framing, table_id dispatch,
//! length check, and carrying the payload as `&[u8]`. Full DSM-CC payload
//! parsing is deliberately out of scope (YAGNI).
//!
//! SSI-dependent trailer: when `section_syntax_indicator == 1` the trailing
//! 4 bytes are a CRC-32 (computed over the whole section); when SSI == 0
//! they are an ISO/IEC 13818-6 checksum preserved verbatim in
//! [`DsmccSection::checksum`]. For SSI=1 the serializer recomputes CRC-32;
//! for SSI=0 the serializer re-emits the preserved checksum bytes.

use crate::error::{Error, Result};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};

/// First table_id in the DSM-CC section range (inclusive).
pub const TABLE_ID_FIRST: u8 = 0x3A;
/// Last table_id in the DSM-CC section range (inclusive).
pub const TABLE_ID_LAST: u8 = 0x3F;
// DSM-CC has no well-known PID. A `PID` constant used to sit here as
// `0x0000`, but that value equals the real PAT PID, so any caller filtering
// on it would silently pick up PAT traffic instead (r02-W15) — removed.

const MIN_HEADER_LEN: usize = 3;
const EXTENSION_HEADER_LEN: usize = 5;
use super::CRC_LEN;

/// Width of the `reserved` header fields.
pub const DSMCC_RESERVED_BITS: u32 = 2;
const MIN_SECTION_LEN: usize = MIN_HEADER_LEN + EXTENSION_HEADER_LEN + CRC_LEN;

/// Trailer checksum length and reserved header-field width.
pub const CHECKSUM_LEN: usize = 4;

/// Byte offsets in the DSM-CC section header.
const EXTENSION_ID_OFFSET: usize = 3;

/// `table_id` of a DSM-CC section carrying stream descriptors.
pub const TABLE_ID_STREAM_DESCRIPTORS: u8 = 0x3D;

/// A DSM-CC section — minimal wrapper that validates header framing
/// and carries the raw payload.
#[derive(Debug, Clone, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
#[non_exhaustive]
pub struct DsmccSection<'a> {
    /// The table_id byte (0x3A..=0x3F).
    pub table_id: u8,
    /// `section_syntax_indicator` bit. When `true` the trailer is a computed
    /// CRC-32; when `false` it is an ISO/IEC 13818-6 checksum preserved
    /// verbatim in [`Self::checksum`].
    pub section_syntax_indicator: bool,
    /// `private_indicator` bit (byte 1, bit 6).
    pub private_indicator: bool,
    /// 16-bit table_id_extension.
    pub extension_id: u16,
    /// 5-bit version_number.
    pub version_number: u8,
    /// current_next_indicator bit.
    pub current_next_indicator: bool,
    /// section_number.
    pub section_number: u8,
    /// last_section_number.
    pub last_section_number: u8,
    /// Raw payload bytes (everything between the extension header and the trailer).
    pub payload: &'a [u8],
    /// Verbatim trailer bytes when `section_syntax_indicator == false` (an
    /// ISO/IEC 13818-6 checksum). Ignored when SSI is `true`, where the
    /// trailer is a computed CRC-32.
    pub checksum: [u8; CHECKSUM_LEN],
    /// `reserved(2)` in byte 1 bits `[5:4]` (`11`); preserved from the wire.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_b1: ReservedOnes<DSMCC_RESERVED_BITS>,
    /// `reserved(2)` in front of `version_number` (`11`); preserved.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_b5: ReservedOnes<DSMCC_RESERVED_BITS>,
}

impl<'a> DsmccSection<'a> {
    /// Construct a CRC-protected (`section_syntax_indicator` = 1,
    /// `private_indicator` = 0) DSM-CC section with the spec `reserved` fill.
    #[must_use]
    pub fn new(
        table_id: u8,
        extension_id: u16,
        version_number: u8,
        current_next_indicator: bool,
        section_number: u8,
        last_section_number: u8,
        payload: &'a [u8],
    ) -> Self {
        Self {
            table_id,
            section_syntax_indicator: true,
            private_indicator: false,
            extension_id,
            version_number,
            current_next_indicator,
            section_number,
            last_section_number,
            payload,
            checksum: [0; CHECKSUM_LEN],
            reserved_b1: ReservedOnes::FILL,
            reserved_b5: ReservedOnes::FILL,
        }
    }
}

impl<'a> DsmccSection<'a> {
    /// The stream descriptor list of a `table_id` 0x3D section, walked in the
    /// stream descriptor tag space (ARIB STD-B24 vol. 3 Table 7-4, TS 102 727
    /// B.2.4.3); `None` for any other `table_id`.
    #[must_use]
    pub fn stream_descriptors(&self) -> Option<crate::descriptors::StreamDescriptorLoop<'a>> {
        (self.table_id == TABLE_ID_STREAM_DESCRIPTORS)
            .then(|| crate::descriptors::StreamDescriptorLoop::new(self.payload))
    }

    /// The `table_id_extension` of a `table_id` 0x3D section typed per TS 102
    /// 727 Table B.32; `None` for any other `table_id`.
    #[must_use]
    pub fn stream_descriptor_selector(
        &self,
    ) -> Option<crate::descriptors::StreamDescriptorSelector> {
        (self.table_id == TABLE_ID_STREAM_DESCRIPTORS)
            .then(|| crate::descriptors::StreamDescriptorSelector::from_u16(self.extension_id))
    }
}

impl PartialEq for DsmccSection<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.table_id == other.table_id
            && self.section_syntax_indicator == other.section_syntax_indicator
            && self.private_indicator == other.private_indicator
            && self.extension_id == other.extension_id
            && self.version_number == other.version_number
            && self.current_next_indicator == other.current_next_indicator
            && self.section_number == other.section_number
            && self.last_section_number == other.last_section_number
            && self.payload == other.payload
            && self.reserved_b1 == other.reserved_b1
            && self.reserved_b5 == other.reserved_b5
            && (self.section_syntax_indicator || self.checksum == other.checksum)
    }
}

impl<'a> Parse<'a> for DsmccSection<'a> {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let min_len = MIN_HEADER_LEN + EXTENSION_HEADER_LEN + CRC_LEN;
        need_in(bytes, min_len, "DsmccSection")?;

        let table_id = bytes[0];
        if !(TABLE_ID_FIRST..=TABLE_ID_LAST).contains(&table_id) {
            return Err(Error::UnexpectedTableId {
                table_id,
                what: "DsmccSection",
                expected: &[TABLE_ID_FIRST, TABLE_ID_LAST],
            });
        }

        let section_syntax_indicator = (bytes[1] & super::SECTION_B1_SSI) != 0;
        let private_indicator = (bytes[1] & super::SECTION_B1_PRIVATE_INDICATOR) != 0;
        let section_length = super::section_length_of(bytes);
        let total = super::check_section_length(
            bytes.len(),
            MIN_HEADER_LEN,
            section_length,
            MIN_SECTION_LEN,
        )?;

        let extension_id = crate::wire::be_u16(bytes, EXTENSION_ID_OFFSET, "dsmcc")?;
        let version_number = super::version_number_of(bytes[super::VERSION_FLAGS_OFFSET]);
        let current_next_indicator = super::current_next_of(bytes[super::VERSION_FLAGS_OFFSET]);
        let section_number = bytes[super::SECTION_NUMBER_OFFSET];
        let last_section_number = bytes[super::LAST_SECTION_NUMBER_OFFSET];

        let payload_start = MIN_HEADER_LEN + EXTENSION_HEADER_LEN;
        let payload_end = total - CRC_LEN;
        let payload = &bytes[payload_start..payload_end];

        let trailer_start = total - CRC_LEN;
        let mut checksum = [0u8; CHECKSUM_LEN];
        checksum.copy_from_slice(&bytes[trailer_start..trailer_start + CHECKSUM_LEN]);

        Ok(DsmccSection {
            table_id,
            section_syntax_indicator,
            private_indicator,
            extension_id,
            version_number,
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

impl Serialize for DsmccSection<'_> {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        MIN_HEADER_LEN + EXTENSION_HEADER_LEN + self.payload.len() + CRC_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "DsmccSection")?;

        let section_length = len - MIN_HEADER_LEN;
        buf[0] = self.table_id;
        // `private_indicator` is parsed independently of
        // `section_syntax_indicator` (both are just bits of byte 1) and must
        // round-trip the same way — unlike PAT/PMT/etc, DSM-CC sections can
        // have SSI=1 with `private_indicator` set (r02-W9: this used to
        // silently force it to 0 whenever SSI was true).
        buf[1] = super::b1_of(
            self.section_syntax_indicator,
            self.private_indicator,
            self.reserved_b1.get() as u8,
        )?;
        super::write_section_length(buf, section_length)?;
        buf[EXTENSION_ID_OFFSET..super::VERSION_FLAGS_OFFSET]
            .copy_from_slice(&self.extension_id.to_be_bytes());
        buf[super::VERSION_FLAGS_OFFSET] = super::b5_of(
            self.reserved_b5.get() as u8,
            self.version_number,
            self.current_next_indicator,
        )?;
        buf[super::SECTION_NUMBER_OFFSET] = self.section_number;
        buf[super::LAST_SECTION_NUMBER_OFFSET] = self.last_section_number;

        let payload_start = MIN_HEADER_LEN + EXTENSION_HEADER_LEN;
        let payload_end = payload_start + self.payload.len();
        buf[payload_start..payload_end].copy_from_slice(self.payload);

        let trailer_start = payload_end;
        if self.section_syntax_indicator {
            broadcast_common::crc32_mpeg2::seal(buf, trailer_start)?;
        } else {
            buf[trailer_start..len].copy_from_slice(&self.checksum);
        }
        Ok(len)
    }
}
impl<'a> crate::traits::TableDef<'a> for DsmccSection<'a> {
    /// Full DSM-CC range including `0x3E` (MPE datagram_section). The typed
    /// [`crate::tables::mpe::MpeDatagramSection`] view of `0x3E` is reachable
    /// type-keyed only (via `AnyTableSection::parse_as` or
    /// `MpeDatagramSection::parse`); the default dispatcher routes `0x3E` here.
    const TABLE_ID_RANGES: &'static [(u8, u8)] = &[(TABLE_ID_FIRST, TABLE_ID_LAST)];
    const NAME: &'static str = "DSM_CC_SECTION";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};

    fn build_dsmcc(table_id: u8, extension_id: u16, version: u8, payload: &[u8]) -> Vec<u8> {
        let section_length: u16 = (EXTENSION_HEADER_LEN + payload.len() + CRC_LEN) as u16;
        let mut v = Vec::new();
        v.push(table_id);
        v.push(super::super::SECTION_B1_FLAGS_PSI | ((section_length >> 8) as u8 & 0x0F));
        v.push((section_length & 0xFF) as u8);
        v.extend_from_slice(&extension_id.to_be_bytes());
        v.push(0xC0 | ((version & 0x1F) << 1) | 0x01);
        v.push(0);
        v.push(0);
        v.extend_from_slice(payload);
        v.extend_from_slice(&[0, 0, 0, 0]);
        v
    }

    #[test]
    fn parse_rejects_wrong_table_id() {
        let mut bytes = build_dsmcc(0x3B, 0x0001, 0, &[]);
        bytes[0] = 0x00;
        let err = DsmccSection::parse(&bytes).unwrap_err();
        assert!(matches!(
            err,
            Error::UnexpectedTableId { table_id: 0x00, .. }
        ));
    }

    #[test]
    fn parse_rejects_table_id_below_range() {
        let bytes = build_dsmcc(0x39, 0x0001, 0, &[]);
        let err = DsmccSection::parse(&bytes).unwrap_err();
        assert!(matches!(
            err,
            Error::UnexpectedTableId { table_id: 0x39, .. }
        ));
    }

    #[test]
    fn parse_rejects_table_id_above_range() {
        let bytes = build_dsmcc(0x40, 0x0001, 0, &[]);
        let err = DsmccSection::parse(&bytes).unwrap_err();
        assert!(matches!(
            err,
            Error::UnexpectedTableId { table_id: 0x40, .. }
        ));
    }

    #[test]
    fn parse_rejects_short_buffer() {
        let err = DsmccSection::parse(&[0x3B, 0x00]).unwrap_err();
        assert!(matches!(err, Error::BufferTooShort(..)));
    }

    /// Regression for r02-W9: `private_indicator` is an independent bit of
    /// byte 1 from `section_syntax_indicator` and must round-trip even when
    /// SSI=1 — previously the serializer forced it to 0 whenever SSI was
    /// true, dropping a set `private_indicator` on re-serialize.
    #[test]
    fn private_indicator_round_trips_when_ssi_is_true() {
        let mut bytes = build_dsmcc(0x3B, 0x1234, 5, &[0xAB]);
        bytes[1] |= 0x40; // set private_indicator (SSI stays 1)
        let sec = DsmccSection::parse(&bytes).expect("parse");
        assert!(sec.section_syntax_indicator);
        assert!(sec.private_indicator);

        let mut out = vec![0u8; sec.serialized_len()];
        sec.serialize_into(&mut out).unwrap();
        assert_eq!(
            out[1] & 0x40,
            0x40,
            "private_indicator bit must be set in the serialized byte 1 when SSI=1"
        );
        let reparsed = DsmccSection::parse(&out).expect("reparse");
        assert!(reparsed.private_indicator);
    }

    #[test]
    fn parse_empty_payload() {
        let bytes = build_dsmcc(0x3B, 0x1234, 5, &[]);
        let sec = DsmccSection::parse(&bytes).expect("parse");
        assert_eq!(sec.table_id, 0x3B);
        assert_eq!(sec.extension_id, 0x1234);
        assert_eq!(sec.version_number, 5);
        assert!(sec.current_next_indicator);
        assert_eq!(sec.section_number, 0);
        assert_eq!(sec.last_section_number, 0);
        assert_eq!(sec.payload.len(), 0);
    }

    #[test]
    fn parse_0x3c_table_id_accepted() {
        let bytes = build_dsmcc(0x3C, 0x0001, 0, &[0xAA, 0xBB]);
        let sec = DsmccSection::parse(&bytes).unwrap();
        assert_eq!(sec.table_id, 0x3C);
        assert_eq!(sec.payload, &[0xAA, 0xBB]);
    }

    #[test]
    fn parse_payload_preserved() {
        let payload = vec![0x01, 0x02, 0x03, 0x04, 0x05];
        let bytes = build_dsmcc(0x3B, 0x0001, 0, &payload);
        let sec = DsmccSection::parse(&bytes).unwrap();
        assert_eq!(sec.payload, &payload[..]);
    }

    #[test]
    fn serialize_round_trip_empty() {
        let sec = {
            let mut __v = DsmccSection::new(0x3B, 0x0001, 0, true, 0, 0, &[]);
            __v.section_syntax_indicator = true;
            __v.private_indicator = false;
            __v.checksum = [0; 4];
            __v
        };
        let mut buf = vec![0u8; sec.serialized_len()];
        sec.serialize_into(&mut buf).unwrap();
        let reparsed = DsmccSection::parse(&buf).unwrap();
        assert_eq!(sec, reparsed);
    }

    #[test]
    fn serialize_round_trip_with_payload() {
        let payload: [u8; 5] = [0xDE, 0xAD, 0xBE, 0xEF, 0x00];
        let sec = {
            let mut __v = DsmccSection::new(0x3C, 0xABCD, 3, true, 1, 2, &payload);
            __v.section_syntax_indicator = true;
            __v.private_indicator = false;
            __v.checksum = [0; 4];
            __v
        };
        let mut buf = vec![0u8; sec.serialized_len()];
        sec.serialize_into(&mut buf).unwrap();
        let reparsed = DsmccSection::parse(&buf).unwrap();
        assert_eq!(sec, reparsed);
    }

    #[test]
    fn serialize_round_trip_ssi_clear_preserves_checksum() {
        let payload: [u8; 3] = [0x01, 0x02, 0x03];
        let checksum: [u8; 4] = [0xAA, 0xBB, 0xCC, 0xDD];
        let sec = {
            let mut __v = DsmccSection::new(0x3B, 0x5678, 1, true, 0, 0, &payload);
            __v.section_syntax_indicator = false;
            __v.private_indicator = true;
            __v.checksum = checksum;
            __v
        };
        let mut buf = vec![0u8; sec.serialized_len()];
        sec.serialize_into(&mut buf).unwrap();
        assert_eq!(&buf[buf.len() - 4..], &checksum);
        let reparsed = DsmccSection::parse(&buf).unwrap();
        assert_eq!(sec, reparsed);
        assert_eq!(reparsed.checksum, checksum);
    }

    #[test]
    fn parse_rejects_zero_section_length() {
        let mut buf = vec![0u8; 64];
        buf[0] = TABLE_ID_FIRST;
        buf[1] = 0xF0;
        buf[2] = 0x00;
        for b in &mut buf[3..] {
            *b = 0xFF;
        }
        assert!(matches!(
            DsmccSection::parse(&buf).unwrap_err(),
            Error::SectionLengthOverflow { .. }
        ));
    }

    /// section_length is 12 bits (max 4095 = EXTENSION_HEADER_LEN(5) +
    /// payload + CRC_LEN(4), so 4086 is the largest payload that fits).
    #[test]
    fn serialize_rejects_payload_exceeding_section_length() {
        let payload = vec![0xAAu8; 4087];
        let sec = {
            let mut __v = DsmccSection::new(0x3B, 1, 0, true, 0, 0, &payload);
            __v.section_syntax_indicator = true;
            __v.private_indicator = false;
            __v.checksum = [0; 4];
            __v
        };
        let mut buf = vec![0u8; sec.serialized_len()];
        assert!(matches!(
            sec.serialize_into(&mut buf).unwrap_err(),
            Error::FieldOverflow(_)
        ));
    }

    #[test]
    fn serialize_accepts_payload_at_section_length_boundary() {
        let payload = vec![0xAAu8; 4086];
        let sec = {
            let mut __v = DsmccSection::new(0x3B, 1, 0, true, 0, 0, &payload);
            __v.section_syntax_indicator = true;
            __v.private_indicator = false;
            __v.checksum = [0; 4];
            __v
        };
        let mut buf = vec![0u8; sec.serialized_len()];
        sec.serialize_into(&mut buf).expect("boundary fits");
        let reparsed = DsmccSection::parse(&buf).expect("reparse");
        assert_eq!(sec, reparsed);
    }
}
