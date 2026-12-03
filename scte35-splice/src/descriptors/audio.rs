//! audio_descriptor() — ANSI/SCTE 35 2023r1 §10.3.5, Table 28 (tag 0x04).
//!
//! Dynamically signals the audios in use in the stream: an `audio_count` loop
//! of per-component language + ATSC A/52 audio attributes.

use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::reserved::ReservedOnes;

use super::header::{self, CUEI, HEADER_LEN};
use crate::error::{Error, Result};
use crate::traits::SpliceDescriptorDef;
use broadcast_core::{Parse, Serialize};

/// Width in bits of the `reserved` run after `audio_count`.
const AUDIO_COUNT_RESERVED_WIDTH: u32 = AUDIO_COUNT_RESERVED_BITS.count_ones();

/// `splice_descriptor_tag` for audio_descriptor (§10.1, Table 16).
pub const TAG: u8 = 0x04;

/// Wire length of one audio component entry: component_tag (1) + ISO_code (3)
/// + a packed byte (Bit_Stream_Mode/Num_Channels/Full_Srvc_Audio).
const COMPONENT_LEN: usize = 5;

/// One entry in the `audio_count` loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct AudioComponent {
    /// 8-bit `component_tag` (0xFF if not used; order then from PMT).
    pub component_tag: u8,
    /// 3-byte ISO 639-2 language code.
    pub iso_code: [u8; ISO_CODE_LEN],
    /// 3-bit `Bit_Stream_Mode` (ATSC A/52 Table 5.7).
    pub bit_stream_mode: u8,
    /// 4-bit `Num_Channels` (ATSC A/52 Table A4.5).
    pub num_channels: u8,
    /// `Full_Srvc_Audio` flag (ATSC A/52 Annex A.4.3).
    pub full_srvc_audio: bool,
}

/// audio_descriptor() — §10.3.5, Table 28.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct AudioDescriptor {
    /// 32-bit `identifier` (shall be "CUEI").
    pub identifier: u32,
    /// The audio components; `audio_count` is its length (max 15, 4-bit).
    pub components: Vec<AudioComponent>,
    /// The 4 `reserved` bits after `audio_count`, written back as parsed.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub reserved: ReservedOnes<AUDIO_COUNT_RESERVED_WIDTH>,
}

impl Default for AudioDescriptor {
    fn default() -> Self {
        Self {
            identifier: CUEI,
            components: Vec::new(),
            reserved: ReservedOnes::FILL,
        }
    }
}

/// Byte width of an audio descriptor component's `ISO_code` field (ANSI/SCTE 35 §10.3.4.1, Table 18).
pub const ISO_CODE_LEN: usize = 3;
const COMPONENT_TAG_OFFSET: usize = 0;
const ISO_CODE_OFFSET: usize = 1;
const PACKED_OFFSET: usize = ISO_CODE_OFFSET + ISO_CODE_LEN;
const AUDIO_COUNT_SHIFT: u32 = 4;
const AUDIO_COUNT_MAX: usize = 15;
const AUDIO_COUNT_RESERVED_BITS: u8 = 0x0F;
const BIT_STREAM_MODE_SHIFT: u32 = 5;
const BIT_STREAM_MODE_MASK: u8 = 0x07;
const NUM_CHANNELS_SHIFT: u32 = 1;
const NUM_CHANNELS_MASK: u8 = 0x0F;
const FULL_SRVC_AUDIO_MASK: u8 = 0x01;

impl<'a> Parse<'a> for AudioDescriptor {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (identifier, body) = header::descriptor_body(bytes, TAG, "audio_descriptor")?;
        if body.is_empty() {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    HEADER_LEN + 1,
                    bytes.len(),
                    "audio_descriptor audio_count",
                ),
            ));
        }
        let audio_count = (body[0] >> AUDIO_COUNT_SHIFT) as usize; // 4-bit count, 4 reserved
        let mut pos = 1;
        let mut components = Vec::with_capacity(audio_count);
        for _ in 0..audio_count {
            if body.len() < pos + COMPONENT_LEN {
                return Err(Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort::new(
                        HEADER_LEN + pos + COMPONENT_LEN,
                        bytes.len(),
                        "audio_descriptor component",
                    ),
                ));
            }
            let component_tag = body[pos + COMPONENT_TAG_OFFSET];
            let iso_code = [
                body[pos + ISO_CODE_OFFSET],
                body[pos + ISO_CODE_OFFSET + 1],
                body[pos + PACKED_OFFSET - 1],
            ];
            let packed = body[pos + PACKED_OFFSET];
            components.push(AudioComponent {
                component_tag,
                iso_code,
                bit_stream_mode: packed >> BIT_STREAM_MODE_SHIFT, // 3 bits
                num_channels: (packed >> NUM_CHANNELS_SHIFT) & NUM_CHANNELS_MASK, // 4 bits
                full_srvc_audio: packed & FULL_SRVC_AUDIO_MASK != 0, // 1 bit
            });
            pos += COMPONENT_LEN;
        }
        Ok(Self {
            identifier,
            components,
            reserved: ReservedOnes::from_bits(u64::from(body[0] & AUDIO_COUNT_RESERVED_BITS)),
        })
    }
}

