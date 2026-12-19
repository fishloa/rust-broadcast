//! `ac4_presentation_v1_info()` and its sub-elements (ETSI TS 103 190-2
//! V1.3.1 §6.2.1.3 to §6.2.1.5, §6.2.1.7, §6.2.1.12) — the
//! `bitstream_version > 1` presentation record.
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-ac4-toc.md`.

use super::bit::Cursor;
use super::substreams::{Ac4SubstreamGroupInfo, Ac4SubstreamKind};
use super::syntax::Ac4EmdfInfo;
use crate::error::{Error, Result};
use alloc::vec::Vec;
use broadcast_core::error::InvalidValue;

/// `presentation_config` values of Table 53 that fix the substream-group
/// count, and the special EMDF-only value 6 and extended value >= 7.
const CONFIG_EMDF_ONLY: u16 = 6;
const CONFIG_EXTENDED_FIRST: u16 = 7;
/// `presentation_config == 5` reads `n_substream_groups_minus2` (2 bits) + 2;
/// the value `5` adds `variable_bits(2)`.
const CONFIG_ARBITRARY: u16 = 5;
const ARBITRARY_GROUPS_VAR: u32 = 5;
const GROUPS_MINUS2_BITS: u32 = 2;
const CONFIG_BITS: u32 = 3;
/// `md_compat` is 3 bits (§6.2.1.3).
const MD_COMPAT_BITS: u32 = 3;
/// `n_add_emdf_substreams` is 2 bits; 0 adds `variable_bits(2) + 4`
/// (§6.2.1.3).
const N_ADD_EMDF_BITS: u32 = 2;
const N_ADD_EMDF_BASE: u64 = 4;

/// `frame_rate_multiply_info()` result (TS 103 190-1 §4.3.3.5): the raw
/// multiplier bits and the derived `frame_rate_factor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4FrameRateMultiply {
    pub(super) b_multiplier: bool,
    pub(super) multiplier_bit: bool,
}

/// `frame_rate_fractions_info()` result (§6.2.4): the fraction the
/// presentation splits its transmission frames by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4FrameRateFraction {
    pub(super) b_frame_rate_fraction: bool,
    pub(super) b_frame_rate_fraction_is_4: bool,
}

/// `ac4_presentation_v1_info()` (§6.2.1.3): a presentation of a
/// `bitstream_version > 1` TOC, with the fields the DSI and substream-group
/// references need.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4PresentationV1Info {
    pub(super) b_single_substream_group: bool,
    pub(super) presentation_config: Option<u16>,
    pub(super) presentation_version: u8,
    pub(super) md_compat: Option<u8>,
    pub(super) b_presentation_id: bool,
    pub(super) presentation_id: Option<u32>,
    pub(super) frame_rate_multiply: Ac4FrameRateMultiply,
    pub(super) frame_rate_fraction: Ac4FrameRateFraction,
    pub(super) frame_rate_factor: u8,
    pub(super) emdf: Option<Ac4EmdfInfo>,
    pub(super) b_presentation_filter: bool,
    pub(super) b_enable_presentation: Option<bool>,
    pub(super) sgi_group_indices: Vec<u64>,
    pub(super) b_multi_pid: bool,
    pub(super) n_substream_groups: u16,
    pub(super) b_pre_virtualized: bool,
    pub(super) b_add_emdf_substreams: bool,
    pub(super) add_emdf_info: Vec<Ac4EmdfInfo>,
    pub(super) b_alternative: bool,
    pub(super) b_pres_ndot: bool,
}

/// `presentation_version()` (TS 103 190-1 §4.2.3.3, Table 6): unary
/// `1`-prefixed count terminated by a `0`, capped at 255 because
/// `ac4_dsi_v1()` stores the version in 8 bits (§E.6.1).
fn presentation_version(c: &mut Cursor<'_>) -> Result<u8> {
    let mut val: u32 = 0;
    while c.flag("presentation_version")? {
        val = val.checked_add(1).ok_or_else(|| {
            Error::InvalidValue(InvalidValue::new(
                "presentation_version",
                u64::from(val),
                "unary version exceeds u32",
            ))
        })?;
        if val >= u32::from(u8::MAX) {
            return Err(Error::InvalidValue(InvalidValue::new(
                "presentation_version",
                u64::from(val),
                "presentation_version exceeds 255",
            )));
        }
    }
    u8::try_from(val).map_err(|_| {
        Error::InvalidValue(InvalidValue::new(
            "presentation_version",
            u64::from(val),
            "presentation_version exceeds 255",
        ))
    })
}

