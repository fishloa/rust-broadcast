//! Enhanced RTMP (E-RTMP v2) tag bodies — Veovera "Enhanced RTMP (V2)",
//! Release Version v2-2026-11-22-r2: the `ExVideoTagHeader` and
//! `ExVideoTagBody` (section "Enhanced Video"), the `ExAudioTagHeader` and
//! `ExAudioTagBody` (section "Enhanced Audio"), the `ModEx` signal, the
//! multitrack framing (section "Multitrack Streaming via Enhanced RTMP") and
//! the `colorInfo` metadata frame (section "Metadata Frame").
//!
//! Spec: `private/specs-verified/rtmp/enhanced/enhanced-rtmp-v2-normative.md`
//! (the "Extended VideoTagHeader" and "Extended AudioTagHeader" tables).
//!
//! An E-RTMP video body sets `IsExVideoHeader` (the top bit of the first
//! byte) and reads the low nibble as a `VideoPacketType` instead of a
//! `CodecID`; an audio body uses `SoundFormat` 9 (`ExHeader`) and reads the
//! low nibble as an `AudioPacketType`. The codec is then a FourCC. A body
//! without the signal is the legacy Annex E layout of [`super::VideoTagHeader`]
//! and [`super::AudioTagHeader`]; [`VideoTag`] and [`AudioTag`] choose between
//! the two.
//!
//! The configuration records and coded frames a body carries are opaque here
//! (their formats are the codecs' own); only the `CompositionTime` of AVC,
//! HEVC and VVC coded frames and the multichannel configuration are typed.

use alloc::string::String;
use alloc::vec::Vec;

use broadcast_core::error::OutputBufferTooSmall;
use broadcast_core::len::{fit_mask, fit_u8, fit_u16, fit_u24};
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

use crate::RtmpError;
use crate::amf0::{Amf0Limits, Amf0Value, amf0_parse_values_with};
use crate::flv::{AudioTagHeader, FrameType, SoundFormat, VideoTagHeader};

type ExResult<T> = core::result::Result<T, RtmpError>;

// ── Wire constants ──────────────────────────────────────────────────────

/// `IsExVideoHeader`: the top bit of the first video byte ("Extended
/// VideoTagHeader").
const IS_EX_VIDEO_HEADER: u8 = 0x80;
/// Shift of the 3-bit `VideoFrameType` in the first byte of an
/// `ExVideoTagHeader`.
const EX_FRAME_TYPE_SHIFT: u32 = 4;
/// Mask of the 3-bit `VideoFrameType` (`UB[3]`).
const EX_FRAME_TYPE_MASK: u8 = 0x07;
/// Mask of a 4-bit packet type, multitrack type or `ModEx` type (`UB[4]`).
const NIBBLE_MASK: u8 = 0x0F;
/// Shift of the high nibble of a byte that packs two `UB[4]` fields.
const HIGH_NIBBLE_SHIFT: u32 = 4;
/// Shift of the 4-bit `SoundFormat` in the first audio byte.
const SOUND_FORMAT_SHIFT: u32 = 4;
/// Byte width of a FourCC.
const FOURCC_LEN: usize = 4;
/// Byte width of `CompositionTime` (`SI24`).
const COMPOSITION_TIME_LEN: usize = 3;
/// The `UI8` value that switches the `ModEx` data size to the 16-bit form
/// (`modExDataSize == 256`).
const MOD_EX_LONG_SIZE_MARKER: u8 = 0xFF;
/// Largest `ModEx` data size the short form states (`UI8` 254 + 1).
const MOD_EX_SHORT_MAX: usize = MOD_EX_LONG_SIZE_MARKER as usize;
/// Largest `ModEx` data size the long form states (`UI16` + 1).
const MOD_EX_LONG_MAX: usize = u16::MAX as usize + 1;
/// Bytes of `modExData` a `TimestampOffsetNano` reads (`bytesToUI24`).
const TIMESTAMP_OFFSET_NANO_LEN: usize = 3;
/// Byte width of `audioChannelOrder` + `channelCount`.
const MULTICHANNEL_FIXED_LEN: usize = 2;
/// Byte width of `audioChannelFlags` (`UI32`).
const CHANNEL_FLAGS_LEN: usize = 4;

// ── FourCC (section "Enhanced Video" / "Enhanced Audio") ────────────────

/// A FourCC as the big-endian number `onMetaData` states it ("Enhancing
/// onMetaData": `"Opus" == 0x4F707573`).
fn fourcc_number(bytes: [u8; FOURCC_LEN]) -> u32 {
    u32::from_be_bytes(bytes)
}

