//! FLV tag-body syntax — Adobe Flash Video File Format Specification v10.1
//! Annex E §E.4.2 (`AudioTagHeader` + `AACAUDIODATA`) and §E.4.3
//! (`VideoTagHeader` + `AVCVIDEOPACKET`) — and the script-data tag's
//! `onMetaData` body (§E.4.1).
//!
//! The tag *framing* (file header, tag header, `PreviousTagSize`) is
//! [`crate::flv`]'s; this module is what that framing wraps. An RTMP
//! Audio(8)/Video(9) message body is exactly one of these tag bodies (Adobe
//! RTMP 1.0 §7.1.4, §7.1.5), so the publisher and the demuxer share one
//! definition rather than each spelling the bit layout.
//!
//! See `private/specs-verified/mpeg/transmux/codec/flv.md` §E.4.1–§E.4.3.

use alloc::borrow::ToOwned;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use broadcast_core::error::BufferTooShort;
use broadcast_core::len::fit_mask;
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

use crate::RtmpError;
use crate::amf0::{Amf0Limits, Amf0Value, amf0_parse_values_with};
use crate::flv::PublishTrack;

type BodyResult<T> = core::result::Result<T, RtmpError>;

// ── Shared body constants (§E.4.2, §E.4.3) ──────────────────────────────

/// `FrameType` shift in the first `VideoTagHeader` byte (§E.4.3).
const FRAME_TYPE_SHIFT: u32 = 4;
/// `FrameType` mask in the first `VideoTagHeader` byte (§E.4.3).
const FRAME_TYPE_MASK: u8 = 0x0F;
/// `CodecID` mask in the first `VideoTagHeader` byte (§E.4.3).
const CODEC_ID_MASK: u8 = 0x0F;
/// `SoundFormat` mask in the first `AudioTagHeader` byte (§E.4.2).
const SOUND_FORMAT_MASK: u8 = 0x0F;
/// `SoundFormat` shift in the first `AudioTagHeader` byte (§E.4.2).
const SOUND_FORMAT_SHIFT: u32 = 4;
/// `SoundRate` shift in the first `AudioTagHeader` byte (§E.4.2).
const SOUND_RATE_SHIFT: u32 = 2;
/// `SoundSize` shift in the first `AudioTagHeader` byte (§E.4.2).
const SOUND_SIZE_SHIFT: u32 = 1;
/// `SoundType` mask in the first `AudioTagHeader` byte (§E.4.2).
const SOUND_TYPE_MASK: u8 = 0x01;
/// `SoundType` narrowing mask before the shift (the field is one bit).
const SOUND_FIELD_MASK: u8 = 0x03;

/// Byte width of the `VideoTagHeader` (§E.4.3): `FrameType` + `CodecID`.
pub const VIDEO_TAG_HEADER_LEN: usize = 1;
/// Byte offset of `AVCPacketType` in an `AVCVIDEOPACKET` (§E.4.3.2).
const AVC_PACKET_TYPE_AT: usize = 1;
/// Byte width of `AVCPacketType` (§E.4.3.2).
const AVC_PACKET_TYPE_LEN: usize = 1;
/// Byte offset of `CompositionTime` in an `AVCVIDEOPACKET` (§E.4.3.2).
const COMPOSITION_TIME_AT: usize = AVC_PACKET_TYPE_AT + AVC_PACKET_TYPE_LEN;
/// `CompositionTime` is a signed 24-bit field (§E.4.3.2).
const COMPOSITION_TIME_LEN: usize = 3;
/// Byte offset of the coded data after the `AVCVIDEOPACKET` header (§E.4.3.2).
pub const AVC_PACKET_DATA_OFFSET: usize = COMPOSITION_TIME_AT + COMPOSITION_TIME_LEN;
/// Smallest `CompositionTime` representable as the signed 24-bit `SI24`
/// field (§E.4.3.2).
pub const COMPOSITION_TIME_MIN: i32 = -(1 << 23);
/// Largest `CompositionTime` representable as the signed 24-bit `SI24`
/// field (§E.4.3.2).
pub const COMPOSITION_TIME_MAX: i32 = (1 << 23) - 1;

/// Byte width of the `AudioTagHeader` (§E.4.2): `SoundFormat` + `SoundRate`
/// + `SoundSize` + `SoundType`.
pub const AUDIO_TAG_HEADER_LEN: usize = 1;
/// Byte offset of `AACPacketType` in an `AACAUDIODATA` (§E.4.2.2).
const AAC_PACKET_TYPE_AT: usize = AUDIO_TAG_HEADER_LEN;
/// Byte offset of the raw AAC access unit (§E.4.2.2).
pub const AAC_PACKET_DATA_OFFSET: usize = AAC_PACKET_TYPE_AT + 1;

// ── VideoTagHeader (§E.4.3) ─────────────────────────────────────────────

/// FLV video `FrameType` (§E.4.3, Table E.4).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum FrameType {
    /// 1: a keyframe (for AVC, a seekable frame).
    Keyframe,
    /// 2: an inter frame (for AVC, a non-seekable frame).
    Inter,
    /// 3: a disposable inter frame (H.263 only).
    DisposableInter,
    /// 4: a generated keyframe (reserved for server use only).
    GeneratedKeyframe,
    /// 5: video info / command frame.
    VideoInfo,
    /// 6, 7: reserved by the specification.
    Reserved(u8),
    /// 0, 8–15: outside the table, carried as written.
    Unknown(u8),
}

impl FrameType {
    /// The code this frame type carries in the `VideoTagHeader` nibble.
    pub fn to_code(self) -> u8 {
        match self {
            Self::Keyframe => 1,
            Self::Inter => 2,
            Self::DisposableInter => 3,
            Self::GeneratedKeyframe => 4,
            Self::VideoInfo => 5,
            Self::Reserved(code) | Self::Unknown(code) => code,
        }
    }

    /// The frame type a wire nibble names.
    pub fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Keyframe,
            2 => Self::Inter,
            3 => Self::DisposableInter,
            4 => Self::GeneratedKeyframe,
            5 => Self::VideoInfo,
            6 | 7 => Self::Reserved(code),
            other => Self::Unknown(other),
        }
    }

    /// Whether this frame type is a keyframe (a seekable one) and so marks its
    /// sample as a sync point.
    #[must_use]
    pub fn is_keyframe(self) -> bool {
        matches!(self, Self::Keyframe | Self::GeneratedKeyframe)
    }

    /// The specification token for the tabled values (Table E.4).
    pub fn name(&self) -> &'static str {
        match self {
            Self::Keyframe => "keyframe",
            Self::Inter => "inter frame",
            Self::DisposableInter => "disposable inter frame",
            Self::GeneratedKeyframe => "generated keyframe",
            Self::VideoInfo => "video info/command frame",
            Self::Reserved(_) => "reserved",
            Self::Unknown(_) => "unknown",
        }
    }
}

broadcast_core::impl_spec_display!(FrameType, Reserved, Unknown);

