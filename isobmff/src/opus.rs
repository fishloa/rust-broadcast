//! Opus in ISOBMFF — `Opus` AudioSampleEntry + `dOps` config box.
//!
//! "Encapsulation of Opus in ISO Base Media File Format"
//! (<https://opus-codec.org/docs/opus_in_isobmff.html>, §4.3.2 OpusSpecificBox).
//!
//! Unlike the Ogg `OpusHead` (RFC 7845), `dOps` fields are **big-endian** and
//! carry **no** magic signature.

use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::error::InvalidValue;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

/// FourCC of the Opus config box.
pub const DOPS_FOURCC: [u8; 4] = *b"dOps";
/// FourCC of the Opus sample entry.
pub const OPUS_FOURCC: [u8; 4] = *b"Opus";
/// `Version` an `OpusSpecificBox` is written with (Opus-in-ISOBMFF §4.3.2).
pub const DOPS_VERSION: u8 = 0;
/// Signature that opens an Ogg/Matroska Opus identification header (RFC 7845 §5.1).
const OPUS_HEAD_MAGIC: &[u8; 8] = b"OpusHead";
/// `Version` an `OpusHead` is written with (RFC 7845 §5.1: "MUST always be '1'").
const OPUS_HEAD_VERSION: u8 = 1;
/// Length of the `OpusHead` up to (and excluding) the channel-mapping table.
const OPUS_HEAD_FIXED_LEN: usize = OPUS_HEAD_MAGIC.len() + DOPS_FIXED_LEN;
/// Fixed length of the `dOps` body up to (and excluding) the channel-mapping table.
const DOPS_FIXED_LEN: usize = 11;

/// Offset of `PreSkip` in the `dOps` body.
const PRE_SKIP_OFFSET: usize = 2;
/// Byte width of `PreSkip`.
const PRE_SKIP_LEN: usize = core::mem::size_of::<u16>();
/// Offset of `InputSampleRate` in the `dOps` body.
const INPUT_SAMPLE_RATE_OFFSET: usize = 4;
/// Byte width of `InputSampleRate`.
const INPUT_SAMPLE_RATE_LEN: usize = core::mem::size_of::<u32>();
/// Offset of `OutputGain` in the `dOps` body.
const OUTPUT_GAIN_OFFSET: usize = 8;
/// Byte width of `OutputGain`.
const OUTPUT_GAIN_LEN: usize = core::mem::size_of::<i16>();
/// Offset of `ChannelMappingFamily` in the `dOps` body.
const CHANNEL_MAPPING_FAMILY_OFFSET: usize = DOPS_FIXED_LEN - 1;
/// Byte width of the `StreamCount` + `CoupledCount` prefix of the channel-mapping
/// table.
const CHANNEL_MAPPING_TABLE_LEN: usize = core::mem::size_of::<u16>();
/// Offset of `StreamCount` in the `dOps` body.
const STREAM_COUNT_OFFSET: usize = DOPS_FIXED_LEN;
/// Offset of `CoupledCount` in the `dOps` body.
const COUPLED_COUNT_OFFSET: usize = STREAM_COUNT_OFFSET + 1;
/// Offset of `ChannelMapping[OutputChannelCount]` in the `dOps` body.
const CHANNEL_MAPPING_OFFSET: usize = DOPS_FIXED_LEN + CHANNEL_MAPPING_TABLE_LEN;

/// OpusSpecificBox (`dOps` box body) — Opus-in-ISOBMFF §4.3.2.
///
/// Layout: `Version(8)` | `OutputChannelCount(8)` | `PreSkip(16)` |
/// `InputSampleRate(32)` | `OutputGain(16, signed 8.8)` |
/// `ChannelMappingFamily(8)`; when the family is non-zero, a channel-mapping
/// table follows (`StreamCount(8)`, `CoupledCount(8)`, `ChannelMapping[Nch]`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct OpusSpecificBox {
    /// `Version` (0).
    pub version: u8,
    /// `OutputChannelCount`.
    pub output_channel_count: u8,
    /// `PreSkip` samples at 48 kHz.
    pub pre_skip: u16,
    /// `InputSampleRate` in Hz (original rate; playback is always 48 kHz).
    pub input_sample_rate: u32,
    /// `OutputGain` (signed Q7.8 fixed-point, dB).
    pub output_gain: i16,
    /// `ChannelMappingFamily`.
    pub channel_mapping_family: u8,
    /// Channel-mapping table (`StreamCount`, `CoupledCount`, `ChannelMapping[]`),
    /// present verbatim iff `channel_mapping_family != 0`.
    pub channel_mapping: Option<ChannelMappingTable>,
    /// Bytes after the record the layout defines, kept so a rewrite is byte-identical.
    pub trailing: Vec<u8>,
}