macro_rules! fourcc_enum {
    (
        $(#[$meta:meta])*
        $name:ident { $( $(#[$vmeta:meta])* $variant:ident = $code:literal => $label:literal ),+ $(,)? }
    ) => {
        $(#[$meta])*
        #[non_exhaustive]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
        pub enum $name {
            $( $(#[$vmeta])* $variant, )+
            /// A FourCC this enumeration does not list, as its big-endian number.
            Unknown(u32),
        }

        impl $name {
            /// The codec a FourCC names.
            #[must_use]
            pub fn from_bytes(bytes: [u8; FOURCC_LEN]) -> Self {
                match &bytes {
                    $( $code => Self::$variant, )+
                    _ => Self::Unknown(fourcc_number(bytes)),
                }
            }

            /// The FourCC this codec is written with.
            #[must_use]
            pub fn to_bytes(self) -> [u8; FOURCC_LEN] {
                match self {
                    $( Self::$variant => *$code, )+
                    Self::Unknown(number) => number.to_be_bytes(),
                }
            }

            /// The FourCC as the number an `onMetaData` `videocodecid` /
            /// `audiocodecid` states ("Enhancing onMetaData").
            #[must_use]
            pub fn to_metadata_id(self) -> f64 {
                f64::from(fourcc_number(self.to_bytes()))
            }

            /// The FourCC an `onMetaData` codec id number names, when it is a
            /// whole 32-bit number.
            #[must_use]
            pub fn from_metadata_id(value: f64) -> Option<Self> {
                let whole = super::tag_body::whole_number(value)?;
                u32::try_from(whole)
                    .ok()
                    .map(|number| Self::from_bytes(number.to_be_bytes()))
            }

            /// The specification's FourCC text.
            #[must_use]
            pub fn name(&self) -> &'static str {
                match self {
                    $( Self::$variant => $label, )+
                    Self::Unknown(_) => "unknown",
                }
            }
        }

        broadcast_core::impl_spec_display!($name, Unknown);
    };
}

fourcc_enum! {
    /// `VideoFourCc` ("Enhanced Video").
    VideoFourCc {
        /// VP8 (`vp08`).
        Vp8 = b"vp08" => "vp08",
        /// VP9 (`vp09`).
        Vp9 = b"vp09" => "vp09",
        /// AV1 (`av01`).
        Av1 = b"av01" => "av01",
        /// AVC (`avc1`).
        Avc = b"avc1" => "avc1",
        /// HEVC (`hvc1`).
        Hevc = b"hvc1" => "hvc1",
        /// VVC (`vvc1`).
        Vvc = b"vvc1" => "vvc1",
    }
}

fourcc_enum! {
    /// `AudioFourCc` ("Enhanced Audio").
    AudioFourCc {
        /// AC-3 (`ac-3`).
        Ac3 = b"ac-3" => "ac-3",
        /// E-AC-3 (`ec-3`).
        Eac3 = b"ec-3" => "ec-3",
        /// Opus (`Opus`).
        Opus = b"Opus" => "Opus",
        /// MP3 (`.mp3`).
        Mp3 = b".mp3" => ".mp3",
        /// FLAC (`fLaC`).
        Flac = b"fLaC" => "fLaC",
        /// AAC (`mp4a`).
        Aac = b"mp4a" => "mp4a",
    }
}

impl VideoFourCc {
    /// Whether `CodedFrames` of this codec open with an `SI24`
    /// `CompositionTime` (AVC, HEVC and VVC, "ExVideoTagBody").
    #[must_use]
    pub fn has_composition_time(self) -> bool {
        matches!(self, Self::Avc | Self::Hevc | Self::Vvc)
    }
}

// ── Enumerated fields ───────────────────────────────────────────────────

macro_rules! code_enum {
    (
        $(#[$meta:meta])*
        $name:ident { $( $(#[$vmeta:meta])* $variant:ident = $code:literal => $label:literal ),+ $(,)? }
    ) => {
        $(#[$meta])*
        #[non_exhaustive]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
        pub enum $name {
            $( $(#[$vmeta])* $variant, )+
            /// A value the specification reserves, carried as written.
            Reserved(u8),
        }

        impl $name {
            /// The value a wire field names.
            #[must_use]
            pub fn from_code(code: u8) -> Self {
                match code {
                    $( $code => Self::$variant, )+
                    other => Self::Reserved(other),
                }
            }

            /// The value this field carries on the wire.
            #[must_use]
            pub fn to_code(self) -> u8 {
                match self {
                    $( Self::$variant => $code, )+
                    Self::Reserved(code) => code,
                }
            }

            /// The specification token for the listed values.
            #[must_use]
            pub fn name(&self) -> &'static str {
                match self {
                    $( Self::$variant => $label, )+
                    Self::Reserved(_) => "reserved",
                }
            }
        }

        broadcast_core::impl_spec_display!($name, Reserved);
    };
}

code_enum! {
    /// `VideoPacketType` ("Enhanced Video").
    VideoPacketType {
        /// 0: the codec configuration record.
        SequenceStart = 0 => "SequenceStart",
        /// 1: coded frames (AVC, HEVC and VVC open with a `CompositionTime`).
        CodedFrames = 1 => "CodedFrames",
        /// 2: end of the sequence.
        SequenceEnd = 2 => "SequenceEnd",
        /// 3: coded frames whose `CompositionTime` is implied zero.
        CodedFramesX = 3 => "CodedFramesX",
        /// 4: AMF-encoded metadata (`colorInfo`), not video data.
        Metadata = 4 => "Metadata",
        /// 5: the sequence start of a bitstream carried in MPEG-2 TS form.
        Mpeg2TsSequenceStart = 5 => "MPEG2TSSequenceStart",
        /// 6: turns on video multitrack mode.
        Multitrack = 6 => "Multitrack",
        /// 7: a `ModEx` signal precedes the packet type.
        ModEx = 7 => "ModEx",
    }
}

code_enum! {
    /// `AudioPacketType` ("Enhanced Audio").
    AudioPacketType {
        /// 0: the codec configuration record.
        SequenceStart = 0 => "SequenceStart",
        /// 1: coded frames.
        CodedFrames = 1 => "CodedFrames",
        /// 2: end of the sequence.
        SequenceEnd = 2 => "SequenceEnd",
        /// 4: the channel order and layout.
        MultichannelConfig = 4 => "MultichannelConfig",
        /// 5: turns on audio multitrack mode.
        Multitrack = 5 => "Multitrack",
        /// 7: a `ModEx` signal precedes the packet type.
        ModEx = 7 => "ModEx",
    }
}

code_enum! {
    /// `AvMultitrackType` ("Enhanced Audio", "Enhanced Video").
    AvMultitrackType {
        /// 0: one track, no `sizeOf*Track` field.
        OneTrack = 0 => "OneTrack",
        /// 1: several tracks of one codec.
        ManyTracks = 1 => "ManyTracks",
        /// 2: several tracks, each with its own codec.
        ManyTracksManyCodecs = 2 => "ManyTracksManyCodecs",
    }
}

code_enum! {
    /// `VideoPacketModExType` / `AudioPacketModExType` (the two tables list
    /// the same values).
    ModExType {
        /// 0: a nanosecond offset to the message timestamp.
        TimestampOffsetNano = 0 => "TimestampOffsetNano",
    }
}

code_enum! {
    /// `VideoCommand`: the `UI8` a command frame carries instead of video.
    VideoCommand {
        /// 0: start of a client-side seeking video frame sequence.
        StartSeek = 0 => "StartSeek",
        /// 1: end of a client-side seeking video frame sequence.
        EndSeek = 1 => "EndSeek",
    }
}

code_enum! {
    /// `AudioChannel`: the speaker one channel of a custom layout feeds.
    AudioChannel {
        /// 0.
        FrontLeft = 0 => "FrontLeft",
        /// 1.
        FrontRight = 1 => "FrontRight",
        /// 2.
        FrontCenter = 2 => "FrontCenter",
        /// 3.
        LowFrequency1 = 3 => "LowFrequency1",
        /// 4.
        BackLeft = 4 => "BackLeft",
        /// 5.
        BackRight = 5 => "BackRight",
        /// 6.
        FrontLeftCenter = 6 => "FrontLeftCenter",
        /// 7.
        FrontRightCenter = 7 => "FrontRightCenter",
        /// 8.
        BackCenter = 8 => "BackCenter",
        /// 9.
        SideLeft = 9 => "SideLeft",
        /// 10.
        SideRight = 10 => "SideRight",
        /// 11.
        TopCenter = 11 => "TopCenter",
        /// 12.
        TopFrontLeft = 12 => "TopFrontLeft",
        /// 13.
        TopFrontCenter = 13 => "TopFrontCenter",
        /// 14.
        TopFrontRight = 14 => "TopFrontRight",
        /// 15.
        TopBackLeft = 15 => "TopBackLeft",
        /// 16.
        TopBackCenter = 16 => "TopBackCenter",
        /// 17.
        TopBackRight = 17 => "TopBackRight",
        /// 18.
        LowFrequency2 = 18 => "LowFrequency2",
        /// 19.
        TopSideLeft = 19 => "TopSideLeft",
        /// 20.
        TopSideRight = 20 => "TopSideRight",
        /// 21.
        BottomFrontCenter = 21 => "BottomFrontCenter",
        /// 22.
        BottomFrontLeft = 22 => "BottomFrontLeft",
        /// 23.
        BottomFrontRight = 23 => "BottomFrontRight",
        /// 0xFE: the channel is empty.
        Unused = 0xFE => "Unused",
        /// 0xFF: the channel carries data for an unknown speaker.
        Unknown = 0xFF => "Unknown",
    }
}

/// `AudioChannelMask`: which speakers a native-order multichannel stream
/// feeds, one bit per speaker ("Enhanced Audio").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AudioChannelMask(u32);

impl AudioChannelMask {
    /// `FrontLeft`.
    pub const FRONT_LEFT: Self = Self(0x0000_0001);
    /// `FrontRight`.
    pub const FRONT_RIGHT: Self = Self(0x0000_0002);
    /// `FrontCenter`.
    pub const FRONT_CENTER: Self = Self(0x0000_0004);
    /// `LowFrequency1`.
    pub const LOW_FREQUENCY_1: Self = Self(0x0000_0008);
    /// `BackLeft`.
    pub const BACK_LEFT: Self = Self(0x0000_0010);
    /// `BackRight`.
    pub const BACK_RIGHT: Self = Self(0x0000_0020);
    /// `FrontLeftCenter`.
    pub const FRONT_LEFT_CENTER: Self = Self(0x0000_0040);
    /// `FrontRightCenter`.
    pub const FRONT_RIGHT_CENTER: Self = Self(0x0000_0080);
    /// `BackCenter`.
    pub const BACK_CENTER: Self = Self(0x0000_0100);
    /// `SideLeft`.
    pub const SIDE_LEFT: Self = Self(0x0000_0200);
    /// `SideRight`.
    pub const SIDE_RIGHT: Self = Self(0x0000_0400);
    /// `TopCenter`.
    pub const TOP_CENTER: Self = Self(0x0000_0800);
    /// `TopFrontLeft`.
    pub const TOP_FRONT_LEFT: Self = Self(0x0000_1000);
    /// `TopFrontCenter`.
    pub const TOP_FRONT_CENTER: Self = Self(0x0000_2000);
    /// `TopFrontRight`.
    pub const TOP_FRONT_RIGHT: Self = Self(0x0000_4000);
    /// `TopBackLeft`.
    pub const TOP_BACK_LEFT: Self = Self(0x0000_8000);
    /// `TopBackCenter`.
    pub const TOP_BACK_CENTER: Self = Self(0x0001_0000);
    /// `TopBackRight`.
    pub const TOP_BACK_RIGHT: Self = Self(0x0002_0000);
    /// `LowFrequency2`.
    pub const LOW_FREQUENCY_2: Self = Self(0x0004_0000);
    /// `TopSideLeft`.
    pub const TOP_SIDE_LEFT: Self = Self(0x0008_0000);
    /// `TopSideRight`.
    pub const TOP_SIDE_RIGHT: Self = Self(0x0010_0000);
    /// `BottomFrontCenter`.
    pub const BOTTOM_FRONT_CENTER: Self = Self(0x0020_0000);
    /// `BottomFrontLeft`.
    pub const BOTTOM_FRONT_LEFT: Self = Self(0x0040_0000);
    /// `BottomFrontRight`.
    pub const BOTTOM_FRONT_RIGHT: Self = Self(0x0080_0000);

    /// The mask a `UI32` `audioChannelFlags` carries, every bit kept.
    #[must_use]
    pub const fn new(flags: u32) -> Self {
        Self(flags)
    }

    /// The `UI32` this mask carries on the wire.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Whether every speaker of `other` is in this mask.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// The speakers of both masks.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// `audioChannelOrder` and the layout it carries ("Enhanced Audio",
/// `AudioChannelOrder`).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ChannelOrder {
    /// 0: only the channel count is stated.
    Unspecified,
    /// 1: the native order, with the speakers present as a mask.
    Native(AudioChannelMask),
    /// 2: one speaker per channel, in bitstream order.
    Custom(Vec<AudioChannel>),
    /// A reserved order value; no layout follows it.
    Reserved(u8),
}

/// `AudioChannelOrder::Unspecified`.
const ORDER_UNSPECIFIED: u8 = 0;
/// `AudioChannelOrder::Native`.
const ORDER_NATIVE: u8 = 1;
/// `AudioChannelOrder::Custom`.
const ORDER_CUSTOM: u8 = 2;

impl ChannelOrder {
    /// The `audioChannelOrder` value on the wire.
    #[must_use]
    pub fn to_code(&self) -> u8 {
        match self {
            Self::Unspecified => ORDER_UNSPECIFIED,
            Self::Native(_) => ORDER_NATIVE,
            Self::Custom(_) => ORDER_CUSTOM,
            Self::Reserved(code) => *code,
        }
    }

    /// The specification token for the listed orders.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Unspecified => "Unspecified",
            Self::Native(_) => "Native",
            Self::Custom(_) => "Custom",
            Self::Reserved(_) => "reserved",
        }
    }

    fn layout_len(&self) -> usize {
        match self {
            Self::Native(_) => CHANNEL_FLAGS_LEN,
            Self::Custom(mapping) => mapping.len(),
            Self::Unspecified | Self::Reserved(_) => 0,
        }
    }
}

broadcast_core::impl_spec_display!(ChannelOrder, Reserved);

/// The `AudioPacketType::MultichannelConfig` body: the channel count and
/// how channels map to speakers.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MultichannelConfig {
    /// `channelCount`.
    pub channel_count: u8,
    /// `audioChannelOrder` with its layout.
    pub order: ChannelOrder,
}

impl MultichannelConfig {
    /// A configuration of `channel_count` channels in `order`.
    #[must_use]
    pub fn new(channel_count: u8, order: ChannelOrder) -> Self {
        Self {
            channel_count,
            order,
        }
    }

    fn wire_len(&self) -> usize {
        MULTICHANNEL_FIXED_LEN + self.order.layout_len()
    }

    /// Whether the order and every mapped channel are their listed spelling.
    fn is_canonical(&self) -> bool {
        match &self.order {
            ChannelOrder::Reserved(code) => {
                !matches!(*code, ORDER_UNSPECIFIED | ORDER_NATIVE | ORDER_CUSTOM)
            }
            ChannelOrder::Custom(mapping) => mapping
                .iter()
                .all(|channel| AudioChannel::from_code(channel.to_code()) == *channel),
            ChannelOrder::Unspecified | ChannelOrder::Native(_) => true,
        }
    }

    fn read(r: &mut Reader<'_>) -> ExResult<Self> {
        let order = r.u8("audioChannelOrder")?;
        let channel_count = r.u8("channelCount")?;
        let order = match order {
            ORDER_UNSPECIFIED => ChannelOrder::Unspecified,
            ORDER_NATIVE => ChannelOrder::Native(AudioChannelMask(r.u32("audioChannelFlags")?)),
            ORDER_CUSTOM => ChannelOrder::Custom(
                r.bytes(usize::from(channel_count), "audioChannelMapping")?
                    .iter()
                    .map(|&code| AudioChannel::from_code(code))
                    .collect(),
            ),
            other => ChannelOrder::Reserved(other),
        };
        Ok(Self {
            channel_count,
            order,
        })
    }

    fn write(&self, out: &mut dyn Sink) -> ExResult<()> {
        if let ChannelOrder::Custom(mapping) = &self.order
            && mapping.len() != usize::from(self.channel_count)
        {
            return Err(RtmpError::malformed(
                "E-RTMP audioChannelMapping length differs from channelCount",
            ));
        }
        out.put(&[self.order.to_code(), self.channel_count])?;
        match &self.order {
            ChannelOrder::Native(mask) => out.put(&mask.get().to_be_bytes()),
            ChannelOrder::Custom(mapping) => {
                for channel in mapping {
                    out.put(&[channel.to_code()])?;
                }
                Ok(())
            }
            ChannelOrder::Unspecified | ChannelOrder::Reserved(_) => Ok(()),
        }
    }
}

// ── Track id ────────────────────────────────────────────────────────────

/// A multitrack `videoTrackId` / `audioTrackId` (`UI8`). Track 0 is the
/// default track of its media type, and the only one a single-track
/// message addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ExTrackId(u8);

impl ExTrackId {
    /// Track 0, the default track ("Multitrack Media Message Guidelines").
    pub const DEFAULT: Self = Self(0);

    /// The track id a `UI8` names.
    #[must_use]
    pub const fn new(id: u8) -> Self {
        Self(id)
    }

    /// The `UI8` on the wire.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

// ── ModEx ───────────────────────────────────────────────────────────────

/// One `ModEx` signal: a modifier of the packet that follows it.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ModEx<'a> {
    /// `PacketModExType`.
    pub mod_ex_type: ModExType,
    /// `modExData` (1 to 65 536 bytes).
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub data: &'a [u8],
    /// Whether the size was written in the 16-bit form (`UI8` 0xFF then
    /// `UI16 + 1`), which a size above 255 needs and a smaller one may use.
    pub long_size: bool,
}

impl<'a> ModEx<'a> {
    /// A signal of `mod_ex_type` carrying `data`, its size written in the
    /// shortest form.
    #[must_use]
    pub fn new(mod_ex_type: ModExType, data: &'a [u8]) -> Self {
        Self {
            mod_ex_type,
            data,
            long_size: data.len() > MOD_EX_SHORT_MAX,
        }
    }

    /// The nanosecond offset a `TimestampOffsetNano` signal carries
    /// (`bytesToUI24(modExData)`), or `None` for another type or data
    /// shorter than three bytes.
    #[must_use]
    pub fn timestamp_offset_nanos(&self) -> Option<u32> {
        if self.mod_ex_type != ModExType::TimestampOffsetNano {
            return None;
        }
        Reader::new(self.data.get(..TIMESTAMP_OFFSET_NANO_LEN)?)
            .u24("TimestampOffsetNano")
            .ok()
    }

    /// Read one signal and the packet type that follows it.
    fn read(r: &mut Reader<'a>) -> ExResult<(Self, u8)> {
        let short = r.u8("modExDataSize")?;
        let (size, long_size) = if short == MOD_EX_LONG_SIZE_MARKER {
            (usize::from(r.u16("modExDataSize")?) + 1, true)
        } else {
            (usize::from(short) + 1, false)
        };
        let data = r.bytes(size, "modExData")?;
        let packed = r.u8("ModEx type")?;
        Ok((
            Self {
                mod_ex_type: ModExType::from_code(packed >> HIGH_NIBBLE_SHIFT),
                data,
                long_size,
            },
            packed & NIBBLE_MASK,
        ))
    }

    fn write(&self, next_packet_type: u8, out: &mut dyn Sink) -> ExResult<()> {
        let size = self.data.len();
        if size == 0 {
            return Err(RtmpError::malformed("E-RTMP ModEx without data"));
        }
        if self.long_size {
            if size > MOD_EX_LONG_MAX {
                return Err(broadcast_core::error::FieldOverflow::new(
                    "modExDataSize",
                    size as u64,
                    MOD_EX_LONG_MAX as u64,
                )
                .into());
            }
            out.put(&[MOD_EX_LONG_SIZE_MARKER])?;
            out.put(&fit_u16(size - 1, "modExDataSize")?.to_be_bytes())?;
        } else {
            if size > MOD_EX_SHORT_MAX {
                return Err(broadcast_core::error::FieldOverflow::new(
                    "modExDataSize",
                    size as u64,
                    MOD_EX_SHORT_MAX as u64,
                )
                .into());
            }
            out.put(&[fit_u8(size - 1, "modExDataSize")?])?;
        }
        out.put(self.data)?;
        out.put(&[pack_nibbles(
            self.mod_ex_type.to_code(),
            next_packet_type,
            "ModEx type",
        )?])
    }
}

/// Whether a video FourCC is its listed spelling.
fn canonical_video(fourcc: VideoFourCc) -> bool {
    VideoFourCc::from_bytes(fourcc.to_bytes()) == fourcc
}

/// Whether every `ModEx` type is its listed spelling.
fn mod_ex_canonical(signals: &[ModEx<'_>]) -> bool {
    signals
        .iter()
        .all(|m| ModExType::from_code(m.mod_ex_type.to_code()) == m.mod_ex_type)
}

/// Read the `ModEx` signals that precede a packet type, starting from the
/// packet type nibble the header carried; returns the signals and the
/// packet type that ends the run.
fn read_mod_ex<'a>(
    r: &mut Reader<'a>,
    mut packet_type: u8,
    mod_ex_code: u8,
) -> ExResult<(Vec<ModEx<'a>>, u8)> {
    let mut signals = Vec::new();
    while packet_type == mod_ex_code {
        let (signal, next) = ModEx::read(r)?;
        signals.push(signal);
        packet_type = next;
    }
    Ok((signals, packet_type))
}

/// Write `signals` ahead of `packet_type`: each signal names the next, the
/// last one the real packet type. Returns the nibble the header carries.
fn write_mod_ex(
    signals: &[ModEx<'_>],
    packet_type: u8,
    mod_ex_code: u8,
    out: &mut dyn Sink,
) -> ExResult<()> {
    for (index, signal) in signals.iter().enumerate() {
        let next = if index + 1 < signals.len() {
            mod_ex_code
        } else {
            packet_type
        };
        signal.write(next, out)?;
    }
    Ok(())
}

// ── Output sink: one encoder for length and bytes ───────────────────────

/// Where an encoder puts its bytes: a counter for `serialized_len`, a
/// checked writer for `serialize_into`.
trait Sink {
    fn put(&mut self, bytes: &[u8]) -> ExResult<()>;
}

/// Counts the bytes an encoding takes.
struct Counter(usize);

impl Sink for Counter {
    fn put(&mut self, bytes: &[u8]) -> ExResult<()> {
        self.0 = self.0.saturating_add(bytes.len());
        Ok(())
    }
}

impl Sink for Writer<'_> {
    fn put(&mut self, bytes: &[u8]) -> ExResult<()> {
        self.bytes(bytes, "E-RTMP tag body")
            .map_err(RtmpError::from)
    }
}

fn pack_nibbles(high: u8, low: u8, field: &'static str) -> ExResult<u8> {
    let high = fit_mask(high, NIBBLE_MASK, field)?;
    let low = fit_mask(low, NIBBLE_MASK, field)?;
    Ok((high << HIGH_NIBBLE_SHIFT) | low)
}

fn encoded_len(encode: impl FnOnce(&mut Counter) -> ExResult<()>) -> usize {
    let mut counter = Counter(0);
    match encode(&mut counter) {
        Ok(()) => counter.0,
        Err(_) => 0,
    }
}

fn encode_into(
    buf: &mut [u8],
    len: usize,
    what: &'static str,
    encode: impl FnOnce(&mut Writer<'_>) -> ExResult<()>,
) -> ExResult<usize> {
    if buf.len() < len {
        return Err(OutputBufferTooSmall::new(len, buf.len(), what).into());
    }
    let mut w = Writer::new(&mut buf[..len]);
    encode(&mut w)?;
    Ok(len)
}

// ── Multitrack framing (shared by audio and video) ──────────────────────

/// A single track or the multitrack form of an E-RTMP message body.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ExTracks<T> {
    /// No multitrack signal: one track, track id 0, its FourCC after the
    /// header.
    Single(T),
    /// A `Multitrack` packet: the multitrack type and every track the
    /// message carries, in order.
    Multitrack {
        /// `AvMultitrackType`.
        multitrack_type: AvMultitrackType,
        /// The tracks, in wire order.
        tracks: Vec<T>,
    },
}

impl<T> ExTracks<T> {
    /// Every track of the message, in wire order.
    pub fn iter(&self) -> core::slice::Iter<'_, T> {
        match self {
            Self::Single(track) => core::slice::from_ref(track).iter(),
            Self::Multitrack { tracks, .. } => tracks.iter(),
        }
    }

    /// The specification token for the body form.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Single(_) => "single track",
            Self::Multitrack { .. } => "Multitrack",
        }
    }
}

/// One track's raw framing: its FourCC, track id and payload.
struct RawTrack<'a> {
    fourcc: [u8; FOURCC_LEN],
    track_id: ExTrackId,
    payload: &'a [u8],
}

/// Read the tracks of a multitrack body (the `ExVideoTagBody` /
/// `ExAudioTagBody` loop): per track a FourCC when every track has its own
/// codec, the `trackId`, and a `UI24` size unless the message has one
/// track.
fn read_tracks<'a>(
    r: &mut Reader<'a>,
    multitrack_type: AvMultitrackType,
    shared_fourcc: Option<[u8; FOURCC_LEN]>,
) -> ExResult<Vec<RawTrack<'a>>> {
    if let AvMultitrackType::Reserved(_) = multitrack_type {
        return Err(RtmpError::malformed("E-RTMP reserved AvMultitrackType"));
    }
    let mut tracks = Vec::new();
    if shared_fourcc.is_some() && r.remaining() == 0 {
        return Err(RtmpError::malformed(
            "E-RTMP multitrack message names a codec but carries no track",
        ));
    }
    while r.remaining() > 0 {
        let fourcc = match shared_fourcc {
            Some(fourcc) => fourcc,
            None => r.fourcc("E-RTMP track FourCC")?,
        };
        let track_id = ExTrackId(r.u8("trackId")?);
        if multitrack_type == AvMultitrackType::OneTrack {
            tracks.push(RawTrack {
                fourcc,
                track_id,
                payload: r.rest(),
            });
            break;
        }
        let size = r.u24("sizeOfTrack")? as usize;
        let payload = r.bytes(size, "E-RTMP track payload")?;
        tracks.push(RawTrack {
            fourcc,
            track_id,
            payload,
        });
    }
    Ok(tracks)
}

/// A track as the multitrack loop writes it: its codec, id and payload for
/// the message's packet type `P`.
trait TrackPayload<P: Copy> {
    fn fourcc_bytes(&self) -> [u8; FOURCC_LEN];
    fn id(&self) -> ExTrackId;
    fn payload_len(&self, packet_type: P) -> usize;
    fn write_payload(&self, packet_type: P, out: &mut dyn Sink) -> ExResult<()>;
}

/// Write one message's tracks: `Single` as its FourCC and payload, the
/// multitrack forms as the "ExVideoTagBody" / "ExAudioTagBody" loop.
fn write_tracks<P: Copy, T: TrackPayload<P>>(
    tracks: &ExTracks<T>,
    packet_type: P,
    packet_code: u8,
    out: &mut dyn Sink,
) -> ExResult<()> {
    let (multitrack_type, tracks) = match tracks {
        ExTracks::Single(track) => {
            if track.id() != ExTrackId::DEFAULT {
                return Err(RtmpError::malformed(
                    "E-RTMP single-track message for a non-default track",
                ));
            }
            out.put(&track.fourcc_bytes())?;
            return track.write_payload(packet_type, out);
        }
        ExTracks::Multitrack {
            multitrack_type,
            tracks,
        } => (*multitrack_type, tracks),
    };
    if let AvMultitrackType::Reserved(_) = multitrack_type {
        return Err(RtmpError::malformed("E-RTMP reserved AvMultitrackType"));
    }
    if multitrack_type == AvMultitrackType::OneTrack && tracks.len() > 1 {
        return Err(RtmpError::malformed(
            "E-RTMP OneTrack message with more than one track",
        ));
    }
    out.put(&[pack_nibbles(
        multitrack_type.to_code(),
        packet_code,
        "AvMultitrackType",
    )?])?;
    let shared = multitrack_type != AvMultitrackType::ManyTracksManyCodecs;
    if shared {
        let Some(first) = tracks.first() else {
            return Err(RtmpError::malformed(
                "E-RTMP multitrack message of one codec without a track",
            ));
        };
        if tracks
            .iter()
            .any(|t| t.fourcc_bytes() != first.fourcc_bytes())
        {
            return Err(RtmpError::malformed(
                "E-RTMP tracks of one codec name different FourCCs",
            ));
        }
        out.put(&first.fourcc_bytes())?;
    }
    for track in tracks {
        if !shared {
            out.put(&track.fourcc_bytes())?;
        }
        out.put(&[track.id().get()])?;
        if multitrack_type != AvMultitrackType::OneTrack {
            let size = fit_u24(track.payload_len(packet_type), "sizeOfTrack")?;
            out.put(&size.to_be_bytes()[1..])?;
        }
        track.write_payload(packet_type, out)?;
    }
    Ok(())
}

// ── ExVideoTagHeader / ExVideoTagBody ───────────────────────────────────

/// One video track of an E-RTMP message: its codec, track id and payload.
#[non_exhaustive]
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ExVideoTrack<'a> {
    /// `VideoFourCc`.
    pub fourcc: VideoFourCc,
    /// `videoTrackId`; [`ExTrackId::DEFAULT`] in a single-track message.
    pub track_id: ExTrackId,
    /// `CompositionTime` in milliseconds: set for the `CodedFrames` of
    /// AVC, HEVC and VVC, none otherwise (`CodedFramesX` implies zero).
    pub composition_time: Option<i32>,
    /// The configuration record, coded frames or metadata after it.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub data: &'a [u8],
}

impl<'a> ExVideoTrack<'a> {
    /// Track 0 of `fourcc` carrying `data`, with no `CompositionTime`.
    #[must_use]
    pub fn new(fourcc: VideoFourCc, data: &'a [u8]) -> Self {
        Self {
            fourcc,
            track_id: ExTrackId::DEFAULT,
            composition_time: None,
            data,
        }
    }

    /// This track with `track_id`.
    #[must_use]
    pub fn with_track_id(mut self, track_id: ExTrackId) -> Self {
        self.track_id = track_id;
        self
    }

    /// This track with a `CompositionTime` in milliseconds.
    #[must_use]
    pub fn with_composition_time(mut self, composition_time: i32) -> Self {
        self.composition_time = Some(composition_time);
        self
    }

    /// The AMF values of a `Metadata` track's body ("Metadata Frame": a
    /// series of name, value pairs), under the caller's AMF0 limits.
    ///
    /// # Errors
    /// The AMF0 decode error when the body is not an AMF0 value sequence.
    pub fn metadata(&self, limits: Amf0Limits) -> ExResult<Vec<Amf0Value>> {
        amf0_parse_values_with(self.data, limits).map(|(values, _)| values)
    }

    fn from_raw(raw: RawTrack<'a>, packet_type: VideoPacketType) -> ExResult<Self> {
        let fourcc = VideoFourCc::from_bytes(raw.fourcc);
        let (composition_time, data) =
            if packet_type == VideoPacketType::CodedFrames && fourcc.has_composition_time() {
                let mut r = Reader::new(raw.payload);
                let ct = r.i24("E-RTMP CompositionTime")?;
                (Some(ct), r.rest())
            } else {
                (None, raw.payload)
            };
        Ok(Self {
            fourcc,
            track_id: raw.track_id,
            composition_time,
            data,
        })
    }
}

impl ExVideoTrack<'_> {
    fn carries_composition_time(&self, packet_type: VideoPacketType) -> bool {
        packet_type == VideoPacketType::CodedFrames && self.fourcc.has_composition_time()
    }
}

impl TrackPayload<VideoPacketType> for ExVideoTrack<'_> {
    fn fourcc_bytes(&self) -> [u8; FOURCC_LEN] {
        self.fourcc.to_bytes()
    }

    fn id(&self) -> ExTrackId {
        self.track_id
    }

    fn payload_len(&self, packet_type: VideoPacketType) -> usize {
        let ct = if self.carries_composition_time(packet_type) {
            COMPOSITION_TIME_LEN
        } else {
            0
        };
        ct + self.data.len()
    }

    fn write_payload(&self, packet_type: VideoPacketType, out: &mut dyn Sink) -> ExResult<()> {
        if self.carries_composition_time(packet_type) {
            let ct = self.composition_time.unwrap_or(0);
            if !(crate::flv::COMPOSITION_TIME_MIN..=crate::flv::COMPOSITION_TIME_MAX).contains(&ct)
            {
                return Err(broadcast_core::error::FieldOverflow::new(
                    "E-RTMP CompositionTime",
                    u64::from(ct.unsigned_abs()),
                    crate::flv::COMPOSITION_TIME_MAX as u64,
                )
                .into());
            }
            out.put(&ct.to_be_bytes()[1..])?;
        } else if self.composition_time.is_some() {
            return Err(RtmpError::malformed(
                "E-RTMP CompositionTime for a packet that carries none",
            ));
        }
        out.put(self.data)
    }
}

