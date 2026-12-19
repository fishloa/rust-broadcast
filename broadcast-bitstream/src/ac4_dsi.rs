//! `ac4_dsi_v1()` — the AC-4 decoder-specific information carried in the
//! ISOBMFF `dac4` box (ETSI TS 103 190-2 V1.3.1 Annex E: §E.6.1 syntax,
//! §E.7 `ac4_bitrate_dsi`, §E.10 `ac4_presentation_v1_dsi`, §E.11
//! `ac4_substream_group_dsi`), and its construction from a parsed
//! [`Ac4Toc`](crate::ac4_toc::Ac4Toc).
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-annex-e-ac4-dsi-v1.md`.
//!
//! [`Ac4DsiV1::from_toc`] builds the record from the first sync frame's
//! `ac4_toc()` (TS 103 190-2 §6.2.1): every field is derived from a TOC field
//! by the Annex E element-description tables (E.6–E.15), and the fields with
//! no TOC source follow their stated Annex E rule (the bit-rate fields:
//! [`Ac4BitrateDsi::unknown`]).
//!
//! [`Ac4DsiV1::parse`] reads any conformant `ac4_dsi_v1()` (a `dac4` from
//! another encoder is kept as-is), and [`Ac4DsiV1::to_bytes`] is its inverse
//! (`parse` → `to_bytes` is byte-identical for a canonical record).

mod bitrate;
mod build;
mod groups;
mod presentation;
mod sf;

pub use bitrate::{Ac4BitRateMode, Ac4BitrateDsi, bit_rate_mode_from_wait_frames};
pub use build::{Ac4DsiBuild, UNSOURCED_DSI_FIELDS};
pub use groups::{
    Ac4SubstreamChannelDsi, Ac4SubstreamContentTypeDsi, Ac4SubstreamDsi, Ac4SubstreamGroupDsi,
    Ac4SubstreamObjectDsi,
};
pub use presentation::{
    Ac4AlternativeInfo, Ac4AlternativeTarget, Ac4EmdfSubstreamDsi, Ac4PresentationChannelDsi,
    Ac4PresentationCoreDsi, Ac4PresentationFilterDsi, Ac4PresentationV1Dsi,
    ac4_channel_mode_of_ch_mode, dsi_core_mode,
};
pub use sf::{Ac4DsiSfMultiplier, dsi_sf_multiplier};

use crate::error::{Error, Result};
use alloc::vec::Vec;
use bitrate::{Reader, Writer};
use broadcast_core::error::InvalidValue;

/// `ac4_dsi_version` written by `ac4_dsi_v1()` (§E.6.1 Table E.6: "shall be
/// written equal to 1").
pub const AC4_DSI_VERSION: u8 = 1;
/// `bit_rate` value meaning the bit rate is unknown (§E.7.1 Table E.7).
pub const UNKNOWN_BITRATE: u32 = 0;
/// `bit_rate_precision` value meaning the precision is unknown (§E.7.1
/// Table E.7).
pub const UNKNOWN_BITRATE_PRECISION: u32 = u32::MAX;
/// `program_uuid` length in bytes.
const PROGRAM_UUID_BYTES: usize = 16;
/// `pres_bytes == 255` escape of §E.6.1.
const PRES_BYTES_ESCAPE: u8 = 255;
/// Field widths of `ac4_dsi_v1()` (§E.6.1 syntax).
const DSI_VERSION_BITS: u32 = 3;
const BITSTREAM_VERSION_BITS: u32 = 7;
const FS_INDEX_BITS: u32 = 1;
const FRAME_RATE_INDEX_BITS: u32 = 4;
const N_PRESENTATIONS_BITS: u32 = 9;
const SHORT_PROGRAM_ID_BITS: u32 = 16;
const PROGRAM_UUID_BYTE_BITS: u32 = 8;

/// The `ac4_dsi_v1()` record (ETSI TS 103 190-2 V1.3.1 §E.6.1) — the body of
/// an ISOBMFF `dac4` box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4DsiV1 {
    pub(super) ac4_dsi_version: u8,
    pub(super) bitstream_version: u8,
    pub(super) fs_index: u8,
    pub(super) frame_rate_index: u8,
    pub(super) n_presentations: u16,
    pub(super) program_id: Option<(u16, Option<[u8; PROGRAM_UUID_BYTES]>)>,
    pub(super) bitrate: Ac4BitrateDsi,
    pub(super) presentations: Vec<Ac4DsiPresentation>,
}

/// One `ac4_dsi_v1()` presentation entry: its `presentation_version`, the
/// `pres_bytes` length it occupies, and the parsed form for the version Annex E
/// models (`ac4_presentation_v1_dsi()` for version 1; a v0 or other version
/// keeps its bytes opaque).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Ac4DsiPresentation {
    /// `presentation_version == 1`: `ac4_presentation_v1_dsi()`.
    V1(Ac4PresentationV1Dsi),
    /// Any other `presentation_version` (0, or a future version): the body
    /// bytes as carried, so the record round-trips byte-exact.
    Opaque {
        /// The `presentation_version` byte.
        version: u8,
        /// The `pres_bytes` bytes after the version and length fields.
        body: Vec<u8>,
    },
}

impl Ac4DsiV1 {
    /// Parse an `ac4_dsi_v1()` byte string (the body of a `dac4` box).
    ///
    /// # Errors
    /// The bytes end inside the record, a `pres_bytes` count runs past the
    /// record, or a field overflows its width.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let ac4_dsi_version = r.u8(DSI_VERSION_BITS, "ac4_dsi_version")?;
        let bitstream_version = r.u8(BITSTREAM_VERSION_BITS, "bitstream_version")?;
        let fs_index = r.u8(FS_INDEX_BITS, "fs_index")?;
        let frame_rate_index = r.u8(FRAME_RATE_INDEX_BITS, "frame_rate_index")?;
        let n_presentations_raw = r.bits(N_PRESENTATIONS_BITS, "n_presentations")?;
        let n_presentations = u16::try_from(n_presentations_raw)
            .map_err(|_| overflow("n_presentations", n_presentations_raw))?;
        let program_id = if bitstream_version > 1 && r.flag("b_program_id")? {
            let short_program_id = r.u16(SHORT_PROGRAM_ID_BITS, "short_program_id")?;
            let uuid = if r.flag("b_uuid")? {
                Some(r.uuid("program_uuid")?)
            } else {
                None
            };
            Some((short_program_id, uuid))
        } else {
            None
        };
        let bitrate = Ac4BitrateDsi::parse(&mut r)?;
        r.byte_align();
        let mut presentations = Vec::new();
        for _ in 0..n_presentations {
            presentations.push(presentation::parse_presentation(&mut r)?);
        }
        Ok(Self {
            ac4_dsi_version,
            bitstream_version,
            fs_index,
            frame_rate_index,
            n_presentations,
            program_id,
            bitrate,
            presentations,
        })
    }

    /// Serialize to the `ac4_dsi_v1()` byte string.
    ///
    /// # Errors
    /// A field overflows its width (never for a value this module built).
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut w = Writer::new();
        w.write_bits(
            u64::from(self.ac4_dsi_version),
            DSI_VERSION_BITS,
            "ac4_dsi_version",
        )?;
        w.write_bits(
            u64::from(self.bitstream_version),
            BITSTREAM_VERSION_BITS,
            "bitstream_version",
        )?;
        w.write_bits(u64::from(self.fs_index), FS_INDEX_BITS, "fs_index")?;
        w.write_bits(
            u64::from(self.frame_rate_index),
            FRAME_RATE_INDEX_BITS,
            "frame_rate_index",
        )?;
        w.write_bits(
            u64::from(self.n_presentations),
            N_PRESENTATIONS_BITS,
            "n_presentations",
        )?;
        if self.bitstream_version > 1 {
            if let Some((short_program_id, uuid)) = &self.program_id {
                w.write_bool(true, "b_program_id")?;
                w.write_bits(
                    u64::from(*short_program_id),
                    SHORT_PROGRAM_ID_BITS,
                    "short_program_id",
                )?;
                match uuid {
                    Some(uuid) => {
                        w.write_bool(true, "b_uuid")?;
                        for &b in uuid {
                            w.write_bits(u64::from(b), PROGRAM_UUID_BYTE_BITS, "program_uuid")?;
                        }
                    }
                    None => w.write_bool(false, "b_uuid")?,
                }
            } else {
                w.write_bool(false, "b_program_id")?;
            }
        }
        self.bitrate.write(&mut w)?;
        w.align();
        for p in &self.presentations {
            presentation::write_presentation(&mut w, p)?;
        }
        Ok(w.into_vec())
    }

    /// `ac4_dsi_version` (§E.6.1): 1 for an `ac4_dsi_v1()`.
    #[must_use]
    pub fn ac4_dsi_version(&self) -> u8 {
        self.ac4_dsi_version
    }

    /// `bitstream_version`, copied from `ac4_toc/bitstream_version` (§E.6.1).
    #[must_use]
    pub fn bitstream_version(&self) -> u8 {
        self.bitstream_version
    }

    /// `fs_index`, copied from `ac4_toc/fs_index` (§E.6.1).
    #[must_use]
    pub fn fs_index(&self) -> u8 {
        self.fs_index
    }

    /// `frame_rate_index`, copied from `ac4_toc/frame_rate_index` (§E.6.1).
    #[must_use]
    pub fn frame_rate_index(&self) -> u8 {
        self.frame_rate_index
    }

    /// `n_presentations`, copied from `ac4_toc/n_presentations` (§E.6.1).
    #[must_use]
    pub fn n_presentations(&self) -> u16 {
        self.n_presentations
    }

    /// `(short_program_id, program_uuid)` when `b_program_id` is set.
    #[must_use]
    pub fn program_id(&self) -> Option<(u16, Option<[u8; PROGRAM_UUID_BYTES]>)> {
        self.program_id
    }

    /// The stream-level `ac4_bitrate_dsi()`.
    #[must_use]
    pub fn bitrate(&self) -> &Ac4BitrateDsi {
        &self.bitrate
    }

    /// The presentations, in `ac4_dsi_v1()` order.
    #[must_use]
    pub fn presentations(&self) -> &[Ac4DsiPresentation] {
        &self.presentations
    }
}

impl Reader<'_> {
    /// Read the 128-bit `program_uuid` of §E.6.1 as 16 bytes.
    pub(super) fn uuid(&mut self, what: &'static str) -> Result<[u8; PROGRAM_UUID_BYTES]> {
        let mut uuid = [0u8; PROGRAM_UUID_BYTES];
        for slot in &mut uuid {
            *slot = self.u8(PROGRAM_UUID_BYTE_BITS, what)?;
        }
        Ok(uuid)
    }
}

fn overflow(what: &'static str, value: u64) -> Error {
    Error::InvalidValue(InvalidValue::new(what, value, "exceeds the field width"))
}
