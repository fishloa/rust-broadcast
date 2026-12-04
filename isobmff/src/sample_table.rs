//! Lazy per-track sample cursor over the ISO/IEC 14496-12:2026 sample tables.
//!
//! The rules that turn `stts`/`ctts`/`stsc`/`stsz`/`stco`/`co64`/`stss`
//! (§8.6–§8.7) into per-sample positions live here, in one forward pass. The
//! cursor yields one [`SampleRef`] at a time and never expands a run-length
//! table to one entry per sample, so a hostile `sample_count` cannot make the
//! crate allocate in proportion to it.
//!
//! Offsets are `u64` and counts are `u32`, as on the wire. A conversion to
//! `usize` for indexing a caller's buffer is checked by that caller.

use crate::box_types::{BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE};
use crate::error::{Error, Result};
use crate::init_segment::{
    ChunkLargeOffsetBox, ChunkOffsetBox, CompactSampleSizeBox, SampleSizeBox, SampleTableBox,
    SampleToChunkBox, StblChild, StscEntry, SyncSampleBox,
};
use crate::limits::Limits;
use crate::timing::{CompositionOffsetBox, TimeToSampleBox};
use alloc::vec::Vec;
use broadcast_core::Parse;
use broadcast_core::error::BufferTooShort;
use broadcast_core::ids::TrackId;

/// Zero-based index a `stss` sync list is compared against, plus one.
const SYNC_INDEX_BIAS: u32 = 1;

/// One sample's position and timing, handed out by [`TrackCursor`].
///
/// Plain data: it borrows nothing from the tables or the file, so a fragment
/// sample can be kept after the `moof` buffer is gone.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SampleRef {
    /// The track this sample belongs to.
    pub track: TrackId,
    /// Zero-based index in decode order.
    pub index: u32,
    /// Decode time in the track timescale, from 0.
    pub decode_time: u64,
    /// `ctts` composition offset (§8.6.1.3); 0 when the box is absent.
    pub composition_offset: i32,
    /// Decode duration, in the track timescale (§8.6.1.2).
    pub duration: u32,
    /// Whether `stss` lists this sample as random-access (§8.6.2); every
    /// sample is sync when the box is absent.
    pub sync: bool,
    /// Absolute file byte offset of the sample's data.
    pub offset: u64,
    /// Size of the sample's data, in bytes (§8.7.3).
    pub size: u32,
    /// One-based `stsd` entry that describes this sample (§8.7.4).
    pub description_index: u32,
    /// CENC per-sample auxiliary information from the track's `senc` box
    /// (Common Encryption, de facto): a `stbl`-level box for a progressive track, a
    /// `traf`-level one for a fragmented track. `None` for a cleartext track
    /// and for a constant-IV track, whose IV is in `tenc` rather than per
    /// sample.
    pub aux: Option<crate::writer::SampleAux>,
    /// Which file holds the sample's data (ISO/IEC 14496-12:2026 §8.7.2).
    pub location: SampleLocation,
    /// The `seig` sample group entry (ISO/IEC 23001-7) whose key and IV
    /// parameters replace the track's `tenc` defaults for this sample (key
    /// rotation); `None` when the sample is in no `seig` group, or the track is
    /// cleartext. Nothing is decrypted here.
    pub encryption_group: Option<alloc::sync::Arc<crate::cenc::SampleEncryptionGroupEntry>>,
}

/// Which file holds a sample's data, from the data reference its sample entry
/// names (ISO/IEC 14496-12:2026 §8.7.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum SampleLocation {
    /// This file, at [`SampleRef::offset`]: no data reference, a `url ` or
    /// `urn ` entry with the self-contained flag, or an identified media data
    /// box of this file.
    #[default]
    ThisFile,
    /// Another file, the one the `url ` or `urn ` entry without the
    /// self-contained flag names: [`SampleRef::offset`] is an offset in that
    /// file and nothing of this file is read for it.
    /// [`Reader::data_entry`](crate::Reader::data_entry) gives the entry.
    External,
}

impl SampleLocation {
    /// The location's label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::ThisFile => "this-file",
            Self::External => "external",
        }
    }
}

broadcast_core::impl_spec_display!(SampleLocation);

/// The size table a track carries: `stsz` or the compact `stz2` (§8.7.3).
#[derive(Debug, Clone, Copy)]
enum SizeTable<'a> {
    Stsz(&'a SampleSizeBox),
    Stz2(&'a CompactSampleSizeBox),
}

impl SizeTable<'_> {
    fn count(self) -> u32 {
        match self {
            Self::Stsz(b) => b.sample_count,
            Self::Stz2(b) => b.sample_count,
        }
    }

    fn size(self, index: u32) -> Result<u32> {
        match self {
            Self::Stsz(b) if b.sample_size != 0 => Ok(b.sample_size),
            Self::Stsz(b) => b
                .entries
                .get(index as usize)
                .copied()
                .ok_or(Error::InvalidInput("stsz has fewer entries than samples")),
            Self::Stz2(b) => b
                .entries
                .get(index as usize)
                .copied()
                .ok_or(Error::InvalidInput("stz2 has fewer entries than samples")),
        }
    }

    fn walk_sizes(self, count: u32, mut check: impl FnMut(u32) -> Result<()>) -> Result<()> {
        match self {
            Self::Stsz(b) if b.sample_size != 0 => check(b.sample_size),
            Self::Stsz(b) => {
                if b.entries.len() < count as usize {
                    return Err(Error::InvalidInput("stsz has fewer entries than samples"));
                }
                for &size in b.entries.iter().take(count as usize) {
                    check(size)?;
                }
                Ok(())
            }
            Self::Stz2(b) => {
                if b.entries.len() < count as usize {
                    return Err(Error::InvalidInput("stz2 has fewer entries than samples"));
                }
                for &size in b.entries.iter().take(count as usize) {
                    check(size)?;
                }
                Ok(())
            }
        }
    }
}

/// The chunk-offset table a track carries: `stco` or `co64` (§8.7.5).
#[derive(Debug, Clone, Copy)]
enum ChunkOffsets<'a> {
    Stco(&'a ChunkOffsetBox),
    Co64(&'a ChunkLargeOffsetBox),
}

impl ChunkOffsets<'_> {
    fn len(self) -> usize {
        match self {
            Self::Stco(b) => b.entries.len(),
            Self::Co64(b) => b.entries.len(),
        }
    }

    fn get(self, index: u32) -> u64 {
        match self {
            Self::Stco(b) => u64::from(b.entries[index as usize]),
            Self::Co64(b) => b.entries[index as usize],
        }
    }
}

/// The iteration state, small enough to snapshot for [`CursorState::seek_sync`].
#[derive(Debug, Clone, Copy)]
struct Pos {
    sample: u32,
    decode_time: u64,
    total_bytes: u64,
    stts_run: usize,
    stts_left: u32,
    ctts_run: usize,
    ctts_left: u32,
    chunk_no: u32,
    chunk_remaining: u32,
    chunk_cursor: u64,
    stsc_run: usize,
    stss_pos: usize,
    senc_offset: usize,
}

/// Where one track's typed sample-table children sit inside its
/// [`SampleTableBox`], resolved once by [`CursorState::new`].
#[derive(Debug, Clone, Copy)]
struct Layout {
    stts: Option<usize>,
    ctts: Option<usize>,
    stsc: usize,
    stsz: Option<usize>,
    stz2: Option<usize>,
    stco: Option<usize>,
    co64: Option<usize>,
    stss: Option<usize>,
}

fn stts_of(child: &StblChild) -> Option<&TimeToSampleBox> {
    match child {
        StblChild::Stts(box_) => Some(box_),
        _ => None,
    }
}

fn ctts_of(child: &StblChild) -> Option<&CompositionOffsetBox> {
    match child {
        StblChild::Ctts(box_) => Some(box_),
        _ => None,
    }
}

fn stss_of(child: &StblChild) -> Option<&SyncSampleBox> {
    match child {
        StblChild::Stss(box_) => Some(box_),
        _ => None,
    }
}

fn stsz_of(child: &StblChild) -> Option<&SampleSizeBox> {
    match child {
        StblChild::Stsz(box_) => Some(box_),
        _ => None,
    }
}

fn stz2_of(child: &StblChild) -> Option<&CompactSampleSizeBox> {
    match child {
        StblChild::Stz2(box_) => Some(box_),
        _ => None,
    }
}