impl core::fmt::Debug for ExVideoTrack<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ExVideoTrack")
            .field("fourcc", &self.fourcc)
            .field("track_id", &self.track_id)
            .field("composition_time", &self.composition_time)
            .field("data_len", &self.data.len())
            .finish()
    }
}

/// What an E-RTMP video message carries after its header.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ExVideoBody<'a> {
    /// A command frame (`VideoFrameType` 5 with any packet type but
    /// `Metadata`): one `VideoCommand`, no video.
    Command(VideoCommand),
    /// One or more tracks.
    #[cfg_attr(feature = "serde", serde(borrow))]
    Tracks(ExTracks<ExVideoTrack<'a>>),
}

/// An E-RTMP video message body: the `ExVideoTagHeader` and the
/// `ExVideoTagBody` ("Enhanced Video").
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ExVideoTag<'a> {
    /// `VideoFrameType` (`UB[3]`); ignored for `Metadata`.
    pub frame_type: FrameType,
    /// The packet type of the media, never `Multitrack` or `ModEx` (those
    /// are the body form and [`Self::mod_ex`]).
    pub packet_type: VideoPacketType,
    /// The `ModEx` signals before the packet type, in wire order.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub mod_ex: Vec<ModEx<'a>>,
    /// A command, or the tracks.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub body: ExVideoBody<'a>,
}