/// `frame_rate_multiply_info()` (TS 103 190-1 §4.2.3.4, Table 7): the read
/// bits depend on `frame_rate_index`; returns the multiplier flags and the
/// Table 87-derived `frame_rate_factor`.
fn frame_rate_multiply_info(
    c: &mut Cursor<'_>,
    frame_rate_index: u8,
) -> Result<(Ac4FrameRateMultiply, u8)> {
    match frame_rate_index {
        2..=4 => {
            let b_multiplier = c.flag("b_multiplier")?;
            if b_multiplier {
                let multiplier_bit = c.flag("multiplier_bit")?;
                Ok((
                    Ac4FrameRateMultiply {
                        b_multiplier,
                        multiplier_bit,
                    },
                    if multiplier_bit {
                        FRAME_RATE_FACTOR_MULTIPLIED_FULL
                    } else {
                        FRAME_RATE_FACTOR_MULTIPLIED
                    },
                ))
            } else {
                Ok((
                    Ac4FrameRateMultiply {
                        b_multiplier,
                        multiplier_bit: false,
                    },
                    1,
                ))
            }
        }
        0 | 1 | 7 | 8 | 9 => {
            let b_multiplier = c.flag("b_multiplier")?;
            Ok((
                Ac4FrameRateMultiply {
                    b_multiplier,
                    multiplier_bit: false,
                },
                if b_multiplier {
                    FRAME_RATE_FACTOR_MULTIPLIED
                } else {
                    FRAME_RATE_FACTOR_BASE
                },
            ))
        }
        _ => Ok((
            Ac4FrameRateMultiply {
                b_multiplier: false,
                multiplier_bit: false,
            },
            1,
        )),
    }
}

/// `frame_rate_fractions_info()` (§6.2.1.4): `b_frame_rate_fraction` and
/// `b_frame_rate_fraction_is_4` are present only for the rate indices that
/// carry a fraction.
fn frame_rate_fractions_info(
    c: &mut Cursor<'_>,
    frame_rate_index: u8,
    frame_rate_factor: u8,
) -> Result<Ac4FrameRateFraction> {
    let mut frac = Ac4FrameRateFraction {
        b_frame_rate_fraction: false,
        b_frame_rate_fraction_is_4: false,
    };
    if matches!(frame_rate_index, FRACTION_RATE_FIRST..=FRACTION_RATE_LAST)
        && frame_rate_factor == FRAME_RATE_FACTOR_BASE
    {
        frac.b_frame_rate_fraction = c.flag("b_frame_rate_fraction")?;
    }
    if matches!(frame_rate_index, QUARTER_RATE_FIRST..=QUARTER_RATE_LAST) {
        frac.b_frame_rate_fraction = c.flag("b_frame_rate_fraction")?;
        if frac.b_frame_rate_fraction {
            frac.b_frame_rate_fraction_is_4 = c.flag("b_frame_rate_fraction_is_4")?;
        }
    }
    Ok(frac)
}

/// `ac4_sgi_specifier()` (§6.2.1.7): `group_index` plus `variable_bits(2)`
/// at 7.
fn sgi_specifier(c: &mut Cursor<'_>) -> Result<u64> {
    let mut gi = c.bits(GROUP_INDEX_BITS, "group_index")?;
    if gi == CONFIG_EXTENDED_FIRST as u64 {
        gi += c.variable_bits(super::VAR_EXTENSION_WIDTH, "group_index")?;
    }
    Ok(gi)
}

/// `presentation_config_ext_info()` (§6.2.1.5): `n_skip_bytes` (5 bits, plus
/// `variable_bits(2) << 5` at `b_more_skip_bytes`), then that many reserved
/// bytes. The `bitstream_version == 1 && presentation_config == 7` nested
/// presentation is not reachable here (only called for `bitstream_version >= 2`).
fn presentation_config_ext_info(c: &mut Cursor<'_>) -> Result<()> {
    let mut n_skip_bytes = u64::from(c.u8(N_SKIP_BYTES_BITS, "n_skip_bytes")?);
    if c.flag("b_more_skip_bytes")? {
        n_skip_bytes +=
            c.variable_bits(super::VAR_EXTENSION_WIDTH, "n_skip_bytes")? << N_SKIP_BYTES_BITS;
    }
    c.skip_bytes(n_skip_bytes, "presentation_config_ext_info reserved")
}