fn stsc_of(child: &StblChild) -> Option<&SampleToChunkBox> {
    match child {
        StblChild::Stsc(box_) => Some(box_),
        _ => None,
    }
}

fn co64_of(child: &StblChild) -> Option<&ChunkLargeOffsetBox> {
    match child {
        StblChild::Co64(box_) => Some(box_),
        _ => None,
    }
}

fn stco_of(child: &StblChild) -> Option<&ChunkOffsetBox> {
    match child {
        StblChild::Stco(box_) => Some(box_),
        _ => None,
    }
}

impl Layout {
    fn resolve(children: &[StblChild]) -> Result<Self> {
        let stts = find_child(
            children,
            b"stts",
            |c| match c {
                StblChild::Stts(b) => Some(b),
                _ => None,
            },
            |b| TimeToSampleBox::parse(b),
        )?
        .ok_or(Error::UnexpectedBox { expected: "stts" })?;
        let ctts = find_child(
            children,
            b"ctts",
            |c| match c {
                StblChild::Ctts(b) => Some(b),
                _ => None,
            },
            |b| CompositionOffsetBox::parse(b),
        )?;
        let stss = find_child(
            children,
            b"stss",
            |c| match c {
                StblChild::Stss(b) => Some(b),
                _ => None,
            },
            |b| SyncSampleBox::parse(b),
        )?;
        let stsz = find_child(
            children,
            b"stsz",
            |c| match c {
                StblChild::Stsz(b) => Some(b),
                _ => None,
            },
            |b| SampleSizeBox::parse(b),
        )?;
        let stz2 = find_child(
            children,
            b"stz2",
            |c| match c {
                StblChild::Stz2(b) => Some(b),
                _ => None,
            },
            |b| CompactSampleSizeBox::parse(b),
        )?;
        match (stsz, stz2) {
            (Some(_), Some(_)) => {
                return Err(Error::InvalidInput("both stsz and stz2 are present"));
            }
            (None, None) => {
                return Err(Error::UnexpectedBox {
                    expected: "stsz or stz2",
                });
            }
            _ => {}
        }
        let stsc = find_child(
            children,
            b"stsc",
            |c| match c {
                StblChild::Stsc(b) => Some(b),
                _ => None,
            },
            |b| SampleToChunkBox::parse(b),
        )?
        .ok_or(Error::UnexpectedBox { expected: "stsc" })?;
        let co64 = find_child(
            children,
            b"co64",
            |c| match c {
                StblChild::Co64(b) => Some(b),
                _ => None,
            },
            |b| ChunkLargeOffsetBox::parse(b),
        )?;
        let stco = find_child(
            children,
            b"stco",
            |c| match c {
                StblChild::Stco(b) => Some(b),
                _ => None,
            },
            |b| ChunkOffsetBox::parse(b),
        )?;
        if co64.is_none() && stco.is_none() {
            return Err(Error::UnexpectedBox {
                expected: "stco or co64",
            });
        }
        Ok(Self {
            stts: Some(stts),
            ctts,
            stsc,
            stsz,
            stz2,
            stco,
            co64,
            stss,
        })
    }

    /// Resolve the tables as far as they go, appending what could not be read.
    ///
    /// A table that is missing or unparseable takes the format's default for
    /// everything it states (§8.6.1.2, §8.6.1.3, §8.6.2): an absent `stts`
    /// gives every sample a zero duration, an absent `ctts` a zero composition
    /// offset, and an absent `stss` a sync sample. `stsz`/`stz2`, `stsc` and
    /// `stco`/`co64` address the bytes themselves and cannot be defaulted, so
    /// their absence yields no layout.
    fn resolve_lenient(
        children: &[StblChild],
        defects: &mut Vec<SampleTableDefect>,
    ) -> Option<Self> {
        fn ignored(defects: &mut Vec<SampleTableDefect>, fourcc: [u8; BOX_TYPE_SIZE]) {
            defects.push(SampleTableDefect {
                fourcc,
                kind: SampleTableDefectKind::Ignored,
                dropped: 0,
            });
        }
        let (stts, stts_bad) =
            match find_child(children, b"stts", stts_of, |b| TimeToSampleBox::parse(b)) {
                Ok(found) => (found, false),
                Err(_) => (None, true),
            };
        if stts_bad {
            ignored(defects, *b"stts");
        }
        let (ctts, ctts_bad) = match find_child(children, b"ctts", ctts_of, |b| {
            CompositionOffsetBox::parse(b)
        }) {
            Ok(found) => (found, false),
            Err(_) => (None, true),
        };
        if ctts_bad {
            ignored(defects, *b"ctts");
        }
        let (stss, stss_bad) =
            match find_child(children, b"stss", stss_of, |b| SyncSampleBox::parse(b)) {
                Ok(found) => (found, false),
                Err(_) => (None, true),
            };
        if stss_bad {
            ignored(defects, *b"stss");
        }
        let (stsz, stsz_bad) =
            match find_child(children, b"stsz", stsz_of, |b| SampleSizeBox::parse(b)) {
                Ok(found) => (found, false),
                Err(_) => (None, true),
            };
        if stsz_bad {
            ignored(defects, *b"stsz");
        }
        let (stz2, stz2_bad) = match find_child(children, b"stz2", stz2_of, |b| {
            CompactSampleSizeBox::parse(b)
        }) {
            Ok(found) => (found, false),
            Err(_) => (None, true),
        };
        if stz2_bad {
            ignored(defects, *b"stz2");
        }
        let (stsz, stz2) = match (stsz, stz2) {
            (Some(sz), Some(compact)) => {
                defects.push(SampleTableDefect {
                    fourcc: *b"stz2",
                    kind: SampleTableDefectKind::Ignored,
                    dropped: 0,
                });
                (Some(sz), Some(compact))
            }
            (none, compact) => (none, compact),
        };
        if stsz.is_none() && stz2.is_none() {
            defects.push(SampleTableDefect {
                fourcc: *b"stsz",
                kind: SampleTableDefectKind::Unusable,
                dropped: 0,
            });
            return None;
        }
        let (stsc, _) = match find_child(children, b"stsc", stsc_of, |b| SampleToChunkBox::parse(b))
        {
            Ok(found) => (found, false),
            Err(_) => (None, true),
        };
        let Some(stsc) = stsc else {
            defects.push(SampleTableDefect {
                fourcc: *b"stsc",
                kind: SampleTableDefectKind::Unusable,
                dropped: 0,
            });
            return None;
        };
        let (co64, _) = match find_child(children, b"co64", co64_of, |b| {
            ChunkLargeOffsetBox::parse(b)
        }) {
            Ok(found) => (found, false),
            Err(_) => (None, true),
        };
        let (stco, _) = match find_child(children, b"stco", stco_of, |b| ChunkOffsetBox::parse(b)) {
            Ok(found) => (found, false),
            Err(_) => (None, true),
        };
        if co64.is_none() && stco.is_none() {
            defects.push(SampleTableDefect {
                fourcc: *b"stco",
                kind: SampleTableDefectKind::Unusable,
                dropped: 0,
            });
            return None;
        }
        Some(Self {
            stts,
            ctts,
            stsc,
            stsz,
            stz2,
            stco,
            co64,
            stss,
        })
    }

