//! Smoothing Buffer Descriptor — ISO/IEC 13818-1 §2.6.30 (tag 0x10).
//!
//! Describes the leak rate and size of a smoothing buffer.
//! `sb_leak_rate` is in units of 400 bits/s; `sb_size` in units of
//! 1 byte (§2.6.31).

use super::descriptor_body;
use crate::error::{Error, Result};
use broadcast_core::len::need_out;
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for smoothing_buffer_descriptor.
pub const TAG: u8 = 0x10;
const HEADER_LEN: usize = 2;
/// Default of each 2-bit `reserved` ahead of the 22-bit fields (H.222.0 Table
/// 2-69): clause 2.1 "reserved" = `1` (all 9 editions 07/1995-08/2023, audit
/// §5; confirmed by the TSDuck oracle PMT).
pub const RESERVED_DEFAULT: ReservedOnes<RESERVED_BITS> = ReservedOnes::<RESERVED_BITS>::FILL;
/// Width of each `reserved` field ahead of a 22-bit value (2 bits).
pub const RESERVED_BITS: u32 = 2;
const BODY_LEN: u8 = 6;
/// Width of each 22-bit uimsbf field (H.222.0 Table 2-69).
const FIELD_BITS: u32 = 22;
/// Mask of each 22-bit field.
const FIELD_MASK: u32 = (1 << FIELD_BITS) - 1;
/// Wire width of each field in bytes.
const FIELD_LEN: usize = 3;
/// Body offset of `sb_size`.
const SIZE_OFFSET: usize = FIELD_LEN;
/// Shift of the 2-bit `reserved` run in a field's first wire byte.
const RESERVED_SHIFT: u32 = 6;

/// Smoothing Buffer Descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
#[non_exhaustive]
pub struct SmoothingBufferDescriptor {
    /// SB leak rate in units of 400 bits/s (22 bits).
    pub sb_leak_rate: u32,
    /// SB size in bytes (22 bits).
    pub sb_size: u32,
    /// `reserved(2)` ahead of `sb_leak_rate` (2 bits). Captured on parse,
    /// re-emitted verbatim; defaults to [`RESERVED_DEFAULT`].
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_leak_rate: ReservedOnes<RESERVED_BITS>,
    /// `reserved(2)` ahead of `sb_size` (2 bits). Captured on parse, re-emitted
    /// verbatim; defaults to [`RESERVED_DEFAULT`].
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_size: ReservedOnes<RESERVED_BITS>,
}

impl SmoothingBufferDescriptor {
    /// Build with the spec-default reserved bits.
    #[must_use]
    pub const fn new(sb_leak_rate: u32, sb_size: u32) -> Self {
        Self {
            sb_leak_rate,
            sb_size,
            reserved_leak_rate: RESERVED_DEFAULT,
            reserved_size: RESERVED_DEFAULT,
        }
    }
}

impl<'a> Parse<'a> for SmoothingBufferDescriptor {
    type Error = crate::error::Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "SmoothingBufferDescriptor",
            "unexpected tag for smoothing_buffer_descriptor",
        )?;
        if body.len() != BODY_LEN as usize {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "smoothing_buffer_descriptor length must equal 6",
            });
        }
        let mut raw = [0u8; size_of::<u32>()];
        raw[1..].copy_from_slice(&body[..FIELD_LEN]);
        let sb_leak_rate = u32::from_be_bytes(raw) & FIELD_MASK;
        raw[1..].copy_from_slice(&body[SIZE_OFFSET..SIZE_OFFSET + FIELD_LEN]);
        let sb_size = u32::from_be_bytes(raw) & FIELD_MASK;
        Ok(Self {
            sb_leak_rate,
            sb_size,
            reserved_leak_rate: ReservedOnes::from_bits(u64::from(body[0] >> RESERVED_SHIFT)),
            reserved_size: ReservedOnes::from_bits(u64::from(body[SIZE_OFFSET] >> RESERVED_SHIFT)),
        })
    }
}

impl Serialize for SmoothingBufferDescriptor {
    type Error = crate::error::Error;