/// `ac4_presentation_substream_info()` (§6.2.1.12).
fn presentation_substream_info(c: &mut Cursor<'_>) -> Result<(bool, bool)> {
    let b_alternative = c.flag("b_alternative")?;
    let b_pres_ndot = c.flag("b_pres_ndot")?;
    let si = c.bits(SUBSTREAM_INDEX_BITS, "substream_index")?;
    if si == SUBSTREAM_INDEX_EXTENDED {
        let _ = c.variable_bits(super::VAR_EXTENSION_WIDTH, "substream_index")?;
    }
    Ok((b_alternative, b_pres_ndot))
}

/// The presentation's `n_substream_groups` for a computed configuration.
fn group_count_for_config(c: &mut Cursor<'_>, presentation_config: u16) -> Result<(Vec<u64>, u16)> {
    let count = match presentation_config {
        0 | 2 => 2,
        1 => 1,
        3 => 3,
        4 => 2,
        CONFIG_ARBITRARY => {
            let mut n =
                u32::from(c.u8(GROUPS_MINUS2_BITS, "n_substream_groups_minus2")?) + GROUPS_BASE;
            if n == u32::from(ARBITRARY_GROUPS_VAR) {
                n += c.variable_bits(super::VAR_EXTENSION_WIDTH, "n_substream_groups")? as u32;
            }
            u16::try_from(n).map_err(|_| {
                Error::InvalidValue(InvalidValue::new(
                    "n_substream_groups",
                    u64::from(n),
                    "substream group count exceeds u16",
                ))
            })?
        }
        _ => return Ok((Vec::new(), 0)),
    };
    let mut sgi = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        sgi.push(sgi_specifier(c)?);
    }
    Ok((sgi, count))
}

impl Ac4PresentationV1Info {
    /// Parse `ac4_presentation_v1_info()` (§6.2.1.3). `bitstream_version`
    /// selects the `presentation_version`/`md_compat` presence
    /// (`bitstream_version == 1` omits them; for `> 1` they are read).
    pub(super) fn parse(
        c: &mut Cursor<'_>,
        bitstream_version: u8,
        frame_rate_index: u8,
    ) -> Result<Self> {
        let b_single_substream_group = c.flag("b_single_substream_group")?;
        let presentation_config = if b_single_substream_group {
            None
        } else {
            let mut pc = u16::from(c.u8(CONFIG_BITS, "presentation_config")?);
            if pc == CONFIG_EXTENDED_FIRST {
                pc = u16::try_from(
                    u64::from(pc)
                        + c.variable_bits(super::VAR_EXTENSION_WIDTH, "presentation_config")?,
                )
                .map_err(|_| {
                    Error::InvalidValue(InvalidValue::new(
                        "presentation_config",
                        u64::from(pc),
                        "extended presentation_config exceeds u16",
                    ))
                })?;
            }
            Some(pc)
        };
        // `presentation_version()` is present when bitstream_version != 1
        // (§6.2.1.3); for == 1 it is fixed 0.
        let presentation_version = if bitstream_version == 1 {
            0
        } else {
            presentation_version(c)?
        };
        let is_emdf_only =
            !b_single_substream_group && presentation_config == Some(CONFIG_EMDF_ONLY);
        let mut info = Self {
            b_single_substream_group,
            presentation_config,
            presentation_version,
            md_compat: None,
            b_presentation_id: false,
            presentation_id: None,
            frame_rate_multiply: Ac4FrameRateMultiply {
                b_multiplier: false,
                multiplier_bit: false,
            },
            frame_rate_fraction: Ac4FrameRateFraction {
                b_frame_rate_fraction: false,
                b_frame_rate_fraction_is_4: false,
            },
            frame_rate_factor: 1,
            emdf: None,
            b_presentation_filter: false,
            b_enable_presentation: None,
            sgi_group_indices: Vec::new(),
            b_multi_pid: false,
            n_substream_groups: 0,
            b_pre_virtualized: false,
            b_add_emdf_substreams: is_emdf_only,
            add_emdf_info: Vec::new(),
            b_alternative: false,
            b_pres_ndot: false,
        };
        if is_emdf_only {
            read_emdf_tail(c, &mut info)?;
            return Ok(info);
        }
        if bitstream_version != 1 {
            info.md_compat = Some(c.u8(MD_COMPAT_BITS, "md_compat")?);
        }
        info.b_presentation_id = c.flag("b_presentation_id")?;
        if info.b_presentation_id {
            let raw = c.variable_bits(super::VAR_EXTENSION_WIDTH, "presentation_id")?;
            info.presentation_id = Some(u32::try_from(raw).map_err(|_| {
                Error::InvalidValue(InvalidValue::new(
                    "presentation_id",
                    raw,
                    "presentation_id exceeds u32",
                ))
            })?);
        }
        let (frm, factor) = frame_rate_multiply_info(c, frame_rate_index)?;
        info.frame_rate_multiply = frm;
        info.frame_rate_factor = factor;
        info.frame_rate_fraction = frame_rate_fractions_info(c, frame_rate_index, factor)?;
        info.emdf = Some(Ac4EmdfInfo::parse(c, "presentation emdf_info")?);
        info.b_presentation_filter = c.flag("b_presentation_filter")?;
        if info.b_presentation_filter {
            info.b_enable_presentation = Some(c.flag("b_enable_presentation")?);
        }
        if b_single_substream_group {
            let gi = sgi_specifier(c)?;
            info.sgi_group_indices = alloc::vec![gi];
            info.n_substream_groups = 1;
        } else {
            info.b_multi_pid = c.flag("b_multi_pid")?;
            let pc = presentation_config.unwrap_or(0);
            if pc <= CONFIG_ARBITRARY {
                let (sgi, n) = group_count_for_config(c, pc)?;
                info.sgi_group_indices = sgi;
                info.n_substream_groups = n;
            } else {
                presentation_config_ext_info(c)?;
                info.n_substream_groups = 0;
            }
        }
        info.b_pre_virtualized = c.flag("b_pre_virtualized")?;
        info.b_add_emdf_substreams = c.flag("b_add_emdf_substreams")?;
        let (b_alternative, b_pres_ndot) = presentation_substream_info(c)?;
        info.b_alternative = b_alternative;
        info.b_pres_ndot = b_pres_ndot;
        read_emdf_tail(c, &mut info)?;
        Ok(info)
    }
}

