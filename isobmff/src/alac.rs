//! Apple Lossless (`alac`) sample entry and its magic cookie.
//!
//! Source: `private/specs/mp4-registered/apple/alac_ALACMagicCookieDescription.txt`
//! (macosforge/alac, Apache-2.0): "ALAC Specific Info" for `ALACSpecificConfig`,
//! "Channel Layout Info" for `ALACChannelLayoutInfo` and its tags,
//! "MP4/M4A File" for the ISO carriage and "Compatibility" for the QuickTime
//! one. The entry's fixed part is the `AudioSampleEntry` of ISO/IEC
//! 14496-12:2026 §12.2.3, read and written by the crate's shared audio-entry
//! helpers.
//!
//! The cookie travels in a full box of the entry's own four-CC: directly among
//! the entry's children in an MP4/M4A file, or inside a QuickTime `wave` atom
//! after its `frma` box. Every child the entry or the `wave` atom carries is kept
//! in wire order, and bytes no box covers are kept verbatim, so a real file
//! round-trips byte for byte.

use alloc::vec::Vec;
use broadcast_core::len::need_out;
use broadcast_core::wire::{read_u8, read_u16, read_u32, take};
use broadcast_core::{Parse, Serialize};

use crate::box_support::OpaqueBox;
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, write_box_header,
    write_full_box_header,
};
use crate::error::{Error, Result};
use crate::init_segment::{
    AUDIO_SAMPLE_ENTRY_RESERVED_LEN, AudioSampleEntryFields, parse_audio_sample_entry,
    serialize_audio_sample_entry,
};
use crate::quicktime::QuickTimeSound;
use crate::quicktime::wave::WAVE;
use crate::sample_entries::SAMPLE_ENTRY_RESERVED_LEN;

/// The entry's four-CC, which the cookie's full box shares.
pub const ALAC: [u8; BOX_TYPE_SIZE] = *b"alac";

/// `channelLayoutInfoID`: `'chan'`.
const CHANNEL_LAYOUT_ID: [u8; BOX_TYPE_SIZE] = *b"chan";
/// Bytes `ALACSpecificConfig` occupies.
pub const ALAC_SPECIFIC_CONFIG_LEN: usize = 24;
/// Bytes `ALACChannelLayoutInfo` occupies.
pub const ALAC_CHANNEL_LAYOUT_INFO_LEN: usize = 24;
/// `channelLayoutInfoID`'s offset inside the layout info.
const CHANNEL_LAYOUT_ID_OFFSET: usize = core::mem::size_of::<u32>();

/// `frameLength` the document recommends: 4096 frames per packet.
const DEFAULT_FRAME_LENGTH: u32 = 4096;
/// `compatibleVersion`'s required value.
const COMPATIBLE_VERSION: u8 = 0;
/// `pb`'s stated value.
const TUNING_PB: u8 = 40;
/// `mb`'s stated value.
const TUNING_MB: u8 = 10;
/// `kb`'s stated value.
const TUNING_KB: u8 = 14;
/// `maxRun`'s stated value.
const DEFAULT_MAX_RUN: u16 = 255;
/// `channelLayoutInfoSize`'s stated value.
const CHANNEL_LAYOUT_INFO_SIZE: u32 = 24;

/// `data_reference_index` naming the file itself.
const DATA_REFERENCE_INDEX_SELF: u16 = 1;
/// The 16.16 `samplerate` field keeps whole hertz in its high half.
const SAMPLERATE_INTEGER_SHIFT: u32 = u16::BITS;

/// Shift of the layout family in a `kALACChannelLayoutTag_*` value; the low
/// half holds the channel count.
const LAYOUT_FAMILY_SHIFT: u32 = u16::BITS;
/// The channel count in a layout tag's low half.
const LAYOUT_COUNT_MASK: u32 = 0xFFFF;
const LAYOUT_MONO: u32 = (100 << LAYOUT_FAMILY_SHIFT) | 1;
const LAYOUT_STEREO: u32 = (101 << LAYOUT_FAMILY_SHIFT) | 2;
const LAYOUT_MPEG_3_0_B: u32 = (113 << LAYOUT_FAMILY_SHIFT) | 3;
const LAYOUT_MPEG_4_0_B: u32 = (116 << LAYOUT_FAMILY_SHIFT) | 4;
const LAYOUT_MPEG_5_0_D: u32 = (120 << LAYOUT_FAMILY_SHIFT) | 5;
const LAYOUT_MPEG_5_1_D: u32 = (124 << LAYOUT_FAMILY_SHIFT) | 6;
const LAYOUT_AAC_6_1: u32 = (142 << LAYOUT_FAMILY_SHIFT) | 7;
const LAYOUT_MPEG_7_1_B: u32 = (127 << LAYOUT_FAMILY_SHIFT) | 8;