/// FLV video `CodecID` (§E.4.3, Table E.5).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CodecId {
    /// 2: Sorenson H.263.
    SorensonH263,
    /// 3: Screen video.
    ScreenVideo,
    /// 4: On2 VP6.
    On2Vp6,
    /// 5: On2 VP6 with alpha channel.
    On2Vp6Alpha,
    /// 6: Screen video version 2.
    ScreenVideoV2,
    /// 7: AVC (H.264), carried as `AVCVIDEOPACKET` (§E.4.3.2).
    Avc,
    /// 12: HEVC (H.265), carried as `HEVCVIDEOPACKET`.
    Hevc,
    /// 0, 1, 8, 9 and 13–15: reserved by the specification.
    Reserved(u8),
    /// 10, 11: outside the table, carried as written.
    Unknown(u8),
}

impl CodecId {
    /// The code this codec id carries in the `VideoTagHeader` nibble.
    pub fn to_code(self) -> u8 {
        match self {
            Self::SorensonH263 => 2,
            Self::ScreenVideo => 3,
            Self::On2Vp6 => 4,
            Self::On2Vp6Alpha => 5,
            Self::ScreenVideoV2 => 6,
            Self::Avc => 7,
            Self::Hevc => 12,
            Self::Reserved(code) | Self::Unknown(code) => code,
        }
    }

    /// The codec id a wire nibble names.
    pub fn from_code(code: u8) -> Self {
        match code {
            2 => Self::SorensonH263,
            3 => Self::ScreenVideo,
            4 => Self::On2Vp6,
            5 => Self::On2Vp6Alpha,
            6 => Self::ScreenVideoV2,
            7 => Self::Avc,
            12 => Self::Hevc,
            10 | 11 => Self::Unknown(code),
            other => Self::Reserved(other),
        }
    }

    /// The specification token for the tabled values (Table E.5).
    pub fn name(&self) -> &'static str {
        match self {
            Self::SorensonH263 => "Sorenson H.263",
            Self::ScreenVideo => "Screen video",
            Self::On2Vp6 => "On2 VP6",
            Self::On2Vp6Alpha => "On2 VP6 with alpha channel",
            Self::ScreenVideoV2 => "Screen video version 2",
            Self::Avc => "AVC",
            Self::Hevc => "HEVC",
            Self::Reserved(_) => "reserved",
            Self::Unknown(_) => "unknown",
        }
    }
}

broadcast_core::impl_spec_display!(CodecId, Reserved, Unknown);

/// `AVCPacketType` of an AVC `AVCVIDEOPACKET` (§E.4.3.2).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum AvcPacketType {
    /// 0: AVC sequence header — the `AVCDecoderConfigurationRecord` (`avcC`).
    SequenceHeader,
    /// 1: AVC NALU — one or more length-prefixed NAL units.
    Nalu,
    /// 2: AVC end of sequence (the body carries no data).
    EndOfSequence,
    /// 3 or above: outside the table, carried as written.
    Unknown(u8),
}

impl AvcPacketType {
    /// The code this packet type carries on the wire.
    pub fn to_code(self) -> u8 {
        match self {
            Self::SequenceHeader => 0,
            Self::Nalu => 1,
            Self::EndOfSequence => 2,
            Self::Unknown(code) => code,
        }
    }

    /// The packet type a wire byte names.
    pub fn from_code(code: u8) -> Self {
        match code {
            0 => Self::SequenceHeader,
            1 => Self::Nalu,
            2 => Self::EndOfSequence,
            other => Self::Unknown(other),
        }
    }

    /// The specification token for the tabled values (§E.4.3.2).
    pub fn name(&self) -> &'static str {
        match self {
            Self::SequenceHeader => "sequence header",
            Self::Nalu => "NALU",
            Self::EndOfSequence => "end of sequence",
            Self::Unknown(_) => "unknown",
        }
    }
}

broadcast_core::impl_spec_display!(AvcPacketType, Unknown);

/// The `VideoTagHeader` (§E.4.3) and, for the codecs that carry one, the
/// packet header of its `VIDEODATA` body.
///
/// `AVCVIDEOPACKET` (§E.4.3.2) is the only packet layout this crate decodes;
/// any other `CodecID` keeps all the bytes after the first byte as
/// [`data`](Self::data), because no packet header of that codec is modelled
/// here.
#[non_exhaustive]
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct VideoTagHeader<'a> {
    /// `FrameType` (§E.4.3).
    pub frame_type: FrameType,
    /// `CodecID` (§E.4.3).
    pub codec_id: CodecId,
    /// `AVCPacketType`: set only for [`CodecId::Avc`] (§E.4.3.2).
    pub avc_packet_type: Option<AvcPacketType>,
    /// `CompositionTime`, in milliseconds: set only for [`CodecId::Avc`]
    /// (§E.4.3.2). `PTS = DTS + CompositionTime`.
    pub composition_time: Option<i32>,
    /// The coded bytes after the packet header.
    pub data: &'a [u8],
}

impl<'a> VideoTagHeader<'a> {
    /// The header a publisher sent with no coded data.
    pub fn new(
        frame_type: FrameType,
        codec_id: CodecId,
        avc_packet_type: Option<AvcPacketType>,
        composition_time: Option<i32>,
    ) -> Self {
        Self {
            frame_type,
            codec_id,
            avc_packet_type,
            composition_time,
            data: &[],
        }
    }

    /// Whether a `CompositionTime` was stated for a codec that carries none
    /// (a `VideoTagHeader` from [`Self::parse`] never does).
    #[must_use]
    pub fn has_stray_composition_time(&self) -> bool {
        self.codec_id != CodecId::Avc && self.composition_time.is_some()
    }

    /// The packet type the wire carries: the stated `AVCPacketType` for an AVC
    /// body, and none for any other codec.
    fn avc_packet_type(&self) -> Option<AvcPacketType> {
        (self.codec_id == CodecId::Avc)
            .then_some(self.avc_packet_type)
            .flatten()
    }

    /// The `CompositionTime` the wire carries: the stated value for an AVC
    /// body, zero otherwise.
    fn composition_time(&self) -> i32 {
        if self.avc_packet_type().is_some() {
            self.composition_time.unwrap_or(0)
        } else {
            0
        }
    }

    /// The header's own bytes plus `data`, the whole `VIDEODATA` body.
    ///
    /// # Errors
    /// [`RtmpError::FieldOverflow`] when a `CompositionTime` does not fit the
    /// signed 24-bit field, and [`RtmpError::Malformed`] when one is stated for
    /// a codec that carries none.
    pub fn to_bytes(&self) -> BodyResult<Vec<u8>> {
        let len = self.serialized_len();
        let mut out = alloc::vec![0u8; len];
        let written = self.serialize_into(&mut out)?;
        debug_assert_eq!(written, len);
        Ok(out)
    }
}