    fn stts<'a>(&self, stbl: &'a SampleTableBox) -> Result<Option<&'a TimeToSampleBox>> {
        match self.stts {
            None => Ok(None),
            Some(index) => match stbl.children.get(index) {
                Some(StblChild::Stts(b)) => Ok(Some(b)),
                _ => Err(Error::InvalidInput("sample table changed under its cursor")),
            },
        }
    }

    fn ctts<'a>(&self, stbl: &'a SampleTableBox) -> Result<Option<&'a CompositionOffsetBox>> {
        match self.ctts {
            None => Ok(None),
            Some(index) => match stbl.children.get(index) {
                Some(StblChild::Ctts(b)) => Ok(Some(b)),
                _ => Err(Error::InvalidInput("sample table changed under its cursor")),
            },
        }
    }

    fn stsc<'a>(&self, stbl: &'a SampleTableBox) -> Result<&'a SampleToChunkBox> {
        match stbl.children.get(self.stsc) {
            Some(StblChild::Stsc(b)) => Ok(b),
            _ => Err(Error::InvalidInput("sample table changed under its cursor")),
        }
    }

    fn stss<'a>(&self, stbl: &'a SampleTableBox) -> Result<Option<&'a SyncSampleBox>> {
        match self.stss {
            None => Ok(None),
            Some(index) => match stbl.children.get(index) {
                Some(StblChild::Stss(b)) => Ok(Some(b)),
                _ => Err(Error::InvalidInput("sample table changed under its cursor")),
            },
        }
    }

    fn size_table<'a>(&self, stbl: &'a SampleTableBox) -> Result<SizeTable<'a>> {
        match (self.stsz, self.stz2) {
            (Some(index), None) => match stbl.children.get(index) {
                Some(StblChild::Stsz(b)) => Ok(SizeTable::Stsz(b)),
                _ => Err(Error::InvalidInput("sample table changed under its cursor")),
            },
            (None, Some(index)) => match stbl.children.get(index) {
                Some(StblChild::Stz2(b)) => Ok(SizeTable::Stz2(b)),
                _ => Err(Error::InvalidInput("sample table changed under its cursor")),
            },
            _ => Err(Error::InvalidInput("sample table changed under its cursor")),
        }
    }

    fn chunk_offsets<'a>(&self, stbl: &'a SampleTableBox) -> Result<ChunkOffsets<'a>> {
        if let Some(index) = self.co64 {
            match stbl.children.get(index) {
                Some(StblChild::Co64(b)) => return Ok(ChunkOffsets::Co64(b)),
                _ => return Err(Error::InvalidInput("sample table changed under its cursor")),
            }
        }
        match self.stco {
            Some(index) => match stbl.children.get(index) {
                Some(StblChild::Stco(b)) => Ok(ChunkOffsets::Stco(b)),
                _ => Err(Error::InvalidInput("sample table changed under its cursor")),
            },
            None => Err(Error::InvalidInput("sample table changed under its cursor")),
        }
    }
}

/// A protected progressive track's CENC defaults for a [`CursorState`]: the
/// IV width of a sample no `seig` group covers (the `tenc`'s, 0 for a track
/// without one) and, when the file keeps the track's `senc` as a child of the
/// `trak` rather than of the `stbl`, that box's body.
#[derive(Debug, Clone, Copy)]
pub struct AuxInput<'a> {
    default_iv_size: u8,
    track_senc: Option<&'a [u8]>,
}

impl<'a> AuxInput<'a> {
    /// Defaults for a track whose `senc`, if any, is in its `stbl`.
    #[must_use]
    pub const fn new(default_iv_size: u8) -> Self {
        Self {
            default_iv_size,
            track_senc: None,
        }
    }

    /// The same defaults with the body of a `senc` kept in the `trak`; an
    /// `stbl`-level `senc` still takes precedence.
    #[must_use]
    pub const fn with_track_senc(mut self, body: Option<&'a [u8]>) -> Self {
        self.track_senc = body;
        self
    }
}

/// The body of the `senc` a `trak` keeps beside its `mdia`, when it has one.
pub(crate) fn track_senc(trak: &crate::init_segment::TrackBox) -> Option<&[u8]> {
    trak.opaque
        .iter()
        .find(|opaque| opaque.box_type == crate::cenc::SENC)
        .map(|opaque| opaque.data.as_slice())
}

/// One track's position in its sample tables, as plain integers.
///
/// A reader that owns its `moov` bytes keeps one of these per track and lends
/// it the parsed [`SampleTableBox`] on every step, so no cursor borrows from
/// the structure it walks. [`TrackCursor`] is this same state paired with the
/// table it was built from; there is one implementation of the walk.
#[derive(Debug, Clone)]
pub struct CursorState {
    track: TrackId,
    layout: Layout,
    total_samples: u32,
    file_len: Option<u64>,
    pos: Pos,
    done: bool,
    aux: Option<ProgressiveAux>,
    keys: Option<crate::seig::KeyGroups>,
    /// The `stsd` entries the track states, when the box is typed.
    descriptions: Option<usize>,
    /// A run that names no `stsd` entry reads as the first one.
    repair_descriptions: bool,
}

/// What a tolerant sample-table walk found wrong with one track's tables.
///
/// The reader turns each into a report: the four-CC names the table, the kind
/// says whether the table was ignored or units were dropped, and `dropped`
/// counts the units lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SampleTableDefect {
    pub(crate) fourcc: [u8; BOX_TYPE_SIZE],
    pub(crate) kind: SampleTableDefectKind,
    pub(crate) dropped: u64,
}

/// The two ways a defective table costs media.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SampleTableDefectKind {
    /// The table is missing or unparseable; the format's default applies and
    /// every sample is still addressed.
    Ignored,
    /// The sample count is cut to the shortest extent the tables agree on.
    SamplesDropped,
    /// No table can address a sample of this track at all.
    Unusable,
    /// The multi-key `senc` entries fit neither key index width; the 16-bit
    /// form was read.
    KeyIndexWidthUnsettled,
    /// An `stsc` run names no `stsd` entry; the track has one description, so
    /// those runs are read as naming it.
    DescriptionRepaired,
}

/// The first sample index whose size exceeds `cap`, when one does.
fn first_oversized(size_table: SizeTable<'_>, total: u32, cap: u32) -> Option<u32> {
    (0..total).find(|index| size_table.size(*index).is_ok_and(|size| size > cap))
}

/// The total duration a track's `stts` states, in its own timescale
/// (ISO/IEC 14496-12:2026 §8.6.1.2).
pub(crate) fn declared_duration(stbl: &SampleTableBox) -> Option<u64> {
    let stts = stbl.children.iter().find_map(|child| match child {
        StblChild::Stts(box_) => Some(box_),
        _ => None,
    })?;
    Some(stts.entries.iter().fold(0u64, |total, entry| {
        total.saturating_add(u64::from(entry.sample_count) * u64::from(entry.sample_delta))
    }))
}

/// How many samples the `stsc` runs and `stco` entries can address together.
fn coverable_samples(entries: &[StscEntry], chunk_count: usize) -> u64 {
    let chunk_count = u64::try_from(chunk_count).unwrap_or(u64::MAX);
    let mut total = 0u64;
    for (index, entry) in entries.iter().enumerate() {
        let per_chunk = u64::from(entry.samples_per_chunk);
        if per_chunk == 0 {
            continue;
        }
        let first = u64::from(entry.first_chunk);
        let next = entries
            .get(index + 1)
            .map_or(chunk_count.saturating_add(1), |next| {
                u64::from(next.first_chunk)
            });
        let span = next
            .min(chunk_count.saturating_add(1))
            .saturating_sub(first);
        total = total.saturating_add(span.saturating_mul(per_chunk));
    }
    total
}

impl CursorState {
    /// Resolve and validate one track's sample tables.
    ///
    /// `file_len`, when known, bounds every sample range and the aggregate
    /// sample bytes; pass `Some` for a whole-file read, `None` for a stream
    /// whose length is unknown.
    pub fn new(
        stbl: &SampleTableBox,
        track: TrackId,
        limits: &Limits,
        file_len: Option<u64>,
    ) -> Result<Self> {
        Self::new_with_aux(stbl, track, limits, file_len, None)
    }

    /// [`CursorState::new`] with the track's CENC `senc` (progressive files)
    /// surfaced on each [`SampleRef::aux`].
    ///
    /// `aux_input` carries the track's `tenc.default_per_sample_iv_size`; pass
    /// `None` for a cleartext track. A `senc` in the `stbl` must carry one
    /// entry per declared sample — anything else is a malformed table, rejected
    /// before a sample is yielded.
    pub fn new_with_aux(
        stbl: &SampleTableBox,
        track: TrackId,
        limits: &Limits,
        file_len: Option<u64>,
        aux_input: Option<AuxInput<'_>>,
    ) -> Result<Self> {
        Self::new_counted(
            stbl,
            track,
            limits,
            file_len,
            aux_input,
            description_count(&stbl.children),
        )
    }