impl<'a> ExVideoTag<'a> {
    /// A message of `frame_type` and `packet_type` carrying `body`, with no
    /// `ModEx` signal.
    #[must_use]
    pub fn new(frame_type: FrameType, packet_type: VideoPacketType, body: ExVideoBody<'a>) -> Self {
        Self {
            frame_type,
            packet_type,
            mod_ex: Vec::new(),
            body,
        }
    }

    /// A single-track message.
    #[must_use]
    pub fn single(
        frame_type: FrameType,
        packet_type: VideoPacketType,
        track: ExVideoTrack<'a>,
    ) -> Self {
        Self::new(
            frame_type,
            packet_type,
            ExVideoBody::Tracks(ExTracks::Single(track)),
        )
    }

    /// This message with `mod_ex` signals before its packet type.
    #[must_use]
    pub fn with_mod_ex(mut self, mod_ex: Vec<ModEx<'a>>) -> Self {
        self.mod_ex = mod_ex;
        self
    }

    /// Every track of the message, in wire order (none for a command).
    pub fn tracks(&self) -> core::slice::Iter<'_, ExVideoTrack<'a>> {
        match &self.body {
            ExVideoBody::Command(_) => [].iter(),
            ExVideoBody::Tracks(tracks) => tracks.iter(),
        }
    }

