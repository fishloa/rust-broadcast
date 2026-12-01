//! The 3GPP2 speech sample entries and their decoder-specific boxes — 3GPP2
//! C.S0050-B v1.0 §8.4.3 to §8.4.8.
//!
//! Transcription: `private/specs-verified/3gpp2/isobmff/c-s0050-file-format.md`
//! (Tables 8-3 to 8-22, each table checked against the rendered pages of
//! `private/specs/mp4-registered/3gpp2/c_s0050-b_v1.0_070521_file_format_multimedia.pdf`).
//!
//! | Entry | Decoder box | Codec | Clause |
//! |-------|-------------|-------|--------|
//! | `sevc` | `devc` | EVRC | §8.4.3 |
//! | `secb` | `decb` | EVRC-B | §8.4.4 |
//! | `secw` | `decw` | EVRC-WB | §8.4.5 |
//! | `sqcp` | `dqcp` | 13K (QCELP) | §8.4.6 |
//! | `ssmv` | `dsmv` | SMV | §8.4.7 |
//! | `svmr` | `dvmr` | VMR-WB | §8.4.8 |
//!
//! Every entry has the `AudioSampleEntry` fixed layout, read and written by the
//! crate's shared audio-entry helpers; every reserved field is carried as read.
//! The tables print 2 for the `Reserved_2` in the channel-count position, while
//! GPAC writes 1 there (`fixtures/mp4/3gpp2/`), so no reserved value is
//! checked. The decoder box is a plain box (no version or flags); a child that
//! does not parse as one is kept opaque, and bytes past the structure are kept
//! verbatim.

use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::wire::{read_u8, read_u16, take};
use broadcast_core::{Parse, Serialize};

use crate::box_support::{OpaqueBox, put};
use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, box_len, write_box_header};
use crate::error::{Error, Result};
use crate::init_segment::{
    AUDIO_SAMPLE_ENTRY_RESERVED_LEN, AudioSampleEntryFields, parse_audio_sample_entry,
    serialize_audio_sample_entry,
};
use crate::quicktime::QuickTimeSound;
use crate::sample_entries::SAMPLE_ENTRY_RESERVED_LEN;

/// `sevc`: EVRC sample entry (§8.4.3.1).
pub const SEVC: [u8; BOX_TYPE_SIZE] = *b"sevc";
/// `secb`: EVRC-B sample entry (§8.4.4.1).
pub const SECB: [u8; BOX_TYPE_SIZE] = *b"secb";
/// `secw`: EVRC-WB sample entry (§8.4.5.1).
pub const SECW: [u8; BOX_TYPE_SIZE] = *b"secw";
/// `sqcp`: 13K (QCELP) sample entry (§8.4.6.1).
pub const SQCP: [u8; BOX_TYPE_SIZE] = *b"sqcp";
/// `ssmv`: SMV sample entry (§8.4.7.1).
pub const SSMV: [u8; BOX_TYPE_SIZE] = *b"ssmv";
/// `svmr`: VMR-WB sample entry (§8.4.8.1).
pub const SVMR: [u8; BOX_TYPE_SIZE] = *b"svmr";
/// `devc`: EVRC decoder-specific box (§8.4.3.2).
pub const DEVC: [u8; BOX_TYPE_SIZE] = *b"devc";
/// `decb`: EVRC-B decoder-specific box (§8.4.4.2).
pub const DECB: [u8; BOX_TYPE_SIZE] = *b"decb";
/// `decw`: EVRC-WB decoder-specific box (§8.4.5.2).
pub const DECW: [u8; BOX_TYPE_SIZE] = *b"decw";
/// `dqcp`: 13K decoder-specific box (§8.4.6.2).
pub const DQCP: [u8; BOX_TYPE_SIZE] = *b"dqcp";
/// `dsmv`: SMV decoder-specific box (§8.4.7.2).
pub const DSMV: [u8; BOX_TYPE_SIZE] = *b"dsmv";
/// `dvmr`: VMR-WB decoder-specific box (§8.4.8.2).
pub const DVMR: [u8; BOX_TYPE_SIZE] = *b"dvmr";