impl<'a> Parse<'a> for VideoTagHeader<'a> {
    type Error = RtmpError;

    fn parse(bytes: &'a [u8]) -> BodyResult<Self> {
        let first = *bytes
            .first()
            .ok_or(RtmpError::BufferTooShort(BufferTooShort::new(
                VIDEO_TAG_HEADER_LEN,
                bytes.len(),
                "FLV VideoTagHeader",
            )))?;
        let frame_type = FrameType::from_code(first >> FRAME_TYPE_SHIFT);
        let codec_id = CodecId::from_code(first & CODEC_ID_MASK);
        if codec_id != CodecId::Avc {
            return Ok(Self {
                frame_type,
                codec_id,
                avc_packet_type: None,
                composition_time: None,
                data: &bytes[VIDEO_TAG_HEADER_LEN..],
            });
        }
        if bytes.len() < AVC_PACKET_DATA_OFFSET {
            return Err(RtmpError::BufferTooShort(BufferTooShort::new(
                AVC_PACKET_DATA_OFFSET,
                bytes.len(),
                "FLV AVCVIDEOPACKET",
            )));
        }
        Ok(Self {
            frame_type,
            codec_id,
            avc_packet_type: Some(AvcPacketType::from_code(bytes[AVC_PACKET_TYPE_AT])),
            composition_time: Some(
                Reader::at(bytes, COMPOSITION_TIME_AT).i24("FLV AVCVIDEOPACKET")?,
            ),
            data: &bytes[AVC_PACKET_DATA_OFFSET..],
        })
    }
}

impl Serialize for VideoTagHeader<'_> {
    type Error = RtmpError;

    fn serialized_len(&self) -> usize {
        let mut len = VIDEO_TAG_HEADER_LEN;
        if self.codec_id == CodecId::Avc && self.avc_packet_type.is_some() {
            len += AVC_PACKET_DATA_OFFSET - VIDEO_TAG_HEADER_LEN;
        }
        len + self.data.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        if self.has_stray_composition_time() {
            return Err(RtmpError::Malformed {
                what: "FLV CompositionTime for a codec without AVCVIDEOPACKET",
            });
        }
        if self.codec_id == CodecId::Avc && self.avc_packet_type.is_none() {
            return Err(RtmpError::Malformed {
                what: "FLV AVCVIDEOPACKET without AVCPacketType",
            });
        }
        let len = self.serialized_len();
        if buf.len() < len {
            return Err(RtmpError::OutputBufferTooSmall(
                broadcast_core::error::OutputBufferTooSmall::new(len, buf.len(), "VideoTagHeader"),
            ));
        }
        let mut w = Writer::new(buf);
        let frame_type = fit_mask(self.frame_type.to_code(), FRAME_TYPE_MASK, "FrameType")?;
        let codec_id = fit_mask(self.codec_id.to_code(), CODEC_ID_MASK, "CodecID")?;
        w.u8(
            (frame_type << FRAME_TYPE_SHIFT) | codec_id,
            "FLV video tag frame type",
        )?;
        if let Some(packet_type) = self.avc_packet_type() {
            w.u8(packet_type.to_code(), "FLV video tag packet type")?;
            w.i24::<RtmpError>(self.composition_time(), "FLV CompositionTime")?;
        }
        w.bytes(self.data, "FLV video tag data")?;
        Ok(len)
    }
}

impl core::fmt::Debug for VideoTagHeader<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("VideoTagHeader")
            .field("frame_type", &self.frame_type)
            .field("codec_id", &self.codec_id)
            .field("avc_packet_type", &self.avc_packet_type)
            .field("composition_time", &self.composition_time)
            .field("data_len", &self.data.len())
            .finish()
    }
}

// ── AudioTagHeader (§E.4.2) ─────────────────────────────────────────────

/// `SoundFormat` of an `AudioTagHeader` (§E.4.2, Table E.6).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SoundFormat {
    /// 0: linear PCM, platform endian.
    LinearPcmPlatformEndian,
    /// 1: ADPCM.
    Adpcm,
    /// 2: MP3.
    Mp3,
    /// 3: linear PCM, little endian.
    LinearPcmLittleEndian,
    /// 4: Nellymoser 16 kHz mono.
    Nellymoser16KhzMono,
    /// 5: Nellymoser 8 kHz mono.
    Nellymoser8KhzMono,
    /// 6: Nellymoser.
    Nellymoser,
    /// 7: G.711 A-law logarithmic PCM.
    G711ALaw,
    /// 8: G.711 mu-law logarithmic PCM.
    G711MuLaw,
    /// 9: `ExHeader`, the Enhanced RTMP audio header (E-RTMP v2 "Enhanced
    /// Audio"): the low nibble is an `AudioPacketType` and a FourCC names
    /// the codec ([`super::ExAudioTag`]).
    ExHeader,
    /// 10: AAC, carried as `AACAUDIODATA` (§E.4.2.2).
    Aac,
    /// 11: Speex.
    Speex,
    /// 14: MP3 8 kHz.
    Mp3_8Khz,
    /// 15: device-specific sound.
    DeviceSpecific,
    /// Reserved by the specification (no code is, since E-RTMP assigned 9).
    Reserved(u8),
    /// 12, 13: outside the table, carried as written.
    Unknown(u8),
}

impl SoundFormat {
    /// The code this sound format carries in the `AudioTagHeader` nibble.
    pub fn to_code(self) -> u8 {
        match self {
            Self::LinearPcmPlatformEndian => 0,
            Self::Adpcm => 1,
            Self::Mp3 => 2,
            Self::LinearPcmLittleEndian => 3,
            Self::Nellymoser16KhzMono => 4,
            Self::Nellymoser8KhzMono => 5,
            Self::Nellymoser => 6,
            Self::G711ALaw => 7,
            Self::G711MuLaw => 8,
            Self::ExHeader => 9,
            Self::Aac => 10,
            Self::Speex => 11,
            Self::Mp3_8Khz => 14,
            Self::DeviceSpecific => 15,
            Self::Reserved(code) | Self::Unknown(code) => code,
        }
    }

    /// The sound format a wire nibble names.
    pub fn from_code(code: u8) -> Self {
        match code {
            0 => Self::LinearPcmPlatformEndian,
            1 => Self::Adpcm,
            2 => Self::Mp3,
            3 => Self::LinearPcmLittleEndian,
            4 => Self::Nellymoser16KhzMono,
            5 => Self::Nellymoser8KhzMono,
            6 => Self::Nellymoser,
            7 => Self::G711ALaw,
            8 => Self::G711MuLaw,
            9 => Self::ExHeader,
            10 => Self::Aac,
            11 => Self::Speex,
            14 => Self::Mp3_8Khz,
            15 => Self::DeviceSpecific,
            12 | 13 => Self::Unknown(code),
            other => Self::Reserved(other),
        }
    }

    /// The specification token for the tabled values (Table E.6).
    pub fn name(&self) -> &'static str {
        match self {
            Self::LinearPcmPlatformEndian => "linear PCM, platform endian",
            Self::Adpcm => "ADPCM",
            Self::Mp3 => "MP3",
            Self::LinearPcmLittleEndian => "linear PCM, little endian",
            Self::Nellymoser16KhzMono => "Nellymoser 16 kHz mono",
            Self::Nellymoser8KhzMono => "Nellymoser 8 kHz mono",
            Self::Nellymoser => "Nellymoser",
            Self::G711ALaw => "G.711 A-law",
            Self::G711MuLaw => "G.711 mu-law",
            Self::ExHeader => "ExHeader",
            Self::Aac => "AAC",
            Self::Speex => "Speex",
            Self::Mp3_8Khz => "MP3 8 kHz",
            Self::DeviceSpecific => "device-specific sound",
            Self::Reserved(_) => "reserved",
            Self::Unknown(_) => "unknown",
        }
    }
}