/// The trailing `if (b_add_emdf_substreams) { n_add_emdf_substreams; ... }`
/// block shared by every `ac4_presentation_v1_info()` branch (§6.2.1.3).
fn read_emdf_tail(c: &mut Cursor<'_>, info: &mut Ac4PresentationV1Info) -> Result<()> {
    if info.b_add_emdf_substreams {
        let n = u64::from(c.u8(N_ADD_EMDF_BITS, "n_add_emdf_substreams")?);
        let n = if n == 0 {
            c.variable_bits(super::VAR_EXTENSION_WIDTH, "n_add_emdf_substreams")? + N_ADD_EMDF_BASE
        } else {
            n
        };
        info.add_emdf_info = Vec::new();
        for _ in 0..n {
            info.add_emdf_info
                .push(Ac4EmdfInfo::parse(c, "add emdf_info")?);
        }
    }
    Ok(())
}

impl Ac4FrameRateMultiply {
    /// `b_multiplier` (TS 103 190-1 §4.2.3.4): whether a multiplier flag is present.
    #[must_use]
    pub fn b_multiplier(&self) -> bool {
        self.b_multiplier
    }

    /// `multiplier_bit` (read only for `frame_rate_index` 2..=4 when
    /// `b_multiplier` is set).
    #[must_use]
    pub fn multiplier_bit(&self) -> bool {
        self.multiplier_bit
    }
}

impl Ac4FrameRateFraction {
    /// `b_frame_rate_fraction` (§6.2.4.1).
    #[must_use]
    pub fn b_frame_rate_fraction(&self) -> bool {
        self.b_frame_rate_fraction
    }

    /// `b_frame_rate_fraction_is_4` (§6.2.4.2).
    #[must_use]
    pub fn b_frame_rate_fraction_is_4(&self) -> bool {
        self.b_frame_rate_fraction_is_4
    }

    /// `dsi_frame_rate_fraction_info` (Annex E Table E.13): `00` when
    /// `b_frame_rate_fraction` is clear, else `10` for the ×4 form and `01`
    /// for the ×2 form.
    #[must_use]
    pub fn dsi_info(&self) -> u8 {
        if !self.b_frame_rate_fraction {
            DSI_FRACTION_NONE
        } else if self.b_frame_rate_fraction_is_4 {
            DSI_FRACTION_SCALE_REDUCED
        } else {
            DSI_FRACTION_SCALE_FRACTIONAL
        }
    }
}