/// Opus channel-mapping table (present when `ChannelMappingFamily != 0`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ChannelMappingTable {
    /// `StreamCount`.
    pub stream_count: u8,
    /// `CoupledCount`.
    pub coupled_count: u8,
    /// `ChannelMapping[OutputChannelCount]`.
    pub channel_mapping: Vec<u8>,
}

impl OpusSpecificBox {
    /// RFC 6381 codec string — always the literal `"Opus"`.
    pub fn rfc6381(&self) -> &'static str {
        "Opus"
    }
}

impl OpusSpecificBox {
    /// Build the box from an Opus identification header (`OpusHead`, RFC 7845
    /// §5.1: little-endian fields, signature, `Version` 1). The box is always
    /// `Version` 0 whatever the header's version, and every other field keeps
    /// its value.
    pub fn from_opus_head(head: &[u8]) -> Result<Self> {
        need_in(head, OPUS_HEAD_FIXED_LEN, "OpusHead")?;
        if &head[..OPUS_HEAD_MAGIC.len()] != OPUS_HEAD_MAGIC {
            return Err(Error::InvalidValue(InvalidValue::new(
                "OpusHead magic",
                Reader::at(head, 0).u64("OpusHead")?,
                "identification header does not start with the \"OpusHead\" signature",
            )));
        }
        let fields = &head[OPUS_HEAD_MAGIC.len()..];
        let output_channel_count = fields[1];
        let channel_mapping_family = fields[CHANNEL_MAPPING_FAMILY_OFFSET];
        let channel_mapping = if channel_mapping_family != 0 {
            let map_end = CHANNEL_MAPPING_OFFSET + usize::from(output_channel_count);
            need_in(
                head,
                OPUS_HEAD_MAGIC.len() + map_end,
                "OpusHead channel-mapping table",
            )?;
            Some(ChannelMappingTable {
                stream_count: fields[STREAM_COUNT_OFFSET],
                coupled_count: fields[COUPLED_COUNT_OFFSET],
                channel_mapping: fields[CHANNEL_MAPPING_OFFSET..map_end].to_vec(),
            })
        } else {
            None
        };
        Ok(Self {
            version: DOPS_VERSION,
            output_channel_count,
            pre_skip: u16::from_le_bytes([fields[PRE_SKIP_OFFSET], fields[PRE_SKIP_OFFSET + 1]]),
            input_sample_rate: Reader::at(fields, INPUT_SAMPLE_RATE_OFFSET).u32_le("OpusHead")?,
            output_gain: i16::from_le_bytes([
                fields[OUTPUT_GAIN_OFFSET],
                fields[OUTPUT_GAIN_OFFSET + 1],
            ]),
            channel_mapping_family,
            channel_mapping,
            trailing: Vec::new(),
        })
    }

    /// The Opus identification header (`OpusHead`, RFC 7845 §5.1) this box
    /// describes: little-endian, with the signature and `Version` 1.
    pub fn to_opus_head(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.serialized_len() + OPUS_HEAD_MAGIC.len());
        out.extend_from_slice(OPUS_HEAD_MAGIC);
        out.push(OPUS_HEAD_VERSION);
        out.push(self.output_channel_count);
        out.extend_from_slice(&self.pre_skip.to_le_bytes());
        out.extend_from_slice(&self.input_sample_rate.to_le_bytes());
        out.extend_from_slice(&self.output_gain.to_le_bytes());
        out.push(self.channel_mapping_family);
        if let Some(map) = &self.channel_mapping {
            out.push(map.stream_count);
            out.push(map.coupled_count);
            out.extend_from_slice(&map.channel_mapping);
        }
        out
    }
}