/// The value the tables give the `Reserved_2` in the channel-count position.
pub const TABLE_RESERVED_CHANNEL_COUNT: u16 = 2;
/// The value the tables give the `Reserved_2` in the sample-size position.
pub const TABLE_RESERVED_SAMPLE_SIZE: u16 = 16;
/// `data_reference_index` naming the file itself.
const DATA_REFERENCE_INDEX_SELF: u16 = 1;
/// `TimeScale` sits in the high half of the 32-bit field the shared audio
/// helper reads; the trailing `Reserved_2` is the low half.
const TIME_SCALE_SHIFT: u32 = u16::BITS;
/// The low half of that field.
const RESERVED_AFTER_TIME_SCALE_MASK: u32 = 0xFFFF;

/// `media_sampling_frequency` value for 16 kHz media (Table 8-21 semantics).
const SAMPLING_16_KHZ: u8 = 0x00;
/// `media_sampling_frequency` value for 8 kHz media.
const SAMPLING_8_KHZ: u8 = 0xFF;

/// `mode_set` bit positions (Table 8-22).
const MODE_0_BIT: u32 = 0;
const MODE_1_BIT: u32 = 1;
const MODE_2_BIT: u32 = 2;
const MODE_3_BIT: u32 = 3;
const MODE_4_BIT: u32 = 4;
const MODE_2_MAX_HR_BIT: u32 = 5;
const MODE_4_MAX_HR_BIT: u32 = 6;

/// Bytes of the common decoder structure: `vendor`, `decoder_version`,
/// `frames_per_sample`.
const SPEECH_DEC_SPEC_LEN: usize = BOX_TYPE_SIZE + 1 + 1;
/// Bytes of `VMRDecSpecStruc`: the common fields plus `mode_set` and
/// `media_sampling_frequency`.
const VMR_DEC_SPEC_LEN: usize = SPEECH_DEC_SPEC_LEN + core::mem::size_of::<u16>() + 1;

/// The codec a 3GPP2 speech entry carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SpeechCodec {
    /// EVRC (`sevc`/`devc`).
    Evrc,
    /// EVRC-B (`secb`/`decb`).
    EvrcB,
    /// EVRC-WB (`secw`/`decw`).
    EvrcWb,
    /// 13K, QCELP (`sqcp`/`dqcp`).
    Qcelp13k,
    /// SMV (`ssmv`/`dsmv`).
    Smv,
    /// VMR-WB (`svmr`/`dvmr`).
    VmrWb,
}

impl SpeechCodec {
    /// Every codec, in clause order.
    pub const ALL: [Self; 6] = [
        Self::Evrc,
        Self::EvrcB,
        Self::EvrcWb,
        Self::Qcelp13k,
        Self::Smv,
        Self::VmrWb,
    ];

    /// The codec whose sample entry has four-CC `fourcc`.
    #[must_use]
    pub fn from_entry_fourcc(fourcc: [u8; BOX_TYPE_SIZE]) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.entry_fourcc() == fourcc)
    }

    /// The codec whose decoder-specific box has four-CC `fourcc`.
    #[must_use]
    pub fn from_decoder_fourcc(fourcc: [u8; BOX_TYPE_SIZE]) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.decoder_fourcc() == fourcc)
    }

    /// The sample entry's four-CC.
    #[must_use]
    pub const fn entry_fourcc(self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Evrc => SEVC,
            Self::EvrcB => SECB,
            Self::EvrcWb => SECW,
            Self::Qcelp13k => SQCP,
            Self::Smv => SSMV,
            Self::VmrWb => SVMR,
        }
    }

    /// The decoder-specific box's four-CC.
    #[must_use]
    pub const fn decoder_fourcc(self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Evrc => DEVC,
            Self::EvrcB => DECB,
            Self::EvrcWb => DECW,
            Self::Qcelp13k => DQCP,
            Self::Smv => DSMV,
            Self::VmrWb => DVMR,
        }
    }

    /// The codec's name as the specification writes it.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Evrc => "EVRC",
            Self::EvrcB => "EVRC-B",
            Self::EvrcWb => "EVRC-WB",
            Self::Qcelp13k => "13K",
            Self::Smv => "SMV",
            Self::VmrWb => "VMR-WB",
        }
    }
}

