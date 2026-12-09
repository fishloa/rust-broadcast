//! Audio Vivid (AVS3-P3) in ISOBMFF — GY/T 420-2025 Annex A.4: the `dca3`
//! decoder configuration box (`CA3SpecificBox`) of an `av3a` audio sample entry.
//!
//! | Type | FourCC | Spec |
//! |------|--------|------|
//! | [`Ca3SpecificBox`] | `dca3` | A.4.3.1 |
//! | [`Avs3AudioGaConfig`] | (in `dca3`, `audio_codec_id` 2) | A.4.2.1 `Avs3AudioGASpecificConfig` |
//! | [`Avs3AudioLlConfig`] | (in `dca3`, `audio_codec_id` 1) | A.4.2.2 `Avs3AudioLLSpecificConfig` |
//! | [`Avs3AudioGhConfig`] | (in `dca3`, `audio_codec_id` 0) | T/AI 109.7-2024 5.1.2.2 `Avs3AudioGHSpecificConfig` |
//!
//! GY/T 420-2025 defines `audio_codec_id` 1 and 2 only; T/AI 109.7-2024 clause 5.1.3.1
//! additionally defines `audio_codec_id` 0 (general high-bit-rate) and the `a3as`
//! (AASF) sample entry, whose `avs3_as_header` is not modelled.
//!
//! The `dca3` body is `audio_codec_id(4)` immediately followed (bit-packed, not
//! byte aligned in between) by the selected configuration. Every field's
//! semantics are those of GY/T 363-2023 Annex A (see `dvb-si`'s
//! `Avs3AudioDescriptor` for the transport-stream counterpart, which shares the
//! field names). The `av3a` [`AV3A_FOURCC`] sample entry itself is a
//! plain `AudioSampleEntry` whose `ChannelCount`/`SampleSize`/`SampleRate` the
//! decoder shall ignore. [`Av3aSampleEntry`] wires the entry and its `dca3`
//! child into the generic sample-entry dispatch.
//! The `reserved` bits state no value in the standard: captured on
//! parse and re-emitted verbatim; hand-built values are 0 (ISOBMFF convention).

use crate::box_types::parse_box;
use crate::error::{Error, Result};
use crate::init_segment::{
    AudioSampleEntryFields, ParsedAudioSampleEntry, audio_sample_entry_serialized_len,
    parse_audio_sample_entry, serialize_audio_sample_entry,
};
use alloc::vec::Vec;
use broadcast_core::bits::{BitReader, BitWriter};
use broadcast_core::error::BufferTooShort;
use broadcast_core::len::{fit_u16, need_out};
use broadcast_core::{Parse, Serialize};

/// FourCC of the Audio Vivid decoder configuration box.
pub const DCA3_FOURCC: [u8; 4] = *b"dca3";
/// FourCC of the Audio Vivid audio sample entry.
pub const AV3A_FOURCC: [u8; 4] = *b"av3a";

/// `sampling_frequency_index` value that adds an explicit 24-bit `sampling_frequency`.
pub const SAMPLING_FREQUENCY_INDEX_EXPLICIT: u8 = 0xF;

/// `audio_codec_id` of a General High config.
const AUDIO_CODEC_ID_GENERAL_HIGH: u8 = 0;
/// `audio_codec_id` of a General Bitrate config.
const AUDIO_CODEC_ID_GENERAL_BITRATE: u8 = 2;
const AUDIO_CODEC_ID_BITS: u32 = 4;
const AUDIO_CODEC_ID_SHIFT: u32 = 4;
const SAMPLING_FREQUENCY_INDEX_BITS: u32 = 4;
const SAMPLING_FREQUENCY_BITS: u32 = 24;
const NN_TYPE_BITS: u32 = 3;
const CONTENT_TYPE_BITS: u32 = 4;
const CHANNEL_NUMBER_INDEX_BITS: u32 = 7;
const NUMBER_OBJECTS_BITS: u32 = 7;
const HOA_ORDER_BITS: u32 = 4;
const TOTAL_BITRATE_BITS: u32 = 16;
const RESOLUTION_BITS: u32 = 2;
const CODING_PROFILE_BITS: u32 = 3;
const BITRATE_INDEX_BITS: u32 = 4;
const RAW_FRAME_LENGTH_BITS: u32 = 16;
const CHANNEL_NUMBER_BITS: u32 = 8;
const ADDITION_INFO_LENGTH_BITS: u32 = 16;
const GH_RESERVED_BITS: u32 = 6;
const LL_RESERVED_BITS: u32 = 2;
/// `content_type` of the HOA payload.
const CONTENT_TYPE_HOA: u8 = 3;
/// Reserved tail after a HOA `content_type`.
const GA_TAIL_HOA_BITS: u32 = 2;
/// Reserved tail after any non-HOA `content_type`.
const GA_TAIL_OTHER_BITS: u32 = 6;

fn short(what: &'static str) -> Error {
    Error::BufferTooShort(BufferTooShort::new(0, 0, what))
}

/// `content_type` (4 bits) and its dependent fields — A.4.2.1 / Table A.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Avs3AudioContent {
    /// 0 — channel signal.
    Channel {
        /// `channel_number_index` (7 bits).
        channel_number_index: u8,
        /// `reserved` (1 bit).
        reserved: u8,
    },
    /// 1 — object signal.
    Object {
        /// `number_objects` (7 bits) = `object_channel_number` + 1.
        number_objects: u8,
        /// `reserved` (1 bit).
        reserved: u8,
    },
    /// 2 — channel and object mix.
    ChannelAndObject {
        /// `channel_number_index` (7 bits).
        channel_number_index: u8,
        /// `reserved` (1 bit) after `channel_number_index`.
        reserved_channel: u8,
        /// `number_objects` (7 bits).
        number_objects: u8,
        /// `reserved` (1 bit) after `number_objects`.
        reserved_object: u8,
    },
    /// 3 — HOA signal.
    Hoa {
        /// `hoa_order` (4 bits) = `order` + 1 of GY/T 363 Annex A.
        hoa_order: u8,
    },
    /// 4..=15 — reserved `content_type`, no dependent fields; carries the value.
    Reserved(u8),
}

impl Avs3AudioContent {
    /// The 4-bit `content_type`.
    #[must_use]
    pub const fn content_type(&self) -> u8 {
        match self {
            Self::Channel { .. } => 0,
            Self::Object { .. } => 1,
            Self::ChannelAndObject { .. } => 2,
            Self::Hoa { .. } => 3,
            Self::Reserved(v) => *v,
        }
    }