impl<'a> Parse<'a> for OpusSpecificBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, DOPS_FIXED_LEN, "dOps body")?;
        let version = bytes[0];
        let output_channel_count = bytes[1];
        let pre_skip = Reader::at(bytes, PRE_SKIP_OFFSET).u16("dOps body")?;
        let input_sample_rate = Reader::at(bytes, INPUT_SAMPLE_RATE_OFFSET).u32("dOps body")?;
        let output_gain = Reader::at(bytes, OUTPUT_GAIN_OFFSET).i16("i16 field")?;
        let channel_mapping_family = bytes[CHANNEL_MAPPING_FAMILY_OFFSET];
        let channel_mapping = if channel_mapping_family != 0 {
            need_in(
                bytes,
                DOPS_FIXED_LEN + CHANNEL_MAPPING_TABLE_LEN,
                "dOps channel mapping",
            )?;
            let stream_count = bytes[STREAM_COUNT_OFFSET];
            let coupled_count = bytes[COUPLED_COUNT_OFFSET];
            let map_start = CHANNEL_MAPPING_OFFSET;
            // `ChannelMapping[OutputChannelCount]` (Opus-in-ISOBMFF §4.3.2):
            // the table's width is derived from `OutputChannelCount`, so a short
            // tail is truncated input — accepting it would parse a shorter map
            // than the box declares and re-serialize a different box.
            let map_end = map_start + output_channel_count as usize;
            need_in(bytes, map_end, "dOps ChannelMapping")?;
            Some(ChannelMappingTable {
                stream_count,
                coupled_count,
                channel_mapping: bytes[map_start..map_end].to_vec(),
            })
        } else {
            None
        };
        let defined_len = DOPS_FIXED_LEN
            + channel_mapping
                .as_ref()
                .map_or(0, |m| CHANNEL_MAPPING_TABLE_LEN + m.channel_mapping.len());
        Ok(Self {
            version,
            output_channel_count,
            pre_skip,
            input_sample_rate,
            output_gain,
            channel_mapping_family,
            channel_mapping,
            trailing: bytes[defined_len..].to_vec(),
        })
    }
}

impl Serialize for OpusSpecificBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let mut n = DOPS_FIXED_LEN;
        if let Some(ref m) = self.channel_mapping {
            n += CHANNEL_MAPPING_TABLE_LEN + m.channel_mapping.len();
        }
        n + self.trailing.len()
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "OpusSpecificBox")?;
        buf[0] = self.version;
        buf[1] = self.output_channel_count;
        buf[PRE_SKIP_OFFSET..PRE_SKIP_OFFSET + PRE_SKIP_LEN]
            .copy_from_slice(&self.pre_skip.to_be_bytes());
        buf[INPUT_SAMPLE_RATE_OFFSET..INPUT_SAMPLE_RATE_OFFSET + INPUT_SAMPLE_RATE_LEN]
            .copy_from_slice(&self.input_sample_rate.to_be_bytes());
        buf[OUTPUT_GAIN_OFFSET..OUTPUT_GAIN_OFFSET + OUTPUT_GAIN_LEN]
            .copy_from_slice(&self.output_gain.to_be_bytes());
        buf[CHANNEL_MAPPING_FAMILY_OFFSET] = self.channel_mapping_family;
        if let Some(ref m) = self.channel_mapping {
            buf[STREAM_COUNT_OFFSET] = m.stream_count;
            buf[COUPLED_COUNT_OFFSET] = m.coupled_count;
            buf[CHANNEL_MAPPING_OFFSET..CHANNEL_MAPPING_OFFSET + m.channel_mapping.len()]
                .copy_from_slice(&m.channel_mapping);
        }
        let defined_len = need - self.trailing.len();
        buf[defined_len..need].copy_from_slice(&self.trailing);
        Ok(need)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SURROUND_HEAD: [u8; 27] = [
        b'O', b'p', b'u', b's', b'H', b'e', b'a', b'd', 1, 6, 0x38, 0x01, 0x44, 0xAC, 0x00, 0x00,
        0xFE, 0xFF, 1, 4, 2, 0, 4, 1, 2, 3, 5,
    ];

    #[test]
    fn opus_head_converts_to_a_version_0_big_endian_dops_and_back() {
        let dops = OpusSpecificBox::from_opus_head(&SURROUND_HEAD).expect("OpusHead");
        assert_eq!(dops.version, DOPS_VERSION);
        assert_eq!(dops.pre_skip, 0x0138);
        assert_eq!(dops.input_sample_rate, 44_100);
        assert_eq!(dops.output_gain, -2);
        assert_eq!(
            dops.channel_mapping.as_ref().map(|m| m.stream_count),
            Some(4)
        );
        let mut body = vec![0u8; dops.serialized_len()];
        dops.serialize_into(&mut body).expect("serialize");
        assert_eq!(
            body[..DOPS_FIXED_LEN],
            [0, 6, 0x01, 0x38, 0, 0, 0xAC, 0x44, 0xFF, 0xFE, 1]
        );
        assert_eq!(dops.to_opus_head(), SURROUND_HEAD);
    }

    #[test]
    fn an_opus_head_without_the_signature_is_refused() {
        let mut head = SURROUND_HEAD;
        head[0] = b'X';
        assert!(matches!(
            OpusSpecificBox::from_opus_head(&head),
            Err(Error::InvalidValue(_))
        ));
    }
}
