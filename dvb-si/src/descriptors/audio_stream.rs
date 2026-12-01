//! Audio Stream Descriptor — ISO/IEC 13818-1 §2.6.4 (tag 0x03).
//!
//! Describes the elementary stream as an MPEG audio stream.

use super::descriptor_body;
use crate::error::{Error, Result};
use broadcast_core::len::need_out;
use broadcast_core::reserved::ReservedOnes;
use broadcast_core::{Parse, Serialize};

/// Descriptor tag for audio_stream_descriptor.
pub const TAG: u8 = 0x03;
const HEADER_LEN: usize = 2;
/// Width of the `reserved` tail of the body byte (3 bits).
pub const TAIL_RESERVED_BITS: u32 = 3;
/// Default of the 3-bit `reserved` tail of the body byte: H.222.0 clause
/// 2.1 "reserved" = `1` (all 9 editions 07/1995-08/2023; audit §5 — layout
/// unchanged in every edition). Parse keeps whatever a sender wrote.
pub const RESERVED_DEFAULT: ReservedOnes<TAIL_RESERVED_BITS> =
    ReservedOnes::<TAIL_RESERVED_BITS>::FILL;
const BODY_LEN: u8 = 1;
/// Mask of `free_format_flag` in the body byte.
const FREE_FORMAT_FLAG_MASK: u8 = 0x80;
/// Mask of `ID` in the body byte.
const ID_MASK: u8 = 0x40;
/// Mask of `layer` in the body byte.
const LAYER_MASK: u8 = 0x03;
/// Shift of `layer` in the body byte.
const LAYER_SHIFT: u8 = 4;
/// Mask of `variable_rate_audio_indicator` in the body byte.
const VARIABLE_RATE_AUDIO_INDICATOR_MASK: u8 = 0x08;
const FREE_FORMAT_FLAG_SHIFT: u8 = 7;
const ID_SHIFT: u8 = 6;
const VARIABLE_RATE_AUDIO_INDICATOR_SHIFT: u8 = 3;

/// Audio Stream Descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "yoke", derive(yoke::Yokeable))]
#[non_exhaustive]
pub struct AudioStreamDescriptor {
    /// Free format flag.
    pub free_format_flag: bool,
    /// MPEG audio ID.
    pub id: bool,
    /// Layer (0=reserved).
    pub layer: u8,
    /// Variable rate audio indicator.
    pub variable_rate_audio_indicator: bool,
    /// `reserved(3)` tail (3 bits, right-aligned). Captured on parse,
    /// re-emitted verbatim; [`AudioStreamDescriptor::new`] uses
    /// [`RESERVED_DEFAULT`].
    pub reserved: ReservedOnes<TAIL_RESERVED_BITS>,
}

impl AudioStreamDescriptor {
    /// Build with the spec-default reserved bits.
    #[must_use]
    pub const fn new(
        free_format_flag: bool,
        id: bool,
        layer: u8,
        variable_rate_audio_indicator: bool,
    ) -> Self {
        Self {
            free_format_flag,
            id,
            layer,
            variable_rate_audio_indicator,
            reserved: RESERVED_DEFAULT,
        }
    }
}

impl<'a> Parse<'a> for AudioStreamDescriptor {
    type Error = crate::error::Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let body = descriptor_body(
            bytes,
            TAG,
            "AudioStreamDescriptor",
            "unexpected tag for audio_stream_descriptor",
        )?;
        if body.len() != BODY_LEN as usize {
            return Err(Error::InvalidDescriptor {
                tag: TAG,
                reason: "audio_stream_descriptor length must equal 1",
            });
        }
        let b = body[0];
        Ok(Self {
            free_format_flag: (b & FREE_FORMAT_FLAG_MASK) != 0,
            id: (b & ID_MASK) != 0,
            layer: (b >> LAYER_SHIFT) & LAYER_MASK,
            variable_rate_audio_indicator: (b & VARIABLE_RATE_AUDIO_INDICATOR_MASK) != 0,
            reserved: ReservedOnes::from_bits(u64::from(b)),
        })
    }
}

impl Serialize for AudioStreamDescriptor {
    type Error = crate::error::Error;

    fn serialized_len(&self) -> usize {
        HEADER_LEN + (BODY_LEN as usize)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "AudioStreamDescriptor")?;
        buf[0] = TAG;
        buf[1] = BODY_LEN;
        buf[HEADER_LEN] = ((self.free_format_flag as u8) << FREE_FORMAT_FLAG_SHIFT)
            | ((self.id as u8) << ID_SHIFT)
            | (broadcast_core::len::fit_mask(self.layer, LAYER_MASK, "layer")? << LAYER_SHIFT)
            | ((self.variable_rate_audio_indicator as u8) << VARIABLE_RATE_AUDIO_INDICATOR_SHIFT)
            | self.reserved.get() as u8;
        Ok(len)
    }
}
impl crate::traits::DescriptorDef<'_> for AudioStreamDescriptor {
    const TAG: u8 = TAG;
    const NAME: &'static str = "AUDIO_STREAM";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse() {
        let bytes = [
            TAG,
            1,
            0b1110_1000, // free=1, id=1, layer=2, variable=1, reserved=0
        ];
        let d = AudioStreamDescriptor::parse(&bytes).unwrap();
        assert!(d.free_format_flag);
        assert!(d.id);
        assert_eq!(d.layer, 2);
        assert!(d.variable_rate_audio_indicator);
    }

    #[test]
    fn serialize_round_trip() {
        let d = AudioStreamDescriptor::new(false, true, 3, false);
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        let reparsed = AudioStreamDescriptor::parse(&buf).unwrap();
        assert_eq!(d, reparsed);
    }

    #[test]
    fn parse_rejects_wrong_length() {
        let err = AudioStreamDescriptor::parse(&[TAG, 0]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: TAG, .. }));
    }

    #[test]
    fn parse_rejects_wrong_tag() {
        let err = AudioStreamDescriptor::parse(&[0x04, 1, 0x00]).unwrap_err();
        assert!(matches!(err, Error::InvalidDescriptor { tag: 0x04, .. }));
    }

    #[test]
    fn serialize_rejects_small_buffer() {
        let d = AudioStreamDescriptor::new(false, false, 0, false);
        let mut tiny = vec![0u8; 2];
        let err = d.serialize_into(&mut tiny).unwrap_err();
        assert!(matches!(err, Error::OutputBufferTooSmall(..)));
    }

    #[test]
    fn audio_stream_reserved_preserved() {
        for r in 0u8..=7 {
            let bytes = [TAG, 1, 0b1110_1000 | r];
            let d = AudioStreamDescriptor::parse(&bytes).unwrap();
            assert_eq!(d.reserved.get(), u64::from(r));
            let mut buf = vec![0u8; d.serialized_len()];
            d.serialize_into(&mut buf).unwrap();
            assert_eq!(buf, bytes);
        }
    }

    /// A value wider than the 3-bit field is unrepresentable, so a caller can
    /// never store bits the serializer would have to re-mask.
    #[test]
    fn audio_stream_reserved_is_three_bits() {
        assert_eq!(
            ReservedOnes::<TAIL_RESERVED_BITS>::from_bits(u64::MAX).get(),
            0b111
        );
    }

    /// Default-constructed values carry the H.222.0 `reserved` = 1 fill.
    #[test]
    fn audio_stream_default_is_spec_value() {
        let d = AudioStreamDescriptor::new(true, true, 2, true);
        let mut buf = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, [TAG, 1, 0b1110_1111]);
    }
}
