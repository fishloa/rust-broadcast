//! The DVD-Video `private_stream_1` substream header: the bytes that open the
//! PES payload of a `stream_id` 0xBD packet and say which substream it
//! carries.
//!
//! ISO/IEC 13818-1 (H.222.0) §2.4.3.7 leaves the `PES_packet_data_byte`s of
//! `private_stream_1` user definable, so this layout is **de facto**, not a
//! standard: it is recorded, with its two agreeing public descriptions and the
//! real files that show it, in
//! `private/specs-verified/mpeg/mpeg-ps/private-stream-1-substream-defacto.md`
//! (rust-broadcast#4421).
//!
//! The header is a substream id, a frame-header count and a 16-bit
//! first-access-unit pointer (4 bytes, the whole header of an AC-3 or DTS
//! substream); an LPCM substream adds three bytes of sample parameters
//! ([`LpcmParameters`]).

use broadcast_core::len::fit_mask;
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::error::{Error, Result};

/// Bytes of the common header: `sub_stream_id`, `number_of_frame_headers` and
/// `first_access_unit_pointer`.
pub const SUBSTREAM_HEADER_LEN: usize =
    core::mem::size_of::<u8>() + core::mem::size_of::<u8>() + core::mem::size_of::<u16>();

/// Bytes the LPCM parameters add after the common header.
pub const LPCM_PARAMETERS_LEN: usize = 3;

/// Offset of the last byte of the pointer field within the header: a
/// `first_access_unit_pointer` counts from there.
const POINTER_BASE: usize = SUBSTREAM_HEADER_LEN - 1;

const SUBPICTURE_FIRST: u8 = 0x20;
const SUBPICTURE_LAST: u8 = 0x3F;
const AC3_FIRST: u8 = 0x80;
const AC3_LAST: u8 = 0x87;
const DTS_FIRST: u8 = 0x88;
const DTS_LAST: u8 = 0x8F;
const LPCM_FIRST: u8 = 0xA0;
const LPCM_LAST: u8 = 0xA7;

const EMPHASIS_FLAG: u8 = 0x80;
const MUTE_FLAG: u8 = 0x40;
const FRAME_RESERVED_SHIFT: u32 = 5;
const FRAME_RESERVED_MASK: u8 = 0x01;
const FRAME_NUMBER_MASK: u8 = 0x1F;

const QUANTIZATION_SHIFT: u32 = 6;
const QUANTIZATION_MASK: u8 = 0x03;
const FREQUENCY_SHIFT: u32 = 4;
const FREQUENCY_MASK: u8 = 0x03;
const FORMAT_RESERVED_SHIFT: u32 = 3;
const FORMAT_RESERVED_MASK: u8 = 0x01;
const CHANNELS_MASK: u8 = 0x07;

const RANGE_X_SHIFT: u32 = 5;
const RANGE_X_MASK: u8 = 0x07;
const RANGE_Y_MASK: u8 = 0x1F;

const QUANTIZATION_CODE_NARROW: u8 = 0;
const QUANTIZATION_CODE_MEDIUM: u8 = 1;
const QUANTIZATION_CODE_WIDE: u8 = 2;
const SAMPLE_BITS_NARROW: u8 = 16;
const SAMPLE_BITS_MEDIUM: u8 = 20;
const SAMPLE_BITS_WIDE: u8 = 24;
const HERTZ_48000: u32 = 48_000;
const HERTZ_96000: u32 = 96_000;
const FREQUENCY_48000: u8 = 0;
const FREQUENCY_96000: u8 = 1;

/// The `sub_stream_id` byte, split into the substream kind and its stream
/// number (the low bits of the id).
///
/// A value outside every assigned range is [`Self::Reserved`], carrying the
/// byte as read, so the header round-trips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SubstreamId {
    /// Subpicture (`0x20..=0x3F`); the stream number is `id - 0x20`.
    Subpicture(u8),
    /// AC-3 audio (`0x80..=0x87`); the stream number is `id - 0x80`.
    Ac3(u8),
    /// DTS audio (`0x88..=0x8F`); the stream number is `id - 0x88`.
    Dts(u8),
    /// Linear PCM audio (`0xA0..=0xA7`); the stream number is `id - 0xA0`.
    Lpcm(u8),
    /// An id outside the assigned ranges, as read.
    Reserved(u8),
}

impl SubstreamId {
    /// Classify a `sub_stream_id` byte.
    #[must_use]
    pub const fn from_wire(id: u8) -> Self {
        match id {
            SUBPICTURE_FIRST..=SUBPICTURE_LAST => Self::Subpicture(id - SUBPICTURE_FIRST),
            AC3_FIRST..=AC3_LAST => Self::Ac3(id - AC3_FIRST),
            DTS_FIRST..=DTS_LAST => Self::Dts(id - DTS_FIRST),
            LPCM_FIRST..=LPCM_LAST => Self::Lpcm(id - LPCM_FIRST),
            _ => Self::Reserved(id),
        }
    }