/// `channelLayoutTag`: the layouts `ALACAudioTypes.h` lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum AlacChannelLayoutTag {
    /// `kALACChannelLayoutTag_Mono`: C.
    Mono,
    /// `kALACChannelLayoutTag_Stereo`: L R.
    Stereo,
    /// `kALACChannelLayoutTag_MPEG_3_0_B`: C L R.
    Mpeg3Point0B,
    /// `kALACChannelLayoutTag_MPEG_4_0_B`: C L R Cs.
    Mpeg4Point0B,
    /// `kALACChannelLayoutTag_MPEG_5_0_D`: C L R Ls Rs.
    Mpeg5Point0D,
    /// `kALACChannelLayoutTag_MPEG_5_1_D`: C L R Ls Rs LFE.
    Mpeg5Point1D,
    /// `kALACChannelLayoutTag_AAC_6_1`: C L R Ls Rs Cs LFE.
    Aac6Point1,
    /// `kALACChannelLayoutTag_MPEG_7_1_B`: C Lc Rc L R Ls Rs LFE.
    Mpeg7Point1B,
    /// A value outside the list, carried as read.
    Other(u32),
}

impl AlacChannelLayoutTag {
    /// The tag a `channelLayoutTag` value names.
    #[must_use]
    pub const fn from_code(code: u32) -> Self {
        match code {
            LAYOUT_MONO => Self::Mono,
            LAYOUT_STEREO => Self::Stereo,
            LAYOUT_MPEG_3_0_B => Self::Mpeg3Point0B,
            LAYOUT_MPEG_4_0_B => Self::Mpeg4Point0B,
            LAYOUT_MPEG_5_0_D => Self::Mpeg5Point0D,
            LAYOUT_MPEG_5_1_D => Self::Mpeg5Point1D,
            LAYOUT_AAC_6_1 => Self::Aac6Point1,
            LAYOUT_MPEG_7_1_B => Self::Mpeg7Point1B,
            other => Self::Other(other),
        }
    }

    /// The `channelLayoutTag` value.
    #[must_use]
    pub const fn code(self) -> u32 {
        match self {
            Self::Mono => LAYOUT_MONO,
            Self::Stereo => LAYOUT_STEREO,
            Self::Mpeg3Point0B => LAYOUT_MPEG_3_0_B,
            Self::Mpeg4Point0B => LAYOUT_MPEG_4_0_B,
            Self::Mpeg5Point0D => LAYOUT_MPEG_5_0_D,
            Self::Mpeg5Point1D => LAYOUT_MPEG_5_1_D,
            Self::Aac6Point1 => LAYOUT_AAC_6_1,
            Self::Mpeg7Point1B => LAYOUT_MPEG_7_1_B,
            Self::Other(code) => code,
        }
    }

    /// The channel count a listed tag states; `None` for an unlisted one.
    #[must_use]
    pub const fn channel_count(self) -> Option<u32> {
        match self {
            Self::Other(_) => None,
            listed => Some(listed.code() & LAYOUT_COUNT_MASK),
        }
    }

