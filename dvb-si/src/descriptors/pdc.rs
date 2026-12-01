//! PDC Descriptor — ETSI EN 300 468 §6.2.30 (tag 0x69, Table 84, PDF p. 97).
//!
//! Programme Delivery Control. Carried inside EIT. Fixed 3-byte body:
//! `reserved_future_use` (4 bits) + `programme_identification_label` (20 bits).
//! The PIL encodes a "day month hour minute" stamp used by VCRs to trigger
//! recording independent of schedule slippage.

use super::descriptor_body;
use crate::error::{Error, Result};
use broadcast_core::len::need_out;
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for PDC_descriptor.
pub const TAG: u8 = 0x69;
/// Length of the header (tag byte + length byte).
pub const HEADER_LEN: usize = 2;
/// Fixed body length: 4 reserved bits + 20-bit PIL = 24 bits = 3 bytes.
pub const BODY_LEN: usize = 3;
/// The programme_identification_label occupies the low 20 bits.
pub const PIL_MASK: u32 = 0x000F_FFFF;
/// Shift of the 4-bit `reserved_future_use` in the 24-bit body.
const RESERVED_SHIFT: u32 = 20;
/// Mask of the 4-bit `reserved_future_use` once shifted down.
const RESERVED_MASK: u8 = 0x0F;
/// Spec default of `reserved_future_use`(4): all ones (EN 300 468
/// V1.4.1-V1.20.1 Table 84; audit `private/specs-verified/dvb/dvb-si/reserved-bits-edition-audit.md`
/// §6.1, class A: stable in every edition).
pub const RESERVED_FUTURE_USE_DEFAULT: ReservedOnes<RESERVED_BITS> =
    ReservedOnes::<RESERVED_BITS>::FILL;
/// Width of the `reserved_future_use` field (4 bits).
pub const RESERVED_BITS: u32 = 4;
/// Packing shift of `day` within `programme_identification_label`.
const DAY_SHIFT: u32 = 15;
/// Packing shift of `month` within `programme_identification_label`.
const MONTH_SHIFT: u32 = 11;
/// Packing shift of `hour` within `programme_identification_label`.
const HOUR_SHIFT: u32 = 6;
/// Body offset of the most significant wire byte.
const TOP_BYTE_OFFSET: usize = 0;
/// Body offset of the middle wire byte.
const MID_BYTE_OFFSET: usize = 1;
/// Body offset of the least significant wire byte.
const LOW_BYTE_OFFSET: usize = 2;

/// PDC Descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PdcDescriptor {
    /// `reserved_future_use`(4) ahead of the PIL (4 bits). Captured on parse and
    /// re-emitted verbatim; [`PdcDescriptor::new`] defaults to
    /// [`RESERVED_FUTURE_USE_DEFAULT`].
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_future_use: ReservedOnes<RESERVED_BITS>,
    /// 20-bit programme_identification_label (day/month/hour/minute packed).
    pub programme_identification_label: u32,
}

impl PdcDescriptor {
    /// Build a descriptor with the spec-default reserved bits (all ones).
    #[must_use]
    pub const fn new(programme_identification_label: u32) -> Self {
        Self {
            reserved_future_use: RESERVED_FUTURE_USE_DEFAULT,
            programme_identification_label,
        }
    }

    /// Day-of-month component of the `programme_identification_label`
    /// (5 bits `[19:15]`, EN 300 468 §6.2.29).
    #[must_use]
    pub fn pil_day(&self) -> u8 {
        ((self.programme_identification_label >> 15) & 0x1F) as u8
    }

    /// Month component (4 bits `[14:11]`).
    #[must_use]
    pub fn pil_month(&self) -> u8 {
        ((self.programme_identification_label >> 11) & 0x0F) as u8
    }

    /// Hour component (5 bits `[10:6]`).
    #[must_use]
    pub fn pil_hour(&self) -> u8 {
        ((self.programme_identification_label >> 6) & 0x1F) as u8
    }

    /// Minute component (6 bits `[5:0]`).
    #[must_use]
    pub fn pil_minute(&self) -> u8 {
        (self.programme_identification_label & 0x3F) as u8
    }

    /// Set the `programme_identification_label` from its day/month/hour/minute
    /// components.
    ///
    /// # Errors
    /// [`ValueOutOfRange`](crate::Error::ValueOutOfRange) if any
    /// component exceeds its bit field (`day` ≤ 31, `month` ≤ 15, `hour` ≤ 31,
    /// `minute` ≤ 63).
    pub fn set_pil(&mut self, day: u8, month: u8, hour: u8, minute: u8) -> crate::Result<()> {
        if day > 0x1F || month > 0x0F || hour > 0x1F || minute > 0x3F {
            return Err(crate::Error::ValueOutOfRange {
                field: "PdcDescriptor::programme_identification_label",
                reason: "a day/month/hour/minute component exceeds its bit field",
            });
        }
        self.programme_identification_label = (u32::from(day) << DAY_SHIFT)
            | (u32::from(month) << MONTH_SHIFT)
            | (u32::from(hour) << HOUR_SHIFT)
            | u32::from(minute);
        Ok(())
    }
}

impl<'a> Parse<'a> for PdcDescriptor {
    type Error = crate::error::Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "PdcDescriptor",
            "unexpected tag for PDC_descriptor",
        )?;
        if body.len() != BODY_LEN {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "PDC_descriptor length must be exactly 3",
            });
        }
        let raw = u32::from_be_bytes([
            0,
            body[TOP_BYTE_OFFSET],
            body[MID_BYTE_OFFSET],
            body[LOW_BYTE_OFFSET],
        ]);
        Ok(Self {
            reserved_future_use: ReservedOnes::from_bits(u64::from(
                ((raw >> RESERVED_SHIFT) as u8) & RESERVED_MASK,
            )),
            programme_identification_label: raw & PIL_MASK,
        })
    }
}