broadcast_core::impl_spec_display!(SoundFormat, Reserved, Unknown);

/// `SoundRate` of an `AudioTagHeader` (§E.4.2, Table E.7).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SoundRate {
    /// 0: 5.5 kHz.
    Khz5_5_5,
    /// 1: 11 kHz.
    Khz11,
    /// 2: 22 kHz.
    Khz22,
    /// 3: 44 kHz (FLV carries no higher rate here; for AAC it is always 3 and
    /// the real rate lives in the `AudioSpecificConfig`).
    Khz44,
}

impl SoundRate {
    /// The code this rate carries on the wire.
    pub fn to_code(self) -> u8 {
        match self {
            Self::Khz5_5_5 => 0,
            Self::Khz11 => 1,
            Self::Khz22 => 2,
            Self::Khz44 => 3,
        }
    }

    /// The rate a wire code names.
    pub fn from_code(code: u8) -> Self {
        match code & SOUND_FIELD_MASK {
            0 => Self::Khz5_5_5,
            1 => Self::Khz11,
            2 => Self::Khz22,
            _ => Self::Khz44,
        }
    }

    /// The specification token for this rate (Table E.7).
    pub fn name(&self) -> &'static str {
        match self {
            Self::Khz5_5_5 => "5.5 kHz",
            Self::Khz11 => "11 kHz",
            Self::Khz22 => "22 kHz",
            Self::Khz44 => "44 kHz",
        }
    }
}

broadcast_core::impl_spec_display!(SoundRate);

/// `SoundSize` of an `AudioTagHeader` (§E.4.2, Table E.8).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SoundSize {
    /// 0: 8-bit samples.
    Bits8,
    /// 1: 16-bit samples.
    Bits16,
}

impl SoundSize {
    /// The code this size carries on the wire.
    pub fn to_code(self) -> u8 {
        match self {
            Self::Bits8 => 0,
            Self::Bits16 => 1,
        }
    }

    /// The size a wire bit names.
    pub fn from_code(code: u8) -> Self {
        if code & SOUND_TYPE_MASK == 0 {
            Self::Bits8
        } else {
            Self::Bits16
        }
    }

    /// The sample size in bits.
    pub fn bits(self) -> u8 {
        match self {
            Self::Bits8 => 8,
            Self::Bits16 => 16,
        }
    }

    /// The specification token for this size (Table E.8).
    pub fn name(&self) -> &'static str {
        match self {
            Self::Bits8 => "8-bit",
            Self::Bits16 => "16-bit",
        }
    }
}

broadcast_core::impl_spec_display!(SoundSize);

/// `SoundType` of an `AudioTagHeader` (§E.4.2, Table E.9).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SoundType {
    /// 0: mono.
    Mono,
    /// 1: stereo.
    Stereo,
}

impl SoundType {
    /// The code this sound type carries on the wire.
    pub fn to_code(self) -> u8 {
        match self {
            Self::Mono => 0,
            Self::Stereo => 1,
        }
    }

    /// The sound type a wire bit names.
    pub fn from_code(code: u8) -> Self {
        if code & SOUND_TYPE_MASK == 0 {
            Self::Mono
        } else {
            Self::Stereo
        }
    }

    /// The specification token for this sound type (Table E.9).
    pub fn name(&self) -> &'static str {
        match self {
            Self::Mono => "mono",
            Self::Stereo => "stereo",
        }
    }
}

broadcast_core::impl_spec_display!(SoundType);

/// `AACPacketType` of an AAC `AACAUDIODATA` (§E.4.2.2).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum AacPacketType {
    /// 0: AAC sequence header — the `AudioSpecificConfig`.
    SequenceHeader,
    /// 1: AAC raw — one raw AAC access unit.
    Raw,
    /// 2 or above: outside the table, carried as written.
    Unknown(u8),
}

impl AacPacketType {
    /// The code this packet type carries on the wire.
    pub fn to_code(self) -> u8 {
        match self {
            Self::SequenceHeader => 0,
            Self::Raw => 1,
            Self::Unknown(code) => code,
        }
    }

    /// The packet type a wire byte names.
    pub fn from_code(code: u8) -> Self {
        match code {
            0 => Self::SequenceHeader,
            1 => Self::Raw,
            other => Self::Unknown(other),
        }
    }

    /// The specification token for the tabled values (§E.4.2.2).
    pub fn name(&self) -> &'static str {
        match self {
            Self::SequenceHeader => "sequence header",
            Self::Raw => "raw",
            Self::Unknown(_) => "unknown",
        }
    }
}

broadcast_core::impl_spec_display!(AacPacketType, Unknown);

/// The `AudioTagHeader` (§E.4.2) and, for AAC, the packet header of its
/// `AACAUDIODATA` body (§E.4.2.2).
///
/// `AACAUDIODATA` is the only audio packet layout this crate decodes; any
/// other `SoundFormat` keeps all the bytes after the first byte as
/// [`data`](Self::data), because no packet header of that codec is modelled
/// here.
#[non_exhaustive]
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AudioTagHeader<'a> {
    /// `SoundFormat` (§E.4.2).
    pub sound_format: SoundFormat,
    /// `SoundRate` (§E.4.2).
    pub sound_rate: SoundRate,
    /// `SoundSize` (§E.4.2).
    pub sound_size: SoundSize,
    /// `SoundType` (§E.4.2).
    pub sound_type: SoundType,
    /// `AACPacketType`: set only for [`SoundFormat::Aac`] (§E.4.2.2).
    pub aac_packet_type: Option<AacPacketType>,
    /// The coded bytes after the packet header.
    pub data: &'a [u8],
}

impl<'a> AudioTagHeader<'a> {
    /// A header with no packet header and no coded data.
    pub fn new(
        sound_format: SoundFormat,
        sound_rate: SoundRate,
        sound_size: SoundSize,
        sound_type: SoundType,
        aac_packet_type: Option<AacPacketType>,
    ) -> Self {
        Self {
            sound_format,
            sound_rate,
            sound_size,
            sound_type,
            aac_packet_type,
            data: &[],
        }
    }

    /// The `SoundType` an audio `channel_count` states: one channel or fewer
    /// is mono, anything above is stereo (§E.5's `stereo` rule).
    #[must_use]
    pub fn sound_type_for_channels(channel_count: u16) -> SoundType {
        const MONO_CHANNELS: u16 = 1;
        if channel_count <= MONO_CHANNELS {
            SoundType::Mono
        } else {
            SoundType::Stereo
        }
    }

    /// The packet type the wire carries: the stated `AACPacketType` for AAC,
    /// and none for any other format.
    fn aac_packet_type(&self) -> Option<AacPacketType> {
        if self.sound_format == SoundFormat::Aac {
            self.aac_packet_type
        } else {
            None
        }
    }