    /// The constant's name in `ALACAudioTypes.h`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Mono => "kALACChannelLayoutTag_Mono",
            Self::Stereo => "kALACChannelLayoutTag_Stereo",
            Self::Mpeg3Point0B => "kALACChannelLayoutTag_MPEG_3_0_B",
            Self::Mpeg4Point0B => "kALACChannelLayoutTag_MPEG_4_0_B",
            Self::Mpeg5Point0D => "kALACChannelLayoutTag_MPEG_5_0_D",
            Self::Mpeg5Point1D => "kALACChannelLayoutTag_MPEG_5_1_D",
            Self::Aac6Point1 => "kALACChannelLayoutTag_AAC_6_1",
            Self::Mpeg7Point1B => "kALACChannelLayoutTag_MPEG_7_1_B",
            Self::Other(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(AlacChannelLayoutTag, Other);

/// `ALACChannelLayoutInfo`, the cookie's optional second half.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AlacChannelLayoutInfo {
    size: u32,
    version_flags: u32,
    tag: AlacChannelLayoutTag,
    reserved1: u32,
    reserved2: u32,
}

impl AlacChannelLayoutInfo {
    /// A layout info for `tag` with the stated size and zero version and
    /// reserved fields.
    #[must_use]
    pub const fn new(tag: AlacChannelLayoutTag) -> Self {
        Self {
            size: CHANNEL_LAYOUT_INFO_SIZE,
            version_flags: 0,
            tag,
            reserved1: 0,
            reserved2: 0,
        }
    }

    /// `channelLayoutInfoSize`.
    #[must_use]
    pub const fn size(&self) -> u32 {
        self.size
    }

    /// `versionFlags`.
    #[must_use]
    pub const fn version_flags(&self) -> u32 {
        self.version_flags
    }

    /// `channelLayoutTag`.
    #[must_use]
    pub const fn tag(&self) -> AlacChannelLayoutTag {
        self.tag
    }

    /// `reserved1`.
    #[must_use]
    pub const fn reserved1(&self) -> u32 {
        self.reserved1
    }

    /// `reserved2`.
    #[must_use]
    pub const fn reserved2(&self) -> u32 {
        self.reserved2
    }

    fn starts(bytes: &[u8]) -> bool {
        bytes.len() >= ALAC_CHANNEL_LAYOUT_INFO_LEN
            && bytes.get(CHANNEL_LAYOUT_ID_OFFSET..CHANNEL_LAYOUT_ID_OFFSET + BOX_TYPE_SIZE)
                == Some(&CHANNEL_LAYOUT_ID[..])
    }

    fn read(bytes: &[u8], cursor: &mut usize) -> Result<Self> {
        let what = "ALACChannelLayoutInfo";
        let size = read_u32(bytes, cursor, what)?;
        take(bytes, cursor, BOX_TYPE_SIZE, what)?;
        Ok(Self {
            size,
            version_flags: read_u32(bytes, cursor, what)?,
            tag: AlacChannelLayoutTag::from_code(read_u32(bytes, cursor, what)?),
            reserved1: read_u32(bytes, cursor, what)?,
            reserved2: read_u32(bytes, cursor, what)?,
        })
    }

    fn write(&self, buf: &mut [u8], c: &mut usize) {
        put(buf, c, &self.size.to_be_bytes());
        put(buf, c, &CHANNEL_LAYOUT_ID);
        put(buf, c, &self.version_flags.to_be_bytes());
        put(buf, c, &self.tag.code().to_be_bytes());
        put(buf, c, &self.reserved1.to_be_bytes());
        put(buf, c, &self.reserved2.to_be_bytes());
    }
}

fn put(buf: &mut [u8], c: &mut usize, bytes: &[u8]) {
    buf[*c..*c + bytes.len()].copy_from_slice(bytes);
    *c += bytes.len();
}

/// The magic cookie: `ALACSpecificConfig` and, when present,
/// `ALACChannelLayoutInfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AlacSpecificConfig {
    frame_length: u32,
    compatible_version: u8,
    bit_depth: u8,
    pb: u8,
    mb: u8,
    kb: u8,
    num_channels: u8,
    max_run: u16,
    max_frame_bytes: u32,
    avg_bit_rate: u32,
    sample_rate: u32,
    channel_layout: Option<AlacChannelLayoutInfo>,
}

impl AlacSpecificConfig {
    /// A config with the values the document states for the fields it fixes
    /// (4096-frame packets, `compatibleVersion` 0, `pb` 40, `mb` 10, `kb` 14,
    /// `maxRun` 255) and unknown `maxFrameBytes` and `avgBitRate`.
    #[must_use]
    pub const fn new(bit_depth: u8, num_channels: u8, sample_rate: u32) -> Self {
        Self {
            frame_length: DEFAULT_FRAME_LENGTH,
            compatible_version: COMPATIBLE_VERSION,
            bit_depth,
            pb: TUNING_PB,
            mb: TUNING_MB,
            kb: TUNING_KB,
            num_channels,
            max_run: DEFAULT_MAX_RUN,
            max_frame_bytes: 0,
            avg_bit_rate: 0,
            sample_rate,
            channel_layout: None,
        }
    }