broadcast_core::impl_spec_display!(SpeechCodec);

/// `EVRCDecSpecStruc`, `EVRCBDecSpecStruc`, `EVRCWBDecSpecStruc`,
/// `QCELPDecSpecStruc` and `SMVDecSpecStruc` (Tables 8-5, 8-8, 8-11, 8-14,
/// 8-18), which share one layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SpeechDecSpecStruc {
    vendor: [u8; BOX_TYPE_SIZE],
    decoder_version: u8,
    frames_per_sample: u8,
}

impl SpeechDecSpecStruc {
    /// A structure for `vendor`'s decoder version `decoder_version` with
    /// `frames_per_sample` frames per sample.
    #[must_use]
    pub const fn new(
        vendor: [u8; BOX_TYPE_SIZE],
        decoder_version: u8,
        frames_per_sample: u8,
    ) -> Self {
        Self {
            vendor,
            decoder_version,
            frames_per_sample,
        }
    }

    /// `vendor`: the codec manufacturer's four-character code.
    #[must_use]
    pub const fn vendor(&self) -> [u8; BOX_TYPE_SIZE] {
        self.vendor
    }

    /// `decoder_version`.
    #[must_use]
    pub const fn decoder_version(&self) -> u8 {
        self.decoder_version
    }

    /// `frames_per_sample`: codec frames in one sample.
    #[must_use]
    pub const fn frames_per_sample(&self) -> u8 {
        self.frames_per_sample
    }

    fn read(bytes: &[u8], c: &mut usize) -> Result<Self> {
        let what = "3GPP2 DecSpecStruc";
        let mut vendor = [0u8; BOX_TYPE_SIZE];
        vendor.copy_from_slice(take(bytes, c, BOX_TYPE_SIZE, what)?);
        Ok(Self {
            vendor,
            decoder_version: read_u8(bytes, c, what)?,
            frames_per_sample: read_u8(bytes, c, what)?,
        })
    }

    fn write(&self, buf: &mut [u8], c: &mut usize) {
        put(buf, c, &self.vendor);
        put(buf, c, &[self.decoder_version, self.frames_per_sample]);
    }
}

/// One VMR-WB operating mode a `mode_set` bit names (Table 8-22).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum VmrWbMode {
    /// B0: VMR-WB mode 0.
    Mode0,
    /// B1: VMR-WB mode 1.
    Mode1,
    /// B2: VMR-WB mode 2.
    Mode2,
    /// B3: VMR-WB mode 3 (AMR-WB interoperable mode).
    Mode3,
    /// B4: VMR-WB mode 4.
    Mode4,
    /// B5: VMR-WB mode 2 with maximum half-rate.
    Mode2MaxHalfRate,
    /// B6: VMR-WB mode 4 with maximum half-rate.
    Mode4MaxHalfRate,
}

impl VmrWbMode {
    /// Every mode, in bit order.
    pub const ALL: [Self; 7] = [
        Self::Mode0,
        Self::Mode1,
        Self::Mode2,
        Self::Mode3,
        Self::Mode4,
        Self::Mode2MaxHalfRate,
        Self::Mode4MaxHalfRate,
    ];

    /// The mode's bit position in `mode_set` (B0 is the least significant).
    #[must_use]
    pub const fn bit(self) -> u32 {
        match self {
            Self::Mode0 => MODE_0_BIT,
            Self::Mode1 => MODE_1_BIT,
            Self::Mode2 => MODE_2_BIT,
            Self::Mode3 => MODE_3_BIT,
            Self::Mode4 => MODE_4_BIT,
            Self::Mode2MaxHalfRate => MODE_2_MAX_HR_BIT,
            Self::Mode4MaxHalfRate => MODE_4_MAX_HR_BIT,
        }
    }