    /// The header's own bytes plus `data`, the whole `AUDIODATA` body.
    ///
    /// # Errors
    /// [`RtmpError::Malformed`] when an `AACPacketType` is stated for a
    /// `SoundFormat` that carries none, or when an AAC body states none.
    pub fn to_bytes(&self) -> BodyResult<Vec<u8>> {
        if self.sound_format != SoundFormat::Aac && self.aac_packet_type.is_some() {
            return Err(RtmpError::Malformed {
                what: "FLV AACPacketType for a non-AAC SoundFormat",
            });
        }
        let len = self.serialized_len();
        let mut out = alloc::vec![0u8; len];
        let written = self.serialize_into(&mut out)?;
        debug_assert_eq!(written, len);
        Ok(out)
    }

    /// The `AudioTagHeader` first byte these sound fields make up (§E.4.2).
    ///
    /// # Errors
    /// [`RtmpError::FieldOverflow`] when a field's code does not fit its bits
    /// (a reserved or unknown code carries any byte).
    pub fn first_byte(&self) -> BodyResult<u8> {
        let format = fit_mask(
            self.sound_format.to_code(),
            SOUND_FORMAT_MASK,
            "SoundFormat",
        )?;
        let rate = fit_mask(self.sound_rate.to_code(), SOUND_FIELD_MASK, "SoundRate")?;
        let size = fit_mask(self.sound_size.to_code(), SOUND_TYPE_MASK, "SoundSize")?;
        let kind = fit_mask(self.sound_type.to_code(), SOUND_TYPE_MASK, "SoundType")?;
        Ok((format << SOUND_FORMAT_SHIFT)
            | (rate << SOUND_RATE_SHIFT)
            | (size << SOUND_SIZE_SHIFT)
            | kind)
    }
}

impl<'a> Parse<'a> for AudioTagHeader<'a> {
    type Error = RtmpError;

    fn parse(bytes: &'a [u8]) -> BodyResult<Self> {
        let first = *bytes
            .first()
            .ok_or(RtmpError::BufferTooShort(BufferTooShort::new(
                AUDIO_TAG_HEADER_LEN,
                bytes.len(),
                "FLV AudioTagHeader",
            )))?;
        let sound_format = SoundFormat::from_code(first >> SOUND_FORMAT_SHIFT);
        let prefix = Self {
            sound_format,
            sound_rate: SoundRate::from_code(first >> SOUND_RATE_SHIFT),
            sound_size: SoundSize::from_code(first >> SOUND_SIZE_SHIFT),
            sound_type: SoundType::from_code(first),
            aac_packet_type: None,
            data: &[],
        };
        if sound_format != SoundFormat::Aac {
            return Ok(Self {
                data: &bytes[AUDIO_TAG_HEADER_LEN..],
                ..prefix
            });
        }
        let packet_type = *bytes
            .get(AAC_PACKET_TYPE_AT)
            .ok_or(RtmpError::BufferTooShort(BufferTooShort::new(
                AAC_PACKET_DATA_OFFSET,
                bytes.len(),
                "FLV AACAUDIODATA",
            )))?;
        Ok(Self {
            aac_packet_type: Some(AacPacketType::from_code(packet_type)),
            data: &bytes[AAC_PACKET_DATA_OFFSET..],
            ..prefix
        })
    }
}

impl Serialize for AudioTagHeader<'_> {
    type Error = RtmpError;

    fn serialized_len(&self) -> usize {
        let mut len = AUDIO_TAG_HEADER_LEN;
        if self.aac_packet_type().is_some() {
            len += AAC_PACKET_DATA_OFFSET - AUDIO_TAG_HEADER_LEN;
        }
        len + self.data.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        if self.sound_format == SoundFormat::Aac && self.aac_packet_type.is_none() {
            return Err(RtmpError::Malformed {
                what: "FLV AACAUDIODATA without AACPacketType",
            });
        }
        let len = self.serialized_len();
        if buf.len() < len {
            return Err(RtmpError::OutputBufferTooSmall(
                broadcast_core::error::OutputBufferTooSmall::new(len, buf.len(), "AudioTagHeader"),
            ));
        }
        buf[0] = self.first_byte()?;
        let mut offset = AUDIO_TAG_HEADER_LEN;
        if let Some(packet_type) = self.aac_packet_type() {
            buf[AAC_PACKET_TYPE_AT] = packet_type.to_code();
            offset = AAC_PACKET_DATA_OFFSET;
        }
        buf[offset..len].copy_from_slice(self.data);
        Ok(len)
    }
}

impl core::fmt::Debug for AudioTagHeader<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AudioTagHeader")
            .field("sound_format", &self.sound_format)
            .field("sound_rate", &self.sound_rate)
            .field("sound_size", &self.sound_size)
            .field("sound_type", &self.sound_type)
            .field("aac_packet_type", &self.aac_packet_type)
            .field("data_len", &self.data.len())
            .finish()
    }
}

// ── onMetaData (§E.4.1, AMF0 §2) ────────────────────────────────────────

/// FLV `videocodecid` for AVC (= [`CodecId::Avc`]'s code, §E.4.3).
pub const ON_METADATA_VIDEO_CODEC_ID_AVC: f64 = 7.0;
/// FLV `audiocodecid` for AAC (= [`SoundFormat::Aac`]'s code, §E.4.2).
pub const ON_METADATA_AUDIO_CODEC_ID_AAC: f64 = 10.0;

/// The handler name an `onMetaData` script body starts with (§E.4.1).
pub(crate) const META_HANDLER_NAME: &str = "onMetaData";
/// The handler name RTMP publishers put before `onMetaData` (§E.4.1; the FLV
/// file form starts with `onMetaData` directly). It addresses the server, not
/// the FLV script tag.
pub const SET_DATA_FRAME: &str = "@setDataFrame";
/// The `duration` property name.
const META_DURATION: &str = "duration";
/// The `width` property name.
const META_WIDTH: &str = "width";
/// The `height` property name.
const META_HEIGHT: &str = "height";
/// The `framerate` property name.
const META_FRAME_RATE: &str = "framerate";
/// The `videocodecid` property name.
const META_VIDEO_CODEC_ID: &str = "videocodecid";
/// The `audiosamplerate` property name.
const META_AUDIO_SAMPLE_RATE: &str = "audiosamplerate";
/// The `audiosamplesize` property name.
const META_AUDIO_SAMPLE_SIZE: &str = "audiosamplesize";
/// The `stereo` property name.
const META_STEREO: &str = "stereo";
/// The `audiocodecid` property name.
const META_AUDIO_CODEC_ID: &str = "audiocodecid";
/// The `filesize` property name.
const META_FILE_SIZE: &str = "filesize";
/// The `encoder` property name.
const META_ENCODER: &str = "encoder";
/// The per-track video map ("Enhancing onMetaData").
const META_VIDEO_TRACK_INFO_MAP: &str = "videoTrackIdInfoMap";
/// The per-track audio map ("Enhancing onMetaData").
const META_AUDIO_TRACK_INFO_MAP: &str = "audioTrackIdInfoMap";
/// A per-track entry's sample rate, as the specification's example names it.
const META_TRACK_SAMPLE_RATE: &str = "samplerate";
/// A per-track entry's channel count, as the specification's example names it.
const META_TRACK_CHANNELS: &str = "channels";