    /// The `sub_stream_id` byte.
    ///
    /// # Errors
    /// [`Error::InvalidField`] for a stream number past its range, or a
    /// [`Self::Reserved`] byte that lies in an assigned range (it would read
    /// back as another variant).
    pub fn to_wire(self) -> Result<u8> {
        let (first, last, number) = match self {
            Self::Subpicture(n) => (SUBPICTURE_FIRST, SUBPICTURE_LAST, n),
            Self::Ac3(n) => (AC3_FIRST, AC3_LAST, n),
            Self::Dts(n) => (DTS_FIRST, DTS_LAST, n),
            Self::Lpcm(n) => (LPCM_FIRST, LPCM_LAST, n),
            Self::Reserved(id) => {
                return match Self::from_wire(id) {
                    Self::Reserved(_) => Ok(id),
                    _ => Err(Error::InvalidField(
                        broadcast_core::error::InvalidField::new(
                            "sub_stream_id",
                            "a reserved id lies in an assigned range",
                        ),
                    )),
                };
            }
        };
        let id = first.checked_add(number).filter(|id| *id <= last);
        id.ok_or(Error::InvalidField(
            broadcast_core::error::InvalidField::new(
                "sub_stream_id",
                "stream number is outside the substream's id range",
            ),
        ))
    }

    /// True for the kinds whose header carries the LPCM parameters.
    #[must_use]
    pub const fn has_lpcm_parameters(self) -> bool {
        matches!(self, Self::Lpcm(_))
    }

    /// A short, stable label for the kind.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Subpicture(_) => "subpicture",
            Self::Ac3(_) => "AC-3",
            Self::Dts(_) => "DTS",
            Self::Lpcm(_) => "LPCM",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(SubstreamId, Reserved);

/// LPCM `quantization_word_length`: bits per sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum LpcmQuantization {
    /// 16 bits per sample.
    Bits16,
    /// 20 bits per sample.
    Bits20,
    /// 24 bits per sample.
    Bits24,
    /// A reserved 2-bit value, as read.
    Reserved(u8),
}

impl LpcmQuantization {
    /// Decode the 2-bit field.
    #[must_use]
    pub const fn from_wire(value: u8) -> Self {
        match value {
            QUANTIZATION_CODE_NARROW => Self::Bits16,
            QUANTIZATION_CODE_MEDIUM => Self::Bits20,
            QUANTIZATION_CODE_WIDE => Self::Bits24,
            other => Self::Reserved(other),
        }
    }

    /// The 2-bit field.
    ///
    /// # Errors
    /// [`Error::InvalidField`] for a [`Self::Reserved`] value that names an
    /// assigned code or does not fit two bits.
    pub fn to_wire(self) -> Result<u8> {
        match self {
            Self::Bits16 => Ok(QUANTIZATION_CODE_NARROW),
            Self::Bits20 => Ok(QUANTIZATION_CODE_MEDIUM),
            Self::Bits24 => Ok(QUANTIZATION_CODE_WIDE),
            Self::Reserved(value) => reserved_code(
                value,
                QUANTIZATION_MASK,
                QUANTIZATION_CODE_WIDE,
                "quantization_word_length",
            ),
        }
    }

    /// Bits per sample, when assigned.
    #[must_use]
    pub const fn bits(&self) -> Option<u8> {
        match self {
            Self::Bits16 => Some(SAMPLE_BITS_NARROW),
            Self::Bits20 => Some(SAMPLE_BITS_MEDIUM),
            Self::Bits24 => Some(SAMPLE_BITS_WIDE),
            Self::Reserved(_) => None,
        }
    }

    /// A short, stable label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Bits16 => "16 bit",
            Self::Bits20 => "20 bit",
            Self::Bits24 => "24 bit",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(LpcmQuantization, Reserved);

/// LPCM `audio_sample_frequency`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum LpcmSampleFrequency {
    /// 48 kHz.
    Hz48000,
    /// 96 kHz.
    Hz96000,
    /// A reserved 2-bit value, as read.
    Reserved(u8),
}

impl LpcmSampleFrequency {
    /// Decode the 2-bit field.
    #[must_use]
    pub const fn from_wire(value: u8) -> Self {
        match value {
            FREQUENCY_48000 => Self::Hz48000,
            FREQUENCY_96000 => Self::Hz96000,
            other => Self::Reserved(other),
        }
    }