    /// The mode's name as Table 8-22 writes it.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Mode0 => "VMR-WB Mode 0",
            Self::Mode1 => "VMR-WB Mode 1",
            Self::Mode2 => "VMR-WB Mode 2",
            Self::Mode3 => "VMR-WB Mode 3 (AMR-WB interoperable mode)",
            Self::Mode4 => "VMR-WB Mode 4",
            Self::Mode2MaxHalfRate => "VMR-WB Mode 2 with maximum half-rate",
            Self::Mode4MaxHalfRate => "VMR-WB Mode 4 with maximum half-rate",
        }
    }
}

broadcast_core::impl_spec_display!(VmrWbMode);

/// `media_sampling_frequency` (Table 8-21 semantics).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum VmrSamplingFrequency {
    /// `0x00`: the original media was sampled at 16 kHz (wideband).
    Wideband16kHz,
    /// `0xFF`: the original media was sampled at 8 kHz (narrowband).
    Narrowband8kHz,
    /// Any other value, carried as read.
    Reserved(u8),
}

impl VmrSamplingFrequency {
    /// The frequency a `media_sampling_frequency` value names.
    #[must_use]
    pub const fn from_code(code: u8) -> Self {
        match code {
            SAMPLING_16_KHZ => Self::Wideband16kHz,
            SAMPLING_8_KHZ => Self::Narrowband8kHz,
            other => Self::Reserved(other),
        }
    }

    /// The `media_sampling_frequency` value.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Wideband16kHz => SAMPLING_16_KHZ,
            Self::Narrowband8kHz => SAMPLING_8_KHZ,
            Self::Reserved(code) => code,
        }
    }

    /// The value's label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Wideband16kHz => "16 kHz",
            Self::Narrowband8kHz => "8 kHz",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(VmrSamplingFrequency, Reserved);

/// `VMRDecSpecStruc` (Table 8-21).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VmrDecSpecStruc {
    vendor: [u8; BOX_TYPE_SIZE],
    decoder_version: u8,
    mode_set: u16,
    media_sampling_frequency: u8,
    frames_per_sample: u8,
}

impl VmrDecSpecStruc {
    /// A structure with every field given.
    #[must_use]
    pub const fn new(
        vendor: [u8; BOX_TYPE_SIZE],
        decoder_version: u8,
        mode_set: u16,
        media_sampling_frequency: VmrSamplingFrequency,
        frames_per_sample: u8,
    ) -> Self {
        Self {
            vendor,
            decoder_version,
            mode_set,
            media_sampling_frequency: media_sampling_frequency.code(),
            frames_per_sample,
        }
    }

    /// `vendor`.
    #[must_use]
    pub const fn vendor(&self) -> [u8; BOX_TYPE_SIZE] {
        self.vendor
    }

    /// `decoder_version`.
    #[must_use]
    pub const fn decoder_version(&self) -> u8 {
        self.decoder_version
    }

    /// `mode_set` as written, reserved bits B7 to B15 included.
    #[must_use]
    pub const fn mode_set(&self) -> u16 {
        self.mode_set
    }

    /// Whether `mode_set` signals `mode`.
    #[must_use]
    pub const fn has_mode(&self, mode: VmrWbMode) -> bool {
        self.mode_set >> mode.bit() & 1 != 0
    }

    /// The modes `mode_set` signals, in bit order.
    #[must_use]
    pub fn modes(&self) -> Vec<VmrWbMode> {
        VmrWbMode::ALL
            .into_iter()
            .filter(|mode| self.has_mode(*mode))
            .collect()
    }

    /// `media_sampling_frequency`.
    #[must_use]
    pub const fn media_sampling_frequency(&self) -> VmrSamplingFrequency {
        VmrSamplingFrequency::from_code(self.media_sampling_frequency)
    }

    /// `frames_per_sample`.
    #[must_use]
    pub const fn frames_per_sample(&self) -> u8 {
        self.frames_per_sample
    }