    /// [`CursorState::new_with_aux`] with the number of `stsd` entries the
    /// caller knows the track states (the reader's own entry list, which does
    /// not depend on the `stsd` box having parsed as a typed one).
    pub(crate) fn new_counted(
        stbl: &SampleTableBox,
        track: TrackId,
        limits: &Limits,
        file_len: Option<u64>,
        aux_input: Option<AuxInput<'_>>,
        descriptions: Option<usize>,
    ) -> Result<Self> {
        let layout = Layout::resolve(&stbl.children)?;
        let stsc = layout.stsc(stbl)?;
        let size_table = layout.size_table(stbl)?;
        let chunk_offsets = layout.chunk_offsets(stbl)?;
        let total_samples = size_table.count();
        if let Some(len) = file_len
            && u64::from(total_samples) > len
        {
            return Err(Error::BufferTooShort(BufferTooShort::new(
                total_samples as usize,
                len as usize,
                "stsz sample_count vs file length",
            )));
        }
        if u64::from(total_samples) > u64::from(limits.max_samples_per_track) {
            return Err(Error::limit_exceeded(
                "samples per track",
                u64::from(limits.max_samples_per_track),
                u64::from(total_samples),
            ));
        }
        size_table.walk_sizes(total_samples, |size| {
            if size > limits.max_sample_bytes {
                Err(Error::limit_exceeded(
                    "sample size",
                    u64::from(limits.max_sample_bytes),
                    u64::from(size),
                ))
            } else {
                Ok(())
            }
        })?;
        validate_stsc(&stsc.entries, descriptions)?;
        let needed = chunks_needed(&stsc.entries, total_samples)?;
        if u64::from(needed) > chunk_offsets.len() as u64 {
            return Err(Error::InvalidInput(
                "stsc/stco sample-to-chunk mapping did not cover all samples",
            ));
        }
        let keys = match aux_input {
            Some(_) => stbl_key_groups(stbl)?,
            None => None,
        };
        let aux = match aux_input {
            Some(input) => {
                let aux = progressive_aux(stbl, input, keys.as_ref(), total_samples)?;
                if aux.as_ref().is_some_and(|aux| !aux.key_index_settled) {
                    return Err(Error::InvalidInput(
                        "multi-key senc entries fit neither an 8-bit nor a 16-bit key index",
                    ));
                }
                aux
            }
            None => None,
        };
        let mut state = Self {
            track,
            layout,
            total_samples,
            file_len,
            pos: Pos {
                sample: 0,
                decode_time: 0,
                total_bytes: 0,
                stts_run: 0,
                stts_left: 0,
                ctts_run: 0,
                ctts_left: 0,
                chunk_no: 0,
                chunk_remaining: 0,
                chunk_cursor: 0,
                stsc_run: 0,
                stss_pos: 0,
                senc_offset: 0,
            },
            done: false,
            aux,
            keys,
            descriptions,
            repair_descriptions: false,
        };
        state.pos = state.start(stbl)?;
        Ok(state)
    }

    /// Resolve a track's sample tables as far as they go, reporting every
    /// table the walk had to do without.
    ///
    /// Best effort: a table whose every entry is addressable is walked
    /// exactly as [`CursorState::new_with_aux`] walks it; a table that is
    /// missing or unparseable takes the format's default, the sample count is
    /// cut to the shortest extent every table agrees on, and a defective
    /// extent is reported by the caller when the walk reaches it. `None` means
    /// no table can address a sample at all, so the track has no media.
    pub(crate) fn tolerant(
        stbl: &SampleTableBox,
        track: TrackId,
        limits: &Limits,
        file_len: Option<u64>,
        aux_input: Option<AuxInput<'_>>,
        descriptions: Option<usize>,
    ) -> Result<(Option<Self>, Vec<SampleTableDefect>)> {
        let mut defects = Vec::new();
        let Some(layout) = Layout::resolve_lenient(&stbl.children, &mut defects) else {
            return Ok((None, defects));
        };
        let Some(size_table) = layout.size_table(stbl).ok() else {
            defects.push(SampleTableDefect {
                fourcc: *b"stsz",
                kind: SampleTableDefectKind::Unusable,
                dropped: 0,
            });
            return Ok((None, defects));
        };
        let mut total = size_table.count();
        if let Ok(Some(stts)) = layout.stts(stbl) {
            let stated = stts.entries.iter().fold(0u64, |total, entry| {
                total.saturating_add(u64::from(entry.sample_count))
            });
            let stated = u32::try_from(stated).unwrap_or(u32::MAX);
            if stated < total {
                defects.push(SampleTableDefect {
                    fourcc: *b"stts",
                    kind: SampleTableDefectKind::SamplesDropped,
                    dropped: u64::from(total - stated),
                });
                total = stated;
            }
        }
        let (stsc, chunk_count) = match (layout.stsc(stbl), layout.chunk_offsets(stbl)) {
            (Ok(stsc), Ok(offsets)) => (stsc, offsets.len()),
            _ => {
                defects.push(SampleTableDefect {
                    fourcc: *b"stsc",
                    kind: SampleTableDefectKind::Unusable,
                    dropped: u64::from(total),
                });
                return Ok((None, defects));
            }
        };
        let repair_descriptions = stsc
            .entries
            .iter()
            .any(|entry| !names_description(entry.sample_description_index, descriptions));
        if repair_descriptions {
            if descriptions.is_some_and(|count| count != 1) {
                defects.push(SampleTableDefect {
                    fourcc: *b"stsc",
                    kind: SampleTableDefectKind::Unusable,
                    dropped: u64::from(total),
                });
                return Ok((None, defects));
            }
            defects.push(SampleTableDefect {
                fourcc: *b"stsc",
                kind: SampleTableDefectKind::DescriptionRepaired,
                dropped: 0,
            });
        }
        let covered =
            u32::try_from(coverable_samples(&stsc.entries, chunk_count)).unwrap_or(u32::MAX);
        if covered < total {
            defects.push(SampleTableDefect {
                fourcc: *b"stsc",
                kind: SampleTableDefectKind::SamplesDropped,
                dropped: u64::from(total - covered),
            });
            total = covered;
        }
        // The caller's caps bind in every mode.
        if u64::from(total) > u64::from(limits.max_samples_per_track) {
            return Err(Error::limit_exceeded(
                "samples per track",
                u64::from(limits.max_samples_per_track),
                u64::from(total),
            ));
        }
        // A sample the caller's cap refuses is not delivered: the track stops
        // before it and the rest is reported, so one hostile size costs its
        // own tail rather than the file.
        if let Some(first) = first_oversized(size_table, total, limits.max_sample_bytes) {
            defects.push(SampleTableDefect {
                fourcc: *b"stsz",
                kind: SampleTableDefectKind::SamplesDropped,
                dropped: u64::from(total - first),
            });
            total = first;
        }
        let keys = match aux_input.map(|_| stbl_key_groups(stbl)) {
            Some(Ok(keys)) => keys,
            Some(Err(_)) => {
                defects.push(SampleTableDefect {
                    fourcc: *b"sgpd",
                    kind: SampleTableDefectKind::Ignored,
                    dropped: 0,
                });
                None
            }
            None => None,
        };
        let aux = match aux_input {
            Some(input) => match progressive_aux(stbl, input, keys.as_ref(), total) {
                Ok(aux) => {
                    if aux.as_ref().is_some_and(|aux| !aux.key_index_settled) {
                        defects.push(SampleTableDefect {
                            fourcc: *b"senc",
                            kind: SampleTableDefectKind::KeyIndexWidthUnsettled,
                            dropped: 0,
                        });
                    }
                    aux
                }
                Err(_) => {
                    defects.push(SampleTableDefect {
                        fourcc: *b"senc",
                        kind: SampleTableDefectKind::Ignored,
                        dropped: u64::from(total),
                    });
                    None
                }
            },
            None => None,
        };
        let mut state = Self {
            track,
            layout,
            total_samples: total,
            file_len,
            pos: Pos {
                sample: 0,
                decode_time: 0,
                total_bytes: 0,
                stts_run: 0,
                stts_left: 0,
                ctts_run: 0,
                ctts_left: 0,
                chunk_no: 0,
                chunk_remaining: 0,
                chunk_cursor: 0,
                stsc_run: 0,
                stss_pos: 0,
                senc_offset: 0,
            },
            done: false,
            aux,
            keys,
            descriptions,
            repair_descriptions,
        };
        match state.start(stbl) {
            Ok(pos) => state.pos = pos,
            Err(_) => {
                defects.push(SampleTableDefect {
                    fourcc: *b"stbl",
                    kind: SampleTableDefectKind::Unusable,
                    dropped: u64::from(total),
                });
                state.done = true;
            }
        }
        Ok((Some(state), defects))
    }

    /// The track this cursor walks.
    pub fn track(&self) -> TrackId {
        self.track
    }

    /// Samples not yet yielded.
    pub fn remaining(&self) -> u32 {
        self.total_samples.saturating_sub(self.pos.sample)
    }

    /// Whether every sample has been yielded.
    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    /// Samples the walk never reached and was not told to drop: what a track
    /// lost when its data never turned up.
    pub(crate) fn stalled(&self) -> u32 {
        if self.done { 0 } else { self.remaining() }
    }