    fn serialized_len(&self) -> usize {
        HEADER_LEN + (BODY_LEN as usize)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "SmoothingBufferDescriptor")?;
        // 22-bit fields: a wider value used to be masked down silently
        // (audit r03-W3 class).
        let slr = broadcast_core::len::fit_bits(
            u64::from(self.sb_leak_rate),
            FIELD_BITS,
            "sb_leak_rate",
        )? as u32;
        let ss =
            broadcast_core::len::fit_bits(u64::from(self.sb_size), FIELD_BITS, "sb_size")? as u32;
        buf[0] = TAG;
        buf[1] = BODY_LEN;
        let packed = ((self.reserved_leak_rate.get() as u32) << FIELD_BITS) | slr;
        buf[HEADER_LEN..HEADER_LEN + FIELD_LEN].copy_from_slice(&packed.to_be_bytes()[1..]);
        let packed = ((self.reserved_size.get() as u32) << FIELD_BITS) | ss;
        buf[HEADER_LEN + SIZE_OFFSET..HEADER_LEN + SIZE_OFFSET + FIELD_LEN]
            .copy_from_slice(&packed.to_be_bytes()[1..]);
        Ok(len)
    }
}
impl crate::traits::DescriptorDef<'_> for SmoothingBufferDescriptor {
    const TAG: u8 = TAG;
    const NAME: &'static str = "SMOOTHING_BUFFER";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse() {
        let bytes = [
            TAG,
            6,
            0b00_111111,
            0xAB,
            0xCD, // sb_leak_rate=0x3FABCD
            0b00_000010,
            0x34,
            0x56, // sb_size=0x023456
        ];
        let d = SmoothingBufferDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.sb_leak_rate, 0x3FABCD);
        assert_eq!(d.sb_size, 0x023456);
    }

    #[test]
    fn serialize_round_trip() {
        let d = SmoothingBufferDescriptor::new(0x1A2B3C, 0x2D4E5F);
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let reparsed = SmoothingBufferDescriptor::parse(&buf).unwrap();
        assert_eq!(d, reparsed);
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let err = SmoothingBufferDescriptor::parse(&[0x11, 6, 0, 0, 0, 0, 0, 0]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: 0x11, .. }));
    }

    #[test]
    fn parse_rejects_wrong_length() {
        let err = SmoothingBufferDescriptor::parse(&[TAG, 5, 0, 0, 0, 0, 0]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: TAG, .. }));
    }

    #[test]
    fn serialize_rejects_small_buffer() {
        let d = SmoothingBufferDescriptor::new(0, 0);
        let mut tiny = vec![0u8; 4];
        let err = d.serialize_into(&mut tiny).unwrap_err();
        assert!(matches!(err, Error::OutputBufferTooSmall(..)));
    }

    /// H.222.0 Table 2-69. Parsed reserved bits are preserved (zero-reserved
    /// senders are no longer normalized to `11`); defaults carry the spec fill.
    #[test]
    fn smoothing_buffer_reserved_preserved() {
        for r1 in 0u8..=3 {
            for r2 in 0u8..=3 {
                let bytes = [
                    TAG,
                    6,
                    (r1 << 6) | 0x3F,
                    0xAB,
                    0xCD,
                    (r2 << 6) | 0x02,
                    0x34,
                    0x56,
                ];
                let d = SmoothingBufferDescriptor::parse(&bytes).unwrap();
                assert_eq!(
                    (d.reserved_leak_rate, d.reserved_size),
                    (
                        ReservedOnes::from_bits(u64::from(r1)),
                        ReservedOnes::from_bits(u64::from(r2))
                    )
                );
                let mut out = vec![0u8; d.serialized_len()];
                d.serialize_into(&mut out).unwrap();
                assert_eq!(out, bytes);
            }
        }
    }

    #[test]
    fn smoothing_buffer_default_is_spec_value() {
        let d = SmoothingBufferDescriptor::new(0x3FABCD, 0x023456);
        let mut out = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut out).unwrap();
        assert_eq!(out, [TAG, 6, 0xFF, 0xAB, 0xCD, 0xC2, 0x34, 0x56]);
    }

    /// Each field is 2 bits wide, so a wider value is unrepresentable and
    /// cannot spill into the 22-bit value below it.
    #[test]
    fn reserved_cannot_hold_more_than_two_bits() {
        let d = SmoothingBufferDescriptor {
            sb_leak_rate: 1,
            sb_size: 2,
            reserved_leak_rate: ReservedOnes::from_bits(0xFF),
            reserved_size: ReservedOnes::from_bits(0xFF),
        };
        assert_eq!(d.reserved_leak_rate.get(), 0x03);
        let mut out = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut out).unwrap();
        assert_eq!(out, [TAG, 6, 0xC0, 0x00, 0x01, 0xC0, 0x00, 0x02]);
    }
}
