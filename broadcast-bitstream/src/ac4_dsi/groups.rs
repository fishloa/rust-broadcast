//! `ac4_substream_group_dsi()` (ETSI TS 103 190-2 V1.3.1 §E.11) — the
//! substream group records inside `ac4_presentation_v1_dsi()`.
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-annex-e-ac4-dsi-v1.md`
//! §E.11.1–§E.11.2.

use super::bitrate::{Reader, Writer};
use super::sf::Ac4DsiSfMultiplier;
use crate::error::{Error, Result};
use alloc::vec::Vec;

/// Widths of §E.11.1.
const FLAG_BITS: u32 = 1;
const N_SUBSTREAMS_BITS: u32 = 8;
const DSI_SF_MULTIPLIER_BITS: u32 = 2;
const BITRATE_INDICATOR_BITS: u32 = 5;
const RESERVED_BITS: u32 = 6;
/// Byte width of a `language_tag_bytes` entry / `language_tag_bytes` byte.
const LANGUAGE_TAG_BYTE_BITS: u32 = 8;
const CHANNEL_GROUP_BITS: u32 = 18;
const N_DMX_BITS: u32 = 4;
const N_UMX_BITS: u32 = 6;
const CONTENT_CLASSIFIER_BITS: u32 = 3;
const LANGUAGE_TAG_BYTES_BITS: u32 = 6;
/// `n_language_tag_bytes` is a 6-bit field: at most `(1 << 6) - 1` bytes.
const LANGUAGE_TAG_RANGE_BASE: usize = 1;

/// One substream inside an `ac4_substream_group_dsi()` (§E.11.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4SubstreamDsi {
    pub(super) sf_multiplier: Ac4DsiSfMultiplier,
    pub(super) bitrate_indicator: Option<u8>,
    pub(super) channel: Option<Ac4SubstreamChannelDsi>,
    pub(super) objects: Option<Ac4SubstreamObjectDsi>,
    pub(super) content_type: Option<Ac4SubstreamContentTypeDsi>,
}

/// The channel-coded half of a substream DSI (§E.11.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4SubstreamChannelDsi {
    pub(super) channel_groups: u32,
}

/// The object-coded half of a substream DSI (§E.11.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4SubstreamObjectDsi {
    pub(super) b_ajoc: bool,
    pub(super) b_static_dmx: Option<bool>,
    pub(super) n_dmx_objects_minus1: Option<u8>,
    pub(super) n_umx_objects_minus1: Option<u8>,
    pub(super) b_bed_objects: bool,
    pub(super) b_dynamic_objects: bool,
    pub(super) b_isf_objects: bool,
}

/// `b_content_type` block of a substream DSI (§E.11.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4SubstreamContentTypeDsi {
    pub(super) content_classifier: u8,
    pub(super) language_tag: Vec<u8>,
}

/// `ac4_substream_group_dsi()` (§E.11.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4SubstreamGroupDsi {
    pub(super) b_substreams_present: bool,
    pub(super) b_hsf_ext: bool,
    pub(super) b_channel_coded: bool,
    pub(super) n_substreams: u8,
    pub(super) substreams: Vec<Ac4SubstreamDsi>,
}

impl Ac4SubstreamGroupDsi {
    /// `b_substreams_present`: whether the group's substreams are stored in
    /// the track (§E.11.2 Table E.15).
    #[must_use]
    pub fn b_substreams_present(&self) -> bool {
        self.b_substreams_present
    }

    /// `b_hsf_ext`: spectral data for high sampling frequencies (§E.11.2).
    #[must_use]
    pub fn b_hsf_ext(&self) -> bool {
        self.b_hsf_ext
    }

    /// `b_channel_coded`: whether the group's substreams are channel coded.
    #[must_use]
    pub fn b_channel_coded(&self) -> bool {
        self.b_channel_coded
    }

    /// `n_substreams`: the number of substreams (`n_lf_substreams`).
    #[must_use]
    pub fn n_substreams(&self) -> u8 {
        self.n_substreams
    }

    /// The substreams of the group.
    #[must_use]
    pub fn substreams(&self) -> &[Ac4SubstreamDsi] {
        &self.substreams
    }

    pub(super) fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let b_substreams_present = r.flag("b_substreams_present")?;
        let b_hsf_ext = r.flag("b_hsf_ext")?;
        let b_channel_coded = r.flag("b_channel_coded")?;
        let n_substreams = r.u8(N_SUBSTREAMS_BITS, "n_substreams")?;
        let mut substreams = Vec::with_capacity(usize::from(n_substreams));
        for _ in 0..n_substreams {
            substreams.push(Ac4SubstreamDsi::parse(r, b_channel_coded)?);
        }
        Ok(Self {
            b_substreams_present,
            b_hsf_ext,
            b_channel_coded,
            n_substreams,
            substreams,
        })
    }

    pub(super) fn write(&self, w: &mut Writer) -> Result<()> {
        w.write_bool(self.b_substreams_present, "b_substreams_present")?;
        w.write_bool(self.b_hsf_ext, "b_hsf_ext")?;
        w.write_bool(self.b_channel_coded, "b_channel_coded")?;
        w.write_bits(
            u64::from(self.n_substreams),
            N_SUBSTREAMS_BITS,
            "n_substreams",
        )?;
        for s in &self.substreams {
            s.write(w, self.b_channel_coded)?;
        }
        Ok(())
    }
}

impl Ac4SubstreamDsi {
    /// The substream's `dsi_sf_multiplier` (§E.11.1).
    #[must_use]
    pub fn sf_multiplier(&self) -> Ac4DsiSfMultiplier {
        self.sf_multiplier
    }

    /// `substream_bitrate_indicator` when `b_substream_bitrate_indicator` is set.
    #[must_use]
    pub fn bitrate_indicator(&self) -> Option<u8> {
        self.bitrate_indicator
    }

    /// The channel-coded fields when `b_channel_coded` is set.
    #[must_use]
    pub fn channel(&self) -> Option<&Ac4SubstreamChannelDsi> {
        self.channel.as_ref()
    }

    /// The object-coded fields when `b_channel_coded` is clear.
    #[must_use]
    pub fn objects(&self) -> Option<&Ac4SubstreamObjectDsi> {
        self.objects.as_ref()
    }

    /// The substream's `b_content_type` block.
    #[must_use]
    pub fn content_type(&self) -> Option<&Ac4SubstreamContentTypeDsi> {
        self.content_type.as_ref()
    }

    fn parse(r: &mut Reader<'_>, b_channel_coded: bool) -> Result<Self> {
        let sf_multiplier =
            Ac4DsiSfMultiplier::from_raw(r.u8(DSI_SF_MULTIPLIER_BITS, "dsi_sf_multiplier")?);
        let bitrate_indicator = if r.flag("b_substream_bitrate_indicator")? {
            Some(r.u8(BITRATE_INDICATOR_BITS, "substream_bitrate_indicator")?)
        } else {
            None
        };
        let (channel, objects) = if b_channel_coded {
            let _reserved = r.bits(RESERVED_BITS, "reserved_zero")?;
            let channel_groups_raw = r.bits(CHANNEL_GROUP_BITS, "dsi_substream_channel_groups")?;
            let channel_groups = u32::try_from(channel_groups_raw)
                .map_err(|_| super::overflow("dsi_substream_channel_groups", channel_groups_raw))?;
            (Some(Ac4SubstreamChannelDsi { channel_groups }), None)
        } else {
            let b_ajoc = r.flag("b_ajoc")?;
            let (b_static_dmx, n_dmx_objects_minus1, n_umx_objects_minus1) = if b_ajoc {
                let b_static_dmx = r.flag("b_static_dmx")?;
                let n_dmx = if b_static_dmx {
                    None
                } else {
                    Some(r.u8(N_DMX_BITS, "n_dmx_objects_minus1")?)
                };
                let n_umx = Some(r.u8(N_UMX_BITS, "n_umx_objects_minus1")?);
                (Some(b_static_dmx), n_dmx, n_umx)
            } else {
                (None, None, None)
            };
            let b_bed_objects = r.flag("b_substream_contains_bed_objects")?;
            let b_dynamic_objects = r.flag("b_substream_contains_dynamic_objects")?;
            let b_isf_objects = r.flag("b_substream_contains_ISF_objects")?;
            let _reserved = r.bits(FLAG_BITS, "reserved")?;
            (
                None,
                Some(Ac4SubstreamObjectDsi {
                    b_ajoc,
                    b_static_dmx,
                    n_dmx_objects_minus1,
                    n_umx_objects_minus1,
                    b_bed_objects,
                    b_dynamic_objects,
                    b_isf_objects,
                }),
            )
        };
        let content_type = parse_content_type(r)?;
        Ok(Self {
            sf_multiplier,
            bitrate_indicator,
            channel,
            objects,
            content_type,
        })
    }

    fn write(&self, w: &mut Writer, b_channel_coded: bool) -> Result<()> {
        w.write_bits(
            u64::from(self.sf_multiplier.raw()),
            DSI_SF_MULTIPLIER_BITS,
            "dsi_sf_multiplier",
        )?;
        match self.bitrate_indicator {
            Some(v) => {
                w.write_bool(true, "b_substream_bitrate_indicator")?;
                w.write_bits(
                    u64::from(v),
                    BITRATE_INDICATOR_BITS,
                    "substream_bitrate_indicator",
                )?;
            }
            None => w.write_bool(false, "b_substream_bitrate_indicator")?,
        }
        if b_channel_coded {
            let channel = self.channel.as_ref().ok_or(Error::InvalidInput(
                "ac4_substream_group_dsi: b_channel_coded set without channel fields",
            ))?;
            w.write_bits(0, RESERVED_BITS, "reserved_zero")?;
            w.write_bits(
                u64::from(channel.channel_groups),
                CHANNEL_GROUP_BITS,
                "dsi_substream_channel_groups",
            )?;
        } else {
            let objects = self.objects.as_ref().ok_or(Error::InvalidInput(
                "ac4_substream_group_dsi: b_channel_coded clear without object fields",
            ))?;
            w.write_bool(objects.b_ajoc, "b_ajoc")?;
            if objects.b_ajoc {
                let b_static_dmx = objects
                    .b_static_dmx
                    .ok_or(Error::InvalidInput("substream DSI: missing b_static_dmx"))?;
                w.write_bool(b_static_dmx, "b_static_dmx")?;
                if !b_static_dmx {
                    let n = objects.n_dmx_objects_minus1.ok_or(Error::InvalidInput(
                        "substream DSI: missing n_dmx_objects_minus1",
                    ))?;
                    w.write_bits(u64::from(n), N_DMX_BITS, "n_dmx_objects_minus1")?;
                }
                let n = objects.n_umx_objects_minus1.ok_or(Error::InvalidInput(
                    "substream DSI: missing n_umx_objects_minus1",
                ))?;
                w.write_bits(u64::from(n), N_UMX_BITS, "n_umx_objects_minus1")?;
            }
            w.write_bool(objects.b_bed_objects, "b_substream_contains_bed_objects")?;
            w.write_bool(
                objects.b_dynamic_objects,
                "b_substream_contains_dynamic_objects",
            )?;
            w.write_bool(objects.b_isf_objects, "b_substream_contains_ISF_objects")?;
            w.write_bits(0, FLAG_BITS, "reserved")?;
        }
        write_content_type(w, self.content_type.as_ref())
    }
}

impl Ac4SubstreamChannelDsi {
    /// `dsi_substream_channel_groups[]` (18 bits, table A.27 channel
    /// groups, first bit = group 17).
    #[must_use]
    pub fn channel_groups(&self) -> u32 {
        self.channel_groups
    }
}

impl Ac4SubstreamObjectDsi {
    /// `b_ajoc`: A-JOC coded.
    #[must_use]
    pub fn b_ajoc(&self) -> bool {
        self.b_ajoc
    }

    /// `b_static_dmx`, present when `b_ajoc` is set.
    #[must_use]
    pub fn b_static_dmx(&self) -> Option<bool> {
        self.b_static_dmx
    }

    /// `n_dmx_objects_minus1` when `b_ajoc` is set and `b_static_dmx` is clear.
    #[must_use]
    pub fn n_dmx_objects_minus1(&self) -> Option<u8> {
        self.n_dmx_objects_minus1
    }

    /// `n_umx_objects_minus1` when `b_ajoc` is set.
    #[must_use]
    pub fn n_umx_objects_minus1(&self) -> Option<u8> {
        self.n_umx_objects_minus1
    }

    /// `b_substream_contains_bed_objects`.
    #[must_use]
    pub fn b_bed_objects(&self) -> bool {
        self.b_bed_objects
    }

    /// `b_substream_contains_dynamic_objects`.
    #[must_use]
    pub fn b_dynamic_objects(&self) -> bool {
        self.b_dynamic_objects
    }

    /// `b_substream_contains_ISF_objects`.
    #[must_use]
    pub fn b_isf_objects(&self) -> bool {
        self.b_isf_objects
    }
}

impl Ac4SubstreamContentTypeDsi {
    /// `content_classifier` (3 bits).
    #[must_use]
    pub fn content_classifier(&self) -> u8 {
        self.content_classifier
    }

    /// The language tag bytes (from `language_tag_bytes[]`, or the TOC's
    /// serialised chunks concatenated — §E.11.2).
    #[must_use]
    pub fn language_tag(&self) -> &[u8] {
        &self.language_tag
    }
}

/// `b_content_type` block of §E.11.1, shared by groups and substreams.
fn parse_content_type(r: &mut Reader<'_>) -> Result<Option<Ac4SubstreamContentTypeDsi>> {
    if !r.flag("b_content_type")? {
        return Ok(None);
    }
    let content_classifier = r.u8(CONTENT_CLASSIFIER_BITS, "content_classifier")?;
    let mut language_tag = Vec::new();
    if r.flag("b_language_indicator")? {
        let n = usize::from(r.u8(LANGUAGE_TAG_BYTES_BITS, "n_language_tag_bytes")?);
        for _ in 0..n {
            language_tag.push(r.u8(LANGUAGE_TAG_BYTE_BITS, "language_tag_bytes")?);
        }
    }
    Ok(Some(Ac4SubstreamContentTypeDsi {
        content_classifier,
        language_tag,
    }))
}

fn write_content_type(w: &mut Writer, section: Option<&Ac4SubstreamContentTypeDsi>) -> Result<()> {
    let Some(section) = section else {
        return w.write_bool(false, "b_content_type");
    };
    w.write_bool(true, "b_content_type")?;
    w.write_bits(
        u64::from(section.content_classifier),
        CONTENT_CLASSIFIER_BITS,
        "content_classifier",
    )?;
    if section.language_tag.is_empty() {
        return w.write_bool(false, "b_language_indicator");
    }
    let language_tag_max =
        (LANGUAGE_TAG_RANGE_BASE << LANGUAGE_TAG_BYTES_BITS) - LANGUAGE_TAG_RANGE_BASE;
    if section.language_tag.len() > language_tag_max {
        return Err(Error::InvalidInput(
            "ac4_substream_group_dsi: language tag longer than 63 bytes",
        ));
    }
    w.write_bool(true, "b_language_indicator")?;
    w.write_bits(
        section.language_tag.len() as u64,
        LANGUAGE_TAG_BYTES_BITS,
        "n_language_tag_bytes",
    )?;
    for &b in &section.language_tag {
        w.write_bits(u64::from(b), LANGUAGE_TAG_BYTE_BITS, "language_tag_bytes")?;
    }
    Ok(())
}