    fn header_nibble(&self) -> u8 {
        if !self.mod_ex.is_empty() {
            VideoPacketType::ModEx.to_code()
        } else {
            self.body_packet_type()
        }
    }

    fn body_packet_type(&self) -> u8 {
        match &self.body {
            ExVideoBody::Tracks(ExTracks::Multitrack { .. }) => {
                VideoPacketType::Multitrack.to_code()
            }
            _ => self.packet_type.to_code(),
        }
    }

    /// Refuse a value that would parse back as another: a reserved or
    /// unknown spelling of a listed value.
    fn require_canonical(&self) -> ExResult<()> {
        let tracks_canonical = self.tracks().all(|t| canonical_video(t.fourcc));
        let command_canonical = match self.body {
            ExVideoBody::Command(command) => VideoCommand::from_code(command.to_code()) == command,
            ExVideoBody::Tracks(ExTracks::Multitrack {
                multitrack_type, ..
            }) => AvMultitrackType::from_code(multitrack_type.to_code()) == multitrack_type,
            ExVideoBody::Tracks(_) => true,
        };
        if tracks_canonical
            && command_canonical
            && FrameType::from_code(self.frame_type.to_code()) == self.frame_type
            && VideoPacketType::from_code(self.packet_type.to_code()) == self.packet_type
            && mod_ex_canonical(&self.mod_ex)
        {
            Ok(())
        } else {
            Err(RtmpError::malformed(
                "E-RTMP value spelled as reserved or unknown although the specification lists it",
            ))
        }
    }