/// The informational properties an `onMetaData` script tag states, typed.
///
/// Adobe FLV v10.1 §E.4.1 defines the script-data tag and the `onMetaData`
/// handler but not the property list
/// (`private/specs-verified/mpeg/transmux/codec/flv.md` §E.4.1). The property
/// names are the de-facto set real FLV writers emit (`duration`, `width`, `height`, `framerate`,
/// `videocodecid`, `audiosamplerate`, `audiosamplesize`, `stereo`,
/// `audiocodecid`, `filesize`, `encoder`); a property the writer stated that
/// this crate does not name stays in [`properties`](Self::properties) as the
/// AMF0 value the body carried.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct OnMetadata {
    body: Vec<u8>,
    properties: Vec<(String, Amf0Value)>,
    duration: Option<f64>,
    width: Option<u16>,
    height: Option<u16>,
    frame_rate: Option<f64>,
    video_codec_id: Option<f64>,
    audio_sample_rate: Option<u32>,
    audio_sample_size: Option<u16>,
    stereo: Option<bool>,
    audio_codec_id: Option<f64>,
    file_size: Option<u64>,
    encoder: Option<String>,
}

impl OnMetadata {
    /// The `onMetaData` body — the AMF0 `onMetaData` name followed by one ECMA
    /// array of the informational properties players read, in the order they
    /// are written (§E.4.1, AMF0 §2) — that every FLV/RTMP writer emits, so a
    /// file muxed by an FLV muxer and a stream published over RTMP describe
    /// the same tracks with the same bytes.
    ///
    /// `duration` is the only property a caller decides: a file knows its own
    /// length, a live publisher does not and passes `None`, which omits the
    /// key rather than claiming a length. The first video and the first
    /// audio track describe the stream; a FourCC codec (E-RTMP v2) states its
    /// `videocodecid`/`audiocodecid` as the FourCC number ("Enhancing
    /// onMetaData").
    ///
    /// # Errors
    /// [`RtmpError::Malformed`] when `tracks` holds no track, and [`RtmpError::FieldOverflow`] when a key exceeds
    /// its AMF0 length prefix.
    pub fn new(tracks: &[PublishTrack], duration: Option<f64>) -> BodyResult<Self> {
        Self::with_session(tracks, duration, None, None)
    }

    /// [`Self::new`] plus the two whole-stream properties a demuxer carries
    /// across from a source it re-reads: the source's script tag
    /// ([`Self::raw_body`], read under the caller's AMF0 limits) and the source's file size in
    /// bytes.
    ///
    /// A `source` whose handler is not `onMetaData` (an
    /// [`SET_DATA_FRAME`]-wrapped body is unwrapped first) is
    /// [`RtmpError::Malformed`].
    ///
    /// # Errors
    /// As [`Self::new`], plus [`RtmpError::Malformed`] for an unusable source
    /// body.
    pub fn with_session(
        tracks: &[PublishTrack],
        duration: Option<f64>,
        source: Option<(&[u8], Amf0Limits)>,
        file_size: Option<u64>,
    ) -> BodyResult<Self> {
        let metadata = Self::from_tracks(tracks, duration)?;
        if let Some((source, limits)) = source {
            let mut reference = Self::parse_body(source, true, limits)?;
            if file_size.is_some() {
                reference.file_size = file_size;
            }
            return Ok(reference);
        }
        let Some(file_size) = file_size else {
            return Ok(metadata);
        };
        let mut properties = metadata.properties;
        properties.push((
            META_FILE_SIZE.to_string(),
            Amf0Value::Number(file_size as f64),
        ));
        let stated = Self::from_properties(&[], properties);
        let body = stated.script_body()?;
        Ok(Self::from_properties(&body, stated.properties))
    }

    /// The properties `tracks` and `duration` state, read back into the typed
    /// view.
    fn from_tracks(tracks: &[PublishTrack], duration: Option<f64>) -> BodyResult<Self> {
        let video = tracks.iter().find_map(|track| match track {
            PublishTrack::Video { width, height, .. } => {
                Some((*width, *height, ON_METADATA_VIDEO_CODEC_ID_AVC))
            }
            PublishTrack::EnhancedVideo {
                fourcc,
                width,
                height,
                ..
            } => Some((*width, *height, fourcc.to_metadata_id())),
            _ => None,
        });
        let audio = tracks.iter().find_map(|track| match track {
            PublishTrack::Audio {
                sample_rate,
                channel_count,
                ..
            } => Some((*sample_rate, *channel_count, ON_METADATA_AUDIO_CODEC_ID_AAC)),
            PublishTrack::EnhancedAudio {
                fourcc,
                sample_rate,
                channel_count,
                ..
            } => Some((*sample_rate, *channel_count, fourcc.to_metadata_id())),
            PublishTrack::Mp3 {
                sample_rate,
                channel_count,
            } => Some((
                *sample_rate,
                *channel_count,
                f64::from(SoundFormat::Mp3.to_code()),
            )),
            _ => None,
        });
        if video.is_none() && audio.is_none() {
            return Err(RtmpError::Malformed {
                what: "onMetaData without a video or audio track",
            });
        }
        let mut properties: Vec<(String, Amf0Value)> = Vec::new();
        if let Some(duration) = duration {
            properties.push((META_DURATION.to_string(), Amf0Value::Number(duration)));
        }
        if let Some((width, height, codec_id)) = video {
            properties.push((META_WIDTH.to_string(), Amf0Value::Number(f64::from(width))));
            properties.push((
                META_HEIGHT.to_string(),
                Amf0Value::Number(f64::from(height)),
            ));
            properties.push((META_VIDEO_CODEC_ID.to_string(), Amf0Value::Number(codec_id)));
        }
        if let Some((sample_rate, channel_count, codec_id)) = audio {
            properties.push((META_AUDIO_CODEC_ID.to_string(), Amf0Value::Number(codec_id)));
            properties.push((
                META_AUDIO_SAMPLE_RATE.to_string(),
                Amf0Value::Number(f64::from(sample_rate)),
            ));
            properties.push((
                META_STEREO.to_string(),
                Amf0Value::Boolean(
                    AudioTagHeader::sound_type_for_channels(channel_count) == SoundType::Stereo,
                ),
            ));
        }
        properties.extend(track_info_maps(tracks));
        Ok(Self::from_properties(&[], properties))
    }

    /// This value as its wire bytes: the `onMetaData` handler name followed by
    /// the properties as one ECMA array.
    ///
    /// # Errors
    /// [`RtmpError::FieldOverflow`] when a key exceeds its AMF0 length prefix.
    pub fn serialize_into_vec(&self) -> BodyResult<Vec<u8>> {
        let mut out = alloc::vec![0u8; self.serialized_len()];
        let written = self.serialize_into(&mut out)?;
        out.truncate(written);
        Ok(out)
    }

    /// The whole-stream duration in seconds, when the writer stated it.
    #[must_use]
    pub const fn duration(&self) -> Option<f64> {
        self.duration
    }

    /// The coded picture width in pixels.
    #[must_use]
    pub const fn width(&self) -> Option<u16> {
        self.width
    }

    /// The coded picture height in pixels.
    #[must_use]
    pub const fn height(&self) -> Option<u16> {
        self.height
    }

    /// The frame rate in frames per second.
    #[must_use]
    pub const fn frame_rate(&self) -> Option<f64> {
        self.frame_rate
    }

