//! enhanced_message_descriptor — ETSI TS 102 006 §9.5.2.14 Table 37 (UNT tag
//! 0x0C).
//!
//! Like the message_descriptor plus a manufacturer-defined `message_index`
//! (5 bits) letting the receiver pick the message matching its state; only
//! one message per (language, message_index) per loop, an operational-loop
//! occurrence overrides the common loop's. Per the spec `descriptor_length`
//! shall be greater than 4, i.e. at least one `text_char`. UNT common and
//! operational loops (Table 19).
//!
//! The 3-bit `reserved_for_future_use` has no value column in Table 37; the
//! reserved-bit audit (`private/specs-verified/dvb/dvb-si/reserved-bits-edition-audit.md`, TS 102 006
//! row) records the convention `1` (`0b111`). It is preserved on parse and
//! re-emitted verbatim; hand-built descriptors default to it.

use crate::descriptors::{descriptor_body, write_descriptor_header};
use crate::error::{Error, Result};
use crate::text::{DvbText, LANG_CODE_LEN, LangCode};
use broadcast_core::len::need_out;
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for enhanced_message_descriptor (UNT namespace).
pub const TAG: u8 = 0x0C;
const HEADER_LEN: usize = 2;
const FIXED_LEN: usize = 5;
const NIBBLE_MASK: u8 = 0x0F;
const NUMBER_SHIFT: u8 = 4;
const RESERVED_SHIFT: u8 = 5;
const MESSAGE_INDEX_MASK: u8 = 0x1F;
/// Offset of `language_code` within the fixed fields.
const LANGUAGE_CODE_OFFSET: usize = 1;
/// Width of `language_code` in bytes.
/// Offset of `reserved_for_future_use` / `message_index` within the fixed fields.
const RESERVED_AND_INDEX_OFFSET: usize = LANGUAGE_CODE_OFFSET + LANG_CODE_LEN;
/// Default of the 3-bit `reserved_for_future_use`: `0b111` (all-ones
/// reserved convention; `private/specs-verified/dvb/dvb-si/reserved-bits-edition-audit.md`).
pub const RESERVED_FOR_FUTURE_USE_DEFAULT: ReservedOnes<RESERVED_BITS> =
    ReservedOnes::<RESERVED_BITS>::FILL;
/// Width of the `reserved_for_future_use` field (3 bits).
pub const RESERVED_BITS: u32 = 3;

/// enhanced_message_descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
pub struct EnhancedMessageDescriptor<'a> {
    /// `descriptor_number` (4 bits) — 0 for the first of an associated set.
    pub descriptor_number: u8,
    /// `last_descriptor_number` (4 bits).
    pub last_descriptor_number: u8,
    /// `ISO_639_language_code` of the text.
    pub language_code: LangCode,
    /// `reserved_for_future_use` (3 bits, right-aligned). Captured on parse
    /// and re-emitted verbatim; [`Self::new`] defaults to
    /// [`RESERVED_FOR_FUTURE_USE_DEFAULT`].
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved_for_future_use: ReservedOnes<RESERVED_BITS>,
    /// `message_index` (5 bits) — manufacturer-defined meaning.
    pub message_index: u8,
    /// `text_char`s — the message (EN 300 468 Annex A).
    pub text: DvbText<'a>,
}

impl<'a> EnhancedMessageDescriptor<'a> {
    /// Build a descriptor with the spec-default reserved bits.
    #[must_use]
    pub fn new(
        descriptor_number: u8,
        last_descriptor_number: u8,
        language_code: LangCode,
        message_index: u8,
        text: DvbText<'a>,
    ) -> Self {
        Self {
            descriptor_number,
            last_descriptor_number,
            language_code,
            reserved_for_future_use: ReservedOnes::FILL,
            message_index,
            text,
        }
    }
}

impl<'a> Parse<'a> for EnhancedMessageDescriptor<'a> {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "EnhancedMessageDescriptor",
            "unexpected tag for enhanced_message_descriptor",
        )?;
        let (f, text) = body
            .split_first_chunk::<FIXED_LEN>()
            .ok_or(Error::InvalidDescriptor {
                tag: TAG,
                reason: "enhanced_message_descriptor body shorter than 5 bytes",
            })?;
        Ok(Self {
            descriptor_number: f[0] >> NUMBER_SHIFT,
            last_descriptor_number: f[0] & NIBBLE_MASK,
            language_code: LangCode::new(
                f[LANGUAGE_CODE_OFFSET..RESERVED_AND_INDEX_OFFSET]
                    .try_into()
                    .unwrap_or_default(),
            ),
            reserved_for_future_use: ReservedOnes::from_bits(u64::from(
                f[RESERVED_AND_INDEX_OFFSET] >> RESERVED_SHIFT,
            )),
            message_index: f[RESERVED_AND_INDEX_OFFSET] & MESSAGE_INDEX_MASK,
            text: DvbText::new(text),
        })
    }
}

