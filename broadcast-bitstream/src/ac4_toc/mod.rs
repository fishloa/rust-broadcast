//! ETSI TS 103 190-2 V1.3.1 §6.2.1 `ac4_toc()` — the AC-4 table of contents
//! of a `raw_ac4_frame()`, read and written.
//!
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-ac4-toc.md` §6.2.1.1
//! to §6.2.1.14 (syntax); `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-ac4-toc-semantics.md`
//! §6.3.2 (semantics); `private/specs-verified/etsi/ac4/ts-103-190-1-v1.4.1-ac4-toc.md`
//! (the TS 103 190-1 §4.2.2, §4.2.3 and §4.2.14.15 elements the TOC calls, and
//! the presentations of `bitstream_version` 0 and 1);
//! `private/specs-verified/etsi/ac4/ts-103-190-2-v1.3.1-oamd-common-data.md`
//! (§6.2.8, §6.2.9 elements of `oamd_common_data()`).
//!
//! Every syntax element is held, reserved ones included, and so is every
//! choice the syntax leaves to the encoder (a size extended by zero, the value
//! of the padding bits), so [`Serialize`] gives back the bytes [`Ac4Toc::parse`]
//! read. Counts and lengths are written from the data they count; a value that
//! contradicts the fields around it is an error, never a wrong bit.
//!
//! The `bitstream_version` 0 and 1 layouts are built from the specification
//! alone: no real stream with them has been available to check against.

/// Accessors of private fields: by value, or by reference after `ref`.
macro_rules! toc_getters {
    ($ty:ident { $($field:ident -> $ret:ty, $doc:literal;)* }) => {
        impl $ty {
            $(
                #[doc = $doc]
                #[must_use]
                pub fn $field(&self) -> $ret {
                    self.$field
                }
            )*
        }
    };
    (ref $ty:ident { $($field:ident -> $ret:ty, $doc:literal;)* }) => {
        impl $ty {
            $(
                #[doc = $doc]
                #[must_use]
                pub fn $field(&self) -> &$ret {
                    &self.$field
                }
            )*
        }
    };
}

mod ajoc;
mod bit;
mod channels;
mod oamd;
mod presentation;
mod presentation_info;
mod substreams;
mod syntax;
#[cfg(test)]
mod tests;

pub use ajoc::Ac4BedObjectAssignment;
pub use channels::ChannelMode;
pub use oamd::{
    Ac4BedDownmix, Ac4BedRenderInfo, Ac4DownmixGain, Ac4HeadphoneInfo, Ac4OamdAdditionalData,
    Ac4OamdCommonData, Ac4StereoDownmix, Ac4TopDownmix, Ac4Trim, Ac4TrimBalance, Ac4TrimConfig,
};
pub use presentation::{
    Ac4FrameRateFraction, Ac4FrameRateMultiply, Ac4PresentationConfigExtInfo,
    Ac4PresentationV1Info, pres_ch_mode,
};
pub use presentation_info::{Ac4PresentationInfo, Ac4SubstreamInfo};
pub use substreams::{
    Ac4BedAssignment, Ac4OamdSubstreamInfo, Ac4ObjectAssignment, Ac4SubstreamGroupInfo,
    Ac4SubstreamInfoAjoc, Ac4SubstreamInfoChan, Ac4SubstreamInfoObj, Ac4SubstreamKind,
};
pub use syntax::{Ac4ContentType, Ac4EmdfInfo, Ac4LanguageTag, Ac4ProgramId, Ac4TocHeader};

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use bit::{Cursor, Sink, ensure};
use broadcast_core::error::{InvalidValue, OutputBufferTooSmall};
use broadcast_core::{Parse, Serialize};

use crate::error::{Error, Result};

/// The largest `bitstream_version` whose presentations are
/// `ac4_presentation_info()`.
const PRESENTATION_INFO_VERSION_LAST: u8 = 1;
/// `substream_size`: 10 bits, more with `variable_bits(2) << 10` (Table 14).
const SUBSTREAM_SIZE_BITS: u32 = 10;
const SUBSTREAM_SIZE_EXTENSION: u32 = 2;

/// The header fields that select syntax further down the TOC.
#[derive(Debug, Clone, Copy)]
pub(super) struct Context {
    pub(super) bitstream_version: u8,
    pub(super) fs_index: u8,
    pub(super) frame_rate_index: u8,
}

/// `ac4_toc()` (TS 103 190-2 V1.3.1 §6.2.1.1): the table of contents of one
/// AC-4 frame.
///
/// A `bitstream_version` above 1 carries [`presentations`](Self::presentations)
/// and [`substream_groups`](Self::substream_groups); 0 and 1 carry
/// [`presentation_infos`](Self::presentation_infos) instead.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Ac4Toc {
    pub(super) header: Ac4TocHeader,
    pub(super) program_id: Option<Ac4ProgramId>,
    pub(super) presentation_infos: Vec<Ac4PresentationInfo>,
    pub(super) presentations: Vec<Ac4PresentationV1Info>,
    pub(super) substream_groups: Vec<Ac4SubstreamGroupInfo>,
    pub(super) n_substreams: u16,
    pub(super) substream_sizes: Vec<u64>,
    pub(super) substream_size_extended: Vec<bool>,
    pub(super) padding: u8,
    pub(super) toc_bits: usize,
}

impl Ac4Toc {
    /// Parse the `ac4_toc()` at the start of a `raw_ac4_frame()` (the sync
    /// frame's payload after `sync_word`/`frame_size`, Annex G.3). What
    /// follows the TOC is not read; [`toc_bits`](Self::toc_bits) is where it
    /// starts.
    ///
    /// # Errors
    /// The frame ends inside the TOC, a value is above the range this type
    /// holds, or the additional OAMD data does not fit the length it declares.
    pub fn parse(raw_ac4_frame: &[u8]) -> Result<Self> {
        let mut c = Cursor::new(raw_ac4_frame);
        Self::parse_from(&mut c)
    }

    fn parse_from(c: &mut Cursor<'_>) -> Result<Self> {
        let header = Ac4TocHeader::parse(c)?;
        let ctx = header.context();
        let mut program_id = None;
        let mut presentation_infos = Vec::new();
        let mut presentations = Vec::new();
        let mut substream_groups = Vec::new();
        if header.bitstream_version <= PRESENTATION_INFO_VERSION_LAST {
            for _ in 0..header.n_presentations {
                presentation_infos.push(Ac4PresentationInfo::parse(c, ctx)?);
            }
        } else {
            program_id = Ac4ProgramId::parse(c)?;
            for _ in 0..header.n_presentations {
                presentations.push(Ac4PresentationV1Info::parse(c, ctx)?);
            }
            let factors = GroupFactors::new(&presentations);
            for index in 0..total_n_substream_groups(&presentations) {
                let factor = factors.of(index);
                substream_groups.push(Ac4SubstreamGroupInfo::parse(c, ctx, factor)?);
            }
        }
        let table = SubstreamIndexTable::parse(c)?;
        let padding = c.byte_align("ac4_toc byte_align")?;
        Ok(Self {
            header,
            program_id,
            presentation_infos,
            presentations,
            substream_groups,
            n_substreams: table.n_substreams,
            substream_sizes: table.sizes,
            substream_size_extended: table.extended,
            padding,
            toc_bits: c.bits_read(),
        })
    }

    fn encode(&self) -> Result<Vec<u8>> {
        let ctx = self.header.context();
        let mut w = Sink::default();
        if ctx.bitstream_version <= PRESENTATION_INFO_VERSION_LAST {
            ensure(
                self.program_id.is_none()
                    && self.presentations.is_empty()
                    && self.substream_groups.is_empty(),
                "ac4_toc",
                "bitstream_version 0 and 1 carry ac4_presentation_info() only",
            )?;
            self.header.write(&mut w, self.presentation_infos.len())?;
            for p in &self.presentation_infos {
                p.write(&mut w, ctx)?;
            }
        } else {
            ensure(
                self.presentation_infos.is_empty(),
                "ac4_toc",
                "ac4_presentation_info() needs bitstream_version 0 or 1",
            )?;
            self.header.write(&mut w, self.presentations.len())?;
            Ac4ProgramId::write(self.program_id.as_ref(), &mut w)?;
            for p in &self.presentations {
                p.write(&mut w, ctx)?;
            }
            ensure(
                self.substream_groups.len() as u64 == total_n_substream_groups(&self.presentations),
                "total_n_substream_groups",
                "the substream groups do not match the largest group_index",
            )?;
            let factors = GroupFactors::new(&self.presentations);
            for (index, group) in (0..).zip(&self.substream_groups) {
                let factor = factors.of(index);
                group.write(&mut w, ctx, factor)?;
            }
        }
        self.write_substream_index_table(&mut w)?;
        w.byte_align(self.padding, "ac4_toc byte_align")?;
        Ok(w.into_vec())
    }

    fn write_substream_index_table(&self, w: &mut Sink) -> Result<()> {
        w.count_or_more(usize::from(self.n_substreams), "n_substreams")?;
        let b_size_present = !self.substream_sizes.is_empty();
        if self.n_substreams == 1 {
            w.flag(b_size_present, "b_size_present")?;
        }
        ensure(
            self.substream_size_extended.len() == self.substream_sizes.len()
                && if b_size_present {
                    self.substream_sizes.len() == usize::from(self.n_substreams)
                } else {
                    self.n_substreams == 1
                },
            "substream_size",
            "the sizes do not match n_substreams",
        )?;
        for (size, b_more_bits) in self
            .substream_sizes
            .iter()
            .zip(&self.substream_size_extended)
        {
            w.flag(*b_more_bits, "b_more_bits")?;
            let more = size >> SUBSTREAM_SIZE_BITS;
            if *b_more_bits {
                let low = size - (more << SUBSTREAM_SIZE_BITS);
                w.bits(low, SUBSTREAM_SIZE_BITS, "substream_size")?;
                w.variable_bits(more, SUBSTREAM_SIZE_EXTENSION, "substream_size")?;
            } else {
                w.bits(*size, SUBSTREAM_SIZE_BITS, "substream_size")?;
            }
        }
        Ok(())
    }
}

/// `total_n_substream_groups` (§6.3.2.1.8): one more than the largest
/// `group_index` any presentation names, 0 when none names one.
fn total_n_substream_groups(presentations: &[Ac4PresentationV1Info]) -> u64 {
    presentations
        .iter()
        .flat_map(|p| &p.sgi_group_indices)
        .max()
        .map_or(0, |max| max + 1)
}

/// The `frame_rate_factor` each substream group is coded with: that of the
/// first presentation that names it, or of the last one that names any for a
/// group none names. The syntax reads this helper variable of a presentation
/// from outside it and does not say of which one; presentations that share a
/// group are expected to agree on it.
struct GroupFactors {
    named: BTreeMap<u64, u8>,
    other: u8,
}

impl GroupFactors {
    fn new(presentations: &[Ac4PresentationV1Info]) -> Self {
        let mut named = BTreeMap::new();
        let mut other = 1;
        for p in presentations {
            for index in &p.sgi_group_indices {
                named.entry(*index).or_insert(p.frame_rate_factor);
                other = p.frame_rate_factor;
            }
        }
        Self { named, other }
    }

    fn of(&self, index: u64) -> u8 {
        self.named.get(&index).copied().unwrap_or(self.other)
    }
}

/// `substream_index_table()` (TS 103 190-1 §4.2.3.11, Table 14).
struct SubstreamIndexTable {
    n_substreams: u16,
    sizes: Vec<u64>,
    extended: Vec<bool>,
}

impl SubstreamIndexTable {
    fn parse(c: &mut Cursor<'_>) -> Result<Self> {
        let n = c.count_or_more("n_substreams")?;
        let n_substreams = u16::try_from(n).map_err(|_| {
            Error::InvalidValue(InvalidValue::new(
                "n_substreams",
                u64::from(n),
                "substream count exceeds u16",
            ))
        })?;
        let b_size_present = n_substreams != 1 || c.flag("b_size_present")?;
        let mut sizes = Vec::new();
        let mut extended = Vec::new();
        if b_size_present {
            for _ in 0..n_substreams {
                let b_more_bits = c.flag("b_more_bits")?;
                let mut size = c.bits(SUBSTREAM_SIZE_BITS, "substream_size")?;
                if b_more_bits {
                    size += c.variable_bits(SUBSTREAM_SIZE_EXTENSION, "substream_size")?
                        << SUBSTREAM_SIZE_BITS;
                }
                sizes.push(size);
                extended.push(b_more_bits);
            }
        }
        Ok(Self {
            n_substreams,
            sizes,
            extended,
        })
    }
}

impl Parse<'_> for Ac4Toc {
    type Error = Error;

    /// [`Ac4Toc::parse`].
    fn parse(raw_ac4_frame: &[u8]) -> Result<Self> {
        Self::parse(raw_ac4_frame)
    }
}

/// The `ac4_toc()` with its `byte_align`: the first
/// [`toc_bits`](Ac4Toc::toc_bits) bits of the frame it was read from.
impl Serialize for Ac4Toc {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.encode().map_or(0, |bytes| bytes.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let bytes = self.encode()?;
        let have = buf.len();
        let out = buf
            .get_mut(..bytes.len())
            .ok_or_else(|| OutputBufferTooSmall::new(bytes.len(), have, "ac4_toc"))?;
        out.copy_from_slice(&bytes);
        Ok(bytes.len())
    }

    fn try_to_bytes(&self) -> Result<Vec<u8>> {
        self.encode()
    }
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

    /// The `ac4_presentation_info()` presentations of a `bitstream_version` 0
    /// or 1 TOC, in order; empty for a later version.
    #[must_use]
    pub fn presentation_infos(&self) -> &[Ac4PresentationInfo] {
        &self.presentation_infos
    }

    /// The presentations, in `ac4_toc()` order; empty for a
    /// `bitstream_version` 0 or 1 TOC.
    #[must_use]
    pub fn presentations(&self) -> &[Ac4PresentationV1Info] {
        &self.presentations
    }

    /// The substream groups, in `ac4_toc()` order: the `group_index` of an
    /// `ac4_sgi_specifier()` is a position in this list.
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

    /// `b_more_bits` of each entry of [`substream_sizes`](Self::substream_sizes):
    /// whether the size was sent with its extension, which a size below 1024
    /// does not need.
    #[must_use]
    pub fn substream_size_extended(&self) -> &[bool] {
        &self.substream_size_extended
    }

    /// The value of the 0 to 7 `byte_align` bits that end the TOC.
    #[must_use]
    pub fn padding(&self) -> u8 {
        self.padding
    }

    /// Bits the TOC occupies in `raw_ac4_frame()`, including `byte_align`.
    #[must_use]
    pub fn toc_bits(&self) -> usize {
        self.toc_bits
    }
}