    /// Spec label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Channel { .. } => "channel signal",
            Self::Object { .. } => "object signal",
            Self::ChannelAndObject { .. } => "channel and object signal",
            Self::Hoa { .. } => "HOA signal",
            Self::Reserved(_) => "reserved",
        }
    }
}
broadcast_core::impl_spec_display!(Avs3AudioContent, Reserved);

/// `Avs3AudioGASpecificConfig` (general-bit-rate coding, `audio_codec_id` 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Avs3AudioGaConfig {
    /// `sampling_frequency_index` (4 bits).
    pub sampling_frequency_index: u8,
    /// `nn_type` (3 bits).
    pub nn_type: u8,
    /// `reserved` (1 bit) between `nn_type` and `content_type`.
    pub reserved: u8,
    /// `content_type` and dependent fields.
    pub content: Avs3AudioContent,
    /// `total_bitrate` (16 bits, kbps).
    pub total_bitrate: u16,
    /// `resolution` (2 bits).
    pub resolution: u8,
    /// Trailing `reserved`: 2 bits when `content_type` is 3 (HOA), else 6 bits.
    pub reserved_tail: u8,
}

/// `Avs3AudioLLSpecificConfig` (lossless coding, `audio_codec_id` 1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Avs3AudioLlConfig {
    /// `sampling_frequency_index` (4 bits).
    pub sampling_frequency_index: u8,
    /// `sampling_frequency` (24 bits, Hz), present iff the index is 0xF.
    pub sampling_frequency: Option<u32>,
    /// `anc_data_index` (1 bit).
    pub anc_data_index: bool,
    /// `coding_profile` (3 bits).
    pub coding_profile: u8,
    /// `channel_number` (8 bits).
    pub channel_number: u8,
    /// `resolution` (2 bits).
    pub resolution: u8,
    /// `addition_info` bytes (`addition_info_length` is their count).
    pub addition_info: Vec<u8>,
    /// Trailing `reserved` (2 bits).
    pub reserved: u8,
}

/// `Avs3AudioGHSpecificConfig` (general high-bit-rate coding, `audio_codec_id`
/// 0, T/AI 109.7-2024 clause 5.1.2.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Avs3AudioGhConfig {
    /// `sampling_frequency_index` (4 bits).
    pub sampling_frequency_index: u8,
    /// `anc_data_index` (1 bit).
    pub anc_data_index: bool,
    /// `coding_profile` (3 bits).
    pub coding_profile: u8,
    /// `bitstream_type` (1 bit).
    pub bitstream_type: bool,
    /// `channel_number_index` (7 bits).
    pub channel_number_index: u8,
    /// `bitrate_index` (4 bits).
    pub bitrate_index: u8,
    /// `raw_frame_length` (16 bits).
    pub raw_frame_length: u16,
    /// `resolution` (2 bits).
    pub resolution: u8,
    /// `addition_info` bytes (`addition_info_length` is their count).
    pub addition_info: Vec<u8>,
    /// Trailing `reserved` (6 bits).
    pub reserved: u8,
}

/// The configuration selected by `audio_codec_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Ca3Config {
    /// `audio_codec_id == 2`: general-bit-rate coding.
    GeneralBitrate(Avs3AudioGaConfig),
    /// `audio_codec_id == 1`: lossless coding.
    Lossless(Avs3AudioLlConfig),
    /// `audio_codec_id == 0`: general high-bit-rate coding (T/AI 109.7-2024).
    GeneralHigh(Avs3AudioGhConfig),
    /// Any other `audio_codec_id`: no configuration is defined; the whole box
    /// body (including the 4-bit id) is preserved.
    Other {
        /// The 4-bit `audio_codec_id`.
        audio_codec_id: u8,
        /// The complete `dca3` body, verbatim.
        body: Vec<u8>,
    },
}

/// `CA3SpecificBox` — the body of the `dca3` box (A.4.3.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ca3SpecificBox {
    /// `audio_codec_id` and the selected configuration.
    pub config: Ca3Config,
}

impl Ca3Config {
    /// Spec label of the configuration kind.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::GeneralBitrate(_) => "general full-rate (audio_codec_id 2)",
            Self::Lossless(_) => "lossless (audio_codec_id 1)",
            Self::GeneralHigh(_) => "general high-rate (audio_codec_id 0)",
            Self::Other { .. } => "reserved audio_codec_id",
        }
    }

    /// The 4-bit `audio_codec_id`.
    #[must_use]
    pub const fn audio_codec_id(&self) -> u8 {
        match self {
            Self::GeneralBitrate(_) => 2,
            Self::Lossless(_) => 1,
            Self::GeneralHigh(_) => 0,
            Self::Other { audio_codec_id, .. } => *audio_codec_id,
        }
    }
}

broadcast_core::impl_spec_display!(Ca3Config);

fn parse_ga(r: &mut BitReader<'_>) -> Result<Avs3AudioGaConfig> {
    let w = "dca3 GA config";
    let rd = |r: &mut BitReader<'_>, n: u32| r.read_bits(n, "rd").map_err(|_| short(w));
    let sampling_frequency_index = rd(r, SAMPLING_FREQUENCY_INDEX_BITS)? as u8;
    let nn_type = rd(r, NN_TYPE_BITS)? as u8;
    let reserved = rd(r, 1)? as u8;
    let content_type = rd(r, CONTENT_TYPE_BITS)? as u8;
    let content = match content_type {
        0 => Avs3AudioContent::Channel {
            channel_number_index: rd(r, CHANNEL_NUMBER_INDEX_BITS)? as u8,
            reserved: rd(r, 1)? as u8,
        },
        1 => Avs3AudioContent::Object {
            number_objects: rd(r, NUMBER_OBJECTS_BITS)? as u8,
            reserved: rd(r, 1)? as u8,
        },
        2 => Avs3AudioContent::ChannelAndObject {
            channel_number_index: rd(r, CHANNEL_NUMBER_INDEX_BITS)? as u8,
            reserved_channel: rd(r, 1)? as u8,
            number_objects: rd(r, NUMBER_OBJECTS_BITS)? as u8,
            reserved_object: rd(r, 1)? as u8,
        },
        3 => Avs3AudioContent::Hoa {
            hoa_order: rd(r, HOA_ORDER_BITS)? as u8,
        },
        other => Avs3AudioContent::Reserved(other),
    };
    let total_bitrate = rd(r, TOTAL_BITRATE_BITS)? as u16;
    let resolution = rd(r, RESOLUTION_BITS)? as u8;
    let tail_bits = if content_type == CONTENT_TYPE_HOA {
        GA_TAIL_HOA_BITS
    } else {
        GA_TAIL_OTHER_BITS
    };
    let reserved_tail = rd(r, tail_bits)? as u8;
    Ok(Avs3AudioGaConfig {
        sampling_frequency_index,
        nn_type,
        reserved,
        content,
        total_bitrate,
        resolution,
        reserved_tail,
    })
}