    /// Zero-based index of the next sample.
    pub fn position(&self) -> u32 {
        self.pos.sample
    }

    /// The decode time of the next sample, without consuming it.
    pub fn peek_decode_time(&self) -> Option<u64> {
        (self.pos.sample < self.total_samples).then_some(self.pos.decode_time)
    }

    /// Position on the last sync sample whose decode time is at or before
    /// `decode_time`; the first sample when none is earlier.
    pub fn seek_sync(&mut self, stbl: &SampleTableBox, decode_time: u64) -> Result<()> {
        let start = self.start(stbl)?;
        self.pos = start;
        self.done = false;
        let mut best = None;
        while self.pos.sample < self.total_samples {
            let sample = self.sample_ref(stbl)?;
            if sample.decode_time > decode_time {
                break;
            }
            if sample.sync {
                best = Some(self.pos);
            }
            self.advance_inner(stbl)?;
        }
        self.pos = best.unwrap_or(start);
        self.done = false;
        Ok(())
    }

    /// The next sample descriptor, or `None` when the track is exhausted.
    /// Stop yielding samples: the rest of the track is dropped.
    pub(crate) fn abandon(&mut self) {
        self.done = true;
    }

    /// Return the next sample without consuming it, or `None` when the track is exhausted; a table error marks the cursor done.
    pub fn peek(&mut self, stbl: &SampleTableBox) -> Result<Option<SampleRef>> {
        match self.peek_inner(stbl) {
            Ok(value) => Ok(value),
            Err(err) => {
                self.done = true;
                Err(err)
            }
        }
    }

    fn peek_inner(&mut self, stbl: &SampleTableBox) -> Result<Option<SampleRef>> {
        if self.done {
            return Ok(None);
        }
        if self.pos.sample >= self.total_samples {
            self.done = true;
            if let Some(stts) = self.layout.stts(stbl)?
                && self.stts_remainder(stts) != 0
            {
                return Err(Error::InvalidInput(
                    "stts sample count does not match chunk layout",
                ));
            }
            if let Some(ctts) = self.layout.ctts(stbl)?
                && self.ctts_remainder(ctts) != 0
            {
                return Err(Error::InvalidInput(
                    "ctts sample count does not match chunk layout",
                ));
            }
            return Ok(None);
        }
        self.sample_ref(stbl).map(Some)
    }

    /// Consume the next sample, which must have been seen through
    /// [`CursorState::peek`].
    pub fn advance(&mut self, stbl: &SampleTableBox) -> Result<()> {
        match self.advance_inner(stbl) {
            Ok(()) => Ok(()),
            Err(err) => {
                self.done = true;
                Err(err)
            }
        }
    }

    fn start(&self, stbl: &SampleTableBox) -> Result<Pos> {
        let stts = self.layout.stts(stbl)?;
        let ctts = self.layout.ctts(stbl)?;
        let stss = self.layout.stss(stbl)?;
        let mut pos = Pos {
            sample: 0,
            decode_time: 0,
            total_bytes: 0,
            stts_run: 0,
            stts_left: stts
                .and_then(|stts| stts.entries.first())
                .map_or(0, |e| e.sample_count),
            ctts_run: 0,
            ctts_left: ctts
                .and_then(|c| c.entries.first())
                .map_or(0, |e| e.sample_count),
            chunk_no: 0,
            chunk_remaining: 0,
            chunk_cursor: 0,
            stsc_run: 0,
            stss_pos: 0,
            senc_offset: crate::cenc::SencEntries::FIRST_ENTRY,
        };
        if let Some(stts) = stts {
            self.advance_stts_run(stts, &mut pos);
        }
        if let Some(ctts) = ctts {
            self.advance_ctts_run(ctts, &mut pos);
        }
        if self.total_samples > 0 {
            self.open_next_chunk(stbl, &mut pos)?;
        }
        if let Some(stss) = stss {
            while pos.stss_pos < stss.entries.len() && stss.entries[pos.stss_pos] < SYNC_INDEX_BIAS
            {
                pos.stss_pos += 1;
            }
        }
        Ok(pos)
    }

    fn advance_stts_run(&self, stts: &TimeToSampleBox, pos: &mut Pos) {
        while pos.stts_left == 0 {
            if pos.stts_run >= stts.entries.len() {
                break;
            }
            pos.stts_run += 1;
            pos.stts_left = stts.entries.get(pos.stts_run).map_or(0, |e| e.sample_count);
        }
    }

    fn advance_ctts_run(&self, ctts: &CompositionOffsetBox, pos: &mut Pos) {
        while pos.ctts_left == 0 {
            if pos.ctts_run >= ctts.entries.len() {
                break;
            }
            pos.ctts_run += 1;
            pos.ctts_left = ctts.entries.get(pos.ctts_run).map_or(0, |e| e.sample_count);
        }
    }

    fn open_next_chunk(&self, stbl: &SampleTableBox, pos: &mut Pos) -> Result<()> {
        let stsc = self.layout.stsc(stbl)?;
        let chunk_offsets = self.layout.chunk_offsets(stbl)?;
        loop {
            pos.chunk_no = pos
                .chunk_no
                .checked_add(1)
                .ok_or(Error::InvalidInput("chunk index overflow"))?;
            if pos.chunk_no as usize > chunk_offsets.len() {
                return Err(Error::InvalidInput(
                    "stsc/stco sample-to-chunk mapping did not cover all samples",
                ));
            }
            while pos.stsc_run + 1 < stsc.entries.len()
                && u64::from(stsc.entries[pos.stsc_run + 1].first_chunk) <= u64::from(pos.chunk_no)
            {
                pos.stsc_run += 1;
            }
            let per_chunk = match stsc.entries.get(pos.stsc_run) {
                Some(e) if e.first_chunk <= pos.chunk_no => e.samples_per_chunk,
                _ => 0,
            };
            if per_chunk != 0 {
                pos.chunk_remaining = per_chunk;
                pos.chunk_cursor = chunk_offsets.get(pos.chunk_no - 1);
                return Ok(());
            }
        }
    }

    fn current_duration(&self, stbl: &SampleTableBox) -> Result<u32> {
        let Some(stts) = self.layout.stts(stbl)? else {
            return Ok(0);
        };
        stts.entries
            .get(self.pos.stts_run)
            .map(|e| e.sample_delta)
            .ok_or(Error::InvalidInput(
                "stts sample count does not match chunk layout",
            ))
    }

    fn current_composition_offset(&self, stbl: &SampleTableBox) -> Result<i32> {
        let Some(ctts) = self.layout.ctts(stbl)? else {
            return Ok(0);
        };
        ctts.entries
            .get(self.pos.ctts_run)
            .map(|e| e.sample_offset)
            .ok_or(Error::InvalidInput(
                "ctts sample count does not match chunk layout",
            ))
    }

    fn current_description_index(&self, stbl: &SampleTableBox) -> Result<u32> {
        let stsc = self.layout.stsc(stbl)?;
        Ok(match stsc.entries.get(self.pos.stsc_run) {
            Some(e) if e.first_chunk <= self.pos.chunk_no => {
                if self.repair_descriptions
                    && !names_description(e.sample_description_index, self.descriptions)
                {
                    DEFAULT_SAMPLE_DESCRIPTION_INDEX
                } else {
                    e.sample_description_index
                }
            }
            _ => DEFAULT_SAMPLE_DESCRIPTION_INDEX,
        })
    }

    fn current_sync(&self, stbl: &SampleTableBox) -> Result<bool> {
        let Some(stss) = self.layout.stss(stbl)? else {
            return Ok(true);
        };
        let Some(index) = self.pos.sample.checked_add(SYNC_INDEX_BIAS) else {
            return Ok(false);
        };
        Ok(stss.entries.get(self.pos.stss_pos).copied() == Some(index))
    }