    fn encode(&self, out: &mut dyn Sink) -> ExResult<()> {
        let body_form = match self.body {
            ExVideoBody::Command(_) => self.packet_type == VideoPacketType::ModEx,
            ExVideoBody::Tracks(_) => matches!(
                self.packet_type,
                VideoPacketType::Multitrack | VideoPacketType::ModEx
            ),
        };
        if body_form {
            return Err(RtmpError::malformed(
                "E-RTMP video packet type is the body form, not the media",
            ));
        }
        self.require_canonical()?;
        let is_command = matches!(self.body, ExVideoBody::Command(_));
        let command_frame = self.frame_type == FrameType::VideoInfo
            && self.body_packet_type() != VideoPacketType::Metadata.to_code();
        if is_command != command_frame {
            return Err(RtmpError::malformed(
                "E-RTMP command body without a command frame type, or the reverse",
            ));
        }
        let frame = fit_mask(
            self.frame_type.to_code(),
            EX_FRAME_TYPE_MASK,
            "VideoFrameType",
        )?;
        let nibble = fit_mask(self.header_nibble(), NIBBLE_MASK, "VideoPacketType")?;
        out.put(&[IS_EX_VIDEO_HEADER | (frame << EX_FRAME_TYPE_SHIFT) | nibble])?;
        write_mod_ex(
            &self.mod_ex,
            self.body_packet_type(),
            VideoPacketType::ModEx.to_code(),
            out,
        )?;
        match &self.body {
            ExVideoBody::Command(command) => out.put(&[command.to_code()]),
            ExVideoBody::Tracks(tracks) => {
                write_tracks(tracks, self.packet_type, self.packet_type.to_code(), out)
            }
        }
    }
}

impl<'a> Parse<'a> for ExVideoTag<'a> {
    type Error = RtmpError;

    fn parse(bytes: &'a [u8]) -> ExResult<Self> {
        let mut r = Reader::new(bytes);
        let first = r.u8("ExVideoTagHeader")?;
        if first & IS_EX_VIDEO_HEADER == 0 {
            return Err(RtmpError::malformed(
                "video body without IsExVideoHeader is not E-RTMP",
            ));
        }
        let frame_type = FrameType::from_code((first >> EX_FRAME_TYPE_SHIFT) & EX_FRAME_TYPE_MASK);
        let (mod_ex, packet_code) = read_mod_ex(
            &mut r,
            first & NIBBLE_MASK,
            VideoPacketType::ModEx.to_code(),
        )?;
        let mut packet_type = VideoPacketType::from_code(packet_code);
        let body = if packet_type != VideoPacketType::Metadata && frame_type == FrameType::VideoInfo
        {
            let command = VideoCommand::from_code(r.u8("VideoCommand")?);
            if r.remaining() > 0 {
                return Err(RtmpError::malformed(
                    "E-RTMP video command frame with a payload",
                ));
            }
            ExVideoBody::Command(command)
        } else if packet_type == VideoPacketType::Multitrack {
            let packed = r.u8("AvMultitrackType")?;
            let multitrack_type = AvMultitrackType::from_code(packed >> HIGH_NIBBLE_SHIFT);
            packet_type = VideoPacketType::from_code(packed & NIBBLE_MASK);
            if matches!(
                packet_type,
                VideoPacketType::Multitrack | VideoPacketType::ModEx
            ) {
                return Err(RtmpError::malformed(
                    "E-RTMP multitrack packet type is Multitrack or ModEx",
                ));
            }
            let shared = if multitrack_type == AvMultitrackType::ManyTracksManyCodecs {
                None
            } else {
                Some(r.fourcc("videoFourCc")?)
            };
            let tracks = read_tracks(&mut r, multitrack_type, shared)?
                .into_iter()
                .map(|raw| ExVideoTrack::from_raw(raw, packet_type))
                .collect::<ExResult<Vec<_>>>()?;
            ExVideoBody::Tracks(ExTracks::Multitrack {
                multitrack_type,
                tracks,
            })
        } else {
            let fourcc = r.fourcc("videoFourCc")?;
            let raw = RawTrack {
                fourcc,
                track_id: ExTrackId::DEFAULT,
                payload: r.rest(),
            };
            ExVideoBody::Tracks(ExTracks::Single(ExVideoTrack::from_raw(raw, packet_type)?))
        };
        Ok(Self {
            frame_type,
            packet_type,
            mod_ex,
            body,
        })
    }
}

impl Serialize for ExVideoTag<'_> {
    type Error = RtmpError;

    fn serialized_len(&self) -> usize {
        encoded_len(|counter| self.encode(counter))
    }

    fn serialize_into(&self, buf: &mut [u8]) -> ExResult<usize> {
        let mut counter = Counter(0);
        self.encode(&mut counter)?;
        encode_into(buf, counter.0, "ExVideoTag", |w| self.encode(w))
    }
}

// ── ExAudioTagHeader / ExAudioTagBody ───────────────────────────────────

/// One audio track of an E-RTMP message: its codec, track id and payload.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ExAudioTrack<'a> {
    /// `AudioFourCc`.
    pub fourcc: AudioFourCc,
    /// `audioTrackId`; [`ExTrackId::DEFAULT`] in a single-track message.
    pub track_id: ExTrackId,
    /// The `MultichannelConfig` body: set exactly for that packet type.
    pub multichannel: Option<MultichannelConfig>,
    /// The configuration record or coded frames (after the multichannel
    /// configuration, any bytes that follow it).
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub data: &'a [u8],
}

impl<'a> ExAudioTrack<'a> {
    /// Track 0 of `fourcc` carrying `data`.
    #[must_use]
    pub fn new(fourcc: AudioFourCc, data: &'a [u8]) -> Self {
        Self {
            fourcc,
            track_id: ExTrackId::DEFAULT,
            multichannel: None,
            data,
        }
    }

    /// This track with `track_id`.
    #[must_use]
    pub fn with_track_id(mut self, track_id: ExTrackId) -> Self {
        self.track_id = track_id;
        self
    }

    /// This track carrying a multichannel configuration.
    #[must_use]
    pub fn with_multichannel(mut self, multichannel: MultichannelConfig) -> Self {
        self.multichannel = Some(multichannel);
        self
    }

    fn from_raw(raw: RawTrack<'a>, packet_type: AudioPacketType) -> ExResult<Self> {
        let fourcc = AudioFourCc::from_bytes(raw.fourcc);
        let mut r = Reader::new(raw.payload);
        let multichannel = if packet_type == AudioPacketType::MultichannelConfig {
            Some(MultichannelConfig::read(&mut r)?)
        } else {
            None
        };
        Ok(Self {
            fourcc,
            track_id: raw.track_id,
            multichannel,
            data: r.rest(),
        })
    }
}