fn parse_gh(r: &mut BitReader<'_>) -> Result<Avs3AudioGhConfig> {
    let w = "dca3 GH config";
    let rd = |r: &mut BitReader<'_>, n: u32| r.read_bits(n, "rd").map_err(|_| short(w));
    let sampling_frequency_index = rd(r, SAMPLING_FREQUENCY_INDEX_BITS)? as u8;
    let anc_data_index = rd(r, 1)? != 0;
    let coding_profile = rd(r, CODING_PROFILE_BITS)? as u8;
    let bitstream_type = rd(r, 1)? != 0;
    let channel_number_index = rd(r, CHANNEL_NUMBER_INDEX_BITS)? as u8;
    let bitrate_index = rd(r, BITRATE_INDEX_BITS)? as u8;
    let raw_frame_length = rd(r, RAW_FRAME_LENGTH_BITS)? as u16;
    let resolution = rd(r, RESOLUTION_BITS)? as u8;
    let n = rd(r, ADDITION_INFO_LENGTH_BITS)? as usize;
    let mut addition_info = Vec::with_capacity(n.min(r.bits_remaining() / u8::BITS as usize));
    for _ in 0..n {
        addition_info.push(rd(r, u8::BITS as usize as u32)? as u8);
    }
    let reserved = rd(r, GH_RESERVED_BITS)? as u8;
    Ok(Avs3AudioGhConfig {
        sampling_frequency_index,
        anc_data_index,
        coding_profile,
        bitstream_type,
        channel_number_index,
        bitrate_index,
        raw_frame_length,
        resolution,
        addition_info,
        reserved,
    })
}

fn parse_ll(r: &mut BitReader<'_>) -> Result<Avs3AudioLlConfig> {
    let w = "dca3 LL config";
    let rd = |r: &mut BitReader<'_>, n: u32| r.read_bits(n, "rd").map_err(|_| short(w));
    let sampling_frequency_index = rd(r, SAMPLING_FREQUENCY_INDEX_BITS)? as u8;
    let sampling_frequency = if sampling_frequency_index == SAMPLING_FREQUENCY_INDEX_EXPLICIT {
        Some(rd(r, SAMPLING_FREQUENCY_BITS)? as u32)
    } else {
        None
    };
    let anc_data_index = rd(r, 1)? != 0;
    let coding_profile = rd(r, CODING_PROFILE_BITS)? as u8;
    let channel_number = rd(r, CHANNEL_NUMBER_BITS)? as u8;
    let resolution = rd(r, RESOLUTION_BITS)? as u8;
    let n = rd(r, ADDITION_INFO_LENGTH_BITS)? as usize;
    let mut addition_info = Vec::with_capacity(n.min(r.bits_remaining() / u8::BITS as usize));
    for _ in 0..n {
        addition_info.push(rd(r, u8::BITS as usize as u32)? as u8);
    }
    let reserved = rd(r, LL_RESERVED_BITS)? as u8;
    Ok(Avs3AudioLlConfig {
        sampling_frequency_index,
        sampling_frequency,
        anc_data_index,
        coding_profile,
        channel_number,
        resolution,
        addition_info,
        reserved,
    })
}

impl<'a> Parse<'a> for Ca3SpecificBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let first = *bytes
            .first()
            .ok_or(Error::BufferTooShort(BufferTooShort::new(
                1,
                0,
                "dca3 body",
            )))?;
        let id = first >> AUDIO_CODEC_ID_SHIFT;
        let mut r = BitReader::new(bytes);
        r.skip_bits(AUDIO_CODEC_ID_BITS as usize, "dca3 body")
            .map_err(|_| short("dca3 body"))?;
        let config = match id {
            2 => Ca3Config::GeneralBitrate(parse_ga(&mut r)?),
            1 => Ca3Config::Lossless(parse_ll(&mut r)?),
            0 => Ca3Config::GeneralHigh(parse_gh(&mut r)?),
            other => {
                return Ok(Self {
                    config: Ca3Config::Other {
                        audio_codec_id: other,
                        body: bytes.to_vec(),
                    },
                });
            }
        };
        if r.bits_remaining() >= u8::BITS as usize {
            return Err(Error::InvalidInput("dca3 body has trailing bytes"));
        }
        Ok(Self { config })
    }
}

impl Ca3SpecificBox {
    fn bits(&self) -> usize {
        match &self.config {
            Ca3Config::GeneralBitrate(g) => {
                let content = match g.content {
                    Avs3AudioContent::Channel { .. } | Avs3AudioContent::Object { .. } => 8,
                    Avs3AudioContent::ChannelAndObject { .. } => 16,
                    Avs3AudioContent::Hoa { .. } => 4,
                    Avs3AudioContent::Reserved(_) => 0,
                };
                let tail = if g.content.content_type() == CONTENT_TYPE_HOA {
                    GA_TAIL_HOA_BITS
                } else {
                    GA_TAIL_OTHER_BITS
                };
                SAMPLING_FREQUENCY_INDEX_BITS as usize
                    + NN_TYPE_BITS as usize
                    + 1
                    + CONTENT_TYPE_BITS as usize
                    + content
                    + TOTAL_BITRATE_BITS as usize
                    + RESOLUTION_BITS as usize
                    + tail as usize
            }
            Ca3Config::Lossless(l) => {
                let sf = if l.sampling_frequency.is_some() {
                    SAMPLING_FREQUENCY_BITS as usize
                } else {
                    0
                };
                SAMPLING_FREQUENCY_INDEX_BITS as usize
                    + sf
                    + 1
                    + CODING_PROFILE_BITS as usize
                    + CHANNEL_NUMBER_BITS as usize
                    + RESOLUTION_BITS as usize
                    + ADDITION_INFO_LENGTH_BITS as usize
                    + u8::BITS as usize * l.addition_info.len()
                    + LL_RESERVED_BITS as usize
            }
            Ca3Config::GeneralHigh(g) => {
                SAMPLING_FREQUENCY_INDEX_BITS as usize
                    + 1
                    + CODING_PROFILE_BITS as usize
                    + 1
                    + CHANNEL_NUMBER_INDEX_BITS as usize
                    + BITRATE_INDEX_BITS as usize
                    + RAW_FRAME_LENGTH_BITS as usize
                    + RESOLUTION_BITS as usize
                    + ADDITION_INFO_LENGTH_BITS as usize
                    + u8::BITS as usize * g.addition_info.len()
                    + GH_RESERVED_BITS as usize
            }
            Ca3Config::Other { body, .. } => u8::BITS as usize * body.len(),
        }
    }
}