    fn read(bytes: &[u8], c: &mut usize) -> Result<Self> {
        let what = "VMRDecSpecStruc";
        let mut vendor = [0u8; BOX_TYPE_SIZE];
        vendor.copy_from_slice(take(bytes, c, BOX_TYPE_SIZE, what)?);
        Ok(Self {
            vendor,
            decoder_version: read_u8(bytes, c, what)?,
            mode_set: read_u16(bytes, c, what)?,
            media_sampling_frequency: read_u8(bytes, c, what)?,
            frames_per_sample: read_u8(bytes, c, what)?,
        })
    }

    fn write(&self, buf: &mut [u8], c: &mut usize) {
        put(buf, c, &self.vendor);
        put(buf, c, &[self.decoder_version]);
        put(buf, c, &self.mode_set.to_be_bytes());
        put(
            buf,
            c,
            &[self.media_sampling_frequency, self.frames_per_sample],
        );
    }
}

/// The `DecSpecificInfo` a decoder-specific box holds: the VMR-WB structure for
/// `dvmr`, the common one for every other box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum DecSpecificInfo {
    /// The structure shared by EVRC, EVRC-B, EVRC-WB, 13K and SMV.
    Speech(SpeechDecSpecStruc),
    /// `VMRDecSpecStruc`.
    Vmr(VmrDecSpecStruc),
}

impl DecSpecificInfo {
    /// The structure's name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Speech(_) => "DecSpecStruc",
            Self::Vmr(_) => "VMRDecSpecStruc",
        }
    }

    /// `vendor`.
    #[must_use]
    pub const fn vendor(&self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Speech(s) => s.vendor,
            Self::Vmr(v) => v.vendor,
        }
    }

    /// `decoder_version`.
    #[must_use]
    pub const fn decoder_version(&self) -> u8 {
        match self {
            Self::Speech(s) => s.decoder_version,
            Self::Vmr(v) => v.decoder_version,
        }
    }

    /// `frames_per_sample`.
    #[must_use]
    pub const fn frames_per_sample(&self) -> u8 {
        match self {
            Self::Speech(s) => s.frames_per_sample,
            Self::Vmr(v) => v.frames_per_sample,
        }
    }

    const fn len(&self) -> usize {
        match self {
            Self::Speech(_) => SPEECH_DEC_SPEC_LEN,
            Self::Vmr(_) => VMR_DEC_SPEC_LEN,
        }
    }

    fn write(&self, buf: &mut [u8], c: &mut usize) {
        match self {
            Self::Speech(s) => s.write(buf, c),
            Self::Vmr(v) => v.write(buf, c),
        }
    }
}

broadcast_core::impl_spec_display!(DecSpecificInfo);

/// A 3GPP2 decoder-specific box (`devc`, `decb`, `decw`, `dqcp`, `dsmv`,
/// `dvmr`): Tables 8-4, 8-7, 8-10, 8-13, 8-17, 8-20.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SpeechSpecificBox {
    codec: SpeechCodec,
    info: DecSpecificInfo,
    trailing: Vec<u8>,
}

impl SpeechSpecificBox {
    /// The box for `codec` holding `info`.
    ///
    /// # Errors
    /// `info` is the VMR-WB structure for a codec other than VMR-WB, or the
    /// other way round.
    pub fn new(codec: SpeechCodec, info: DecSpecificInfo) -> Result<Self> {
        if matches!(codec, SpeechCodec::VmrWb) != matches!(info, DecSpecificInfo::Vmr(_)) {
            return Err(Error::InvalidInput(
                "VMRDecSpecStruc belongs to dvmr and to no other 3GPP2 decoder box",
            ));
        }
        Ok(Self {
            codec,
            info,
            trailing: Vec::new(),
        })
    }

    /// The codec the box's four-CC names.
    #[must_use]
    pub const fn codec(&self) -> SpeechCodec {
        self.codec
    }

    /// `DecSpecificInfo`.
    #[must_use]
    pub const fn info(&self) -> &DecSpecificInfo {
        &self.info
    }