    fn aux_layout(&self, aux: &ProgressiveAux) -> Result<crate::cenc::SencLayout<'_>> {
        let group = crate::seig::entry_for(self.pos.sample, self.keys.as_ref())?;
        Ok(crate::cenc::SencLayout::of(
            group.map(|entry| &**entry),
            aux.default_iv_size,
            aux.key_index_width,
        ))
    }

    fn current_aux(&self, stbl: &SampleTableBox) -> Result<Option<crate::writer::SampleAux>> {
        let Some(aux) = self.aux.as_ref() else {
            return Ok(None);
        };
        let senc = aux.senc(stbl)?;
        let (mut entry, _) = senc.entry_at(self.pos.senc_offset, self.aux_layout(aux)?)?;
        entry.encryption_group =
            crate::seig::entry_for(self.pos.sample, self.keys.as_ref())?.cloned();
        if let Some(info) = entry.multi_key.as_mut() {
            alloc::sync::Arc::make_mut(info).width_guessed = !aux.key_index_settled;
        }
        Ok(Some(entry))
    }

    fn sample_ref(&self, stbl: &SampleTableBox) -> Result<SampleRef> {
        let size = self.layout.size_table(stbl)?.size(self.pos.sample)?;
        let offset = self.pos.chunk_cursor;
        Ok(SampleRef {
            track: self.track,
            index: self.pos.sample,
            decode_time: self.pos.decode_time,
            composition_offset: self.current_composition_offset(stbl)?,
            duration: self.current_duration(stbl)?,
            sync: self.current_sync(stbl)?,
            offset,
            size,
            description_index: self.current_description_index(stbl)?,
            aux: self.current_aux(stbl)?,
            location: SampleLocation::ThisFile,
            encryption_group: crate::seig::entry_for(self.pos.sample, self.keys.as_ref())?.cloned(),
        })
    }

    fn advance_inner(&mut self, stbl: &SampleTableBox) -> Result<()> {
        let size_table = self.layout.size_table(stbl)?;
        let stts = self.layout.stts(stbl)?;
        let ctts = self.layout.ctts(stbl)?;
        let stss = self.layout.stss(stbl)?;
        let mut pos = self.pos;
        let size = size_table.size(pos.sample)?;
        let duration = self.current_duration(stbl)?;
        let limit = self.file_len.unwrap_or(u64::MAX);
        pos.total_bytes = pos
            .total_bytes
            .checked_add(u64::from(size))
            .ok_or(Error::SampleDataBudgetExceeded { limit })?;
        if let Some(len) = self.file_len {
            if pos.total_bytes > len {
                return Err(Error::SampleDataBudgetExceeded { limit });
            }
            let end = pos
                .chunk_cursor
                .checked_add(u64::from(size))
                .ok_or(Error::InvalidInput("sample byte range overflow"))?;
            if end > len {
                return Err(Error::BufferTooShort(BufferTooShort::new(
                    usize::try_from(end).unwrap_or(usize::MAX),
                    usize::try_from(len).unwrap_or(usize::MAX),
                    "progressive sample data",
                )));
            }
        }
        pos.decode_time = pos
            .decode_time
            .checked_add(u64::from(duration))
            .ok_or(Error::InvalidInput("decode time overflow"))?;
        if let Some(aux) = self.aux.as_ref() {
            pos.senc_offset = aux
                .senc(stbl)?
                .skip(pos.senc_offset, self.aux_layout(aux)?)?;
        }
        pos.sample += 1;
        if pos.stts_left > 0 {
            pos.stts_left -= 1;
        }
        if let Some(stts) = stts {
            self.advance_stts_run(stts, &mut pos);
        }
        if let Some(ctts) = ctts {
            if pos.ctts_left > 0 {
                pos.ctts_left -= 1;
            }
            self.advance_ctts_run(ctts, &mut pos);
        }
        pos.chunk_remaining = pos.chunk_remaining.saturating_sub(1);
        pos.chunk_cursor = pos
            .chunk_cursor
            .checked_add(u64::from(size))
            .ok_or(Error::InvalidInput("chunk cursor overflow"))?;
        if let Some(stss) = stss {
            let next_index = pos.sample.saturating_add(SYNC_INDEX_BIAS);
            while pos.stss_pos < stss.entries.len() && stss.entries[pos.stss_pos] < next_index {
                pos.stss_pos += 1;
            }
        }
        if pos.chunk_remaining == 0 && pos.sample < self.total_samples {
            self.open_next_chunk(stbl, &mut pos)?;
        }
        self.pos = pos;
        Ok(())
    }

    fn stts_remainder(&self, stts: &TimeToSampleBox) -> u64 {
        let mut remainder = u64::from(self.pos.stts_left);
        for entry in stts
            .entries
            .iter()
            .skip(self.pos.stts_run.saturating_add(1))
        {
            remainder = remainder.saturating_add(u64::from(entry.sample_count));
        }
        remainder
    }

    fn ctts_remainder(&self, ctts: &CompositionOffsetBox) -> u64 {
        let mut remainder = u64::from(self.pos.ctts_left);
        for entry in ctts
            .entries
            .iter()
            .skip(self.pos.ctts_run.saturating_add(1))
        {
            remainder = remainder.saturating_add(u64::from(entry.sample_count));
        }
        remainder
    }
}

/// One track's sample tables, walked lazily in decode order.
///
/// Borrows the typed boxes out of [`SampleTableBox`]; it allocates nothing
/// proportional to the sample count. Construct with [`TrackCursor::new`],
/// which validates the tables up front, then iterate it one [`SampleRef`] at a time.
#[derive(Debug)]
pub struct TrackCursor<'a> {
    stbl: &'a SampleTableBox,
    state: CursorState,
}

impl<'a> TrackCursor<'a> {
    /// Resolve and validate one track's sample tables.
    ///
    /// `file_len`, when known, bounds every sample range and the aggregate
    /// sample bytes; pass `Some` for a whole-file read, `None` for a stream
    /// whose length is unknown.
    pub fn new(
        stbl: &'a SampleTableBox,
        track: TrackId,
        limits: &Limits,
        file_len: Option<u64>,
    ) -> Result<Self> {
        Ok(Self {
            stbl,
            state: CursorState::new(stbl, track, limits, file_len)?,
        })
    }

    /// [`TrackCursor::new`] with the track's CENC `senc` surfaced on each
    /// yielded [`SampleRef::aux`] (see [`CursorState::new_with_aux`]).
    pub fn new_with_aux(
        stbl: &'a SampleTableBox,
        track: TrackId,
        limits: &Limits,
        file_len: Option<u64>,
        aux_input: Option<AuxInput<'_>>,
    ) -> Result<Self> {
        Ok(Self {
            stbl,
            state: CursorState::new_with_aux(stbl, track, limits, file_len, aux_input)?,
        })
    }

    /// Samples not yet yielded.
    pub fn len(&self) -> u32 {
        self.state.remaining()
    }

    /// Whether every sample has been yielded.
    pub fn is_empty(&self) -> bool {
        self.state.is_empty()
    }

    /// The decode time of the next sample, without consuming it.
    pub fn peek_decode_time(&self) -> Option<u64> {
        self.state.peek_decode_time()
    }

    /// Position on the last sync sample whose decode time is at or before
    /// `decode_time`; the first sample when none is earlier.
    ///
    /// Walks the tables run by run and allocates nothing per sample.
    pub fn seek_sync(&mut self, decode_time: u64) -> Result<()> {
        self.state.seek_sync(self.stbl, decode_time)
    }
}

impl Iterator for TrackCursor<'_> {
    type Item = Result<SampleRef>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.state.peek(self.stbl) {
            Ok(None) => None,
            Ok(Some(sample)) => match self.state.advance(self.stbl) {
                Ok(()) => Some(Ok(sample)),
                Err(err) => Some(Err(err)),
            },
            Err(err) => Some(Err(err)),
        }
    }
}

/// The number of `stsd` entries, when the box is typed.
fn description_count(children: &[StblChild]) -> Option<usize> {
    children.iter().find_map(|child| match child {
        StblChild::Stsd(stsd) => Some(stsd.entries.len()),
        _ => None,
    })
}

/// Whether the one-based `index` names an `stsd` entry (any non-zero index
/// when the entry count is not known).
pub(crate) fn names_description(index: u32, descriptions: Option<usize>) -> bool {
    index != 0
        && descriptions.is_none_or(|count| usize::try_from(index).is_ok_and(|index| index <= count))
}

/// One-based `stsd` index used when no `stsc` run names the current chunk.
const DEFAULT_SAMPLE_DESCRIPTION_INDEX: u32 = 1;

/// Validate `stsc`'s run table (§8.7.4): `first_chunk` starts at 1 and rises
/// strictly, and every run names a real `stsd` entry.
fn validate_stsc(entries: &[StscEntry], descriptions: Option<usize>) -> Result<()> {
    let mut previous = 0u32;
    for entry in entries {
        if entry.first_chunk <= previous {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "stsc.first_chunk",
                    u64::from(entry.first_chunk),
                    "first_chunk must be >= 1 and strictly ascending (ISO/IEC 14496-12:2026 §8.7.4)",
                ),
            ));
        }
        if !names_description(entry.sample_description_index, descriptions) {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "stsc.sample_description_index",
                    u64::from(entry.sample_description_index),
                    "sample_description_index is one-based and names an stsd entry (ISO/IEC 14496-12:2026 §8.7.4)",
                ),
            ));
        }
        previous = entry.first_chunk;
    }
    Ok(())
}