    /// The `videocodecid` the writer stated.
    #[must_use]
    pub const fn video_codec_id(&self) -> Option<f64> {
        self.video_codec_id
    }

    /// The audio sample rate in Hz.
    #[must_use]
    pub const fn audio_sample_rate(&self) -> Option<u32> {
        self.audio_sample_rate
    }

    /// The audio sample size in bits.
    #[must_use]
    pub const fn audio_sample_size(&self) -> Option<u16> {
        self.audio_sample_size
    }

    /// Whether the writer stated a two-channel stream.
    #[must_use]
    pub const fn stereo(&self) -> Option<bool> {
        self.stereo
    }

    /// The `audiocodecid` the writer stated.
    #[must_use]
    pub const fn audio_codec_id(&self) -> Option<f64> {
        self.audio_codec_id
    }

    /// The file size the writer stated, in bytes.
    #[must_use]
    pub const fn file_size(&self) -> Option<u64> {
        self.file_size
    }

    /// The encoding application's name.
    #[must_use]
    pub fn encoder(&self) -> Option<&str> {
        self.encoder.as_deref()
    }

    /// The script-data body this metadata came from — or the properties
    /// rendered as a body when it came from tracks
    /// ([`Self::with_session`]'s `source`) — so a remux can write the same
    /// bytes back rather than re-encoding the properties.
    #[must_use]
    pub fn raw_body(&self) -> &[u8] {
        &self.body
    }

    /// Every property the script tag carried, in the order it carried them.
    #[must_use]
    pub fn properties(&self) -> &[(String, Amf0Value)] {
        &self.properties
    }

    /// One property by name, as the body carried it.
    #[must_use]
    pub fn property(&self, name: &str) -> Option<&Amf0Value> {
        self.properties
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    }

    /// Read an `onMetaData` script-data body (§E.4.1, AMF0 §2).
    ///
    /// The body is the handler name followed by one property object or ECMA
    /// array; an [`SET_DATA_FRAME`] wrapper is accepted. Anything else, or a
    /// body that does not parse as AMF0, is not interpretation: `None`.
    #[must_use]
    pub fn parse(body: &[u8], limits: Amf0Limits) -> Option<Self> {
        Self::parse_body(body, false, limits).ok()
    }

    /// [`Self::parse`], reporting why a body was not interpretation.
    ///
    /// # Errors
    /// [`RtmpError::Malformed`] when the handler is not `onMetaData` or no
    /// property object follows it, and the AMF0 error when the body does not
    /// decode.
    pub fn parse_body(body: &[u8], retain_raw: bool, limits: Amf0Limits) -> BodyResult<Self> {
        Self::parse_body_with_diagnostics(body, retain_raw, limits).map(|(metadata, _)| metadata)
    }

    /// [`Self::parse_body`], also returning every AMF0 defect the body carried that did not stop
    /// it being usable, as reports the caller can publish.
    ///
    /// # Errors
    /// Exactly as [`Self::parse_body`].
    pub fn parse_body_with_diagnostics(
        body: &[u8],
        retain_raw: bool,
        limits: Amf0Limits,
    ) -> BodyResult<(Self, Vec<broadcast_core::damage::Damage>)> {
        let (values, diagnostics) = amf0_parse_values_with(body, limits)?;
        let mut values = values.into_iter();
        let handler = handler_name(values.next())?;
        let handler = if handler == SET_DATA_FRAME {
            handler_name(values.next())?
        } else {
            handler
        };
        if handler != META_HANDLER_NAME {
            return Err(RtmpError::Malformed {
                what: "FLV onMetaData handler name",
            });
        }
        let properties = match values.next() {
            Some(Amf0Value::EcmaArray(properties) | Amf0Value::Object(properties)) => properties,
            _ => {
                return Err(RtmpError::Malformed {
                    what: "FLV onMetaData property object",
                });
            }
        };
        let retained = if retain_raw { body } else { &[] };
        Ok((Self::from_properties(retained, properties), diagnostics))
    }

    /// Read the typed view out of a property list.
    fn from_properties(body: &[u8], properties: Vec<(String, Amf0Value)>) -> Self {
        let number = |name: &str| match find_property(&properties, name) {
            Some(Amf0Value::Number(value)) => Some(*value),
            _ => None,
        };
        let whole16 = |name: &str| {
            number(name)
                .and_then(whole_number)
                .and_then(|n| u16::try_from(n).ok())
        };
        let whole32 = |name: &str| {
            number(name)
                .and_then(whole_number)
                .and_then(|n| u32::try_from(n).ok())
        };
        let whole64 = |name: &str| number(name).and_then(whole_number);
        let encoder = match find_property(&properties, META_ENCODER) {
            Some(Amf0Value::String(encoder) | Amf0Value::LongString(encoder)) => {
                Some(encoder.clone())
            }
            _ => None,
        };
        Self {
            body: body.to_vec(),
            duration: number(META_DURATION),
            width: whole16(META_WIDTH),
            height: whole16(META_HEIGHT),
            frame_rate: number(META_FRAME_RATE),
            video_codec_id: number(META_VIDEO_CODEC_ID),
            audio_sample_rate: whole32(META_AUDIO_SAMPLE_RATE),
            audio_sample_size: whole16(META_AUDIO_SAMPLE_SIZE),
            stereo: match find_property(&properties, META_STEREO) {
                Some(Amf0Value::Boolean(stereo)) => Some(*stereo),
                _ => None,
            },
            audio_codec_id: number(META_AUDIO_CODEC_ID),
            file_size: whole64(META_FILE_SIZE),
            encoder,
            properties,
        }
    }
}

impl OnMetadata {
    /// This metadata as the FLV script tag body (§E.4.1): the `onMetaData`
    /// handler name followed by the properties as one ECMA array.
    ///
    /// # Errors
    /// [`RtmpError::FieldOverflow`] when a key exceeds its AMF0 length prefix.
    pub fn script_body(&self) -> BodyResult<Vec<u8>> {
        let name = Amf0Value::String(META_HANDLER_NAME.to_string());
        let array = Amf0Value::EcmaArray(self.properties.clone());
        let len = name.serialized_len() + array.serialized_len();
        let mut body = alloc::vec![0u8; len];
        let written = name.serialize_into(&mut body)?;
        let rest = written + array.serialize_into(&mut body[written..])?;
        debug_assert_eq!(rest, len);
        Ok(body)
    }
}

impl OnMetadata {
    /// This metadata as the RTMP Data-AMF0 message payload a publisher sends
    /// (Adobe RTMP 1.0 §7.1.2): `@setDataFrame`, then the file form
    /// (`onMetaData` and the properties as one ECMA array), the form a real
    /// publisher sends (`fixtures/rtmp/obs-publish.bin`) and the inverse of
    /// [`strip_set_data_frame`].
    ///
    /// [`script_body`](Self::script_body) is the other wire form of the same
    /// properties: the FLV file's script tag.
    ///
    /// # Errors
    /// [`RtmpError::FieldOverflow`] when a key exceeds its AMF0 length prefix.
    pub fn publish_body(&self) -> BodyResult<Vec<u8>> {
        set_data_frame_body(&self.properties)
    }
}