    /// Set `frameLength`.
    #[must_use]
    pub const fn with_frame_length(mut self, frame_length: u32) -> Self {
        self.frame_length = frame_length;
        self
    }

    /// Set `maxFrameBytes`.
    #[must_use]
    pub const fn with_max_frame_bytes(mut self, max_frame_bytes: u32) -> Self {
        self.max_frame_bytes = max_frame_bytes;
        self
    }

    /// Set `avgBitRate`.
    #[must_use]
    pub const fn with_avg_bit_rate(mut self, avg_bit_rate: u32) -> Self {
        self.avg_bit_rate = avg_bit_rate;
        self
    }

    /// Attach the channel layout info.
    #[must_use]
    pub const fn with_channel_layout(mut self, layout: AlacChannelLayoutInfo) -> Self {
        self.channel_layout = Some(layout);
        self
    }

    /// `frameLength`.
    #[must_use]
    pub const fn frame_length(&self) -> u32 {
        self.frame_length
    }

    /// `compatibleVersion`.
    #[must_use]
    pub const fn compatible_version(&self) -> u8 {
        self.compatible_version
    }

    /// `bitDepth`.
    #[must_use]
    pub const fn bit_depth(&self) -> u8 {
        self.bit_depth
    }

    /// `pb`.
    #[must_use]
    pub const fn pb(&self) -> u8 {
        self.pb
    }

    /// `mb`.
    #[must_use]
    pub const fn mb(&self) -> u8 {
        self.mb
    }

    /// `kb`.
    #[must_use]
    pub const fn kb(&self) -> u8 {
        self.kb
    }

    /// `numChannels`.
    #[must_use]
    pub const fn num_channels(&self) -> u8 {
        self.num_channels
    }

    /// `maxRun`.
    #[must_use]
    pub const fn max_run(&self) -> u16 {
        self.max_run
    }

    /// `maxFrameBytes`; 0 means unknown.
    #[must_use]
    pub const fn max_frame_bytes(&self) -> u32 {
        self.max_frame_bytes
    }

    /// `avgBitRate` in bits per second; 0 means unknown.
    #[must_use]
    pub const fn avg_bit_rate(&self) -> u32 {
        self.avg_bit_rate
    }

    /// `sampleRate`.
    #[must_use]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// `ALACChannelLayoutInfo`, when the cookie carries one.
    #[must_use]
    pub const fn channel_layout(&self) -> Option<AlacChannelLayoutInfo> {
        self.channel_layout
    }

    /// Bytes the cookie occupies.
    #[must_use]
    pub const fn cookie_len(&self) -> usize {
        match self.channel_layout {
            Some(_) => ALAC_SPECIFIC_CONFIG_LEN + ALAC_CHANNEL_LAYOUT_INFO_LEN,
            None => ALAC_SPECIFIC_CONFIG_LEN,
        }
    }

    /// Read a cookie from the front of `bytes`, answering it and the bytes it
    /// occupies. The layout info is taken when the bytes after the config hold
    /// one, recognised by its `'chan'` identifier.
    pub fn parse_cookie(bytes: &[u8]) -> Result<(Self, usize)> {
        let what = "ALACSpecificConfig";
        let mut c = 0usize;
        let mut config = Self {
            frame_length: read_u32(bytes, &mut c, what)?,
            compatible_version: read_u8(bytes, &mut c, what)?,
            bit_depth: read_u8(bytes, &mut c, what)?,
            pb: read_u8(bytes, &mut c, what)?,
            mb: read_u8(bytes, &mut c, what)?,
            kb: read_u8(bytes, &mut c, what)?,
            num_channels: read_u8(bytes, &mut c, what)?,
            max_run: read_u16(bytes, &mut c, what)?,
            max_frame_bytes: read_u32(bytes, &mut c, what)?,
            avg_bit_rate: read_u32(bytes, &mut c, what)?,
            sample_rate: read_u32(bytes, &mut c, what)?,
            channel_layout: None,
        };
        if AlacChannelLayoutInfo::starts(bytes.get(c..).unwrap_or_default()) {
            config.channel_layout = Some(AlacChannelLayoutInfo::read(bytes, &mut c)?);
        }
        Ok((config, c))
    }