impl Serialize for PdcDescriptor {
    type Error = crate::error::Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + BODY_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        if self.programme_identification_label > PIL_MASK {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "programme_identification_label exceeds 20 bits",
            });
        }
        let len = self.serialized_len();
        need_out(buf, len, "PdcDescriptor")?;
        crate::descriptors::write_descriptor_header(buf, TAG, BODY_LEN)?;
        // reserved_future_use(4) preserved from parse (default 1111).
        let raw = (u32::from(self.reserved_future_use.get() as u8) << RESERVED_SHIFT)
            | broadcast_core::len::fit_mask(
                self.programme_identification_label,
                PIL_MASK,
                "programme_identification_label",
            )?;
        buf[HEADER_LEN..HEADER_LEN + BODY_LEN].copy_from_slice(&raw.to_be_bytes()[1..]);
        Ok(len)
    }
}
impl crate::traits::DescriptorDef<'_> for PdcDescriptor {
    const TAG: u8 = TAG;
    const NAME: &'static str = "PDC";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_extracts_pil() {
        // body 0x0A_BCDE: top nibble reserved (0), PIL = 0x0ABCDE.
        let bytes = [TAG, 3, 0x0A, 0xBC, 0xDE];
        let d = PdcDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.programme_identification_label, 0x0A_BCDE);
    }

    #[test]
    fn parse_captures_reserved_bits() {
        // Top nibble set (reserved) is captured, not rejected, and the PIL is
        // still extracted.
        let bytes = [TAG, 3, 0xFA, 0xBC, 0xDE];
        let d = PdcDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.programme_identification_label, 0x0A_BCDE);
        assert_eq!(d.reserved_future_use, ReservedOnes::FILL);
    }

    /// All 16 reserved nibbles re-serialize byte-identically.
    #[test]
    fn reserved_preserved_for_every_value() {
        for r in 0u8..=0x0F {
            let bytes = [TAG, 3, (r << 4) | 0x0A, 0xBC, 0xDE];
            let d = PdcDescriptor::parse(&bytes).unwrap();
            assert_eq!(d.reserved_future_use, ReservedOnes::from_bits(u64::from(r)));
            let mut buf = vec![0u8; d.serialized_len()];
            d.serialize_into(&mut buf).unwrap();
            assert_eq!(buf, bytes);
        }
    }

    #[test]
    fn default_is_spec_value() {
        let d = PdcDescriptor::new(0x0A_BCDE);
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, [TAG, 3, 0xFA, 0xBC, 0xDE]);
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        assert!(matches!(
            PdcDescriptor::parse(&[0x6A, 3, 0, 0, 0]).unwrap_err(),
            Error::InvalidDescriptor { tag: 0x6A, .. }
        ));
    }

    #[test]
    fn parse_rejects_wrong_length() {
        assert!(matches!(
            PdcDescriptor::parse(&[TAG, 2, 0, 0]).unwrap_err(),
            Error::InvalidDescriptor { tag: TAG, .. }
        ));
    }

    #[test]
    fn parse_rejects_short_body() {
        assert!(matches!(
            PdcDescriptor::parse(&[TAG, 3, 0, 0]).unwrap_err(),
            Error::BufferTooShort(..)
        ));
    }

    #[test]
    fn serialize_round_trip() {
        let d = PdcDescriptor::new(0x0A_BCDE);
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        // Reserved nibble emitted as 1s.
        assert_eq!(buf, [TAG, 3, 0xFA, 0xBC, 0xDE]);
        assert_eq!(PdcDescriptor::parse(&buf).unwrap(), d);
    }

    #[test]
    fn serialize_rejects_too_small_buffer() {
        let d = PdcDescriptor::new(0);
        let mut buf = vec![0u8; 2];
        assert!(matches!(
            d.serialize_into(&mut buf).unwrap_err(),
            Error::OutputBufferTooSmall(..)
        ));
    }

    #[test]
    fn serialize_rejects_over_range_pil() {
        let d = PdcDescriptor::new(0x10_0000);
        let mut buf = vec![0u8; d.serialized_len()];
        assert!(matches!(
            d.serialize_into(&mut buf).unwrap_err(),
            Error::InvalidDescriptor { tag: TAG, .. }
        ));
    }

    /// The largest 20-bit label is a legal value and round-trips.
    #[test]
    fn serialize_accepts_the_maximum_label() {
        let d = PdcDescriptor::new(0x0F_FFFF);
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, [TAG, 3, 0xFF, 0xFF, 0xFF]);
        assert_eq!(PdcDescriptor::parse(&buf).unwrap(), d);
        assert_eq!(d.programme_identification_label, 0xFFFFF);
    }

    /// The field is 4 bits wide, so a wider value is unrepresentable and cannot
    /// spill into the 20-bit PIL below it.
    #[test]
    fn reserved_cannot_hold_more_than_four_bits() {
        let d = PdcDescriptor {
            reserved_future_use: ReservedOnes::from_bits(0xFF),
            programme_identification_label: 1,
        };
        assert_eq!(d.reserved_future_use.get(), 0x0F);
        let mut out = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut out).unwrap();
        assert_eq!(out, [TAG, 3, 0xF0, 0x00, 0x01]);
    }
}