    /// The 2-bit field.
    ///
    /// # Errors
    /// [`Error::InvalidField`] for a [`Self::Reserved`] value that names an
    /// assigned code or does not fit two bits.
    pub fn to_wire(self) -> Result<u8> {
        match self {
            Self::Hz48000 => Ok(FREQUENCY_48000),
            Self::Hz96000 => Ok(FREQUENCY_96000),
            Self::Reserved(value) => reserved_code(
                value,
                FREQUENCY_MASK,
                FREQUENCY_96000,
                "audio_sample_frequency",
            ),
        }
    }

    /// The rate in hertz, when assigned.
    #[must_use]
    pub const fn hertz(&self) -> Option<u32> {
        match self {
            Self::Hz48000 => Some(HERTZ_48000),
            Self::Hz96000 => Some(HERTZ_96000),
            Self::Reserved(_) => None,
        }
    }

    /// A short, stable label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Hz48000 => "48 kHz",
            Self::Hz96000 => "96 kHz",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(LpcmSampleFrequency, Reserved);

fn reserved_code(value: u8, mask: u8, last_assigned: u8, field: &'static str) -> Result<u8> {
    fit_mask(value, mask, field)?;
    if value <= last_assigned {
        return Err(Error::InvalidField(
            broadcast_core::error::InvalidField::new(
                field,
                "a reserved value names an assigned code",
            ),
        ));
    }
    Ok(value)
}

/// The LPCM `dynamic_range` byte, split as the DVD-Video description does: a
/// 3-bit `X` over a 5-bit `Y`, the linear gain being `2^(4 - (X + Y/30))`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct LpcmDynamicRange {
    /// The high 3 bits.
    pub x: u8,
    /// The low 5 bits.
    pub y: u8,
}

/// The three LPCM parameter bytes that follow the common header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct LpcmParameters {
    /// `audio_emphasis_flag`.
    pub emphasis: bool,
    /// `audio_mute_flag`.
    pub mute: bool,
    /// The reserved bit beside the frame number (1 bit, kept for round-trip).
    pub frame_reserved: u8,
    /// `audio_frame_number` (5 bits).
    pub frame_number: u8,
    /// `quantization_word_length`.
    pub quantization: LpcmQuantization,
    /// `audio_sample_frequency`.
    pub sample_frequency: LpcmSampleFrequency,
    /// The reserved bit beside the channel count (1 bit, kept for round-trip).
    pub format_reserved: u8,
    /// `number_of_audio_channels`, 1 to 8 (the wire stores one less).
    pub channels: u8,
    /// `dynamic_range`.
    pub dynamic_range: LpcmDynamicRange,
}

impl LpcmParameters {
    fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let frame = r.u8("LPCM frame byte")?;
        let format = r.u8("LPCM format byte")?;
        let range = r.u8("LPCM dynamic_range")?;
        Ok(Self {
            emphasis: frame & EMPHASIS_FLAG != 0,
            mute: frame & MUTE_FLAG != 0,
            frame_reserved: (frame >> FRAME_RESERVED_SHIFT) & FRAME_RESERVED_MASK,
            frame_number: frame & FRAME_NUMBER_MASK,
            quantization: LpcmQuantization::from_wire(
                (format >> QUANTIZATION_SHIFT) & QUANTIZATION_MASK,
            ),
            sample_frequency: LpcmSampleFrequency::from_wire(
                (format >> FREQUENCY_SHIFT) & FREQUENCY_MASK,
            ),
            format_reserved: (format >> FORMAT_RESERVED_SHIFT) & FORMAT_RESERVED_MASK,
            channels: (format & CHANNELS_MASK) + 1,
            dynamic_range: LpcmDynamicRange {
                x: range >> RANGE_X_SHIFT,
                y: range & RANGE_Y_MASK,
            },
        })
    }

    fn write(&self, out: &mut [u8; LPCM_PARAMETERS_LEN]) -> Result<()> {
        let reserved = fit_mask(
            self.frame_reserved,
            FRAME_RESERVED_MASK,
            "LPCM frame reserved",
        )?;
        let number = fit_mask(self.frame_number, FRAME_NUMBER_MASK, "audio_frame_number")?;
        let mut frame = (reserved << FRAME_RESERVED_SHIFT) | number;
        if self.emphasis {
            frame |= EMPHASIS_FLAG;
        }
        if self.mute {
            frame |= MUTE_FLAG;
        }

        let quantization = self.quantization.to_wire()?;
        let frequency = self.sample_frequency.to_wire()?;
        let reserved = fit_mask(
            self.format_reserved,
            FORMAT_RESERVED_MASK,
            "LPCM format reserved",
        )?;
        let stored = self.channels.checked_sub(1).ok_or(Error::InvalidField(
            broadcast_core::error::InvalidField::new(
                "number_of_audio_channels",
                "a channel count is at least 1",
            ),
        ))?;
        let stored = fit_mask(stored, CHANNELS_MASK, "number_of_audio_channels")?;
        let format = (quantization << QUANTIZATION_SHIFT)
            | (frequency << FREQUENCY_SHIFT)
            | (reserved << FORMAT_RESERVED_SHIFT)
            | stored;

        let x = fit_mask(self.dynamic_range.x, RANGE_X_MASK, "dynamic_range X")?;
        let y = fit_mask(self.dynamic_range.y, RANGE_Y_MASK, "dynamic_range Y")?;
        *out = [frame, format, (x << RANGE_X_SHIFT) | y];
        Ok(())
    }
}