    /// The cookie bytes.
    #[must_use]
    pub fn to_cookie(&self) -> Vec<u8> {
        let mut out = alloc::vec![0u8; self.cookie_len()];
        let mut c = 0usize;
        self.write(&mut out, &mut c);
        out
    }

    fn write(&self, buf: &mut [u8], c: &mut usize) {
        put(buf, c, &self.frame_length.to_be_bytes());
        put(
            buf,
            c,
            &[
                self.compatible_version,
                self.bit_depth,
                self.pb,
                self.mb,
                self.kb,
                self.num_channels,
            ],
        );
        put(buf, c, &self.max_run.to_be_bytes());
        put(buf, c, &self.max_frame_bytes.to_be_bytes());
        put(buf, c, &self.avg_bit_rate.to_be_bytes());
        put(buf, c, &self.sample_rate.to_be_bytes());
        if let Some(layout) = &self.channel_layout {
            layout.write(buf, c);
        }
    }
}

/// The full box of four-CC `alac` that holds the cookie ("ALAC Specific Info").
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AlacSpecificBox {
    version: u8,
    flags: u32,
    config: AlacSpecificConfig,
    trailing: Vec<u8>,
}

impl AlacSpecificBox {
    /// A version 0 box holding `config`.
    #[must_use]
    pub const fn new(config: AlacSpecificConfig) -> Self {
        Self {
            version: 0,
            flags: 0,
            config,
            trailing: Vec::new(),
        }
    }

    /// The full box `version`.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The full box `flags`.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// The cookie.
    #[must_use]
    pub const fn config(&self) -> &AlacSpecificConfig {
        &self.config
    }

    /// Bytes after the cookie, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse the box body (after the box header).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let what = "ALAC Specific Info";
        let mut c = 0usize;
        let version = read_u8(body, &mut c, what)?;
        let flags = broadcast_core::wire::u24_at(
            take(body, &mut c, broadcast_core::wire::U24_LEN, what)?,
            0,
        );
        let (config, used) = AlacSpecificConfig::parse_cookie(body.get(c..).unwrap_or_default())?;
        c += used;
        Ok(Self {
            version,
            flags,
            config,
            trailing: body.get(c..).unwrap_or_default().to_vec(),
        })
    }

    fn body_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE + self.config.cookie_len() + self.trailing.len()
    }
}

impl<'a> Parse<'a> for AlacSpecificBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (item, _) = crate::box_types::parse_box(bytes)?;
        if item.four_cc() != ALAC {
            return Err(Error::UnexpectedBox { expected: "alac" });
        }
        Self::parse_body(item.payload())
    }
}

impl Serialize for AlacSpecificBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need)?;
        let mut c = write_full_box_header(buf, &ALAC, need, self.version, self.flags, false)?;
        self.config.write(buf, &mut c);
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

/// A child box of an `alac` entry or of its QuickTime `wave` atom.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum AlacChild {
    /// The cookie's full box.
    Specific(AlacSpecificBox),
    /// A QuickTime `wave` atom (only among the entry's own children).
    Wave(AlacWave),
    /// Any other box, or an `alac`/`wave` box this crate could not type,
    /// kept as read.
    Other(OpaqueBox),
}

impl AlacChild {
    fn from_opaque(child: OpaqueBox, in_wave: bool) -> Self {
        if child.to_end || child.largesize {
            return Self::Other(child);
        }
        if child.box_type == ALAC {
            return match AlacSpecificBox::parse_body(&child.data) {
                Ok(specific) => Self::Specific(specific),
                Err(_) => Self::Other(child),
            };
        }
        if child.box_type == WAVE && !in_wave {
            return Self::Wave(AlacWave::parse_body(&child.data));
        }
        Self::Other(child)
    }

    fn specific(&self) -> Option<&AlacSpecificBox> {
        match self {
            Self::Specific(specific) => Some(specific),
            Self::Wave(wave) => wave.children.iter().find_map(Self::specific),
            Self::Other(_) => None,
        }
    }

