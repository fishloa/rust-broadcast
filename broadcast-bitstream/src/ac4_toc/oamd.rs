//! `oamd_common_data()` (ETSI TS 103 190-2 V1.3.1 §6.2.8.1) and the elements of
//! its additional data: `trim()` (§6.2.8.9), `bed_render_info()` (§6.2.8.8),
//! `stereo_dmx_coeff()` (§6.2.8.8a), the top channel downmix tools (§6.2.8.13
//! to §6.2.8.16, §6.2.9.9, §6.2.9.10) and `headphone()` (§6.2.8.9a).
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-oamd-common-data.md`.
//! Built from the specification alone: the real stream has no object audio.

use super::bit::{Cursor, Extended, Sink, ensure, inconsistent};
use crate::error::Result;
use alloc::vec::Vec;

/// `master_screen_size_ratio_code`.
const SCREEN_SIZE_RATIO_BITS: u32 = 5;
/// `add_data_bytes_minus1`: 1 bit, extended by `variable_bits(2)`.
const ADD_DATA_BYTES_MINUS1: Extended = Extended::new(1, 2);
/// `trim()`: `warp_mode`, `reserved` and `global_trim_mode`.
const TRIM_MODE_BITS: u32 = 2;
/// The `global_trim_mode` that carries a configuration per layout, and how
/// many there are (`NUM_TRIM_CONFIGS`, §6.3.9.10.4).
const GLOBAL_TRIM_MODE_CUSTOM: u8 = 0b10;
const NUM_TRIM_CONFIGS: usize = 9;
/// `trim_centre`, `trim_surround`, `trim_height` and the balance amounts.
const TRIM_BITS: u32 = 4;
/// Every downmix gain and mix gain code but `lfe_mixgain`.
const GAIN_BITS: u32 = 3;
const LFE_MIXGAIN_BITS: u32 = 5;
const PREFERRED_DMX_METHOD_BITS: u32 = 2;
const HP_OPERATION_MODE_BITS: u32 = 3;
/// The `hp_operation_mode` values with `b_head_track_disable_all`: near, far.
const HP_MODES_WITH_HEAD_TRACK: [u8; 2] = [0b001, 0b010];

/// Read a flag and, when it is set, the element it announces.
fn optional<T>(
    c: &mut Cursor<'_>,
    flag: &'static str,
    read: impl FnOnce(&mut Cursor<'_>) -> Result<T>,
) -> Result<Option<T>> {
    if c.flag(flag)? {
        read(c).map(Some)
    } else {
        Ok(None)
    }
}

/// Write what [`optional`] reads.
fn write_optional<T>(
    w: &mut Sink,
    flag: &'static str,
    value: Option<&T>,
    write: impl FnOnce(&T, &mut Sink) -> Result<()>,
) -> Result<()> {
    w.flag(value.is_some(), flag)?;
    value.map_or(Ok(()), |value| write(value, w))
}

fn optional_gain(c: &mut Cursor<'_>, flag: &'static str, what: &'static str) -> Result<Option<u8>> {
    optional(c, flag, |c| c.u8(GAIN_BITS, what))
}

fn write_optional_gain(
    w: &mut Sink,
    flag: &'static str,
    gain: Option<u8>,
    what: &'static str,
) -> Result<()> {
    write_optional(w, flag, gain.as_ref(), |gain, w| {
        w.bits(u64::from(*gain), GAIN_BITS, what)
    })
}

/// `oamd_common_data()` (§6.2.8.1): the properties all objects of a substream
/// group share.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4OamdCommonData {
    pub(super) master_screen_size_ratio_code: Option<u8>,
    pub(super) b_bed_object_chan_distribute: bool,
    pub(super) additional_data: Option<Ac4OamdAdditionalData>,
}

impl Ac4OamdCommonData {
    pub(super) fn parse(c: &mut Cursor<'_>) -> Result<Self> {
        let master_screen_size_ratio_code = if c.flag("b_default_screen_size_ratio")? {
            None
        } else {
            Some(c.u8(SCREEN_SIZE_RATIO_BITS, "master_screen_size_ratio_code")?)
        };
        Ok(Self {
            master_screen_size_ratio_code,
            b_bed_object_chan_distribute: c.flag("b_bed_object_chan_distribute")?,
            additional_data: optional(c, "b_additional_data", Ac4OamdAdditionalData::parse)?,
        })
    }

    pub(super) fn write(&self, w: &mut Sink) -> Result<()> {
        w.flag(
            self.master_screen_size_ratio_code.is_none(),
            "b_default_screen_size_ratio",
        )?;
        if let Some(code) = self.master_screen_size_ratio_code {
            w.bits(
                u64::from(code),
                SCREEN_SIZE_RATIO_BITS,
                "master_screen_size_ratio_code",
            )?;
        }
        w.flag(
            self.b_bed_object_chan_distribute,
            "b_bed_object_chan_distribute",
        )?;
        write_optional(
            w,
            "b_additional_data",
            self.additional_data.as_ref(),
            Ac4OamdAdditionalData::write,
        )
    }

    /// The additional data, when `b_additional_data` is set.
    #[must_use]
    pub fn additional_data(&self) -> Option<&Ac4OamdAdditionalData> {
        self.additional_data.as_ref()
    }
}

toc_getters!(Ac4OamdCommonData {
    master_screen_size_ratio_code -> Option<u8>, "`master_screen_size_ratio_code` (§6.3.9.2.3), absent for the default ratio.";
    b_bed_object_chan_distribute -> bool, "`b_bed_object_chan_distribute` (§6.3.9.2.4).";
});

/// The additional data of an [`Ac4OamdCommonData`]. Its elements are present as
/// long as bits of `add_data_bytes` are left; what remains after them is
/// `add_data`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4OamdAdditionalData {
    pub(super) add_data_bytes: u32,
    pub(super) trim: Option<Ac4Trim>,
    pub(super) bed_render_info: Option<Ac4BedRenderInfo>,
    pub(super) headphone: Option<Ac4HeadphoneInfo>,
    pub(super) add_data_leading: u8,
    pub(super) add_data: Vec<u8>,
}

impl Ac4OamdAdditionalData {
    fn parse(outer: &mut Cursor<'_>) -> Result<Self> {
        let add_data_bytes = outer.extended(ADD_DATA_BYTES_MINUS1, "add_data_bytes")? + 1;
        let bytes = outer.bytes(u64::from(add_data_bytes), "oamd_common_data add_data")?;
        let mut c = Cursor::new(&bytes);
        let trim = optional(&mut c, "b_trim_present", Ac4Trim::parse)?;
        let bed_render_info = if c.is_empty() {
            None
        } else {
            optional(&mut c, "b_bed_render_info", Ac4BedRenderInfo::parse)?
        };
        let headphone = if c.is_empty() {
            None
        } else {
            optional(&mut c, "b_headphone", Ac4HeadphoneInfo::parse)?
        };
        let (add_data_leading, add_data) = c.tail("add_data")?;
        Ok(Self {
            add_data_bytes,
            trim,
            bed_render_info,
            headphone,
            add_data_leading,
            add_data,
        })
    }

    fn write(&self, w: &mut Sink) -> Result<()> {
        let minus1 = self.add_data_bytes.checked_sub(1).ok_or_else(|| {
            inconsistent(
                "add_data_bytes",
                0,
                "the additional data has at least a byte",
            )
        })?;
        let mut body = Sink::default();
        write_optional(
            &mut body,
            "b_trim_present",
            self.trim.as_ref(),
            Ac4Trim::write,
        )?;
        if self.has_room(&body) || self.bed_render_info.is_some() {
            write_optional(
                &mut body,
                "b_bed_render_info",
                self.bed_render_info.as_ref(),
                Ac4BedRenderInfo::write,
            )?;
        }
        if self.has_room(&body) || self.headphone.is_some() {
            write_optional(
                &mut body,
                "b_headphone",
                self.headphone.as_ref(),
                Ac4HeadphoneInfo::write,
            )?;
        }
        body.byte_align(self.add_data_leading, "add_data")?;
        body.bytes(&self.add_data, "add_data")?;
        let body = body.into_vec();
        ensure(
            body.len() as u64 == u64::from(self.add_data_bytes),
            "add_data_bytes",
            "the additional data does not have the length it declares",
        )?;
        w.extended(minus1, ADD_DATA_BYTES_MINUS1, "add_data_bytes")?;
        w.bytes(&body, "add_data")
    }

    /// Whether bits of `add_data_bytes` are left after what `body` holds.
    fn has_room(&self, body: &Sink) -> bool {
        (body.bits_written() as u64) < u64::from(self.add_data_bytes) * u64::from(u8::BITS)
    }

    /// `trim()`, when `b_trim_present` is set.
    #[must_use]
    pub fn trim(&self) -> Option<&Ac4Trim> {
        self.trim.as_ref()
    }

    /// `bed_render_info()`, when `b_bed_render_info` is set.
    #[must_use]
    pub fn bed_render_info(&self) -> Option<&Ac4BedRenderInfo> {
        self.bed_render_info.as_ref()
    }

    /// The whole bytes that end `add_data`.
    #[must_use]
    pub fn add_data(&self) -> &[u8] {
        &self.add_data
    }
}

toc_getters!(Ac4OamdAdditionalData {
    add_data_bytes -> u32, "`add_data_bytes`: the length of everything in this structure, in bytes.";
    headphone -> Option<Ac4HeadphoneInfo>, "`headphone()`, when `b_headphone` is set.";
    add_data_leading -> u8, "The value of the 0 to 7 bits of `add_data` before its whole bytes.";
});

/// `trim()` (§6.2.8.9).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4Trim {
    pub(super) warp_mode: u8,
    pub(super) reserved: u8,
    pub(super) global_trim_mode: u8,
    pub(super) configs: Vec<Ac4TrimConfig>,
}

impl Ac4Trim {
    fn parse(c: &mut Cursor<'_>) -> Result<Self> {
        let warp_mode = c.u8(TRIM_MODE_BITS, "warp_mode")?;
        let reserved = c.u8(TRIM_MODE_BITS, "trim reserved")?;
        let global_trim_mode = c.u8(TRIM_MODE_BITS, "global_trim_mode")?;
        let mut configs = Vec::new();
        if global_trim_mode == GLOBAL_TRIM_MODE_CUSTOM {
            for _ in 0..NUM_TRIM_CONFIGS {
                configs.push(Ac4TrimConfig::parse(c)?);
            }
        }
        Ok(Self {
            warp_mode,
            reserved,
            global_trim_mode,
            configs,
        })
    }

    fn write(&self, w: &mut Sink) -> Result<()> {
        w.bits(u64::from(self.warp_mode), TRIM_MODE_BITS, "warp_mode")?;
        w.bits(u64::from(self.reserved), TRIM_MODE_BITS, "trim reserved")?;
        w.bits(
            u64::from(self.global_trim_mode),
            TRIM_MODE_BITS,
            "global_trim_mode",
        )?;
        let expected = if self.global_trim_mode == GLOBAL_TRIM_MODE_CUSTOM {
            NUM_TRIM_CONFIGS
        } else {
            0
        };
        ensure(
            self.configs.len() == expected,
            "NUM_TRIM_CONFIGS",
            "the trim configurations do not match global_trim_mode",
        )?;
        self.configs.iter().try_for_each(|config| config.write(w))
    }

    /// The nine trim configurations, present when `global_trim_mode` is 2.
    #[must_use]
    pub fn configs(&self) -> &[Ac4TrimConfig] {
        &self.configs
    }
}

toc_getters!(Ac4Trim {
    warp_mode -> u8, "`warp_mode` (§6.3.9.10.2).";
    reserved -> u8, "The 2 `reserved` bits after `warp_mode`.";
    global_trim_mode -> u8, "`global_trim_mode` (§6.3.9.10.3).";
});

/// One trim configuration of an [`Ac4Trim`] (§6.2.8.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Ac4TrimConfig {
    /// `b_default_trim` is set.
    Default,
    /// `b_disable_trim` is set.
    Disabled,
    /// The elements `trim_balance_presence[]` announces.
    Custom {
        /// `trim_centre` (Table 116).
        centre: Option<u8>,
        /// `trim_surround`.
        surround: Option<u8>,
        /// `trim_height`.
        height: Option<u8>,
        /// `bal3D_Y_sign_tb_code` and `bal3D_Y_amount_tb`: top and bottom planes.
        top_bottom: Option<Ac4TrimBalance>,
        /// `bal3D_Y_sign_lis_code` and `bal3D_Y_amount_lis`: listener plane.
        listener: Option<Ac4TrimBalance>,
    },
}

/// A front to back balance of an [`Ac4TrimConfig`] (§6.3.9.10.11 to
/// §6.3.9.10.14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4TrimBalance {
    pub(super) towards_back: bool,
    pub(super) amount: u8,
}

toc_getters!(Ac4TrimBalance {
    towards_back -> bool, "The sign code: balance towards the back of the room when set, towards the front when clear.";
    amount -> u8, "The 4-bit amount.";
});

impl Ac4TrimBalance {
    fn parse(c: &mut Cursor<'_>) -> Result<Self> {
        Ok(Self {
            towards_back: c.flag("bal3D_Y_sign_code")?,
            amount: c.u8(TRIM_BITS, "bal3D_Y_amount")?,
        })
    }

    fn write(&self, w: &mut Sink) -> Result<()> {
        w.flag(self.towards_back, "bal3D_Y_sign_code")?;
        w.bits(u64::from(self.amount), TRIM_BITS, "bal3D_Y_amount")
    }
}

impl Ac4TrimConfig {
    fn parse(c: &mut Cursor<'_>) -> Result<Self> {
        if c.flag("b_default_trim")? {
            return Ok(Self::Default);
        }
        if c.flag("b_disable_trim")? {
            return Ok(Self::Disabled);
        }
        // §3.4: an array is sent element by element, the lowest index first.
        let has_listener = c.flag("trim_balance_presence")?;
        let has_top_bottom = c.flag("trim_balance_presence")?;
        let has_height = c.flag("trim_balance_presence")?;
        let has_surround = c.flag("trim_balance_presence")?;
        let has_centre = c.flag("trim_balance_presence")?;
        let trim = |c: &mut Cursor<'_>, present: bool, what| {
            present.then(|| c.u8(TRIM_BITS, what)).transpose()
        };
        Ok(Self::Custom {
            centre: trim(c, has_centre, "trim_centre")?,
            surround: trim(c, has_surround, "trim_surround")?,
            height: trim(c, has_height, "trim_height")?,
            top_bottom: has_top_bottom
                .then(|| Ac4TrimBalance::parse(c))
                .transpose()?,
            listener: has_listener.then(|| Ac4TrimBalance::parse(c)).transpose()?,
        })
    }

    fn write(&self, w: &mut Sink) -> Result<()> {
        w.flag(matches!(self, Self::Default), "b_default_trim")?;
        if matches!(self, Self::Default) {
            return Ok(());
        }
        w.flag(matches!(self, Self::Disabled), "b_disable_trim")?;
        let Self::Custom {
            centre,
            surround,
            height,
            top_bottom,
            listener,
        } = self
        else {
            return Ok(());
        };
        let presence = [
            listener.is_some(),
            top_bottom.is_some(),
            height.is_some(),
            surround.is_some(),
            centre.is_some(),
        ];
        for present in presence {
            w.flag(present, "trim_balance_presence")?;
        }
        for (trim, what) in [
            (centre, "trim_centre"),
            (surround, "trim_surround"),
            (height, "trim_height"),
        ] {
            if let Some(trim) = trim {
                w.bits(u64::from(*trim), TRIM_BITS, what)?;
            }
        }
        for balance in [top_bottom, listener].into_iter().flatten() {
            balance.write(w)?;
        }
        Ok(())
    }
}

/// `bed_render_info()` (§6.2.8.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4BedRenderInfo {
    pub(super) stereo_downmix: Option<Ac4StereoDownmix>,
    pub(super) bed_downmix: Option<Ac4BedDownmix>,
}

toc_getters!(Ac4BedRenderInfo {
    stereo_downmix -> Option<Ac4StereoDownmix>, "`stereo_dmx_coeff()`, when `b_stereo_dmx_coeff` is set.";
    bed_downmix -> Option<Ac4BedDownmix>, "The channel downmix gains, when `b_cdmx_data_present` is set.";
});

impl Ac4BedRenderInfo {
    fn parse(c: &mut Cursor<'_>) -> Result<Self> {
        Ok(Self {
            stereo_downmix: optional(c, "b_stereo_dmx_coeff", Ac4StereoDownmix::parse)?,
            bed_downmix: optional(c, "b_cdmx_data_present", Ac4BedDownmix::parse)?,
        })
    }

    fn write(&self, w: &mut Sink) -> Result<()> {
        write_optional(
            w,
            "b_stereo_dmx_coeff",
            self.stereo_downmix.as_ref(),
            Ac4StereoDownmix::write,
        )?;
        write_optional(
            w,
            "b_cdmx_data_present",
            self.bed_downmix.as_ref(),
            Ac4BedDownmix::write,
        )
    }
}

/// `stereo_dmx_coeff()` (§6.2.8.8a).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4StereoDownmix {
    pub(super) loro_centre_mixgain: u8,
    pub(super) loro_surround_mixgain: u8,
    pub(super) ltrt_centre_mixgain: Option<u8>,
    pub(super) ltrt_surround_mixgain: Option<u8>,
    pub(super) lfe_mixgain: Option<u8>,
    pub(super) preferred_dmx_method: u8,
}

toc_getters!(Ac4StereoDownmix {
    loro_centre_mixgain -> u8, "`loro_centre_mixgain`.";
    loro_surround_mixgain -> u8, "`loro_surround_mixgain`.";
    ltrt_centre_mixgain -> Option<u8>, "`ltrt_centre_mixgain`, when `b_ltrt_mixinfo` is set.";
    ltrt_surround_mixgain -> Option<u8>, "`ltrt_surround_mixgain`, when `b_ltrt_mixinfo` is set.";
    lfe_mixgain -> Option<u8>, "`lfe_mixgain`, when `b_lfe_mixinfo` is set.";
    preferred_dmx_method -> u8, "`preferred_dmx_method`.";
});

impl Ac4StereoDownmix {
    fn parse(c: &mut Cursor<'_>) -> Result<Self> {
        let loro_centre_mixgain = c.u8(GAIN_BITS, "loro_centre_mixgain")?;
        let loro_surround_mixgain = c.u8(GAIN_BITS, "loro_surround_mixgain")?;
        let ltrt = optional(c, "b_ltrt_mixinfo", |c| {
            Ok((
                c.u8(GAIN_BITS, "ltrt_centre_mixgain")?,
                c.u8(GAIN_BITS, "ltrt_surround_mixgain")?,
            ))
        })?;
        Ok(Self {
            loro_centre_mixgain,
            loro_surround_mixgain,
            ltrt_centre_mixgain: ltrt.map(|(centre, _)| centre),
            ltrt_surround_mixgain: ltrt.map(|(_, surround)| surround),
            lfe_mixgain: optional(c, "b_lfe_mixinfo", |c| {
                c.u8(LFE_MIXGAIN_BITS, "lfe_mixgain")
            })?,
            preferred_dmx_method: c.u8(PREFERRED_DMX_METHOD_BITS, "preferred_dmx_method")?,
        })
    }

    fn write(&self, w: &mut Sink) -> Result<()> {
        w.bits(
            u64::from(self.loro_centre_mixgain),
            GAIN_BITS,
            "loro_centre_mixgain",
        )?;
        w.bits(
            u64::from(self.loro_surround_mixgain),
            GAIN_BITS,
            "loro_surround_mixgain",
        )?;
        ensure(
            self.ltrt_centre_mixgain.is_some() == self.ltrt_surround_mixgain.is_some(),
            "b_ltrt_mixinfo",
            "the two LtRt gains are sent together",
        )?;
        w.flag(self.ltrt_centre_mixgain.is_some(), "b_ltrt_mixinfo")?;
        for gain in [self.ltrt_centre_mixgain, self.ltrt_surround_mixgain]
            .into_iter()
            .flatten()
        {
            w.bits(u64::from(gain), GAIN_BITS, "ltrt_mixgain")?;
        }
        write_optional(w, "b_lfe_mixinfo", self.lfe_mixgain.as_ref(), |gain, w| {
            w.bits(u64::from(*gain), LFE_MIXGAIN_BITS, "lfe_mixgain")
        })?;
        w.bits(
            u64::from(self.preferred_dmx_method),
            PREFERRED_DMX_METHOD_BITS,
            "preferred_dmx_method",
        )
    }
}

/// The channel downmix gains of an [`Ac4BedRenderInfo`] (§6.2.8.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4BedDownmix {
    pub(super) gain_w_to_f_code: Option<u8>,
    pub(super) gain_b4_to_b2_code: Option<u8>,
    pub(super) top_middle: Option<Ac4TopDownmix>,
    pub(super) top_back: Option<Ac4TopDownmix>,
    pub(super) top_front: Option<Ac4TopDownmix>,
    pub(super) gain_tfb_to_tm_code: Option<u8>,
}

toc_getters!(Ac4BedDownmix {
    gain_w_to_f_code -> Option<u8>, "`gain_w_to_f_code`, when `b_cdmx_w_to_f` is set.";
    gain_b4_to_b2_code -> Option<u8>, "`gain_b4_to_b2_code`, when `b_cdmx_b4_to_b2` is set.";
    top_middle -> Option<Ac4TopDownmix>, "The `t2` tools, when `b_tm_ch_present` is set.";
    top_back -> Option<Ac4TopDownmix>, "The `tb` tools, when `b_tb_ch_present` is set.";
    top_front -> Option<Ac4TopDownmix>, "The `tf` tools, when `b_tf_ch_present` is set.";
    gain_tfb_to_tm_code -> Option<u8>, "`gain_tfb_to_tm_code`, when `b_cdmx_tfb_to_tm` is set; it needs top front or top back channels.";
});

impl Ac4BedDownmix {
    fn parse(c: &mut Cursor<'_>) -> Result<Self> {
        let gain_w_to_f_code = optional_gain(c, "b_cdmx_w_to_f", "gain_w_to_f_code")?;
        let gain_b4_to_b2_code = optional_gain(c, "b_cdmx_b4_to_b2", "gain_b4_to_b2_code")?;
        let top_middle = optional(c, "b_tm_ch_present", Ac4TopDownmix::parse)?;
        let top_back = optional(c, "b_tb_ch_present", Ac4TopDownmix::parse)?;
        let top_front = optional(c, "b_tf_ch_present", Ac4TopDownmix::parse)?;
        let gain_tfb_to_tm_code = if top_back.is_some() || top_front.is_some() {
            optional_gain(c, "b_cdmx_tfb_to_tm", "gain_tfb_to_tm_code")?
        } else {
            None
        };
        Ok(Self {
            gain_w_to_f_code,
            gain_b4_to_b2_code,
            top_middle,
            top_back,
            top_front,
            gain_tfb_to_tm_code,
        })
    }

    fn write(&self, w: &mut Sink) -> Result<()> {
        write_optional_gain(
            w,
            "b_cdmx_w_to_f",
            self.gain_w_to_f_code,
            "gain_w_to_f_code",
        )?;
        write_optional_gain(
            w,
            "b_cdmx_b4_to_b2",
            self.gain_b4_to_b2_code,
            "gain_b4_to_b2_code",
        )?;
        for (tools, flag) in [
            (&self.top_middle, "b_tm_ch_present"),
            (&self.top_back, "b_tb_ch_present"),
            (&self.top_front, "b_tf_ch_present"),
        ] {
            write_optional(w, flag, tools.as_ref(), Ac4TopDownmix::write)?;
        }
        let has_gain = self.top_back.is_some() || self.top_front.is_some();
        ensure(
            has_gain || self.gain_tfb_to_tm_code.is_none(),
            "gain_tfb_to_tm_code",
            "the gain needs top front or top back channels",
        )?;
        if has_gain {
            write_optional_gain(
                w,
                "b_cdmx_tfb_to_tm",
                self.gain_tfb_to_tm_code,
                "gain_tfb_to_tm_code",
            )?;
        }
        Ok(())
    }
}

/// The two downmix tools of a pair of top channels: into a layout with front,
/// side and back channels (`tool_*_to_f_s_b()`), and into one with front and
/// side channels (`tool_*_to_f_s()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4TopDownmix {
    pub(super) to_front_side_back: Option<Ac4DownmixGain>,
    pub(super) to_front_side: Option<Ac4DownmixGain>,
}