impl Serialize for Ca3SpecificBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        self.bits().div_ceil(u8::BITS as usize)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "Ca3SpecificBox")?;
        if let Ca3Config::Other {
            body,
            audio_codec_id,
        } = &self.config
        {
            if body.first().map(|b| b >> AUDIO_CODEC_ID_SHIFT) != Some(*audio_codec_id)
                || matches!(
                    *audio_codec_id,
                    AUDIO_CODEC_ID_GENERAL_HIGH..=AUDIO_CODEC_ID_GENERAL_BITRATE
                )
            {
                return Err(Error::InvalidInput(
                    "dca3 Other body must start with a non-1/2 audio_codec_id",
                ));
            }
            buf[..need].copy_from_slice(body);
            return Ok(need);
        }
        buf[..need].fill(0);
        let mut w = BitWriter::new(&mut buf[..need]);
        w.write_field::<Error>(
            u64::from(self.config.audio_codec_id()),
            AUDIO_CODEC_ID_BITS,
            "audio_codec_id",
        )?;
        match &self.config {
            Ca3Config::GeneralBitrate(g) => {
                w.write_field::<Error>(
                    u64::from(g.sampling_frequency_index),
                    SAMPLING_FREQUENCY_INDEX_BITS,
                    "sampling_frequency_index",
                )?;
                w.write_field::<Error>(u64::from(g.nn_type), NN_TYPE_BITS, "nn_type")?;
                w.write_field::<Error>(u64::from(g.reserved), 1, "reserved")?;
                w.write_field::<Error>(
                    u64::from(g.content.content_type()),
                    CONTENT_TYPE_BITS,
                    "content_type",
                )?;
                match g.content {
                    Avs3AudioContent::Channel {
                        channel_number_index,
                        reserved,
                    } => {
                        w.write_field::<Error>(
                            u64::from(channel_number_index),
                            CHANNEL_NUMBER_INDEX_BITS,
                            "channel_number_index",
                        )?;
                        w.write_field::<Error>(u64::from(reserved), 1, "reserved")?;
                    }
                    Avs3AudioContent::Object {
                        number_objects,
                        reserved,
                    } => {
                        w.write_field::<Error>(
                            u64::from(number_objects),
                            NUMBER_OBJECTS_BITS,
                            "number_objects",
                        )?;
                        w.write_field::<Error>(u64::from(reserved), 1, "reserved")?;
                    }
                    Avs3AudioContent::ChannelAndObject {
                        channel_number_index,
                        reserved_channel,
                        number_objects,
                        reserved_object,
                    } => {
                        w.write_field::<Error>(
                            u64::from(channel_number_index),
                            CHANNEL_NUMBER_INDEX_BITS,
                            "channel_number_index",
                        )?;
                        w.write_field::<Error>(u64::from(reserved_channel), 1, "reserved")?;
                        w.write_field::<Error>(
                            u64::from(number_objects),
                            NUMBER_OBJECTS_BITS,
                            "number_objects",
                        )?;
                        w.write_field::<Error>(u64::from(reserved_object), 1, "reserved")?;
                    }
                    Avs3AudioContent::Hoa { hoa_order } => {
                        w.write_field::<Error>(u64::from(hoa_order), HOA_ORDER_BITS, "hoa_order")?;
                    }
                    Avs3AudioContent::Reserved(_) => {}
                }
                w.write_field::<Error>(
                    u64::from(g.total_bitrate),
                    TOTAL_BITRATE_BITS,
                    "total_bitrate",
                )?;
                w.write_field::<Error>(u64::from(g.resolution), RESOLUTION_BITS, "resolution")?;
                let tail_bits = if g.content.content_type() == CONTENT_TYPE_HOA {
                    GA_TAIL_HOA_BITS
                } else {
                    GA_TAIL_OTHER_BITS
                };
                w.write_field::<Error>(u64::from(g.reserved_tail), tail_bits, "reserved")?;
            }
            Ca3Config::Lossless(l) => {
                let explicit = l.sampling_frequency_index == SAMPLING_FREQUENCY_INDEX_EXPLICIT;
                w.write_field::<Error>(
                    u64::from(l.sampling_frequency_index),
                    SAMPLING_FREQUENCY_INDEX_BITS,
                    "sampling_frequency_index",
                )?;
                match (explicit, l.sampling_frequency) {
                    (true, Some(f)) => w.write_field::<Error>(
                        u64::from(f),
                        SAMPLING_FREQUENCY_BITS,
                        "sampling_frequency",
                    )?,
                    (false, None) => {}
                    _ => {
                        return Err(Error::InvalidInput(
                            "sampling_frequency present iff sampling_frequency_index == 0xF",
                        ));
                    }
                }
                w.write_field::<Error>(u64::from(l.anc_data_index), 1, "anc_data_index")?;
                w.write_field::<Error>(
                    u64::from(l.coding_profile),
                    CODING_PROFILE_BITS,
                    "coding_profile",
                )?;
                w.write_field::<Error>(
                    u64::from(l.channel_number),
                    CHANNEL_NUMBER_BITS,
                    "channel_number",
                )?;
                w.write_field::<Error>(u64::from(l.resolution), RESOLUTION_BITS, "resolution")?;
                let n = fit_u16(l.addition_info.len(), "addition_info_length")?;
                w.write_field::<Error>(
                    u64::from(n),
                    ADDITION_INFO_LENGTH_BITS,
                    "addition_info_length",
                )?;
                for b in &l.addition_info {
                    w.write_field::<Error>(
                        u64::from(*b),
                        u8::BITS as usize as u32,
                        "addition_info",
                    )?;
                }
                w.write_field::<Error>(u64::from(l.reserved), LL_RESERVED_BITS, "reserved")?;
            }
            Ca3Config::GeneralHigh(g) => {
                w.write_field::<Error>(
                    u64::from(g.sampling_frequency_index),
                    SAMPLING_FREQUENCY_INDEX_BITS,
                    "sampling_frequency_index",
                )?;
                w.write_field::<Error>(u64::from(g.anc_data_index), 1, "anc_data_index")?;
                w.write_field::<Error>(
                    u64::from(g.coding_profile),
                    CODING_PROFILE_BITS,
                    "coding_profile",
                )?;
                w.write_field::<Error>(u64::from(g.bitstream_type), 1, "bitstream_type")?;
                w.write_field::<Error>(
                    u64::from(g.channel_number_index),
                    CHANNEL_NUMBER_INDEX_BITS,
                    "channel_number_index",
                )?;
                w.write_field::<Error>(
                    u64::from(g.bitrate_index),
                    BITRATE_INDEX_BITS,
                    "bitrate_index",
                )?;
                w.write_field::<Error>(
                    u64::from(g.raw_frame_length),
                    RAW_FRAME_LENGTH_BITS,
                    "raw_frame_length",
                )?;
                w.write_field::<Error>(u64::from(g.resolution), RESOLUTION_BITS, "resolution")?;
                let n = fit_u16(g.addition_info.len(), "addition_info_length")?;
                w.write_field::<Error>(
                    u64::from(n),
                    ADDITION_INFO_LENGTH_BITS,
                    "addition_info_length",
                )?;
                for b in &g.addition_info {
                    w.write_field::<Error>(
                        u64::from(*b),
                        u8::BITS as usize as u32,
                        "addition_info",
                    )?;
                }
                w.write_field::<Error>(u64::from(g.reserved), GH_RESERVED_BITS, "reserved")?;
            }
            Ca3Config::Other { .. } => {}
        }
        Ok(need)
    }
}