    fn serialized_len(&self) -> usize {
        match self {
            Self::Specific(specific) => specific.serialized_len(),
            Self::Wave(wave) => wave.serialized_len(),
            Self::Other(other) => other.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Specific(specific) => specific.serialize_into(buf),
            Self::Wave(wave) => wave.serialize_into(buf),
            Self::Other(other) => other.serialize_into(buf),
        }
    }
}

/// The children of an entry or `wave` atom, typed, and the bytes after the
/// last complete child.
fn read_children(region: &[u8], in_wave: bool) -> (Vec<AlacChild>, Vec<u8>) {
    let (boxes, trailing) = crate::box_support::capture_children(region).into_parts();
    let children = boxes
        .into_iter()
        .map(|child| AlacChild::from_opaque(child, in_wave))
        .collect();
    (children, trailing)
}

fn children_len(children: &[AlacChild], trailing: &[u8]) -> usize {
    children
        .iter()
        .map(AlacChild::serialized_len)
        .sum::<usize>()
        + trailing.len()
}

fn write_children(
    buf: &mut [u8],
    c: &mut usize,
    children: &[AlacChild],
    trailing: &[u8],
) -> Result<()> {
    for child in children {
        *c += child.serialize_into(&mut buf[*c..])?;
    }
    need_out(&buf[*c..], trailing.len())?;
    put(buf, c, trailing);
    Ok(())
}

/// The QuickTime `wave` atom of an `alac` entry: `frma`, the cookie's full box
/// and the terminator atom, each kept in wire order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AlacWave {
    children: Vec<AlacChild>,
    trailing: Vec<u8>,
}

impl AlacWave {
    /// The atom's children in wire order.
    #[must_use]
    pub fn children(&self) -> &[AlacChild] {
        &self.children
    }

    /// Bytes after the last complete child, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Read a `wave` body (after the box header).
    #[must_use]
    pub fn parse_body(body: &[u8]) -> Self {
        let (children, trailing) = read_children(body, true);
        Self { children, trailing }
    }
}

impl Serialize for AlacWave {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + children_len(&self.children, &self.trailing))
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need)?;
        let mut c = write_box_header(buf, &WAVE, need)?;
        write_children(buf, &mut c, &self.children, &self.trailing)?;
        Ok(c)
    }
}

/// Where an entry's cookie sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AlacCookieCarriage {
    /// A child of the entry, as an MP4/M4A file stores it.
    Entry,
    /// Inside the entry's QuickTime `wave` atom.
    Wave,
}

impl AlacCookieCarriage {
    /// The carriage's name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Entry => "entry",
            Self::Wave => "wave",
        }
    }
}

broadcast_core::impl_spec_display!(AlacCookieCarriage);

/// An Apple Lossless sample entry (`alac`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AlacSampleEntry {
    reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    entry_version: u16,
    reserved_1: [u8; AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
    data_reference_index: u16,
    channelcount: u16,
    samplesize: u16,
    compression_id_and_packet_size: [u8; core::mem::size_of::<u32>()],
    samplerate: u32,
    quicktime: Option<QuickTimeSound>,
    children: Vec<AlacChild>,
    trailing: Vec<u8>,
}