    /// Bytes after the structure, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse the body (after the box header) of the box for `codec`.
    pub fn parse_body(codec: SpeechCodec, body: &[u8]) -> Result<Self> {
        let mut c = 0usize;
        let info = match codec {
            SpeechCodec::VmrWb => DecSpecificInfo::Vmr(VmrDecSpecStruc::read(body, &mut c)?),
            _ => DecSpecificInfo::Speech(SpeechDecSpecStruc::read(body, &mut c)?),
        };
        Ok(Self {
            codec,
            info,
            trailing: body.get(c..).unwrap_or_default().to_vec(),
        })
    }
}

impl<'a> Parse<'a> for SpeechSpecificBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (item, _) = crate::box_types::parse_box(bytes)?;
        let codec =
            SpeechCodec::from_decoder_fourcc(item.four_cc()).ok_or(Error::UnexpectedBox {
                expected: "a 3GPP2 decoder-specific box",
            })?;
        Self::parse_body(codec, item.payload())
    }
}

impl Serialize for SpeechSpecificBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.info.len() + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SpeechSpecificBox")?;
        let mut c = write_box_header(buf, &self.codec.decoder_fourcc(), need)?;
        self.info.write(buf, &mut c);
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

/// A child box of a 3GPP2 speech entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SpeechEntryChild {
    /// The entry codec's decoder-specific box.
    Specific(SpeechSpecificBox),
    /// Any other box, or a decoder box this crate could not type, kept as
    /// read.
    Other(OpaqueBox),
}

impl SpeechEntryChild {
    fn from_opaque(codec: SpeechCodec, child: OpaqueBox) -> Self {
        if child.to_end || child.largesize || child.box_type != codec.decoder_fourcc() {
            return Self::Other(child);
        }
        match SpeechSpecificBox::parse_body(codec, &child.data) {
            Ok(specific) => Self::Specific(specific),
            Err(_) => Self::Other(child),
        }
    }

    /// The child's role.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Specific(_) => "decoder-specific box",
            Self::Other(_) => "other box",
        }
    }

    fn serialized_len(&self) -> usize {
        match self {
            Self::Specific(specific) => specific.serialized_len(),
            Self::Other(other) => other.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Specific(specific) => specific.serialize_into(buf),
            Self::Other(other) => other.serialize_into(buf),
        }
    }
}

broadcast_core::impl_spec_display!(SpeechEntryChild);

/// A 3GPP2 speech sample entry (`sevc`, `secb`, `secw`, `sqcp`, `ssmv`,
/// `svmr`): Tables 8-3, 8-6, 8-9, 8-12, 8-16, 8-19.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SpeechSampleEntry {
    codec: SpeechCodec,
    reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    entry_version: u16,
    reserved_1: [u8; AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
    data_reference_index: u16,
    channelcount: u16,
    samplesize: u16,
    reserved_4: [u8; core::mem::size_of::<u32>()],
    time_scale_field: u32,
    quicktime: Option<QuickTimeSound>,
    children: Vec<SpeechEntryChild>,
    trailing: Vec<u8>,
}

