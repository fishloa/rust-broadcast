//! `ac4_substream_group_info()` and the per-substream info elements
//! (ETSI TS 103 190-2 V1.3.1 §6.2.1.6 to §6.2.1.14).
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-ac4-toc.md`
//! §6.2.1.6–§6.2.1.14.

use super::bit::Cursor;
use super::channels::ChannelMode;
use super::syntax::Ac4ContentType;
use crate::error::Result;

/// `channel_mode` codes carrying the extra layout fields in
/// `ac4_substream_info_chan()` (§6.2.1.8).
const B4_BACK_CHANNELS_FIRST: u64 = 0b11111100;
const B4_BACK_CHANNELS_LAST: u64 = 0b111111101;
const FLAG_BITS: u32 = 1;

/// The per-substream `bitrate_indicator` width (Table 90: 3 or 5 bits; the
/// first 3-bit code's low bit 1 selects the 5-bit form — TS 103 190-1 §4.3.3.7.5).
const BITRATE_INDICATOR_FIRST_BITS: u32 = 3;
const BITRATE_INDICATOR_NARROW_BITS: u32 = 2;
/// Widths of the per-substream syntax elements (§6.2.1.8–§6.2.1.11).
const CHANNEL_MODE_WIDE_BITS: u32 = 2;
const CHANNEL_MODE_LONG_BITS: u32 = 3;
const TOP_CHANNELS_PRESENT_BITS: u32 = 2;
const SUBSTREAM_INDEX_BITS: u32 = 2;
const N_FULLBAND_DMX_MINUS1_BITS: u32 = 4;
const N_FULLBAND_UMX_MINUS1_BITS: u32 = 4;
const N_OBJECTS_CODE_BITS: u32 = 3;
const BED_CHAN_ASSIGN_CODE_BITS: u32 = 3;
const NONSTD_BED_FLAGS_BITS: u32 = 17;
const STD_BED_FLAGS_BITS: u32 = 10;
const ISF_CONFIG_BITS: u32 = 3;
const RES_BYTES_BITS: u32 = 4;
/// `substream_index` value `3` adds `variable_bits(2)` (§6.2.1.8).
const SUBSTREAM_INDEX_EXTENDED: u64 = 3;
/// `n_lf_substreams_minus2` + 2 (§6.2.1.6); the value `5` adds
/// `variable_bits(2)`.
const N_LF_SUBSTREAMS_BASE: u32 = 2;
/// `channel_mode` VLC values of the `ac4_substream_info_chan()` extra fields
/// (§6.2.1.8): the 4-bit and 7-bit prefixes.
const CHANNEL_MODE_MONO: u64 = 0b0;
const CHANNEL_MODE_STEREO: u64 = 0b10;
const N_LF_SUBSTREAMS_MINUS2_BITS: u32 = 2;
/// `n_lf_substreams == 5` adds `variable_bits(2)` (§6.2.1.6).
const N_LF_SUBSTREAMS_VAR: u32 = 5;
const CHANNEL_MODE_SHORT_PREFIX: u64 = 0b1100;
const CHANNEL_MODE_SHORT_CEILING: u64 = 0b1111;
const CHANNEL_MODE_LONG_PREFIX: u64 = 0b1111000;
const CHANNEL_MODE_EXTENDED: u64 = 0b1111111;
/// `channel_mode` values of Table 56 (`ac4_substream_info_chan()` extra
/// fields, §6.2.1.8).
const ADD_CH_BASE_FIRST: u64 = 0b1111010;
const ADD_CH_BASE_LAST: u64 = 0b1111101;

/// Read `channel_mode` (TS 103 190-2 Table 56 / TS 103 190-1 Table 88 VLC).
fn read_channel_mode(c: &mut Cursor<'_>) -> Result<u64> {
    let mut mode: u64 = if !c.flag("channel_mode")? {
        CHANNEL_MODE_MONO
    } else if !c.flag("channel_mode")? {
        CHANNEL_MODE_STEREO
    } else {
        let four = CHANNEL_MODE_SHORT_PREFIX | c.bits(CHANNEL_MODE_WIDE_BITS, "channel_mode")?;
        if four != CHANNEL_MODE_SHORT_CEILING {
            four
        } else {
            CHANNEL_MODE_LONG_PREFIX | c.bits(CHANNEL_MODE_LONG_BITS, "channel_mode")?
        }
    };
    if mode == CHANNEL_MODE_EXTENDED {
        mode += c.variable_bits(super::VAR_EXTENSION_WIDTH, "channel_mode")?;
    }
    Ok(mode)
}

/// Read `bitrate_indicator` (TS 103 190-1 Table 90): 3 bits, or 5 when the
/// 3-bit code's low bit is 1.
fn read_bitrate_indicator(c: &mut Cursor<'_>) -> Result<u8> {
    let first = c.u8(BITRATE_INDICATOR_FIRST_BITS, "bitrate_indicator")?;
    if first & 1 == 1 {
        let rest = c.u8(BITRATE_INDICATOR_NARROW_BITS, "bitrate_indicator")?;
        u8::try_from((u32::from(first) << BITRATE_INDICATOR_NARROW_BITS) | u32::from(rest)).map_err(
            |_| {
                crate::error::Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                    "bitrate_indicator",
                    u64::from(first),
                    "5-bit indicator exceeds u8",
                ))
            },
        )
    } else {
        Ok(first)
    }
}

/// `substream_index` read form (§6.2.1.8): 2 bits, extended by
/// `variable_bits(2)` at 3.
fn read_substream_index(c: &mut Cursor<'_>) -> Result<u64> {
    let si = c.bits(SUBSTREAM_INDEX_BITS, "substream_index")?;
    if si == SUBSTREAM_INDEX_EXTENDED {
        return Ok(si + c.variable_bits(super::VAR_EXTENSION_WIDTH, "substream_index")?);
    }
    Ok(si)
}

/// A parsed `ac4_substream_info_chan()` (§6.2.1.8): one channel-coded
/// substream's TOC fields.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4SubstreamInfoChan {
    pub(super) channel_mode: ChannelMode,
    pub(super) b_4_back_channels_present: Option<bool>,
    pub(super) b_centre_present: Option<bool>,
    pub(super) top_channels_present: Option<u8>,
    pub(super) sf_multiplier: Option<u8>,
    pub(super) bitrate_indicator: Option<u8>,
    pub(super) add_ch_base: Option<bool>,
    pub(super) b_audio_ndot: alloc::vec::Vec<bool>,
}

fn parse_chan(
    c: &mut Cursor<'_>,
    b_substreams_present: bool,
    fs_index: u8,
    frame_rate_factor: u8,
) -> Result<Ac4SubstreamInfoChan> {
    Ac4SubstreamInfoChan::parse(c, b_substreams_present, fs_index, frame_rate_factor)
}

fn parse_ajoc(
    c: &mut Cursor<'_>,
    b_substreams_present: bool,
    fs_index: u8,
    frame_rate_factor: u8,
) -> Result<Ac4SubstreamInfoAjoc> {
    Ac4SubstreamInfoAjoc::parse(c, b_substreams_present, fs_index, frame_rate_factor)
}

fn parse_obj(
    c: &mut Cursor<'_>,
    b_substreams_present: bool,
    fs_index: u8,
    frame_rate_factor: u8,
) -> Result<Ac4SubstreamInfoObj> {
    Ac4SubstreamInfoObj::parse(c, b_substreams_present, fs_index, frame_rate_factor)
}

impl Ac4SubstreamInfoChan {
    fn parse(
        c: &mut Cursor<'_>,
        b_substreams_present: bool,
        fs_index: u8,
        frame_rate_factor: u8,
    ) -> Result<Self> {
        let raw = read_channel_mode(c)?;
        let channel_mode = ChannelMode::from_raw(raw);
        let (b_4_back_channels_present, b_centre_present, top_channels_present) =
            if (B4_BACK_CHANNELS_FIRST..=B4_BACK_CHANNELS_LAST).contains(&raw) {
                (
                    Some(c.flag("b_4_back_channels_present")?),
                    Some(c.flag("b_centre_present")?),
                    Some(c.u8(TOP_CHANNELS_PRESENT_BITS, "top_channels_present")?),
                )
            } else {
                (None, None, None)
            };
        let sf_multiplier = if fs_index == super::FS_INDEX_48K {
            if c.flag("b_sf_multiplier")? {
                Some(c.u8(FLAG_BITS, "sf_multiplier")?)
            } else {
                None
            }
        } else {
            None
        };
        let bitrate_indicator = if c.flag("b_bitrate_info")? {
            Some(read_bitrate_indicator(c)?)
        } else {
            None
        };
        let add_ch_base = if (ADD_CH_BASE_FIRST..=ADD_CH_BASE_LAST).contains(&raw) {
            Some(c.flag("add_ch_base")?)
        } else {
            None
        };
        let mut b_audio_ndot = alloc::vec::Vec::with_capacity(usize::from(frame_rate_factor));
        for _ in 0..frame_rate_factor {
            b_audio_ndot.push(c.flag("b_audio_ndot")?);
        }
        if b_substreams_present {
            let _ = read_substream_index(c)?;
        }
        Ok(Self {
            channel_mode,
            b_4_back_channels_present,
            b_centre_present,
            top_channels_present,
            sf_multiplier,
            bitrate_indicator,
            add_ch_base,
            b_audio_ndot,
        })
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
    pub(super) n_fullband_upmix_signals: u16,
    pub(super) sf_multiplier: Option<u8>,
    pub(super) bitrate_indicator: Option<u8>,
    pub(super) b_audio_ndot: alloc::vec::Vec<bool>,
}

impl Ac4SubstreamInfoAjoc {
    fn parse(
        c: &mut Cursor<'_>,
        b_substreams_present: bool,
        fs_index: u8,
        frame_rate_factor: u8,
    ) -> Result<Self> {
        let b_lfe = c.flag("b_lfe")?;
        let b_static_dmx = c.flag("b_static_dmx")?;
        let n_fullband_dmx_signals = if b_static_dmx {
            super::ajoc::N_STATIC_DMX_SIGNALS
        } else {
            let n = c.u8(N_FULLBAND_DMX_MINUS1_BITS, "n_fullband_dmx_signals_minus1")? + 1;
            super::ajoc::bed_dyn_obj_assignment(c, u64::from(n))?;
            n
        };
        if c.flag("b_oamd_common_data_present")? {
            super::ajoc::oamd_common_data(c)?;
        }
        let mut n_up = u32::from(c.u8(
            N_FULLBAND_UMX_MINUS1_BITS,
            "n_fullband_upmix_signals_minus1",
        )?) + 1;
        if n_up == super::ajoc::N_UPMAX {
            n_up += c.variable_bits(super::VAR_WIDE_EXTENSION_WIDTH, "n_fullband_upmix_signals")?
                as u32;
        }
        let n_fullband_upmix_signals = u16::try_from(n_up).map_err(|_| {
            crate::error::Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                "n_fullband_upmix_signals",
                u64::from(n_up),
                "upmix signal count exceeds u16",
            ))
        })?;
        super::ajoc::bed_dyn_obj_assignment(c, u64::from(n_fullband_upmix_signals))?;
        let sf_multiplier = if fs_index == super::FS_INDEX_48K {
            if c.flag("b_sf_multiplier")? {
                Some(c.u8(FLAG_BITS, "sf_multiplier")?)
            } else {
                None
            }
        } else {
            None
        };
        let bitrate_indicator = if c.flag("b_bitrate_info")? {
            Some(read_bitrate_indicator(c)?)
        } else {
            None
        };
        let mut b_audio_ndot = alloc::vec::Vec::with_capacity(usize::from(frame_rate_factor));
        for _ in 0..frame_rate_factor {
            b_audio_ndot.push(c.flag("b_audio_ndot")?);
        }
        if b_substreams_present {
            let _ = read_substream_index(c)?;
        }
        Ok(Self {
            b_lfe,
            b_static_dmx,
            n_fullband_dmx_signals,
            n_fullband_upmix_signals,
            sf_multiplier,
            bitrate_indicator,
            b_audio_ndot,
        })
    }
}

/// A parsed `ac4_substream_info_obj()` (§6.2.1.11): one directly coded
/// (object) substream's TOC fields. The object composition tables are
/// consumed and not retained.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4SubstreamInfoObj {
    pub(super) sf_multiplier: Option<u8>,
    pub(super) bitrate_indicator: Option<u8>,
    pub(super) b_audio_ndot: alloc::vec::Vec<bool>,
}

impl Ac4SubstreamInfoObj {
    fn parse(
        c: &mut Cursor<'_>,
        b_substreams_present: bool,
        fs_index: u8,
        frame_rate_factor: u8,
    ) -> Result<Self> {
        let _n_objects_code = c.bits(N_OBJECTS_CODE_BITS, "n_objects_code")?;
        if c.flag("b_dynamic_objects")? {
            let _ = c.flag("b_lfe")?;
        } else if c.flag("b_bed_objects")? {
            if c.flag("b_bed_start")? {
                if c.flag("b_ch_assign_code")? {
                    let _ = c.bits(BED_CHAN_ASSIGN_CODE_BITS, "bed_chan_assign_code")?;
                } else if c.flag("b_nonstd_bed_channel_assignment_flags_present")? {
                    let _ = c.bits(NONSTD_BED_FLAGS_BITS, "nonstd_bed_channel_assignment_flag")?;
                } else {
                    let _ = c.bits(STD_BED_FLAGS_BITS, "std_bed_channel_assignment_flag")?;
                }
            }
        } else if c.flag("b_isf")? {
            if c.flag("b_isf_start")? {
                let _ = c.bits(ISF_CONFIG_BITS, "isf_config")?;
            }
        } else {
            let res_bytes = c.u8(RES_BYTES_BITS, "res_bytes")?;
            c.skip_bytes(u64::from(res_bytes), "reserved_data")?;
        }
        let sf_multiplier = if fs_index == super::FS_INDEX_48K {
            if c.flag("b_sf_multiplier")? {
                Some(c.u8(FLAG_BITS, "sf_multiplier")?)
            } else {
                None
            }
        } else {
            None
        };
        let bitrate_indicator = if c.flag("b_bitrate_info")? {
            Some(read_bitrate_indicator(c)?)
        } else {
            None
        };
        let mut b_audio_ndot = alloc::vec::Vec::with_capacity(usize::from(frame_rate_factor));
        for _ in 0..frame_rate_factor {
            b_audio_ndot.push(c.flag("b_audio_ndot")?);
        }
        if b_substreams_present {
            let _ = read_substream_index(c)?;
        }
        Ok(Self {
            sf_multiplier,
            bitrate_indicator,
            b_audio_ndot,
        })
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

/// A parsed `ac4_substream_group_info()` (§6.2.1.6).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4SubstreamGroupInfo {
    pub(super) b_substreams_present: bool,
    pub(super) b_hsf_ext: bool,
    pub(super) n_lf_substreams: u16,
    pub(super) substreams: alloc::vec::Vec<Ac4SubstreamKind>,
    pub(super) content_type: Option<Ac4ContentType>,
}

impl Ac4SubstreamGroupInfo {
    /// Parse `ac4_substream_group_info()` (§6.2.1.6). `fs_index` and
    /// `frame_rate_factor` come from the calling presentation.
    pub(super) fn parse(c: &mut Cursor<'_>, fs_index: u8, frame_rate_factor: u8) -> Result<Self> {
        let b_substreams_present = c.flag("b_substreams_present")?;
        let b_hsf_ext = c.flag("b_hsf_ext")?;
        let b_single_substream = c.flag("b_single_substream")?;
        let n_lf_substreams = if b_single_substream {
            1u16
        } else {
            let mut n = u32::from(c.u8(N_LF_SUBSTREAMS_MINUS2_BITS, "n_lf_substreams_minus2")?)
                + N_LF_SUBSTREAMS_BASE;
            if n == super::substreams::N_LF_SUBSTREAMS_VAR {
                n += c.variable_bits(super::VAR_EXTENSION_WIDTH, "n_lf_substreams")? as u32;
            }
            u16::try_from(n).map_err(|_| {
                crate::error::Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                    "n_lf_substreams",
                    u64::from(n),
                    "substream count exceeds u16",
                ))
            })?
        };
        let mut substreams = alloc::vec::Vec::new();
        if c.flag("b_channel_coded")? {
            for _ in 0..n_lf_substreams {
                substreams.push(Ac4SubstreamKind::Channel(parse_chan(
                    c,
                    b_substreams_present,
                    fs_index,
                    frame_rate_factor,
                )?));
                if b_hsf_ext {
                    hsf_ext_substream_info(c, b_substreams_present)?;
                }
            }
        } else {
            if c.flag("b_oamd_substream")? {
                let _ = c.flag("b_oamd_ndot")?;
                if b_substreams_present {
                    let _ = read_substream_index(c)?;
                }
            }
            for _ in 0..n_lf_substreams {
                if c.flag("b_ajoc")? {
                    substreams.push(Ac4SubstreamKind::Ajoc(parse_ajoc(
                        c,
                        b_substreams_present,
                        fs_index,
                        frame_rate_factor,
                    )?));
                    if b_hsf_ext {
                        hsf_ext_substream_info(c, b_substreams_present)?;
                    }
                } else {
                    substreams.push(Ac4SubstreamKind::Object(parse_obj(
                        c,
                        b_substreams_present,
                        fs_index,
                        frame_rate_factor,
                    )?));
                    if b_hsf_ext {
                        hsf_ext_substream_info(c, b_substreams_present)?;
                    }
                }
            }
        }
        let content_type = if c.flag("b_content_type")? {
            Some(Ac4ContentType::parse(c)?)
        } else {
            None
        };
        Ok(Self {
            b_substreams_present,
            b_hsf_ext,
            n_lf_substreams,
            substreams,
            content_type,
        })
    }
}

/// `ac4_hsf_ext_substream_info(b_substreams_present)` (§6.2.1.14).
fn hsf_ext_substream_info(c: &mut Cursor<'_>, b_substreams_present: bool) -> Result<()> {
    if b_substreams_present {
        let _ = read_substream_index(c)?;
    }
    Ok(())
}

/// The `n_lf_substreams == 5` condition that adds `variable_bits(2)`
/// (§6.2.1.6).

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