impl Avs3AudioGaConfig {
    /// A general-bit-rate configuration. The reserved bits are zero.
    ///
    /// # Errors
    ///
    /// A field wider than its bit count in `Avs3AudioGASpecificConfig`.
    pub fn new(
        sampling_frequency_index: u8,
        nn_type: u8,
        content: Avs3AudioContent,
        total_bitrate: u16,
        resolution: u8,
    ) -> Result<Self> {
        broadcast_core::len::fit_bits(
            u64::from(sampling_frequency_index),
            SAMPLING_FREQUENCY_INDEX_BITS,
            "dca3 sampling_frequency_index",
        )?;
        broadcast_core::len::fit_bits(u64::from(nn_type), NN_TYPE_BITS, "dca3 nn_type")?;
        broadcast_core::len::fit_bits(u64::from(resolution), RESOLUTION_BITS, "dca3 resolution")?;
        Ok(Self {
            sampling_frequency_index,
            nn_type,
            reserved: 0,
            content,
            total_bitrate,
            resolution,
            reserved_tail: 0,
        })
    }
}

impl Avs3AudioGhConfig {
    /// A general high-bit-rate configuration with `anc_data_index` and `bitstream_type` clear
    /// (set the public fields for others). The reserved bits are zero.
    ///
    /// # Errors
    ///
    /// A field wider than its bit count in `Avs3AudioGHSpecificConfig`.
    pub fn new(
        sampling_frequency_index: u8,
        coding_profile: u8,
        channel_number_index: u8,
        bitrate_index: u8,
        raw_frame_length: u16,
        resolution: u8,
        addition_info: Vec<u8>,
    ) -> Result<Self> {
        let fit = |v: u8, bits: u32, what: &'static str| {
            broadcast_core::len::fit_bits(u64::from(v), bits, what)
        };
        fit(
            sampling_frequency_index,
            SAMPLING_FREQUENCY_INDEX_BITS,
            "dca3 sampling_frequency_index",
        )?;
        fit(coding_profile, CODING_PROFILE_BITS, "dca3 coding_profile")?;
        fit(
            channel_number_index,
            CHANNEL_NUMBER_INDEX_BITS,
            "dca3 channel_number_index",
        )?;
        fit(bitrate_index, BITRATE_INDEX_BITS, "dca3 bitrate_index")?;
        fit(resolution, RESOLUTION_BITS, "dca3 resolution")?;
        fit_u16(addition_info.len(), "dca3 addition_info length")?;
        Ok(Self {
            sampling_frequency_index,
            anc_data_index: false,
            coding_profile,
            bitstream_type: false,
            channel_number_index,
            bitrate_index,
            raw_frame_length,
            resolution,
            addition_info,
            reserved: 0,
        })
    }
}

impl Avs3AudioLlConfig {
    /// A lossless configuration; `sampling_frequency` is present exactly when the index is
    /// [`SAMPLING_FREQUENCY_INDEX_EXPLICIT`]. The reserved bits are zero.
    ///
    /// # Errors
    ///
    /// A field wider than its bit count in `Avs3AudioLLSpecificConfig`, or a
    /// `sampling_frequency` that does not match the index.
    pub fn new(
        sampling_frequency_index: u8,
        sampling_frequency: Option<u32>,
        anc_data_index: bool,
        coding_profile: u8,
        channel_number: u8,
        resolution: u8,
        addition_info: Vec<u8>,
    ) -> Result<Self> {
        broadcast_core::len::fit_bits(
            u64::from(sampling_frequency_index),
            SAMPLING_FREQUENCY_INDEX_BITS,
            "dca3 sampling_frequency_index",
        )?;
        broadcast_core::len::fit_bits(
            u64::from(coding_profile),
            CODING_PROFILE_BITS,
            "dca3 coding_profile",
        )?;
        broadcast_core::len::fit_bits(u64::from(resolution), RESOLUTION_BITS, "dca3 resolution")?;
        if let Some(hz) = sampling_frequency {
            broadcast_core::len::fit_bits(
                u64::from(hz),
                SAMPLING_FREQUENCY_BITS,
                "dca3 sampling_frequency",
            )?;
        }
        if (sampling_frequency_index == SAMPLING_FREQUENCY_INDEX_EXPLICIT)
            != sampling_frequency.is_some()
        {
            return Err(Error::InvalidInput(
                "dca3 sampling_frequency is present exactly when the index is 0xF",
            ));
        }
        fit_u16(addition_info.len(), "dca3 addition_info length")?;
        Ok(Self {
            sampling_frequency_index,
            sampling_frequency,
            anc_data_index,
            coding_profile,
            channel_number,
            resolution,
            addition_info,
            reserved: 0,
        })
    }
}