impl SpeechSampleEntry {
    /// An entry for `specific`'s codec with the table's reserved values,
    /// `data_reference_index` 1 and `TimeScale` `time_scale`, holding
    /// `specific` as its one child.
    #[must_use]
    pub fn new(specific: SpeechSpecificBox, time_scale: u16) -> Self {
        Self {
            codec: specific.codec,
            reserved: [0; SAMPLE_ENTRY_RESERVED_LEN],
            entry_version: 0,
            reserved_1: [0; AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: DATA_REFERENCE_INDEX_SELF,
            channelcount: TABLE_RESERVED_CHANNEL_COUNT,
            samplesize: TABLE_RESERVED_SAMPLE_SIZE,
            reserved_4: [0; core::mem::size_of::<u32>()],
            time_scale_field: u32::from(time_scale) << TIME_SCALE_SHIFT,
            quicktime: None,
            children: alloc::vec![SpeechEntryChild::Specific(specific)],
            trailing: Vec::new(),
        }
    }

    /// The codec the entry's four-CC names.
    #[must_use]
    pub const fn codec(&self) -> SpeechCodec {
        self.codec
    }

    /// `Data-reference-index`.
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// The `Reserved_2` in the channel-count position, as written.
    #[must_use]
    pub const fn channelcount(&self) -> u16 {
        self.channelcount
    }

    /// The `Reserved_2` in the sample-size position, as written.
    #[must_use]
    pub const fn samplesize(&self) -> u16 {
        self.samplesize
    }

    /// `TimeScale`, copied from the media header.
    #[must_use]
    pub const fn time_scale(&self) -> u16 {
        (self.time_scale_field >> TIME_SCALE_SHIFT) as u16
    }

    /// The `Reserved_2` after `TimeScale`, as written.
    #[must_use]
    pub const fn reserved_after_time_scale(&self) -> u16 {
        (self.time_scale_field & RESERVED_AFTER_TIME_SCALE_MASK) as u16
    }

    /// The entry's children in wire order.
    #[must_use]
    pub fn children(&self) -> &[SpeechEntryChild] {
        &self.children
    }

    /// Bytes after the last complete child, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// The decoder-specific box, when the entry carries one that parses.
    #[must_use]
    pub fn specific_box(&self) -> Option<&SpeechSpecificBox> {
        self.children.iter().find_map(|child| match child {
            SpeechEntryChild::Specific(specific) => Some(specific),
            SpeechEntryChild::Other(_) => None,
        })
    }

    /// Parse a whole entry, box header included. Only the fixed part can fail;
    /// a child that does not parse is kept as [`SpeechEntryChild::Other`].
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let header = crate::box_types::BoxHeader::parse(bytes)?;
        let codec =
            SpeechCodec::from_entry_fourcc(header.box_type.0).ok_or(Error::UnexpectedBox {
                expected: "a 3GPP2 speech sample entry",
            })?;
        let entry = parse_audio_sample_entry(bytes, "3GPP2 speech sample entry")?;
        let children = entry
            .config_boxes
            .into_iter()
            .map(|child| SpeechEntryChild::from_opaque(codec, child))
            .collect();
        Ok(Self {
            codec,
            reserved: entry.reserved,
            entry_version: entry.entry_version,
            reserved_1: entry.reserved_1,
            data_reference_index: entry.data_reference_index,
            channelcount: entry.channelcount,
            samplesize: entry.samplesize,
            reserved_4: entry.compression_id_and_packet_size,
            time_scale_field: entry.samplerate,
            quicktime: entry.quicktime,
            children,
            trailing: entry.trailing,
        })
    }

    fn region_len(&self) -> usize {
        self.children
            .iter()
            .map(SpeechEntryChild::serialized_len)
            .sum::<usize>()
            + self.trailing.len()
    }

    fn region(&self) -> Result<Vec<u8>> {
        let mut region = alloc::vec![0u8; self.region_len()];
        let mut c = 0usize;
        for child in &self.children {
            c += child.serialize_into(&mut region[c..])?;
        }
        put(&mut region, &mut c, &self.trailing);
        Ok(region)
    }
}