toc_getters!(Ac4TopDownmix {
    to_front_side_back -> Option<Ac4DownmixGain>, "`tool_*_to_f_s_b()`, when its flag is set.";
    to_front_side -> Option<Ac4DownmixGain>, "`tool_*_to_f_s()`, when its flag is set; never [`Ac4DownmixGain::Back`].";
});

/// Where a pair of top channels is mixed to, with the 3-bit gain code of that
/// path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Ac4DownmixGain {
    /// To the front channels: `gain_t2a_code`, or `gain_t2d_code` for top back.
    Front(u8),
    /// To the side channels: `gain_t2b_code`, or `gain_t2e_code` for top back.
    Side(u8),
    /// To the back channels: `gain_t2c_code`, or `gain_t2f_code` for top back.
    Back(u8),
}

impl Ac4DownmixGain {
    fn parse(c: &mut Cursor<'_>, has_back: bool) -> Result<Self> {
        let path = if c.flag("b_top_to_front")? {
            Self::Front
        } else if !has_back || c.flag("b_top_to_side")? {
            Self::Side
        } else {
            Self::Back
        };
        c.u8(GAIN_BITS, "gain_t2_code").map(path)
    }

    fn write(&self, w: &mut Sink, has_back: bool) -> Result<()> {
        w.flag(matches!(self, Self::Front(_)), "b_top_to_front")?;
        let gain = match self {
            Self::Front(gain) => gain,
            Self::Side(gain) => {
                if has_back {
                    w.flag(true, "b_top_to_side")?;
                }
                gain
            }
            Self::Back(gain) => {
                ensure(
                    has_back,
                    "gain_t2_code",
                    "the layout of this tool has no back channels",
                )?;
                w.flag(false, "b_top_to_side")?;
                gain
            }
        };
        w.bits(u64::from(*gain), GAIN_BITS, "gain_t2_code")
    }
}