impl Serialize for EnhancedMessageDescriptor<'_> {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + FIXED_LEN + self.text.len()
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "EnhancedMessageDescriptor")?;
        let number = broadcast_core::len::fit_mask(
            self.descriptor_number,
            NIBBLE_MASK,
            "descriptor_number",
        )?;
        let last = broadcast_core::len::fit_mask(
            self.last_descriptor_number,
            NIBBLE_MASK,
            "last_descriptor_number",
        )?;
        let reserved = self.reserved_for_future_use.get() as u8;
        let index =
            broadcast_core::len::fit_mask(self.message_index, MESSAGE_INDEX_MASK, "message_index")?;
        write_descriptor_header(buf, TAG, len - HEADER_LEN)?;
        buf[HEADER_LEN] = (number << NUMBER_SHIFT) | last;
        buf[HEADER_LEN + LANGUAGE_CODE_OFFSET..HEADER_LEN + RESERVED_AND_INDEX_OFFSET]
            .copy_from_slice(&self.language_code.get());
        buf[HEADER_LEN + RESERVED_AND_INDEX_OFFSET] = (reserved << RESERVED_SHIFT) | index;
        buf[HEADER_LEN + RESERVED_AND_INDEX_OFFSET + 1..len].copy_from_slice(self.text.raw());
        Ok(len)
    }
}

impl<'a> crate::traits::DescriptorDef<'a> for EnhancedMessageDescriptor<'a> {
    const TAG: u8 = TAG;
    const NAME: &'static str = "ENHANCED_MESSAGE";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_and_round_trip() {
        // number 0 of 0, "eng", reserved 111, index 31, text "Hi".
        let bytes = [TAG, 7, 0x00, b'e', b'n', b'g', 0xFF, b'H', b'i'];
        let d = EnhancedMessageDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.reserved_for_future_use, ReservedOnes::FILL);
        assert_eq!(d.message_index, 31);
        assert_eq!(d.text.raw(), b"Hi");
        let mut out = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut out).unwrap();
        assert_eq!(out, bytes);
    }

    #[test]
    fn off_spec_reserved_bits_are_preserved() {
        // A sender writing reserved = 000 must re-serialize byte-identically.
        let bytes = [TAG, 6, 0x10, b'f', b'r', b'e', 0x01, b'x'];
        let d = EnhancedMessageDescriptor::parse(&bytes).unwrap();
        assert_eq!(d.reserved_for_future_use, ReservedOnes::from_bits(0));
        assert_eq!((d.descriptor_number, d.last_descriptor_number), (1, 0));
        let mut out = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut out).unwrap();
        assert_eq!(out, bytes);
        let built =
            EnhancedMessageDescriptor::new(1, 0, LangCode::new(*b"fre"), 1, DvbText::new(b"x"));
        assert_eq!(built.reserved_for_future_use, ReservedOnes::FILL);
    }

    #[test]
    fn rejects_short_wrong_tag_and_over_range() {
        assert!(matches!(
            EnhancedMessageDescriptor::parse(&[TAG, 4, 0, b'e', b'n', b'g']),
            Err(Error::InvalidDescriptor { tag: TAG, .. })
        ));
        assert!(matches!(
            EnhancedMessageDescriptor::parse(&[0x04, 5, 0, b'e', b'n', b'g', 0]),
            Err(Error::InvalidDescriptor { tag: 0x04, .. })
        ));
        let d = EnhancedMessageDescriptor::new(0, 0, LangCode::new(*b"eng"), 32, DvbText::new(b""));
        assert!(matches!(
            d.serialize_into(&mut [0u8; 8]),
            Err(Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                field: "message_index",
                ..
            }))
        ));
    }

    /// The field is 3 bits wide, so a wider value is unrepresentable and cannot
    /// spill into the index bits below it.
    #[test]
    fn reserved_cannot_hold_more_than_three_bits() {
        let mut d =
            EnhancedMessageDescriptor::new(0, 0, LangCode::new(*b"eng"), 0, DvbText::new(b""));
        d.reserved_for_future_use = ReservedOnes::from_bits(0xFF);
        assert_eq!(d.reserved_for_future_use.get(), 0x07);
    }
}