/// The `@setDataFrame`/`onMetaData` data message payload for `metadata`, held
/// as one AMF0 ECMA array after the handler name (Adobe RTMP 1.0 §7.1.2).
///
/// # Errors
/// [`RtmpError::Amf0StringTooLong`] / [`RtmpError::FieldOverflow`] when a
/// string or key does not fit its AMF0 length prefix.
pub(crate) fn set_data_frame_body(metadata: &[(String, Amf0Value)]) -> BodyResult<Vec<u8>> {
    let mut payload = Amf0Value::String(SET_DATA_FRAME.to_string()).try_to_bytes()?;
    payload.extend(Amf0Value::String(META_HANDLER_NAME.to_string()).try_to_bytes()?);
    payload.extend(Amf0Value::EcmaArray(metadata.to_vec()).try_to_bytes()?);
    Ok(payload)
}

impl Serialize for OnMetadata {
    type Error = RtmpError;

    fn try_to_bytes(&self) -> core::result::Result<Vec<u8>, Self::Error> {
        let mut out = alloc::vec![0u8; self.serialized_len()];
        let written = self.serialize_into(&mut out)?;
        out.truncate(written);
        Ok(out)
    }

    /// The `onMetaData` handler name followed by the properties as one ECMA
    /// array: the file form of the script-data tag body.
    fn serialized_len(&self) -> usize {
        if !self.body.is_empty() {
            return strip_set_data_frame(&self.body).len();
        }
        let name = Amf0Value::String(META_HANDLER_NAME.to_string());
        name.serialized_len() + Amf0Value::EcmaArray(self.properties.clone()).serialized_len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        let len = self.serialized_len();
        if buf.len() < len {
            return Err(RtmpError::OutputBufferTooSmall(
                broadcast_core::error::OutputBufferTooSmall::new(len, buf.len(), "OnMetadata"),
            ));
        }
        if !self.body.is_empty() {
            buf[..len].copy_from_slice(strip_set_data_frame(&self.body));
            return Ok(len);
        }
        let name = Amf0Value::String(META_HANDLER_NAME.to_string());
        let written = name.serialize_into(buf)?;
        let array = Amf0Value::EcmaArray(self.properties.clone());
        let rest = written + array.serialize_into(&mut buf[written..])?;
        debug_assert_eq!(rest, len);
        Ok(rest)
    }
}

/// `videoTrackIdInfoMap` / `audioTrackIdInfoMap` ("Enhancing onMetaData"):
/// one entry per track after the first of its media type, keyed by its
/// multitrack id, each stating the properties the specification's example
/// does. No map when a media type has one track.
fn track_info_maps(tracks: &[PublishTrack]) -> Vec<(String, Amf0Value)> {
    let mut video = Vec::new();
    let mut audio = Vec::new();
    for (track, id) in tracks.iter().zip(super::track_ids(tracks)) {
        if id == super::ExTrackId::DEFAULT {
            continue;
        }
        let (map, entry) = match track {
            PublishTrack::Video { width, height, .. } => (
                &mut video,
                video_entry(super::VideoFourCc::Avc.to_metadata_id(), *width, *height),
            ),
            PublishTrack::EnhancedVideo {
                fourcc,
                width,
                height,
                ..
            } => (
                &mut video,
                video_entry(fourcc.to_metadata_id(), *width, *height),
            ),
            PublishTrack::Audio {
                sample_rate,
                channel_count,
                ..
            } => (
                &mut audio,
                audio_entry(
                    super::AudioFourCc::Aac.to_metadata_id(),
                    *sample_rate,
                    *channel_count,
                ),
            ),
            PublishTrack::EnhancedAudio {
                fourcc,
                sample_rate,
                channel_count,
                ..
            } => (
                &mut audio,
                audio_entry(fourcc.to_metadata_id(), *sample_rate, *channel_count),
            ),
            PublishTrack::Mp3 {
                sample_rate,
                channel_count,
            } => (
                &mut audio,
                audio_entry(
                    super::AudioFourCc::Mp3.to_metadata_id(),
                    *sample_rate,
                    *channel_count,
                ),
            ),
        };
        map.push((id.get().to_string(), Amf0Value::Object(entry)));
    }
    let mut out = Vec::new();
    if !video.is_empty() {
        out.push((
            META_VIDEO_TRACK_INFO_MAP.to_string(),
            Amf0Value::Object(video),
        ));
    }
    if !audio.is_empty() {
        out.push((
            META_AUDIO_TRACK_INFO_MAP.to_string(),
            Amf0Value::Object(audio),
        ));
    }
    out
}

fn video_entry(codec_id: f64, width: u16, height: u16) -> Vec<(String, Amf0Value)> {
    alloc::vec![
        (META_WIDTH.to_string(), Amf0Value::Number(f64::from(width))),
        (
            META_HEIGHT.to_string(),
            Amf0Value::Number(f64::from(height))
        ),
        (META_VIDEO_CODEC_ID.to_string(), Amf0Value::Number(codec_id)),
    ]
}

fn audio_entry(codec_id: f64, sample_rate: u32, channel_count: u16) -> Vec<(String, Amf0Value)> {
    alloc::vec![
        (META_AUDIO_CODEC_ID.to_string(), Amf0Value::Number(codec_id)),
        (
            META_TRACK_SAMPLE_RATE.to_string(),
            Amf0Value::Number(f64::from(sample_rate)),
        ),
        (
            META_TRACK_CHANNELS.to_string(),
            Amf0Value::Number(f64::from(channel_count)),
        ),
    ]
}

/// The handler name an AMF0 value states.
fn handler_name(value: Option<Amf0Value>) -> BodyResult<String> {
    match value {
        Some(Amf0Value::String(handler)) => Ok(handler),
        _ => Err(RtmpError::Malformed {
            what: "FLV onMetaData handler name",
        }),
    }
}

/// A property's value by name.
fn find_property<'a>(properties: &'a [(String, Amf0Value)], name: &str) -> Option<&'a Amf0Value> {
    properties
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

/// A finite, non-negative number with no fractional part, as an integer.
///
/// The `f64` methods (`trunc`, `is_finite`) are `std`-only, so the core build
/// (no `std`, no `target`/`tokio`) decides the same way through the
/// `PartialOrd`/`PartialEq` comparisons the values themselves support.
pub(crate) fn whole_number(value: f64) -> Option<u64> {
    const LOWEST: f64 = 0.0;
    // A NaN fails the comparison, so it is ruled out with every other value
    // outside the range.
    if value < LOWEST || value > u64::MAX as f64 {
        return None;
    }
    (value as u64 as f64 == value).then_some(value as u64)
}

/// `body` without a leading AMF0 `@setDataFrame` string, so the FLV script tag
/// begins with `onMetaData` as §E.4.1 defines it.
#[must_use]
pub fn strip_set_data_frame(body: &[u8]) -> &[u8] {
    let Ok(name) = Amf0Value::String(SET_DATA_FRAME.to_owned()).try_to_bytes() else {
        return body;
    };
    body.strip_prefix(name.as_slice()).unwrap_or(body)
}

#[cfg(test)]
#[path = "tag_body_tests.rs"]
mod tests;
