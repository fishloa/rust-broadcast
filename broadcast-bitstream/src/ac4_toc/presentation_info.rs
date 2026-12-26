//! `ac4_presentation_info()` and `ac4_substream_info()` (ETSI TS 103 190-2
//! V1.3.1 §6.2.1.2, ETSI TS 103 190-1 V1.4.1 §4.2.3.2 and §4.2.3.6): the
//! presentations of a `bitstream_version` 0 or 1 TOC.
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-ac4-toc.md`,
//! `private/specs-verified/etsi/ac4/ts-103-190-1-v1.4.1-ac4-toc.md`. Built
//! from the specification alone.

use super::Context;
use super::bit::{Cursor, Extended, Sink, ensure, inconsistent};
use super::channels::ChannelMode;
use super::presentation::{
    Ac4FrameRateMultiply, Ac4PresentationConfigExtInfo, CONFIG_EMDF_ONLY, nests_presentation,
    read_add_emdf, read_md_compat, read_presentation_config, read_presentation_id,
    read_presentation_version, write_add_emdf, write_md_compat, write_presentation_config,
    write_presentation_id, write_presentation_version,
};
use super::substreams::{
    AddChBase, CodedRate, read_channel_mode_prefix, read_flags, write_channel_mode_prefix,
    write_flags,
};
use super::syntax::{Ac4ContentType, Ac4EmdfInfo, read_substream_index, write_substream_index};
use crate::error::Result;
use alloc::vec::Vec;

/// `ac4_substream_info()` elements of each `presentation_config` that has a
/// layout (Table 85: 5 is the main substream alone).
const SUBSTREAMS: [usize; 6] = [2, 2, 2, 3, 3, 1];
/// `channel_mode` after its four-bit prefix `0b1111`: 3 bits, extended by
/// `variable_bits(2)` (TS 103 190-1 Table 88).
const CHANNEL_MODE_LONG: Extended = Extended::new(3, 2);
const CHANNEL_MODE_LONG_BASE: u32 = 0b111_1000;

/// `ac4_presentation_info()` (TS 103 190-2 §6.2.1.2): a presentation of a
/// `bitstream_version` 0 or 1 TOC.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4PresentationInfo {
    pub(super) presentation_config: Option<u16>,
    pub(super) presentation_version: u8,
    pub(super) md_compat: Option<u8>,
    pub(super) presentation_id: Option<u32>,
    pub(super) frame_rate_multiply: Ac4FrameRateMultiply,
    pub(super) emdf: Option<Ac4EmdfInfo>,
    pub(super) b_hsf_ext: bool,
    pub(super) hsf_ext_substream_index: Option<u32>,
    pub(super) substreams: Vec<Ac4SubstreamInfo>,
    pub(super) config_ext_info: Option<Ac4PresentationConfigExtInfo>,
    pub(super) b_pre_virtualized: bool,
    pub(super) b_add_emdf_substreams: bool,
    pub(super) add_emdf_info: Vec<Ac4EmdfInfo>,
}

/// `ac4_substream_info()` (TS 103 190-1 §4.2.3.6, Table 9): one substream of
/// an [`Ac4PresentationInfo`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4SubstreamInfo {
    pub(super) channel_mode: ChannelMode,
    pub(super) channel_mode_code: u32,
    pub(super) sf_multiplier: Option<u8>,
    pub(super) bitrate_indicator: Option<u8>,
    pub(super) bitrate_indicator_bits: Option<u8>,
    pub(super) add_ch_base: Option<bool>,
    pub(super) content_type: Option<Ac4ContentType>,
    pub(super) b_iframe: Vec<bool>,
    pub(super) substream_index: u32,
}

impl Ac4PresentationInfo {
    /// A presentation up to the end of `presentation_version()`, with nothing
    /// of the body that `presentation_config` 6 leaves out.
    fn without_body(
        presentation_config: Option<u16>,
        presentation_version: u8,
        add_emdf_info: Vec<Ac4EmdfInfo>,
    ) -> Self {
        Self {
            presentation_config,
            presentation_version,
            md_compat: None,
            presentation_id: None,
            frame_rate_multiply: Ac4FrameRateMultiply::NONE,
            emdf: None,
            b_hsf_ext: false,
            hsf_ext_substream_index: None,
            substreams: Vec::new(),
            config_ext_info: None,
            b_pre_virtualized: false,
            b_add_emdf_substreams: true,
            add_emdf_info,
        }
    }

    pub(super) fn parse(c: &mut Cursor<'_>, ctx: Context) -> Result<Self> {
        let single = c.flag("b_single_substream")?;
        let presentation_config = read_presentation_config(c, single)?;
        let presentation_version = read_presentation_version(c)?;
        if presentation_config == Some(CONFIG_EMDF_ONLY) {
            let add_emdf_info = read_add_emdf(c, true)?;
            return Ok(Self::without_body(
                presentation_config,
                presentation_version,
                add_emdf_info,
            ));
        }
        let mut info = Self::without_body(presentation_config, presentation_version, Vec::new());
        info.md_compat = Some(read_md_compat(c)?);
        info.presentation_id = read_presentation_id(c)?;
        info.frame_rate_multiply = Ac4FrameRateMultiply::parse(c, ctx.frame_rate_index)?;
        let factor = info.frame_rate_multiply.frame_rate_factor();
        info.emdf = Some(Ac4EmdfInfo::parse(c, "presentation emdf_info")?);
        if let Some(config) = presentation_config {
            info.b_hsf_ext = c.flag("b_hsf_ext")?;
            if let Some(n) = SUBSTREAMS.get(usize::from(config)) {
                for sus in 0..*n {
                    info.substreams
                        .push(Ac4SubstreamInfo::parse(c, ctx, factor)?);
                    if sus == 0 && info.b_hsf_ext {
                        info.hsf_ext_substream_index =
                            Some(read_substream_index(c, "hsf_ext substream_index")?);
                    }
                }
            } else {
                info.config_ext_info = Some(Ac4PresentationConfigExtInfo::parse(
                    c,
                    ctx,
                    nests_presentation(ctx, config),
                )?);
            }
        } else {
            info.substreams
                .push(Ac4SubstreamInfo::parse(c, ctx, factor)?);
        }
        info.b_pre_virtualized = c.flag("b_pre_virtualized")?;
        info.b_add_emdf_substreams = c.flag("b_add_emdf_substreams")?;
        info.add_emdf_info = read_add_emdf(c, info.b_add_emdf_substreams)?;
        Ok(info)
    }

    /// Write what [`Self::parse`] reads.
    pub(super) fn write(&self, w: &mut Sink, ctx: Context) -> Result<()> {
        let single = self.presentation_config.is_none();
        w.flag(single, "b_single_substream")?;
        write_presentation_config(w, self.presentation_config, single)?;
        write_presentation_version(w, self.presentation_version)?;
        if self.presentation_config == Some(CONFIG_EMDF_ONLY) {
            let bare = Self::without_body(
                self.presentation_config,
                self.presentation_version,
                self.add_emdf_info.clone(),
            );
            ensure(
                *self == bare,
                "presentation_config",
                "presentation_config 6 carries EMDF substreams only",
            )?;
            return write_add_emdf(w, &self.add_emdf_info, true);
        }
        let (Some(md_compat), Some(emdf)) = (self.md_compat, self.emdf) else {
            return Err(inconsistent(
                "ac4_presentation_info",
                0,
                "the presentation has no md_compat or no emdf_info()",
            ));
        };
        write_md_compat(w, md_compat)?;
        write_presentation_id(w, self.presentation_id)?;
        self.frame_rate_multiply.write(w, ctx.frame_rate_index)?;
        emdf.write(w)?;
        self.write_substreams(w, ctx)?;
        w.flag(self.b_pre_virtualized, "b_pre_virtualized")?;
        w.flag(self.b_add_emdf_substreams, "b_add_emdf_substreams")?;
        write_add_emdf(w, &self.add_emdf_info, self.b_add_emdf_substreams)
    }

    fn write_substreams(&self, w: &mut Sink, ctx: Context) -> Result<()> {
        let config = self.presentation_config;
        let n = config.map_or(1, |config| {
            SUBSTREAMS.get(usize::from(config)).copied().unwrap_or(0)
        });
        ensure(
            self.substreams.len() == n && self.config_ext_info.is_some() == (n == 0),
            "presentation_config",
            "the substreams do not match presentation_config",
        )?;
        ensure(
            (config.is_some() || !self.b_hsf_ext)
                && self.hsf_ext_substream_index.is_some() == (self.b_hsf_ext && n > 0),
            "b_hsf_ext",
            "ac4_hsf_ext_substream_info() does not match b_hsf_ext",
        )?;
        if config.is_some() {
            w.flag(self.b_hsf_ext, "b_hsf_ext")?;
        }
        if let (Some(ext), Some(config)) = (&self.config_ext_info, config) {
            ext.write(w, ctx, nests_presentation(ctx, config))?;
        }
        let factor = self.frame_rate_multiply.frame_rate_factor();
        for (sus, substream) in self.substreams.iter().enumerate() {
            substream.write(w, ctx, factor)?;
            if let (0, Some(index)) = (sus, self.hsf_ext_substream_index) {
                write_substream_index(w, index, "hsf_ext substream_index")?;
            }
        }
        Ok(())
    }

    /// `b_single_substream`: the presentation is one substream and has no
    /// `presentation_config`.
    #[must_use]
    pub fn b_single_substream(&self) -> bool {
        self.presentation_config.is_none()
    }

    /// The `emdf_info()` of the presentation, absent for the EMDF-only
    /// `presentation_config` 6.
    #[must_use]
    pub fn emdf(&self) -> Option<&Ac4EmdfInfo> {
        self.emdf.as_ref()
    }

    /// The `ac4_substream_info()` elements in order; Table 85 gives the role
    /// of each by `presentation_config`.
    #[must_use]
    pub fn substreams(&self) -> &[Ac4SubstreamInfo] {
        &self.substreams
    }

    /// `presentation_config_ext_info()`, present for a `presentation_config`
    /// above 6.
    #[must_use]
    pub fn config_ext_info(&self) -> Option<&Ac4PresentationConfigExtInfo> {
        self.config_ext_info.as_ref()
    }

    /// The `emdf_info()` records of the `n_add_emdf_substreams` loop.
    #[must_use]
    pub fn add_emdf_info(&self) -> &[Ac4EmdfInfo] {
        &self.add_emdf_info
    }
}

toc_getters!(Ac4PresentationInfo {
    presentation_config -> Option<u16>, "`presentation_config` (Table 85), absent when `b_single_substream` is set.";
    presentation_version -> u8, "`presentation_version()` (TS 103 190-1 §4.2.3.3).";
    md_compat -> Option<u8>, "`md_compat` (TS 103 190-1 Table 86), absent for the EMDF-only `presentation_config` 6.";
    presentation_id -> Option<u32>, "`presentation_id`, present when `b_presentation_id` is set.";
    frame_rate_multiply -> Ac4FrameRateMultiply, "`frame_rate_multiply_info()`.";
    b_hsf_ext -> bool, "`b_hsf_ext`; `false` for a single substream, which has no such flag.";
    hsf_ext_substream_index -> Option<u32>, "`substream_index` of the `ac4_hsf_ext_substream_info()` that belongs to the first substream, present when `b_hsf_ext` is set and `presentation_config` is below 6.";
    b_pre_virtualized -> bool, "`b_pre_virtualized`.";
    b_add_emdf_substreams -> bool, "`b_add_emdf_substreams`; implied by `presentation_config` 6.";
});

/// Classify a `channel_mode` of Table 88: the codes above `0b1111101` are
/// reserved there, whatever Table 56 of TS 103 190-2 makes of their value.
fn classify(code: u32) -> ChannelMode {
    const RESERVED_FIRST: u32 = 0b111_1110;
    if code < RESERVED_FIRST {
        ChannelMode::from_raw(u64::from(code))
    } else {
        ChannelMode::reserved(code)
    }
}

impl Ac4SubstreamInfo {
    fn parse(c: &mut Cursor<'_>, ctx: Context, frame_rate_factor: u8) -> Result<Self> {
        let code = match read_channel_mode_prefix(c)? {
            Some(code) => code,
            None => CHANNEL_MODE_LONG_BASE + c.extended(CHANNEL_MODE_LONG, "channel_mode")?,
        };
        let rate = CodedRate::parse(c, ctx.fs_index)?;
        let add_ch_base = AddChBase::parse(c, code)?;
        let content_type = Ac4ContentType::parse_optional(c)?;
        let b_iframe = read_flags(c, frame_rate_factor, "b_iframe")?;
        Ok(Self {
            channel_mode: classify(code),
            channel_mode_code: code,
            sf_multiplier: rate.sf_multiplier,
            bitrate_indicator: rate.bitrate_indicator,
            bitrate_indicator_bits: rate.bitrate_indicator_bits,
            add_ch_base,
            content_type,
            b_iframe,
            substream_index: read_substream_index(c, "substream_index")?,
        })
    }

    fn write(&self, w: &mut Sink, ctx: Context, frame_rate_factor: u8) -> Result<()> {
        ensure(
            self.channel_mode == classify(self.channel_mode_code),
            "channel_mode",
            "channel_mode does not match its code",
        )?;
        if let Some(long) = write_channel_mode_prefix(w, self.channel_mode_code)? {
            w.extended(long, CHANNEL_MODE_LONG, "channel_mode")?;
        }
        CodedRate {
            sf_multiplier: self.sf_multiplier,
            bitrate_indicator: self.bitrate_indicator,
            bitrate_indicator_bits: self.bitrate_indicator_bits,
        }
        .write(w, ctx.fs_index)?;
        AddChBase::write(w, self.channel_mode_code, self.add_ch_base)?;
        Ac4ContentType::write_optional(self.content_type.as_ref(), w)?;
        write_flags(w, &self.b_iframe, frame_rate_factor, "b_iframe")?;
        write_substream_index(w, self.substream_index, "substream_index")
    }

    /// The `content_type()`, when `b_content_type` is set.
    #[must_use]
    pub fn content_type(&self) -> Option<&Ac4ContentType> {
        self.content_type.as_ref()
    }

    /// `b_iframe`, `frame_rate_factor` entries.
    #[must_use]
    pub fn b_iframe(&self) -> &[bool] {
        &self.b_iframe
    }
}

toc_getters!(Ac4SubstreamInfo {
    channel_mode -> ChannelMode, "`channel_mode` classified by TS 103 190-1 Table 88.";
    channel_mode_code -> u32, "The value of `channel_mode`, which tells reserved modes apart.";
    sf_multiplier -> Option<u8>, "`sf_multiplier` when `b_sf_multiplier` is set (48 kHz base only).";
    bitrate_indicator -> Option<u8>, "`bitrate_indicator` when `b_bitrate_info` is set.";
    bitrate_indicator_bits -> Option<u8>, "The 3 or 5 bits `bitrate_indicator` was sent in: Table 90 gives `0b100` and `0b00100` different meanings.";
    add_ch_base -> Option<bool>, "`add_ch_base`, present for the 7.x modes with additional channels.";
    substream_index -> u32, "`substream_index`: the first of the substream's `frame_rate_factor` entries in `substream_index_table()`.";
});
