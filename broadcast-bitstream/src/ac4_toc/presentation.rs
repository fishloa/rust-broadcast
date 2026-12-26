//! `ac4_presentation_v1_info()` and its sub-elements (ETSI TS 103 190-2
//! V1.3.1 §6.2.1.3 to §6.2.1.5, §6.2.1.7, §6.2.1.12): the presentation of a
//! `bitstream_version > 1` TOC, and the one a `bitstream_version` 1
//! presentation carries inside `presentation_config_ext_info()`.
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-ac4-toc.md`.

use super::Context;
use super::bit::{Cursor, Extended, Sink, ensure, inconsistent};
use super::substreams::{Ac4SubstreamGroupInfo, Ac4SubstreamKind};
use super::syntax::{Ac4EmdfInfo, read_substream_index, write_substream_index};
use crate::error::Result;
use alloc::boxed::Box;
use alloc::vec::Vec;

/// `presentation_config`: 3 bits, extended by `variable_bits(2)`.
const PRESENTATION_CONFIG: Extended = Extended::new(3, 2);
/// `presentation_config` 5 counts its substream groups, 6 is EMDF only, and 7
/// of a `bitstream_version` 1 presentation nests an
/// `ac4_presentation_v1_info()` (§6.2.1.3, §6.2.1.5).
const CONFIG_ARBITRARY: u16 = 5;
pub(super) const CONFIG_EMDF_ONLY: u16 = 6;
const CONFIG_NESTED: u16 = 7;
/// The `bitstream_version` whose `ac4_presentation_v1_info()` has no version
/// and no `md_compat`, and holds its substream groups in place.
pub(super) const BITSTREAM_VERSION_INLINE: u8 = 1;
/// `n_substream_groups_minus2`: 2 bits, extended by `variable_bits(2)`.
const N_GROUPS_MINUS2: Extended = Extended::new(2, 2);
const N_GROUPS_BASE: u32 = 2;
/// `group_index`: 3 bits, extended by `variable_bits(2)` (§6.2.1.7).
const GROUP_INDEX: Extended = Extended::new(3, 2);
/// `md_compat` is 3 bits (§6.2.1.3).
const MD_COMPAT_BITS: u32 = 3;
/// `presentation_id = variable_bits(2)`.
const PRESENTATION_ID_GROUP_BITS: u32 = 2;
/// `n_skip_bytes`: 5 bits, more with `variable_bits(2) << 5` (§6.2.1.5).
const N_SKIP_BYTES_BITS: u32 = 5;
const N_SKIP_BYTES_EXTENSION: u32 = 2;

/// `ac4_sgi_specifier()` calls and `n_substream_groups` of each counted
/// `presentation_config` (§6.2.1.3): the dialogue enhancement group of 1 and 4
/// is specified but not counted.
const FIXED_GROUPS: [(u32, u16); 5] = [(2, 2), (2, 1), (2, 2), (3, 3), (3, 2)];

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
/// `bitstream_version > 1` TOC, or the one nested in a `bitstream_version` 1
/// presentation ([`Ac4PresentationConfigExtInfo::presentation`]).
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
    pub(super) substream_groups: Vec<Ac4SubstreamGroupInfo>,
    pub(super) config_ext_info: Option<Ac4PresentationConfigExtInfo>,
    pub(super) b_pre_virtualized: bool,
    pub(super) b_add_emdf_substreams: bool,
    pub(super) add_emdf_info: Vec<Ac4EmdfInfo>,
    pub(super) b_alternative: bool,
    pub(super) b_pres_ndot: bool,
    pub(super) presentation_substream_index: Option<u32>,
}

/// `presentation_config_ext_info()` (§6.2.1.5): the body of a presentation
/// whose `presentation_config` has no layout of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4PresentationConfigExtInfo {
    pub(super) b_more_skip_bytes: bool,
    pub(super) presentation: Option<Box<Ac4PresentationV1Info>>,
    pub(super) padding: u8,
    pub(super) reserved: Vec<u8>,
}

impl Ac4PresentationConfigExtInfo {
    /// Parse `presentation_config_ext_info()`. `nests` is whether the bytes
    /// may start with an `ac4_presentation_v1_info()`.
    pub(super) fn parse(c: &mut Cursor<'_>, ctx: Context, nests: bool) -> Result<Self> {
        let mut n_skip_bytes = c.bits(N_SKIP_BYTES_BITS, "n_skip_bytes")?;
        let b_more_skip_bytes = c.flag("b_more_skip_bytes")?;
        if b_more_skip_bytes {
            n_skip_bytes +=
                c.variable_bits(N_SKIP_BYTES_EXTENSION, "n_skip_bytes")? << N_SKIP_BYTES_BITS;
        }
        let bytes = c.bytes(n_skip_bytes, "presentation_config_ext_info reserved")?;
        if nests && let Ok((presentation, padding, reserved)) = nested_presentation(&bytes, ctx) {
            return Ok(Self {
                b_more_skip_bytes,
                presentation: Some(Box::new(presentation)),
                padding,
                reserved,
            });
        }
        Ok(Self {
            b_more_skip_bytes,
            presentation: None,
            padding: 0,
            reserved: bytes,
        })
    }

    /// Write what [`Self::parse`] reads.
    pub(super) fn write(&self, w: &mut Sink, ctx: Context, nests: bool) -> Result<()> {
        let mut body = Sink::default();
        if let Some(presentation) = &self.presentation {
            ensure(
                nests,
                "presentation_config_ext_info",
                "only presentation_config 7 of bitstream_version 1 nests a presentation",
            )?;
            presentation.write(&mut body, ctx)?;
        }
        body.byte_align(self.padding, "presentation_config_ext_info reserved")?;
        body.bytes(&self.reserved, "presentation_config_ext_info reserved")?;
        let body = body.into_vec();
        let n_skip_bytes = body.len() as u64;
        let more = n_skip_bytes >> N_SKIP_BYTES_BITS;
        if self.b_more_skip_bytes {
            let low = n_skip_bytes - (more << N_SKIP_BYTES_BITS);
            w.bits(low, N_SKIP_BYTES_BITS, "n_skip_bytes")?;
            w.flag(true, "b_more_skip_bytes")?;
            w.variable_bits(more, N_SKIP_BYTES_EXTENSION, "n_skip_bytes")?;
        } else {
            w.bits(n_skip_bytes, N_SKIP_BYTES_BITS, "n_skip_bytes")?;
            w.flag(false, "b_more_skip_bytes")?;
        }
        w.bytes(&body, "presentation_config_ext_info reserved")
    }

    /// The `ac4_presentation_v1_info()` a `presentation_config` 7 of a
    /// `bitstream_version` 1 TOC starts with. `None` when the bytes do not hold
    /// one that parses, and inside a presentation that is itself nested: the
    /// bytes are then all in [`reserved`](Self::reserved).
    #[must_use]
    pub fn presentation(&self) -> Option<&Ac4PresentationV1Info> {
        self.presentation.as_deref()
    }

    /// The reserved bytes, after the nested presentation if there is one.
    #[must_use]
    pub fn reserved(&self) -> &[u8] {
        &self.reserved
    }
}

toc_getters!(Ac4PresentationConfigExtInfo {
    b_more_skip_bytes -> bool, "`b_more_skip_bytes`: whether `n_skip_bytes` was sent with its extension, which a length below 32 does not need.";
    padding -> u8, "The value of the 0 to 7 reserved bits that align the nested presentation.";
});

fn nested_presentation(bytes: &[u8], ctx: Context) -> Result<(Ac4PresentationV1Info, u8, Vec<u8>)> {
    let mut c = Cursor::new(bytes);
    let presentation = Ac4PresentationV1Info::parse(&mut c, ctx)?;
    let (padding, reserved) = c.tail("presentation_config_ext_info reserved")?;
    Ok((presentation, padding, reserved))
}

/// Read `presentation_config`, present unless the presentation has a single
/// substream (group).
pub(super) fn read_presentation_config(c: &mut Cursor<'_>, single: bool) -> Result<Option<u16>> {
    if single {
        return Ok(None);
    }
    let config = c.extended(PRESENTATION_CONFIG, "presentation_config")?;
    u16::try_from(config).map(Some).map_err(|_| {
        inconsistent(
            "presentation_config",
            u64::from(config),
            "extended presentation_config exceeds u16",
        )
    })
}

/// Write what [`read_presentation_config`] reads.
pub(super) fn write_presentation_config(
    w: &mut Sink,
    config: Option<u16>,
    single: bool,
) -> Result<()> {
    ensure(
        config.is_none() == single,
        "presentation_config",
        "a presentation has either a single substream (group) or a presentation_config",
    )?;
    match config {
        Some(config) => w.extended(
            u32::from(config),
            PRESENTATION_CONFIG,
            "presentation_config",
        ),
        None => Ok(()),
    }
}

/// `presentation_version()` (TS 103 190-1 §4.2.3.3, Table 6): unary
/// `1`-prefixed count terminated by a `0`, below 255 because
/// `ac4_dsi_v1()` stores the version in 8 bits (§E.6.1).
pub(super) fn read_presentation_version(c: &mut Cursor<'_>) -> Result<u8> {
    let mut version = 0u8;
    while c.flag("presentation_version")? {
        version += 1;
        if version == u8::MAX {
            return Err(inconsistent(
                "presentation_version",
                u64::from(version),
                "presentation_version is not below 255",
            ));
        }
    }
    Ok(version)
}

/// Write what [`read_presentation_version`] reads.
pub(super) fn write_presentation_version(w: &mut Sink, version: u8) -> Result<()> {
    ensure(
        version < u8::MAX,
        "presentation_version",
        "presentation_version is not below 255",
    )?;
    for _ in 0..version {
        w.flag(true, "presentation_version")?;
    }
    w.flag(false, "presentation_version")
}

/// Read `md_compat`.
pub(super) fn read_md_compat(c: &mut Cursor<'_>) -> Result<u8> {
    c.u8(MD_COMPAT_BITS, "md_compat")
}

/// Write what [`read_md_compat`] reads.
pub(super) fn write_md_compat(w: &mut Sink, md_compat: u8) -> Result<()> {
    w.bits(u64::from(md_compat), MD_COMPAT_BITS, "md_compat")
}

/// Read `b_presentation_id` and the `presentation_id` it announces.
pub(super) fn read_presentation_id(c: &mut Cursor<'_>) -> Result<Option<u32>> {
    if !c.flag("b_presentation_id")? {
        return Ok(None);
    }
    let id = c.variable_bits(PRESENTATION_ID_GROUP_BITS, "presentation_id")?;
    u32::try_from(id)
        .map(Some)
        .map_err(|_| inconsistent("presentation_id", id, "presentation_id exceeds u32"))
}

/// Write what [`read_presentation_id`] reads.
pub(super) fn write_presentation_id(w: &mut Sink, id: Option<u32>) -> Result<()> {
    w.flag(id.is_some(), "b_presentation_id")?;
    match id {
        Some(id) => w.variable_bits(u64::from(id), PRESENTATION_ID_GROUP_BITS, "presentation_id"),
        None => Ok(()),
    }
}

/// Read `n_add_emdf_substreams` and its `emdf_info()` elements, present when
/// `b_add_emdf_substreams` is set.
pub(super) fn read_add_emdf(c: &mut Cursor<'_>, present: bool) -> Result<Vec<Ac4EmdfInfo>> {
    let mut infos = Vec::new();
    if present {
        for _ in 0..c.count_or_more("n_add_emdf_substreams")? {
            infos.push(Ac4EmdfInfo::parse(c, "add emdf_info")?);
        }
    }
    Ok(infos)
}

/// Write what [`read_add_emdf`] reads.
pub(super) fn write_add_emdf(w: &mut Sink, infos: &[Ac4EmdfInfo], present: bool) -> Result<()> {
    ensure(
        infos.is_empty() != present,
        "n_add_emdf_substreams",
        "b_add_emdf_substreams does not match the emdf_info() list",
    )?;
    if present {
        w.count_or_more(infos.len(), "n_add_emdf_substreams")?;
        for info in infos {
            info.write(w)?;
        }
    }
    Ok(())
}

/// Which bits `frame_rate_multiply_info()` has for a `frame_rate_index`
/// (TS 103 190-1 §4.2.3.4, Table 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MultiplySyntax {
    FlagAndBit,
    Flag,
    Absent,
}

impl MultiplySyntax {
    fn of(frame_rate_index: u8) -> Self {
        match frame_rate_index {
            RATE_MULTIPLIER_BIT_FIRST..=RATE_MULTIPLIER_BIT_LAST => Self::FlagAndBit,
            RATE_FLAG_FIRST..=RATE_FLAG_LAST | RATE_FLAG_MORE_FIRST..=RATE_FLAG_MORE_LAST => {
                Self::Flag
            }
            _ => Self::Absent,
        }
    }
}

impl Ac4FrameRateMultiply {
    pub(super) const NONE: Self = Self {
        b_multiplier: false,
        multiplier_bit: false,
    };

    /// Parse `frame_rate_multiply_info()`.
    pub(super) fn parse(c: &mut Cursor<'_>, frame_rate_index: u8) -> Result<Self> {
        let syntax = MultiplySyntax::of(frame_rate_index);
        let b_multiplier = syntax != MultiplySyntax::Absent && c.flag("b_multiplier")?;
        Ok(Self {
            b_multiplier,
            multiplier_bit: b_multiplier
                && syntax == MultiplySyntax::FlagAndBit
                && c.flag("multiplier_bit")?,
        })
    }

    /// Write what [`Self::parse`] reads.
    pub(super) fn write(&self, w: &mut Sink, frame_rate_index: u8) -> Result<()> {
        let syntax = MultiplySyntax::of(frame_rate_index);
        let has_bit = self.b_multiplier && syntax == MultiplySyntax::FlagAndBit;
        ensure(
            (syntax != MultiplySyntax::Absent || !self.b_multiplier)
                && (has_bit || !self.multiplier_bit),
            "frame_rate_multiply_info",
            "the frame_rate_index has no such multiplier",
        )?;
        if syntax != MultiplySyntax::Absent {
            w.flag(self.b_multiplier, "b_multiplier")?;
        }
        if has_bit {
            w.flag(self.multiplier_bit, "multiplier_bit")?;
        }
        Ok(())
    }

    /// `frame_rate_factor` (TS 103 190-1 §4.3.3.5.3, Table 87).
    #[must_use]
    pub fn frame_rate_factor(&self) -> u8 {
        if !self.b_multiplier {
            FRAME_RATE_FACTOR_BASE
        } else if self.multiplier_bit {
            FRAME_RATE_FACTOR_MULTIPLIED_FULL
        } else {
            FRAME_RATE_FACTOR_MULTIPLIED
        }
    }
}

impl Ac4FrameRateFraction {
    pub(super) const NONE: Self = Self {
        b_frame_rate_fraction: false,
        b_frame_rate_fraction_is_4: false,
    };

    /// Whether `frame_rate_fractions_info()` (§6.2.1.4) has
    /// `b_frame_rate_fraction`, and whether the flag has the second one.
    fn syntax(frame_rate_index: u8, frame_rate_factor: u8) -> (bool, bool) {
        let quarter = (QUARTER_RATE_FIRST..=QUARTER_RATE_LAST).contains(&frame_rate_index);
        let half = (FRACTION_RATE_FIRST..=FRACTION_RATE_LAST).contains(&frame_rate_index)
            && frame_rate_factor == FRAME_RATE_FACTOR_BASE;
        (half || quarter, quarter)
    }

    fn parse(c: &mut Cursor<'_>, frame_rate_index: u8, frame_rate_factor: u8) -> Result<Self> {
        let (half, quarter) = Self::syntax(frame_rate_index, frame_rate_factor);
        let b_frame_rate_fraction = half && c.flag("b_frame_rate_fraction")?;
        Ok(Self {
            b_frame_rate_fraction,
            b_frame_rate_fraction_is_4: b_frame_rate_fraction
                && quarter
                && c.flag("b_frame_rate_fraction_is_4")?,
        })
    }

    fn write(&self, w: &mut Sink, frame_rate_index: u8, frame_rate_factor: u8) -> Result<()> {
        let (half, quarter) = Self::syntax(frame_rate_index, frame_rate_factor);
        let has_is_4 = self.b_frame_rate_fraction && quarter;
        ensure(
            (half || !self.b_frame_rate_fraction) && (has_is_4 || !self.b_frame_rate_fraction_is_4),
            "frame_rate_fractions_info",
            "the frame_rate_index has no such fraction",
        )?;
        if half {
            w.flag(self.b_frame_rate_fraction, "b_frame_rate_fraction")?;
        }
        if has_is_4 {
            w.flag(
                self.b_frame_rate_fraction_is_4,
                "b_frame_rate_fraction_is_4",
            )?;
        }
        Ok(())
    }
}

impl Ac4PresentationV1Info {
    /// A presentation up to the end of `presentation_version()`, with nothing
    /// of the body that `presentation_config` 6 leaves out.
    fn without_body(
        presentation_config: Option<u16>,
        presentation_version: u8,
        add_emdf_info: Vec<Ac4EmdfInfo>,
    ) -> Self {
        Self {
            b_single_substream_group: presentation_config.is_none(),
            presentation_config,
            presentation_version,
            md_compat: None,
            b_presentation_id: false,
            presentation_id: None,
            frame_rate_multiply: Ac4FrameRateMultiply::NONE,
            frame_rate_fraction: Ac4FrameRateFraction::NONE,
            frame_rate_factor: FRAME_RATE_FACTOR_BASE,
            emdf: None,
            b_presentation_filter: false,
            b_enable_presentation: None,
            sgi_group_indices: Vec::new(),
            b_multi_pid: false,
            n_substream_groups: 0,
            substream_groups: Vec::new(),
            config_ext_info: None,
            b_pre_virtualized: false,
            b_add_emdf_substreams: true,
            add_emdf_info,
            b_alternative: false,
            b_pres_ndot: false,
            presentation_substream_index: None,
        }
    }

    /// Parse `ac4_presentation_v1_info()` (§6.2.1.3).
    pub(super) fn parse(c: &mut Cursor<'_>, ctx: Context) -> Result<Self> {
        let inline = ctx.bitstream_version == BITSTREAM_VERSION_INLINE;
        let single = c.flag("b_single_substream_group")?;
        let presentation_config = read_presentation_config(c, single)?;
        let presentation_version = if inline {
            0
        } else {
            read_presentation_version(c)?
        };
        if presentation_config == Some(CONFIG_EMDF_ONLY) {
            let add_emdf_info = read_add_emdf(c, true)?;
            return Ok(Self::without_body(
                presentation_config,
                presentation_version,
                add_emdf_info,
            ));
        }
        let mut info = Self::without_body(presentation_config, presentation_version, Vec::new());
        if !inline {
            info.md_compat = Some(read_md_compat(c)?);
        }
        info.presentation_id = read_presentation_id(c)?;
        info.b_presentation_id = info.presentation_id.is_some();
        info.frame_rate_multiply = Ac4FrameRateMultiply::parse(c, ctx.frame_rate_index)?;
        info.frame_rate_factor = info.frame_rate_multiply.frame_rate_factor();
        info.frame_rate_fraction =
            Ac4FrameRateFraction::parse(c, ctx.frame_rate_index, info.frame_rate_factor)?;
        info.emdf = Some(Ac4EmdfInfo::parse(c, "presentation emdf_info")?);
        info.b_presentation_filter = c.flag("b_presentation_filter")?;
        if info.b_presentation_filter {
            info.b_enable_presentation = Some(c.flag("b_enable_presentation")?);
        }
        let specifiers = match presentation_config {
            None => {
                info.n_substream_groups = 1;
                1
            }
            Some(config) => {
                info.b_multi_pid = c.flag("b_multi_pid")?;
                if let Some((specifiers, counted)) = FIXED_GROUPS.get(usize::from(config)) {
                    info.n_substream_groups = *counted;
                    *specifiers
                } else if config == CONFIG_ARBITRARY {
                    let n = c.extended(N_GROUPS_MINUS2, "n_substream_groups")? + N_GROUPS_BASE;
                    info.n_substream_groups = u16::try_from(n).map_err(|_| {
                        inconsistent(
                            "n_substream_groups",
                            u64::from(n),
                            "substream group count exceeds u16",
                        )
                    })?;
                    n
                } else {
                    info.config_ext_info =
                        Some(Ac4PresentationConfigExtInfo::parse(c, ctx, false)?);
                    0
                }
            }
        };
        for _ in 0..specifiers {
            if inline {
                info.substream_groups.push(Ac4SubstreamGroupInfo::parse(
                    c,
                    ctx,
                    info.frame_rate_factor,
                )?);
            } else {
                info.sgi_group_indices
                    .push(u64::from(c.extended(GROUP_INDEX, "group_index")?));
            }
        }
        info.b_pre_virtualized = c.flag("b_pre_virtualized")?;
        info.b_add_emdf_substreams = c.flag("b_add_emdf_substreams")?;
        info.b_alternative = c.flag("b_alternative")?;
        info.b_pres_ndot = c.flag("b_pres_ndot")?;
        info.presentation_substream_index =
            Some(read_substream_index(c, "presentation substream_index")?);
        info.add_emdf_info = read_add_emdf(c, info.b_add_emdf_substreams)?;
        Ok(info)
    }

    /// Write what [`Self::parse`] reads.
    pub(super) fn write(&self, w: &mut Sink, ctx: Context) -> Result<()> {
        let inline = ctx.bitstream_version == BITSTREAM_VERSION_INLINE;
        w.flag(self.b_single_substream_group, "b_single_substream_group")?;
        write_presentation_config(w, self.presentation_config, self.b_single_substream_group)?;
        if inline {
            ensure(
                self.presentation_version == 0,
                "presentation_version",
                "a presentation of bitstream_version 1 has no presentation_version()",
            )?;
        } else {
            write_presentation_version(w, self.presentation_version)?;
        }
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
        match self.md_compat {
            Some(md_compat) if !inline => write_md_compat(w, md_compat)?,
            None if inline => {}
            _ => {
                return Err(inconsistent(
                    "md_compat",
                    0,
                    "md_compat is present exactly when bitstream_version is not 1",
                ));
            }
        }
        ensure(
            self.b_presentation_id == self.presentation_id.is_some(),
            "presentation_id",
            "b_presentation_id does not match presentation_id",
        )?;
        write_presentation_id(w, self.presentation_id)?;
        ensure(
            self.frame_rate_factor == self.frame_rate_multiply.frame_rate_factor(),
            "frame_rate_factor",
            "frame_rate_factor does not follow from frame_rate_multiply_info()",
        )?;
        self.frame_rate_multiply.write(w, ctx.frame_rate_index)?;
        self.frame_rate_fraction
            .write(w, ctx.frame_rate_index, self.frame_rate_factor)?;
        self.emdf
            .ok_or_else(|| inconsistent("emdf_info", 0, "the presentation has no emdf_info()"))?
            .write(w)?;
        w.flag(self.b_presentation_filter, "b_presentation_filter")?;
        ensure(
            self.b_presentation_filter == self.b_enable_presentation.is_some(),
            "b_enable_presentation",
            "b_enable_presentation is present exactly when b_presentation_filter is set",
        )?;
        if let Some(enable) = self.b_enable_presentation {
            w.flag(enable, "b_enable_presentation")?;
        }
        self.write_groups(w, ctx, inline)?;
        w.flag(self.b_pre_virtualized, "b_pre_virtualized")?;
        w.flag(self.b_add_emdf_substreams, "b_add_emdf_substreams")?;
        w.flag(self.b_alternative, "b_alternative")?;
        w.flag(self.b_pres_ndot, "b_pres_ndot")?;
        let index = self.presentation_substream_index.ok_or_else(|| {
            inconsistent(
                "presentation substream_index",
                0,
                "the presentation has no ac4_presentation_substream_info()",
            )
        })?;
        write_substream_index(w, index, "presentation substream_index")?;
        write_add_emdf(w, &self.add_emdf_info, self.b_add_emdf_substreams)
    }

    fn write_groups(&self, w: &mut Sink, ctx: Context, inline: bool) -> Result<()> {
        let written = if inline {
            self.substream_groups.len()
        } else {
            self.sgi_group_indices.len()
        };
        let (specifiers, counted) = match self.presentation_config {
            None => {
                ensure(
                    !self.b_multi_pid,
                    "b_multi_pid",
                    "a single substream group has no b_multi_pid",
                )?;
                (1, 1)
            }
            Some(config) => {
                w.flag(self.b_multi_pid, "b_multi_pid")?;
                if let Some((specifiers, counted)) = FIXED_GROUPS.get(usize::from(config)) {
                    (*specifiers, *counted)
                } else if config == CONFIG_ARBITRARY {
                    let n = u32::from(self.n_substream_groups);
                    let minus2 = n.checked_sub(N_GROUPS_BASE).ok_or_else(|| {
                        inconsistent(
                            "n_substream_groups",
                            u64::from(n),
                            "presentation_config 5 has at least two substream groups",
                        )
                    })?;
                    w.extended(minus2, N_GROUPS_MINUS2, "n_substream_groups")?;
                    (n, self.n_substream_groups)
                } else {
                    (0, 0)
                }
            }
        };
        ensure(
            written == specifiers as usize
                && counted == self.n_substream_groups
                && self.substream_groups.is_empty() != (inline && specifiers > 0)
                && self.sgi_group_indices.is_empty() != (!inline && specifiers > 0),
            "n_substream_groups",
            "the substream groups do not match presentation_config",
        )?;
        ensure(
            self.config_ext_info.is_some() == (specifiers == 0),
            "presentation_config_ext_info",
            "presentation_config_ext_info() is present exactly for a presentation_config above 6",
        )?;
        if let Some(ext) = &self.config_ext_info {
            ext.write(w, ctx, false)?;
        }
        for group in &self.substream_groups {
            group.write(w, ctx, self.frame_rate_factor)?;
        }
        for index in &self.sgi_group_indices {
            let index = u32::try_from(*index)
                .map_err(|_| inconsistent("group_index", *index, "group_index exceeds 32 bits"))?;
            w.extended(index, GROUP_INDEX, "group_index")?;
        }
        Ok(())
    }
}

/// Whether `presentation_config_ext_info()` of an `ac4_presentation_info()`
/// starts with an `ac4_presentation_v1_info()` (§6.2.1.5).
pub(super) fn nests_presentation(ctx: Context, presentation_config: u16) -> bool {
    ctx.bitstream_version == BITSTREAM_VERSION_INLINE && presentation_config == CONFIG_NESTED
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
    /// presentation, in order (§6.2.1.7): one per substream group of Table 53,
    /// so one more than [`n_substream_groups`](Self::n_substream_groups) for
    /// `presentation_config` 1 and 4.
    #[must_use]
    pub fn sgi_group_indices(&self) -> &[u64] {
        &self.sgi_group_indices
    }

    /// `b_multi_pid` (§6.2.1.3).
    #[must_use]
    pub fn b_multi_pid(&self) -> bool {
        self.b_multi_pid
    }

    /// The substream groups a nested presentation of a `bitstream_version` 1
    /// TOC holds in place of `group_index` values (§6.2.1.7); empty otherwise.
    #[must_use]
    pub fn substream_groups(&self) -> &[Ac4SubstreamGroupInfo] {
        &self.substream_groups
    }

    /// `presentation_config_ext_info()`, present for a `presentation_config`
    /// above 6.
    #[must_use]
    pub fn config_ext_info(&self) -> Option<&Ac4PresentationConfigExtInfo> {
        self.config_ext_info.as_ref()
    }

    /// `substream_index` of `ac4_presentation_substream_info()` (§6.2.1.12),
    /// absent for the EMDF-only configuration 6.
    #[must_use]
    pub fn presentation_substream_index(&self) -> Option<u32> {
        self.presentation_substream_index
    }

    /// `n_substream_groups` (§6.2.1.3): the dialogue enhancement group of
    /// `presentation_config` 1 and 4 is not counted.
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
    let counted = usize::from(presentation.n_substream_groups);
    for &gi in presentation.sgi_group_indices.iter().take(counted) {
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
            let mode = chan.channel_mode().ch_mode()?;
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