impl TrackPayload<AudioPacketType> for ExAudioTrack<'_> {
    fn fourcc_bytes(&self) -> [u8; FOURCC_LEN] {
        self.fourcc.to_bytes()
    }

    fn id(&self) -> ExTrackId {
        self.track_id
    }

    fn payload_len(&self, _packet_type: AudioPacketType) -> usize {
        self.multichannel
            .as_ref()
            .map_or(0, MultichannelConfig::wire_len)
            + self.data.len()
    }

    fn write_payload(&self, packet_type: AudioPacketType, out: &mut dyn Sink) -> ExResult<()> {
        match (&self.multichannel, packet_type) {
            (Some(config), AudioPacketType::MultichannelConfig) => config.write(out)?,
            (None, AudioPacketType::MultichannelConfig) | (Some(_), _) => {
                return Err(RtmpError::malformed(
                    "E-RTMP multichannel configuration and packet type disagree",
                ));
            }
            (None, _) => {}
        }
        out.put(self.data)
    }
}

impl core::fmt::Debug for ExAudioTrack<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ExAudioTrack")
            .field("fourcc", &self.fourcc)
            .field("track_id", &self.track_id)
            .field("multichannel", &self.multichannel)
            .field("data_len", &self.data.len())
            .finish()
    }
}

/// An E-RTMP audio message body: the `ExAudioTagHeader` and the
/// `ExAudioTagBody` ("Enhanced Audio").
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ExAudioTag<'a> {
    /// The packet type of the media, never `Multitrack` or `ModEx`.
    pub packet_type: AudioPacketType,
    /// The `ModEx` signals before the packet type, in wire order.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub mod_ex: Vec<ModEx<'a>>,
    /// The tracks.
    #[cfg_attr(feature = "serde", serde(borrow))]
    pub tracks: ExTracks<ExAudioTrack<'a>>,
}

impl<'a> ExAudioTag<'a> {
    /// A message of `packet_type` carrying `tracks`, with no `ModEx`.
    #[must_use]
    pub fn new(packet_type: AudioPacketType, tracks: ExTracks<ExAudioTrack<'a>>) -> Self {
        Self {
            packet_type,
            mod_ex: Vec::new(),
            tracks,
        }
    }

    /// A single-track message.
    #[must_use]
    pub fn single(packet_type: AudioPacketType, track: ExAudioTrack<'a>) -> Self {
        Self::new(packet_type, ExTracks::Single(track))
    }

    /// This message with `mod_ex` signals before its packet type.
    #[must_use]
    pub fn with_mod_ex(mut self, mod_ex: Vec<ModEx<'a>>) -> Self {
        self.mod_ex = mod_ex;
        self
    }

    /// Refuse a value that would parse back as another (see
    /// [`ExVideoTag`]'s check).
    fn require_canonical(&self) -> ExResult<()> {
        let tracks_canonical = self.tracks.iter().all(|track| {
            AudioFourCc::from_bytes(track.fourcc.to_bytes()) == track.fourcc
                && track
                    .multichannel
                    .as_ref()
                    .is_none_or(MultichannelConfig::is_canonical)
        });
        let multitrack_canonical = match self.tracks {
            ExTracks::Multitrack {
                multitrack_type, ..
            } => AvMultitrackType::from_code(multitrack_type.to_code()) == multitrack_type,
            ExTracks::Single(_) => true,
        };
        if tracks_canonical
            && multitrack_canonical
            && AudioPacketType::from_code(self.packet_type.to_code()) == self.packet_type
            && mod_ex_canonical(&self.mod_ex)
        {
            Ok(())
        } else {
            Err(RtmpError::malformed(
                "E-RTMP value spelled as reserved or unknown although the specification lists it",
            ))
        }
    }

    fn body_packet_type(&self) -> u8 {
        match self.tracks {
            ExTracks::Multitrack { .. } => AudioPacketType::Multitrack.to_code(),
            ExTracks::Single(_) => self.packet_type.to_code(),
        }
    }

    fn encode(&self, out: &mut dyn Sink) -> ExResult<()> {
        if matches!(
            self.packet_type,
            AudioPacketType::Multitrack | AudioPacketType::ModEx
        ) {
            return Err(RtmpError::malformed(
                "E-RTMP audio packet type is the body form, not the media",
            ));
        }
        self.require_canonical()?;
        let nibble = if self.mod_ex.is_empty() {
            self.body_packet_type()
        } else {
            AudioPacketType::ModEx.to_code()
        };
        out.put(&[pack_nibbles(
            SoundFormat::ExHeader.to_code(),
            nibble,
            "AudioPacketType",
        )?])?;
        write_mod_ex(
            &self.mod_ex,
            self.body_packet_type(),
            AudioPacketType::ModEx.to_code(),
            out,
        )?;
        write_tracks(
            &self.tracks,
            self.packet_type,
            self.packet_type.to_code(),
            out,
        )
    }
}

impl<'a> Parse<'a> for ExAudioTag<'a> {
    type Error = RtmpError;

    fn parse(bytes: &'a [u8]) -> ExResult<Self> {
        let mut r = Reader::new(bytes);
        let first = r.u8("ExAudioTagHeader")?;
        if SoundFormat::from_code(first >> SOUND_FORMAT_SHIFT) != SoundFormat::ExHeader {
            return Err(RtmpError::malformed(
                "audio body without SoundFormat ExHeader is not E-RTMP",
            ));
        }
        let (mod_ex, packet_code) = read_mod_ex(
            &mut r,
            first & NIBBLE_MASK,
            AudioPacketType::ModEx.to_code(),
        )?;
        let mut packet_type = AudioPacketType::from_code(packet_code);
        let tracks = if packet_type == AudioPacketType::Multitrack {
            let packed = r.u8("AvMultitrackType")?;
            let multitrack_type = AvMultitrackType::from_code(packed >> HIGH_NIBBLE_SHIFT);
            packet_type = AudioPacketType::from_code(packed & NIBBLE_MASK);
            if matches!(
                packet_type,
                AudioPacketType::Multitrack | AudioPacketType::ModEx
            ) {
                return Err(RtmpError::malformed(
                    "E-RTMP multitrack packet type is Multitrack or ModEx",
                ));
            }
            let shared = if multitrack_type == AvMultitrackType::ManyTracksManyCodecs {
                None
            } else {
                Some(r.fourcc("audioFourCc")?)
            };
            let tracks = read_tracks(&mut r, multitrack_type, shared)?
                .into_iter()
                .map(|raw| ExAudioTrack::from_raw(raw, packet_type))
                .collect::<ExResult<Vec<_>>>()?;
            ExTracks::Multitrack {
                multitrack_type,
                tracks,
            }
        } else {
            let fourcc = r.fourcc("audioFourCc")?;
            let raw = RawTrack {
                fourcc,
                track_id: ExTrackId::DEFAULT,
                payload: r.rest(),
            };
            ExTracks::Single(ExAudioTrack::from_raw(raw, packet_type)?)
        };
        Ok(Self {
            packet_type,
            mod_ex,
            tracks,
        })
    }
}

impl Serialize for ExAudioTag<'_> {
    type Error = RtmpError;

    fn serialized_len(&self) -> usize {
        encoded_len(|counter| self.encode(counter))
    }

    fn serialize_into(&self, buf: &mut [u8]) -> ExResult<usize> {
        let mut counter = Counter(0);
        self.encode(&mut counter)?;
        encode_into(buf, counter.0, "ExAudioTag", |w| self.encode(w))
    }
}

// ── Legacy or enhanced ──────────────────────────────────────────────────

/// A video message body in either layout: the legacy Annex E
/// `VideoTagHeader` or the E-RTMP `ExVideoTagHeader`, chosen by
/// `IsExVideoHeader`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum VideoTag<'a> {
    /// `IsExVideoHeader` clear: [`VideoTagHeader`].
    #[cfg_attr(feature = "serde", serde(borrow))]
    Legacy(VideoTagHeader<'a>),
    /// `IsExVideoHeader` set: [`ExVideoTag`].
    #[cfg_attr(feature = "serde", serde(borrow))]
    Enhanced(ExVideoTag<'a>),
}

impl VideoTag<'_> {
    /// The specification token for the layout.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Legacy(_) => "VideoTagHeader",
            Self::Enhanced(_) => "ExVideoTagHeader",
        }
    }
}