impl Ca3SpecificBox {
    /// A `dca3` box carrying `config`.
    #[must_use]
    pub const fn new(config: Ca3Config) -> Self {
        Self { config }
    }

    /// The decoder configuration record.
    #[must_use]
    pub const fn config(&self) -> &Ca3Config {
        &self.config
    }
}

/// `av3a`, the AVS3 Audio Vivid sample entry (T/AI 109.7-2024 5.1.3.2).
///
/// A plain `AudioSampleEntry` carrying one mandatory `dca3`. Its
/// `ChannelCount`, `SampleSize` and `SampleRate` are carried as read but
/// decoders shall ignore them, because the `dca3` config supplies them.
///
/// Spec-only: implemented from T/AI 109.7-2024, not yet verified against a
/// real file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Av3aSampleEntry {
    entry: ParsedAudioSampleEntry,
}

impl Av3aSampleEntry {
    /// Build a plain `av3a` entry from its data reference, channel count and
    /// sampling rate. Other AudioSampleEntry fields use the entry's
    /// documented defaults and have `with_*` setters.
    #[must_use]
    pub const fn new(data_reference_index: u16, channelcount: u16, samplerate: u32) -> Self {
        Self {
            entry: ParsedAudioSampleEntry {
                reserved: [0; crate::sample_entries::SAMPLE_ENTRY_RESERVED_LEN],
                entry_version: 0,
                reserved_1: [0; crate::sample_entries::SAMPLE_ENTRY_RESERVED_LEN],
                data_reference_index,
                channelcount,
                samplesize: 0,
                compression_id_and_packet_size: [0; core::mem::size_of::<u32>()],
                samplerate,
                quicktime: None,
                config_boxes: alloc::vec::Vec::new(),
                trailing: alloc::vec::Vec::new(),
            },
        }
    }

    /// Set the six `SampleEntry.reserved` bytes.
    #[must_use]
    pub fn with_reserved(
        mut self,
        reserved: [u8; crate::sample_entries::SAMPLE_ENTRY_RESERVED_LEN],
    ) -> Self {
        self.entry.reserved = reserved;
        self
    }

    /// Set the 16-bit block carrying `entry_version` and `reserved[3]`.
    #[must_use]
    pub fn with_entry_version(mut self, entry_version: u16) -> Self {
        self.entry.entry_version = entry_version;
        self
    }

    /// Set the six reserved/vendor bytes after `entry_version`.
    #[must_use]
    pub fn with_reserved_1(
        mut self,
        reserved_1: [u8; crate::sample_entries::SAMPLE_ENTRY_RESERVED_LEN],
    ) -> Self {
        self.entry.reserved_1 = reserved_1;
        self
    }

    /// Set the sample size the decoder shall ignore.
    #[must_use]
    pub fn with_samplesize(mut self, samplesize: u16) -> Self {
        self.entry.samplesize = samplesize;
        self
    }

    /// Set the compression id and packet size block.
    #[must_use]
    pub fn with_compression_id_and_packet_size(
        mut self,
        compression_id_and_packet_size: [u8; core::mem::size_of::<u32>()],
    ) -> Self {
        self.entry.compression_id_and_packet_size = compression_id_and_packet_size;
        self
    }

    /// Set the child boxes after the fixed audio fields.
    #[must_use]
    pub fn with_config_boxes(
        mut self,
        config_boxes: alloc::vec::Vec<crate::box_support::OpaqueBox>,
    ) -> Self {
        self.entry.config_boxes = config_boxes;
        self
    }

    /// Set the bytes after the last framed child.
    #[must_use]
    pub fn with_trailing(mut self, trailing: alloc::vec::Vec<u8>) -> Self {
        self.entry.trailing = trailing;
        self
    }

    /// Parse a complete `av3a` entry, box header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != AV3A_FOURCC {
            return Err(Error::UnexpectedBox { expected: "av3a" });
        }
        Ok(Self {
            entry: parse_audio_sample_entry(bytes, "av3a")?,
        })
    }

    /// The six `SampleEntry.reserved` bytes.
    #[must_use]
    pub fn reserved(&self) -> [u8; crate::sample_entries::SAMPLE_ENTRY_RESERVED_LEN] {
        self.entry.reserved
    }

    /// The 16-bit block that carries `entry_version` and `reserved[3]`.
    #[must_use]
    pub const fn entry_version(&self) -> u16 {
        self.entry.entry_version
    }

    /// Six reserved/vendor bytes.
    #[must_use]
    pub fn reserved_1(&self) -> [u8; crate::sample_entries::SAMPLE_ENTRY_RESERVED_LEN] {
        self.entry.reserved_1
    }

    /// `data_reference_index`.
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.entry.data_reference_index
    }

    /// The `ChannelCount` the decoder shall ignore.
    #[must_use]
    pub const fn channelcount(&self) -> u16 {
        self.entry.channelcount
    }

    /// The `SampleSize` the decoder shall ignore.
    #[must_use]
    pub const fn samplesize(&self) -> u16 {
        self.entry.samplesize
    }

    /// Compression id and packet size.
    #[must_use]
    pub const fn compression_id_and_packet_size(&self) -> [u8; core::mem::size_of::<u32>()] {
        self.entry.compression_id_and_packet_size
    }

    /// The 16.16 `SampleRate` the decoder shall ignore.
    #[must_use]
    pub const fn samplerate(&self) -> u32 {
        self.entry.samplerate
    }

    /// Bytes of the fixed part before the children.
    pub(crate) fn fixed_len(&self) -> usize {
        self.entry.fixed_len()
    }

    /// The typed `dca3` child, or an error when its body is malformed.
    pub fn specific_box(&self) -> Result<Option<Ca3SpecificBox>> {
        self.entry
            .config_boxes
            .iter()
            .find(|child| child.box_type == DCA3_FOURCC)
            .map(|child| Ca3SpecificBox::parse(&child.data))
            .transpose()
    }

    /// Every child after the fixed audio fields, verbatim.
    #[must_use]
    pub fn config_boxes(&self) -> &[crate::box_support::OpaqueBox] {
        &self.entry.config_boxes
    }

    /// Bytes after the last framed child, kept for a byte-exact rewrite.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.entry.trailing
    }
}

