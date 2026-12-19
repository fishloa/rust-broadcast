//! ETSI TS 103 190-2 V1.3.1 §6.2.1 `ac4_toc()` — the AC-4 table of contents
//! of a `raw_ac4_frame()`, as far as the `ac4_dsi_v1()` record (Annex E) and
//! the substream it summarises need.
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-ac4-toc.md` §6.2.1.1
//! to §6.2.1.14 (syntax); `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-ac4-toc-semantics.md`
//! §6.3.2 (semantics); `private/specs-md/etsi_ts_103_190_1_v01.04.01_ac4_part1.md`
//! §4.2.2, §4.2.3 (sub-elements the Part 2 TOC calls), §4.2.14.15
//! (`emdf_reserved`).
//!
//! Parsing borrows nothing from the frame: the record is a plain owned
//! value. Bit patterns are read MSB-first through [`broadcast_core::bits`].

mod ajoc;
mod bit;
mod channels;
mod presentation;
mod substreams;
mod syntax;

pub use channels::ChannelMode;
pub use presentation::{
    Ac4FrameRateFraction, Ac4FrameRateMultiply, Ac4PresentationV1Info, pres_ch_mode,
};
pub use substreams::{
    Ac4SubstreamGroupInfo, Ac4SubstreamInfoAjoc, Ac4SubstreamInfoChan, Ac4SubstreamInfoObj,
    Ac4SubstreamKind,
};
pub use syntax::{Ac4ContentType, Ac4EmdfInfo, Ac4ProgramId, Ac4TocHeader};

use crate::error::{Error, Result};
use bit::Cursor;
use broadcast_core::error::InvalidValue;

/// `fs_index == 1`: 48 kHz base sampling frequency (TS 103 190-1 §4.3.3.2.5).
pub(super) const FS_INDEX_48K: u8 = 1;
/// Width of one `variable_bits(2)` extension group.
const VAR_EXTENSION_WIDTH: u32 = 2;
/// Width of one `variable_bits(3)` extension group.
const VAR_WIDE_EXTENSION_WIDTH: u32 = 3;

/// `ac4_toc()` (TS 103 190-2 V1.3.1 §6.2.1.1): the table of contents of one
/// AC-4 frame.
///
/// Only the `bitstream_version > 1` layout (Part 2 presentations and
/// substream groups) is modelled; a `bitstream_version <= 1` frame is
/// refused with [`Error::Unsupported`] (the v0/v1 presentation syntax of
/// TS 103 190-1 is not transcribed here).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4Toc {
    pub(super) header: Ac4TocHeader,
    pub(super) program_id: Option<Ac4ProgramId>,
    pub(super) presentations: alloc::vec::Vec<Ac4PresentationV1Info>,
    pub(super) substream_groups: alloc::vec::Vec<Ac4SubstreamGroupInfo>,
    pub(super) n_substreams: u16,
    pub(super) substream_sizes: alloc::vec::Vec<u64>,
    pub(super) toc_bits: usize,
}

impl Ac4Toc {
    /// Parse the `ac4_toc()` at the start of a `raw_ac4_frame()` (the sync
    /// frame's payload after `sync_word`/`frame_size`, Annex G.3).
    ///
    /// # Errors
    /// The frame ends inside the TOC, a `variable_bits` value overflows, or
    /// the frame is a `bitstream_version <= 1` TOC this parser does not
    /// implement.
    pub fn parse(raw_ac4_frame: &[u8]) -> Result<Self> {
        let mut c = Cursor::new(raw_ac4_frame);
        Self::parse_from(&mut c)
    }

    fn parse_from(c: &mut Cursor<'_>) -> Result<Self> {
        let header = Ac4TocHeader::parse(c)?;
        if header.bitstream_version <= 1 {
            return Err(Error::Unsupported(
                "ac4_toc with bitstream_version <= 1 (TS 103 190-1 §4.2.3 presentations)",
            ));
        }
        let program_id = Ac4ProgramId::parse(c)?;
        let mut presentations = alloc::vec::Vec::with_capacity(usize::from(header.n_presentations));
        for _ in 0..header.n_presentations {
            presentations.push(Ac4PresentationV1Info::parse(
                c,
                header.bitstream_version,
                header.frame_rate_index,
            )?);
        }
        let n_groups: usize = presentations
            .iter()
            .map(|p| usize::from(p.n_substream_groups))
            .sum();
        let mut substream_groups = alloc::vec::Vec::with_capacity(n_groups);
        for p in &presentations {
            for _ in 0..p.n_substream_groups {
                substream_groups.push(Ac4SubstreamGroupInfo::parse(
                    c,
                    header.fs_index,
                    p.frame_rate_factor,
                )?);
            }
        }
        let (n_substreams, substream_sizes) = substream_index_table(c)?;
        c.byte_align("ac4_toc byte_align")?;
        Ok(Self {
            header,
            program_id,
            presentations,
            substream_groups,
            n_substreams,
            substream_sizes,
            toc_bits: c.bits_read(),
        })
    }
}

/// `substream_index_table()` (TS 103 190-1 §4.2.3.11, Table 14): 2-bit
/// `n_substreams` (0 adds `variable_bits(2) + 4`), then `substream_size`
/// entries when `b_size_present` (implicit 1 unless `n_substreams == 1`),
/// each a 10-bit size extended by `variable_bits(2) << 10`.
fn substream_index_table(c: &mut Cursor<'_>) -> Result<(u16, alloc::vec::Vec<u64>)> {
    const N_BITS: u32 = 2;
    const BASE: u64 = 4;
    const SIZE_BITS: u32 = 10;
    let mut n = u64::from(c.u8(N_BITS, "n_substreams")?);
    if n == 0 {
        n = c.variable_bits(VAR_EXTENSION_WIDTH, "n_substreams")? + BASE;
    }
    let n_substreams = u16::try_from(n).map_err(|_| {
        Error::InvalidValue(InvalidValue::new(
            "n_substreams",
            n,
            "substream count exceeds u16",
        ))
    })?;
    let b_size_present = if n_substreams == 1 {
        c.flag("b_size_present")?
    } else {
        true
    };
    let mut sizes = alloc::vec::Vec::new();
    if b_size_present {
        sizes.reserve(usize::from(n_substreams));
        for _ in 0..n_substreams {
            let b_more_bits = c.flag("b_more_bits")?;
            let mut size = c.bits(SIZE_BITS, "substream_size")?;
            if b_more_bits {
                size += c.variable_bits(VAR_EXTENSION_WIDTH, "substream_size")? << SIZE_BITS;
            }
            sizes.push(size);
        }
    }
    Ok((n_substreams, sizes))
}

impl Ac4Toc {
    /// The fixed header (`bitstream_version` … `payload_base`).
    #[must_use]
    pub fn header(&self) -> &Ac4TocHeader {
        &self.header
    }

    /// The optional program identification (`bitstream_version > 1`).
    #[must_use]
    pub fn program_id(&self) -> Option<&Ac4ProgramId> {
        self.program_id.as_ref()
    }

    /// The presentations, in `ac4_toc()` order.
    #[must_use]
    pub fn presentations(&self) -> &[Ac4PresentationV1Info] {
        &self.presentations
    }

    /// The substream groups, in `ac4_toc()` order (one per
    /// `ac4_sgi_specifier()` / `b_single_substream_group` the presentations
    /// reference).
    #[must_use]
    pub fn substream_groups(&self) -> &[Ac4SubstreamGroupInfo] {
        &self.substream_groups
    }

    /// `n_substreams` of `substream_index_table()`.
    #[must_use]
    pub fn n_substreams(&self) -> u16 {
        self.n_substreams
    }

    /// `substream_size[]` of `substream_index_table()`.
    #[must_use]
    pub fn substream_sizes(&self) -> &[u64] {
        &self.substream_sizes
    }

    /// Bits the TOC occupies in `raw_ac4_frame()`, including `byte_align`.
    #[must_use]
    pub fn toc_bits(&self) -> usize {
        self.toc_bits
    }
}
