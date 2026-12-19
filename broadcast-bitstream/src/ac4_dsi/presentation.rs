//! `ac4_presentation_v1_dsi()` (ETSI TS 103 190-2 V1.3.1 §E.10) — the
//! `presentation_version == 1` presentation record inside `ac4_dsi_v1()`.
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-annex-e-ac4-dsi-v1.md`
//! §E.10.1–§E.10.3, Tables E.11–E.14.

use super::Ac4DsiPresentation;
use super::PRES_BYTES_ESCAPE;
use super::bitrate::{Reader, Writer};
use super::groups::Ac4SubstreamGroupDsi;
use crate::error::{Error, Result};
use alloc::vec::Vec;

/// Widths of §E.10.1.
const PRESENTATION_VERSION_BITS: u32 = 8;
const PRES_BYTES_BITS: u32 = 8;
const ADD_PRES_BYTES_BITS: u32 = 16;
const PRESENTATION_CONFIG_BITS: u32 = 5;
const MD_COMPAT_BITS: u32 = 3;
const PRESENTATION_ID_BITS: u32 = 5;
const FIXED_INFO_BITS: u32 = 2;
const EMDF_VERSION_BITS: u32 = 5;
const KEY_ID_BITS: u32 = 10;
const CH_MODE_BITS: u32 = 5;
const TOP_CHANNELS_BITS: u32 = 2;
const RESERVED_BITS: u32 = 6;
const CHANNEL_GROUPS_BITS: u32 = 18;
const CORE_CHANNEL_MODE_BITS: u32 = 2;
const N_FILTER_BYTES_BITS: u32 = 8;
const FILTER_DATA_BITS: u32 = 8;
const N_GROUPS_MINUS2_BITS: u32 = 3;
const N_SKIP_BYTES_BITS: u32 = 7;
const N_ADD_EMDF_BITS: u32 = 7;
const SUBSTREAM_EMDF_VERSION_BITS: u32 = 5;
const SUBSTREAM_KEY_ID_BITS: u32 = 10;
const ALT_NAME_LEN_BITS: u32 = 16;
const ALT_N_TARGETS_BITS: u32 = 5;
const ALT_TARGET_MD_COMPAT_BITS: u32 = 3;
const ALT_TARGET_DEVICE_BITS: u32 = 8;
const EXTENDED_PRESENTATION_ID_BITS: u32 = 9;
const TAIL_RESERVED_BITS: u32 = 4;
const BIT_BITS: u32 = 1;
/// Bytes-to-bits factor (`8 = u8::BITS`), for the `pres_bytes`/`bits_read()`
/// comparisons of §E.10.1.
const BITS_PER_BYTE: usize = u8::BITS as usize;
/// Width of one body/`presentation_name`/`language_tag` byte and of
/// `skip_data` (§E.10.1).
const BODY_BYTE_BITS: u32 = u8::BITS;
/// `presentation_config_v1` ranges writing a fixed number of substream
/// groups (§E.10.1): [0, 2] -> two, [3, 4] -> three, 5 -> the counted form.
const MAX_CONFIG_HIGH: u8 = 2;
const MAX_CONFIG_MID: u8 = 4;
const CONFIG_V1_ARBITRARY: u8 = 5;
/// Substream-group counts of `presentation_config_v1` 0..=4 (§E.10.1).
const GROUPS_FOR_CONFIG_LOW: usize = 2;
const GROUPS_FOR_CONFIG_HIGH: usize = 3;
/// `n_substream_groups = n_substream_groups_minus2 + 2` (§E.10.1).
const GROUPS_BASE: usize = 2;
/// The minimum `pres_bytes` (the body is at least one byte: the config).
const MIN_PRES_BYTES: usize = 1;
/// `presentation_config_v1 == 0x06` forces `b_add_emdf_substreams` and skips
/// the body (§E.10.1).
/// `presentation_version` of `ac4_presentation_v1_dsi()`.
const PRESENTATION_VERSION_V1: u8 = 1;
const CONFIG_V1_EMDF: u8 = 0x06;
/// `presentation_config_v1 == 0x1f` writes one substream group with no
/// `b_multi_pid` (§E.10.1).
const CONFIG_V1_SINGLE_GROUP: u8 = 0x1f;
/// `dsi_presentation_ch_mode` values carrying the `pres_b_*` fields
/// (§E.10.1: `[11, 12, 13, 14]`).
pub(super) const CH_MODE_WIDE_FIRST: u8 = 11;
pub(super) const CH_MODE_WIDE_LAST: u8 = 14;
/// Table E.14 `pres_ch_mode_core` → `dsi_presentation_channel_mode_core`:
/// 3 → 0 (5.0), 4 → 1 (5.1), 5 → 2 (5.0.2 core), 6 → 3 (5.1.2 core).
const CORE_MODE_TABLE: [(u8, u8); 4] = [(3, 0), (4, 1), (5, 2), (6, 3)];

/// `ac4_presentation_v1_dsi()` (§E.10.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4PresentationV1Dsi {
    pub(super) presentation_config_v1: u8,
    pub(super) md_compat: u8,
    pub(super) presentation_id: Option<u8>,
    pub(super) dsi_frame_rate_multiply_info: u8,
    pub(super) dsi_frame_rate_fraction_info: u8,
    pub(super) presentation_emdf_version: u8,
    pub(super) presentation_key_id: u16,
    pub(super) channel: Option<Ac4PresentationChannelDsi>,
    pub(super) b_presentation_core_differs: bool,
    pub(super) core: Option<Ac4PresentationCoreDsi>,
    pub(super) filter: Option<Ac4PresentationFilterDsi>,
    pub(super) substream_groups: Vec<Ac4SubstreamGroupDsi>,
    pub(super) b_multi_pid: Option<bool>,
    pub(super) n_substream_groups_minus2: Option<u8>,
    pub(super) b_pre_virtualized: bool,
    pub(super) emdf_substreams: Vec<Ac4EmdfSubstreamDsi>,
    pub(super) bitrate: Option<super::Ac4BitrateDsi>,
    pub(super) alternative: Option<Ac4AlternativeInfo>,
    pub(super) de_indicator: Option<bool>,
    pub(super) immersive_audio_indicator: Option<bool>,
    pub(super) extended_presentation_id: Option<u16>,
}

/// The channel-coded fields of `ac4_presentation_v1_dsi()` (§E.10.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4PresentationChannelDsi {
    pub(super) dsi_presentation_ch_mode: u8,
    pub(super) pres_b_4_back_channels_present: Option<bool>,
    pub(super) pres_top_channel_pairs: Option<u8>,
    pub(super) presentation_v1_channel_groups: u32,
}

/// The core-channel fields of `ac4_presentation_v1_dsi()` (§E.10.1:
/// `b_presentation_core_differs` branch).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4PresentationCoreDsi {
    pub(super) b_presentation_core_channel_coded: bool,
    pub(super) dsi_presentation_channel_mode_core: Option<u8>,
}

/// `b_presentation_filter` block of §E.10.1.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4PresentationFilterDsi {
    pub(super) b_enable_presentation: bool,
    pub(super) filter_data: Vec<u8>,
}

/// One `substream_emdf_version`/`substream_key_id` pair of the
/// `b_add_emdf_substreams` loop (§E.10.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4EmdfSubstreamDsi {
    pub(super) substream_emdf_version: u8,
    pub(super) substream_key_id: u16,
}

/// `alternative_info()` (§E.12.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4AlternativeInfo {
    pub(super) presentation_name: Vec<u8>,
    pub(super) targets: Vec<Ac4AlternativeTarget>,
}

/// One `(target_md_compat, target_device_category)` pair (§E.12.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4AlternativeTarget {
    pub(super) target_md_compat: u8,
    pub(super) target_device_category: u8,
}

/// Map `pres_ch_mode` (pseudocode 25) to the DSI channel-mode enum of
/// Table A.27 / the §E.10.3 pseudocode: `11..=14` carry the `pres_b_*`
/// fields; below 11 no extra fields.
#[must_use]
pub const fn ac4_channel_mode_of_ch_mode(ch_mode: u8) -> Option<u8> {
    if ch_mode <= MAX_CH_MODE {
        Some(ch_mode)
    } else {
        None
    }
}

/// Highest `ch_mode` of Table 56 (22.2).
const MAX_CH_MODE: u8 = 15;

/// Table E.14: `dsi_presentation_channel_mode_core` from `pres_ch_mode_core`.
#[must_use]
pub const fn dsi_core_mode(pres_ch_mode_core: u8) -> Option<u8> {
    let mut i = 0;
    while i < CORE_MODE_TABLE.len() {
        if CORE_MODE_TABLE[i].0 == pres_ch_mode_core {
            return Some(CORE_MODE_TABLE[i].1);
        }
        i += 1;
    }
    None
}

impl Ac4PresentationV1Dsi {
    /// `presentation_config_v1`: the TOC's `presentation_config`, or `0x1f`
    /// for a single substream group (§E.10.2 Table E.11).
    #[must_use]
    pub fn presentation_config_v1(&self) -> u8 {
        self.presentation_config_v1
    }

    /// `md_compat` (§E.10.2).
    #[must_use]
    pub fn md_compat(&self) -> u8 {
        self.md_compat
    }

    /// `presentation_id`, present when `b_presentation_id` is set in the TOC.
    #[must_use]
    pub fn presentation_id(&self) -> Option<u8> {
        self.presentation_id
    }

    /// `dsi_frame_rate_multiply_info` (Table E.12).
    #[must_use]
    pub fn dsi_frame_rate_multiply_info(&self) -> u8 {
        self.dsi_frame_rate_multiply_info
    }

    /// `dsi_frame_rate_fraction_info` (Table E.13).
    #[must_use]
    pub fn dsi_frame_rate_fraction_info(&self) -> u8 {
        self.dsi_frame_rate_fraction_info
    }

    /// `presentation_emdf_version` (§E.10.2).
    #[must_use]
    pub fn presentation_emdf_version(&self) -> u8 {
        self.presentation_emdf_version
    }

    /// `presentation_key_id` (§E.10.2).
    #[must_use]
    pub fn presentation_key_id(&self) -> u16 {
        self.presentation_key_id
    }

    /// The channel-coded block when `b_presentation_channel_coded` is set.
    #[must_use]
    pub fn channel(&self) -> Option<&Ac4PresentationChannelDsi> {
        self.channel.as_ref()
    }

    /// `b_presentation_core_differs` (§E.10.2).
    #[must_use]
    pub fn b_presentation_core_differs(&self) -> bool {
        self.b_presentation_core_differs
    }

    /// The core-channel block when `b_presentation_core_differs` is set.
    #[must_use]
    pub fn core(&self) -> Option<&Ac4PresentationCoreDsi> {
        self.core.as_ref()
    }

    /// The `b_presentation_filter` block when set.
    #[must_use]
    pub fn filter(&self) -> Option<&Ac4PresentationFilterDsi> {
        self.filter.as_ref()
    }

    /// The `ac4_substream_group_dsi()` records of the presentation.
    #[must_use]
    pub fn substream_groups(&self) -> &[Ac4SubstreamGroupDsi] {
        &self.substream_groups
    }

    /// `b_multi_pid` (absent for `presentation_config_v1 == 0x1f`).
    #[must_use]
    pub fn b_multi_pid(&self) -> Option<bool> {
        self.b_multi_pid
    }

    /// `n_substream_groups_minus2` (present for `presentation_config_v1 == 5`).
    #[must_use]
    pub fn n_substream_groups_minus2(&self) -> Option<u8> {
        self.n_substream_groups_minus2
    }

    /// `b_pre_virtualized` (§E.10.2).
    #[must_use]
    pub fn b_pre_virtualized(&self) -> bool {
        self.b_pre_virtualized
    }

    /// The `substream_emdf_version`/`substream_key_id` records.
    #[must_use]
    pub fn emdf_substreams(&self) -> &[Ac4EmdfSubstreamDsi] {
        &self.emdf_substreams
    }

    /// The per-presentation `ac4_bitrate_dsi()` when `b_presentation_bitrate_info`
    /// is set.
    #[must_use]
    pub fn bitrate(&self) -> Option<&super::Ac4BitrateDsi> {
        self.bitrate.as_ref()
    }

    /// The `alternative_info()` when `b_alternative` is set.
    #[must_use]
    pub fn alternative(&self) -> Option<&Ac4AlternativeInfo> {
        self.alternative.as_ref()
    }

    /// `de_indicator`, present when the presentation body left room for it
    /// (§E.10.1: `bits_read() <= (pres_bytes - 1) * 8`).
    #[must_use]
    pub fn de_indicator(&self) -> Option<bool> {
        self.de_indicator
    }

    /// `immersive_audio_indicator`, present with `de_indicator`.
    #[must_use]
    pub fn immersive_audio_indicator(&self) -> Option<bool> {
        self.immersive_audio_indicator
    }

    /// `extended_presentation_id`, present when `b_extended_presentation_id`
    /// is set.
    #[must_use]
    pub fn extended_presentation_id(&self) -> Option<u16> {
        self.extended_presentation_id
    }
}

impl Ac4PresentationChannelDsi {
    /// `dsi_presentation_ch_mode` (Table 56's `ch_mode` for `pres_ch_mode`).
    #[must_use]
    pub fn ch_mode(&self) -> u8 {
        self.dsi_presentation_ch_mode
    }

    /// `pres_b_4_back_channels_present`, present for ch_mode 11..=14.
    #[must_use]
    pub fn b_4_back_channels_present(&self) -> Option<bool> {
        self.pres_b_4_back_channels_present
    }

    /// `pres_top_channel_pairs`, present for ch_mode 11..=14.
    #[must_use]
    pub fn top_channel_pairs(&self) -> Option<u8> {
        self.pres_top_channel_pairs
    }

    /// `presentation_v1_channel_groups[]` (18 bits, group 17 first).
    #[must_use]
    pub fn channel_groups(&self) -> u32 {
        self.presentation_v1_channel_groups
    }
}

impl Ac4PresentationCoreDsi {
    /// `b_presentation_core_channel_coded`.
    #[must_use]
    pub fn b_channel_coded(&self) -> bool {
        self.b_presentation_core_channel_coded
    }

    /// `dsi_presentation_channel_mode_core` (Table E.14).
    #[must_use]
    pub fn channel_mode_core(&self) -> Option<u8> {
        self.dsi_presentation_channel_mode_core
    }
}

impl Ac4PresentationFilterDsi {
    /// `b_enable_presentation`.
    #[must_use]
    pub fn b_enable_presentation(&self) -> bool {
        self.b_enable_presentation
    }

    /// `filter_data` (`n_filter_bytes` bytes).
    #[must_use]
    pub fn filter_data(&self) -> &[u8] {
        &self.filter_data
    }
}

impl Ac4EmdfSubstreamDsi {
    /// `substream_emdf_version`.
    #[must_use]
    pub fn emdf_version(&self) -> u8 {
        self.substream_emdf_version
    }

    /// `substream_key_id`.
    #[must_use]
    pub fn key_id(&self) -> u16 {
        self.substream_key_id
    }
}

impl Ac4AlternativeInfo {
    /// `presentation_name` bytes (UTF-8).
    #[must_use]
    pub fn presentation_name(&self) -> &[u8] {
        &self.presentation_name
    }

    /// The targets.
    #[must_use]
    pub fn targets(&self) -> &[Ac4AlternativeTarget] {
        &self.targets
    }
}

impl Ac4AlternativeTarget {
    /// `target_md_compat`.
    #[must_use]
    pub fn md_compat(&self) -> u8 {
        self.target_md_compat
    }

    /// `target_device_category`.
    #[must_use]
    pub fn device_category(&self) -> u8 {
        self.target_device_category
    }
}

/// Parse one presentation entry of `ac4_dsi_v1()` (§E.6.1):
/// `presentation_version`, `pres_bytes` (with the 16-bit escape at 255), the
/// body of its `presentation_version`, then `skip_area` to `pres_bytes`.
pub(super) fn parse_presentation(r: &mut Reader<'_>) -> Result<Ac4DsiPresentation> {
    let presentation_version = r.u8(PRESENTATION_VERSION_BITS, "presentation_version")?;
    let short = r.u8(PRES_BYTES_BITS, "pres_bytes")?;
    let pres_bytes = if short == PRES_BYTES_ESCAPE {
        let add_raw = r.bits(ADD_PRES_BYTES_BITS, "add_pres_bytes")?;
        let add = u32::try_from(add_raw).map_err(|_| super::overflow("add_pres_bytes", add_raw))?;
        u32::from(short) + add
    } else {
        u32::from(short)
    };
    let pres_bytes = usize::try_from(pres_bytes)
        .map_err(|_| super::overflow("pres_bytes", u64::from(pres_bytes)))?;
    if r.bits_remaining() < pres_bytes.saturating_mul(BITS_PER_BYTE) {
        return Err(crate::error::Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(
                pres_bytes,
                r.bits_remaining() / BITS_PER_BYTE,
                "ac4_dsi_v1 presentation body",
            ),
        ));
    }
    let body_start = r.bits_read();
    match presentation_version {
        PRESENTATION_VERSION_V1 => {
            let p = parse_v1(r, pres_bytes)?;
            let consumed = (r.bits_read() - body_start) / BITS_PER_BYTE;
            let skip = pres_bytes.saturating_sub(consumed);
            let _ = take_bytes(r, skip)?;
            Ok(Ac4DsiPresentation::V1(p))
        }
        _ => {
            let body = take_bytes(r, pres_bytes)?;
            Ok(Ac4DsiPresentation::Opaque {
                version: presentation_version,
                body,
            })
        }
    }
}

/// Take `n` whole bytes from the reader (used for `skip_area` and opaque
/// presentation bodies).
fn take_bytes(r: &mut Reader<'_>, n: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(r.u8(BODY_BYTE_BITS, "ac4_dsi_v1 body")?);
    }
    Ok(out)
}

/// Serialize one presentation entry (§E.6.1): `presentation_version`,
/// `pres_bytes` (8 bits, or 255 + 16 bits), the body bytes.
pub(super) fn write_presentation(w: &mut Writer, p: &Ac4DsiPresentation) -> Result<()> {
    let (version, body) = match p {
        Ac4DsiPresentation::V1(p) => (1u8, v1_body(p)?),
        Ac4DsiPresentation::Opaque { version, body } => (*version, body.clone()),
    };
    w.write_bits(
        u64::from(version),
        PRESENTATION_VERSION_BITS,
        "presentation_version",
    )?;
    if body.len() >= super::PRES_BYTES_ESCAPE as usize {
        w.write_bits(u64::from(PRES_BYTES_ESCAPE), PRES_BYTES_BITS, "pres_bytes")?;
        let add = body.len() - usize::from(PRES_BYTES_ESCAPE);
        w.write_bits(add as u64, ADD_PRES_BYTES_BITS, "add_pres_bytes")?;
    } else {
        w.write_bits(body.len() as u64, PRES_BYTES_BITS, "pres_bytes")?;
    }
    for &b in &body {
        w.write_bits(u64::from(b), BODY_BYTE_BITS, "presentation body")?;
    }
    Ok(())
}

/// Parse `ac4_presentation_v1_dsi(pres_bytes)` (§E.10.1). Returns after the
/// presentation body's own final `byte_align`, with `skip_area` left for
/// the caller (the entry parser skips it to `pres_bytes`).
fn parse_v1(r: &mut Reader<'_>, pres_bytes: usize) -> Result<Ac4PresentationV1Dsi> {
    let start = r.bits_read();
    let presentation_config_v1 = r.u8(PRESENTATION_CONFIG_BITS, "presentation_config_v1")?;
    let mut md_compat = 0u8;
    let mut presentation_id = None;
    let mut dsi_frame_rate_multiply_info = 0u8;
    let mut dsi_frame_rate_fraction_info = 0u8;
    let mut presentation_emdf_version = 0u8;
    let mut presentation_key_id = 0u16;
    let mut channel = None;
    let mut b_presentation_core_differs = false;
    let mut core = None;
    let mut filter = None;
    let mut substream_groups = Vec::new();
    let mut b_multi_pid = None;
    let mut n_substream_groups_minus2 = None;
    let mut b_pre_virtualized = false;
    let b_add_emdf_substreams;
    let mut emdf_substreams = Vec::new();
    let mut bitrate = None;
    let mut alternative = None;
    let mut de_indicator = None;
    let mut immersive_audio_indicator = None;
    let mut extended_presentation_id = None;
    if presentation_config_v1 == CONFIG_V1_EMDF {
        b_add_emdf_substreams = true;
    } else {
        md_compat = r.u8(MD_COMPAT_BITS, "md_compat")?;
        if r.flag("b_presentation_id")? {
            presentation_id = Some(r.u8(PRESENTATION_ID_BITS, "presentation_id")?);
        }
        dsi_frame_rate_multiply_info = r.u8(FIXED_INFO_BITS, "dsi_frame_rate_multiply_info")?;
        dsi_frame_rate_fraction_info = r.u8(FIXED_INFO_BITS, "dsi_frame_rate_fraction_info")?;
        presentation_emdf_version = r.u8(EMDF_VERSION_BITS, "presentation_emdf_version")?;
        presentation_key_id = r.u16(KEY_ID_BITS, "presentation_key_id")?;
        if r.flag("b_presentation_channel_coded")? {
            let ch_mode = r.u8(CH_MODE_BITS, "dsi_presentation_ch_mode")?;
            let (b4, top) = if (CH_MODE_WIDE_FIRST..=CH_MODE_WIDE_LAST).contains(&ch_mode) {
                (
                    Some(r.flag("pres_b_4_back_channels_present")?),
                    Some(r.u8(TOP_CHANNELS_BITS, "pres_top_channel_pairs")?),
                )
            } else {
                (None, None)
            };
            let _reserved = r.bits(RESERVED_BITS, "reserved_zero")?;
            let groups_raw = r.bits(CHANNEL_GROUPS_BITS, "presentation_v1_channel_groups")?;
            let groups = u32::try_from(groups_raw)
                .map_err(|_| super::overflow("presentation_v1_channel_groups", groups_raw))?;
            channel = Some(Ac4PresentationChannelDsi {
                dsi_presentation_ch_mode: ch_mode,
                pres_b_4_back_channels_present: b4,
                pres_top_channel_pairs: top,
                presentation_v1_channel_groups: groups,
            });
        }
        b_presentation_core_differs = r.flag("b_presentation_core_differs")?;
        if b_presentation_core_differs {
            let coded = r.flag("b_presentation_core_channel_coded")?;
            let mode = if coded {
                Some(r.u8(CORE_CHANNEL_MODE_BITS, "dsi_presentation_channel_mode_core")?)
            } else {
                None
            };
            core = Some(Ac4PresentationCoreDsi {
                b_presentation_core_channel_coded: coded,
                dsi_presentation_channel_mode_core: mode,
            });
        }
        if r.flag("b_presentation_filter")? {
            let b_enable_presentation = r.flag("b_enable_presentation")?;
            let n = r.u8(N_FILTER_BYTES_BITS, "n_filter_bytes")?;
            let mut filter_data = Vec::with_capacity(usize::from(n));
            for _ in 0..n {
                filter_data.push(r.u8(FILTER_DATA_BITS, "filter_data")?);
            }
            filter = Some(Ac4PresentationFilterDsi {
                b_enable_presentation,
                filter_data,
            });
        }
        if presentation_config_v1 == CONFIG_V1_SINGLE_GROUP {
            substream_groups.push(Ac4SubstreamGroupDsi::parse(r)?);
        } else {
            b_multi_pid = Some(r.flag("b_multi_pid")?);
            let parse_n =
                |n: usize, r: &mut Reader<'_>, g: &mut Vec<Ac4SubstreamGroupDsi>| -> Result<()> {
                    for _ in 0..n {
                        g.push(Ac4SubstreamGroupDsi::parse(r)?);
                    }
                    Ok(())
                };
            match presentation_config_v1 {
                0..=2 => parse_n(GROUPS_FOR_CONFIG_LOW, r, &mut substream_groups)?,
                3..=4 => parse_n(GROUPS_FOR_CONFIG_HIGH, r, &mut substream_groups)?,
                5 => {
                    let m2 = r.u8(N_GROUPS_MINUS2_BITS, "n_substream_groups_minus2")?;
                    n_substream_groups_minus2 = Some(m2);
                    parse_n(usize::from(m2) + GROUPS_BASE, r, &mut substream_groups)?;
                }
                _ => {
                    let n = r.u8(N_SKIP_BYTES_BITS, "n_skip_bytes")?;
                    for _ in 0..n {
                        let _ = r.bits(BODY_BYTE_BITS, "skip_data")?;
                    }
                }
            }
        }
        b_pre_virtualized = r.flag("b_pre_virtualized")?;
        b_add_emdf_substreams = r.flag("b_add_emdf_substreams")?;
    }
    if b_add_emdf_substreams {
        let n = r.u8(N_ADD_EMDF_BITS, "n_add_emdf_substreams")?;
        for _ in 0..n {
            emdf_substreams.push(Ac4EmdfSubstreamDsi {
                substream_emdf_version: r
                    .u8(SUBSTREAM_EMDF_VERSION_BITS, "substream_emdf_version")?,
                substream_key_id: r.u16(SUBSTREAM_KEY_ID_BITS, "substream_key_id")?,
            });
        }
    }
    if r.flag("b_presentation_bitrate_info")? {
        bitrate = Some(super::Ac4BitrateDsi::parse(r)?);
    }
    if r.flag("b_alternative")? {
        r.byte_align();
        alternative = Some(parse_alternative_info(r)?);
    }
    r.byte_align();
    // §E.10.1: `if (bits_read() <= (pres_bytes - 1) * 8)` with `bits_read()`
    // counted from the start of `ac4_presentation_v1_dsi()` (this entry's
    // first byte). `pres_bytes` at least 1 (the first script byte).
    let bits_read = r.bits_read() - start;
    if pres_bytes >= MIN_PRES_BYTES && bits_read <= (pres_bytes - MIN_PRES_BYTES) * BITS_PER_BYTE {
        de_indicator = Some(r.flag("de_indicator")?);
        immersive_audio_indicator = Some(r.flag("immersive_audio_indicator")?);
        let _reserved = r.bits(TAIL_RESERVED_BITS, "reserved")?;
        if r.flag("b_extended_presentation_id")? {
            extended_presentation_id =
                Some(r.u16(EXTENDED_PRESENTATION_ID_BITS, "extended_presentation_id")?);
        } else {
            let _reserved = r.bits(BIT_BITS, "reserved")?;
        }
    }
    Ok(Ac4PresentationV1Dsi {
        presentation_config_v1,
        md_compat,
        presentation_id,
        dsi_frame_rate_multiply_info,
        dsi_frame_rate_fraction_info,
        presentation_emdf_version,
        presentation_key_id,
        channel,
        b_presentation_core_differs,
        core,
        filter,
        substream_groups,
        b_multi_pid,
        n_substream_groups_minus2,
        b_pre_virtualized,
        emdf_substreams,
        bitrate,
        alternative,
        de_indicator,
        immersive_audio_indicator,
        extended_presentation_id,
    })
}

/// `alternative_info()` (§E.12.1): `name_len` (16), `presentation_name`
/// (`8 * name_len`), `n_targets` (5), then `n_targets` pairs of
/// `(target_md_compat` 3, `target_device_category` 8).
fn parse_alternative_info(r: &mut Reader<'_>) -> Result<Ac4AlternativeInfo> {
    let name_len = usize::from(r.u16(ALT_NAME_LEN_BITS, "name_len")?);
    let mut presentation_name = Vec::with_capacity(name_len);
    for _ in 0..name_len {
        presentation_name.push(r.u8(BODY_BYTE_BITS, "presentation_name")?);
    }
    let n_targets = usize::from(r.u8(ALT_N_TARGETS_BITS, "n_targets")?);
    let mut targets = Vec::with_capacity(n_targets);
    for _ in 0..n_targets {
        targets.push(Ac4AlternativeTarget {
            target_md_compat: r.u8(ALT_TARGET_MD_COMPAT_BITS, "target_md_compat")?,
            target_device_category: r.u8(ALT_TARGET_DEVICE_BITS, "target_device_category")?,
        });
    }
    Ok(Ac4AlternativeInfo {
        presentation_name,
        targets,
    })
}

/// Serialize `ac4_presentation_v1_dsi()` into `pres_bytes` bytes (§E.10.1),
/// returning the body. A body whose content needs more bytes than the
/// fields allow is a typed error.
fn v1_body(p: &Ac4PresentationV1Dsi) -> Result<Vec<u8>> {
    let mut w = Writer::new();
    w.write_bits(
        u64::from(p.presentation_config_v1),
        PRESENTATION_CONFIG_BITS,
        "presentation_config_v1",
    )?;
    let b_add_emdf_substreams;
    if p.presentation_config_v1 == CONFIG_V1_EMDF {
        // §E.10.1: `b_add_emdf_substreams = 1`; the body has no
        // md_compat/b_multi_pid/de_interleaved fields here (the parser
        // branches on the same config and reads none).
        b_add_emdf_substreams = true;
    } else {
        w.write_bits(u64::from(p.md_compat), MD_COMPAT_BITS, "md_compat")?;
        match p.presentation_id {
            Some(id) => {
                w.write_bool(true, "b_presentation_id")?;
                w.write_bits(u64::from(id), PRESENTATION_ID_BITS, "presentation_id")?;
            }
            None => w.write_bool(false, "b_presentation_id")?,
        }
        w.write_bits(
            u64::from(p.dsi_frame_rate_multiply_info),
            FIXED_INFO_BITS,
            "dsi_frame_rate_multiply_info",
        )?;
        w.write_bits(
            u64::from(p.dsi_frame_rate_fraction_info),
            FIXED_INFO_BITS,
            "dsi_frame_rate_fraction_info",
        )?;
        w.write_bits(
            u64::from(p.presentation_emdf_version),
            EMDF_VERSION_BITS,
            "presentation_emdf_version",
        )?;
        w.write_bits(
            u64::from(p.presentation_key_id),
            KEY_ID_BITS,
            "presentation_key_id",
        )?;
        match &p.channel {
            Some(ch) => {
                w.write_bool(true, "b_presentation_channel_coded")?;
                w.write_bits(
                    u64::from(ch.dsi_presentation_ch_mode),
                    CH_MODE_BITS,
                    "dsi_presentation_ch_mode",
                )?;
                if (CH_MODE_WIDE_FIRST..=CH_MODE_WIDE_LAST).contains(&ch.dsi_presentation_ch_mode) {
                    let b4 = ch.pres_b_4_back_channels_present.ok_or(Error::InvalidInput(
                        "ac4_presentation_v1_dsi: ch_mode 11..14 without pres_b_4_back_channels_present",
                    ))?;
                    let top = ch.pres_top_channel_pairs.ok_or(Error::InvalidInput(
                        "ac4_presentation_v1_dsi: ch_mode 11..14 without pres_top_channel_pairs",
                    ))?;
                    w.write_bool(b4, "pres_b_4_back_channels_present")?;
                    w.write_bits(u64::from(top), TOP_CHANNELS_BITS, "pres_top_channel_pairs")?;
                }
                w.write_bits(0, RESERVED_BITS, "reserved_zero")?;
                w.write_bits(
                    u64::from(ch.presentation_v1_channel_groups),
                    CHANNEL_GROUPS_BITS,
                    "presentation_v1_channel_groups",
                )?;
            }
            None => w.write_bool(false, "b_presentation_channel_coded")?,
        }
        w.write_bool(p.b_presentation_core_differs, "b_presentation_core_differs")?;
        if p.b_presentation_core_differs {
            let core = p.core.as_ref().ok_or(Error::InvalidInput(
                "ac4_presentation_v1_dsi: b_presentation_core_differs without core fields",
            ))?;
            w.write_bool(
                core.b_presentation_core_channel_coded,
                "b_presentation_core_channel_coded",
            )?;
            if core.b_presentation_core_channel_coded {
                let mode = core
                    .dsi_presentation_channel_mode_core
                    .ok_or(Error::InvalidInput(
                        "ac4_presentation_v1_dsi: core channel coded without channel mode",
                    ))?;
                w.write_bits(
                    u64::from(mode),
                    CORE_CHANNEL_MODE_BITS,
                    "dsi_presentation_channel_mode_core",
                )?;
            }
        }
        match &p.filter {
            Some(f) => {
                w.write_bool(true, "b_presentation_filter")?;
                w.write_bool(f.b_enable_presentation, "b_enable_presentation")?;
                let len = u8::try_from(f.filter_data.len()).map_err(|_| {
                    Error::InvalidInput(
                        "ac4_presentation_v1_dsi: filter_data longer than 255 bytes",
                    )
                })?;
                w.write_bits(u64::from(len), N_FILTER_BYTES_BITS, "n_filter_bytes")?;
                for &b in &f.filter_data {
                    w.write_bits(u64::from(b), FILTER_DATA_BITS, "filter_data")?;
                }
            }
            None => w.write_bool(false, "b_presentation_filter")?,
        }
        if p.presentation_config_v1 == CONFIG_V1_SINGLE_GROUP {
            let g = p.substream_groups.first().ok_or(Error::InvalidInput(
                "ac4_presentation_v1_dsi: single-group config without a substream group",
            ))?;
            g.write(&mut w)?;
        } else {
            w.write_bool(p.b_multi_pid.unwrap_or(false), "b_multi_pid")?;
            let groups = &p.substream_groups;
            match p.presentation_config_v1 {
                low if low <= MAX_CONFIG_HIGH && groups.len() == GROUPS_FOR_CONFIG_LOW => {
                    for g in groups {
                        g.write(&mut w)?;
                    }
                }
                high if high <= MAX_CONFIG_MID && groups.len() == GROUPS_FOR_CONFIG_HIGH => {
                    for g in groups {
                        g.write(&mut w)?;
                    }
                }
                CONFIG_V1_ARBITRARY => {
                    let m2 = p.n_substream_groups_minus2.ok_or(Error::InvalidInput(
                        "ac4_presentation_v1_dsi: config 5 without n_substream_groups_minus2",
                    ))?;
                    w.write_bits(
                        u64::from(m2),
                        N_GROUPS_MINUS2_BITS,
                        "n_substream_groups_minus2",
                    )?;
                    if groups.len() != usize::from(m2) + GROUPS_BASE {
                        return Err(Error::InvalidInput(
                            "ac4_presentation_v1_dsi: config 5 group count does not match n_substream_groups_minus2",
                        ));
                    }
                    for g in groups {
                        g.write(&mut w)?;
                    }
                }
                other if other > CONFIG_V1_ARBITRARY => {
                    // §E.10.1: `n_skip_bytes` (7 bits) then that many bytes of
                    // `skip_data`. The model writes it empty.
                    w.write_bits(0, N_SKIP_BYTES_BITS, "n_skip_bytes")?;
                }
                _ => {
                    return Err(Error::InvalidInput(
                        "ac4_presentation_v1_dsi: presentation_config_v1 and substream_groups disagree",
                    ));
                }
            }
        }
        w.write_bool(p.b_pre_virtualized, "b_pre_virtualized")?;
        b_add_emdf_substreams = !p.emdf_substreams.is_empty();
        w.write_bool(b_add_emdf_substreams, "b_add_emdf_substreams")?;
    }
    if b_add_emdf_substreams {
        let n = u8::try_from(p.emdf_substreams.len()).map_err(|_| {
            Error::InvalidInput("ac4_presentation_v1_dsi: more than 127 EMDF substreams")
        })?;
        w.write_bits(u64::from(n), N_ADD_EMDF_BITS, "n_add_emdf_substreams")?;
        for e in &p.emdf_substreams {
            w.write_bits(
                u64::from(e.substream_emdf_version),
                SUBSTREAM_EMDF_VERSION_BITS,
                "substream_emdf_version",
            )?;
            w.write_bits(
                u64::from(e.substream_key_id),
                SUBSTREAM_KEY_ID_BITS,
                "substream_key_id",
            )?;
        }
    }
    match &p.bitrate {
        Some(b) => {
            w.write_bool(true, "b_presentation_bitrate_info")?;
            b.write(&mut w)?;
        }
        None => w.write_bool(false, "b_presentation_bitrate_info")?,
    }
    match &p.alternative {
        Some(a) => {
            w.write_bool(true, "b_alternative")?;
            w.align();
            // alternative_info() + the trailing byte_align belongs to the
            // presentation body; the de_indicator tail follows the aligned
            // body only when room remains.
            write_alternative_info(&mut w, a)?;
        }
        None => w.write_bool(false, "b_alternative")?,
    }
    w.align();
    let tail = p.de_indicator.is_some();
    if tail {
        w.write_bool(p.de_indicator.unwrap_or(false), "de_indicator")?;
        w.write_bool(
            p.immersive_audio_indicator.unwrap_or(false),
            "immersive_audio_indicator",
        )?;
        w.write_bits(0, TAIL_RESERVED_BITS, "reserved")?;
        match p.extended_presentation_id {
            Some(id) => {
                w.write_bool(true, "b_extended_presentation_id")?;
                w.write_bits(
                    u64::from(id),
                    EXTENDED_PRESENTATION_ID_BITS,
                    "extended_presentation_id",
                )?;
            }
            None => {
                w.write_bool(false, "b_extended_presentation_id")?;
                w.write_bits(0, BIT_BITS, "reserved")?;
            }
        }
    }
    w.align();
    Ok(w.into_vec())
}

fn write_alternative_info(w: &mut Writer, a: &Ac4AlternativeInfo) -> Result<()> {
    let name_len = u16::try_from(a.presentation_name.len()).map_err(|_| {
        Error::InvalidInput("alternative_info: presentation_name longer than 65535 bytes")
    })?;
    w.write_bits(u64::from(name_len), ALT_NAME_LEN_BITS, "name_len")?;
    for &b in &a.presentation_name {
        w.write_bits(u64::from(b), BODY_BYTE_BITS, "presentation_name")?;
    }
    let n = u8::try_from(a.targets.len())
        .map_err(|_| Error::InvalidInput("alternative_info: more than 31 targets"))?;
    w.write_bits(u64::from(n), ALT_N_TARGETS_BITS, "n_targets")?;
    for t in &a.targets {
        w.write_bits(
            u64::from(t.target_md_compat),
            ALT_TARGET_MD_COMPAT_BITS,
            "target_md_compat",
        )?;
        w.write_bits(
            u64::from(t.target_device_category),
            ALT_TARGET_DEVICE_BITS,
            "target_device_category",
        )?;
    }
    Ok(())
}