/// Table E.12 values of `dsi_frame_rate_multiply_info`.
const DSI_MULTIPLY_NONE: u8 = 0;
const DSI_MULTIPLY_FLAG_ONLY: u8 = 0b01;
const DSI_MULTIPLY_FLAG_AND_BIT: u8 = 0b10;
/// Table E.13 values of `dsi_frame_rate_fraction_info`.
const DSI_FRACTION_NONE: u8 = 0;
const DSI_FRACTION_SCALE_FRACTIONAL: u8 = 0b01;
const DSI_FRACTION_SCALE_REDUCED: u8 = 0b10;
/// `frame_rate_factor` values of Table 87 (TS 103 190-1 §4.3.3.5).
const FRAME_RATE_FACTOR_BASE: u8 = 1;
const FRAME_RATE_FACTOR_MULTIPLIED: u8 = 2;
const FRAME_RATE_FACTOR_MULTIPLIED_FULL: u8 = 4;
/// `frame_rate_index` ranges with `frame_rate_fraction` (§6.2.1.4).
const FRACTION_RATE_FIRST: u8 = 5;
const FRACTION_RATE_LAST: u8 = 9;
const QUARTER_RATE_FIRST: u8 = 10;
const QUARTER_RATE_LAST: u8 = 12;
/// Widths of the presentation syntax elements (§6.2.1.3–§6.2.1.7).
const GROUP_INDEX_BITS: u32 = 3;
const N_SKIP_BYTES_BITS: u32 = 5;
const SUBSTREAM_INDEX_BITS: u32 = 2;
/// `substream_index` value `3` adds `variable_bits(2)` (§6.2.1.12).
const SUBSTREAM_INDEX_EXTENDED: u64 = 3;
/// `n_substream_groups = n_substream_groups_minus2 + 2` (§6.2.1.3).
const GROUPS_BASE: u32 = 2;
/// `frame_rate_index` ranges of Table E.12 / E.13.
const RATE_MULTIPLIER_BIT_FIRST: u8 = 2;
const RATE_MULTIPLIER_BIT_LAST: u8 = 4;
const RATE_FLAG_FIRST: u8 = 0;
const RATE_FLAG_LAST: u8 = 1;
const RATE_FLAG_MORE_FIRST: u8 = 7;
const RATE_FLAG_MORE_LAST: u8 = 9;

impl Ac4FrameRateMultiply {
    /// `dsi_frame_rate_multiply_info` (Annex E Table E.12): `00` when
    /// `b_multiplier` is clear or the rate index has no multiplier bits, `01`
    /// for a ×2 multiplier and `10` for the ×4 form.
    #[must_use]
    pub fn dsi_info(&self, frame_rate_index: u8) -> u8 {
        let bit_form =
            (RATE_MULTIPLIER_BIT_FIRST..=RATE_MULTIPLIER_BIT_LAST).contains(&frame_rate_index);
        let flag_form = (RATE_FLAG_FIRST..=RATE_FLAG_LAST).contains(&frame_rate_index)
            || (RATE_FLAG_MORE_FIRST..=RATE_FLAG_MORE_LAST).contains(&frame_rate_index);
        if !self.b_multiplier || !(bit_form || flag_form) {
            return DSI_MULTIPLY_NONE;
        }
        if bit_form && self.multiplier_bit {
            DSI_MULTIPLY_FLAG_AND_BIT
        } else {
            DSI_MULTIPLY_FLAG_ONLY
        }
    }
}

impl Ac4PresentationV1Info {
    /// `b_single_substream_group` (§6.2.1.3).
    #[must_use]
    pub fn b_single_substream_group(&self) -> bool {
        self.b_single_substream_group
    }

    /// `presentation_config` (§6.2.1.3), absent when `b_single_substream_group`
    /// is set (Table E.11 writes `0x1F` for that case).
    #[must_use]
    pub fn presentation_config(&self) -> Option<u16> {
        self.presentation_config
    }

    /// `presentation_version` (TS 103 190-1 §4.2.3.3).
    #[must_use]
    pub fn presentation_version(&self) -> u8 {
        self.presentation_version
    }

    /// `md_compat` (§6.2.1.3; absent for `bitstream_version == 1`).
    #[must_use]
    pub fn md_compat(&self) -> Option<u8> {
        self.md_compat
    }

    /// `b_presentation_id` (§6.2.1.3).
    #[must_use]
    pub fn b_presentation_id(&self) -> bool {
        self.b_presentation_id
    }

    /// `presentation_id` when `b_presentation_id` is set.
    #[must_use]
    pub fn presentation_id(&self) -> Option<u32> {
        self.presentation_id
    }