impl<'a> Parse<'a> for SpeechSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for SpeechSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + crate::quicktime::sound::fixed_len(&self.quicktime)
                + self.region_len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len(), "SpeechSampleEntry")?;
        let region = self.region()?;
        serialize_audio_sample_entry(
            buf,
            AudioSampleEntryFields {
                fourcc: &self.codec.entry_fourcc(),
                reserved: self.reserved,
                entry_version: self.entry_version,
                reserved_1: self.reserved_1,
                data_reference_index: self.data_reference_index,
                channelcount: self.channelcount,
                samplesize: self.samplesize,
                compression_id_and_packet_size: self.reserved_4,
                samplerate: self.time_scale_field,
                quicktime: &self.quicktime,
                config_boxes: &[],
                trailing: &region,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes_of<T: Serialize<Error = Error>>(value: &T) -> Vec<u8> {
        let mut out = alloc::vec![0u8; value.serialized_len()];
        let n = value.serialize_into(&mut out).expect("serialize");
        assert_eq!(n, out.len());
        out
    }

    #[test]
    fn constructed_dvmr_reads_every_field() {
        let body = [b'V', b'X', b'Y', b'Z', 0x02, 0x00, 0x07, 0xFF, 0x0A];
        let mut bytes = alloc::vec![0, 0, 0, 17];
        bytes.extend_from_slice(&DVMR);
        bytes.extend_from_slice(&body);
        let parsed = SpeechSpecificBox::parse(&bytes).expect("dvmr");
        assert_eq!(parsed.codec(), SpeechCodec::VmrWb);
        let DecSpecificInfo::Vmr(vmr) = *parsed.info() else {
            panic!("VMR structure expected");
        };
        assert_eq!(vmr.vendor(), *b"VXYZ");
        assert_eq!(vmr.decoder_version(), 2);
        assert_eq!(vmr.mode_set(), 0x0007);
        assert_eq!(
            vmr.modes(),
            alloc::vec![VmrWbMode::Mode0, VmrWbMode::Mode1, VmrWbMode::Mode2]
        );
        assert_eq!(
            vmr.media_sampling_frequency(),
            VmrSamplingFrequency::Narrowband8kHz
        );
        assert_eq!(vmr.frames_per_sample(), 10);
        assert_eq!(bytes_of(&parsed), bytes);
    }

    #[test]
    fn constructed_entries_round_trip_for_every_codec() {
        for codec in SpeechCodec::ALL {
            let info = if codec == SpeechCodec::VmrWb {
                DecSpecificInfo::Vmr(VmrDecSpecStruc::new(
                    *b"VXYZ",
                    0,
                    0x0010,
                    VmrSamplingFrequency::Wideband16kHz,
                    1,
                ))
            } else {
                DecSpecificInfo::Speech(SpeechDecSpecStruc::new(*b"VXYZ", 0, 10))
            };
            let entry =
                SpeechSampleEntry::new(SpeechSpecificBox::new(codec, info).expect("box"), 8000);
            let bytes = bytes_of(&entry);
            assert_eq!(&bytes[4..8], &codec.entry_fourcc());
            let parsed = SpeechSampleEntry::parse(&bytes).expect("entry");
            assert_eq!(parsed, entry);
            assert_eq!(parsed.time_scale(), 8000);
            assert_eq!(parsed.channelcount(), TABLE_RESERVED_CHANNEL_COUNT);
            assert_eq!(
                parsed.specific_box().map(SpeechSpecificBox::codec),
                Some(codec)
            );
        }
    }

    #[test]
    fn a_mismatched_structure_is_refused() {
        let vmr = DecSpecificInfo::Vmr(VmrDecSpecStruc::new(
            *b"VXYZ",
            0,
            0,
            VmrSamplingFrequency::Wideband16kHz,
            1,
        ));
        assert!(SpeechSpecificBox::new(SpeechCodec::Evrc, vmr).is_err());
        let common = DecSpecificInfo::Speech(SpeechDecSpecStruc::new(*b"VXYZ", 0, 1));
        assert!(SpeechSpecificBox::new(SpeechCodec::VmrWb, common).is_err());
    }

    #[test]
    fn a_short_decoder_box_stays_opaque_inside_the_entry() {
        let entry = SpeechSampleEntry::new(
            SpeechSpecificBox::new(
                SpeechCodec::Evrc,
                DecSpecificInfo::Speech(SpeechDecSpecStruc::new(*b"GPAC", 0, 1)),
            )
            .expect("box"),
            8000,
        );
        let mut bytes = bytes_of(&entry);
        let len = bytes.len();
        bytes.truncate(len - 1);
        bytes[3] -= 1;
        let child_at = len - 14;
        bytes[child_at + 3] -= 1;
        let parsed = SpeechSampleEntry::parse(&bytes).expect("entry");
        assert!(parsed.specific_box().is_none());
        assert!(matches!(parsed.children()[0], SpeechEntryChild::Other(_)));
        assert_eq!(bytes_of(&parsed), bytes);
    }
}