/// A `private_stream_1` substream header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PrivateStream1Header {
    /// `sub_stream_id`.
    pub substream_id: SubstreamId,
    /// `number_of_frame_headers`: audio frames whose first byte lies in this
    /// packet.
    pub number_of_frame_headers: u8,
    /// `first_access_unit_pointer`, counted from the last byte of this field;
    /// 0 when no access unit starts in the packet.
    pub first_access_unit_pointer: u16,
    /// The LPCM parameters; present exactly when the id is
    /// [`SubstreamId::Lpcm`].
    pub lpcm: Option<LpcmParameters>,
}

impl PrivateStream1Header {
    /// Split a `private_stream_1` PES payload into its header and the
    /// substream's own bytes.
    ///
    /// # Errors
    /// [`Error::BufferTooShort`] when the payload cannot hold the header.
    pub fn split(payload: &[u8]) -> Result<(Self, &[u8])> {
        let header = Self::parse(payload)?;
        let len = header.serialized_len();
        let body = payload
            .split_at_checked(len)
            .ok_or(broadcast_core::error::BufferTooShort::new(
                len,
                payload.len(),
                "private_stream_1 substream header",
            ))?
            .1;
        Ok((header, body))
    }

    /// True when an access unit starts in the packet
    /// (`first_access_unit_pointer` is not 0).
    #[must_use]
    pub const fn has_first_access_unit(&self) -> bool {
        self.first_access_unit_pointer != 0
    }

    /// Offset into the substream's own bytes (after this header) at which the
    /// first access unit starts; a pointer that lands inside the header gives
    /// 0.
    #[must_use]
    pub fn first_access_unit_offset(&self) -> usize {
        (POINTER_BASE + usize::from(self.first_access_unit_pointer))
            .saturating_sub(self.serialized_len())
    }

    /// True if a payload of `payload_len` bytes (header included) can hold
    /// what the header claims: a header that counts frames must point at one,
    /// and the pointer may address one byte past the body but no further.
    #[must_use]
    pub fn is_consistent(&self, payload_len: usize) -> bool {
        if self.number_of_frame_headers > 0 && !self.has_first_access_unit() {
            return false;
        }
        let body_len = payload_len.saturating_sub(self.serialized_len());
        self.first_access_unit_offset() <= body_len
    }
}

impl<'a> Parse<'a> for PrivateStream1Header {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let substream_id = SubstreamId::from_wire(r.u8("sub_stream_id")?);
        let number_of_frame_headers = r.u8("number_of_frame_headers")?;
        let first_access_unit_pointer = r.u16("first_access_unit_pointer")?;
        let lpcm = if substream_id.has_lpcm_parameters() {
            Some(LpcmParameters::parse(&mut r)?)
        } else {
            None
        };
        Ok(Self {
            substream_id,
            number_of_frame_headers,
            first_access_unit_pointer,
            lpcm,
        })
    }
}

impl Serialize for PrivateStream1Header {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        if self.substream_id.has_lpcm_parameters() {
            SUBSTREAM_HEADER_LEN + LPCM_PARAMETERS_LEN
        } else {
            SUBSTREAM_HEADER_LEN
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        if buf.len() < len {
            return Err(Error::OutputBufferTooSmall(
                broadcast_core::error::OutputBufferTooSmall::new(
                    len,
                    buf.len(),
                    "PrivateStream1Header",
                ),
            ));
        }
        if self.lpcm.is_some() != self.substream_id.has_lpcm_parameters() {
            return Err(Error::InvalidField(
                broadcast_core::error::InvalidField::new(
                    "lpcm",
                    "LPCM parameters are present exactly for an LPCM substream id",
                ),
            ));
        }
        buf[0] = self.substream_id.to_wire()?;
        buf[1] = self.number_of_frame_headers;
        buf[2..SUBSTREAM_HEADER_LEN].copy_from_slice(&self.first_access_unit_pointer.to_be_bytes());
        if let Some(lpcm) = &self.lpcm {
            let mut out = [0_u8; LPCM_PARAMETERS_LEN];
            lpcm.write(&mut out)?;
            buf[SUBSTREAM_HEADER_LEN..len].copy_from_slice(&out);
        }
        Ok(len)
    }
}