impl Ac4TopDownmix {
    fn parse(c: &mut Cursor<'_>) -> Result<Self> {
        Ok(Self {
            to_front_side_back: optional(c, "b_cdmx_to_f_s_b", |c| Ac4DownmixGain::parse(c, true))?,
            to_front_side: optional(c, "b_cdmx_to_f_s", |c| Ac4DownmixGain::parse(c, false))?,
        })
    }

    fn write(&self, w: &mut Sink) -> Result<()> {
        write_optional(
            w,
            "b_cdmx_to_f_s_b",
            self.to_front_side_back.as_ref(),
            |gain, w| gain.write(w, true),
        )?;
        write_optional(
            w,
            "b_cdmx_to_f_s",
            self.to_front_side.as_ref(),
            |gain, w| gain.write(w, false),
        )
    }
}

/// `headphone()` (§6.2.8.9a).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4HeadphoneInfo {
    pub(super) hp_operation_mode: u8,
    pub(super) b_head_track_disable_all: Option<bool>,
}

toc_getters!(Ac4HeadphoneInfo {
    hp_operation_mode -> u8, "`hp_operation_mode` (Table 120a).";
    b_head_track_disable_all -> Option<bool>, "`b_head_track_disable_all`, present for the default near and far modes 1 and 2.";
});

impl Ac4HeadphoneInfo {
    fn parse(c: &mut Cursor<'_>) -> Result<Self> {
        let hp_operation_mode = c.u8(HP_OPERATION_MODE_BITS, "hp_operation_mode")?;
        let b_head_track_disable_all = if HP_MODES_WITH_HEAD_TRACK.contains(&hp_operation_mode) {
            Some(c.flag("b_head_track_disable_all")?)
        } else {
            None
        };
        Ok(Self {
            hp_operation_mode,
            b_head_track_disable_all,
        })
    }

    fn write(&self, w: &mut Sink) -> Result<()> {
        w.bits(
            u64::from(self.hp_operation_mode),
            HP_OPERATION_MODE_BITS,
            "hp_operation_mode",
        )?;
        ensure(
            self.b_head_track_disable_all.is_some()
                == HP_MODES_WITH_HEAD_TRACK.contains(&self.hp_operation_mode),
            "b_head_track_disable_all",
            "the flag is sent for hp_operation_mode 1 and 2 only",
        )?;
        self.b_head_track_disable_all
            .map_or(Ok(()), |flag| w.flag(flag, "b_head_track_disable_all"))
    }
}