impl AlacSampleEntry {
    /// The MP4/M4A form of an entry for `config`: `channelcount` and
    /// `samplesize` from the config, the sample rate in the 16.16 field when
    /// it fits there (0 otherwise), and the cookie's full box as the one child.
    #[must_use]
    pub fn new(config: AlacSpecificConfig) -> Self {
        let samplerate = match u16::try_from(config.sample_rate) {
            Ok(rate) => u32::from(rate) << SAMPLERATE_INTEGER_SHIFT,
            Err(_) => 0,
        };
        Self {
            reserved: [0; SAMPLE_ENTRY_RESERVED_LEN],
            entry_version: 0,
            reserved_1: [0; AUDIO_SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: DATA_REFERENCE_INDEX_SELF,
            channelcount: u16::from(config.num_channels),
            samplesize: u16::from(config.bit_depth),
            compression_id_and_packet_size: [0; core::mem::size_of::<u32>()],
            samplerate,
            quicktime: None,
            children: alloc::vec![AlacChild::Specific(AlacSpecificBox::new(config))],
            trailing: Vec::new(),
        }
    }

    /// Set `data_reference_index`.
    #[must_use]
    pub const fn with_data_reference_index(mut self, index: u16) -> Self {
        self.data_reference_index = index;
        self
    }

    /// The SampleEntry `reserved[6]` bytes.
    #[must_use]
    pub const fn reserved(&self) -> [u8; SAMPLE_ENTRY_RESERVED_LEN] {
        self.reserved
    }

    /// `entry_version`, or a QuickTime sound description's version.
    #[must_use]
    pub const fn entry_version(&self) -> u16 {
        self.entry_version
    }

    /// The six bytes after `entry_version`.
    #[must_use]
    pub const fn reserved_1(&self) -> [u8; AUDIO_SAMPLE_ENTRY_RESERVED_LEN] {
        self.reserved_1
    }

    /// `data_reference_index`.
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// `channelcount`.
    #[must_use]
    pub const fn channelcount(&self) -> u16 {
        self.channelcount
    }

    /// `samplesize`.
    #[must_use]
    pub const fn samplesize(&self) -> u16 {
        self.samplesize
    }

    /// `pre_defined` + `reserved`, or QuickTime's `compression_ID` +
    /// `packet_size`.
    #[must_use]
    pub const fn compression_id_and_packet_size(&self) -> [u8; core::mem::size_of::<u32>()] {
        self.compression_id_and_packet_size
    }

    /// The 16.16 `samplerate` field.
    #[must_use]
    pub const fn samplerate(&self) -> u32 {
        self.samplerate
    }

    /// The QuickTime version 1/2 sound description extension.
    #[must_use]
    pub const fn quicktime(&self) -> Option<&QuickTimeSound> {
        self.quicktime.as_ref()
    }

    /// The entry's children in wire order.
    #[must_use]
    pub fn children(&self) -> &[AlacChild] {
        &self.children
    }

    /// Bytes after the last complete child, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// The cookie's full box, wherever the entry carries it.
    #[must_use]
    pub fn specific_box(&self) -> Option<&AlacSpecificBox> {
        self.children.iter().find_map(AlacChild::specific)
    }

    /// The cookie, wherever the entry carries it.
    #[must_use]
    pub fn config(&self) -> Option<&AlacSpecificConfig> {
        self.specific_box().map(AlacSpecificBox::config)
    }

    /// Where the cookie sits.
    #[must_use]
    pub fn carriage(&self) -> Option<AlacCookieCarriage> {
        self.children.iter().find_map(|child| match child {
            AlacChild::Specific(_) => Some(AlacCookieCarriage::Entry),
            AlacChild::Wave(wave) => wave
                .children
                .iter()
                .any(|inner| matches!(inner, AlacChild::Specific(_)))
                .then_some(AlacCookieCarriage::Wave),
            AlacChild::Other(_) => None,
        })
    }

    /// Parse a whole `alac` entry, box header included. Only the fixed part
    /// can fail; a child that does not parse is kept as [`AlacChild::Other`].
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        if !crate::box_types::BoxHeader::parse(bytes)?
            .box_type
            .is(&ALAC)
        {
            return Err(Error::UnexpectedBox { expected: "alac" });
        }
        let entry = parse_audio_sample_entry(bytes, "alac")?;
        let mut children = Vec::with_capacity(entry.config_boxes.len());
        for child in entry.config_boxes {
            children.push(AlacChild::from_opaque(child, false));
        }
        Ok(Self {
            reserved: entry.reserved,
            entry_version: entry.entry_version,
            reserved_1: entry.reserved_1,
            data_reference_index: entry.data_reference_index,
            channelcount: entry.channelcount,
            samplesize: entry.samplesize,
            compression_id_and_packet_size: entry.compression_id_and_packet_size,
            samplerate: entry.samplerate,
            quicktime: entry.quicktime,
            children,
            trailing: entry.trailing,
        })
    }

    fn region(&self) -> Result<Vec<u8>> {
        let mut region = alloc::vec![0u8; children_len(&self.children, &self.trailing)];
        let mut c = 0usize;
        write_children(&mut region, &mut c, &self.children, &self.trailing)?;
        Ok(region)
    }
}