impl Serialize for AudioDescriptor {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        HEADER_LEN + 1 + self.components.len() * COMPONENT_LEN
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "AudioDescriptor")?;
        if self.components.len() > AUDIO_COUNT_MAX {
            return Err(Error::FieldOverflow(
                broadcast_core::error::FieldOverflow::new(
                    "audio_descriptor.audio_count",
                    self.components.len() as u64,
                    AUDIO_COUNT_MAX as u64,
                ),
            ));
        }
        let body_len = 1 + self.components.len() * COMPONENT_LEN;
        header::write_header(buf, TAG, self.identifier, body_len)?;
        // 4-bit audio_count, then the 4 reserved bits as parsed.
        buf[HEADER_LEN] =
            ((self.components.len() as u8) << AUDIO_COUNT_SHIFT) | self.reserved.get() as u8;
        let mut pos = HEADER_LEN + 1;
        for c in &self.components {
            buf[pos + COMPONENT_TAG_OFFSET] = c.component_tag;
            buf[pos + ISO_CODE_OFFSET..pos + PACKED_OFFSET].copy_from_slice(&c.iso_code);
            buf[pos + PACKED_OFFSET] = (broadcast_core::len::fit_mask(
                c.bit_stream_mode,
                BIT_STREAM_MODE_MASK,
                "audio_descriptor.bit_stream_mode",
            )? << BIT_STREAM_MODE_SHIFT)
                | (broadcast_core::len::fit_mask(
                    c.num_channels,
                    NUM_CHANNELS_MASK,
                    "audio_descriptor.num_channels",
                )? << NUM_CHANNELS_SHIFT)
                | u8::from(c.full_srvc_audio);
            pos += COMPONENT_LEN;
        }
        Ok(need)
    }
}

impl crate::traits::sealed::Sealed for AudioDescriptor {}

impl SpliceDescriptorDef<'_> for AudioDescriptor {
    const TAG: u8 = TAG;
    const IDENTIFIER: u32 = CUEI;
    const NAME: &'static str = "AUDIO";
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn round_trip() {
        let d = AudioDescriptor {
            identifier: CUEI,
            components: vec![
                AudioComponent {
                    component_tag: 0xFF,
                    iso_code: *b"eng",
                    bit_stream_mode: 0b101,
                    num_channels: 0b1010,
                    full_srvc_audio: true,
                },
                AudioComponent {
                    component_tag: 0x12,
                    iso_code: *b"spa",
                    bit_stream_mode: 0,
                    num_channels: 2,
                    full_srvc_audio: false,
                },
            ],
            ..AudioDescriptor::default()
        };
        let bytes = d.try_to_bytes().unwrap();
        assert_eq!(bytes[0], TAG);
        let back = AudioDescriptor::parse(&bytes).unwrap();
        assert_eq!(d, back);
        assert_eq!(back.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn round_trip_empty() {
        let d = AudioDescriptor::default();
        assert_eq!(
            AudioDescriptor::parse(&d.try_to_bytes().unwrap()).unwrap(),
            d
        );
    }

    /// R12-10: reserved bits written as zero survive a round trip.
    #[test]
    fn zero_reserved_bits_round_trip() {
        let mut bytes = AudioDescriptor::default().try_to_bytes().unwrap();
        bytes[HEADER_LEN] &= !AUDIO_COUNT_RESERVED_BITS;
        let parsed = AudioDescriptor::parse(&bytes).unwrap();
        assert_eq!(parsed.reserved.get(), 0);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }
}