/// The highest one-based chunk index the `stsc` runs need to cover
/// `total_samples` samples (§8.7.4).
fn chunks_needed(entries: &[StscEntry], total_samples: u32) -> Result<u32> {
    if total_samples == 0 {
        return Ok(0);
    }
    let mut delivered = 0u64;
    for (index, entry) in entries.iter().enumerate() {
        let per_chunk = u64::from(entry.samples_per_chunk);
        if per_chunk == 0 {
            continue;
        }
        let run_first = u64::from(entry.first_chunk);
        let next_first = entries
            .get(index + 1)
            .map_or(u64::MAX, |next| u64::from(next.first_chunk));
        let span = next_first.saturating_sub(run_first);
        let capacity = span.saturating_mul(per_chunk);
        let remaining = u64::from(total_samples).saturating_sub(delivered);
        if capacity >= remaining {
            let chunks = remaining.div_ceil(per_chunk);
            let needed = run_first.saturating_add(chunks).saturating_sub(1);
            return Ok(u32::try_from(needed).unwrap_or(u32::MAX));
        }
        delivered = delivered.saturating_add(capacity);
    }
    Err(Error::InvalidInput(
        "stsc/stco sample-to-chunk mapping did not cover all samples",
    ))
}

/// Find a typed `stbl` child, recovering the real parse error from a same
/// four-CC [`StblChild::Opaque`] (a box that was present but failed to parse).
fn find_child<T>(
    children: &[StblChild],
    fourcc: &[u8; BOX_TYPE_SIZE],
    get: impl Fn(&StblChild) -> Option<&T>,
    parse: impl Fn(&[u8]) -> Result<T>,
) -> Result<Option<usize>> {
    for (index, child) in children.iter().enumerate() {
        if get(child).is_some() {
            return Ok(Some(index));
        }
    }
    for child in children {
        if let StblChild::Opaque(bytes) = child
            && bytes.len() >= BOX_HEADER_MIN_SIZE
            && &bytes[BOX_TYPE_SIZE..BOX_HEADER_MIN_SIZE] == fourcc
        {
            parse(bytes)?;
        }
    }
    Ok(None)
}

/// One-based `stsd` entry the builders place on every new `stsc` run.
const SAMPLE_DESCRIPTION_INDEX: u32 = 1;

/// Add one sample's decode delta to `stts` entries (ISO/IEC 14496-12:2026
/// §8.6.1.2): consecutive equal deltas collapse into a single
/// `(sample_count, sample_delta)` run.
///
/// The one run-length coder for `stts`: [`build_stts`] and
/// [`crate::plan::PlanBuilder`] both append through it.
pub(crate) fn append_stts(entries: &mut Vec<crate::timing::SttsEntry>, delta: u32) {
    match entries.last_mut() {
        Some(last) if last.sample_delta == delta => last.sample_count += 1,
        _ => entries.push(crate::timing::SttsEntry {
            sample_count: 1,
            sample_delta: delta,
        }),
    }
}

/// Add one sample's composition offset to `ctts` entries (§8.6.1.3), collapsing
/// an equal offset into the previous run.
pub(crate) fn append_ctts(entries: &mut Vec<crate::timing::CttsEntry>, offset: i32) {
    match entries.last_mut() {
        Some(last) if last.sample_offset == offset => last.sample_count += 1,
        _ => entries.push(crate::timing::CttsEntry {
            sample_count: 1,
            sample_offset: offset,
        }),
    }
}

/// Add one sample's sync flag to the `stss` entry list (§8.6.2), updating
/// `all_sync` so a table with no non-sync sample can omit the box.
pub(crate) fn append_stss(entries: &mut Vec<u32>, all_sync: &mut bool, index: u32, sync: bool) {
    if !sync {
        *all_sync = false;
        return;
    }
    if let Some(one_based) = index.checked_add(SYNC_INDEX_BIAS) {
        entries.push(one_based);
    }
}

/// Add one chunk to the `stsc` run list (§8.7.4), collapsing a chunk whose
/// sample count and description index equal the previous run.
pub(crate) fn append_stsc(
    entries: &mut Vec<StscEntry>,
    first_chunk: u32,
    samples_per_chunk: u32,
    sample_description_index: u32,
) {
    match entries.last() {
        Some(last)
            if last.samples_per_chunk == samples_per_chunk
                && last.sample_description_index == sample_description_index => {}
        _ => entries.push(StscEntry {
            first_chunk,
            samples_per_chunk,
            sample_description_index,
        }),
    }
}

/// Run-length code a per-sample decode-delta list into `stts` entries
/// (ISO/IEC 14496-12:2026 §8.6.1.2).
#[must_use]
pub fn build_stts(deltas: &[u32]) -> TimeToSampleBox {
    let mut entries: Vec<crate::timing::SttsEntry> = Vec::new();
    for &delta in deltas {
        append_stts(&mut entries, delta);
    }
    TimeToSampleBox {
        version: 0,
        flags: 0,
        entries,
    }
}

/// Run-length code a per-sample composition-offset list into `ctts` entries
/// (§8.6.1.3), or `None` when every offset is zero and the box is omitted.
/// Writes version 1 so a negative B-frame offset survives.
#[must_use]
pub fn build_ctts(offsets: &[i32]) -> Option<CompositionOffsetBox> {
    let mut entries: Vec<crate::timing::CttsEntry> = Vec::new();
    for &offset in offsets {
        append_ctts(&mut entries, offset);
    }
    if entries.iter().all(|entry| entry.sample_offset == 0) {
        return None;
    }
    Some(CompositionOffsetBox {
        version: 1,
        flags: 0,
        entries,
    })
}

/// Build the `stss` sync-sample list of 1-based indices (§8.6.2), or `None`
/// when every sample is a sync sample and the box is omitted.
#[must_use]
pub fn build_stss(sync: &[bool]) -> Option<SyncSampleBox> {
    let mut entries: Vec<u32> = Vec::new();
    let mut all_sync = true;
    for (index, &is_sync) in sync.iter().enumerate() {
        if let Ok(index) = u32::try_from(index) {
            append_stss(&mut entries, &mut all_sync, index, is_sync);
        }
    }
    if all_sync {
        return None;
    }
    Some(SyncSampleBox {
        version: 0,
        flags: 0,
        entries,
    })
}

/// Run-length code a per-chunk sample count into `stsc` runs (§8.7.4): one
/// entry per distinct count, keyed by the one-based first chunk it applies to.
/// Every run names the first `stsd` entry.
pub fn build_stsc(samples_per_chunk: &[u32]) -> Result<SampleToChunkBox> {
    let descriptions: Vec<u32> = alloc::vec![SAMPLE_DESCRIPTION_INDEX; samples_per_chunk.len()];
    build_stsc_with_descriptions(samples_per_chunk, &descriptions)
}

/// Run-length code per-chunk sample counts and the `stsd` entry each chunk's
/// samples use into `stsc` runs (§8.7.4).
///
/// A plan read from a file keeps one description index per chunk, so a track
/// with several `stsd` entries writes back the runs it was read with.
pub fn build_stsc_with_descriptions(
    samples_per_chunk: &[u32],
    description_index: &[u32],
) -> Result<SampleToChunkBox> {
    if samples_per_chunk.len() != description_index.len() {
        return Err(Error::InvalidInput(
            "stsc builders need one description index per chunk",
        ));
    }
    let mut entries: Vec<StscEntry> = Vec::new();
    for (index, (&count, &description)) in
        samples_per_chunk.iter().zip(description_index).enumerate()
    {
        let first_chunk = broadcast_core::len::fit_u32(index.saturating_add(1), "first_chunk")?;
        append_stsc(&mut entries, first_chunk, count, description);
    }
    Ok(SampleToChunkBox {
        version: 0,
        flags: 0,
        entries,
    })
}

/// A protected track's `seig` grouping (ISO/IEC 23001-7) from its `stbl`.
pub(crate) fn stbl_key_groups(stbl: &SampleTableBox) -> Result<Option<crate::seig::KeyGroups>> {
    crate::seig::KeyGroups::from_boxes(stbl.children.iter().filter_map(|child| match child {
        StblChild::Opaque(bytes) => Some(crate::seig::StblBox::Bytes(bytes.as_slice())),
        StblChild::Csgp(csgp) => Some(crate::seig::StblBox::Compact(csgp)),
        _ => None,
    }))
}