broadcast_core::impl_spec_display!(VideoTag<'_>);

impl<'a> Parse<'a> for VideoTag<'a> {
    type Error = RtmpError;

    fn parse(bytes: &'a [u8]) -> ExResult<Self> {
        match bytes.first() {
            Some(first) if first & IS_EX_VIDEO_HEADER != 0 => {
                ExVideoTag::parse(bytes).map(Self::Enhanced)
            }
            _ => VideoTagHeader::parse(bytes).map(Self::Legacy),
        }
    }
}

impl Serialize for VideoTag<'_> {
    type Error = RtmpError;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Legacy(header) => header.serialized_len(),
            Self::Enhanced(tag) => tag.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> ExResult<usize> {
        match self {
            Self::Legacy(header) => {
                if header.frame_type.to_code() & (IS_EX_VIDEO_HEADER >> EX_FRAME_TYPE_SHIFT) != 0 {
                    return Err(RtmpError::malformed(
                        "legacy FrameType that sets IsExVideoHeader",
                    ));
                }
                header.serialize_into(buf)
            }
            Self::Enhanced(tag) => tag.serialize_into(buf),
        }
    }
}

/// An audio message body in either layout: the legacy Annex E
/// `AudioTagHeader`, the E-RTMP `ExAudioTagHeader` (`SoundFormat` 9), or the
/// empty silence message ("Enhanced Audio", `AudioPacketType`).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum AudioTag<'a> {
    /// An empty audio message: a period of silence.
    Silence,
    /// A `SoundFormat` other than `ExHeader`: [`AudioTagHeader`].
    #[cfg_attr(feature = "serde", serde(borrow))]
    Legacy(AudioTagHeader<'a>),
    /// `SoundFormat` `ExHeader`: [`ExAudioTag`].
    #[cfg_attr(feature = "serde", serde(borrow))]
    Enhanced(ExAudioTag<'a>),
}

impl AudioTag<'_> {
    /// The specification token for the layout.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Silence => "silence",
            Self::Legacy(_) => "AudioTagHeader",
            Self::Enhanced(_) => "ExAudioTagHeader",
        }
    }
}

broadcast_core::impl_spec_display!(AudioTag<'_>);

impl<'a> Parse<'a> for AudioTag<'a> {
    type Error = RtmpError;

    fn parse(bytes: &'a [u8]) -> ExResult<Self> {
        match bytes.first() {
            None => Ok(Self::Silence),
            Some(first)
                if SoundFormat::from_code(first >> SOUND_FORMAT_SHIFT) == SoundFormat::ExHeader =>
            {
                ExAudioTag::parse(bytes).map(Self::Enhanced)
            }
            Some(_) => AudioTagHeader::parse(bytes).map(Self::Legacy),
        }
    }
}

impl Serialize for AudioTag<'_> {
    type Error = RtmpError;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Silence => 0,
            Self::Legacy(header) => header.serialized_len(),
            Self::Enhanced(tag) => tag.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> ExResult<usize> {
        match self {
            Self::Silence => Ok(0),
            Self::Legacy(header) => {
                if header.sound_format == SoundFormat::ExHeader {
                    return Err(RtmpError::malformed(
                        "legacy AudioTagHeader with SoundFormat ExHeader",
                    ));
                }
                header.serialize_into(buf)
            }
            Self::Enhanced(tag) => tag.serialize_into(buf),
        }
    }
}

// ── colorInfo (section "Metadata Frame") ────────────────────────────────

/// The name of the one defined metadata pair ("Metadata Frame").
pub const COLOR_INFO: &str = "colorInfo";

/// The `colorInfo` object of a `Metadata` video packet ("Metadata Frame"),
/// each property as the stream stated it.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ColorInfo {
    /// `colorConfig.bitDepth`.
    pub bit_depth: Option<f64>,
    /// `colorConfig.colorPrimaries` (ITU-T H.273 index).
    pub color_primaries: Option<f64>,
    /// `colorConfig.transferCharacteristics` (ITU-T H.273 index).
    pub transfer_characteristics: Option<f64>,
    /// `colorConfig.matrixCoefficients` (ITU-T H.273 index).
    pub matrix_coefficients: Option<f64>,
    /// `hdrCll.maxFall` in cd/m².
    pub max_fall: Option<f64>,
    /// `hdrCll.maxCLL` in cd/m².
    pub max_cll: Option<f64>,
    /// `hdrMdcv` primaries, white point and luminance, by property name.
    pub mdcv: Vec<(String, f64)>,
}

impl ColorInfo {
    /// The `colorInfo` a metadata packet's values carry, when the sequence
    /// holds the `colorInfo` name followed by an object.
    #[must_use]
    pub fn from_values(values: &[Amf0Value]) -> Option<Self> {
        let position = values
            .iter()
            .position(|v| matches!(v, Amf0Value::String(name) if name == COLOR_INFO))?;
        let object = object_pairs(values.get(position + 1)?)?;
        let config = find(object, "colorConfig").and_then(object_pairs);
        let cll = find(object, "hdrCll").and_then(object_pairs);
        let mdcv = find(object, "hdrMdcv")
            .and_then(object_pairs)
            .map(|pairs| {
                pairs
                    .iter()
                    .filter_map(|(key, value)| number(value).map(|n| (key.clone(), n)))
                    .collect()
            })
            .unwrap_or_default();
        let field = |pairs: Option<&[(String, Amf0Value)]>, name: &str| {
            pairs.and_then(|p| find(p, name)).and_then(number)
        };
        Some(Self {
            bit_depth: field(config, "bitDepth"),
            color_primaries: field(config, "colorPrimaries"),
            transfer_characteristics: field(config, "transferCharacteristics"),
            matrix_coefficients: field(config, "matrixCoefficients"),
            max_fall: field(cll, "maxFall"),
            max_cll: field(cll, "maxCLL"),
            mdcv,
        })
    }
}

impl ColorInfo {
    /// The `colorInfo` name and object this value writes.
    #[must_use]
    pub fn to_values(&self) -> Vec<Amf0Value> {
        let numbers = |fields: &[(&str, Option<f64>)]| {
            fields
                .iter()
                .filter_map(|(name, value)| {
                    value.map(|v| (String::from(*name), Amf0Value::Number(v)))
                })
                .collect::<Vec<_>>()
        };
        let config = numbers(&[
            ("bitDepth", self.bit_depth),
            ("colorPrimaries", self.color_primaries),
            ("transferCharacteristics", self.transfer_characteristics),
            ("matrixCoefficients", self.matrix_coefficients),
        ]);
        let cll = numbers(&[("maxFall", self.max_fall), ("maxCLL", self.max_cll)]);
        let mdcv: Vec<_> = self
            .mdcv
            .iter()
            .map(|(name, value)| (name.clone(), Amf0Value::Number(*value)))
            .collect();
        let mut object = Vec::new();
        for (name, pairs) in [("colorConfig", config), ("hdrCll", cll), ("hdrMdcv", mdcv)] {
            if !pairs.is_empty() {
                object.push((String::from(name), Amf0Value::Object(pairs)));
            }
        }
        alloc::vec![
            Amf0Value::String(String::from(COLOR_INFO)),
            Amf0Value::Object(object),
        ]
    }
}

fn object_pairs(value: &Amf0Value) -> Option<&[(String, Amf0Value)]> {
    match value {
        Amf0Value::Object(pairs) | Amf0Value::EcmaArray(pairs) => Some(pairs),
        _ => None,
    }
}

fn find<'v>(pairs: &'v [(String, Amf0Value)], name: &str) -> Option<&'v Amf0Value> {
    pairs.iter().find(|(key, _)| key == name).map(|(_, v)| v)
}

fn number(value: &Amf0Value) -> Option<f64> {
    match value {
        Amf0Value::Number(n) => Some(*n),
        _ => None,
    }
}

#[cfg(test)]
#[path = "enhanced_tests.rs"]
mod tests;
