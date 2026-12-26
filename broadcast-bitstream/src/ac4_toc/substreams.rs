//! `ac4_substream_group_info()` and the per-substream info elements
//! (ETSI TS 103 190-2 V1.3.1 §6.2.1.6 to §6.2.1.14).
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-ac4-toc.md`
//! §6.2.1.6–§6.2.1.14.

use super::Context;
use super::ajoc::{
    Ac4BedObjectAssignment, BedFlags, N_STATIC_DMX_SIGNALS, read_bed_flags, write_bed_flags,
};
use super::bit::{Cursor, Extended, Sink, ensure, inconsistent};
use super::channels::ChannelMode;
use super::oamd::Ac4OamdCommonData;
use super::presentation::BITSTREAM_VERSION_INLINE;
use super::syntax::{Ac4ContentType, read_substream_index, write_substream_index};
use crate::error::Result;
use alloc::vec::Vec;

/// `fs_index == 1`: 48 kHz base sampling frequency (TS 103 190-1 §4.3.3.2.5).
const FS_INDEX_48K: u8 = 1;
const FLAG_BITS: u32 = 1;
/// `bitrate_indicator` (TS 103 190-1 Table 90): 3 bits, or 5 when the low bit
/// of the first three is set.
const BITRATE_INDICATOR_SHORT_BITS: u8 = 3;
const BITRATE_INDICATOR_LONG_BITS: u8 = 5;
const BITRATE_INDICATOR_REST_BITS: u32 = 2;
/// Widths of the per-substream syntax elements (§6.2.1.8–§6.2.1.11).
const TOP_CHANNELS_PRESENT_BITS: u32 = 2;
const N_FULLBAND_DMX_MINUS1_BITS: u32 = 4;
/// `n_fullband_upmix_signals_minus1`: 4 bits, extended by `variable_bits(3)`.
const N_FULLBAND_UPMIX_MINUS1: Extended = Extended::new(4, 3);
const N_OBJECTS_CODE_BITS: u32 = 3;
const ISF_CONFIG_BITS: u32 = 3;
const RES_BYTES_BITS: u32 = 4;
/// `n_lf_substreams_minus2`: 2 bits, extended by `variable_bits(2)` (§6.2.1.6).
const N_LF_SUBSTREAMS_MINUS2: Extended = Extended::new(2, 2);
const N_LF_SUBSTREAMS_BASE: u32 = 2;

/// `channel_mode` codes (Table 56). The code word grows from the prefix
/// `0b1111`: 3 more bits, then 1 or 2 further ones after `0b1111110` and
/// `0b1111111`; `0b111111111` adds `variable_bits(2)`. `MIDDLE` names the
/// 7.x modes, `TOP` 7.x.4 and `WIDEST` 9.x.4 and up.
const CHANNEL_MODE_MONO: u32 = 0b0;
const CHANNEL_MODE_STEREO: u32 = 0b10;
const CHANNEL_MODE_SHORT_BITS: u32 = 2;
const CHANNEL_MODE_SHORT_PREFIX: u32 = 0b1100;
const CHANNEL_MODE_SHORT_LAST: u32 = 0b1110;
const CHANNEL_MODE_LONG_PREFIX: u32 = 0b1111;
const CHANNEL_MODE_LONG_PREFIX_BITS: u32 = 4;
const CHANNEL_MODE_LONG_BITS: u32 = 3;
const CHANNEL_MODE_MIDDLE_FIRST: u32 = 0b1111000;
const CHANNEL_MODE_MIDDLE_LAST: u32 = 0b1111101;
const CHANNEL_MODE_TOP_REST: u32 = 0b110;
const CHANNEL_MODE_TOP_FIRST: u32 = 0b11111100;
const CHANNEL_MODE_TOP_LAST: u32 = 0b11111101;
const CHANNEL_MODE_WIDEST_REST: u32 = 0b111;
const CHANNEL_MODE_WIDEST_FIRST: u32 = 0b111111100;
const CHANNEL_MODE_WIDEST: Extended = Extended::new(2, 2);
/// The codes with `b_4_back_channels_present`, `b_centre_present` and
/// `top_channels_present` (§6.2.1.8): 7.x.4 and 9.x.4.
const HEIGHT_LAYOUT_MODES: [u32; 4] = [0b11111100, 0b11111101, 0b111111100, 0b111111101];
/// The codes with `add_ch_base` (§6.2.1.8).
const ADD_CH_BASE_FIRST: u32 = 0b1111010;
const ADD_CH_BASE_LAST: u32 = 0b1111101;

/// Read a `channel_mode` of up to 4 bits; `None` after the prefix `0b1111`.
pub(super) fn read_channel_mode_prefix(c: &mut Cursor<'_>) -> Result<Option<u32>> {
    if !c.flag("channel_mode")? {
        return Ok(Some(CHANNEL_MODE_MONO));
    }
    if !c.flag("channel_mode")? {
        return Ok(Some(CHANNEL_MODE_STEREO));
    }
    let code =
        CHANNEL_MODE_SHORT_PREFIX + u32::from(c.u8(CHANNEL_MODE_SHORT_BITS, "channel_mode")?);
    Ok((code <= CHANNEL_MODE_SHORT_LAST).then_some(code))
}

/// Write a `channel_mode` of up to 4 bits, or the prefix `0b1111` of a longer
/// one; then return how far its code is above `0b1111000`.
pub(super) fn write_channel_mode_prefix(w: &mut Sink, code: u32) -> Result<Option<u32>> {
    let width = match code {
        CHANNEL_MODE_MONO => FLAG_BITS,
        CHANNEL_MODE_STEREO => CHANNEL_MODE_SHORT_BITS,
        CHANNEL_MODE_SHORT_PREFIX..=CHANNEL_MODE_SHORT_LAST => CHANNEL_MODE_LONG_PREFIX_BITS,
        _ => {
            let long = code
                .checked_sub(CHANNEL_MODE_MIDDLE_FIRST)
                .ok_or_else(|| no_channel_mode(code))?;
            w.bits(
                u64::from(CHANNEL_MODE_LONG_PREFIX),
                CHANNEL_MODE_LONG_PREFIX_BITS,
                "channel_mode",
            )?;
            return Ok(Some(long));
        }
    };
    w.bits(u64::from(code), width, "channel_mode")?;
    Ok(None)
}

fn no_channel_mode(code: u32) -> crate::error::Error {
    inconsistent(
        "channel_mode",
        u64::from(code),
        "no code word has this value",
    )
}

/// Read the `channel_mode` of `ac4_substream_info_chan()` (Table 56).
fn read_channel_mode(c: &mut Cursor<'_>) -> Result<u32> {
    if let Some(code) = read_channel_mode_prefix(c)? {
        return Ok(code);
    }
    match u32::from(c.u8(CHANNEL_MODE_LONG_BITS, "channel_mode")?) {
        CHANNEL_MODE_WIDEST_REST => {
            Ok(CHANNEL_MODE_WIDEST_FIRST + c.extended(CHANNEL_MODE_WIDEST, "channel_mode")?)
        }
        CHANNEL_MODE_TOP_REST => Ok(CHANNEL_MODE_TOP_FIRST + u32::from(c.flag("channel_mode")?)),
        rest => Ok(CHANNEL_MODE_MIDDLE_FIRST + rest),
    }
}

/// Write what [`read_channel_mode`] reads.
fn write_channel_mode(w: &mut Sink, code: u32) -> Result<()> {
    let Some(long) = write_channel_mode_prefix(w, code)? else {
        return Ok(());
    };
    let long_bits = CHANNEL_MODE_LONG_BITS;
    match code {
        CHANNEL_MODE_MIDDLE_FIRST..=CHANNEL_MODE_MIDDLE_LAST => {
            w.bits(u64::from(long), long_bits, "channel_mode")
        }
        CHANNEL_MODE_TOP_FIRST..=CHANNEL_MODE_TOP_LAST => {
            w.bits(u64::from(CHANNEL_MODE_TOP_REST), long_bits, "channel_mode")?;
            w.flag(code == CHANNEL_MODE_TOP_LAST, "channel_mode")
        }
        _ => {
            let rest = code
                .checked_sub(CHANNEL_MODE_WIDEST_FIRST)
                .ok_or_else(|| no_channel_mode(code))?;
            w.bits(
                u64::from(CHANNEL_MODE_WIDEST_REST),
                long_bits,
                "channel_mode",
            )?;
            w.extended(rest, CHANNEL_MODE_WIDEST, "channel_mode")
        }
    }
}

/// `b_sf_multiplier`, `sf_multiplier`, `b_bitrate_info` and
/// `bitrate_indicator`: the run every substream info element carries.
pub(super) struct CodedRate {
    pub(super) sf_multiplier: Option<u8>,
    pub(super) bitrate_indicator: Option<u8>,
    pub(super) bitrate_indicator_bits: Option<u8>,
}

impl CodedRate {
    pub(super) fn parse(c: &mut Cursor<'_>, fs_index: u8) -> Result<Self> {
        let sf_multiplier = if fs_index == FS_INDEX_48K && c.flag("b_sf_multiplier")? {
            Some(c.u8(FLAG_BITS, "sf_multiplier")?)
        } else {
            None
        };
        let mut rate = Self {
            sf_multiplier,
            bitrate_indicator: None,
            bitrate_indicator_bits: None,
        };
        if c.flag("b_bitrate_info")? {
            let first = c.u8(u32::from(BITRATE_INDICATOR_SHORT_BITS), "bitrate_indicator")?;
            if first & 1 == 1 {
                let rest = c.u8(BITRATE_INDICATOR_REST_BITS, "bitrate_indicator")?;
                rate.bitrate_indicator = Some((first << BITRATE_INDICATOR_REST_BITS) | rest);
                rate.bitrate_indicator_bits = Some(BITRATE_INDICATOR_LONG_BITS);
            } else {
                rate.bitrate_indicator = Some(first);
                rate.bitrate_indicator_bits = Some(BITRATE_INDICATOR_SHORT_BITS);
            }
        }
        Ok(rate)
    }

    pub(super) fn write(&self, w: &mut Sink, fs_index: u8) -> Result<()> {
        ensure(
            fs_index == FS_INDEX_48K || self.sf_multiplier.is_none(),
            "sf_multiplier",
            "sf_multiplier needs the 48 kHz base sampling frequency",
        )?;
        if fs_index == FS_INDEX_48K {
            w.flag(self.sf_multiplier.is_some(), "b_sf_multiplier")?;
        }
        if let Some(sf_multiplier) = self.sf_multiplier {
            w.bits(u64::from(sf_multiplier), FLAG_BITS, "sf_multiplier")?;
        }
        w.flag(self.bitrate_indicator.is_some(), "b_bitrate_info")?;
        let long = match (self.bitrate_indicator, self.bitrate_indicator_bits) {
            (None, None) => return Ok(()),
            (Some(code), Some(BITRATE_INDICATOR_SHORT_BITS)) => (code, false),
            (Some(code), Some(BITRATE_INDICATOR_LONG_BITS)) => (code, true),
            _ => {
                return Err(inconsistent(
                    "bitrate_indicator",
                    0,
                    "bitrate_indicator is sent in 3 or 5 bits",
                ));
            }
        };
        let (code, five_bits) = long;
        let first = if five_bits {
            code >> BITRATE_INDICATOR_REST_BITS
        } else {
            code
        };
        ensure(
            (first & 1 == 1) == five_bits,
            "bitrate_indicator",
            "the first three bits do not announce the width",
        )?;
        let width = if five_bits {
            BITRATE_INDICATOR_LONG_BITS
        } else {
            BITRATE_INDICATOR_SHORT_BITS
        };
        w.bits(u64::from(code), u32::from(width), "bitrate_indicator")
    }
}

/// `add_ch_base`, present for the 7.x codes with additional channels.
pub(super) struct AddChBase;

impl AddChBase {
    fn present(code: u32) -> bool {
        (ADD_CH_BASE_FIRST..=ADD_CH_BASE_LAST).contains(&code)
    }

    pub(super) fn parse(c: &mut Cursor<'_>, code: u32) -> Result<Option<bool>> {
        if Self::present(code) {
            c.flag("add_ch_base").map(Some)
        } else {
            Ok(None)
        }
    }

    pub(super) fn write(w: &mut Sink, code: u32, add_ch_base: Option<bool>) -> Result<()> {
        ensure(
            Self::present(code) == add_ch_base.is_some(),
            "add_ch_base",
            "add_ch_base does not match channel_mode",
        )?;
        match add_ch_base {
            Some(add_ch_base) => w.flag(add_ch_base, "add_ch_base"),
            None => Ok(()),
        }
    }
}

/// Read one flag per `frame_rate_factor` substream.
pub(super) fn read_flags(c: &mut Cursor<'_>, n: u8, what: &'static str) -> Result<Vec<bool>> {
    (0..n).map(|_| c.flag(what)).collect()
}

/// Write what [`read_flags`] reads.
pub(super) fn write_flags(w: &mut Sink, flags: &[bool], n: u8, what: &'static str) -> Result<()> {
    ensure(
        flags.len() == usize::from(n),
        what,
        "there is one flag per frame_rate_factor substream",
    )?;
    flags.iter().try_for_each(|flag| w.flag(*flag, what))
}

/// Read a `substream_index` that `b_substreams_present` announces.
fn read_present_index(
    c: &mut Cursor<'_>,
    present: bool,
    what: &'static str,
) -> Result<Option<u32>> {
    if present {
        read_substream_index(c, what).map(Some)
    } else {
        Ok(None)
    }
}

/// Write what [`read_present_index`] reads.
fn write_present_index(
    w: &mut Sink,
    index: Option<u32>,
    present: bool,
    what: &'static str,
) -> Result<()> {
    ensure(
        index.is_some() == present,
        what,
        "substream_index does not match b_substreams_present",
    )?;
    match index {
        Some(index) => write_substream_index(w, index, what),
        None => Ok(()),
    }
}

/// What a substream info element reads from outside itself.
#[derive(Debug, Clone, Copy)]
struct SubstreamContext {
    toc: Context,
    b_substreams_present: bool,
    frame_rate_factor: u8,
}

/// A parsed `ac4_substream_info_chan()` (§6.2.1.8): one channel-coded
/// substream's TOC fields.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4SubstreamInfoChan {
    pub(super) sus_ver: Option<bool>,
    pub(super) channel_mode: ChannelMode,
    pub(super) channel_mode_code: u32,
    pub(super) b_4_back_channels_present: Option<bool>,
    pub(super) b_centre_present: Option<bool>,
    pub(super) top_channels_present: Option<u8>,
    pub(super) sf_multiplier: Option<u8>,
    pub(super) bitrate_indicator: Option<u8>,
    pub(super) bitrate_indicator_bits: Option<u8>,
    pub(super) add_ch_base: Option<bool>,
    pub(super) b_audio_ndot: Vec<bool>,
    pub(super) substream_index: Option<u32>,
}

impl Ac4SubstreamInfoChan {
    fn parse(c: &mut Cursor<'_>, ctx: SubstreamContext) -> Result<Self> {
        let sus_ver = if ctx.toc.bitstream_version == BITSTREAM_VERSION_INLINE {
            Some(c.flag("sus_ver")?)
        } else {
            None
        };
        let code = read_channel_mode(c)?;
        let (b_4_back_channels_present, b_centre_present, top_channels_present) =
            if HEIGHT_LAYOUT_MODES.contains(&code) {
                (
                    Some(c.flag("b_4_back_channels_present")?),
                    Some(c.flag("b_centre_present")?),
                    Some(c.u8(TOP_CHANNELS_PRESENT_BITS, "top_channels_present")?),
                )
            } else {
                (None, None, None)
            };
        let rate = CodedRate::parse(c, ctx.toc.fs_index)?;
        Ok(Self {
            sus_ver,
            channel_mode: ChannelMode::from_raw(u64::from(code)),
            channel_mode_code: code,
            b_4_back_channels_present,
            b_centre_present,
            top_channels_present,
            sf_multiplier: rate.sf_multiplier,
            bitrate_indicator: rate.bitrate_indicator,
            bitrate_indicator_bits: rate.bitrate_indicator_bits,
            add_ch_base: AddChBase::parse(c, code)?,
            b_audio_ndot: read_flags(c, ctx.frame_rate_factor, "b_audio_ndot")?,
            substream_index: read_present_index(c, ctx.b_substreams_present, "substream_index")?,
        })
    }

    fn write(&self, w: &mut Sink, ctx: SubstreamContext) -> Result<()> {
        ensure(
            self.sus_ver.is_some() == (ctx.toc.bitstream_version == BITSTREAM_VERSION_INLINE),
            "sus_ver",
            "sus_ver is present exactly when bitstream_version is 1",
        )?;
        if let Some(sus_ver) = self.sus_ver {
            w.flag(sus_ver, "sus_ver")?;
        }
        let code = self.channel_mode_code;
        ensure(
            self.channel_mode == ChannelMode::from_raw(u64::from(code)),
            "channel_mode",
            "channel_mode does not match its code",
        )?;
        write_channel_mode(w, code)?;
        match (
            self.b_4_back_channels_present,
            self.b_centre_present,
            self.top_channels_present,
        ) {
            (Some(back), Some(centre), Some(top)) if HEIGHT_LAYOUT_MODES.contains(&code) => {
                w.flag(back, "b_4_back_channels_present")?;
                w.flag(centre, "b_centre_present")?;
                w.bits(
                    u64::from(top),
                    TOP_CHANNELS_PRESENT_BITS,
                    "top_channels_present",
                )?;
            }
            (None, None, None) if !HEIGHT_LAYOUT_MODES.contains(&code) => {}
            _ => {
                return Err(inconsistent(
                    "top_channels_present",
                    u64::from(code),
                    "the channel presence fields do not match channel_mode",
                ));
            }
        }
        CodedRate {
            sf_multiplier: self.sf_multiplier,
            bitrate_indicator: self.bitrate_indicator,
            bitrate_indicator_bits: self.bitrate_indicator_bits,
        }
        .write(w, ctx.toc.fs_index)?;
        AddChBase::write(w, code, self.add_ch_base)?;
        write_flags(w, &self.b_audio_ndot, ctx.frame_rate_factor, "b_audio_ndot")?;
        write_present_index(
            w,
            self.substream_index,
            ctx.b_substreams_present,
            "substream_index",
        )
    }
}

/// A parsed `ac4_substream_info_ajoc()` (§6.2.1.9): one A-JOC coded
/// substream's TOC fields.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4SubstreamInfoAjoc {
    pub(super) b_lfe: bool,
    pub(super) b_static_dmx: bool,
    pub(super) n_fullband_dmx_signals: u8,
    pub(super) dmx_assignment: Option<Ac4BedObjectAssignment>,
    pub(super) oamd_common_data: Option<Ac4OamdCommonData>,
    pub(super) n_fullband_upmix_signals: u16,
    pub(super) upmix_assignment: Ac4BedObjectAssignment,
    pub(super) sf_multiplier: Option<u8>,
    pub(super) bitrate_indicator: Option<u8>,
    pub(super) bitrate_indicator_bits: Option<u8>,
    pub(super) b_audio_ndot: Vec<bool>,
    pub(super) substream_index: Option<u32>,
}

impl Ac4SubstreamInfoAjoc {
    fn parse(c: &mut Cursor<'_>, ctx: SubstreamContext) -> Result<Self> {
        let b_lfe = c.flag("b_lfe")?;
        let b_static_dmx = c.flag("b_static_dmx")?;
        let (n_fullband_dmx_signals, dmx_assignment) = if b_static_dmx {
            (N_STATIC_DMX_SIGNALS, None)
        } else {
            let n = c.u8(N_FULLBAND_DMX_MINUS1_BITS, "n_fullband_dmx_signals_minus1")? + 1;
            let assignment = Ac4BedObjectAssignment::parse(c, u16::from(n))?;
            (n, Some(assignment))
        };
        let oamd_common_data = if c.flag("b_oamd_common_data_present")? {
            Some(Ac4OamdCommonData::parse(c)?)
        } else {
            None
        };
        let n = c.extended(N_FULLBAND_UPMIX_MINUS1, "n_fullband_upmix_signals")? + 1;
        let n_fullband_upmix_signals = u16::try_from(n).map_err(|_| {
            inconsistent(
                "n_fullband_upmix_signals",
                u64::from(n),
                "upmix signal count exceeds u16",
            )
        })?;
        let upmix_assignment = Ac4BedObjectAssignment::parse(c, n_fullband_upmix_signals)?;
        let rate = CodedRate::parse(c, ctx.toc.fs_index)?;
        Ok(Self {
            b_lfe,
            b_static_dmx,
            n_fullband_dmx_signals,
            dmx_assignment,
            oamd_common_data,
            n_fullband_upmix_signals,
            upmix_assignment,
            sf_multiplier: rate.sf_multiplier,
            bitrate_indicator: rate.bitrate_indicator,
            bitrate_indicator_bits: rate.bitrate_indicator_bits,
            b_audio_ndot: read_flags(c, ctx.frame_rate_factor, "b_audio_ndot")?,
            substream_index: read_present_index(c, ctx.b_substreams_present, "substream_index")?,
        })
    }

    fn write(&self, w: &mut Sink, ctx: SubstreamContext) -> Result<()> {
        w.flag(self.b_lfe, "b_lfe")?;
        w.flag(self.b_static_dmx, "b_static_dmx")?;
        match &self.dmx_assignment {
            Some(assignment) if !self.b_static_dmx => {
                w.bits(
                    minus_one(
                        u16::from(self.n_fullband_dmx_signals),
                        "n_fullband_dmx_signals",
                    )?,
                    N_FULLBAND_DMX_MINUS1_BITS,
                    "n_fullband_dmx_signals_minus1",
                )?;
                assignment.write(w, u16::from(self.n_fullband_dmx_signals))?;
            }
            None if self.b_static_dmx && self.n_fullband_dmx_signals == N_STATIC_DMX_SIGNALS => {}
            _ => {
                return Err(inconsistent(
                    "n_fullband_dmx_signals",
                    u64::from(self.n_fullband_dmx_signals),
                    "the downmix signals do not match b_static_dmx",
                ));
            }
        }
        w.flag(
            self.oamd_common_data.is_some(),
            "b_oamd_common_data_present",
        )?;
        if let Some(oamd) = &self.oamd_common_data {
            oamd.write(w)?;
        }
        let upmix_minus1 = minus_one(self.n_fullband_upmix_signals, "n_fullband_upmix_signals")?;
        w.extended(
            upmix_minus1 as u32,
            N_FULLBAND_UPMIX_MINUS1,
            "n_fullband_upmix_signals",
        )?;
        self.upmix_assignment
            .write(w, self.n_fullband_upmix_signals)?;
        CodedRate {
            sf_multiplier: self.sf_multiplier,
            bitrate_indicator: self.bitrate_indicator,
            bitrate_indicator_bits: self.bitrate_indicator_bits,
        }
        .write(w, ctx.toc.fs_index)?;
        write_flags(w, &self.b_audio_ndot, ctx.frame_rate_factor, "b_audio_ndot")?;
        write_present_index(
            w,
            self.substream_index,
            ctx.b_substreams_present,
            "substream_index",
        )
    }
}

fn minus_one(n: u16, what: &'static str) -> Result<u64> {
    n.checked_sub(1)
        .map(u64::from)
        .ok_or_else(|| inconsistent(what, 0, "there is at least one signal"))
}

/// The speakers of a bed that starts in an [`Ac4ObjectAssignment::Bed`]
/// substream (§6.2.1.11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Ac4BedAssignment {
    /// `bed_chan_assign_code` (3 bits, Table 62).
    ChannelAssignCode(u8),
    /// `nonstd_bed_channel_assignment_flag[]` (17 flags, Table 64): the element
    /// with index 0, sent first, is the most significant bit.
    NonstdFlags(u32),
    /// `std_bed_channel_assignment_flag[]` (10 flags, Table 65): the element
    /// with index 0, sent first, is the most significant bit.
    StdFlags(u16),
}

impl Ac4BedAssignment {
    fn parse(c: &mut Cursor<'_>) -> Result<Self> {
        Ok(match read_bed_flags(c, true)? {
            BedFlags::Code(code) => Self::ChannelAssignCode(code),
            BedFlags::Nonstd(flags) => Self::NonstdFlags(flags),
            BedFlags::Std(flags) => Self::StdFlags(flags),
            BedFlags::NoFlags => {
                return Err(inconsistent("bed", 0, "a direct-coded bed has flags"));
            }
        })
    }

    fn write(self, w: &mut Sink) -> Result<()> {
        let flags = match self {
            Self::ChannelAssignCode(code) => BedFlags::Code(code),
            Self::NonstdFlags(flags) => BedFlags::Nonstd(flags),
            Self::StdFlags(flags) => BedFlags::Std(flags),
        };
        write_bed_flags(w, flags, true)
    }
}

/// The objects of a direct-coded substream (§6.2.1.11).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Ac4ObjectAssignment {
    /// `b_dynamic_objects`: dynamic objects.
    Dynamic {
        /// `b_lfe`: the first object is an LFE channel.
        b_lfe: bool,
    },
    /// `b_bed_objects`: a bed, with its speakers when it starts here
    /// (`b_bed_start`); `None` continues the bed of an earlier substream.
    Bed(Option<Ac4BedAssignment>),
    /// `b_isf`: intermediate spatial format objects, with `isf_config`
    /// (Table 61) when they start here (`b_isf_start`).
    Isf(Option<u8>),
    /// None of them: the `res_bytes` bytes of `reserved_data`, up to 15.
    Reserved(Vec<u8>),
}

impl Ac4ObjectAssignment {
    fn parse(c: &mut Cursor<'_>) -> Result<Self> {
        if c.flag("b_dynamic_objects")? {
            return Ok(Self::Dynamic {
                b_lfe: c.flag("b_lfe")?,
            });
        }
        if c.flag("b_bed_objects")? {
            return Ok(Self::Bed(if c.flag("b_bed_start")? {
                Some(Ac4BedAssignment::parse(c)?)
            } else {
                None
            }));
        }
        if c.flag("b_isf")? {
            return Ok(Self::Isf(if c.flag("b_isf_start")? {
                Some(c.u8(ISF_CONFIG_BITS, "isf_config")?)
            } else {
                None
            }));
        }
        let res_bytes = c.bits(RES_BYTES_BITS, "res_bytes")?;
        Ok(Self::Reserved(c.bytes(res_bytes, "reserved_data")?))
    }

    fn write(&self, w: &mut Sink) -> Result<()> {
        w.flag(matches!(self, Self::Dynamic { .. }), "b_dynamic_objects")?;
        if let Self::Dynamic { b_lfe } = self {
            return w.flag(*b_lfe, "b_lfe");
        }
        w.flag(matches!(self, Self::Bed(_)), "b_bed_objects")?;
        if let Self::Bed(start) = self {
            w.flag(start.is_some(), "b_bed_start")?;
            return start.map_or(Ok(()), |bed| bed.write(w));
        }
        w.flag(matches!(self, Self::Isf(_)), "b_isf")?;
        if let Self::Isf(start) = self {
            w.flag(start.is_some(), "b_isf_start")?;
            return start.map_or(Ok(()), |isf_config| {
                w.bits(u64::from(isf_config), ISF_CONFIG_BITS, "isf_config")
            });
        }
        if let Self::Reserved(bytes) = self {
            w.bits(bytes.len() as u64, RES_BYTES_BITS, "res_bytes")?;
            w.bytes(bytes, "reserved_data")?;
        }
        Ok(())
    }
}

/// A parsed `ac4_substream_info_obj()` (§6.2.1.11): one directly coded
/// (object) substream's TOC fields.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4SubstreamInfoObj {
    pub(super) n_objects_code: u8,
    pub(super) assignment: Ac4ObjectAssignment,
    pub(super) sf_multiplier: Option<u8>,
    pub(super) bitrate_indicator: Option<u8>,
    pub(super) bitrate_indicator_bits: Option<u8>,
    pub(super) b_audio_ndot: Vec<bool>,
    pub(super) substream_index: Option<u32>,
}

impl Ac4SubstreamInfoObj {
    fn parse(c: &mut Cursor<'_>, ctx: SubstreamContext) -> Result<Self> {
        let n_objects_code = c.u8(N_OBJECTS_CODE_BITS, "n_objects_code")?;
        let assignment = Ac4ObjectAssignment::parse(c)?;
        let rate = CodedRate::parse(c, ctx.toc.fs_index)?;
        Ok(Self {
            n_objects_code,
            assignment,
            sf_multiplier: rate.sf_multiplier,
            bitrate_indicator: rate.bitrate_indicator,
            bitrate_indicator_bits: rate.bitrate_indicator_bits,
            b_audio_ndot: read_flags(c, ctx.frame_rate_factor, "b_audio_ndot")?,
            substream_index: read_present_index(c, ctx.b_substreams_present, "substream_index")?,
        })
    }

    fn write(&self, w: &mut Sink, ctx: SubstreamContext) -> Result<()> {
        w.bits(
            u64::from(self.n_objects_code),
            N_OBJECTS_CODE_BITS,
            "n_objects_code",
        )?;
        self.assignment.write(w)?;
        CodedRate {
            sf_multiplier: self.sf_multiplier,
            bitrate_indicator: self.bitrate_indicator,
            bitrate_indicator_bits: self.bitrate_indicator_bits,
        }
        .write(w, ctx.toc.fs_index)?;
        write_flags(w, &self.b_audio_ndot, ctx.frame_rate_factor, "b_audio_ndot")?;
        write_present_index(
            w,
            self.substream_index,
            ctx.b_substreams_present,
            "substream_index",
        )
    }
}

/// Kind of a substream inside a group (§6.2.1.6: channel-coded, A-JOC coded
/// or directly coded).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Ac4SubstreamKind {
    /// `ac4_substream_info_chan()` (channel-based audio).
    Channel(Ac4SubstreamInfoChan),
    /// `ac4_substream_info_ajoc()` (A-JOC coded objects).
    Ajoc(Ac4SubstreamInfoAjoc),
    /// `ac4_substream_info_obj()` (direct-coded objects).
    Object(Ac4SubstreamInfoObj),
}

/// `oamd_substream_info()` (§6.2.1.13): the object audio metadata substream of
/// a group of objects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4OamdSubstreamInfo {
    pub(super) b_oamd_ndot: bool,
    pub(super) substream_index: Option<u32>,
}

toc_getters!(Ac4OamdSubstreamInfo {
    b_oamd_ndot -> bool, "`b_oamd_ndot`: the substream decodes without preceding frames.";
    substream_index -> Option<u32>, "`substream_index`, present when `b_substreams_present` is set.";
});

/// A parsed `ac4_substream_group_info()` (§6.2.1.6).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4SubstreamGroupInfo {
    pub(super) b_substreams_present: bool,
    pub(super) b_hsf_ext: bool,
    pub(super) n_lf_substreams: u16,
    pub(super) oamd_substream: Option<Ac4OamdSubstreamInfo>,
    pub(super) substreams: Vec<Ac4SubstreamKind>,
    pub(super) hsf_ext_substream_indices: Vec<u32>,
    pub(super) content_type: Option<Ac4ContentType>,
}

impl Ac4SubstreamGroupInfo {
    /// Parse `ac4_substream_group_info()` (§6.2.1.6). `frame_rate_factor` is
    /// that of the presentation the group belongs to.
    pub(super) fn parse(c: &mut Cursor<'_>, toc: Context, frame_rate_factor: u8) -> Result<Self> {
        let b_substreams_present = c.flag("b_substreams_present")?;
        let ctx = SubstreamContext {
            toc,
            b_substreams_present,
            frame_rate_factor,
        };
        let b_hsf_ext = c.flag("b_hsf_ext")?;
        let n_lf_substreams = if c.flag("b_single_substream")? {
            1
        } else {
            let n = c.extended(N_LF_SUBSTREAMS_MINUS2, "n_lf_substreams")? + N_LF_SUBSTREAMS_BASE;
            u16::try_from(n).map_err(|_| {
                inconsistent(
                    "n_lf_substreams",
                    u64::from(n),
                    "substream count exceeds u16",
                )
            })?
        };
        let b_channel_coded = c.flag("b_channel_coded")?;
        let oamd_substream = if !b_channel_coded && c.flag("b_oamd_substream")? {
            Some(Ac4OamdSubstreamInfo {
                b_oamd_ndot: c.flag("b_oamd_ndot")?,
                substream_index: read_present_index(
                    c,
                    b_substreams_present,
                    "oamd substream_index",
                )?,
            })
        } else {
            None
        };
        let mut substreams = Vec::new();
        let mut hsf_ext_substream_indices = Vec::new();
        for _ in 0..n_lf_substreams {
            substreams.push(if b_channel_coded {
                Ac4SubstreamKind::Channel(Ac4SubstreamInfoChan::parse(c, ctx)?)
            } else if c.flag("b_ajoc")? {
                Ac4SubstreamKind::Ajoc(Ac4SubstreamInfoAjoc::parse(c, ctx)?)
            } else {
                Ac4SubstreamKind::Object(Ac4SubstreamInfoObj::parse(c, ctx)?)
            });
            if b_hsf_ext && b_substreams_present {
                hsf_ext_substream_indices.push(read_substream_index(c, "hsf_ext substream_index")?);
            }
        }
        Ok(Self {
            b_substreams_present,
            b_hsf_ext,
            n_lf_substreams,
            oamd_substream,
            substreams,
            hsf_ext_substream_indices,
            content_type: Ac4ContentType::parse_optional(c)?,
        })
    }

    /// Write what [`Self::parse`] reads.
    pub(super) fn write(&self, w: &mut Sink, toc: Context, frame_rate_factor: u8) -> Result<()> {
        let ctx = SubstreamContext {
            toc,
            b_substreams_present: self.b_substreams_present,
            frame_rate_factor,
        };
        let b_channel_coded = self.b_channel_coded();
        w.flag(self.b_substreams_present, "b_substreams_present")?;
        w.flag(self.b_hsf_ext, "b_hsf_ext")?;
        ensure(
            self.substreams.len() == usize::from(self.n_lf_substreams)
                && self.n_lf_substreams > 0
                && self
                    .substreams
                    .iter()
                    .all(|s| matches!(s, Ac4SubstreamKind::Channel(_)) == b_channel_coded),
            "n_lf_substreams",
            "the substreams of a group are counted, and channel-coded all or none",
        )?;
        let n = u32::from(self.n_lf_substreams);
        w.flag(n == 1, "b_single_substream")?;
        if let Some(minus2) = n.checked_sub(N_LF_SUBSTREAMS_BASE) {
            w.extended(minus2, N_LF_SUBSTREAMS_MINUS2, "n_lf_substreams")?;
        }
        w.flag(b_channel_coded, "b_channel_coded")?;
        ensure(
            !b_channel_coded || self.oamd_substream.is_none(),
            "oamd_substream_info",
            "a channel-coded group has no OAMD substream",
        )?;
        if !b_channel_coded {
            w.flag(self.oamd_substream.is_some(), "b_oamd_substream")?;
        }
        if let Some(oamd) = &self.oamd_substream {
            w.flag(oamd.b_oamd_ndot, "b_oamd_ndot")?;
            write_present_index(
                w,
                oamd.substream_index,
                self.b_substreams_present,
                "oamd substream_index",
            )?;
        }
        let n_hsf = if self.b_hsf_ext && self.b_substreams_present {
            self.substreams.len()
        } else {
            0
        };
        ensure(
            self.hsf_ext_substream_indices.len() == n_hsf,
            "hsf_ext substream_index",
            "there is one index per substream when b_hsf_ext and b_substreams_present are set",
        )?;
        let mut hsf = self.hsf_ext_substream_indices.iter();
        for substream in &self.substreams {
            match substream {
                Ac4SubstreamKind::Channel(chan) => chan.write(w, ctx)?,
                Ac4SubstreamKind::Ajoc(ajoc) => {
                    w.flag(true, "b_ajoc")?;
                    ajoc.write(w, ctx)?;
                }
                Ac4SubstreamKind::Object(obj) => {
                    w.flag(false, "b_ajoc")?;
                    obj.write(w, ctx)?;
                }
            }
            if let Some(index) = hsf.next() {
                write_substream_index(w, *index, "hsf_ext substream_index")?;
            }
        }
        Ac4ContentType::write_optional(self.content_type.as_ref(), w)
    }
}

impl Ac4SubstreamInfoChan {
    /// Classified `channel_mode` (Table 56).
    #[must_use]
    pub fn channel_mode(&self) -> ChannelMode {
        self.channel_mode
    }

    /// `b_4_back_channels_present`, present for the wider `channel_mode`
    /// codes only (§6.2.1.8).
    #[must_use]
    pub fn b_4_back_channels_present(&self) -> Option<bool> {
        self.b_4_back_channels_present
    }

    /// `b_centre_present`, present for the wider `channel_mode` codes only.
    #[must_use]
    pub fn b_centre_present(&self) -> Option<bool> {
        self.b_centre_present
    }

    /// `top_channels_present`, present for the wider `channel_mode` codes only.
    #[must_use]
    pub fn top_channels_present(&self) -> Option<u8> {
        self.top_channels_present
    }

    /// `sf_multiplier` when `b_sf_multiplier` is set (48 kHz base only).
    #[must_use]
    pub fn sf_multiplier(&self) -> Option<u8> {
        self.sf_multiplier
    }

    /// `bitrate_indicator` when `b_bitrate_info` is set.
    #[must_use]
    pub fn bitrate_indicator(&self) -> Option<u8> {
        self.bitrate_indicator
    }

    /// `add_ch_base`, present for the wider `channel_mode` codes only.
    #[must_use]
    pub fn add_ch_base(&self) -> Option<bool> {
        self.add_ch_base
    }

    /// `b_audio_ndot`, `frame_rate_factor` entries.
    #[must_use]
    pub fn b_audio_ndot(&self) -> &[bool] {
        &self.b_audio_ndot
    }
}

impl Ac4SubstreamInfoAjoc {
    /// `b_lfe` (§6.2.1.9).
    #[must_use]
    pub fn b_lfe(&self) -> bool {
        self.b_lfe
    }

    /// `b_static_dmx` (§6.2.1.9).
    #[must_use]
    pub fn b_static_dmx(&self) -> bool {
        self.b_static_dmx
    }

    /// `n_fullband_dmx_signals` (`n_fullband_dmx_signals_minus1 + 1`, or 5
    /// for a static downmix).
    #[must_use]
    pub fn n_fullband_dmx_signals(&self) -> u8 {
        self.n_fullband_dmx_signals
    }

    /// `n_fullband_upmix_signals` (`n_fullband_upmix_signals_minus1 + 1`).
    #[must_use]
    pub fn n_fullband_upmix_signals(&self) -> u16 {
        self.n_fullband_upmix_signals
    }

    /// `sf_multiplier` when `b_sf_multiplier` is set (48 kHz base only).
    #[must_use]
    pub fn sf_multiplier(&self) -> Option<u8> {
        self.sf_multiplier
    }

    /// `bitrate_indicator` when `b_bitrate_info` is set.
    #[must_use]
    pub fn bitrate_indicator(&self) -> Option<u8> {
        self.bitrate_indicator
    }

    /// `b_audio_ndot`, `frame_rate_factor` entries.
    #[must_use]
    pub fn b_audio_ndot(&self) -> &[bool] {
        &self.b_audio_ndot
    }
}

impl Ac4SubstreamInfoObj {
    /// `sf_multiplier` when `b_sf_multiplier` is set (48 kHz base only).
    #[must_use]
    pub fn sf_multiplier(&self) -> Option<u8> {
        self.sf_multiplier
    }

    /// `bitrate_indicator` when `b_bitrate_info` is set.
    #[must_use]
    pub fn bitrate_indicator(&self) -> Option<u8> {
        self.bitrate_indicator
    }

    /// `b_audio_ndot`, `frame_rate_factor` entries.
    #[must_use]
    pub fn b_audio_ndot(&self) -> &[bool] {
        &self.b_audio_ndot
    }
}

impl Ac4SubstreamGroupInfo {
    /// `b_substreams_present` (§6.2.1.6).
    #[must_use]
    pub fn b_substreams_present(&self) -> bool {
        self.b_substreams_present
    }

    /// `b_hsf_ext` (§6.2.1.6).
    #[must_use]
    pub fn b_hsf_ext(&self) -> bool {
        self.b_hsf_ext
    }

    /// `n_lf_substreams` (§6.2.1.6).
    #[must_use]
    pub fn n_lf_substreams(&self) -> u16 {
        self.n_lf_substreams
    }

    /// The substreams of the group, in TOC order.
    #[must_use]
    pub fn substreams(&self) -> &[Ac4SubstreamKind] {
        &self.substreams
    }

    /// Whether the group is channel-coded: its substreams are all
    /// [`Ac4SubstreamKind::Channel`] when `n_lf_substreams` is non-zero
    /// (the TOC's `b_channel_coded` selects the per-substream syntax, so the
    /// kind is authoritative).
    #[must_use]
    pub fn b_channel_coded(&self) -> bool {
        matches!(self.substreams.first(), Some(Ac4SubstreamKind::Channel(_)))
    }

    /// The `content_type()` of the group, when `b_content_type` is set.
    #[must_use]
    pub fn content_type(&self) -> Option<&Ac4ContentType> {
        self.content_type.as_ref()
    }
}

impl Ac4SubstreamKind {
    /// The substream's `bitrate_indicator`, whichever kind it is.
    #[must_use]
    pub fn bitrate_indicator(&self) -> Option<u8> {
        match self {
            Ac4SubstreamKind::Channel(s) => s.bitrate_indicator,
            Ac4SubstreamKind::Ajoc(s) => s.bitrate_indicator,
            Ac4SubstreamKind::Object(s) => s.bitrate_indicator,
        }
    }

    /// The substream's `sf_multiplier`, whichever kind it is.
    #[must_use]
    pub fn sf_multiplier(&self) -> Option<u8> {
        match self {
            Ac4SubstreamKind::Channel(s) => s.sf_multiplier,
            Ac4SubstreamKind::Ajoc(s) => s.sf_multiplier,
            Ac4SubstreamKind::Object(s) => s.sf_multiplier,
        }
    }
}

toc_getters!(Ac4SubstreamInfoChan {
    sus_ver -> Option<bool>, "`sus_ver`, present in a `bitstream_version` 1 TOC only (§6.2.1.6).";
    channel_mode_code -> u32, "The value of `channel_mode`, which tells reserved modes apart.";
    bitrate_indicator_bits -> Option<u8>, "The 3 or 5 bits `bitrate_indicator` was sent in: TS 103 190-1 Table 90 gives `0b100` and `0b00100` different meanings.";
    substream_index -> Option<u32>, "`substream_index`, present when the group's `b_substreams_present` is set.";
});

toc_getters!(Ac4SubstreamInfoAjoc {
    bitrate_indicator_bits -> Option<u8>, "The 3 or 5 bits `bitrate_indicator` was sent in: TS 103 190-1 Table 90 gives `0b100` and `0b00100` different meanings.";
    substream_index -> Option<u32>, "`substream_index`, present when the group's `b_substreams_present` is set.";
});

toc_getters!(ref Ac4SubstreamInfoAjoc {
    upmix_assignment -> Ac4BedObjectAssignment, "`bed_dyn_obj_assignment(n_fullband_upmix_signals)`: the objects of the full decode.";
});

impl Ac4SubstreamInfoAjoc {
    /// `bed_dyn_obj_assignment(n_fullband_dmx_signals)`: the objects of the
    /// core decode, absent for a static downmix.
    #[must_use]
    pub fn dmx_assignment(&self) -> Option<&Ac4BedObjectAssignment> {
        self.dmx_assignment.as_ref()
    }

    /// `oamd_common_data()`, when `b_oamd_common_data_present` is set.
    #[must_use]
    pub fn oamd_common_data(&self) -> Option<&Ac4OamdCommonData> {
        self.oamd_common_data.as_ref()
    }
}

toc_getters!(Ac4SubstreamInfoObj {
    n_objects_code -> u8, "`n_objects_code` (Table 60).";
    bitrate_indicator_bits -> Option<u8>, "The 3 or 5 bits `bitrate_indicator` was sent in: TS 103 190-1 Table 90 gives `0b100` and `0b00100` different meanings.";
    substream_index -> Option<u32>, "`substream_index`, present when the group's `b_substreams_present` is set.";
});

toc_getters!(ref Ac4SubstreamInfoObj {
    assignment -> Ac4ObjectAssignment, "The kind and the speakers of the objects.";
});

impl Ac4SubstreamGroupInfo {
    /// The `oamd_substream_info()` of a group of objects, when
    /// `b_oamd_substream` is set.
    #[must_use]
    pub fn oamd_substream(&self) -> Option<&Ac4OamdSubstreamInfo> {
        self.oamd_substream.as_ref()
    }

    /// `substream_index` of the `ac4_hsf_ext_substream_info()` after each
    /// substream (§6.2.1.14); empty unless both `b_hsf_ext` and
    /// `b_substreams_present` are set.
    #[must_use]
    pub fn hsf_ext_substream_indices(&self) -> &[u32] {
        &self.hsf_ext_substream_indices
    }
}