impl<'a> Parse<'a> for Av3aSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for Av3aSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        audio_sample_entry_serialized_len(
            &self.entry.quicktime,
            &self.entry.config_boxes,
            &self.entry.trailing,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        serialize_audio_sample_entry(
            buf,
            AudioSampleEntryFields {
                fourcc: &AV3A_FOURCC,
                reserved: self.entry.reserved,
                entry_version: self.entry.entry_version,
                reserved_1: self.entry.reserved_1,
                data_reference_index: self.entry.data_reference_index,
                channelcount: self.entry.channelcount,
                samplesize: self.entry.samplesize,
                compression_id_and_packet_size: self.entry.compression_id_and_packet_size,
                samplerate: self.entry.samplerate,
                quicktime: &self.entry.quicktime,
                config_boxes: &self.entry.config_boxes,
                trailing: &self.entry.trailing,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn round_trip(bytes: &[u8]) -> Ca3SpecificBox {
        let b = Ca3SpecificBox::parse(bytes).unwrap();
        assert_eq!(b.serialized_len(), bytes.len(), "length matches the wire");
        let mut out = vec![0u8; b.serialized_len()];
        let n = b.serialize_into(&mut out).unwrap();
        assert_eq!(&out[..n], bytes, "byte-exact round trip");
        b
    }

    /// A.4.2.1 with `content_type` 0 (channel signal): id 2, sfi 2 (48 kHz),
    /// nn_type 1, content_type 0, channel_number_index 0x02 (5.1), total_bitrate
    /// 0x0140 (320), resolution 2 (24-bit), reserved all zero.
    #[test]
    fn dca3_general_channel_signal() {
        // 0010 0010 | 001 0 0000 | 0000010 0 | 0x01 0x40 | 10 000000
        let bytes = [0x22, 0x20, 0x04, 0x01, 0x40, 0x80];
        let b = round_trip(&bytes);
        let Ca3Config::GeneralBitrate(g) = b.config else {
            panic!()
        };
        assert_eq!((g.sampling_frequency_index, g.nn_type), (2, 1));
        assert_eq!(
            g.content,
            Avs3AudioContent::Channel {
                channel_number_index: 2,
                reserved: 0
            }
        );
        assert_eq!(
            (g.total_bitrate, g.resolution, g.reserved_tail),
            (320, 2, 0)
        );
    }

    /// `content_type` 2 (channel + objects) and 3 (HOA, nibble-packed, with the
    /// 2-bit trailing reserved).
    #[test]
    fn dca3_general_mixed_and_hoa() {
        // id 2, sfi 1, nn 0, rsv 0, ct 2 | ch idx 3 rsv0 | n_obj 4 rsv0 | br 0x0100 | res 1 + 000000
        let mixed = [0x21, 0x02, 0x06, 0x08, 0x01, 0x00, 0x40];
        let b = round_trip(&mixed);
        let Ca3Config::GeneralBitrate(g) = b.config else {
            panic!()
        };
        assert_eq!(
            g.content,
            Avs3AudioContent::ChannelAndObject {
                channel_number_index: 3,
                reserved_channel: 0,
                number_objects: 4,
                reserved_object: 0
            }
        );
        // HOA: id 2, sfi 2, nn 0 rsv 0 ct 3 | hoa_order 3 (4 bits) | br 0x0200 | res 2 + rsv 00
        // bits: 0010 0010 0000 0011 0011 0000 0010 0000 0000 10 00 -> 24 bits
        let hoa = [0x22, 0x03, 0x30, 0x20, 0x08];
        let b = round_trip(&hoa);
        let Ca3Config::GeneralBitrate(g) = b.config else {
            panic!()
        };
        assert_eq!(g.content, Avs3AudioContent::Hoa { hoa_order: 3 });
        assert_eq!((g.total_bitrate, g.resolution), (0x0200, 2));
    }

    /// A.4.2.2 lossless: id 1, sfi 0xF with an explicit 24-bit frequency
    /// (96000 = 0x017700), anc 0, profile 0, channel_number 2, resolution 2,
    /// addition_info_length 2 (0xDE 0xAD), reserved 0.
    #[test]
    fn dca3_lossless_explicit_frequency() {
        let ll = Ca3SpecificBox {
            config: Ca3Config::Lossless(Avs3AudioLlConfig {
                sampling_frequency_index: 0xF,
                sampling_frequency: Some(96_000),
                anc_data_index: false,
                coding_profile: 0,
                channel_number: 2,
                resolution: 2,
                addition_info: vec![0xDE, 0xAD],
                reserved: 0,
            }),
        };
        let mut out = vec![0u8; ll.serialized_len()];
        let n = ll.serialize_into(&mut out).unwrap();
        // bit stream: 0001 1111 | 00000001 01110111 00000000 (96000) | anc 0 profile 000
        // | channel_number 00000010 | resolution 10 | length 0000000000000010
        // | 11011110 10101101 | reserved 00, packed MSB-first into 10 bytes.
        assert_eq!(
            &out[..n],
            &[0x1F, 0x01, 0x77, 0x00, 0x00, 0x28, 0x00, 0x0B, 0x7A, 0xB4][..]
        );
        let back = Ca3SpecificBox::parse(&out[..n]).unwrap();
        assert_eq!(back, ll);
    }

    /// T/AI 109.7-2024 5.1.2.2 (`audio_codec_id` 0): sfi 2, anc 0, profile 0,
    /// bitstream_type 1, channel_number_index 2, bitrate_index 3, raw_frame_length
    /// 0x0400, resolution 2, no addition_info, reserved 0.
    #[test]
    fn dca3_general_high_bitrate() {
        // bit stream: id 0000 sfi 0010 | anc 0 profile 000 bitstream_type 1
        // channel_number_index 0000010 | bitrate_index 0011 | raw_frame_length
        // 0000010000000000 | resolution 10 | addition_info_length 0 | reserved 000000
        let g = Avs3AudioGhConfig {
            sampling_frequency_index: 2,
            anc_data_index: false,
            coding_profile: 0,
            bitstream_type: true,
            channel_number_index: 2,
            bitrate_index: 3,
            raw_frame_length: 0x0400,
            resolution: 2,
            addition_info: vec![],
            reserved: 0,
        };
        let b = Ca3SpecificBox {
            config: Ca3Config::GeneralHigh(g),
        };
        let mut out = vec![0u8; b.serialized_len()];
        let n = b.serialize_into(&mut out).unwrap();
        assert_eq!(n, 8);
        assert_eq!(
            &out[..n],
            &[0x02, 0x08, 0x23, 0x04, 0x00, 0x80, 0x00, 0x00][..]
        );
        assert_eq!(round_trip(&out[..n]), b);
    }

    #[test]
    fn dca3_other_codec_id_is_preserved_and_malformed_rejected() {
        let b = round_trip(&[0x70, 0xAB, 0xCD]);
        assert_eq!(b.config.audio_codec_id(), 7);
        assert!(matches!(
            Ca3SpecificBox::parse(&[]),
            Err(crate::error::Error::BufferTooShort(..))
        ));
        assert!(
            matches!(
                Ca3SpecificBox::parse(&[0x22, 0x20]),
                Err(crate::error::Error::BufferTooShort(..))
            ),
            "truncated GA config"
        );
        assert!(
            matches!(
                Ca3SpecificBox::parse(&[0x22, 0x20, 0x04, 0x01, 0x40, 0x80, 0xFF]),
                Err(crate::error::Error::InvalidInput(..))
            ),
            "trailing"
        );
        // an Other body that claims id 2 would not round-trip as GA
        let bad = Ca3SpecificBox {
            config: Ca3Config::Other {
                audio_codec_id: 2,
                body: vec![0x20],
            },
        };
        assert!(matches!(
            bad.serialize_into(&mut [0u8; 4]),
            Err(crate::error::Error::InvalidInput(..))
        ));
    }

    #[test]
    fn dca3_serialize_rejects_overwide_and_inconsistent() {
        let mut g = match round_trip(&[0x22, 0x20, 0x04, 0x01, 0x40, 0x80]).config {
            Ca3Config::GeneralBitrate(g) => g,
            _ => unreachable!(),
        };
        g.nn_type = 8;
        let b = Ca3SpecificBox {
            config: Ca3Config::GeneralBitrate(g),
        };
        assert!(matches!(
            b.serialize_into(&mut [0u8; 8]),
            Err(crate::error::Error::FieldOverflow(..))
        ));
        let b = Ca3SpecificBox {
            config: Ca3Config::Lossless(Avs3AudioLlConfig {
                sampling_frequency_index: 0xF,
                sampling_frequency: None,
                anc_data_index: false,
                coding_profile: 0,
                channel_number: 2,
                resolution: 1,
                addition_info: vec![],
                reserved: 0,
            }),
        };
        assert!(matches!(
            b.serialize_into(&mut [0u8; 16]),
            Err(crate::error::Error::InvalidInput(..))
        ));
    }

    /// A.4.2.2 lossless with `sampling_frequency_index` 2 (48 kHz), no explicit
    /// `sampling_frequency`, and five `addition_info` bytes: 80 bits = 10 bytes.
    #[test]
    fn dca3_lossless_non_explicit_frequency_with_long_addition_info() {
        let b = Ca3SpecificBox {
            config: Ca3Config::Lossless(Avs3AudioLlConfig {
                sampling_frequency_index: 2,
                sampling_frequency: None,
                anc_data_index: false,
                coding_profile: 0,
                channel_number: 2,
                resolution: 2,
                addition_info: vec![0xDE, 0xAD, 0xBE, 0xEF, 0x01],
                reserved: 0,
            }),
        };
        assert_eq!(b.serialized_len(), 5 + 5);
        let mut out = vec![0u8; b.serialized_len()];
        let n = b.serialize_into(&mut out).unwrap();
        assert_eq!(n, 10);
        assert_eq!(
            &out[..n],
            &[0x12, 0x00, 0x28, 0x00, 0x17, 0x7A, 0xB6, 0xFB, 0xBC, 0x04][..]
        );
        assert_eq!(Ca3SpecificBox::parse(&out[..n]).unwrap(), b);
    }

    /// T/AI 109.7-2024 5.1.2.2 with five `addition_info` bytes:
    /// 4+4+1+3+1+7+4+16+2+16+40+6 = 104 bits = 13 bytes.
    #[test]
    fn dca3_general_high_with_long_addition_info() {
        let b = Ca3SpecificBox {
            config: Ca3Config::GeneralHigh(Avs3AudioGhConfig {
                sampling_frequency_index: 2,
                anc_data_index: false,
                coding_profile: 0,
                bitstream_type: true,
                channel_number_index: 2,
                bitrate_index: 3,
                raw_frame_length: 0x0400,
                resolution: 2,
                addition_info: vec![0xDE, 0xAD, 0xBE, 0xEF, 0x01],
                reserved: 0,
            }),
        };
        assert_eq!(b.serialized_len(), 8 + 5);
        let mut out = vec![0u8; b.serialized_len()];
        let n = b.serialize_into(&mut out).unwrap();
        assert_eq!(n, 13);
        assert_eq!(
            &out[..n],
            &[
                0x02, 0x08, 0x23, 0x04, 0x00, 0x80, 0x01, 0x77, 0xAB, 0x6F, 0xBB, 0xC0, 0x40
            ][..]
        );
        assert_eq!(Ca3SpecificBox::parse(&out[..n]).unwrap(), b);
    }

    #[test]
    fn spec_enum_labels_are_pinned() {
        for (v, label) in [
            (
                Avs3AudioContent::Channel {
                    channel_number_index: 2,
                    reserved: 0,
                },
                "channel signal",
            ),
            (
                Avs3AudioContent::Object {
                    number_objects: 3,
                    reserved: 0,
                },
                "object signal",
            ),
            (
                Avs3AudioContent::ChannelAndObject {
                    channel_number_index: 2,
                    reserved_channel: 0,
                    number_objects: 3,
                    reserved_object: 0,
                },
                "channel and object signal",
            ),
            (Avs3AudioContent::Hoa { hoa_order: 3 }, "HOA signal"),
            (Avs3AudioContent::Reserved(4), "reserved"),
        ] {
            assert_eq!(v.name(), label);
        }
        assert_eq!(Avs3AudioContent::Reserved(4).to_string(), "reserved(0x04)");
        for (bytes, label) in [
            (
                &[0x22, 0x20, 0x04, 0x01, 0x40, 0x80][..],
                "general full-rate (audio_codec_id 2)",
            ),
            (
                &[0x1F, 0x01, 0x77, 0x00, 0x00, 0x28, 0x00, 0x0B, 0x7A, 0xB4][..],
                "lossless (audio_codec_id 1)",
            ),
            (
                &[0x02, 0x08, 0x23, 0x04, 0x00, 0x80, 0x00, 0x00][..],
                "general high-rate (audio_codec_id 0)",
            ),
            (&[0x70, 0xAB, 0xCD][..], "reserved audio_codec_id"),
        ] {
            let boxed = round_trip(bytes);
            assert_eq!(boxed.config.name(), label);
            assert_eq!(boxed.config.to_string(), label);
        }
    }
}