impl<'a> Parse<'a> for AlacSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for AlacSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + crate::quicktime::sound::fixed_len(&self.quicktime)
                + children_len(&self.children, &self.trailing),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, self.serialized_len())?;
        let region = self.region()?;
        serialize_audio_sample_entry(
            buf,
            AudioSampleEntryFields {
                fourcc: &ALAC,
                reserved: self.reserved,
                entry_version: self.entry_version,
                reserved_1: self.reserved_1,
                data_reference_index: self.data_reference_index,
                channelcount: self.channelcount,
                samplesize: self.samplesize,
                compression_id_and_packet_size: self.compression_id_and_packet_size,
                samplerate: self.samplerate,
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

    fn stereo() -> AlacSpecificConfig {
        AlacSpecificConfig::new(16, 2, 44_100)
            .with_max_frame_bytes(8196)
            .with_avg_bit_rate(705_600)
    }

    #[test]
    fn a_built_entry_round_trips() {
        let entry = AlacSampleEntry::new(stereo());
        let bytes = entry.try_to_bytes().unwrap();
        assert_eq!(bytes.len(), 72);
        assert_eq!(&bytes[40..44], b"alac");
        let parsed = AlacSampleEntry::parse(&bytes).unwrap();
        assert_eq!(parsed, entry);
        assert_eq!(parsed.carriage(), Some(AlacCookieCarriage::Entry));
        assert_eq!(parsed.config(), Some(&stereo()));
    }

    #[test]
    fn a_cookie_with_a_layout_round_trips() {
        let config = AlacSpecificConfig::new(24, 6, 48_000).with_channel_layout(
            AlacChannelLayoutInfo::new(AlacChannelLayoutTag::Mpeg5Point1D),
        );
        let cookie = config.to_cookie();
        assert_eq!(cookie.len(), 48);
        assert_eq!(&cookie[28..32], b"chan");
        let (parsed, used) = AlacSpecificConfig::parse_cookie(&cookie).unwrap();
        assert_eq!(used, 48);
        assert_eq!(parsed, config);
        let layout = parsed.channel_layout().unwrap();
        assert_eq!(layout.size(), 24);
        assert_eq!(layout.tag().channel_count(), Some(6));
        assert_eq!(layout.tag().code(), (124 << 16) | 6);
        let entry = AlacSampleEntry::new(config);
        let bytes = entry.try_to_bytes().unwrap();
        assert_eq!(AlacSampleEntry::parse(&bytes).unwrap(), entry);
    }

    #[test]
    fn a_short_cookie_box_is_carried_opaque() {
        let mut bytes = AlacSampleEntry::new(stereo()).try_to_bytes().unwrap();
        bytes.truncate(36 + 8 + 4 + 10);
        bytes[3] = u8::try_from(bytes.len()).unwrap();
        bytes[39] = 22;
        let entry = AlacSampleEntry::parse(&bytes).unwrap();
        assert!(matches!(entry.children(), [AlacChild::Other(_)]));
        assert_eq!(entry.config(), None);
        assert_eq!(entry.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn unknown_bytes_after_the_cookie_are_kept() {
        let mut body = alloc::vec![0u8, 0, 0, 0];
        body.extend_from_slice(&stereo().to_cookie());
        body.extend_from_slice(&[0xAB, 0xCD]);
        let specific = AlacSpecificBox::parse_body(&body).unwrap();
        assert_eq!(specific.trailing(), &[0xAB, 0xCD]);
        let bytes = specific.try_to_bytes().unwrap();
        assert_eq!(&bytes[8..], &body[..]);
    }

    #[test]
    fn layout_tags_name_themselves() {
        assert_eq!(
            AlacChannelLayoutTag::from_code((101 << 16) | 2),
            AlacChannelLayoutTag::Stereo
        );
        assert_eq!(
            AlacChannelLayoutTag::Stereo.to_string(),
            "kALACChannelLayoutTag_Stereo"
        );
        assert_eq!(AlacChannelLayoutTag::Other(7).channel_count(), None);
        assert_eq!(AlacChannelLayoutTag::Other(7).to_string(), "reserved(0x07)");
    }
}