    /// `frame_rate_multiply_info()` result.
    #[must_use]
    pub fn frame_rate_multiply(&self) -> &Ac4FrameRateMultiply {
        &self.frame_rate_multiply
    }

    /// `frame_rate_fractions_info()` result.
    #[must_use]
    pub fn frame_rate_fraction(&self) -> &Ac4FrameRateFraction {
        &self.frame_rate_fraction
    }

    /// `frame_rate_factor` (Table 87).
    #[must_use]
    pub fn frame_rate_factor(&self) -> u8 {
        self.frame_rate_factor
    }

    /// The `emdf_info()` of the presentation (absent when the EMDF-only
    /// configuration 6 short-circuits the body).
    #[must_use]
    pub fn emdf(&self) -> Option<&Ac4EmdfInfo> {
        self.emdf.as_ref()
    }

    /// `b_presentation_filter` (§6.2.1.3).
    #[must_use]
    pub fn b_presentation_filter(&self) -> bool {
        self.b_presentation_filter
    }

    /// `b_enable_presentation`, present when `b_presentation_filter` is set.
    #[must_use]
    pub fn b_enable_presentation(&self) -> Option<bool> {
        self.b_enable_presentation
    }

    /// The `group_index` values of the `ac4_sgi_specifier()` calls in this
    /// presentation, in order (§6.2.1.6).
    #[must_use]
    pub fn sgi_group_indices(&self) -> &[u64] {
        &self.sgi_group_indices
    }

    /// `b_multi_pid` (§6.2.1.3).
    #[must_use]
    pub fn b_multi_pid(&self) -> bool {
        self.b_multi_pid
    }

    /// `n_substream_groups` (§6.2.1.3).
    #[must_use]
    pub fn n_substream_groups(&self) -> u16 {
        self.n_substream_groups
    }

    /// `b_pre_virtualized` (§6.2.1.3), the raw bit.
    #[must_use]
    pub fn b_pre_virtualized(&self) -> bool {
        self.b_pre_virtualized
    }

    /// `b_add_emdf_substreams` (§6.2.1.3).
    #[must_use]
    pub fn b_add_emdf_substreams(&self) -> bool {
        self.b_add_emdf_substreams
    }

    /// The `emdf_info()` records of the `n_add_emdf_substreams` loop.
    #[must_use]
    pub fn add_emdf_info(&self) -> &[Ac4EmdfInfo] {
        &self.add_emdf_info
    }

    /// `b_alternative` of `ac4_presentation_substream_info()` (§6.2.1.12).
    #[must_use]
    pub fn b_alternative(&self) -> bool {
        self.b_alternative
    }

    /// `b_pres_ndot` of `ac4_presentation_substream_info()` (§6.2.1.12).
    #[must_use]
    pub fn b_pres_ndot(&self) -> bool {
        self.b_pres_ndot
    }
}

/// Pseudocode 25 (TS 103 190-2 §6.3.3.1.27): `pres_ch_mode` of a
/// presentation from its substream groups' channel-coded substreams.
///
/// `None` is the spec's `-1`: an object or A-JOC substream is present (or no
/// channel-coded substream is). Otherwise the lowest `ch_mode` whose channel
/// set is the `superset()` of every channel-coded substream's.
#[must_use]
pub fn pres_ch_mode(
    presentation: &Ac4PresentationV1Info,
    groups: &[Ac4SubstreamGroupInfo],
) -> Option<u8> {
    let mut best: Option<u8> = None;
    for &gi in &presentation.sgi_group_indices {
        let Ok(idx) = usize::try_from(gi) else {
            continue;
        };
        let Some(group) = groups.get(idx) else {
            continue;
        };
        for sub in group.substreams() {
            let Ac4SubstreamKind::Channel(chan) = sub else {
                return None;
            };
            let Some(mode) = chan.channel_mode().ch_mode() else {
                return None;
            };
            best = Some(match best {
                None => mode,
                Some(prev) => superset_ch_mode(prev, mode),
            });
        }
    }
    best
}

/// The `superset()` of two `ch_mode` values: the lowest `ch_mode` that
/// includes every channel both configurations carry (§6.3.3.1.27: "the
/// returned ch_mode value indicates the lowest possible ch_mode which
/// includes all channels present in the two provided ch_mode values").
fn superset_ch_mode(a: u8, b: u8) -> u8 {
    if a >= b { a } else { b }
}