/// Where a progressive protected track's `senc` sits (in the `stbl`, or kept
/// by the `trak`), read in place one entry at a time (Common Encryption, de facto).
#[derive(Debug, Clone)]
struct ProgressiveAux {
    source: AuxSource,
    default_iv_size: u8,
    key_index_width: crate::cenc::KeyIndexWidth,
    key_index_settled: bool,
}

#[derive(Debug, Clone)]
enum AuxSource {
    Stbl(usize),
    Track(alloc::sync::Arc<[u8]>),
}

impl ProgressiveAux {
    fn senc<'a>(&'a self, stbl: &'a SampleTableBox) -> Result<crate::cenc::SencEntries<'a>> {
        match &self.source {
            AuxSource::Stbl(child) => match stbl.children.get(*child) {
                Some(StblChild::Opaque(bytes)) => crate::cenc::SencEntries::open(bytes),
                _ => Err(Error::InvalidInput(
                    "senc box missing from the sample table",
                )),
            },
            AuxSource::Track(body) => crate::cenc::SencEntries::open_body(body),
        }
    }
}

/// The `senc` of a progressive protected track, one entry per declared
/// sample; a sample in a `seig` group carries that group's layout. Every entry
/// is walked once, without building any, so a short or inconsistent box is
/// refused before a sample is yielded.
fn progressive_aux(
    stbl: &SampleTableBox,
    input: AuxInput<'_>,
    keys: Option<&crate::seig::KeyGroups>,
    total_samples: u32,
) -> Result<Option<ProgressiveAux>> {
    let per_sample_iv_size = input.default_iv_size;
    let child = stbl.children.iter().position(|child| match child {
        StblChild::Opaque(bytes) => {
            bytes.len() >= BOX_HEADER_MIN_SIZE
                && bytes[BOX_TYPE_SIZE..BOX_HEADER_MIN_SIZE] == crate::cenc::SENC
        }
        _ => false,
    });
    let source = match (child, input.track_senc) {
        (Some(child), _) => AuxSource::Stbl(child),
        (None, Some(body)) => AuxSource::Track(body.into()),
        (None, None) => return Ok(None),
    };
    let mut aux = ProgressiveAux {
        source,
        default_iv_size: per_sample_iv_size,
        key_index_width: crate::cenc::KeyIndexWidth::Wide,
        key_index_settled: true,
    };
    let senc = aux.senc(stbl)?;
    if senc.count() != total_samples {
        return Err(Error::InvalidInput(
            "progressive senc entry count does not match the sample count",
        ));
    }
    if keys.is_none() && per_sample_iv_size == 0 && !senc.uses_subsamples() && total_samples != 0 {
        return Err(Error::InvalidInput(
            "senc declares samples but carries no per-sample data",
        ));
    }
    let walk = |width: crate::cenc::KeyIndexWidth| -> Result<usize> {
        let mut offset = crate::cenc::SencEntries::FIRST_ENTRY;
        for sample in 0..total_samples {
            let group = crate::seig::entry_for(sample, keys)?;
            let layout =
                crate::cenc::SencLayout::of(group.map(|entry| &**entry), per_sample_iv_size, width);
            offset = senc.skip(offset, layout)?;
        }
        Ok(offset)
    };
    let (width, settled) = crate::cenc::detect_key_index_width(senc.body_len(), walk)?;
    aux.key_index_width = width;
    aux.key_index_settled = settled;
    Ok(Some(aux))
}

#[cfg(test)]
mod builder_tests {
    use super::*;

    #[test]
    fn build_stts_run_length_codes_consecutive_equal_deltas() {
        let stts = build_stts(&[10, 10, 20, 10]);
        let entries: alloc::vec::Vec<(u32, u32)> = stts
            .entries
            .iter()
            .map(|e| (e.sample_count, e.sample_delta))
            .collect();
        assert_eq!(entries, alloc::vec![(2, 10), (1, 20), (1, 10)]);
    }

    #[test]
    fn build_ctts_omits_an_all_zero_table() {
        assert!(build_ctts(&[0, 0, 0]).is_none());
        let ctts = build_ctts(&[0, 5, 5, -3]).expect("a non-zero offset keeps the box");
        assert_eq!(ctts.version, 1);
        let entries: alloc::vec::Vec<(u32, i32)> = ctts
            .entries
            .iter()
            .map(|e| (e.sample_count, e.sample_offset))
            .collect();
        assert_eq!(entries, alloc::vec![(1, 0), (2, 5), (1, -3)]);
    }

    #[test]
    fn build_stss_omits_an_all_sync_table() {
        assert!(build_stss(&[true, true, true]).is_none());
        let stss = build_stss(&[true, false, true]).expect("a non-sync sample keeps the box");
        assert_eq!(stss.entries, alloc::vec![1, 3]);
    }

    #[test]
    fn build_stsc_run_length_codes_equal_chunk_sizes() {
        let stsc = build_stsc(&[5, 5, 3, 5]).expect("chunk counts fit");
        let entries: alloc::vec::Vec<(u32, u32, u32)> = stsc
            .entries
            .iter()
            .map(|e| {
                (
                    e.first_chunk,
                    e.samples_per_chunk,
                    e.sample_description_index,
                )
            })
            .collect();
        assert_eq!(entries, alloc::vec![(1, 5, 1), (3, 3, 1), (4, 5, 1)]);
    }
}

#[cfg(test)]
mod tolerant_senc_tests {
    use super::*;
    use crate::init_segment::{ChunkOffsetBox, SampleSizeBox, SampleToChunkBox, StscEntry};
    use crate::timing::SttsEntry;

    const SAMPLES: u32 = 4;
    const IV_SIZE: u8 = 8;
    const SENC_ENTRY_COUNT_SHORT_BY: u32 = 1;

    fn stbl_with_senc(declared: u32) -> SampleTableBox {
        let mut senc = Vec::new();
        senc.extend_from_slice(&[0, 0, 0, 0]);
        senc.extend_from_slice(&crate::cenc::SENC);
        senc.extend_from_slice(&[0, 0, 0, 0]);
        senc.extend_from_slice(&declared.to_be_bytes());
        senc.extend_from_slice(&[0; IV_SIZE as usize * SAMPLES as usize]);
        let len = u32::try_from(senc.len()).unwrap_or(u32::MAX);
        senc[..BOX_TYPE_SIZE].copy_from_slice(&len.to_be_bytes());
        SampleTableBox {
            children: alloc::vec![
                StblChild::Stts(TimeToSampleBox {
                    version: 0,
                    flags: 0,
                    entries: alloc::vec![SttsEntry {
                        sample_count: SAMPLES,
                        sample_delta: 1,
                    }],
                }),
                StblChild::Stsc(SampleToChunkBox {
                    version: 0,
                    flags: 0,
                    entries: alloc::vec![StscEntry {
                        first_chunk: 1,
                        samples_per_chunk: SAMPLES,
                        sample_description_index: 1,
                    }],
                }),
                StblChild::Stsz(SampleSizeBox::new(0, 0, 1, SAMPLES, Vec::new())),
                StblChild::Stco(ChunkOffsetBox {
                    version: 0,
                    flags: 0,
                    entries: alloc::vec![0],
                }),
                StblChild::Opaque(senc),
            ],
        }
    }

    fn defects(declared: u32) -> Vec<SampleTableDefect> {
        let limits = crate::limits::TEST_LIMITS;
        let (state, defects) = CursorState::tolerant(
            &stbl_with_senc(declared),
            TrackId::new(1),
            &limits,
            Some(1 << 20),
            Some(AuxInput::new(IV_SIZE)),
            None,
        )
        .expect("tolerant walk");
        assert!(state.is_some(), "the samples stay addressable");
        defects
    }

    #[test]
    fn a_consistent_senc_reports_nothing() {
        assert!(defects(SAMPLES).is_empty());
    }

    #[test]
    fn an_unusable_senc_is_reported_not_swallowed() {
        let reported = defects(SAMPLES - SENC_ENTRY_COUNT_SHORT_BY);
        assert_eq!(
            reported,
            alloc::vec![SampleTableDefect {
                fourcc: *b"senc",
                kind: SampleTableDefectKind::Ignored,
                dropped: u64::from(SAMPLES),
            }]
        );
    }
}
